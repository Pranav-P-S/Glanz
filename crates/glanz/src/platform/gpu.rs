//! GPUs: NVIDIA (NVML), AMD (amdgpu sysfs + hwmon), Intel (i915 and xe), and any other DRM device
//! through devfreq / hwmon (Mali, Adreno, Apple, VideoCore...).
//!
//! Discrete GPUs that use runtime power management are never woken just to be measured: their
//! `power/runtime_status` is read first (that costs nothing), and while the GPU is awake but idle the
//! sampler stops polling it for a while so the driver can put it back to sleep.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::{Clock, PerformanceState, TemperatureSensor};
use nvml_wrapper::enums::device::UsedGpuMemory;

use super::sysfs::{self, SysFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuKind {
    Integrated,
    Discrete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuState {
    /// Readings are live.
    #[default]
    Active,
    /// Powered down by runtime PM (D3cold); nothing is read.
    Sleeping,
    /// Awake but idle: polling is paused so it can go back to sleep.
    Resting,
    /// The driver exposes nothing we can read (e.g. NVIDIA without NVML).
    NoData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Nvml,
    Amdgpu,
    I915,
    Xe,
    /// Only clocks (devfreq) and/or hwmon.
    Generic,
}

#[derive(Debug, Clone)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: GpuVendor,
    pub kind: GpuKind,
    pub driver: String,
    pub backend: Backend,
    /// PCI address ("0000:02:00.0") for PCI devices.
    pub pci: Option<String>,
    pub device: PathBuf,
    /// Has runtime PM, so it may be asleep.
    pub runtime_pm: bool,
    /// Utilisation can be measured (otherwise the UI shows clock speed relative to max instead).
    pub has_util: bool,
}

#[derive(Debug, Clone, Default)]
pub struct GpuSnap {
    pub state: GpuState,
    pub util: Option<f32>,
    /// GiB
    pub vram_used: Option<f32>,
    pub vram_total: Option<f32>,
    /// GiB of system memory mapped for the GPU (AMD GTT), useful for APUs.
    pub gtt_used: Option<f32>,
    pub temp: Option<f32>,
    /// Critical / slowdown temperature, used as the gauge maximum.
    pub temp_crit: Option<f32>,
    pub power_w: Option<f32>,
    pub power_cap: Option<f32>,
    pub mhz: Option<f32>,
    pub max_mhz: Option<f32>,
    pub mem_mhz: Option<f32>,
    pub enc: Option<f32>,
    pub dec: Option<f32>,
    pub pstate: Option<u32>,
    pub throttled: bool,
    pub fan_rpm: Option<f32>,
    pub fan_pct: Option<f32>,
    /// An application (not just the display server) holds the GPU.
    pub in_use: bool,
}

fn platform_name(driver: &str) -> String {
    match driver {
        "panfrost" | "panthor" | "lima" => "Arm Mali".into(),
        "msm" | "msm_drm" => "Qualcomm Adreno".into(),
        "v3d" | "vc4" => "Broadcom VideoCore".into(),
        "asahi" => "Apple GPU".into(),
        "etnaviv" => "Vivante GPU".into(),
        "virtio_gpu" | "virtio-gpu" => "Virtio GPU".into(),
        "vmwgfx" => "VMware SVGA".into(),
        "nouveau" => "NVIDIA (nouveau)".into(),
        d => format!("{d} GPU"),
    }
}

/// Framebuffer-only or emulated display devices: nothing to monitor.
fn is_display_only(driver: &str) -> bool {
    matches!(
        driver,
        "simpledrm"
            | "simple-framebuffer"
            | "efifb"
            | "bochs-drm"
            | "bochs"
            | "qxl"
            | "cirrus"
            | "vboxvideo"
            | "hyperv_drm"
            | "ast"
            | "mgag200"
    )
}

fn nvidia_model(pci: &str) -> Option<String> {
    // Served from cached data by the driver: reading it does not wake the GPU.
    let info = sysfs::read(format!("/proc/driver/nvidia/gpus/{pci}/information"))?;
    let m = info.lines().find_map(|l| l.strip_prefix("Model:"))?.trim();
    Some(m.trim_start_matches("NVIDIA ").to_string()).filter(|s| !s.is_empty())
}

fn hwmon_of(device: &Path) -> Option<PathBuf> {
    sysfs::list(device.join("hwmon")).into_iter().next()
}

pub fn probe(cpu_vendor: &str) -> Vec<GpuInfo> {
    let mut out: Vec<GpuInfo> = Vec::new();
    // PCI display controllers (class 0x03xxxx), whether or not a DRM driver is bound.
    for dev in sysfs::list("/sys/bus/pci/devices") {
        let class = sysfs::read(dev.join("class")).unwrap_or_default();
        if !class.starts_with("0x03") {
            continue;
        }
        let driver = sysfs::link_name(dev.join("driver")).unwrap_or_default();
        if driver.is_empty() || is_display_only(&driver) {
            continue;
        }
        let vid = sysfs::hex_u16(dev.join("vendor")).unwrap_or(0);
        let did = sysfs::hex_u16(dev.join("device")).unwrap_or(0);
        let pci = sysfs::file_name(&dev);
        let vendor = match vid {
            0x10de => GpuVendor::Nvidia,
            0x1002 => GpuVendor::Amd,
            0x8086 => GpuVendor::Intel,
            _ => GpuVendor::Other,
        };
        let device = std::fs::canonicalize(&dev).unwrap_or(dev.clone());
        let backend = match driver.as_str() {
            "nvidia" => Backend::Nvml,
            "amdgpu" if device.join("gpu_busy_percent").exists() => Backend::Amdgpu,
            "i915" => Backend::I915,
            "xe" => Backend::Xe,
            _ => Backend::Generic,
        };
        let kind = match (vendor, backend) {
            (GpuVendor::Nvidia, _) => GpuKind::Discrete,
            // amdgpu hides the PCIe link attributes on APUs.
            (GpuVendor::Amd, Backend::Amdgpu) => {
                if device.join("pp_dpm_pcie").exists() || (cpu_vendor != "AMD") {
                    GpuKind::Discrete
                } else {
                    GpuKind::Integrated
                }
            }
            (GpuVendor::Intel, _) => {
                if pci.starts_with("0000:00:") {
                    GpuKind::Integrated
                } else {
                    GpuKind::Discrete
                }
            }
            _ if class.starts_with("0x0302") => GpuKind::Discrete,
            _ => GpuKind::Integrated,
        };
        let mut name = if vendor == GpuVendor::Nvidia { nvidia_model(&pci) } else { None }
            .or_else(|| sysfs::pci_name(vid, did))
            .unwrap_or_else(|| platform_name(&driver));
        if vendor == GpuVendor::Intel && !name.contains("Intel") && !name.contains("Arc") {
            name = format!("Intel {name}");
        }
        if vendor == GpuVendor::Amd && !name.contains("Radeon") && !name.contains("AMD") {
            name = format!("AMD {name}");
        }
        let runtime_pm = kind == GpuKind::Discrete && device.join("power/runtime_status").exists();
        let has_util = match backend {
            Backend::Nvml | Backend::Amdgpu | Backend::I915 | Backend::Xe => true,
            Backend::Generic => false,
        };
        out.push(GpuInfo {
            name,
            vendor,
            kind,
            driver,
            backend,
            pci: Some(pci),
            device,
            runtime_pm,
            has_util,
        });
    }
    // Non-PCI GPUs (ARM SoCs, Apple Silicon): DRM render nodes backed by a platform device.
    for card in sysfs::list("/sys/class/drm") {
        let n = sysfs::file_name(&card);
        if !n.starts_with("card") || n.contains('-') {
            continue;
        }
        let Ok(device) = std::fs::canonicalize(card.join("device")) else { continue };
        if out.iter().any(|g| g.device == device) || device.to_string_lossy().contains("/pci") {
            continue;
        }
        let driver = sysfs::link_name(device.join("driver")).unwrap_or_default();
        if driver.is_empty()
            || is_display_only(&driver)
            || matches!(
                driver.as_str(),
                "vc4-drm" | "imx-drm" | "rockchip-drm" | "sun4i-drm" | "meson-drm" | "mediatek-drm"
            )
        {
            continue; // display controllers on SoCs; the GPU is a separate device
        }
        out.push(GpuInfo {
            name: platform_name(&driver),
            vendor: GpuVendor::Other,
            kind: GpuKind::Integrated,
            driver,
            backend: Backend::Generic,
            pci: None,
            device,
            runtime_pm: false,
            has_util: false,
        });
    }
    // Discrete first, then integrated; stable within a kind.
    out.sort_by_key(|g| (g.kind != GpuKind::Discrete, g.pci.clone()));
    out
}

// ---- sampling ---------------------------------------------------------------------------------------

const IDLE_BEFORE_REST_S: f64 = 5.0;
const REST_S: f64 = 20.0;

struct HwmonFiles {
    temp: SysFile,
    temp_crit: Option<f32>,
    power: SysFile,
    power_cap: SysFile,
    energy: SysFile,
    fan: SysFile,
    sclk: SysFile,
    mclk: SysFile,
}

impl HwmonFiles {
    fn open(dir: Option<PathBuf>) -> Self {
        let f = |name: &str| dir.as_ref().map(|d| SysFile::open(d.join(name))).unwrap_or_default();
        // amdgpu: power1_average on older ASICs, power1_input on RDNA3 and later
        let power = {
            let a = f("power1_average");
            if a.ok() { a } else { f("power1_input") }
        };
        Self {
            temp: f("temp1_input"),
            temp_crit: dir.as_ref().and_then(|d| sysfs::hwmon_temp_limit(&d.join("temp1_input"))),
            power,
            power_cap: f("power1_cap"),
            energy: f("energy1_input"),
            fan: f("fan1_input"),
            sclk: f("freq1_input"),
            mclk: f("freq2_input"),
        }
    }
}

struct One {
    runtime: SysFile,
    // amdgpu
    busy: SysFile,
    vram_used: SysFile,
    vram_total: SysFile,
    gtt_used: SysFile,
    // intel
    idle_ms: SysFile,
    act_mhz: SysFile,
    max_mhz: Option<f32>,
    throttle: SysFile,
    prev_idle: Option<(i64, f64)>,
    // devfreq
    devfreq_cur: SysFile,
    // common
    hw: HwmonFiles,
    prev_energy: Option<(i64, f64)>,
    idle_since: Option<f64>,
    rest_until: f64,
}

pub struct GpuSampler {
    gpus: Vec<(GpuInfo, One)>,
    nvml: Option<Nvml>,
    nvml_failed_until: f64,
    /// NVML device index per GPU (by PCI address)
    nv_index: HashMap<String, u32>,
    /// pid -> MiB of GPU memory (NVIDIA only)
    pub proc_vram: HashMap<u32, f32>,
    /// pid -> % of an NVIDIA GPU's shader time (NVML process utilisation)
    pub proc_util: HashMap<u32, f32>,
    /// NVML's last-seen timestamp per device index, so each call returns only new samples
    nv_util_ts: HashMap<u32, u64>,
    /// Last full NVML reading per device: values that change slowly are only re-read once a second.
    nv_last: HashMap<u32, GpuSnap>,
    /// Power cap and maximum clock per device, and when they were read (they change very rarely).
    nv_static: HashMap<u32, (Option<f32>, Option<f32>, f64)>,
}

fn max_sclk(dev: &Path) -> Option<f32> {
    // "0: 500Mhz\n1: 1800Mhz *\n2: 2500Mhz"
    let t = sysfs::read(dev.join("pp_dpm_sclk"))?;
    t.lines()
        .filter_map(|l| {
            let v = l.split(':').nth(1)?.trim();
            v.trim_end_matches(" *")
                .trim_end_matches("Mhz")
                .trim_end_matches("MHz")
                .trim()
                .parse::<f32>()
                .ok()
        })
        .reduce(f32::max)
}

impl GpuSampler {
    pub fn new(gpus: &[GpuInfo]) -> Self {
        let gpus = gpus
            .iter()
            .map(|g| {
                let d = &g.device;
                let card = sysfs::list(d.join("drm")).into_iter().find(|c| {
                    let n = sysfs::file_name(c);
                    n.starts_with("card") && !n.contains('-')
                });
                let mut one = One {
                    runtime: if g.runtime_pm {
                        SysFile::open(d.join("power/runtime_status"))
                    } else {
                        SysFile::default()
                    },
                    busy: SysFile::default(),
                    vram_used: SysFile::default(),
                    vram_total: SysFile::default(),
                    gtt_used: SysFile::default(),
                    idle_ms: SysFile::default(),
                    act_mhz: SysFile::default(),
                    max_mhz: None,
                    throttle: SysFile::default(),
                    prev_idle: None,
                    devfreq_cur: SysFile::default(),
                    hw: HwmonFiles::open(hwmon_of(d)),
                    prev_energy: None,
                    idle_since: None,
                    rest_until: 0.0,
                };
                match g.backend {
                    Backend::Amdgpu => {
                        one.busy = SysFile::open(d.join("gpu_busy_percent"));
                        one.vram_used = SysFile::open(d.join("mem_info_vram_used"));
                        one.vram_total = SysFile::open(d.join("mem_info_vram_total"));
                        one.gtt_used = SysFile::open(d.join("mem_info_gtt_used"));
                        one.max_mhz = max_sclk(d);
                    }
                    Backend::I915 => {
                        if let Some(card) = &card {
                            let gt = card.join("gt/gt0");
                            let pick = |a: &str, b: &str| {
                                let f = SysFile::open(gt.join(a));
                                if f.ok() { f } else { SysFile::open(card.join(b)) }
                            };
                            one.idle_ms = pick("rc6_residency_ms", "power/rc6_residency_ms");
                            one.act_mhz = pick("rps_act_freq_mhz", "gt_act_freq_mhz");
                            one.max_mhz = pick("rps_RP0_freq_mhz", "gt_RP0_freq_mhz").read_f32(1.0);
                            one.throttle = SysFile::open(gt.join("throttle_reason_status"));
                        }
                    }
                    Backend::Xe => {
                        let gt = d.join("tile0/gt0");
                        one.idle_ms = SysFile::open(gt.join("gtidle/idle_residency_ms"));
                        one.act_mhz = SysFile::open(gt.join("freq0/act_freq"));
                        one.max_mhz = SysFile::open(gt.join("freq0/rp0_freq")).read_f32(1.0);
                    }
                    Backend::Generic => {
                        // devfreq whose parent is this device
                        for df in sysfs::list("/sys/class/devfreq") {
                            if std::fs::canonicalize(df.join("device")).ok().as_deref() == Some(d.as_path()) {
                                one.devfreq_cur = SysFile::open(df.join("cur_freq"));
                                one.max_mhz = sysfs::read_num::<f32>(df.join("max_freq")).map(|v| v / 1e6);
                                break;
                            }
                        }
                    }
                    Backend::Nvml => {}
                }
                (g.clone(), one)
            })
            .collect();
        Self {
            gpus,
            nvml: None,
            nvml_failed_until: 0.0,
            nv_index: HashMap::new(),
            proc_vram: HashMap::new(),
            proc_util: HashMap::new(),
            nv_util_ts: HashMap::new(),
            nv_last: HashMap::new(),
            nv_static: HashMap::new(),
        }
    }

    /// `slow` is true about once a second; per-process data and slowly changing values are only read then.
    pub fn sample(&mut self, t: f64, slow: bool) -> Vec<GpuSnap> {
        if slow {
            self.proc_vram.clear();
            self.proc_util.clear();
        }
        let mut out = Vec::with_capacity(self.gpus.len());
        let mut nvidia_awake = false;
        for i in 0..self.gpus.len() {
            let snap = self.sample_one(i, t, slow);
            if self.gpus[i].0.backend == Backend::Nvml && snap.state == GpuState::Active {
                nvidia_awake = true;
            }
            out.push(snap);
        }
        // Release NVML once no NVIDIA GPU needs it, so runtime PM can suspend the device.
        if !nvidia_awake && self.nvml.is_some() {
            self.nvml = None;
            self.nv_last.clear();
            self.nv_static.clear();
        }
        out
    }

    fn runtime_asleep(one: &One) -> bool {
        one.runtime.ok() && one.runtime.read_str().is_some_and(|s| s != "active")
    }

    fn sample_one(&mut self, i: usize, t: f64, slow: bool) -> GpuSnap {
        let (info, one) = (&self.gpus[i].0, &self.gpus[i].1);
        let backend = info.backend;
        let runtime_pm = info.runtime_pm;
        if Self::runtime_asleep(one) {
            let one = &mut self.gpus[i].1;
            one.idle_since = None;
            one.prev_idle = None;
            one.prev_energy = None;
            return GpuSnap { state: GpuState::Sleeping, ..Default::default() };
        }
        if runtime_pm && t < one.rest_until {
            return GpuSnap { state: GpuState::Resting, ..Default::default() };
        }
        let mut s = match backend {
            Backend::Nvml => self.sample_nvml(i, t, slow),
            _ => self.sample_sysfs(i, t),
        };
        // Idle detection for GPUs that can sleep: stop polling after a few idle seconds.
        let one = &mut self.gpus[i].1;
        if runtime_pm && s.state == GpuState::Active {
            let busy = s.in_use
                || s.util.unwrap_or(0.0) > 0.5
                || s.enc.unwrap_or(0.0) > 0.0
                || s.dec.unwrap_or(0.0) > 0.0;
            if busy {
                one.idle_since = None;
            } else {
                let since = *one.idle_since.get_or_insert(t);
                if t - since >= IDLE_BEFORE_REST_S {
                    one.idle_since = None;
                    one.rest_until = t + REST_S;
                    s.state = GpuState::Resting;
                }
            }
        }
        s
    }

    fn sample_sysfs(&mut self, i: usize, t: f64) -> GpuSnap {
        let backend = self.gpus[i].0.backend;
        let one = &mut self.gpus[i].1;
        const GIB: f32 = 1_073_741_824.0;
        let mut s = GpuSnap { state: GpuState::Active, max_mhz: one.max_mhz, ..Default::default() };
        match backend {
            Backend::Amdgpu => {
                s.util = one.busy.read_f32(1.0);
                s.vram_used = one.vram_used.read_f32(GIB);
                s.vram_total = one.vram_total.read_f32(GIB);
                s.gtt_used = one.gtt_used.read_f32(GIB);
                s.mhz = one.hw.sclk.read_f32(1e6);
                s.mem_mhz = one.hw.mclk.read_f32(1e6);
            }
            Backend::I915 | Backend::Xe => {
                if let Some(idle) = one.idle_ms.read_i64() {
                    if let Some((pi, pt)) = one.prev_idle {
                        let span = (t - pt) * 1000.0;
                        if span > 0.0 {
                            s.util =
                                Some((100.0 * (1.0 - (idle - pi) as f64 / span)).clamp(0.0, 100.0) as f32);
                        }
                    }
                    one.prev_idle = Some((idle, t));
                }
                s.mhz = one.act_mhz.read_f32(1.0);
                s.throttled = one.throttle.read_i64().unwrap_or(0) > 0;
            }
            _ => {
                s.mhz = one.devfreq_cur.read_f32(1e6).or_else(|| one.hw.sclk.read_f32(1e6));
            }
        }
        s.temp = one.hw.temp.read_f32(1000.0).filter(|&v| v > 0.0 && v < 150.0);
        s.temp_crit = one.hw.temp_crit;
        s.power_w = one.hw.power.read_f32(1e6);
        if s.power_w.is_none()
            && let Some(e) = one.hw.energy.read_i64()
        {
            if let Some((pe, pt)) = one.prev_energy
                && t > pt
                && e >= pe
            {
                s.power_w = Some(((e - pe) as f64 / 1e6 / (t - pt)) as f32);
            }
            one.prev_energy = Some((e, t));
        }
        s.power_cap = one.hw.power_cap.read_f32(1e6).filter(|&w| w > 0.0);
        s.fan_rpm = one.hw.fan.read_f32(1.0);
        if s.util.is_none() && s.mhz.is_none() && s.temp.is_none() {
            s.state = GpuState::NoData;
        }
        s
    }

    fn nv_device_index(&mut self, pci: &str) -> Option<u32> {
        if let Some(&i) = self.nv_index.get(pci) {
            return Some(i);
        }
        let nvml = self.nvml.as_ref()?;
        let n = nvml.device_count().ok()?;
        let tail = pci.to_ascii_lowercase();
        let tail = tail.split_once(':').map_or(tail.as_str(), |(_, r)| r).to_string(); // "02:00.0"
        for k in 0..n {
            if let Ok(d) = nvml.device_by_index(k)
                && let Ok(p) = d.pci_info()
                && p.bus_id.to_ascii_lowercase().ends_with(&tail)
            {
                self.nv_index.insert(pci.to_string(), k);
                return Some(k);
            }
        }
        None
    }

    /// NVML calls are driver ioctls costing real CPU time, so each value is read only as often as it
    /// meaningfully changes: load, memory, temperature, power and clock every sample; fan, P-state,
    /// encoder/decoder and the process lists once a second; power cap and max clock every 30 s.
    fn sample_nvml(&mut self, i: usize, t: f64, slow: bool) -> GpuSnap {
        if self.nvml.is_none() {
            if t < self.nvml_failed_until {
                return GpuSnap { state: GpuState::NoData, ..Default::default() };
            }
            match Nvml::init() {
                Ok(n) => self.nvml = Some(n),
                Err(e) => {
                    log::debug!("NVML unavailable: {e}");
                    self.nvml_failed_until = t + 30.0;
                    return GpuSnap { state: GpuState::NoData, ..Default::default() };
                }
            }
        }
        let pci = self.gpus[i].0.pci.clone().unwrap_or_default();
        let Some(idx) = self.nv_device_index(&pci) else {
            return GpuSnap { state: GpuState::NoData, ..Default::default() };
        };
        let nvml = self.nvml.as_ref().expect("initialised above");
        let Ok(d) = nvml.device_by_index(idx) else {
            return GpuSnap { state: GpuState::NoData, ..Default::default() };
        };
        const GIB: f32 = 1_073_741_824.0;
        let mut s = GpuSnap { state: GpuState::Active, ..Default::default() };
        if let Ok(u) = d.utilization_rates() {
            s.util = Some(u.gpu as f32);
        }
        if let Ok(m) = d.memory_info() {
            s.vram_used = Some(m.used as f32 / GIB);
            s.vram_total = Some(m.total as f32 / GIB);
        }
        s.temp = d.temperature(TemperatureSensor::Gpu).ok().map(|v| v as f32);
        s.power_w = d.power_usage().ok().map(|mw| mw as f32 / 1000.0);
        s.mhz = d.clock_info(Clock::Graphics).ok().map(|v| v as f32);

        let fresh = self.nv_static.get(&idx).is_some_and(|st| t - st.2 < 30.0);
        if !fresh {
            let cap = d.enforced_power_limit().ok().map(|mw| mw as f32 / 1000.0);
            let max = d.max_clock_info(Clock::Graphics).ok().map(|v| v as f32);
            self.nv_static.insert(idx, (cap, max, t));
        }
        let (cap, max, _) = self.nv_static[&idx];
        s.power_cap = cap;
        s.max_mhz = max;

        let last = self.nv_last.get(&idx);
        if !slow && let Some(l) = last {
            s.mem_mhz = l.mem_mhz;
            s.enc = l.enc;
            s.dec = l.dec;
            s.pstate = l.pstate;
            s.fan_pct = l.fan_pct;
            s.in_use = l.in_use;
            return s;
        }
        s.mem_mhz = d.clock_info(Clock::Memory).ok().map(|v| v as f32);
        s.enc = d.encoder_utilization().ok().map(|u| u.utilization as f32);
        s.dec = d.decoder_utilization().ok().map(|u| u.utilization as f32);
        s.pstate = d.performance_state().ok().and_then(pstate_num);
        s.fan_pct = d.fan_speed(0).ok().map(|v| v as f32);
        let mut busy_proc = false;
        for list in [d.running_compute_processes(), d.running_graphics_processes()].into_iter().flatten() {
            for p in list {
                if let UsedGpuMemory::Used(b) = p.used_gpu_memory {
                    *self.proc_vram.entry(p.pid).or_insert(0.0) += b as f32 / 1_048_576.0;
                }
                // The display server always holds the dGPU in hybrid mode; that alone is not work.
                let comm = sysfs::read(format!("/proc/{}/comm", p.pid)).unwrap_or_default();
                if !matches!(comm.as_str(), "Xorg" | "Xwayland" | "gnome-shell" | "kwin_wayland" | "kwin_x11")
                {
                    busy_proc = true;
                }
            }
        }
        s.in_use = busy_proc;
        // per-process shader utilisation (samples newer than the last call)
        let last_ts = self.nv_util_ts.get(&idx).copied().unwrap_or(0);
        if let Ok(samples) = d.process_utilization_stats(last_ts) {
            let mut newest = last_ts;
            for p in samples {
                newest = newest.max(p.timestamp);
                let v = self.proc_util.entry(p.pid).or_insert(0.0);
                *v = v.max(p.sm_util as f32);
            }
            self.nv_util_ts.insert(idx, newest);
        }
        self.nv_last.insert(idx, s.clone());
        s
    }
}

fn pstate_num(p: PerformanceState) -> Option<u32> {
    use PerformanceState::*;
    Some(match p {
        Zero => 0,
        One => 1,
        Two => 2,
        Three => 3,
        Four => 4,
        Five => 5,
        Six => 6,
        Seven => 7,
        Eight => 8,
        Nine => 9,
        Ten => 10,
        Eleven => 11,
        Twelve => 12,
        Thirteen => 13,
        Fourteen => 14,
        Fifteen => 15,
        Unknown => return None,
    })
}
