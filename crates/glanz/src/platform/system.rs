//! Host, distribution, kernel and desktop session.

use super::sysfs;

#[derive(Debug, Clone, Default)]
pub struct SystemInfo {
    pub host: String,
    pub os: String,
    pub kernel: String,
    /// "x11", "wayland", "tty" or "" (XDG_SESSION_TYPE)
    pub session_type: String,
    /// XDG_CURRENT_DESKTOP, e.g. "ubuntu:GNOME" or "KDE"
    pub desktop: String,
    /// Model from DMI, e.g. "LENOVO 83JX" (empty on most ARM boards)
    pub model: String,
    pub is_laptop: bool,
}

impl SystemInfo {
    pub fn probe() -> Self {
        let host = sysfs::read("/proc/sys/kernel/hostname").unwrap_or_default();
        let kernel = sysfs::read("/proc/sys/kernel/osrelease").unwrap_or_default();
        let os = os_release();
        let vendor = sysfs::read("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
        let product = ["product_version", "product_name"]
            .iter()
            .filter_map(|f| sysfs::read(format!("/sys/class/dmi/id/{f}")))
            .find(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none") && !s.contains("O.E.M"))
            .unwrap_or_default();
        let model = sysfs::read("/sys/firmware/devicetree/base/model")
            .map(|s| s.trim_end_matches('\0').to_string())
            .unwrap_or_else(|| format!("{vendor} {product}").trim().to_string());
        // SMBIOS chassis types 8-14, 30-32 are portables.
        let chassis: u32 = sysfs::read_num("/sys/class/dmi/id/chassis_type").unwrap_or(0);
        let is_laptop = matches!(chassis, 8..=14 | 30..=32);
        Self {
            host,
            os,
            kernel,
            session_type: std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
            desktop: std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            model,
            is_laptop,
        }
    }
}

fn os_release() -> String {
    let text =
        sysfs::read("/etc/os-release").or_else(|| sysfs::read("/usr/lib/os-release")).unwrap_or_default();
    let get = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|v| v.strip_prefix('=')))
            .map(|v| v.trim_matches('"').to_string())
    };
    get("PRETTY_NAME").or_else(|| get("NAME")).unwrap_or_else(|| "Linux".into())
}

fn local_time() -> libc::tm {
    // SAFETY: time accepts a null pointer, and localtime_r only writes into the tm we pass.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    }
}

/// The local time in ISO 8601 with its offset, such as "2026-03-14T15:09:26+05:30".
pub fn timestamp() -> String {
    let t = local_time();
    let offset = t.tm_gmtoff / 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec,
        if offset < 0 { '-' } else { '+' },
        offset.abs() / 60,
        offset.abs() % 60
    )
}

/// The local time for a file name, such as "20260314-150926".
pub fn file_stamp() -> String {
    timestamp()[..19].replace(['-', ':'], "").replace('T', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_a_fixed_shape() {
        let t = timestamp();
        assert_eq!(t.len(), 25, "{t}");
        assert!(t.as_bytes()[10] == b'T' && t[11..13].parse::<u32>().unwrap() < 24);
        let f = file_stamp();
        assert!(f.len() == 15 && f.chars().all(|c| c.is_ascii_digit() || c == '-'), "{f}");
    }
}
