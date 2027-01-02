//! Top processes by CPU, memory, GPU, GPU memory, network or disk, from /proc (1 Hz, only while the list
//! is on screen). The extra sources are only read while their sort is selected:
//!
//! * **GPU / GPU memory:** NVML for NVIDIA, and the DRM `fdinfo` engine and memory counters that amdgpu,
//!   i915, xe, msm, panfrost, v3d and others publish for every open GPU file descriptor.
//! * **Network:** per-socket TCP byte counters from `sock_diag` (the same source as `ss -ti`), matched
//!   to processes through their socket file descriptors. UDP traffic (e.g. QUIC) has no counters.
//! * **Disk:** `read_bytes` / `write_bytes` from `/proc/<pid>/io`.
//!
//! Linux only lets a normal user read another user's file descriptors and I/O counters with root, so
//! the GPU, network and disk sorts cover the user's own processes (plus NVML's view of the NVIDIA GPU).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::sysfs;

#[derive(Debug, Clone, Default)]
pub struct ProcRow {
    pub pid: u32,
    pub name: String,
    /// percent of one core
    pub cpu: f32,
    pub mem_mb: f32,
    /// percent of a GPU's busiest engine
    pub gpu: Option<f32>,
    /// MiB of GPU memory
    pub vram_mb: Option<f32>,
    /// KiB/s received + sent over TCP
    pub net_kbs: Option<f32>,
    /// MiB/s read + written to storage
    pub disk_mbs: Option<f32>,
    pub own: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcSort {
    #[default]
    Cpu,
    Memory,
    Gpu,
    Vram,
    Network,
    Disk,
}

impl ProcSort {
    pub const ALL: [ProcSort; 6] =
        [ProcSort::Cpu, ProcSort::Memory, ProcSort::Gpu, ProcSort::Vram, ProcSort::Network, ProcSort::Disk];

    pub fn label(self) -> &'static str {
        match self {
            ProcSort::Cpu => "CPU",
            ProcSort::Memory => "RAM",
            ProcSort::Gpu => "GPU",
            ProcSort::Vram => "GPU memory",
            ProcSort::Network => "Network",
            ProcSort::Disk => "Disk",
        }
    }

    pub fn from_u8(v: u8) -> Self {
        Self::ALL.get(v as usize).copied().unwrap_or_default()
    }

    pub fn as_u8(self) -> u8 {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0) as u8
    }

    fn needs_fds(self) -> bool {
        matches!(self, ProcSort::Gpu | ProcSort::Vram | ProcSort::Network)
    }
}

/// What the GPU sampler knows per process (NVIDIA through NVML).
pub struct GpuProcInfo<'a> {
    pub vram_mb: &'a HashMap<u32, f32>,
    pub util: &'a HashMap<u32, f32>,
    /// PCI addresses of integrated GPUs: their "system" memory counts as GPU memory.
    pub integrated: &'a [String],
}

#[derive(Default)]
struct DrmClient {
    /// engine name -> busy nanoseconds (or busy cycles, xe)
    busy: HashMap<String, u64>,
    /// engine name -> total cycles (xe only)
    total: HashMap<String, u64>,
    capacity: HashMap<String, u64>,
    mem_kib: u64,
}

pub struct ProcSampler {
    prev: HashMap<u32, u64>,
    prev_t: f64,
    clk: f64,
    page_mb: f32,
    uid: u32,
    /// (pdev, client id) -> previous engine counters
    prev_drm: HashMap<(String, String), DrmClient>,
    /// socket inode -> (rx, tx) bytes
    prev_tcp: HashMap<u64, (u64, u64)>,
    /// pid -> read + written bytes
    prev_io: HashMap<u32, u64>,
    pub tcp_supported: bool,
}

impl ProcSampler {
    pub fn new() -> Self {
        // SAFETY: sysconf and getuid have no preconditions.
        let (clk, page, uid) =
            unsafe { (libc::sysconf(libc::_SC_CLK_TCK), libc::sysconf(libc::_SC_PAGESIZE), libc::getuid()) };
        Self {
            prev: HashMap::new(),
            prev_t: 0.0,
            clk: if clk > 0 { clk as f64 } else { 100.0 },
            page_mb: if page > 0 { page as f32 / 1_048_576.0 } else { 4096.0 / 1_048_576.0 },
            uid,
            prev_drm: HashMap::new(),
            prev_tcp: HashMap::new(),
            prev_io: HashMap::new(),
            tcp_supported: true,
        }
    }

    pub fn sample(&mut self, t: f64, sort: ProcSort, limit: usize, gpu: &GpuProcInfo) -> Vec<ProcRow> {
        let dt = if self.prev_t > 0.0 { t - self.prev_t } else { 0.0 };
        self.prev_t = t;
        let tcp = if sort == ProcSort::Network { tcp_sockets() } else { None };
        self.tcp_supported = sort != ProcSort::Network || tcp.is_some();
        let mut cur = HashMap::with_capacity(self.prev.len() + 16);
        let mut drm_now: HashMap<(String, String), DrmClient> = HashMap::new();
        let mut tcp_now: HashMap<u64, (u64, u64)> = HashMap::new();
        let mut io_now: HashMap<u32, u64> = HashMap::new();
        let mut rows = Vec::new();
        let Ok(rd) = std::fs::read_dir("/proc") else { return rows };
        for e in rd.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            let Some(stat) = sysfs::read(format!("/proc/{pid}/stat")) else { continue };
            let (Some(lp), Some(rp)) = (stat.find('('), stat.rfind(')')) else { continue };
            let name = stat[lp + 1..rp].to_string();
            let f: Vec<&str> = stat[rp + 2..].split_whitespace().collect();
            if f.len() < 22 {
                continue;
            }
            // after ")": state(0) ... utime(11) stime(12) ... rss(21)
            let ticks = f[11].parse::<u64>().unwrap_or(0) + f[12].parse::<u64>().unwrap_or(0);
            let rss = f[21].parse::<i64>().unwrap_or(0).max(0) as f32;
            cur.insert(pid, ticks);
            // Ownership costs a stat() per process: only needed up front for the fd / io based sorts,
            // otherwise it is filled in for the few rows that are finally shown.
            let needs_owner = sort.needs_fds() || sort == ProcSort::Disk;
            let own = needs_owner && self.owned(pid);
            // A process seen for the first time has no rates yet, but its counters are still recorded
            // below so the next sample can show them.
            let prev = self.prev.get(&pid).copied().filter(|_| dt > 0.0);
            let dt = dt.max(1e-3);
            let mut row = ProcRow {
                pid,
                name,
                cpu: prev.map_or(0.0, |p| (ticks.saturating_sub(p) as f64 / self.clk / dt * 100.0) as f32),
                mem_mb: rss * self.page_mb,
                gpu: gpu.util.get(&pid).copied(),
                vram_mb: gpu.vram_mb.get(&pid).copied(),
                own,
                ..Default::default()
            };

            if own && sort.needs_fds() {
                let (net, gpu_pct, gpu_mem) =
                    self.scan_fds(pid, dt, sort, gpu.integrated, tcp.as_ref(), &mut drm_now, &mut tcp_now);
                if let Some(n) = net {
                    row.net_kbs = Some(n);
                }
                if let Some(g) = gpu_pct {
                    row.gpu = Some(row.gpu.unwrap_or(0.0).max(g));
                }
                if let Some(m) = gpu_mem {
                    row.vram_mb = Some(row.vram_mb.unwrap_or(0.0) + m);
                }
            }
            if sort == ProcSort::Disk
                && own
                && let Some(io) = read_io(pid)
            {
                if let Some(p) = self.prev_io.get(&pid) {
                    row.disk_mbs = Some((io.saturating_sub(*p) as f64 / 1_048_576.0 / dt) as f32);
                }
                io_now.insert(pid, io);
            }
            let keep = match sort {
                ProcSort::Cpu => row.cpu >= 0.05 || row.vram_mb.is_some(),
                ProcSort::Memory => true,
                ProcSort::Gpu => row.gpu.is_some_and(|g| g > 0.0),
                ProcSort::Vram => row.vram_mb.is_some_and(|v| v > 0.5),
                ProcSort::Network => row.net_kbs.is_some_and(|n| n > 0.0),
                ProcSort::Disk => row.disk_mbs.is_some_and(|d| d > 0.0),
            };
            if keep && prev.is_some() {
                rows.push(row);
            }
        }
        self.prev = cur;
        if sort.needs_fds() {
            self.prev_drm = drm_now;
            self.prev_tcp = tcp_now;
        }
        if sort == ProcSort::Disk {
            self.prev_io = io_now;
        }
        let key = |r: &ProcRow| -> f32 {
            match sort {
                ProcSort::Cpu => r.cpu,
                ProcSort::Memory => r.mem_mb,
                ProcSort::Gpu => r.gpu.unwrap_or(0.0),
                ProcSort::Vram => r.vram_mb.unwrap_or(0.0),
                ProcSort::Network => r.net_kbs.unwrap_or(0.0),
                ProcSort::Disk => r.disk_mbs.unwrap_or(0.0),
            }
        };
        rows.sort_by(|a, b| key(b).total_cmp(&key(a)));
        rows.truncate(limit);
        if !(sort.needs_fds() || sort == ProcSort::Disk) {
            for r in &mut rows {
                r.own = self.owned(r.pid);
            }
        }
        rows
    }

    fn owned(&self, pid: u32) -> bool {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(format!("/proc/{pid}")).is_ok_and(|m| m.uid() == self.uid)
    }

    /// Walk one process's file descriptors: TCP sockets (network) and DRM devices (GPU engines, memory).
    #[allow(clippy::too_many_arguments)]
    fn scan_fds(
        &self,
        pid: u32,
        dt: f64,
        sort: ProcSort,
        integrated: &[String],
        tcp: Option<&HashMap<u64, (u64, u64)>>,
        drm_now: &mut HashMap<(String, String), DrmClient>,
        tcp_now: &mut HashMap<u64, (u64, u64)>,
    ) -> (Option<f32>, Option<f32>, Option<f32>) {
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { return (None, None, None) };
        let (mut net, mut any_net) = (0u64, false);
        let (mut gpu_max, mut any_gpu, mut mem_kib) = (0f32, false, 0u64);
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else { continue };
            let target = target.to_string_lossy();
            if sort == ProcSort::Network {
                let Some(inode) = target.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']')) else {
                    continue;
                };
                let Ok(inode) = inode.parse::<u64>() else { continue };
                let Some(&(rx, tx)) = tcp.and_then(|t| t.get(&inode)) else { continue };
                if let Some(&(prx, ptx)) = self.prev_tcp.get(&inode) {
                    net += rx.saturating_sub(prx) + tx.saturating_sub(ptx);
                    any_net = true;
                }
                tcp_now.insert(inode, (rx, tx));
            } else if target.starts_with("/dev/dri/") {
                let info = sysfs::read(format!("/proc/{pid}/fdinfo/{}", fd.file_name().to_string_lossy()))
                    .unwrap_or_default();
                let Some(client) = parse_drm_fdinfo(&info, integrated) else { continue };
                // the same client can be reachable through several fds (dup, fork): count it once
                if drm_now.contains_key(&client.0) {
                    continue;
                }
                any_gpu = true;
                mem_kib += client.1.mem_kib;
                if let Some(prev) = self.prev_drm.get(&client.0) {
                    gpu_max = gpu_max.max(engine_busy(prev, &client.1, dt));
                }
                drm_now.insert(client.0, client.1);
            }
        }
        let net = any_net.then_some((net as f64 / 1024.0 / dt) as f32);
        let mem = (any_gpu && mem_kib > 0).then_some(mem_kib as f32 / 1024.0);
        (net, any_gpu.then_some(gpu_max), mem)
    }
}

/// `drm-*` keys of one fdinfo file -> ((pdev, client id), counters).
fn parse_drm_fdinfo(info: &str, integrated: &[String]) -> Option<((String, String), DrmClient)> {
    let mut pdev = String::new();
    let mut id = String::new();
    let mut c = DrmClient::default();
    let mut dedicated = 0u64;
    let mut shared = 0u64;
    for l in info.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        let num = || v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        let kib = || {
            let mut it = v.split_whitespace();
            let n = it.next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
            match it.next() {
                Some("MiB") => n * 1024,
                Some("GiB") => n * 1024 * 1024,
                Some("KiB") => n,
                _ => n / 1024, // plain bytes
            }
        };
        match k {
            "drm-pdev" => pdev = v.to_string(),
            "drm-client-id" => id = v.to_string(),
            _ if k.starts_with("drm-engine-capacity-") => {
                c.capacity.insert(k["drm-engine-capacity-".len()..].to_string(), num());
            }
            _ if k.starts_with("drm-engine-") => {
                c.busy.insert(k["drm-engine-".len()..].to_string(), num());
            }
            _ if k.starts_with("drm-total-cycles-") => {
                c.total.insert(k["drm-total-cycles-".len()..].to_string(), num());
            }
            _ if k.starts_with("drm-cycles-") => {
                c.busy.insert(k["drm-cycles-".len()..].to_string(), num());
            }
            // memory: resident per region (newer kernels), else drm-memory-<region> (older amdgpu)
            _ if k.starts_with("drm-resident-") || k.starts_with("drm-memory-") => {
                let region = k.rsplit('-').next().unwrap_or("");
                if region.starts_with("vram") || region.starts_with("local") {
                    dedicated += kib();
                } else if region.starts_with("system") || region.starts_with("gtt") {
                    shared += kib();
                }
            }
            _ => {}
        }
    }
    if id.is_empty() {
        return None;
    }
    c.mem_kib = dedicated + if integrated.iter().any(|p| p == &pdev) { shared } else { 0 };
    Some(((pdev, id), c))
}

/// Busiest engine between two readings, in percent.
fn engine_busy(prev: &DrmClient, now: &DrmClient, dt: f64) -> f32 {
    let mut best = 0f32;
    for (eng, &b) in &now.busy {
        let Some(&pb) = prev.busy.get(eng) else { continue };
        let d = b.saturating_sub(pb) as f64;
        let pct = match (now.total.get(eng), prev.total.get(eng)) {
            // xe: busy cycles over elapsed GPU cycles
            (Some(&t), Some(&pt)) if t > pt => 100.0 * d / (t - pt) as f64,
            (Some(_), _) => 0.0,
            // everyone else: busy nanoseconds over wall time, per engine instance
            _ => {
                let cap = now.capacity.get(eng).copied().unwrap_or(1).max(1) as f64;
                100.0 * d / (dt * 1e9 * cap)
            }
        };
        best = best.max(pct.clamp(0.0, 100.0) as f32);
    }
    best
}

fn read_io(pid: u32) -> Option<u64> {
    let t = sysfs::read(format!("/proc/{pid}/io"))?;
    let get = |k: &str| {
        t.lines().find_map(|l| l.strip_prefix(k)).and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
    };
    Some(get("read_bytes:") + get("write_bytes:"))
}

/// Every TCP socket's inode with its (received, acked) byte counters, via NETLINK_SOCK_DIAG.
/// Normal users may dump these (it is what `ss -ti` does); `None` if the kernel refuses.
fn tcp_sockets() -> Option<HashMap<u64, (u64, u64)>> {
    const SOCK_DIAG_BY_FAMILY: u16 = 20;
    const INET_DIAG_INFO: u16 = 2;
    // offsets inside struct tcp_info (stable kernel ABI)
    const BYTES_ACKED: usize = 120;
    const BYTES_RECEIVED: usize = 128;

    // SAFETY: plain socket(2); the fd is closed below on every path.
    let fd = unsafe {
        libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, libc::NETLINK_SOCK_DIAG)
    };
    if fd < 0 {
        return None;
    }
    let mut out = HashMap::new();
    let mut ok = false;
    for family in [libc::AF_INET as u8, libc::AF_INET6 as u8] {
        // nlmsghdr (16) + inet_diag_req_v2 (56)
        let mut req = [0u8; 72];
        req[0..4].copy_from_slice(&72u32.to_ne_bytes());
        req[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        req[6..8].copy_from_slice(&((libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16).to_ne_bytes());
        req[8..12].copy_from_slice(&1u32.to_ne_bytes()); // seq
        req[16] = family;
        req[17] = libc::IPPROTO_TCP as u8;
        req[18] = 1 << (INET_DIAG_INFO - 1); // ask for tcp_info
        req[20..24].copy_from_slice(&u32::MAX.to_ne_bytes()); // all states
        // SAFETY: sending a buffer we own on our socket.
        if unsafe { libc::send(fd, req.as_ptr().cast(), req.len(), 0) } < 0 {
            continue;
        }
        let mut buf = vec![0u8; 64 * 1024];
        'recv: loop {
            // SAFETY: receiving into a buffer we own.
            let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n <= 0 {
                break;
            }
            let n = n as usize;
            let mut off = 0;
            while off + 16 <= n {
                let len = u32::from_ne_bytes(buf[off..off + 4].try_into().ok()?) as usize;
                let ty = u16::from_ne_bytes(buf[off + 4..off + 6].try_into().ok()?);
                if len < 16 || off + len > n {
                    break 'recv;
                }
                if ty == libc::NLMSG_DONE as u16 || ty == libc::NLMSG_ERROR as u16 {
                    ok |= ty == libc::NLMSG_DONE as u16;
                    break 'recv;
                }
                // inet_diag_msg is 72 bytes; idiag_inode is its last field
                let msg = &buf[off + 16..off + len];
                if msg.len() >= 72 {
                    let inode = u32::from_ne_bytes(msg[68..72].try_into().ok()?) as u64;
                    let mut a = 72;
                    while a + 4 <= msg.len() {
                        let alen = u16::from_ne_bytes(msg[a..a + 2].try_into().ok()?) as usize;
                        let aty = u16::from_ne_bytes(msg[a + 2..a + 4].try_into().ok()?);
                        if alen < 4 || a + alen > msg.len() {
                            break;
                        }
                        let data = &msg[a + 4..a + alen];
                        if aty == INET_DIAG_INFO && data.len() >= BYTES_RECEIVED + 8 {
                            let acked =
                                u64::from_ne_bytes(data[BYTES_ACKED..BYTES_ACKED + 8].try_into().ok()?);
                            let recv =
                                u64::from_ne_bytes(data[BYTES_RECEIVED..BYTES_RECEIVED + 8].try_into().ok()?);
                            if inode != 0 {
                                out.insert(inode, (recv, acked));
                            }
                        }
                        a += (alen + 3) & !3;
                    }
                }
                off += (len + 3) & !3;
            }
        }
    }
    // SAFETY: closing the fd we opened.
    unsafe { libc::close(fd) };
    ok.then_some(out)
}

/// Unique count of sockets, used by `--probe`.
pub fn tcp_socket_count() -> Option<usize> {
    tcp_sockets().map(|m| m.keys().collect::<HashSet<_>>().len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fdinfo_amdgpu_and_i915() {
        let amd = "drm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t12\n\
                   drm-memory-vram:\t2048 KiB\ndrm-memory-gtt:\t1024 KiB\ndrm-engine-gfx:\t1000000 ns\n";
        let ((pdev, id), c) = parse_drm_fdinfo(amd, &[]).unwrap();
        assert_eq!((pdev.as_str(), id.as_str()), ("0000:03:00.0", "12"));
        assert_eq!(c.mem_kib, 2048); // dGPU: GTT is not counted
        assert_eq!(c.busy["gfx"], 1_000_000);
        let ((_, _), c) = parse_drm_fdinfo(amd, &["0000:03:00.0".into()]).unwrap();
        assert_eq!(c.mem_kib, 3072); // APU: shared memory is GPU memory
        let i915 = "drm-pdev:\t0000:00:02.0\ndrm-client-id:\t59\ndrm-resident-system0:\t354140 KiB\n\
                    drm-engine-render:\t500000000 ns\ndrm-engine-capacity-video:\t2\n";
        let (_, c) = parse_drm_fdinfo(i915, &["0000:00:02.0".into()]).unwrap();
        assert_eq!(c.mem_kib, 354_140);
        assert_eq!(c.capacity["video"], 2);
    }

    #[test]
    fn engine_percentages() {
        let mut a = DrmClient::default();
        let mut b = DrmClient::default();
        a.busy.insert("render".into(), 0);
        b.busy.insert("render".into(), 250_000_000); // 0.25 s busy in 1 s
        assert!((engine_busy(&a, &b, 1.0) - 25.0).abs() < 0.01);
        // xe style cycles
        a.busy.insert("rcs".into(), 100);
        a.total.insert("rcs".into(), 1000);
        b.busy.insert("rcs".into(), 600);
        b.total.insert("rcs".into(), 2000);
        assert!((engine_busy(&a, &b, 1.0) - 50.0).abs() < 0.01);
    }

    /// Live check on a real machine: `cargo test -- --ignored live_sorts --nocapture`
    #[test]
    #[ignore = "reads the live system"]
    fn live_sorts() {
        let integrated: Vec<String> = crate::platform::gpu::probe("")
            .into_iter()
            .filter(|g| g.kind == crate::platform::gpu::GpuKind::Integrated)
            .filter_map(|g| g.pci)
            .collect();
        let empty = HashMap::new();
        let info = GpuProcInfo { vram_mb: &empty, util: &empty, integrated: &integrated };
        for sort in ProcSort::ALL {
            let mut ps = ProcSampler::new();
            ps.sample(0.0001, sort, 5, &info);
            std::thread::sleep(std::time::Duration::from_secs(1));
            let rows = ps.sample(1.0001, sort, 5, &info);
            println!("== {}: {} rows", sort.label(), rows.len());
            for r in rows {
                println!(
                    "   {:<18} cpu {:5.1}%  mem {:7.0} MB  gpu {:?}  gpumem {:?}  net {:?} KB/s  disk {:?} MB/s",
                    r.name, r.cpu, r.mem_mb, r.gpu, r.vram_mb, r.net_kbs, r.disk_mbs
                );
            }
        }
    }

    #[test]
    fn sort_roundtrip() {
        for s in ProcSort::ALL {
            assert_eq!(ProcSort::from_u8(s.as_u8()), s);
        }
    }
}
