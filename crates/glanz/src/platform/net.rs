//! Network throughput per interface from /proc/net/dev. Totals count physical interfaces only, so
//! traffic is not counted twice through bridges, containers or VPN tunnels.

use super::sysfs;

#[derive(Debug, Clone, Default)]
pub struct NetInfo {
    /// Interface carrying the default route (IPv4, else IPv6).
    pub default_if: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct IfSnap {
    pub name: String,
    pub physical: bool,
    pub wireless: bool,
    pub up: bool,
    /// MiB/s
    pub rx: f32,
    pub tx: f32,
    /// link speed in Mb/s (wired)
    pub speed: Option<u32>,
    /// Wi-Fi link quality in percent
    pub signal: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct NetSnap {
    pub rx: f32,
    pub tx: f32,
    pub ifs: Vec<IfSnap>,
}

pub fn default_route_if() -> Option<String> {
    let v4 = sysfs::read("/proc/net/route").unwrap_or_default();
    for l in v4.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() > 1 && f[1] == "00000000" {
            return Some(f[0].to_string());
        }
    }
    let v6 = sysfs::read("/proc/net/ipv6_route").unwrap_or_default();
    v6.lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() >= 10 && f[0] == "00000000000000000000000000000000" && f[1] == "00" && f[9] != "lo")
            .then(|| f[9].to_string())
    })
}

impl NetInfo {
    pub fn probe() -> Self {
        Self { default_if: default_route_if() }
    }
}

pub struct NetSampler {
    prev: std::collections::HashMap<String, (u64, u64)>,
}

impl NetSampler {
    pub fn new() -> Self {
        Self { prev: Default::default() }
    }

    pub fn sample(&mut self, dt: f64, slow: bool, last: &NetSnap) -> NetSnap {
        let text = sysfs::read("/proc/net/dev").unwrap_or_default();
        let wireless =
            if slow { sysfs::read("/proc/net/wireless").unwrap_or_default() } else { String::new() };
        let mut s = NetSnap::default();
        for l in text.lines().skip(2) {
            let Some((name, rest)) = l.split_once(':') else { continue };
            let name = name.trim().to_string();
            if name == "lo" {
                continue;
            }
            let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if v.len() < 9 {
                continue;
            }
            let (rx, tx) = (v[0], v[8]);
            let base = format!("/sys/class/net/{name}");
            let prev_if = last.ifs.iter().find(|i| i.name == name);
            let mut i = IfSnap {
                physical: sysfs::exists(format!("{base}/device")),
                wireless: sysfs::exists(format!("{base}/wireless"))
                    || sysfs::exists(format!("{base}/phy80211")),
                ..Default::default()
            };
            if slow || prev_if.is_none() {
                i.up = sysfs::read(format!("{base}/operstate")).is_some_and(|s| s == "up");
                i.speed =
                    sysfs::read_num::<i64>(format!("{base}/speed")).filter(|&v| v > 0).map(|v| v as u32);
                i.signal = wireless.lines().find_map(|wl| {
                    let (n, r) = wl.split_once(':')?;
                    if n.trim() != name {
                        return None;
                    }
                    let q: f32 = r.split_whitespace().nth(1)?.trim_end_matches('.').parse().ok()?;
                    Some((q / 70.0 * 100.0).clamp(0.0, 100.0))
                });
            } else if let Some(p) = prev_if {
                i.up = p.up;
                i.speed = p.speed;
                i.signal = p.signal;
            }
            if let Some((prx, ptx)) = self.prev.get(&name)
                && dt > 0.0
            {
                i.rx = (rx.saturating_sub(*prx) as f64 / 1_048_576.0 / dt) as f32;
                i.tx = (tx.saturating_sub(*ptx) as f64 / 1_048_576.0 / dt) as f32;
            }
            self.prev.insert(name.clone(), (rx, tx));
            i.name = name;
            s.ifs.push(i);
        }
        let any_phys = s.ifs.iter().any(|i| i.physical);
        for i in s.ifs.iter().filter(|i| i.physical || !any_phys) {
            s.rx += i.rx;
            s.tx += i.tx;
        }
        s
    }
}
