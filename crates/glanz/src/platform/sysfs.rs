//! Small helpers for reading procfs / sysfs without allocating more than needed.

use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

/// Read a whole file and trim trailing whitespace / NULs. `None` if missing or unreadable.
pub fn read(path: impl AsRef<Path>) -> Option<String> {
    let s = fs::read_to_string(path).ok()?;
    Some(s.trim_end_matches(['\n', '\r', ' ', '\0', '\t']).to_string())
}

pub fn read_num<T: std::str::FromStr>(path: impl AsRef<Path>) -> Option<T> {
    read(path)?.trim().parse().ok()
}

pub fn exists(path: impl AsRef<Path>) -> bool {
    path.as_ref().exists()
}

/// Entries of a directory, sorted by name (sysfs order is not stable).
pub fn list(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    v
}

pub fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Basename of a symlink target, e.g. the driver name behind `device/driver`.
pub fn link_name(p: impl AsRef<Path>) -> Option<String> {
    fs::read_link(p).ok().and_then(|t| t.file_name().map(|s| s.to_string_lossy().into_owned()))
}

/// "hwmon10" sorts after "hwmon9".
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let split = |s: &str| {
        let i = s.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
        (s[..i].to_string(), s[i..].parse::<u64>().ok())
    };
    let (pa, na) = split(a);
    let (pb, nb) = split(b);
    pa.cmp(&pb).then(na.cmp(&nb)).then(a.cmp(b))
}

/// `Fast Standard [Long_Life]` -> (["Fast", "Standard", "Long_Life"], Some("Long_Life"))
pub fn parse_choices(s: &str) -> (Vec<String>, Option<String>) {
    let mut all = Vec::new();
    let mut sel = None;
    for w in s.split_whitespace() {
        let clean = w.trim_matches(|c| c == '[' || c == ']').to_string();
        if w.starts_with('[') {
            sel = Some(clean.clone());
        }
        all.push(clean);
    }
    (all, sel)
}

/// A sysfs attribute kept open and re-read with `pread` at offset 0: sysfs regenerates the value on
/// every read from the start, so the hot sampling path needs no open/close per tick.
#[derive(Default)]
pub struct SysFile {
    file: Option<File>,
}

impl SysFile {
    pub fn open(path: impl AsRef<Path>) -> Self {
        Self { file: File::open(path).ok() }
    }

    pub fn ok(&self) -> bool {
        self.file.is_some()
    }

    pub fn read_str(&self) -> Option<String> {
        let f = self.file.as_ref()?;
        let mut buf = [0u8; 256];
        let n = f.read_at(&mut buf, 0).ok()?;
        let s = std::str::from_utf8(&buf[..n]).ok()?;
        Some(s.trim_end_matches(['\n', ' ', '\0']).to_string())
    }

    pub fn read_i64(&self) -> Option<i64> {
        let f = self.file.as_ref()?;
        let mut buf = [0u8; 64];
        let n = f.read_at(&mut buf, 0).ok()?;
        std::str::from_utf8(&buf[..n]).ok()?.trim().parse().ok()
    }

    pub fn read_f32(&self, scale: f32) -> Option<f32> {
        self.read_i64().map(|v| v as f32 / scale)
    }
}

/// Lines of /usr/share/hwdata/pci.ids (or the pciutils copy), used to name GPUs / NPUs.
pub fn pci_name(vendor: u16, device: u16) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let path = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids", "/usr/share/pci.ids"]
        .into_iter()
        .find(|p| Path::new(p).exists())?;
    let rd = BufReader::new(File::open(path).ok()?);
    let vtag = format!("{vendor:04x}");
    let dtag = format!("\t{device:04x}");
    let mut in_vendor = false;
    for line in rd.lines().map_while(Result::ok) {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            if in_vendor {
                break;
            }
            in_vendor = line.starts_with(&vtag);
        } else if in_vendor && line.starts_with(&dtag) && !line.starts_with("\t\t") {
            let name = line[dtag.len()..].trim().to_string();
            // Prefer the marketing name in brackets: "AD107M [GeForce RTX 4060 Max-Q / Mobile]".
            if let (Some(a), Some(b)) = (name.find('['), name.rfind(']'))
                && b > a + 1
            {
                return Some(name[a + 1..b].to_string());
            }
            return Some(name);
        }
    }
    None
}

/// Critical (else max) temperature next to a hwmon `tempN_input`, in °C, if the chip reports a sane one.
pub fn hwmon_temp_limit(input: &Path) -> Option<f32> {
    let p = input.to_string_lossy();
    let base = p.strip_suffix("_input")?;
    ["_crit", "_max", "_emergency"]
        .iter()
        .filter_map(|suf| read_num::<f32>(format!("{base}{suf}")))
        .map(|v| v / 1000.0)
        .find(|v| (40.0..=150.0).contains(v))
}

pub fn hex_u16(p: impl AsRef<Path>) -> Option<u16> {
    let s = read(p)?;
    u16::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort() {
        let mut v = vec!["hwmon10", "hwmon2", "hwmon1"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["hwmon1", "hwmon2", "hwmon10"]);
    }

    #[test]
    fn choices() {
        let (all, sel) = parse_choices("low-power balanced [performance]");
        assert_eq!(all, ["low-power", "balanced", "performance"]);
        assert_eq!(sel.as_deref(), Some("performance"));
        assert_eq!(parse_choices("").0.len(), 0);
    }
}
