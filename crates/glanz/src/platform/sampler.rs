//! Background sampling thread. The UI only ever locks [`Shared`] briefly to copy what it draws.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::procs::{GpuProcInfo, ProcRow, ProcSampler, ProcSort};
use super::{
    HISTORY_SECS, Hardware, HistPoint, Snapshot, cpu, disk, gpu, memory, net, now_s, npu, power, readings,
    sensors, sysfs,
};
use crate::control::profiles::ProfileBackend;

/// State shared between the sampler thread and the UI.
pub struct Shared {
    pub hw: Arc<Hardware>,
    pub latest: Snapshot,
    pub history: VecDeque<HistPoint>,
    /// Minimum, average and maximum, updated about once a second.
    pub stats: readings::Stats,
    pub procs: Vec<ProcRow>,
    /// The order `procs` is in (the UI may have asked for another one a moment ago).
    pub procs_sort: ProcSort,
    /// False when the kernel refused the TCP socket dump needed for the network sort.
    pub tcp_supported: bool,
    /// Active power profile and the choices (from power-profiles-daemon, tuned-ppd, system76-power or
    /// the ACPI platform profile).
    pub profile: Option<String>,
    pub profile_choices: Vec<String>,
    pub samples: u64,
}

/// Knobs the UI can turn while the sampler runs.
#[derive(Default)]
pub struct Controls {
    pub want_procs: AtomicBool,
    pub proc_sort: AtomicU8,
    pub interval_ms: AtomicU32,
    pub wake: AtomicBool,
}

pub struct Sampler {
    pub shared: Arc<Mutex<Shared>>,
    pub controls: Arc<Controls>,
    run: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Sampler {
    pub fn start(hw: Hardware, interval_ms: u32, profiles: Arc<ProfileBackend>) -> Self {
        let hw = Arc::new(hw);
        let shared = Arc::new(Mutex::new(Shared {
            hw: hw.clone(),
            latest: Snapshot::default(),
            history: VecDeque::new(),
            stats: Default::default(),
            procs: Vec::new(),
            procs_sort: ProcSort::Cpu,
            tcp_supported: true,
            profile: None,
            profile_choices: Vec::new(),
            samples: 0,
        }));
        let controls = Arc::new(Controls::default());
        controls.interval_ms.store(interval_ms.clamp(100, 5000), Ordering::Relaxed);
        controls.want_procs.store(true, Ordering::Relaxed);
        let run = Arc::new(AtomicBool::new(true));
        let thread = {
            let (shared, controls, run) = (shared.clone(), controls.clone(), run.clone());
            std::thread::Builder::new()
                .name("glanz-sampler".into())
                .spawn(move || sampler_loop(hw, shared, controls, run, profiles))
                .expect("spawn sampler thread")
        };
        Self { shared, controls, run, thread: Some(thread) }
    }

    pub fn stop(&mut self) {
        self.run.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop();
    }
}

/// CPU time used by the calling thread (for GLANZ_PROFILE: wall time would count waiting on firmware).
pub fn thread_cpu() -> Duration {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes into the timespec we pass.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn self_usage(prev: &mut Option<(u64, f64)>, t: f64) -> (f32, f32) {
    let Some(stat) = sysfs::read("/proc/self/stat") else { return (0.0, 0.0) };
    let Some(rp) = stat.rfind(')') else { return (0.0, 0.0) };
    let f: Vec<&str> = stat[rp + 2..].split_whitespace().collect();
    if f.len() < 22 {
        return (0.0, 0.0);
    }
    // SAFETY: sysconf has no preconditions.
    let (clk, page) =
        unsafe { (libc::sysconf(libc::_SC_CLK_TCK) as f64, libc::sysconf(libc::_SC_PAGESIZE) as f32) };
    let ticks = f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0);
    let rss_mb = f[21].parse::<f32>().unwrap_or(0.0) * page / 1_048_576.0;
    let mut cpu = 0.0;
    if let Some((pt, ptime)) = *prev
        && t > ptime
        && clk > 0.0
    {
        cpu = (ticks.saturating_sub(pt) as f64 / clk / (t - ptime) * 100.0) as f32;
    }
    *prev = Some((ticks, t));
    (cpu, rss_mb)
}

fn sampler_loop(
    hw: Arc<Hardware>,
    shared: Arc<Mutex<Shared>>,
    controls: Arc<Controls>,
    run: Arc<AtomicBool>,
    profiles: Arc<ProfileBackend>,
) {
    let mut cpu_s = cpu::CpuSampler::new(&hw.cpu);
    let mut gpu_s = gpu::GpuSampler::new(&hw.gpus);
    let mut npu_s = hw.npu.as_ref().filter(|n| n.has_metrics).map(npu::NpuSampler::new);
    let mut disk_s = disk::DiskSampler::new(&hw.disks);
    let mut net_s = net::NetSampler::new();
    let mut sens_s = sensors::SensorSampler::new();
    let power_s = power::PowerSampler::new(&hw.power);
    let mut proc_s = ProcSampler::new();
    let integrated: Vec<String> =
        hw.gpus.iter().filter(|g| g.kind == gpu::GpuKind::Integrated).filter_map(|g| g.pci.clone()).collect();
    let mut last = Snapshot::default();
    let mut prev_t = 0.0;
    let mut self_prev = None;
    let mut tick: u64 = 0;
    let mut next = Instant::now();
    let profiling = std::env::var_os("GLANZ_PROFILE").is_some();
    let mut prof = [Duration::ZERO; 10];
    let mut prof_t = Instant::now();

    while run.load(Ordering::Relaxed) {
        let t = now_s();
        let dt = if prev_t > 0.0 { t - prev_t } else { 0.0 };
        let interval = controls.interval_ms.load(Ordering::Relaxed).max(100);
        // "slow" work runs about once a second whatever the sample rate
        let every = (1000 / interval).max(1) as u64;
        let slow = tick.is_multiple_of(every);

        // GLANZ_PROFILE=1: time each source and print the totals every 10 s (for tuning).
        let mut timed = |i: usize, t0: Duration| prof[i] += thread_cpu().saturating_sub(t0);
        let t0 = thread_cpu();
        let cpu = cpu_s.sample(t, slow, &last.cpu);
        timed(0, t0);
        let t0 = thread_cpu();
        let mem = memory::sample(slow, &last.mem);
        timed(1, t0);
        let t0 = thread_cpu();
        let gpus = gpu_s.sample(t, slow);
        let npu = npu_s.as_mut().map(|n| n.sample(t));
        timed(2, t0);
        let t0 = thread_cpu();
        let disks = disk_s.sample(dt, slow, &last.disks);
        let net = net_s.sample(dt, slow, &last.net);
        timed(3, t0);
        let mut s = Snapshot { t, cpu, mem, gpus, npu, disks, net, ..Default::default() };
        let t0 = thread_cpu();
        if slow || tick == 0 {
            s.sensors = sens_s.sample();
            timed(7, t0);
            let t1 = thread_cpu();
            s.power = power_s.sample();
            timed(8, t1);
            let t1 = thread_cpu();
            s.fs = disk::filesystems();
            timed(9, t1);
            s.uptime = sysfs::read("/proc/uptime")
                .and_then(|u| u.split_whitespace().next()?.parse().ok())
                .unwrap_or(0.0);
            (s.self_cpu, s.self_mb) = self_usage(&mut self_prev, t);
        } else {
            s.sensors = last.sensors.clone();
            s.power = last.power.clone();
            s.fs = last.fs.clone();
            s.uptime = last.uptime;
            s.self_cpu = last.self_cpu;
            s.self_mb = last.self_mb;
        }
        timed(4, t0);
        let t0 = thread_cpu();
        let procs = (slow && controls.want_procs.load(Ordering::Relaxed)).then(|| {
            let sort = ProcSort::from_u8(controls.proc_sort.load(Ordering::Relaxed));
            let info =
                GpuProcInfo { vram_mb: &gpu_s.proc_vram, util: &gpu_s.proc_util, integrated: &integrated };
            (proc_s.sample(t, sort, 24, &info), sort, proc_s.tcp_supported)
        });
        timed(5, t0);
        let t0 = thread_cpu();
        let profile = (slow && tick.is_multiple_of(every * 2)).then(|| profiles.read());
        timed(6, t0);
        if profiling && prof_t.elapsed() >= Duration::from_secs(10) {
            let names = [
                "cpu",
                "memory",
                "gpu+npu",
                "disk+net",
                "slow total",
                "processes",
                "power profile",
                "sensors",
                "battery",
                "filesystems",
            ];
            let per_s = |d: Duration| d.as_secs_f64() * 1000.0 / prof_t.elapsed().as_secs_f64();
            let line: Vec<String> =
                names.iter().zip(prof).map(|(n, d)| format!("{n} {:.2}", per_s(d))).collect();
            eprintln!("sampler CPU ms per second: {}", line.join(" | "));
            prof = [Duration::ZERO; 10];
            prof_t = Instant::now();
        }

        {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            sh.history.push_back(HistPoint::from_snapshot(&s));
            while sh.history.front().is_some_and(|h| t - h.t > HISTORY_SECS) {
                sh.history.pop_front();
            }
            if let Some((p, sort, tcp)) = procs {
                sh.procs = p;
                sh.procs_sort = sort;
                sh.tcp_supported = tcp;
            }
            if let Some((active, choices)) = profile {
                sh.profile = active;
                sh.profile_choices = choices;
            }
            // rates and loads need two samples, so the first one says nothing
            if slow && tick > 0 {
                sh.stats.update(readings::list(&hw, &s), t);
            }
            sh.latest = s.clone();
            sh.samples += 1;
        }
        last = s;
        prev_t = t;
        tick += 1;

        // pace; wake early when the UI asks (e.g. right after a setting changed)
        next += Duration::from_millis(interval as u64);
        let now = Instant::now();
        if next < now {
            next = now; // fell behind (suspend/resume): don't burst
        }
        while run.load(Ordering::Relaxed) && Instant::now() < next {
            if controls.wake.swap(false, Ordering::Relaxed) {
                break;
            }
            std::thread::sleep((next - Instant::now()).min(Duration::from_millis(50)));
        }
    }
}
