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
