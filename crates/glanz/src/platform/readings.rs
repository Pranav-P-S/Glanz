//! The snapshot as a flat, named list. The statistics menu and the CSV recorder both use it, so a new
//! data source only has to be added here to appear in both.

use super::gpu::GpuState;
use super::{Hardware, Snapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Percent,
    Celsius,
    Watt,
    /// MiB/s
    Rate,
    Mhz,
    Rpm,
}

impl Unit {
    pub fn label(self) -> &'static str {
        match self {
            Unit::Percent => "%",
            Unit::Celsius => "°C",
            Unit::Watt => "W",
            Unit::Rate => "MiB/s",
            Unit::Mhz => "MHz",
            Unit::Rpm => "rpm",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Unique within one list.
    pub name: String,
    pub unit: Unit,
    /// None while the device can't be read, for example a sleeping GPU.
    pub value: Option<f32>,
}

fn percent(used: f32, total: f32) -> Option<f32> {
    (total > 0.0).then_some(100.0 * used / total)
}

/// Everything that is worth following over time. What is listed depends on the hardware and not on the
/// moment, so a list keeps its length while devices sleep and wake.
pub fn list(hw: &Hardware, s: &Snapshot) -> Vec<Reading> {
    let mut out: Vec<Reading> = Vec::new();
    let mut add = |name: String, unit: Unit, value: Option<f32>| {
        // two drives of the same model report the same sensor names
        let same = out.iter().filter(|r| r.name == name || r.name.starts_with(&format!("{name} #"))).count();
        let name = if same > 0 { format!("{name} #{}", same + 1) } else { name };
        out.push(Reading { name, unit, value: value.filter(|v| v.is_finite()) });
    };

    add("CPU load".into(), Unit::Percent, Some(s.cpu.total));
    if hw.cpu.temp_source.is_some() {
        add("CPU temperature".into(), Unit::Celsius, s.cpu.temp);
    }
    add("CPU clock".into(), Unit::Mhz, (s.cpu.mhz_p > 0.0).then_some(s.cpu.mhz_p));
    if hw.cpu.rapl_readable {
        add("CPU power".into(), Unit::Watt, s.cpu.power_w);
    }
    add("Memory used".into(), Unit::Percent, percent(s.mem.used, s.mem.total));
    if s.mem.swap_total > 0.0 {
        add("Swap used".into(), Unit::Percent, percent(s.mem.swap_used, s.mem.swap_total));
    }
    for (i, g) in hw.gpus.iter().enumerate() {
        let snap = s.gpus.get(i).cloned().unwrap_or_default();
        if snap.state == GpuState::NoData {
            continue;
        }
        let id = if hw.gpus.len() > 1 { format!("GPU {i}") } else { "GPU".into() };
        if g.has_util {
            add(format!("{id} load"), Unit::Percent, snap.util);
        }
        let vram = snap.vram_used.zip(snap.vram_total).and_then(|(u, t)| percent(u, t));
        add(format!("{id} memory used"), Unit::Percent, vram);
        add(format!("{id} temperature"), Unit::Celsius, snap.temp);
        add(format!("{id} power"), Unit::Watt, snap.power_w);
    }
    if hw.npu.as_ref().is_some_and(|n| n.has_metrics) {
        add("NPU load".into(), Unit::Percent, s.npu.as_ref().map(|n| n.busy));
    }
    for (i, d) in hw.disks.iter().enumerate() {
        let snap = s.disks.get(i);
        add(format!("{} read", d.name), Unit::Rate, snap.map(|x| x.read));
        add(format!("{} write", d.name), Unit::Rate, snap.map(|x| x.write));
    }
    add("Network download".into(), Unit::Rate, Some(s.net.rx));
    add("Network upload".into(), Unit::Rate, Some(s.net.tx));
    if s.power.present {
        add("Battery charge".into(), Unit::Percent, Some(s.power.percent));
        add("Battery power".into(), Unit::Watt, Some(s.power.watts));
    }
    for t in &s.sensors.temps {
        add(format!("{} {}", t.chip, t.label), Unit::Celsius, Some(t.value));
    }
    for f in &s.sensors.fans {
        add(f.label.clone(), Unit::Rpm, Some(f.rpm));
    }
    out
}

/// Lowest, highest and average value of one reading.
#[derive(Debug, Clone)]
pub struct Stat {
    pub name: String,
    pub unit: Unit,
    pub now: Option<f32>,
    pub min: f32,
    pub max: f32,
    sum: f64,
    count: u64,
}

impl Stat {
    /// None until the first value.
    pub fn average(&self) -> Option<f32> {
        (self.count > 0).then_some((self.sum / self.count as f64) as f32)
    }
}

/// Statistics since Glanz started, or since the last [`Stats::reset`].
#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub list: Vec<Stat>,
    /// [`super::now_s`] at the first sample.
    pub since: Option<f64>,
}

impl Stats {
    pub fn update(&mut self, readings: Vec<Reading>, t: f64) {
        self.since.get_or_insert(t);
        for s in &mut self.list {
            s.now = None;
        }
        for (i, r) in readings.into_iter().enumerate() {
            // the order hardly ever changes, so the same position is nearly always right
            let at = if self.list.get(i).is_some_and(|s| s.name == r.name) {
                Some(i)
            } else {
                self.list.iter().position(|s| s.name == r.name)
            };
            let at = at.unwrap_or_else(|| {
                self.list.push(Stat {
                    name: r.name,
                    unit: r.unit,
                    now: None,
                    min: f32::INFINITY,
                    max: f32::NEG_INFINITY,
                    sum: 0.0,
                    count: 0,
                });
                self.list.len() - 1
            });
            let s = &mut self.list[at];
            s.now = r.value;
            if let Some(v) = r.value {
                s.min = s.min.min(v);
                s.max = s.max.max(v);
                s.sum += f64::from(v);
                s.count += 1;
            }
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{gpu, sensors};

    fn reading(name: &str, value: Option<f32>) -> Reading {
        Reading { name: name.into(), unit: Unit::Percent, value }
    }

    #[test]
    fn statistics_skip_missing_values() {
        let mut s = Stats::default();
        s.update(vec![reading("cpu", Some(10.0)), reading("gpu", None)], 5.0);
        s.update(vec![reading("cpu", Some(40.0)), reading("gpu", Some(7.0))], 6.0);
        s.update(vec![reading("cpu", Some(25.0)), reading("gpu", None)], 7.0);
        assert_eq!((s.list[0].min, s.list[0].max, s.list[0].average()), (10.0, 40.0, Some(25.0)));
        assert_eq!((s.list[1].now, s.list[1].average()), (None, Some(7.0)));
        assert_eq!(s.since, Some(5.0));
        s.reset();
        assert!(s.list.is_empty() && s.since.is_none());
    }

    #[test]
    fn statistics_follow_names_when_the_order_changes() {
        let mut s = Stats::default();
        s.update(vec![reading("a", Some(1.0)), reading("b", Some(2.0))], 0.0);
        s.update(vec![reading("b", Some(4.0))], 1.0);
        assert_eq!((s.list[0].max, s.list[0].now), (1.0, None));
        assert_eq!((s.list[1].max, s.list[1].now), (4.0, Some(4.0)));
    }

    #[test]
    fn names_are_unique_and_a_sleeping_gpu_stays_listed() {
        let hw = Hardware {
            gpus: vec![gpu::GpuInfo {
                name: "x".into(),
                vendor: gpu::GpuVendor::Nvidia,
                kind: gpu::GpuKind::Discrete,
                driver: "nvidia".into(),
                backend: gpu::Backend::Nvml,
                pci: None,
                device: Default::default(),
                runtime_pm: true,
                has_util: true,
            }],
            ..Default::default()
        };
        let t =
            |v| sensors::TempReading { chip: "nvme".into(), label: "Composite".into(), value: v, crit: None };
        let s = Snapshot {
            sensors: sensors::SensorSnap { temps: vec![t(40.0), t(50.0), t(f32::NAN)], fans: vec![] },
            ..Default::default()
        };
        let l = list(&hw, &s);
        let gpu = l.iter().find(|r| r.name == "GPU load").unwrap();
        assert_eq!(gpu.value, None);
        let temps: Vec<_> = l.iter().filter(|r| r.name.starts_with("nvme")).collect();
        assert_eq!(
            temps.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["nvme Composite", "nvme Composite #2", "nvme Composite #3"]
        );
        assert_eq!(temps[2].value, None);
    }
}
