//! Batteries, AC adapters and battery charge control.
//!
//! Charge control is detected from what the kernel exposes, in order of preference:
//! 1. `charge_control_end_threshold` (+ `_start_threshold`): ThinkPad, ASUS, Dell, Huawei, LG, Toshiba,
//!    Samsung Galaxy Book, System76, MSI (msi-ec), Framework (cros_charge-control), Apple Silicon (macsmc)…
//! 2. `charge_types` (kernel 6.14+): Lenovo IdeaPad/Legion "Long_Life", Dell "Adaptive"/"Custom"…
//! 3. legacy `ideapad_acpi/*/conservation_mode` on older kernels.
//!
//! Writing any of these needs root and goes through `glanz-helper` (see `control::privileged`).

use std::path::PathBuf;

use super::sysfs::{self, SysFile};

#[derive(Debug, Clone, PartialEq)]
pub enum ChargeControl {
    Threshold {
        battery: String,
        has_start: bool,
        /// Values offered in the menu. Some firmware only accepts a few (LG, Toshiba: 80 and 100).
        presets: Vec<u8>,
        driver: Option<String>,
    },
    Types {
        battery: String,
        choices: Vec<String>,
    },
    Conservation {
        path: PathBuf,
    },
}

#[derive(Debug, Clone, Default)]
pub struct PowerInfo {
    pub batteries: Vec<String>,
    pub battery_model: String,
    pub has_ac_adapter: bool,
    pub charge: Vec<ChargeControl>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BatStatus {
    Charging,
    Discharging,
    Full,
    /// Plugged in but held (charge limit reached, or the firmware is pausing).
    NotCharging,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default)]
pub struct PowerSnap {
    pub present: bool,
    pub percent: f32,
    /// Positive while charging, negative while discharging.
    pub watts: f32,
    pub status: BatStatus,
    pub on_ac: bool,
    pub time_left_h: Option<f32>,
    pub health: Option<f32>,
    pub cycles: Option<u32>,
    pub temp: Option<f32>,
    pub energy_full_wh: Option<f32>,
    pub limit_end: Option<u8>,
    pub limit_start: Option<u8>,
    pub charge_type: Option<String>,
    pub conservation: Option<bool>,
}

impl PowerSnap {
    /// The charge level the battery will stop at, if limited.
    pub fn effective_limit(&self) -> Option<u8> {
        if let Some(e) = self.limit_end.filter(|&e| e < 100) {
            return Some(e);
        }
        None
    }

    /// Battery protection of any kind is active.
    pub fn protected(&self) -> bool {
        self.effective_limit().is_some()
            || self.conservation == Some(true)
            || self
                .charge_type
                .as_deref()
                .is_some_and(|t| t == "Long_Life" || t == "Adaptive" || t == "Custom")
    }
}

const PSU: &str = "/sys/class/power_supply";

fn is_system_battery(dir: &std::path::Path) -> bool {
    let name = sysfs::file_name(dir);
    sysfs::read(dir.join("type")).as_deref() == Some("Battery")
        && sysfs::read(dir.join("scope")).as_deref() != Some("Device")
        && !name.starts_with("hid")
        && !name.contains("hidpp")
        && !name.starts_with("ps-controller")
        && !name.starts_with("wacom")
}

fn loaded(module: &str) -> bool {
    sysfs::exists(format!("/sys/module/{module}"))
}

fn threshold_driver() -> Option<String> {
    [
        "thinkpad_acpi",
        "asus_wmi",
        "dell_laptop",
        "huawei_wmi",
        "lg_laptop",
        "toshiba_acpi",
        "samsung_galaxybook",
        "system76_acpi",
        "msi_ec",
        "cros_charge_control",
        "macsmc_power",
        "framework_laptop",
        "ideapad_laptop",
        "lenovo_wmi_other",
    ]
    .into_iter()
    .find(|m| loaded(m))
    .map(str::to_string)
}

impl PowerInfo {
    pub fn probe() -> Self {
        let mut info = PowerInfo::default();
        for dir in sysfs::list(PSU) {
            let name = sysfs::file_name(&dir);
            match sysfs::read(dir.join("type")).as_deref() {
                Some("Mains") => info.has_ac_adapter = true,
                Some("Battery") if is_system_battery(&dir) => {
                    if info.battery_model.is_empty() {
                        let m = [sysfs::read(dir.join("manufacturer")), sysfs::read(dir.join("model_name"))]
                            .into_iter()
                            .flatten()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        info.battery_model = m;
                    }
                    info.batteries.push(name);
                }
                _ => {}
            }
        }
        // One battery's controls are enough: the firmware applies them to the whole pack.
        if let Some(bat) = info.batteries.first() {
            let dir = PathBuf::from(PSU).join(bat);
            if dir.join("charge_control_end_threshold").exists() {
                let driver = threshold_driver();
                let presets = match driver.as_deref() {
                    Some("lg_laptop") | Some("toshiba_acpi") => vec![80, 100],
                    Some("huawei_wmi") => vec![40, 50, 60, 70, 80, 90, 100],
                    _ => vec![50, 60, 70, 80, 90, 100],
                };
                info.charge.push(ChargeControl::Threshold {
                    battery: bat.clone(),
                    has_start: dir.join("charge_control_start_threshold").exists(),
                    presets,
                    driver,
                });
            }
            if let Some(ct) = sysfs::read(dir.join("charge_types")) {
                let (choices, _) = sysfs::parse_choices(&ct);
                if choices.len() > 1 {
                    info.charge.push(ChargeControl::Types { battery: bat.clone(), choices });
                }
            }
        }
        let has_long_life = info.charge.iter().any(
            |c| matches!(c, ChargeControl::Types { choices, .. } if choices.iter().any(|x| x == "Long_Life")),
        );
        if !has_long_life
            && let Some(p) = sysfs::list("/sys/bus/platform/drivers/ideapad_acpi")
                .into_iter()
                .map(|d| d.join("conservation_mode"))
                .find(|p| p.exists())
        {
            info.charge.push(ChargeControl::Conservation { path: p });
        }
        info
    }
}

struct Bat {
    status: SysFile,
    capacity: SysFile,
    energy_now: SysFile,
    energy_full: SysFile,
    energy_design: SysFile,
    power_now: SysFile,
    current_now: SysFile,
    voltage_now: SysFile,
    /// µAh batteries: charge_* in µAh times the design voltage gives µWh
    charge_units: bool,
    voltage_design: Option<f32>,
    cycles: SysFile,
    temp: SysFile,
    end: SysFile,
    start: SysFile,
    types: SysFile,
}

pub struct PowerSampler {
    bats: Vec<Bat>,
    mains: Vec<SysFile>,
    conservation: SysFile,
}

impl PowerSampler {
    pub fn new(info: &PowerInfo) -> Self {
        let bats = info
            .batteries
            .iter()
            .map(|b| {
                let d = PathBuf::from(PSU).join(b);
                let f = |n: &str| SysFile::open(d.join(n));
                let charge_units = !d.join("energy_now").exists() && d.join("charge_now").exists();
                let (now, full, design) = if charge_units {
                    ("charge_now", "charge_full", "charge_full_design")
                } else {
                    ("energy_now", "energy_full", "energy_full_design")
                };
                Bat {
                    status: f("status"),
                    capacity: f("capacity"),
                    energy_now: f(now),
                    energy_full: f(full),
                    energy_design: f(design),
                    power_now: f("power_now"),
                    current_now: f("current_now"),
                    voltage_now: f("voltage_now"),
                    charge_units,
                    voltage_design: sysfs::read_num::<f32>(d.join("voltage_min_design"))
                        .or_else(|| sysfs::read_num(d.join("voltage_max_design"))),
                    cycles: f("cycle_count"),
                    temp: f("temp"),
                    end: f("charge_control_end_threshold"),
                    start: f("charge_control_start_threshold"),
                    types: f("charge_types"),
                }
            })
            .collect();
        let mains = sysfs::list(PSU)
            .into_iter()
            .filter(|d| sysfs::read(d.join("type")).as_deref() == Some("Mains"))
            .map(|d| SysFile::open(d.join("online")))
            .collect();
        let conservation = info
            .charge
            .iter()
            .find_map(|c| match c {
                ChargeControl::Conservation { path } => Some(SysFile::open(path)),
                _ => None,
            })
            .unwrap_or_default();
        Self { bats, mains, conservation }
    }

    pub fn sample(&self) -> PowerSnap {
        let mut s = PowerSnap::default();
        let (mut now_wh, mut full_wh, mut design_wh, mut watts, mut pct_sum) = (0f32, 0f32, 0f32, 0f32, 0f32);
        let mut have_energy = true;
        let mut statuses = Vec::new();
        for b in &self.bats {
            s.present = true;
            let st = match b.status.read_str().as_deref() {
                Some("Charging") => BatStatus::Charging,
                Some("Discharging") => BatStatus::Discharging,
                Some("Full") => BatStatus::Full,
                Some("Not charging") => BatStatus::NotCharging,
                _ => BatStatus::Unknown,
            };
            statuses.push(st);
            let scale =
                if b.charge_units { b.voltage_design.map(|v| 1e12 / v).unwrap_or(f32::NAN) } else { 1e6 };
            let e_now = b.energy_now.read_f32(scale);
            let e_full = b.energy_full.read_f32(scale);
            match (e_now, e_full) {
                (Some(n), Some(f)) if n.is_finite() && f.is_finite() && f > 0.0 => {
                    now_wh += n;
                    full_wh += f;
                }
                _ => have_energy = false,
            }
            if let Some(d) = b.energy_design.read_f32(scale).filter(|v| v.is_finite()) {
                design_wh += d;
            }
            pct_sum += b.capacity.read_f32(1.0).unwrap_or(0.0);
            let w = b
                .power_now
                .read_f32(1e6)
                .or_else(|| {
                    let i = b.current_now.read_f32(1e6)?;
                    let v = b.voltage_now.read_f32(1e6)?;
                    Some(i * v)
                })
                .unwrap_or(0.0)
                .abs();
            watts += match st {
                BatStatus::Discharging => -w,
                BatStatus::Charging => w,
                _ => 0.0,
            };
            if s.cycles.is_none() {
                s.cycles = b.cycles.read_i64().filter(|&c| c > 0).map(|c| c as u32);
            }
            if s.temp.is_none() {
                s.temp = b.temp.read_f32(10.0).filter(|&t| t > 0.0 && t < 90.0);
            }
            if s.limit_end.is_none() {
                s.limit_end = b.end.read_i64().map(|v| v.clamp(0, 100) as u8);
                s.limit_start = b.start.read_i64().map(|v| v.clamp(0, 100) as u8);
            }
            if s.charge_type.is_none() {
                s.charge_type = b.types.read_str().and_then(|t| sysfs::parse_choices(&t).1);
            }
        }
        if !s.present {
            s.on_ac = true;
            return s;
        }
        let n = self.bats.len() as f32;
        s.percent = if have_energy && full_wh > 0.0 { 100.0 * now_wh / full_wh } else { pct_sum / n }
            .clamp(0.0, 100.0);
        // Prefer the kernel's own capacity for a single battery: it matches what the desktop shows.
        if self.bats.len() == 1
            && let Some(c) = self.bats[0].capacity.read_f32(1.0)
        {
            s.percent = c;
        }
        s.watts = watts;
        s.status = if statuses.contains(&BatStatus::Charging) {
            BatStatus::Charging
        } else if statuses.contains(&BatStatus::Discharging) {
            BatStatus::Discharging
        } else if statuses.iter().all(|&x| x == BatStatus::Full) {
            BatStatus::Full
        } else if statuses.contains(&BatStatus::NotCharging) {
            BatStatus::NotCharging
        } else {
            BatStatus::Unknown
        };
        let mains_online = self.mains.iter().any(|m| m.read_i64() == Some(1));
        s.on_ac = mains_online
            || matches!(s.status, BatStatus::Charging | BatStatus::Full | BatStatus::NotCharging);
        if have_energy && full_wh > 0.0 {
            s.energy_full_wh = Some(full_wh);
            if design_wh > 0.0 {
                s.health = Some((100.0 * full_wh / design_wh).min(120.0));
            }
            let w = watts.abs();
            if w > 0.3 {
                s.time_left_h = match s.status {
                    BatStatus::Discharging => Some(now_wh / w),
                    BatStatus::Charging => {
                        let target = full_wh * s.effective_limit().map_or(1.0, |l| l as f32 / 100.0);
                        Some(((target - now_wh) / w).max(0.0))
                    }
                    _ => None,
                };
            }
        }
        if self.conservation.ok() {
            s.conservation = self.conservation.read_i64().map(|v| v == 1);
        }
        s
    }
}
