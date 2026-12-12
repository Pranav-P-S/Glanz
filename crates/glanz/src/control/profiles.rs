//! Power profiles, from whichever service the distribution ships:
//! * power-profiles-daemon (GNOME, KDE, most distros) and tuned-ppd (Fedora 41+, RHEL): same D-Bus API,
//!   allowed for the active desktop user without a password;
//! * system76-power (Pop!_OS);
//! * otherwise the ACPI platform profile in sysfs, changed through the privileged helper.

use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedValue;

use super::privileged::{self, Request};
use crate::platform::sysfs;

const PPD: [(&str, &str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
        "org.freedesktop.UPower.PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles", "net.hadess.PowerProfiles"),
];
const S76: (&str, &str, &str) =
    ("com.system76.PowerDaemon", "/com/system76/PowerDaemon", "com.system76.PowerDaemon");
const PLATFORM: &str = "/sys/firmware/acpi/platform_profile";

enum Kind {
    Ppd { conn: Connection, idx: usize },
    System76 { conn: Connection },
    Platform,
    None,
}

pub struct ProfileBackend {
    kind: Kind,
}

fn proxy<'a>(conn: &Connection, (dest, path, iface): (&'a str, &'a str, &'a str)) -> zbus::Result<Proxy<'a>> {
    zbus::blocking::proxy::Builder::<Proxy>::new(conn)
        .destination(dest)?
        .path(path)?
        .interface(iface)?
        .cache_properties(CacheProperties::No)
        .build()
}

impl ProfileBackend {
    pub fn detect() -> Self {
        if let Ok(conn) = Connection::system() {
            for (idx, t) in PPD.iter().enumerate() {
                if proxy(&conn, *t).and_then(|p| p.get_property::<String>("ActiveProfile")).is_ok() {
                    return Self { kind: Kind::Ppd { conn, idx } };
                }
            }
            if proxy(&conn, S76).and_then(|p| p.call::<_, _, String>("GetProfile", &())).is_ok() {
                return Self { kind: Kind::System76 { conn } };
            }
        }
        if sysfs::exists(PLATFORM) {
            return Self { kind: Kind::Platform };
        }
        Self { kind: Kind::None }
    }

    /// Changing the profile asks for a password (platform profile through the helper).
    pub fn needs_auth(&self) -> bool {
        matches!(self.kind, Kind::Platform)
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Ppd { idx: 0, .. } => "power-profiles-daemon / tuned-ppd (UPower.PowerProfiles)",
            Kind::Ppd { .. } => "power-profiles-daemon (net.hadess)",
            Kind::System76 { .. } => "system76-power",
            Kind::Platform => "ACPI platform_profile (sysfs)",
            Kind::None => "none",
        }
    }

    /// (active profile, choices), using power-profiles-daemon's names where they map.
    pub fn read(&self) -> (Option<String>, Vec<String>) {
        match &self.kind {
            Kind::Ppd { conn, idx } => {
                let Ok(p) = proxy(conn, PPD[*idx]) else { return (None, vec![]) };
                let active = p.get_property::<String>("ActiveProfile").ok();
                let choices = p
                    .get_property::<Vec<HashMap<String, OwnedValue>>>("Profiles")
                    .map(|v| {
                        v.into_iter()
                            .filter_map(|m| m.get("Profile").and_then(|o| String::try_from(o.clone()).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                (active, choices)
            }
            Kind::System76 { conn } => {
                let active = proxy(conn, S76)
                    .and_then(|p| p.call::<_, _, String>("GetProfile", &()))
                    .ok()
                    .map(|s| match s.to_ascii_lowercase().as_str() {
                        "battery" => "power-saver".to_string(),
                        other => other.to_string(),
                    });
                (active, vec!["power-saver".into(), "balanced".into(), "performance".into()])
            }
            Kind::Platform => {
                let active = sysfs::read(PLATFORM);
                let choices = sysfs::read("/sys/firmware/acpi/platform_profile_choices")
                    .map(|c| sysfs::parse_choices(&c).0)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|c| c != "custom")
                    .collect();
                (active, choices)
            }
            Kind::None => (None, vec![]),
        }
    }

    pub fn set(&self, profile: &str) -> Result<(), String> {
        match &self.kind {
            Kind::Ppd { conn, idx } => proxy(conn, PPD[*idx])
                .map_err(|e| e.to_string())?
                .set_property("ActiveProfile", profile)
                .map_err(|e| format!("power-profiles-daemon refused: {e}")),
            Kind::System76 { conn } => {
                let method = match profile {
                    "power-saver" => "Battery",
                    "performance" => "Performance",
                    _ => "Balanced",
                };
                proxy(conn, S76)
                    .and_then(|p| p.call::<_, _, ()>(method, &()))
                    .map_err(|e| format!("system76-power refused: {e}"))
            }
            Kind::Platform => privileged::apply(&Request::PlatformProfile(profile.to_string())),
            Kind::None => Err("No power profile service found".into()),
        }
    }
}

/// Display name and the order profiles cycle in.
pub fn label(p: &str) -> String {
    match p {
        "power-saver" | "low-power" => "Power saver".into(),
        "quiet" => "Quiet".into(),
        "cool" => "Cool".into(),
        "balanced" => "Balanced".into(),
        "balanced-performance" => "Balanced+".into(),
        "performance" => "Performance".into(),
        "max-power" => "Max power".into(),
        "custom" => "Custom".into(),
        other => {
            let mut c = other.replace(['-', '_'], " ");
            if let Some(f) = c.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            c
        }
    }
}
