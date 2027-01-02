//! RAM, swap and zram from /proc/meminfo and /sys/block/zram*.

use super::sysfs;

/// All sizes in GiB.
#[derive(Debug, Clone, Default)]
pub struct MemSnap {
    pub total: f32,
    pub used: f32,
    pub cache: f32,
    pub swap_total: f32,
    pub swap_used: f32,
    /// zram: (uncompressed data, compressed size) in GiB, when any zram device is in use.
    pub zram: Option<(f32, f32)>,
}

const KIB_PER_GIB: f32 = 1_048_576.0;

pub fn sample(slow: bool, last: &MemSnap) -> MemSnap {
    let mut s = MemSnap::default();
    if let Some(text) = sysfs::read("/proc/meminfo") {
        let kb = |key: &str| -> f32 {
            text.lines()
                .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix(':')))
                .and_then(|r| r.split_whitespace().next()?.parse::<f32>().ok())
                .unwrap_or(0.0)
                / KIB_PER_GIB
        };
        s.total = kb("MemTotal");
        let avail =
            if text.contains("MemAvailable") { kb("MemAvailable") } else { kb("MemFree") + kb("Cached") };
        s.used = (s.total - avail).max(0.0);
        s.cache = (kb("Buffers") + kb("Cached") + kb("SReclaimable") - kb("Shmem"))
            .clamp(0.0, (s.total - s.used).max(0.0));
        s.swap_total = kb("SwapTotal");
        s.swap_used = (s.swap_total - kb("SwapFree")).max(0.0);
    }
    s.zram = if slow { zram() } else { last.zram };
    s
}

fn zram() -> Option<(f32, f32)> {
    let (mut orig, mut compr) = (0u64, 0u64);
    for dev in sysfs::list("/sys/block") {
        if !sysfs::file_name(&dev).starts_with("zram") {
            continue;
        }
        // mm_stat: orig_data_size compr_data_size mem_used_total ...
        if let Some(mm) = sysfs::read(dev.join("mm_stat")) {
            let v: Vec<u64> = mm.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
            if v.len() == 3 {
                orig += v[0];
                compr += v[2];
            }
        }
    }
    const B: f32 = 1_073_741_824.0;
    (orig > 0).then_some((orig as f32 / B, compr as f32 / B))
}
