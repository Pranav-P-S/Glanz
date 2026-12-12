//! NPUs exposed through the DRM accel subsystem (/sys/class/accel). Intel's intel_vpu driver reports
//! busy time, clocks and memory; other drivers (amdxdna, ...) are listed without live metrics.

use std::path::PathBuf;

use super::sysfs::{self, SysFile};

#[derive(Debug, Clone)]
pub struct NpuInfo {
    pub name: String,
    pub driver: String,
    pub device: PathBuf,
    pub has_metrics: bool,
}

#[derive(Debug, Clone, Default)]
pub struct NpuSnap {
    pub busy: f32,
    pub awake: bool,
    pub mhz: f32,
    pub max_mhz: f32,
    pub mem_mb: f32,
}

pub fn probe() -> Option<NpuInfo> {
    for acc in sysfs::list("/sys/class/accel") {
        let Ok(device) = std::fs::canonicalize(acc.join("device")) else { continue };
        let driver = sysfs::link_name(device.join("driver")).unwrap_or_default();
        let name = match driver.as_str() {
            "intel_vpu" => "Intel NPU".to_string(),
            "amdxdna" => "AMD XDNA NPU".to_string(),
            "qaic" => "Qualcomm Cloud AI".to_string(),
            "habanalabs" => "Intel Gaudi".to_string(),
            "ivpu" => "Intel NPU".to_string(),
            _ => {
                let vid = sysfs::hex_u16(device.join("vendor"));
                let did = sysfs::hex_u16(device.join("device"));
                match (vid, did) {
                    (Some(v), Some(d)) => {
                        sysfs::pci_name(v, d).unwrap_or_else(|| format!("{driver} accelerator"))
                    }
                    _ => format!("{driver} accelerator"),
                }
            }
        };
        let has_metrics = device.join("npu_busy_time_us").exists();
        return Some(NpuInfo { name, driver, device, has_metrics });
    }
    None
}

pub struct NpuSampler {
    busy: SysFile,
    freq: SysFile,
    max: SysFile,
    mem: SysFile,
    runtime: SysFile,
    prev: Option<(i64, f64)>,
}

impl NpuSampler {
    pub fn new(info: &NpuInfo) -> Self {
        let d = &info.device;
        Self {
            busy: SysFile::open(d.join("npu_busy_time_us")),
            freq: SysFile::open(d.join("npu_current_frequency_mhz")),
            max: SysFile::open(d.join("npu_max_frequency_mhz")),
            mem: SysFile::open(d.join("npu_memory_utilization")),
            runtime: SysFile::open(d.join("power/runtime_status")),
            prev: None,
        }
    }

    pub fn sample(&mut self, t: f64) -> NpuSnap {
        let mut s = NpuSnap {
            awake: self.runtime.read_str().is_none_or(|r| r == "active"),
            max_mhz: self.max.read_f32(1.0).unwrap_or(0.0),
            mem_mb: self.mem.read_f32(1_048_576.0).unwrap_or(0.0),
            ..Default::default()
        };
        if let Some(b) = self.busy.read_i64() {
            if let Some((pb, pt)) = self.prev {
                let span = (t - pt) * 1e6;
                if span > 0.0 {
                    s.busy = ((b - pb) as f64 / span * 100.0).clamp(0.0, 100.0) as f32;
                }
            }
            self.prev = Some((b, t));
        }
        // the clock is only meaningful (and only read) while the NPU is powered
        if s.awake {
            s.mhz = self.freq.read_f32(1.0).unwrap_or(0.0);
        }
        s
    }
}
