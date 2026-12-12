//! Choose X11 or Wayland for the next login, the way the login screen's session menu does: through
//! AccountsService. Only offered with a display manager that reads it (GDM, LightDM) and when the
//! current desktop has both an X11 and a Wayland session installed.

use std::path::{Path, PathBuf};

use zbus::blocking::{Connection, Proxy};
use zbus::proxy::CacheProperties;

use crate::platform::sysfs;

#[derive(Debug, Clone)]
pub struct SessionCtl {
    conn: Connection,
    user_path: String,
    /// session file names (without .desktop) for each type
    x11: String,
    wayland: String,
    pub desktop_name: String,
}

fn display_manager() -> Option<String> {
    sysfs::link_name("/etc/systemd/system/display-manager.service")
        .map(|s| s.trim_end_matches(".service").to_string())
        .or_else(|| {
            sysfs::read("/etc/X11/default-display-manager")
                .and_then(|p| Path::new(&p).file_name().map(|f| f.to_string_lossy().into_owned()))
        })
}

fn desktop_names(file: &Path) -> Vec<String> {
    sysfs::read(file)
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("DesktopNames="))
        .map(|v| v.split(';').filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase()).collect())
        .unwrap_or_default()
}

fn session_name(file: &Path) -> String {
    sysfs::read(file)
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("Name="))
        .unwrap_or("")
        .to_string()
}

/// Pick the session file for `dir` matching the current desktop, preferring names that say the type.
fn pick(dir: &str, current: &[String], prefer: &[&str]) -> Option<(String, String)> {
    let mut cands: Vec<PathBuf> = sysfs::list(dir)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
        .filter(|p| {
            let names = desktop_names(p);
            !names.is_empty() && current.iter().any(|c| names.contains(c))
        })
        .collect();
    cands.sort_by_key(|p| {
        let n = sysfs::file_name(p);
        let typed = prefer.iter().any(|w| n.contains(w));
        // the exact same desktop list as the running session first, then the explicit type name
        (!typed, n.len())
    });
    let p = cands.into_iter().next()?;
    let stem = p.file_stem()?.to_string_lossy().into_owned();
    Some((stem, session_name(&p)))
}

fn user_proxy<'a>(conn: &Connection, path: &'a str) -> zbus::Result<Proxy<'a>> {
    zbus::blocking::proxy::Builder::<Proxy>::new(conn)
        .destination("org.freedesktop.Accounts")?
        .path(path)?
        .interface("org.freedesktop.Accounts.User")?
        .cache_properties(CacheProperties::No)
        .build()
}

impl SessionCtl {
    pub fn detect() -> Option<Self> {
        let dm = display_manager()?;
        if !(dm.starts_with("gdm") || dm.starts_with("lightdm")) {
            return None;
        }
        let current: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();
        if current.is_empty() {
            return None;
        }
        let (x11, xname) = pick("/usr/share/xsessions", &current, &["xorg", "x11"])?;
        let (wayland, _) = pick("/usr/share/wayland-sessions", &current, &["wayland"])?;
        let conn = Connection::system().ok()?;
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let user_path = format!("/org/freedesktop/Accounts/User{uid}");
        user_proxy(&conn, &user_path).ok()?.get_property::<String>("Session").ok()?;
        let desktop_name = xname.replace(" on Xorg", "").replace(" on X11", "").replace(" (X11)", "");
        Some(Self {
            conn,
            user_path,
            x11,
            wayland,
            desktop_name: if desktop_name.is_empty() { "Desktop".into() } else { desktop_name },
        })
    }

    /// "x11", "wayland" or "default" for the next login.
    pub fn next(&self) -> String {
        let Ok(p) = user_proxy(&self.conn, &self.user_path) else { return "default".into() };
        let ty = p.get_property::<String>("SessionType").unwrap_or_default();
        if ty == "x11" || ty == "wayland" {
            return ty;
        }
        let s = p.get_property::<String>("Session").unwrap_or_default();
        if s.is_empty() {
            "default".into()
        } else if s == self.x11 || s.contains("xorg") || s.contains("x11") {
            "x11".into()
        } else if s == self.wayland || s.contains("wayland") {
            "wayland".into()
        } else {
            "default".into()
        }
    }

    pub fn set(&self, ty: &str) -> Result<(), String> {
        let p = user_proxy(&self.conn, &self.user_path).map_err(|e| e.to_string())?;
        let file = if ty == "x11" { &self.x11 } else { &self.wayland };
        p.call::<_, _, ()>("SetSession", &(file.as_str(),))
            .map_err(|e| format!("AccountsService refused: {e}"))?;
        // SessionType exists in newer AccountsService; older versions infer it from the session file.
        let _ = p.call::<_, _, ()>("SetSessionType", &(ty,));
        Ok(())
    }
}
