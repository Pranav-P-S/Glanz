//! Palette (true black for OLED, dim cards, one accent per subsystem), fonts and icons.

use egui::Color32;

pub const fn hex(h: u32) -> Color32 {
    Color32::from_rgb(((h >> 16) & 255) as u8, ((h >> 8) & 255) as u8, (h & 255) as u8)
}

pub mod k {
    use super::hex;
    use egui::Color32;
    pub const BG: Color32 = hex(0x000000);
    pub const CARD: Color32 = hex(0x0A0D12);
    pub const BORDER: Color32 = hex(0x171C24);
    pub const BORDER_HI: Color32 = hex(0x2C3544);
    pub const TEXT: Color32 = hex(0xDDE3EA);
    pub const DIM: Color32 = hex(0x8B95A5);
    pub const FAINT: Color32 = hex(0x4B5363);
    pub const TRACK: Color32 = hex(0x151A21);
    pub const GRID: Color32 = hex(0x10151B);
    pub const CPU_P: Color32 = hex(0x38BDF8);
    pub const CPU_E: Color32 = hex(0x818CF8);
    pub const GPU: Color32 = hex(0x7CE38B);
    pub const VRAM: Color32 = hex(0xD9F99D);
    pub const IGPU: Color32 = hex(0x60A5FA);
    pub const NPU: Color32 = hex(0xC084FC);
    pub const RAM: Color32 = hex(0xFBBF24);
    pub const CACHE: Color32 = hex(0x6B5418);
    pub const RD: Color32 = hex(0xF472B6);
    pub const WR: Color32 = hex(0xFB923C);
    pub const RX: Color32 = hex(0x2DD4BF);
    pub const TX: Color32 = hex(0xA3E635);
    pub const GOOD: Color32 = hex(0x4ADE80);
    pub const WARN: Color32 = hex(0xFACC15);
    pub const HOT: Color32 = hex(0xFB923C);
    pub const CRIT: Color32 = hex(0xF87171);
    pub const WHITE: Color32 = hex(0xFFFFFF);
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

pub fn shade(c: Color32, k: f32) -> Color32 {
    let s = |x: u8| (x as f32 * k).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(s(c.r()), s(c.g()), s(c.b()))
}

/// Opacity applied on top of a colour (premultiplied correctly).
pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

/// Green -> yellow -> orange -> red as a temperature approaches the hardware's critical value.
pub fn temp_col(c: f32, crit: f32) -> Color32 {
    if c <= 0.0 || c.is_nan() {
        return k::FAINT;
    }
    let f = c / crit.max(50.0); // fraction of critical
    if f < 0.55 {
        k::GOOD
    } else if f < 0.75 {
        mix(k::GOOD, k::WARN, (f - 0.55) / 0.2)
    } else if f < 0.9 {
        mix(k::WARN, k::HOT, (f - 0.75) / 0.15)
    } else {
        mix(k::HOT, k::CRIT, (f - 0.9) / 0.1)
    }
}

/// Phosphor icons (MIT licensed, bundled through egui-phosphor).
pub mod icon {
    pub use egui_phosphor::regular::*;
}

// ---- fonts ------------------------------------------------------------------------------------------

use std::path::PathBuf;

fn fc_match(pattern: &str) -> Option<PathBuf> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{file}", pattern]).output().ok()?;
    let p = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    (p.exists() && matches!(ext.as_str(), "ttf" | "otf")).then_some(p)
}

pub const TITLE: &str = "title";

/// The desktop's own sans-serif and monospace fonts (through fontconfig), with egui's bundled fonts
/// and the Phosphor icon font as fallbacks, so text matches the distribution and nothing is missing.
pub fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontDefinitions, FontFamily};
    use std::sync::Arc;
    let mut defs = FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut defs, egui_phosphor::Variant::Regular);
    let mut load = |key: &str, pattern: &str| -> Option<String> {
        let path = fc_match(pattern)?;
        let bytes = std::fs::read(&path).ok()?;
        defs.font_data.insert(key.to_string(), Arc::new(FontData::from_owned(bytes)));
        log::debug!("font {key}: {}", path.display());
        Some(key.to_string())
    };
    let sans = load("sys-sans", "sans-serif");
    let bold = load("sys-sans-bold", "sans-serif:weight=200");
    let mono = load("sys-mono", "monospace");
    let base_prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let base_mono = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let with = |first: Option<String>, rest: &[String]| {
        let mut v: Vec<String> = first.into_iter().collect();
        for r in rest {
            if !v.contains(r) {
                v.push(r.clone());
            }
        }
        if !v.contains(&"phosphor".to_string()) {
            v.push("phosphor".into());
        }
        v
    };
    defs.families.insert(FontFamily::Proportional, with(sans.clone(), &base_prop));
    defs.families.insert(FontFamily::Monospace, with(mono, &base_mono));
    defs.families.insert(FontFamily::Name(TITLE.into()), with(bold.or(sans), &base_prop));
    ctx.set_fonts(defs);
}
