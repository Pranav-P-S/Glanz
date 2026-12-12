//! Actions the UI can trigger. Each one runs on a short-lived worker thread (a second click is ignored
//! while the same action is busy, so threads cannot pile up); the UI only reads [`View`] snapshots.

pub mod kbd;
pub mod privileged;
pub mod profiles;
pub mod rgb;
pub mod runner;
pub mod session;
pub mod wayland;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::Config;
use privileged::Request;
use profiles::ProfileBackend;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Charge = 0,
    Profile = 1,
    Kbd = 2,
    Rgb = 3,
    Session = 4,
}

#[derive(Debug, Clone, Default)]
pub struct RgbView {
    /// Some(true/false) once switched from Glanz; None = unknown.
    pub on: Option<bool>,
    pub profile: String,
    pub profile_exists: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SessionView {
    pub now: String,
    pub next: String,
    pub desktop: String,
}

#[derive(Debug, Clone, Default)]
pub struct View {
    busy: [bool; 5],
    pub msg: String,
    pub msg_age: f64,
    /// (level, max) when a keyboard backlight exists
    pub kbd: Option<(i32, i32)>,
    pub rgb: Option<RgbView>,
    pub session: Option<SessionView>,
    pub helper_installed: bool,
    pub profile_needs_auth: bool,
}

impl View {
    pub fn busy(&self, t: Task) -> bool {
        self.busy[t as usize]
    }
}

struct Inner {
    view: View,
    msg_at: Instant,
    rgb_device: String,
    profile_checked: Instant,
}

type Repaint = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Actions {
    inner: Arc<Mutex<Inner>>,
    profiles: Arc<ProfileBackend>,
    kbd: Option<Arc<kbd::Kbd>>,
    rgb: Option<rgb::Install>,
    session: Option<Arc<session::SessionCtl>>,
    repaint: Repaint,
}

impl Actions {
    pub fn new(
        cfg: &Config,
        profiles: Arc<ProfileBackend>,
        repaint: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let kbd = kbd::Kbd::detect().map(Arc::new);
        let rgb_install = rgb::detect();
        let session = session::SessionCtl::detect().map(Arc::new);
        let view = View {
            kbd: kbd.as_ref().map(|k| (k.get().unwrap_or(0), k.max)),
            rgb: rgb_install.as_ref().map(|i| RgbView {
                on: cfg.rgb.last_state,
                profile: cfg.rgb.profile.clone(),
                profile_exists: rgb::profile_exists(i, &cfg.rgb.profile),
            }),
            session: session.as_ref().map(|s| SessionView {
                now: std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
                next: String::new(),
                desktop: s.desktop_name.clone(),
            }),
            helper_installed: privileged::helper_path().is_some() && privileged::policy_installed(),
            profile_needs_auth: profiles.needs_auth(),
            ..Default::default()
        };
        let a = Self {
            inner: Arc::new(Mutex::new(Inner {
                view,
                msg_at: Instant::now(),
                rgb_device: cfg.rgb.device.clone(),
                profile_checked: Instant::now(),
            })),
            profiles,
            kbd,
            rgb: rgb_install,
            session,
            repaint: Arc::new(repaint),
        };
        // slow background refresh: next-login session, keyboard level changed by hotkeys
        let me = a.clone();
        std::thread::Builder::new().name("glanz-controls".into()).spawn(move || me.poll_loop()).ok();
        a
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn poll_loop(&self) {
        let removed = wayland::clean_stale_sockets();
        if !removed.is_empty() {
            self.message(format!(
                "Removed stale Wayland socket(s) {} left by an earlier login",
                removed.join(", ")
            ));
        }
        loop {
            if let Some(s) = &self.session {
                let next = s.next();
                if let Some(v) = self.lock().view.session.as_mut() {
                    v.next = next;
                }
            }
            for _ in 0..10 {
                if let Some(k) = &self.kbd
                    && !self.lock().view.busy(Task::Kbd)
                    && let Some(level) = k.get()
                {
                    let mut g = self.lock();
                    if g.view.kbd.map(|(l, _)| l) != Some(level) {
                        g.view.kbd = Some((level, k.max));
                        drop(g);
                        (self.repaint)();
                    }
                }
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }

    pub fn view(&self) -> View {
        let mut g = self.lock();
        if g.profile_checked.elapsed() > Duration::from_secs(2) {
            g.profile_checked = Instant::now();
            if let (Some(rgb), Some(i)) = (g.view.rgb.as_mut(), self.rgb.as_ref()) {
                rgb.profile_exists = rgb::profile_exists(i, &rgb.profile);
            }
        }
        let mut v = g.view.clone();
        v.msg_age = if v.msg.is_empty() { f64::INFINITY } else { g.msg_at.elapsed().as_secs_f64() };
        v
    }

    fn message(&self, m: impl Into<String>) {
        let mut g = self.lock();
        g.view.msg = m.into();
        g.msg_at = Instant::now();
        drop(g);
        (self.repaint)();
    }

    /// Run `work` on a worker unless `task` is already busy. `work` returns the message to show.
    fn spawn(&self, task: Task, work: impl FnOnce(&Actions) -> String + Send + 'static) {
        {
            let mut g = self.lock();
            if g.view.busy[task as usize] {
                return;
            }
            g.view.busy[task as usize] = true;
        }
        (self.repaint)();
        let me = self.clone();
        std::thread::spawn(move || {
            let msg = work(&me);
            me.lock().view.busy[task as usize] = false;
            if !msg.is_empty() {
                me.message(msg);
            } else {
                (me.repaint)();
            }
        });
    }

    pub fn set_charge(&self, req: Request, label: String) {
        self.spawn(Task::Charge, move |_| match privileged::apply(&req) {
            Ok(()) => label,
            Err(e) => format!("Charge setting unchanged: {e}"),
        });
    }

    pub fn set_profile(&self, profile: String) {
        let backend = self.profiles.clone();
        self.spawn(Task::Profile, move |_| match backend.set(&profile) {
            Ok(()) => format!("Power profile: {}", profiles::label(&profile)),
            Err(e) => format!("Power profile unchanged: {e}"),
        });
    }

    pub fn set_kbd(&self, level: i32) {
        let Some(k) = self.kbd.clone() else { return };
        self.spawn(Task::Kbd, move |me| match k.set(level) {
            Ok(()) => {
                me.lock().view.kbd = Some((level.clamp(0, k.max), k.max));
                String::new()
            }
            Err(e) => format!("Keyboard backlight: {e}"),
        });
    }

    pub fn toggle_rgb(&self, save: impl FnOnce(bool) + Send + 'static) {
        let Some(install) = self.rgb.clone() else { return };
        let (target, profile, device) = {
            let g = self.lock();
            let on = g.view.rgb.as_ref().and_then(|r| r.on);
            let profile = g.view.rgb.as_ref().map(|r| r.profile.clone()).unwrap_or_default();
            // unknown counts as on: keyboards light up by default
            (on == Some(false), profile, g.rgb_device.clone())
        };
        self.spawn(Task::Rgb, move |me| match rgb::switch(&install, target, &profile, &device) {
            Ok(m) => {
                if let Some(r) = me.lock().view.rgb.as_mut() {
                    r.on = Some(target);
                }
                save(target);
                m
            }
            Err(e) => e,
        });
    }

    pub fn toggle_session(&self) {
        let Some(s) = self.session.clone() else { return };
        let target = {
            let g = self.lock();
            let v = g.view.session.clone().unwrap_or_default();
            let eff = if v.next.is_empty() || v.next == "default" { v.now } else { v.next };
            if eff == "x11" { "wayland" } else { "x11" }
        };
        self.spawn(Task::Session, move |me| {
            let r = s.set(target);
            let next = s.next();
            if let Some(v) = me.lock().view.session.as_mut() {
                v.next = next;
            }
            let label = if target == "x11" { "X11" } else { "Wayland" };
            match r {
                Ok(()) => format!("Next login: {} on {label} (log out to switch)", s.desktop_name),
                Err(e) => format!("Login session unchanged: {e}"),
            }
        });
    }

    pub fn shutdown(&self) {
        runner::terminate_all();
    }
}
