//! Settings in `$XDG_CONFIG_HOME/glanz/config.toml`. Unknown keys are ignored and missing ones fall back
//! to defaults, so the file can be edited by hand and survives upgrades.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub zoom: f32,
    /// Frame rate while the window is neither focused nor hovered.
    pub idle_fps: u32,
    pub sample_interval_ms: u32,
    pub compact: bool,
    pub pinned: bool,
    pub fahrenheit: bool,
    /// Move the layout by 1-2 px every two minutes (OLED burn-in protection).
    pub oled_shift: bool,
    pub show_stats: bool,
    /// Process list order: cpu, memory, gpu, vram, network or disk.
    pub process_sort: crate::platform::procs::ProcSort,
    /// Run through XWayland when both are available (window pinning and positions on GNOME Wayland).
    pub prefer_x11: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            idle_fps: 30,
            sample_interval_ms: 250,
            compact: false,
            pinned: false,
            fahrenheit: false,
            oled_shift: true,
            show_stats: true,
            process_sort: Default::default(),
            prefer_x11: false,
        }
    }
}

/// Window geometry in physical pixels.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct WindowConfig {
    pub dash_x: Option<f32>,
    pub dash_y: Option<f32>,
    pub dash_w: Option<f32>,
    pub dash_h: Option<f32>,
    pub strip_x: Option<f32>,
    pub strip_y: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RgbConfig {
    /// OpenRGB profile loaded by "on" (save it in OpenRGB under this name).
    pub profile: String,
    /// OpenRGB device index or name switched by "off" and the fallback "on".
    pub device: String,
    /// Last state set from Glanz.
    pub last_state: Option<bool>,
}

impl Default for RgbConfig {
    fn default() -> Self {
        Self { profile: "glanz-on".into(), device: "0".into(), last_state: None }
    }
}

/// Bumped when a stored value changes meaning; older files are migrated in [`Config::load`].
const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// File format version (0 = written by Glanz 0.2.0 before versioning). The field-level default
    /// makes a file without it read as 0, while a brand-new config starts at the current version.
    #[serde(default)]
    pub version: u32,
    pub ui: UiConfig,
    pub window: WindowConfig,
    pub rgb: RgbConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            ui: UiConfig::default(),
            window: WindowConfig::default(),
            rgb: RgbConfig::default(),
        }
    }
}

pub fn dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
        .join("glanz")
}

pub fn path() -> PathBuf {
    dir().join("config.toml")
}

impl Config {
    pub fn load() -> Self {
        let p = path();
        match std::fs::read_to_string(&p) {
            Ok(text) => toml::from_str::<Config>(&text).unwrap_or_else(|e| {
                log::warn!("ignoring invalid {}: {e}", p.display());
                Config::default()
            }),
            Err(_) => Self::import_glance().unwrap_or_default(),
        }
        .sanitized()
    }

    fn sanitized(mut self) -> Self {
        if self.version < 1 {
            // 0.2.0 imported glance's zoom, which already contained the HiDPI factor (2x on top of 2x).
            self.ui.zoom = 1.0;
            self.window.dash_w = None;
            self.window.dash_h = None;
        }
        self.version = CONFIG_VERSION;
        self.ui.zoom = self.ui.zoom.clamp(0.7, 2.0);
        self.ui.idle_fps = self.ui.idle_fps.clamp(5, 120);
        self.ui.sample_interval_ms = self.ui.sample_interval_ms.clamp(100, 5000);
        self.window.dash_w = self.window.dash_w.map(|w| w.max(600.0));
        self.window.dash_h = self.window.dash_h.map(|h| h.max(400.0));
        self
    }

    /// First start after upgrading from the C++ "glance": carry over the basic preferences.
    fn import_glance() -> Option<Self> {
        let old = dir().parent()?.join("glance/glance.ini");
        let text = std::fs::read_to_string(old).ok()?;
        let mut c = Config::default();
        for l in text.lines() {
            let Some((k, v)) = l.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                // "zoom" is not carried over: glance's zoom included the HiDPI scale, Glanz's does not
                "idle_fps" => c.ui.idle_fps = v.parse().unwrap_or(30),
                "compact" => c.ui.compact = v == "1",
                "pinned" => c.ui.pinned = v == "1",
                _ => {}
            }
        }
        Some(c)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let p = path();
        std::fs::create_dir_all(dir()).with_context(|| format!("create {}", dir().display()))?;
        let body = format!(
            "# Glanz settings. Edit while Glanz is closed; unknown keys are ignored.\n\n{}",
            toml::to_string_pretty(self)?
        );
        let tmp = p.with_extension("toml.tmp");
        std::fs::write(&tmp, body).with_context(|| format!("write {}", tmp.display()))?;
        std::fs::rename(&tmp, &p).with_context(|| format!("replace {}", p.display()))?;
        Ok(())
    }
}

/// Record the RGB state right away (from a worker thread), so it survives a crash or a kill.
pub fn save_rgb_state(path: &Path, on: bool) {
    let mut c: Config =
        std::fs::read_to_string(path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
    c.rgb.last_state = Some(on);
    let _ = c.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_uses_defaults() {
        let c: Config = toml::from_str("[ui]\nzoom = 1.5\n").unwrap();
        assert_eq!(c.ui.zoom, 1.5);
        assert_eq!(c.ui.idle_fps, 30);
        assert_eq!(c.rgb.profile, "glanz-on");
    }

    #[test]
    fn roundtrip() {
        let c = Config::default();
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.ui.sample_interval_ms, c.ui.sample_interval_ms);
    }

    #[test]
    fn old_files_lose_the_double_scaled_zoom() {
        let c: Config =
            toml::from_str("[ui]\nzoom = 2.0\n[window]\ndash_w = 5200.0\ndash_h = 3300.0\n").unwrap();
        let c = c.sanitized();
        assert_eq!(c.ui.zoom, 1.0);
        assert_eq!(c.window.dash_w, None);
        assert_eq!(c.version, CONFIG_VERSION);
        // a current file keeps its zoom
        let c: Config = toml::from_str("version = 1\n[ui]\nzoom = 1.4\n").unwrap();
        assert_eq!(c.sanitized().ui.zoom, 1.4);
    }

    #[test]
    fn sanitize_clamps() {
        let mut c = Config::default();
        c.ui.zoom = 9.0;
        c.ui.idle_fps = 0;
        let c = c.sanitized();
        assert_eq!(c.ui.zoom, 2.0);
        assert_eq!(c.ui.idle_fps, 5);
    }
}
