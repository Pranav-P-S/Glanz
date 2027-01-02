//! Desktop notifications when a temperature, the memory use or the battery level passes a limit. Off by
//! default. Runs on its own thread, because the window may be minimised and D-Bus calls can take a while.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::zvariant::Value;

use crate::config::AlertsConfig;
use crate::control::runner;
use crate::platform::power::BatStatus;
use crate::platform::sampler::Shared;
use crate::platform::{Hardware, Snapshot, now_s};

/// How long a value has to stay beyond its limit: a short spike is not worth a notification.
const HOLD_S: f64 = 10.0;
/// How far it has to come back (°C or %) before the same alert can appear again.
const MARGIN: f32 = 5.0;

/// One value compared with its limit.
#[derive(Debug)]
struct Check {
    key: String,
    title: String,
    body: String,
    beyond: bool,
    cleared: bool,
}

fn high(key: String, title: String, value: f32, limit: f32, show: impl Fn(f32) -> String) -> Check {
    Check {
        key,
        title,
        body: format!("{}, the limit is {}.", show(value), show(limit)),
        beyond: value >= limit,
        cleared: value < limit - MARGIN,
    }
}

fn checks(cfg: &AlertsConfig, fahrenheit: bool, hw: &Hardware, s: &Snapshot) -> Vec<Check> {
    let degrees =
        |c: f32| if fahrenheit { format!("{:.0} °F", c * 1.8 + 32.0) } else { format!("{c:.0} °C") };
    let percent = |p: f32| format!("{p:.0}%");
    let mut out = Vec::new();
    if let Some(t) = s.cpu.temp {
        out.push(high("cpu".into(), "The CPU is hot".into(), t, cfg.cpu_temp, degrees));
    }
    for (i, (g, x)) in hw.gpus.iter().zip(&s.gpus).enumerate() {
        if let Some(t) = x.temp {
            out.push(high(format!("gpu{i}"), format!("{} is hot", g.name), t, cfg.gpu_temp, degrees));
        }
    }
    if s.mem.total > 0.0 {
        let used = 100.0 * s.mem.used / s.mem.total;
        out.push(high("memory".into(), "Memory is almost full".into(), used, cfg.memory, percent));
    }
    if s.power.present {
        let p = s.power.percent;
        let draining = s.power.status == BatStatus::Discharging;
        out.push(Check {
            key: "battery".into(),
            title: "The battery is low".into(),
            body: format!("{} left.", percent(p)),
            beyond: draining && p <= cfg.battery,
            cleared: !draining || p > cfg.battery + MARGIN,
        });
    }
    out
}

#[derive(Debug, Default)]
struct Watch {
    beyond_since: Option<f64>,
    notified: bool,
}

impl Watch {
    /// Returns true when it is time to notify: once per episode.
    fn update(&mut self, beyond: bool, cleared: bool, t: f64) -> bool {
        if !beyond {
            self.beyond_since = None;
            self.notified &= !cleared;
            return false;
        }
        let since = *self.beyond_since.get_or_insert(t);
        let due = !self.notified && t - since >= HOLD_S;
        self.notified |= due;
        due
    }
}

/// Notification servers may read the body as simple markup.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn notify(title: &str, body: &str) -> zbus::Result<()> {
    if runner::dry_run() {
        return Ok(());
    }
    let hints = HashMap::from([("desktop-entry", Value::from(crate::ui::APP_ID))]);
    let none: [&str; 0] = [];
    Connection::session()?
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &("Glanz", 0u32, crate::ui::APP_ID, title, escape(body), &none[..], hints, -1i32),
        )
        .map(|_| ())
}

struct Settings {
    cfg: AlertsConfig,
    fahrenheit: bool,
}

pub struct Alerts {
    settings: Arc<Mutex<Settings>>,
    /// What happened to the last notification, for the settings menu.
    status: Arc<Mutex<String>>,
    run: Arc<AtomicBool>,
}

impl Alerts {
    pub fn start(cfg: AlertsConfig, fahrenheit: bool, shared: Arc<Mutex<Shared>>) -> Self {
        let settings = Arc::new(Mutex::new(Settings { cfg, fahrenheit }));
        let run = Arc::new(AtomicBool::new(true));
        let me = Self { settings: settings.clone(), status: Arc::default(), run: run.clone() };
        let status = me.status.clone();
        let work = move || {
            let mut watches: HashMap<String, Watch> = HashMap::new();
            while run.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(1));
                let due: Vec<Check> = {
                    let set = settings.lock().unwrap_or_else(|e| e.into_inner());
                    if !set.cfg.enabled {
                        watches.clear();
                        continue;
                    }
                    let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let t = now_s();
                    checks(&set.cfg, set.fahrenheit, &sh.hw, &sh.latest)
                        .into_iter()
                        .filter(|c| watches.entry(c.key.clone()).or_default().update(c.beyond, c.cleared, t))
                        .collect()
                };
                for c in due {
                    send(&status, &c.title, &c.body);
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("glanz-alerts".into()).spawn(work) {
            log::warn!("no alerts: {e}");
        }
        me
    }

    pub fn set(&self, cfg: AlertsConfig, fahrenheit: bool) {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = Settings { cfg, fahrenheit };
    }

    /// Show a notification now, to see whether the desktop displays them.
    pub fn test(&self) {
        let status = self.status.clone();
        std::thread::spawn(move || send(&status, "Glanz alerts work", "This is what an alert looks like."));
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn stop(&self) {
        self.run.store(false, Ordering::Relaxed);
    }
}

fn send(status: &Mutex<String>, title: &str, body: &str) {
    let text = match notify(title, body) {
        Ok(()) => format!("Last notification: {title}"),
        Err(e) => {
            log::warn!("notification \"{title}\" not shown: {e}");
            "This desktop did not accept the notification.".into()
        }
    };
    *status.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{cpu, memory, power};

    #[test]
    fn a_spike_is_ignored_and_an_episode_notifies_once() {
        let mut w = Watch::default();
        assert!(!w.update(true, false, 0.0));
        assert!(!w.update(false, false, 5.0)); // just below the limit
        assert!(!w.update(true, false, 6.0));
        assert!(!w.update(true, false, 15.0));
        assert!(w.update(true, false, 16.0));
        assert!(!w.update(true, false, 60.0));
        // hovering around the limit stays quiet, a real recovery arms it again
        assert!(!w.update(false, false, 61.0));
        assert!(!w.update(true, false, 62.0) && !w.update(true, false, 80.0));
        assert!(!w.update(false, true, 81.0));
        assert!(!w.update(true, false, 82.0) && w.update(true, false, 92.0));
    }

    fn snapshot(temp: f32, used: f32, battery: f32, status: BatStatus) -> Snapshot {
        Snapshot {
            cpu: cpu::CpuSnap { temp: Some(temp), ..Default::default() },
            mem: memory::MemSnap { total: 10.0, used, ..Default::default() },
            power: power::PowerSnap { present: true, percent: battery, status, ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn limits_are_compared_with_the_snapshot() {
        let (cfg, hw) = (AlertsConfig::default(), Hardware::default());
        let beyond = |s: &Snapshot| -> Vec<String> {
            checks(&cfg, false, &hw, s).into_iter().filter(|c| c.beyond).map(|c| c.key).collect()
        };
        assert!(beyond(&snapshot(50.0, 5.0, 80.0, BatStatus::Discharging)).is_empty());
        assert_eq!(beyond(&snapshot(99.0, 9.9, 10.0, BatStatus::Discharging)), ["cpu", "memory", "battery"]);
        assert!(beyond(&snapshot(50.0, 5.0, 10.0, BatStatus::Charging)).is_empty());
        let c = checks(&cfg, true, &hw, &snapshot(100.0, 5.0, 80.0, BatStatus::Full));
        assert!(c[0].body.starts_with("212 °F"));
    }

    #[test]
    fn markup_is_escaped() {
        assert_eq!(escape("a <b> & c"), "a &lt;b&gt; &amp; c");
    }
}
