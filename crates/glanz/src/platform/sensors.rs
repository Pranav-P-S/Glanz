//! Every hwmon temperature and fan on the machine (Super I/O chips on desktops, ThinkPad / Dell / ASUS /
//! Lenovo EC fans on laptops, ACPI zones), read at 1 Hz. Falls back to thermal zones when a platform has
//! no hwmon temperatures at all.

use std::path::PathBuf;

use super::sysfs::{self, SysFile};

#[derive(Debug, Clone, Default)]
pub struct TempReading {
    pub chip: String,
    pub label: String,
    pub value: f32,
    pub crit: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct FanReading {
    pub label: String,
    pub rpm: f32,
    /// Hardware maximum when the chip reports one, else the highest speed seen so far.
    pub max: f32,
}

#[derive(Debug, Clone, Default)]
pub struct SensorSnap {
    pub temps: Vec<TempReading>,
    pub fans: Vec<FanReading>,
}

struct Temp {
    chip: String,
    label: String,
    file: SysFile,
    crit: Option<f32>,
    scale: f32,
}

struct Fan {
    label: String,
    file: SysFile,
    hw_max: Option<f32>,
    seen_max: f32,
    labelled: bool,
}

pub struct SensorSampler {
    temps: Vec<Temp>,
    fans: Vec<Fan>,
}

/// hwmon chips whose sensors belong to a device shown elsewhere get a friendlier chip name.
fn chip_label(name: &str) -> String {
    match name {
        "coretemp" | "k10temp" | "zenpower" => "CPU".into(),
        "nvme" => "NVMe".into(),
        "amdgpu" | "nouveau" | "i915" | "xe" => "GPU".into(),
        "acpitz" => "ACPI".into(),
        "iwlwifi_1" | "iwlwifi" | "mt7921_phy0" | "ath11k_hwmon" => "Wi-Fi".into(),
        n if n.starts_with("BAT") => "Battery".into(),
        n => n.replace('_', " "),
    }
}

impl SensorSampler {
    pub fn new() -> Self {
        let mut temps = Vec::new();
        let mut fans = Vec::new();
        for h in sysfs::list("/sys/class/hwmon") {
            let name = sysfs::read(h.join("name")).unwrap_or_default();
            let chip = chip_label(&name);
            for f in sysfs::list(&h) {
                let fname = sysfs::file_name(&f);
                let Some(stem) = fname.strip_suffix("_input") else { continue };
                let label_path = h.join(format!("{stem}_label"));
                let label = sysfs::read(&label_path);
                if stem.starts_with("temp") {
                    temps.push(Temp {
                        chip: chip.clone(),
                        label: label.unwrap_or_else(|| stem.to_string()),
                        crit: sysfs::hwmon_temp_limit(&f),
                        file: SysFile::open(&f),
                        scale: 1000.0,
                    });
                } else if stem.starts_with("fan") {
                    let n = stem.trim_start_matches("fan");
                    let hw_max = sysfs::read_num::<f32>(h.join(format!("fan{n}_max"))).filter(|&v| v > 100.0);
                    fans.push(Fan {
                        labelled: label.is_some(),
                        label: label.unwrap_or_else(|| {
                            if chip == "GPU" { "GPU fan".into() } else { format!("Fan {n}") }
                        }),
                        file: SysFile::open(&f),
                        hw_max,
                        seen_max: 0.0,
                    });
                }
            }
        }
        if temps.is_empty() {
            for z in sysfs::list("/sys/class/thermal") {
                if !sysfs::file_name(&z).starts_with("thermal_zone") {
                    continue;
                }
                let ty = sysfs::read(z.join("type")).unwrap_or_else(|| "zone".into());
                temps.push(Temp {
                    chip: "Thermal zone".into(),
                    label: ty,
                    file: SysFile::open(z.join("temp")),
                    crit: None,
                    scale: 1000.0,
                });
            }
        }
        temps.sort_by(|a, b| a.chip.cmp(&b.chip).then(sysfs::natural_cmp(&a.label, &b.label)));
        Self { temps, fans }
    }

    pub fn sample(&mut self) -> SensorSnap {
        let mut s = SensorSnap::default();
        for t in &self.temps {
            if let Some(v) = t.file.read_f32(t.scale).filter(|v| *v > -40.0 && *v < 200.0) {
                s.temps.push(TempReading {
                    chip: t.chip.clone(),
                    label: t.label.clone(),
                    value: v,
                    crit: t.crit,
                });
            }
        }
        // Unlabelled headers that never spun are empty sockets on desktop boards. They are hidden only
        // when some other fan does report, so a laptop whose fans are simply stopped still shows them.
        let mut keep = Vec::new();
        for f in &mut self.fans {
            let Some(rpm) = f.file.read_f32(1.0) else { continue };
            if rpm > 60_000.0 {
                continue; // disconnected tachometer
            }
            f.seen_max = f.seen_max.max(rpm);
            keep.push(f.labelled || f.seen_max > 0.0);
            s.fans.push(FanReading {
                label: f.label.clone(),
                rpm,
                max: f.hw_max.unwrap_or(f.seen_max.max(2500.0)),
            });
        }
        if keep.iter().any(|&k| k) {
            let mut it = keep.into_iter();
            s.fans.retain(|_| it.next().unwrap_or(true));
        }
        s
    }
}

/// Paths are kept for `glanz --probe`.
pub fn hwmon_chips() -> Vec<(String, PathBuf)> {
    sysfs::list("/sys/class/hwmon")
        .into_iter()
        .map(|h| (sysfs::read(h.join("name")).unwrap_or_default(), h))
        .collect()
}
