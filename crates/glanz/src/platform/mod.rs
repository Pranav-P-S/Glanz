//! Hardware discovery and sampling.
//!
//! Everything is probed once at start-up ([`Hardware::probe`]) from procfs, sysfs and (for NVIDIA)
//! NVML, so the UI only shows what this machine actually has. A background thread then samples at 4 Hz
//! and publishes a [`Snapshot`] plus a short [`HistPoint`] history for the graphs. Nothing here needs
//! root, and a sleeping discrete GPU is never woken just to be measured.

pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod memory;
pub mod net;
pub mod npu;
pub mod power;
pub mod procs;
pub mod readings;
pub mod sampler;
pub mod sensors;
pub mod sysfs;
pub mod system;

pub use sampler::Sampler;

/// Seconds of history kept for graphs (at the default 4 Hz).
pub const HISTORY_SECS: f64 = 150.0;

/// Everything discovered at start-up. Immutable afterwards (shared with the UI through an `Arc`).
#[derive(Debug, Clone, Default)]
pub struct Hardware {
    pub system: system::SystemInfo,
    pub cpu: cpu::CpuInfo,
    pub gpus: Vec<gpu::GpuInfo>,
    pub npu: Option<npu::NpuInfo>,
    pub disks: Vec<disk::DiskInfo>,
    pub net: net::NetInfo,
    pub power: power::PowerInfo,
}

impl Hardware {
    pub fn probe() -> Self {
        let cpu = cpu::CpuInfo::probe();
        Self {
            system: system::SystemInfo::probe(),
            gpus: gpu::probe(&cpu.vendor),
            cpu,
            npu: npu::probe(),
            disks: disk::probe(),
            net: net::NetInfo::probe(),
            power: power::PowerInfo::probe(),
        }
    }

    /// Index of the GPU shown in the big GPU card: the first discrete one, else the first with metrics.
    pub fn primary_gpu(&self) -> Option<usize> {
        self.gpus
            .iter()
            .position(|g| g.kind == gpu::GpuKind::Discrete)
            .or_else(|| (!self.gpus.is_empty()).then_some(0))
    }
}

/// One sample of everything that changes.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub t: f64,
    pub cpu: cpu::CpuSnap,
    pub mem: memory::MemSnap,
    pub gpus: Vec<gpu::GpuSnap>,
    pub npu: Option<npu::NpuSnap>,
    pub disks: Vec<disk::DiskSnap>,
    pub fs: Vec<disk::FsSnap>,
    pub net: net::NetSnap,
    pub sensors: sensors::SensorSnap,
    pub power: power::PowerSnap,
    pub uptime: f64,
    pub self_cpu: f32,
    pub self_mb: f32,
}

/// Maximum number of GPUs whose history is kept for graphs.
pub const MAX_GPU_HIST: usize = 4;

/// The few numbers graphs need, kept for [`HISTORY_SECS`].
#[derive(Debug, Clone, Copy, Default)]
pub struct HistPoint {
    pub t: f64,
    pub cpu: f32,
    pub cpu_p: f32,
    pub cpu_e: f32,
    pub mem: f32,
    pub gpu: [f32; MAX_GPU_HIST],
    pub vram: [f32; MAX_GPU_HIST],
    pub npu: f32,
    pub disk_r: f32,
    pub disk_w: f32,
    pub net_rx: f32,
    pub net_tx: f32,
    pub bat_w: f32,
    pub bat_pct: f32,
}

impl HistPoint {
    pub fn from_snapshot(s: &Snapshot) -> Self {
        let mut h = HistPoint {
            t: s.t,
            cpu: s.cpu.total,
            cpu_p: s.cpu.p,
            cpu_e: s.cpu.e,
            mem: if s.mem.total > 0.0 { 100.0 * s.mem.used / s.mem.total } else { 0.0 },
            npu: s.npu.as_ref().map_or(0.0, |n| n.busy),
            disk_r: s.disks.iter().map(|d| d.read).sum(),
            disk_w: s.disks.iter().map(|d| d.write).sum(),
            net_rx: s.net.rx,
            net_tx: s.net.tx,
            bat_w: s.power.watts,
            bat_pct: s.power.percent,
            ..Default::default()
        };
        for (i, g) in s.gpus.iter().take(MAX_GPU_HIST).enumerate() {
            h.gpu[i] = g.util.unwrap_or(0.0);
            h.vram[i] = match (g.vram_used, g.vram_total) {
                (Some(u), Some(t)) if t > 0.0 => 100.0 * u / t,
                _ => 0.0,
            };
        }
        h
    }
}

pub fn now_s() -> f64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f64()
}
