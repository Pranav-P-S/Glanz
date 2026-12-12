//! CPU: model, hybrid core layout (Intel P/E, ARM big.LITTLE, AMD Zen c-cores), utilisation, clocks,
//! temperature (coretemp, k10temp, zenpower, SoC thermal zones) and package power where readable.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use super::sysfs::{self, SysFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreKind {
    /// Not a hybrid CPU: every core is the same.
    #[default]
    Uniform,
    Performance,
    Efficiency,
}

#[derive(Debug, Clone, Default)]
pub struct CpuInfo {
    pub model: String,
    pub vendor: String,
    /// Logical CPUs, indexed by kernel CPU id (offline ids are kept so indices stay stable).
    pub ncpu: usize,
    pub kinds: Vec<CoreKind>,
    pub hybrid: bool,
    pub physical_cores: usize,
    pub max_mhz: f32,
    /// hwmon driver used for the temperature, e.g. "coretemp" or "k10temp".
    pub temp_source: Option<String>,
    pub per_core_temp: bool,
    /// Temperature the hardware calls critical (from hwmon), used as the gauge maximum.
    pub temp_crit: Option<f32>,
    pub freq_driver: Option<String>,
    pub governor: Option<String>,
    pub rapl_readable: bool,
}

impl CpuInfo {
    pub fn count(&self, k: CoreKind) -> usize {
        self.kinds.iter().filter(|&&x| x == k).count()
    }
}

#[derive(Debug, Clone, Default)]
pub struct CpuSnap {
    pub total: f32,
    /// Average busy % of the performance (or all, if not hybrid) cores.
    pub p: f32,
    /// Average busy % of the efficiency cores (0 when not hybrid).
    pub e: f32,
    pub per_core: Vec<f32>,
    pub mhz: Vec<f32>,
    /// Per-core temperature, NaN where the hardware does not report one.
    pub core_temp: Vec<f32>,
    pub temp: Option<f32>,
    pub mhz_p: f32,
    pub mhz_e: f32,
    pub load: [f32; 3],
    pub power_w: Option<f32>,
}

pub fn parse_cpulist(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in s.trim().split(',').filter(|p| !p.is_empty()) {
        let mut it = part.splitn(2, '-');
        let a: usize = match it.next().and_then(|x| x.trim().parse().ok()) {
            Some(a) => a,
            None => continue,
        };
        let b: usize = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(a);
        out.extend(a..=b.min(a + 4096));
    }
    out
}

fn clean_model(m: &str) -> String {
    let mut m = m.to_string();
    for junk in ["(R)", "(TM)", "(tm)", " CPU", " Processor", "Intel ", "Genuine "] {
        m = m.replace(junk, "");
    }
    // "AMD Ryzen 7 7840HS w/ Radeon 780M Graphics" / "... with Radeon Graphics"
    for cut in [" w/ ", " with ", " @ "] {
        if let Some(i) = m.find(cut) {
            m.truncate(i);
        }
    }
    // "AMD Ryzen 5 3600 6-Core" -> drop "N-Core"
    if let Some(i) = m.find("-Core")
        && let Some(sp) = m[..i].rfind(' ')
    {
        m.truncate(sp);
    }
    m.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cpu_dir(i: usize) -> PathBuf {
    PathBuf::from(format!("/sys/devices/system/cpu/cpu{i}"))
}

fn probe_kinds(ncpu: usize, vendor: &str) -> Vec<CoreKind> {
    let mut kinds = vec![CoreKind::Uniform; ncpu];
    // Intel hybrid (Alder Lake and later): separate PMUs list their CPUs. LP E-cores count as E.
    if let (Some(p), Some(e)) =
        (sysfs::read("/sys/devices/cpu_core/cpus"), sysfs::read("/sys/devices/cpu_atom/cpus"))
    {
        for i in parse_cpulist(&p).into_iter().filter(|&i| i < ncpu) {
            kinds[i] = CoreKind::Performance;
        }
        for i in parse_cpulist(&e).into_iter().filter(|&i| i < ncpu) {
            kinds[i] = CoreKind::Efficiency;
        }
        return kinds;
    }
    // ARM big.LITTLE / DynamIQ: relative capacity per CPU.
    let caps: Vec<Option<u32>> =
        (0..ncpu).map(|i| sysfs::read_num(cpu_dir(i).join("cpu_capacity"))).collect();
    let distinct: BTreeSet<u32> = caps.iter().flatten().copied().collect();
    if distinct.len() > 1 {
        let max = *distinct.iter().next_back().unwrap_or(&0);
        for (i, c) in caps.iter().enumerate() {
            if let Some(c) = c {
                kinds[i] = if *c == max { CoreKind::Performance } else { CoreKind::Efficiency };
            }
        }
        return kinds;
    }
    // AMD Zen 4c/5c "compact" cores clock far lower than the full cores on the same chip. Preferred-core
    // boost differences are only a few percent, so a 20% gap is a safe signal.
    if vendor == "AMD" {
        let max: Vec<f32> = (0..ncpu)
            .map(|i| sysfs::read_num::<f32>(cpu_dir(i).join("cpufreq/cpuinfo_max_freq")).unwrap_or(0.0))
            .collect();
        let top = max.iter().copied().fold(0.0, f32::max);
        if top > 0.0 && max.iter().any(|&m| m > 0.0 && m < top * 0.8) {
            for (i, &m) in max.iter().enumerate() {
                kinds[i] = if m >= top * 0.8 { CoreKind::Performance } else { CoreKind::Efficiency };
            }
        }
    }
    kinds
}

struct TempSources {
    package: Option<PathBuf>,
    /// core_id -> temp input (coretemp only)
    cores: HashMap<String, PathBuf>,
    source: Option<String>,
}

fn find_temps() -> TempSources {
    let mut best: Option<(u8, TempSources)> = None;
    for h in sysfs::list("/sys/class/hwmon") {
        let name = sysfs::read(h.join("name")).unwrap_or_default();
        let labels = || {
            sysfs::list(&h)
                .into_iter()
                .filter(|p| sysfs::file_name(p).ends_with("_label"))
                .filter_map(|p| {
                    let lab = sysfs::read(&p)?;
                    let input = PathBuf::from(p.to_string_lossy().replace("_label", "_input"));
                    Some((lab, input))
                })
                .collect::<Vec<_>>()
        };
        let (rank, ts) = match name.as_str() {
            "coretemp" => {
                let mut ts = TempSources { package: None, cores: HashMap::new(), source: Some(name.clone()) };
                for (lab, input) in labels() {
                    if lab.starts_with("Package") {
                        ts.package.get_or_insert(input);
                    } else if let Some(id) = lab.strip_prefix("Core ") {
                        ts.cores.insert(id.trim().to_string(), input);
                    }
                }
                if ts.package.is_none() {
                    ts.package = ts.cores.values().next().cloned();
                }
                (0, ts)
            }
            "k10temp" | "zenpower" => {
                let l = labels();
                let pick = ["Tdie", "Tctl"]
                    .iter()
                    .find_map(|want| l.iter().find(|(lab, _)| lab == want).map(|(_, p)| p.clone()))
                    .or_else(|| Some(h.join("temp1_input")));
                (1, TempSources { package: pick, cores: HashMap::new(), source: Some(name.clone()) })
            }
            "cpu_thermal" | "cpu-thermal" | "soc_thermal" | "cpu0_thermal" | "scpi_sensors" | "cpu" => (
                2,
                TempSources {
                    package: Some(h.join("temp1_input")),
                    cores: HashMap::new(),
                    source: Some(name.clone()),
                },
            ),
            _ => continue,
        };
        if ts.package.as_ref().is_some_and(|p| p.exists()) && best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, ts));
        }
    }
    if let Some((_, ts)) = best {
        return ts;
    }
    // Thermal zones: x86_pkg_temp, SoC zones on ARM, then the generic ACPI zone as a last resort.
    let zones = sysfs::list("/sys/class/thermal");
    for want in
        ["x86_pkg_temp", "cpu-thermal", "cpu_thermal", "cpu0-thermal", "soc-thermal", "soc_thermal", "acpitz"]
    {
        for z in &zones {
            if sysfs::read(z.join("type")).as_deref() == Some(want) {
                return TempSources {
                    package: Some(z.join("temp")),
                    cores: HashMap::new(),
                    source: Some(format!("thermal zone {want}")),
                };
            }
        }
    }
    TempSources { package: None, cores: HashMap::new(), source: None }
}

fn ncpu_from_stat() -> usize {
    let stat = sysfs::read("/proc/stat").unwrap_or_default();
    let max_id = stat
        .lines()
        .take_while(|l| l.starts_with("cpu"))
        .filter(|l| l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        .filter_map(|l| l[3..].split_whitespace().next()?.parse::<usize>().ok())
        .max();
    let possible =
        sysfs::read("/sys/devices/system/cpu/present").map(|s| parse_cpulist(&s).len()).unwrap_or(0);
    max_id.map_or(1, |m| m + 1).max(possible).clamp(1, 8192)
}

impl CpuInfo {
    pub fn probe() -> Self {
        let cpuinfo = sysfs::read("/proc/cpuinfo").unwrap_or_default();
        let field = |k: &str| {
            cpuinfo.lines().find_map(|l| {
                let (a, b) = l.split_once(':')?;
                (a.trim() == k).then(|| b.trim().to_string())
            })
        };
        let vendor = match field("vendor_id").as_deref() {
            Some("GenuineIntel") => "Intel".to_string(),
            Some("AuthenticAMD") | Some("HygonGenuine") => "AMD".to_string(),
            Some(v) => v.to_string(),
            None if field("CPU implementer").is_some() => "ARM".to_string(),
            None => "Unknown".to_string(),
        };
        let model = field("model name")
            .or_else(|| field("Model"))
            .or_else(|| field("Hardware"))
            .or_else(|| field("cpu model"))
            .or_else(|| {
                sysfs::read("/sys/firmware/devicetree/base/model")
                    .map(|s| s.trim_end_matches('\0').to_string())
            })
            .map(|m| clean_model(&m))
            .unwrap_or_else(|| format!("{vendor} CPU"));

        let ncpu = ncpu_from_stat();
        let kinds = probe_kinds(ncpu, &vendor);
        let hybrid = kinds.contains(&CoreKind::Efficiency);
        let mut phys = BTreeSet::new();
        let mut max_mhz = 0f32;
        for i in 0..ncpu {
            let d = cpu_dir(i);
            let pkg: i64 = sysfs::read_num(d.join("topology/physical_package_id")).unwrap_or(0);
            if let Some(core) = sysfs::read_num::<i64>(d.join("topology/core_id")) {
                phys.insert((pkg, core));
            }
            if let Some(f) = sysfs::read_num::<f32>(d.join("cpufreq/cpuinfo_max_freq")) {
                max_mhz = max_mhz.max(f / 1000.0);
            }
        }
        if max_mhz == 0.0 {
            max_mhz = field("cpu MHz").and_then(|v| v.parse().ok()).unwrap_or(0.0);
        }
        let temps = find_temps();
        let rapl_readable = std::fs::File::open("/sys/class/powercap/intel-rapl:0/energy_uj").is_ok();
        Self {
            model,
            vendor,
            ncpu,
            hybrid,
            kinds,
            physical_cores: phys.len().max(1),
            max_mhz,
            per_core_temp: !temps.cores.is_empty(),
            temp_crit: temps.package.as_deref().and_then(sysfs::hwmon_temp_limit),
            temp_source: temps.source,
            freq_driver: sysfs::read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_driver"),
            governor: sysfs::read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
            rapl_readable,
        }
    }
}

/// Keeps file handles and previous counters between samples.
pub struct CpuSampler {
    prev: Vec<(u64, u64)>, // (busy, total); slot 0 = aggregate, slot i+1 = cpu i
    freq: Vec<SysFile>,
    core_temp: Vec<Option<usize>>,
    temp_files: Vec<SysFile>,
    package: Option<SysFile>,
    rapl: Option<(SysFile, u64)>,
    prev_energy: Option<(u64, f64)>,
    cpuinfo_mhz: bool,
    kinds: Vec<CoreKind>,
}

impl CpuSampler {
    pub fn new(info: &CpuInfo) -> Self {
        let n = info.ncpu;
        let temps = find_temps();
        let mut temp_files = Vec::new();
        let mut by_core: HashMap<String, usize> = HashMap::new();
        for (core, path) in &temps.cores {
            by_core.insert(core.clone(), temp_files.len());
            temp_files.push(SysFile::open(path));
        }
        let core_temp = (0..n)
            .map(|i| {
                let id = sysfs::read(cpu_dir(i).join("topology/core_id"))?;
                by_core.get(&id).copied()
            })
            .collect();
        let freq: Vec<SysFile> =
            (0..n).map(|i| SysFile::open(cpu_dir(i).join("cpufreq/scaling_cur_freq"))).collect();
        let cpuinfo_mhz = !freq.iter().any(SysFile::ok);
        let rapl = if info.rapl_readable {
            let max =
                sysfs::read_num("/sys/class/powercap/intel-rapl:0/max_energy_range_uj").unwrap_or(u64::MAX);
            Some((SysFile::open("/sys/class/powercap/intel-rapl:0/energy_uj"), max))
        } else {
            None
        };
        Self {
            prev: vec![(0, 0); n + 1],
            freq,
            core_temp,
            temp_files,
            package: temps.package.as_deref().map(SysFile::open),
            rapl,
            prev_energy: None,
            cpuinfo_mhz,
            kinds: info.kinds.clone(),
        }
    }

    pub fn sample(&mut self, t: f64, slow: bool, last: &CpuSnap) -> CpuSnap {
        let n = self.kinds.len();
        let mut s = CpuSnap {
            per_core: vec![0.0; n],
            mhz: vec![0.0; n],
            core_temp: vec![f32::NAN; n],
            ..Default::default()
        };
        if let Some(stat) = sysfs::read("/proc/stat") {
            for line in stat.lines().take_while(|l| l.starts_with("cpu")) {
                let mut it = line.split_whitespace();
                let tag = it.next().unwrap_or("");
                let slot = if tag == "cpu" {
                    0
                } else {
                    match tag[3..].parse::<usize>() {
                        Ok(i) if i < n => i + 1,
                        _ => continue,
                    }
                };
                let v: Vec<u64> = it.take(8).filter_map(|x| x.parse().ok()).collect();
                if v.len() < 4 {
                    continue;
                }
                let total: u64 = v.iter().sum();
                let idle = v[3] + v.get(4).copied().unwrap_or(0);
                let busy = total.saturating_sub(idle);
                let (pb, pt) = self.prev[slot];
                let dt = total.saturating_sub(pt);
                let pct =
                    if pt > 0 && dt > 0 { 100.0 * busy.saturating_sub(pb) as f32 / dt as f32 } else { 0.0 };
                self.prev[slot] = (busy, total);
                if slot == 0 {
                    s.total = pct.clamp(0.0, 100.0);
                } else {
                    s.per_core[slot - 1] = pct.clamp(0.0, 100.0);
                }
            }
        }
        // clocks
        if self.cpuinfo_mhz {
            if slow {
                let info = sysfs::read("/proc/cpuinfo").unwrap_or_default();
                let mut i = 0;
                for l in info.lines() {
                    if let Some(v) = l.strip_prefix("cpu MHz").and_then(|r| r.split(':').nth(1)) {
                        if i < n {
                            s.mhz[i] = v.trim().parse().unwrap_or(0.0);
                        }
                        i += 1;
                    }
                }
            } else {
                s.mhz.clone_from(&last.mhz);
            }
        } else {
            for (i, f) in self.freq.iter().enumerate() {
                s.mhz[i] = f.read_f32(1000.0).unwrap_or(0.0);
            }
        }
        for (i, slot) in self.core_temp.iter().enumerate() {
            if let Some(k) = slot
                && let Some(v) = self.temp_files[*k].read_f32(1000.0)
            {
                s.core_temp[i] = v;
            }
        }
        s.temp = self.package.as_ref().and_then(|f| f.read_f32(1000.0)).filter(|&v| v > -40.0 && v < 150.0);

        // group averages
        let (mut sp, mut np, mut se, mut ne, mut fp, mut fe) = (0.0, 0, 0.0, 0, 0.0, 0.0);
        for i in 0..n {
            if self.kinds[i] == CoreKind::Efficiency {
                se += s.per_core[i];
                fe += s.mhz[i];
                ne += 1;
            } else {
                sp += s.per_core[i];
                fp += s.mhz[i];
                np += 1;
            }
        }
        if np > 0 {
            s.p = sp / np as f32;
            s.mhz_p = fp / np as f32;
        }
        if ne > 0 {
            s.e = se / ne as f32;
            s.mhz_e = fe / ne as f32;
        }
        if let Some(l) = sysfs::read("/proc/loadavg") {
            for (k, v) in l.split_whitespace().take(3).enumerate() {
                s.load[k] = v.parse().unwrap_or(0.0);
            }
        }
        // package power from RAPL energy counter (only when readable without root)
        if let Some((f, max)) = &self.rapl
            && let Some(e) = f.read_i64().map(|e| e as u64)
        {
            if let Some((pe, pt)) = self.prev_energy {
                let de = if e >= pe { e - pe } else { e + max.saturating_sub(pe) };
                let dt = t - pt;
                if dt > 0.0 {
                    s.power_w = Some((de as f64 / 1e6 / dt) as f32);
                }
            }
            self.prev_energy = Some((e, t));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpulist() {
        assert_eq!(parse_cpulist("0-3,8,10-11"), vec![0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_cpulist("5\n"), vec![5]);
        assert!(parse_cpulist("").is_empty());
    }

    #[test]
    fn model_cleanup() {
        assert_eq!(clean_model("Intel(R) Core(TM) Ultra 7 255H"), "Core Ultra 7 255H");
        assert_eq!(clean_model("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics"), "AMD Ryzen 7 7840HS");
        assert_eq!(clean_model("AMD Ryzen 5 3600 6-Core Processor"), "AMD Ryzen 5 3600");
        assert_eq!(clean_model("Intel(R) Core(TM) i7-8550U CPU @ 1.80GHz"), "Core i7-8550U");
    }
}
