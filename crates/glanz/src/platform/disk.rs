//! Physical disks (NVMe, SATA/SAS SSD and HDD, eMMC/SD, virtio) from /proc/diskstats, their
//! temperatures (nvme / drivetemp hwmon) and the space on mounted filesystems.

use std::collections::HashSet;
use std::ffi::CString;
use std::path::PathBuf;

use super::sysfs::{self, SysFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKind {
    Nvme,
    Ssd,
    Hdd,
    Mmc,
    Virtual,
}

impl DiskKind {
    pub fn label(self) -> &'static str {
        match self {
            DiskKind::Nvme => "NVMe",
            DiskKind::Ssd => "SSD",
            DiskKind::Hdd => "HDD",
            DiskKind::Mmc => "eMMC/SD",
            DiskKind::Virtual => "Virtual disk",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiskInfo {
    pub name: String,
    pub model: String,
    pub kind: DiskKind,
    pub size_gb: f32,
    /// Critical temperature reported by the drive, °C.
    pub temp_crit: Option<f32>,
    temp_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct DiskSnap {
    /// MiB/s
    pub read: f32,
    pub write: f32,
    pub busy: f32,
    pub temp: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct FsSnap {
    pub mount: String,
    /// GiB
    pub used: f32,
    pub total: f32,
}

pub fn probe() -> Vec<DiskInfo> {
    let mut out = Vec::new();
    for dev in sysfs::list("/sys/block") {
        let name = sysfs::file_name(&dev);
        // Skip virtual / stacked devices: their I/O is already counted on the physical disk.
        let skip = ["loop", "ram", "zram", "dm-", "md", "sr", "fd", "nbd", "zd", "bcache"];
        if skip.iter().any(|p| name.starts_with(p)) || !dev.join("device").exists() {
            continue;
        }
        if sysfs::read_num::<u64>(dev.join("size")).unwrap_or(0) == 0 {
            continue; // empty card reader slots
        }
        let rotational = sysfs::read(dev.join("queue/rotational")).as_deref() == Some("1");
        let kind = if name.starts_with("nvme") {
            DiskKind::Nvme
        } else if name.starts_with("mmcblk") {
            DiskKind::Mmc
        } else if name.starts_with("vd") || name.starts_with("xvd") {
            DiskKind::Virtual
        } else if rotational {
            DiskKind::Hdd
        } else {
            DiskKind::Ssd
        };
        let model = ["device/model", "device/name"]
            .iter()
            .filter_map(|f| sysfs::read(dev.join(f)))
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| kind.label().to_string());
        let size_gb = sysfs::read_num::<f64>(dev.join("size")).unwrap_or(0.0) as f32 * 512.0 / 1e9;
        // nvme: /sys/block/nvme0n1/device/hwmonN ; SATA with drivetemp: device/hwmon/hwmonN
        let temp_path = sysfs::list(dev.join("device"))
            .into_iter()
            .filter(|p| sysfs::file_name(p).starts_with("hwmon"))
            .flat_map(|p| {
                let mut v = vec![p.join("temp1_input")];
                v.extend(sysfs::list(&p).into_iter().map(|q| q.join("temp1_input")));
                v
            })
            .find(|p| p.exists());
        let temp_crit = temp_path.as_deref().and_then(sysfs::hwmon_temp_limit);
        out.push(DiskInfo { name, model, kind, size_gb, temp_crit, temp_path });
    }
    // NVMe and internal disks first, removable/USB last.
    out.sort_by_key(|d| (d.kind != DiskKind::Nvme, d.kind == DiskKind::Hdd, d.name.clone()));
    out
}

pub struct DiskSampler {
    disks: Vec<String>,
    temps: Vec<SysFile>,
    prev: Vec<Option<(u64, u64, u64)>>,
}

impl DiskSampler {
    pub fn new(disks: &[DiskInfo]) -> Self {
        Self {
            disks: disks.iter().map(|d| d.name.clone()).collect(),
            temps: disks
                .iter()
                .map(|d| d.temp_path.as_ref().map(SysFile::open).unwrap_or_default())
                .collect(),
            prev: vec![None; disks.len()],
        }
    }

    pub fn sample(&mut self, dt: f64, slow: bool, last: &[DiskSnap]) -> Vec<DiskSnap> {
        let mut out = vec![DiskSnap::default(); self.disks.len()];
        let stats = sysfs::read("/proc/diskstats").unwrap_or_default();
        for line in stats.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 14 {
                continue;
            }
            let Some(k) = self.disks.iter().position(|d| d == f[2]) else { continue };
            let num = |i: usize| f[i].parse::<u64>().unwrap_or(0);
            // fields after the name: 5 = sectors read, 9 = sectors written, 12 = ms doing I/O
            let cur = (num(5), num(9), num(12));
            if let Some(p) = self.prev[k]
                && dt > 0.0
            {
                let mib = |a: u64, b: u64| (a.saturating_sub(b) as f64 * 512.0 / 1_048_576.0 / dt) as f32;
                out[k].read = mib(cur.0, p.0);
                out[k].write = mib(cur.1, p.1);
                out[k].busy = ((cur.2.saturating_sub(p.2)) as f64 / (dt * 10.0)).clamp(0.0, 100.0) as f32;
            }
            self.prev[k] = Some(cur);
        }
        for (k, t) in self.temps.iter().enumerate() {
            out[k].temp = if slow {
                t.read_f32(1000.0).filter(|&v| v > -40.0 && v < 120.0)
            } else {
                last.get(k).and_then(|l| l.temp)
            };
        }
        out
    }
}

/// Mounted real filesystems, one entry per backing device ("/" first, then "/home", then the rest).
pub fn filesystems() -> Vec<FsSnap> {
    let real = [
        "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "zfs", "bcachefs", "jfs", "reiserfs", "vfat",
        "exfat", "ntfs", "ntfs3", "fuseblk", "nilfs2", "hfsplus",
    ];
    let mounts = sysfs::read("/proc/self/mounts").unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for l in mounts.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 3 || !real.contains(&f[2]) {
            continue;
        }
        let mnt = f[1].replace("\\040", " ");
        let hidden = [
            "/snap",
            "/var/snap",
            "/var/lib/docker",
            "/var/lib/containers",
            "/run",
            "/proc",
            "/sys",
            "/boot",
        ];
        if hidden.iter().any(|h| mnt == *h || mnt.starts_with(&format!("{h}/"))) {
            continue;
        }
        // btrfs subvolumes share a device: count each device once, keep the shortest mount point
        if !seen.insert(f[0].to_string()) {
            continue;
        }
        if let Some((used, total)) = statvfs(&mnt)
            && total > 0.1
        {
            out.push(FsSnap { mount: mnt, used, total });
        }
    }
    out.sort_by_key(|f| (f.mount != "/", f.mount != "/home", f.mount.len()));
    out
}

fn statvfs(path: &str) -> Option<(f32, f32)> {
    let c = CString::new(path).ok()?;
    // SAFETY: statvfs only writes into the zeroed struct we pass; the path is a valid C string.
    let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut v) } != 0 {
        return None;
    }
    const GIB: f64 = 1_073_741_824.0;
    let frs = v.f_frsize as f64;
    let total = v.f_blocks as f64 * frs / GIB;
    let avail = v.f_bavail as f64 * frs / GIB;
    Some(((total - avail) as f32, total as f32))
}
