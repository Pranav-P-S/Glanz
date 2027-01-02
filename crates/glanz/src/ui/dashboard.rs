//! The dashboard: a header with quick-control chips and cards that appear only for hardware present.

use std::collections::VecDeque;

use egui::{Color32, Pos2, Rect, pos2, vec2};

use super::draw::{Font, Gfx, ease_out, gb, hours, rate, size_mb, uptime};
use super::theme::{icon, k, mix, temp_col};
use super::{Intent, Menu};
use crate::control::{self, Task};
use crate::platform::cpu::CoreKind;
use crate::platform::gpu::{GpuInfo, GpuKind, GpuSnap, GpuState, GpuVendor};
use crate::platform::power::{BatStatus, ChargeControl};
use crate::platform::procs::ProcRow;
use crate::platform::readings::Stats;
use crate::platform::{Hardware, HistPoint, MAX_GPU_HIST, Snapshot};
use crate::record::Status;

/// Everything a frame draws from (read under the sampler lock).
pub struct Data<'a> {
    pub hw: &'a Hardware,
    pub s: &'a Snapshot,
    pub hist: &'a VecDeque<HistPoint>,
    pub procs: &'a [ProcRow],
    pub profile: Option<&'a str>,
    pub profile_choices: &'a [String],
    pub view: &'a control::View,
    pub fps: f32,
    pub live: bool,
    pub pinned: bool,
    pub show_help: bool,
    pub sort: crate::platform::procs::ProcSort,
    pub tcp_supported: bool,
    pub stats: &'a Stats,
    pub recording: &'a Status,
    /// What happened to the last desktop notification, or "".
    pub alert_status: &'a str,
    pub show_stats: bool,
    pub fahrenheit: bool,
}

pub fn profile_icon(p: &str) -> (&'static str, Color32) {
    match p {
        "power-saver" | "low-power" | "quiet" | "cool" => (icon::LEAF, k::GOOD),
        "balanced" => (icon::SCALES, k::IGPU),
        "balanced-performance" | "performance" => (icon::ROCKET_LAUNCH, k::HOT),
        "max-power" => (icon::ROCKET_LAUNCH, k::CRIT),
        _ => (icon::GAUGE, k::DIM),
    }
}

pub fn recent_msg(v: &control::View) -> String {
    if v.msg_age < 8.0 { format!("\n\n{}", v.msg) } else { String::new() }
}

/// Short text describing the charge limit, e.g. "cap 80%" or "long life".
pub fn charge_suffix(d: &Data) -> Option<String> {
    if d.view.busy(Task::Charge) {
        return Some("…".into());
    }
    let p = &d.s.power;
    let first = d.hw.power.charge.first()?;
    Some(match first {
        ChargeControl::Threshold { .. } => format!("cap {}%", p.limit_end.unwrap_or(100)),
        ChargeControl::Types { .. } => match p.charge_type.as_deref() {
            Some("Long_Life") => "long life".into(),
            Some("Adaptive") => "adaptive".into(),
            Some("Custom") => format!("cap {}%", p.limit_end.unwrap_or(100)),
            Some("Fast") => "fast".into(),
            _ => "cap 100%".into(),
        },
        ChargeControl::Conservation { .. } => {
            if p.conservation == Some(true) {
                "cap ~80%".into()
            } else {
                "cap 100%".into()
            }
        }
    })
}

fn battery_chip(g: &mut Gfx, d: &Data, id: &str, p: Pos2, ax: f32, out: &mut Vec<Intent>) -> f32 {
    let b = &d.s.power;
    let suffix = charge_suffix(d).map(|s| format!("  ·  {s}")).unwrap_or_default();
    let mut c = if b.percent < 20.0 {
        k::CRIT
    } else if b.percent < 40.0 {
        k::WARN
    } else {
        k::GOOD
    };
    let (ic, label) = match b.status {
        BatStatus::Discharging => {
            (icon::BATTERY_HIGH, format!("{:.0}%  ·  {:.1} W{suffix}", b.percent, -b.watts))
        }
        BatStatus::Charging => {
            (icon::BATTERY_CHARGING, format!("{:.0}%  ·  +{:.1} W{suffix}", b.percent, b.watts))
        }
        _ => {
            c = k::RX;
            (
                if b.protected() { icon::SHIELD_CHECK } else { icon::PLUG },
                format!("{:.0}%  ·  AC{suffix}", b.percent),
            )
        }
    };
    let (r, w) = g.chip(id, p, Some(ic), &label, c, true, ax, 12.5);
    if r.clicked() {
        out.push(Intent::OpenMenu(Menu::Battery, r.rect.left_bottom() + vec2(0.0, 6.0)));
    }
    let state = match b.status {
        BatStatus::Discharging => "discharging".to_string(),
        BatStatus::Charging => "charging".to_string(),
        BatStatus::Full => "full".to_string(),
        BatStatus::NotCharging => "plugged in, not charging".to_string(),
        BatStatus::Unknown => {
            if b.on_ac {
                "on AC".into()
            } else {
                "idle".into()
            }
        }
    };
    let eta = b
        .time_left_h
        .map(|h| {
            format!("  ·  {} {}", hours(h), if b.status == BatStatus::Charging { "to full" } else { "left" })
        })
        .unwrap_or_default();
    g.tip(
        &r,
        format!(
            "Battery {:.0}%  ·  {state}{eta}\n\nClick for charge limit and battery health{}",
            b.percent,
            recent_msg(d.view)
        ),
    );
    w
}

fn chip_width(g: &Gfx, ic: &str, label: &str) -> f32 {
    20.0 + g.tsize(Font::Ui, 12.5, label).x + g.tsize(Font::Ui, 13.5, ic).x + 6.0
}

pub fn header(g: &mut Gfx, d: &Data, r: Rect, out: &mut Vec<Intent>) {
    g.alpha = ease_out(((g.now - g.start) / 0.4) as f32);
    let cy = r.center().y;
    let c = pos2(r.min.x + 12.0, cy);
    let pulse = 0.5 + 0.5 * (g.now as f32 * 2.2).sin();
    g.p.circle_filled(c, 9.0 + 3.0 * pulse, g.c(k::CPU_P, 0.10));
    g.p.circle_stroke(c, 7.5, egui::Stroke::new(2.0, g.c(k::CPU_P, 0.9)));
    g.p.circle_filled(c, 3.0, g.c(k::CPU_P, 1.0));
    let mut x = c.x + 18.0;
    x += g.text(Font::Title, 19.0, pos2(x, cy), k::TEXT, "Glanz", 0.0, 0.55) + 12.0;
    let host = format!("{}   ·   up {}", d.hw.system.host, uptime(d.s.uptime));
    x += g.text(Font::Ui, 12.5, pos2(x, cy), k::DIM, &host, 0.0, 0.5) + 24.0;
    let left_end = x;

    let mut bx = r.max.x - 14.0;
    if g.icon_btn("help", pos2(bx, cy), 14.0, icon::QUESTION, "Shortcuts  (H)", d.show_help, 1.0) {
        out.push(Intent::ToggleHelp);
    }
    bx -= 34.0;
    let settings_pos = pos2(bx - 140.0, cy + 18.0);
    if g.icon_btn("settings", pos2(bx, cy), 14.0, icon::GEAR, "Settings", false, 1.0) {
        out.push(Intent::OpenMenu(Menu::Settings, settings_pos));
    }
    bx -= 34.0;
    let recording = matches!(d.recording, Status::Recording(_));
    let tip = if recording { "Statistics, recording to CSV  (S)" } else { "Statistics  (S)" };
    if g.icon_btn("stats", pos2(bx, cy), 14.0, icon::CHART_LINE, tip, recording, 1.0) {
        out.push(Intent::OpenMenu(Menu::Stats, pos2(bx - super::overlays::STATS_WIDTH + 60.0, cy + 18.0)));
    }
    bx -= 34.0;
    let pin_tip = if d.pinned { "Always on top: ON  (P)" } else { "Keep on top  (P)" };
    if g.icon_btn(
        "pin",
        pos2(bx, cy),
        14.0,
        if d.pinned { icon::PUSH_PIN } else { icon::PUSH_PIN_SLASH },
        pin_tip,
        d.pinned,
        1.0,
    ) {
        out.push(Intent::TogglePin);
    }
    bx -= 34.0;
    if g.icon_btn("compact", pos2(bx, cy), 14.0, icon::ARROWS_IN, "Compact strip  (C)", false, 1.0) {
        out.push(Intent::ToggleCompact);
    }
    bx -= 30.0;

    // chips, right to left, each only if the machine has the feature and there is room
    let chip_y = cy - 12.75;
    let room = |g: &Gfx, w: f32, bx: f32| bx - w > left_end + 8.0 && g.alpha >= 0.0;
    if let Some(p) = d.profile {
        let (ic, col) = profile_icon(p);
        let label = if d.view.busy(Task::Profile) {
            format!("{}  …", crate::control::profiles::label(p))
        } else {
            crate::control::profiles::label(p)
        };
        if room(g, chip_width(g, ic, &label), bx) {
            let (r, w) = g.chip("prof", pos2(bx, chip_y), Some(ic), &label, col, true, 1.0, 12.5);
            if r.clicked() {
                out.push(Intent::OpenMenu(Menu::Profile, r.rect.left_bottom() + vec2(0.0, 6.0)));
            }
            g.tip(&r, format!("Power profile: {label}\nClick to choose another{}", recent_msg(d.view)));
            bx -= w + 8.0;
        }
    }
    if d.s.power.present {
        let est = chip_width(g, icon::PLUG, "100%  ·  +99.9 W  ·  cap 100%");
        if room(g, est, bx) {
            let w = battery_chip(g, d, "bat", pos2(bx, chip_y), 1.0, out);
            bx -= w + 8.0;
        }
    }
    if let Some((level, max)) = d.view.kbd {
        let label = if d.view.busy(Task::Kbd) {
            "…".to_string()
        } else if level == 0 {
            "off".into()
        } else {
            format!("{level}/{max}")
        };
        if room(g, chip_width(g, icon::KEYBOARD, &label), bx) {
            let (r, w) = g.chip(
                "kbd",
                pos2(bx, chip_y),
                Some(icon::KEYBOARD),
                &label,
                if level == 0 { k::DIM } else { k::WARN },
                true,
                1.0,
                12.5,
            );
            if r.clicked() {
                out.push(Intent::Kbd(if level >= max { 0 } else { level + 1 }));
            }
            g.tip(
                &r,
                format!(
                    "Keyboard backlight {level} of {max}\nClick: {}{}",
                    if level >= max { "off" } else { "brighter" },
                    recent_msg(d.view)
                ),
            );
            bx -= w + 8.0;
        }
    }
    if let Some(rgb) = &d.view.rgb {
        let off = rgb.on == Some(false);
        let label = if d.view.busy(Task::Rgb) {
            "RGB  …"
        } else if off {
            "RGB off"
        } else if rgb.on == Some(true) {
            "RGB on"
        } else {
            "RGB"
        };
        if room(g, chip_width(g, icon::LIGHTBULB, label), bx) {
            let (r, w) = g.chip(
                "rgb",
                pos2(bx, chip_y),
                Some(icon::LIGHTBULB),
                label,
                if off { k::DIM } else { k::CPU_E },
                !d.view.busy(Task::Rgb),
                1.0,
                12.5,
            );
            if r.clicked() {
                out.push(Intent::Rgb);
            }
            let action = if off {
                if rgb.profile_exists {
                    format!("turn on with OpenRGB profile '{}'", rgb.profile)
                } else {
                    format!(
                        "turn on (Rainbow Wave).\nSave your look in OpenRGB as profile '{}'\nand Glanz will load it instead.",
                        rgb.profile
                    )
                }
            } else {
                "turn off (static black)".into()
            };
            g.tip(&r, format!("RGB lighting (OpenRGB)\n\nClick: {action}{}", recent_msg(d.view)));
            bx -= w + 8.0;
        }
    }
    if let Some(sv) = &d.view.session {
        let name = |t: &str| match t {
            "x11" => "X11",
            "wayland" => "Wayland",
            _ => "?",
        };
        let pending = !sv.next.is_empty() && sv.next != "default" && sv.next != sv.now;
        let label = if d.view.busy(Task::Session) {
            format!("{}  …", name(&sv.now))
        } else if pending {
            format!("{}  →  {}", name(&sv.now), name(&sv.next))
        } else {
            name(&sv.now).to_string()
        };
        if room(g, chip_width(g, icon::MONITOR, &label), bx) {
            let col = if pending {
                k::WARN
            } else if sv.now == "x11" {
                k::IGPU
            } else {
                k::NPU
            };
            let (r, w) = g.chip(
                "sess",
                pos2(bx, chip_y),
                Some(icon::MONITOR),
                &label,
                col,
                !d.view.busy(Task::Session),
                1.0,
                12.5,
            );
            if r.clicked() {
                out.push(Intent::Session);
            }
            let eff =
                if sv.next.is_empty() || sv.next == "default" { sv.now.as_str() } else { sv.next.as_str() };
            g.tip(
                &r,
                format!(
                    "Desktop session now: {} on {}\nNext login: {}\n\nClick: next login uses {}.\nNothing closes now; log out and back in to switch.{}",
                    sv.desktop,
                    name(&sv.now),
                    if sv.next == "default" || sv.next.is_empty() { "login screen default".to_string() } else { name(&sv.next).to_string() },
                    if eff == "x11" { "Wayland" } else { "X11" },
                    recent_msg(d.view)
                ),
            );
            bx -= w + 8.0;
        }
    }
    if d.show_stats {
        let stats =
            format!("{:.0} fps   ·   {:.1}% of 1 core   ·   {:.0} MB", d.fps, d.s.self_cpu, d.s.self_mb);
        if bx - g.tsize(Font::Ui, 12.0, &stats).x - 10.0 > left_end {
            g.text(
                Font::Ui,
                12.0,
                pos2(bx - 4.0, cy),
                if d.live { k::DIM } else { k::FAINT },
                &stats,
                1.0,
                0.5,
            );
        }
    }
}

// ---------------------------------------------------------------- CPU

fn core_bars(g: &mut Gfx, d: &Data, r: Rect) {
    let info = &d.hw.cpu;
    let n = info.ncpu.min(d.s.cpu.per_core.len());
    if n == 0 {
        return;
    }
    // performance cores first, efficiency cores in a second group
    let mut order: Vec<usize> = (0..n).filter(|&i| info.kinds[i] != CoreKind::Efficiency).collect();
    let split = order.len();
    order.extend((0..n).filter(|&i| info.kinds[i] == CoreKind::Efficiency));
    let label_h = 15.0;
    let gap = if n > 64 { 1.0 } else { 3.0 };
    let group_gap = if info.hybrid { 12.0 } else { 0.0 };
    let w = ((r.width() - group_gap - gap * (n as f32 - 1.0)) / n as f32).max(1.0);
    let bottom = r.max.y - label_h;
    let (mut x, mut x_e) = (r.min.x, 0.0);
    let crit = info.temp_crit.unwrap_or(100.0);
    for (slot, &i) in order.iter().enumerate() {
        if slot == split && slot > 0 && info.hybrid {
            x += group_gap;
            x_e = x;
        }
        let p = info.kinds[i] != CoreKind::Efficiency;
        let v = (g.sm(("core", i), d.s.cpu.per_core[i], 12.0) / 100.0).clamp(0.0, 1.0);
        let c = if p { k::CPU_P } else { k::CPU_E };
        let br = Rect::from_min_max(pos2(x, r.min.y), pos2(x + w, bottom));
        let rr = egui::CornerRadius::same(if w > 6.0 { 3 } else { 0 });
        g.p.rect_filled(br, rr, g.c(k::TRACK, 1.0));
        let hgt = (br.height() * v).max(2.0);
        g.p.rect_filled(
            Rect::from_min_max(pos2(x, bottom - hgt), br.max),
            rr,
            g.c(c, 0.35 + 0.65 * (v * 1.5).min(1.0)),
        );
        let t = d.s.cpu.core_temp.get(i).copied().unwrap_or(f32::NAN);
        let tline = if t.is_nan() { d.s.cpu.temp.unwrap_or(0.0) } else { t };
        g.p.line_segment(
            [pos2(x + 1.0, r.min.y - 4.0), pos2(x + w - 1.0, r.min.y - 4.0)],
            egui::Stroke::new(2.0, g.c(temp_col(tline, crit), 0.8)),
        );
        let hit = Rect::from_min_max(pos2(x, r.min.y - 6.0), br.max);
        if g.ui.rect_contains_pointer(hit) {
            let kind = match info.kinds[i] {
                CoreKind::Performance => "  ·  P-core",
                CoreKind::Efficiency => "  ·  E-core",
                CoreKind::Uniform => "",
            };
            let temp = if t.is_nan() { String::new() } else { format!("\n{}", g.temp(t)) };
            let tip = format!(
                "CPU {i}{kind}\n{:.0}% busy\n{:.2} GHz{temp}",
                d.s.cpu.per_core[i],
                d.s.cpu.mhz.get(i).copied().unwrap_or(0.0) / 1000.0
            );
            let resp = g.interact(hit, ("core-hit", i), false);
            g.tip(&resp, tip);
        }
        x += w + gap;
    }
    let mut used_to = if info.hybrid {
        g.text(Font::Ui, 11.0, pos2(r.min.x, bottom + 3.0), k::FAINT, "P-cores", 0.0, 0.0);
        x_e + g.text(Font::Ui, 11.0, pos2(x_e, bottom + 3.0), k::FAINT, "E-cores", 0.0, 0.0)
    } else {
        r.min.x
            + g.text(Font::Ui, 11.0, pos2(r.min.x, bottom + 3.0), k::FAINT, &format!("{n} threads"), 0.0, 0.0)
    };
    let legend = "bar = load   ·   line = temperature";
    used_to += 16.0;
    if r.max.x - g.tsize(Font::Ui, 11.0, legend).x > used_to {
        g.text(Font::Ui, 11.0, pos2(r.max.x, bottom + 3.0), k::FAINT, legend, 1.0, 0.0);
    }
}

pub fn cpu_card(g: &mut Gfx, d: &Data, r: Rect) {
    let info = &d.hw.cpu;
    let sub = if info.hybrid {
        format!(
            "{}   ·   {}P + {}E threads",
            info.model,
            info.count(CoreKind::Performance),
            info.count(CoreKind::Efficiency)
        )
    } else {
        format!("{}   ·   {} cores / {} threads", info.model, info.physical_cores, info.ncpu)
    };
    let co = g.card("cpu", r, 0, k::CPU_P, icon::CPU, "CPU", &sub, 0.0);
    let b = co.body;
    let rr = 64f32.min((b.height() - 64.0) * 0.5).max(20.0);
    let c = pos2(b.min.x + rr + 10.0, b.min.y + rr + 8.0);
    let v = g.sm("cpu.v", d.s.cpu.total, 10.0);
    g.ring(c, rr, 9.0, v / 100.0, k::CPU_P, 1.0);
    g.ring_value(c, rr, v, k::CPU_P, Some("total"), 1.0);
    let mut ty = c.y + rr + 16.0;
    let crit = info.temp_crit.unwrap_or(100.0);
    match d.s.cpu.temp {
        Some(t) => {
            let t = g.sm("cpu.t", t, 6.0);
            g.text(
                Font::Num,
                15.0,
                pos2(c.x, ty),
                temp_col(t, crit),
                &format!("{} {}", icon::THERMOMETER, g.temp(t)),
                0.5,
                0.0,
            );
        }
        None => {
            g.text(Font::Num, 15.0, pos2(c.x, ty), k::FAINT, &format!("{} --", icon::THERMOMETER), 0.5, 0.0);
        }
    }
    ty += 22.0;
    let extra = d.s.cpu.power_w.map(|w| format!("   {w:.0} W")).unwrap_or_default();
    g.text(Font::Ui, 12.5, pos2(c.x, ty), k::DIM, &format!("load {:.2}{extra}", d.s.cpu.load[0]), 0.5, 0.0);

    let area = Rect::from_min_max(pos2(c.x + rr + 30.0, b.min.y), b.max);
    let mut lx = area.min.x;
    let ly = area.min.y + 8.0;
    if info.hybrid {
        let p = g.sm("cpu.p", d.s.cpu.p, 10.0);
        let e = g.sm("cpu.e", d.s.cpu.e, 10.0);
        g.legend(&mut lx, ly, k::CPU_P, "P-cores", &format!("{p:3.0}%  {:.2} GHz", d.s.cpu.mhz_p / 1000.0));
        g.legend(&mut lx, ly, k::CPU_E, "E-cores", &format!("{e:3.0}%  {:.2} GHz", d.s.cpu.mhz_e / 1000.0));
    } else {
        g.legend(&mut lx, ly, k::CPU_P, "All cores", &format!("{:.2} GHz", d.s.cpu.mhz_p / 1000.0));
        if info.max_mhz > 0.0 {
            g.legend(&mut lx, ly, k::FAINT, "max", &format!("{:.2} GHz", info.max_mhz / 1000.0));
        }
    }
    g.text(Font::Ui, 11.0, pos2(area.max.x, ly), k::FAINT, "60 s", 1.0, 0.5);
    let bars = Rect::from_min_max(pos2(area.min.x, area.max.y - 62.0), area.max);
    let gr = Rect::from_min_max(pos2(area.min.x, ly + 16.0), pos2(area.max.x, bars.min.y - 16.0));
    if info.hybrid {
        g.graph(
            "cpu.g",
            gr,
            d.hist,
            &[(&|h: &HistPoint| h.cpu_e, k::CPU_E, true), (&|h: &HistPoint| h.cpu_p, k::CPU_P, true)],
            100.0,
            60.0,
            None,
        );
    } else {
        g.graph("cpu.g", gr, d.hist, &[(&|h: &HistPoint| h.cpu, k::CPU_P, true)], 100.0, 60.0, None);
    }
    core_bars(g, d, bars);
}

// ---------------------------------------------------------------- GPU

fn resting_panel(g: &mut Gfx, a: Rect, info: &GpuInfo, st: GpuState) {
    let c = a.center();
    let breathe = 0.5 + 0.5 * (g.now as f32 * 1.3).sin();
    let sleeping = st == GpuState::Sleeping;
    let col = if sleeping {
        k::CPU_E
    } else if st == GpuState::NoData {
        k::FAINT
    } else {
        k::WARN
    };
    let iy = c.y - 42.0;
    g.p.circle_filled(pos2(c.x, iy), 26.0 + 6.0 * breathe, g.c(col, 0.05 + 0.04 * breathe));
    g.text(
        Font::Ui,
        30.0,
        pos2(c.x, iy),
        col,
        if st == GpuState::NoData { icon::GRAPHICS_CARD } else { icon::MOON },
        0.5,
        0.5,
    );
    let (title, l1, l2, l3): (&str, String, String, String) = match st {
        GpuState::Sleeping => (
            "Asleep  ·  ~0 W",
            "Powered down by runtime power management.".into(),
            "Glanz reads only its power state and never wakes it.".into(),
            "Live stats appear when an app uses it.".into(),
        ),
        GpuState::Resting => (
            "Idle",
            "No work for 5 s, so readings are paused".into(),
            "to let it power down. Resumes on its own.".into(),
            String::new(),
        ),
        _ => {
            let why = match (info.vendor, info.driver.as_str()) {
                (GpuVendor::Nvidia, "nvidia") => "NVML (libnvidia-ml.so.1) could not be loaded.".to_string(),
                (GpuVendor::Nvidia, _) => "The nouveau driver exposes no utilisation.".to_string(),
                (_, drv) => format!("The {drv} driver exposes no utilisation."),
            };
            ("No live metrics", why, String::new(), String::new())
        }
    };
    g.text(Font::Title, 16.0, c, k::TEXT, title, 0.5, 0.0);
    g.text(Font::Ui, 12.5, pos2(c.x, c.y + 26.0), k::DIM, &l1, 0.5, 0.0);
    g.text(Font::Ui, 12.5, pos2(c.x, c.y + 44.0), k::DIM, &l2, 0.5, 0.0);
    g.text(Font::Ui, 12.5, pos2(c.x, c.y + 62.0), k::FAINT, &l3, 0.5, 0.0);
}

/// Utilisation if the driver has it, else the clock as a fraction of its maximum.
pub fn gpu_load(info: &GpuInfo, s: &GpuSnap) -> (f32, &'static str) {
    if info.has_util {
        (s.util.unwrap_or(0.0), "util")
    } else {
        match (s.mhz, s.max_mhz) {
            (Some(m), Some(x)) if x > 0.0 => (100.0 * m / x, "clock"),
            _ => (0.0, "util"),
        }
    }
}

pub fn gpu_card(g: &mut Gfx, d: &Data, r: Rect, idx: usize) {
    let info = &d.hw.gpus[idx];
    let s = d.s.gpus.get(idx).cloned().unwrap_or_default();
    let title = match info.kind {
        GpuKind::Discrete => "GPU",
        GpuKind::Integrated => "Graphics",
    };
    let live = s.state == GpuState::Active;
    let chip_reserve = 50.0 + g.tsize(Font::Ui, 12.5, "ACTIVE  ·  P8").x;
    let co = g.card("gpu", r, 1, k::GPU, icon::GRAPHICS_CARD, title, &info.name, chip_reserve);
    let st_label = match s.state {
        GpuState::Active => s.pstate.map(|p| format!("ACTIVE  ·  P{p}")).unwrap_or_else(|| "ACTIVE".into()),
        GpuState::Sleeping => "ASLEEP".into(),
        GpuState::Resting => "IDLE".into(),
        GpuState::NoData => "NO DATA".into(),
    };
    let st_col = match s.state {
        GpuState::Active => k::GOOD,
        GpuState::Resting => k::WARN,
        _ => k::FAINT,
    };
    g.chip(
        "gpust",
        pos2(co.outer.max.x - 14.0, co.outer.min.y + 9.0),
        Some(if live { icon::LIGHTNING } else { icon::MOON }),
        &st_label,
        st_col,
        false,
        1.0,
        12.5,
    );

    let b = co.body;
    let rr = 64f32.min((b.height() - 64.0) * 0.5).max(20.0);
    let c = pos2(b.min.x + rr + 10.0, b.min.y + rr + 8.0);
    let a = g.sm("gpu.a", if live { 1.0 } else { 0.35 }, 6.0);
    let (load, what) = gpu_load(info, &s);
    let u = g.sm("gpu.u", if live { load } else { 0.0 }, 10.0);
    g.ring(c, rr, 9.0, u / 100.0, k::GPU, a);
    g.ring_value(c, rr, u, k::GPU, Some(what), a);
    let mut ty = c.y + rr + 16.0;
    let crit = s.temp_crit.unwrap_or(if info.vendor == GpuVendor::Nvidia { 90.0 } else { 100.0 });
    match s.temp.filter(|_| live) {
        Some(t) => {
            let t = g.sm("gpu.t", t, 6.0);
            g.text(
                Font::Num,
                15.0,
                pos2(c.x, ty),
                temp_col(t, crit),
                &format!("{} {}", icon::THERMOMETER, g.temp(t)),
                0.5,
                0.0,
            );
        }
        None => {
            g.text(Font::Num, 15.0, pos2(c.x, ty), k::FAINT, &format!("{} --", icon::THERMOMETER), 0.5, 0.0);
        }
    }
    ty += 22.0;
    let w = s.power_w.map(|w| g.sm("gpu.w", w, 8.0));
    let power_txt = match (live, w) {
        (true, Some(w)) => format!("{w:.0} W"),
        (false, _) if s.state == GpuState::Sleeping => "0 W".into(),
        _ => String::new(),
    };
    g.text(Font::Ui, 12.5, pos2(c.x, ty), k::DIM, &power_txt, 0.5, 0.0);

    let area = Rect::from_min_max(pos2(c.x + rr + 30.0, b.min.y), b.max);
    if !live {
        resting_panel(g, area, info, s.state);
        return;
    }
    let mut y = area.min.y + 2.0;
    let mut row = |g: &mut Gfx, label: &str, value: &str, frac: f32, col: Color32| {
        g.text(Font::Ui, 12.5, pos2(area.min.x, y), k::DIM, label, 0.0, 0.0);
        g.text(Font::Num, 13.0, pos2(area.max.x, y), k::TEXT, value, 1.0, 0.0);
        g.hbar(Rect::from_min_max(pos2(area.min.x, y + 20.0), pos2(area.max.x, y + 26.0)), frac, col, None);
        y += 36.0;
    };
    match (s.vram_used, s.vram_total) {
        (Some(u), Some(t)) if t > 0.0 && (info.kind == GpuKind::Discrete || t >= 1.0) => {
            let vu = g.sm("gpu.vram", u, 8.0);
            row(
                g,
                if info.kind == GpuKind::Integrated { "Dedicated memory" } else { "VRAM" },
                &format!("{vu:.1} / {t:.1} GB"),
                vu / t,
                k::VRAM,
            );
        }
        _ => {}
    }
    if let Some(gtt) = s.gtt_used.filter(|_| info.kind == GpuKind::Integrated) {
        let total = d.s.mem.total.max(0.1);
        row(g, "Shared memory", &format!("{gtt:.1} GB"), gtt / total, k::VRAM);
    }
    if let (Some(w), Some(cap)) = (w, s.power_cap) {
        row(
            g,
            "Power",
            &format!("{w:.0} / {cap:.0} W"),
            w / cap.max(1.0),
            mix(k::GOOD, k::HOT, (w / cap.max(1.0)).clamp(0.0, 1.0)),
        );
    }
    let mut parts = Vec::new();
    if let Some(m) = s.mhz {
        parts.push(match s.max_mhz {
            Some(x) if x > 0.0 => format!("core {:.2} / {:.2} GHz", m / 1000.0, x / 1000.0),
            _ => format!("core {:.2} GHz", m / 1000.0),
        });
    }
    if let Some(m) = s.mem_mhz {
        parts.push(format!("mem {:.1} GHz", m / 1000.0));
    }
    if let Some(e) = s.enc {
        parts.push(format!("enc {e:.0}%"));
    }
    if let Some(dd) = s.dec {
        parts.push(format!("dec {dd:.0}%"));
    }
    if let Some(f) = s.fan_pct {
        parts.push(format!("fan {f:.0}%"));
    } else if let Some(f) = s.fan_rpm.filter(|&f| f > 0.0) {
        parts.push(format!("fan {f:.0} rpm"));
    }
    if s.throttled {
        parts.push("THROTTLED".into());
    }
    g.text_fit(
        Font::Ui,
        12.0,
        pos2(area.min.x, y - 4.0),
        if s.throttled { k::CRIT } else { k::DIM },
        &parts.join("   ·   "),
        0.0,
        0.0,
        area.width(),
    );
    let gr = Rect::from_min_max(pos2(area.min.x, y + 18.0), area.max);
    if idx < MAX_GPU_HIST {
        let has_vram = s.vram_total.unwrap_or(0.0) > 0.0;
        let util = move |h: &HistPoint| h.gpu[idx];
        let vram = move |h: &HistPoint| h.vram[idx];
        if has_vram {
            g.graph(
                "gpu.g",
                gr,
                d.hist,
                &[(&util, k::GPU, true), (&vram, k::VRAM, false)],
                100.0,
                60.0,
                None,
            );
        } else {
            g.graph("gpu.g", gr, d.hist, &[(&util, k::GPU, true)], 100.0, 60.0, None);
        }
    }
}

// ---------------------------------------------------------------- memory

pub fn mem_card(g: &mut Gfx, d: &Data, r: Rect, order: usize) {
    let m = &d.s.mem;
    let co =
        g.card("mem", r, order, k::RAM, icon::MEMORY, "Memory", &format!("{:.1} GB usable", m.total), 0.0);
    let b = co.body;
    let total = m.total.max(0.001);
    let top_h = 96f32.min(b.height()).max(90.0f32.min(b.height()));
    let rr = top_h * 0.5 - 4.0;
    let c = pos2(b.min.x + rr + 4.0, b.min.y + top_h * 0.5);
    let pct = g.sm("mem.p", 100.0 * m.used / total, 10.0);
    g.ring(c, rr, 7.0, pct / 100.0, k::RAM, 1.0);
    g.ring_value(c, rr, pct, k::RAM, None, 1.0);
    let x = c.x + rr + 20.0;
    let mut y = b.min.y + 2.0;
    let used = g.sm("mem.u", m.used, 8.0);
    let cache = g.sm("mem.c", m.cache, 8.0);
    let wv = g.text(Font::Num, 21.0, pos2(x, y), k::TEXT, &format!("{used:.1}"), 0.0, 0.0);
    g.text(
        Font::Ui,
        12.5,
        pos2(x + wv + 5.0, y + 7.0),
        k::DIM,
        &format!("GB used of {:.1}", m.total),
        0.0,
        0.0,
    );
    y += 34.0;
    g.hbar(
        Rect::from_min_max(pos2(x, y), pos2(b.max.x, y + 7.0)),
        used / total,
        k::RAM,
        Some((cache / total, k::CACHE)),
    );
    y += 19.0;
    let mut lx = x;
    g.legend(&mut lx, y, k::CACHE, "cache", &format!("{cache:.1} GB"));
    g.legend(&mut lx, y, k::FAINT, "free", &format!("{:.1} GB", (total - used - cache).max(0.0)));
    y += 18.0;
    let swap_txt = match m.zram {
        Some((orig, comp)) => {
            format!("{:.1} / {:.1} GB  ·  zram {:.1}→{:.1}", m.swap_used, m.swap_total, orig, comp)
        }
        None if m.swap_total > 0.0 => format!("{:.1} / {:.1} GB", m.swap_used, m.swap_total),
        None => "none".into(),
    };
    g.text(Font::Ui, 12.0, pos2(x, y), k::DIM, &format!("{} swap", icon::SWAP), 0.0, 0.0);
    let sw = g.tsize(Font::Ui, 12.0, "swap").x + 30.0;
    g.text_fit(Font::Num, 12.0, pos2(b.max.x, y), k::TEXT, &swap_txt, 1.0, 0.0, b.max.x - x - sw);
    let gr = Rect::from_min_max(pos2(b.min.x, (b.min.y + top_h + 14.0).max(y + 24.0)), b.max);
    if gr.height() > 24.0 {
        g.graph("mem.g", gr, d.hist, &[(&|h: &HistPoint| h.mem, k::RAM, true)], 100.0, 60.0, None);
    }
}

// ---------------------------------------------------------------- secondary GPU + NPU

#[allow(clippy::too_many_arguments)]
fn mini_unit(
    g: &mut Gfx,
    d: &Data,
    r: Rect,
    id: &str,
    name: &str,
    col: Color32,
    ok: bool,
    v: f32,
    l1: &str,
    l2: &str,
    warn: Option<&str>,
    get: &dyn Fn(&HistPoint) -> f32,
) {
    let rr = 32f32.min(r.height() * 0.24);
    let c = pos2(r.min.x + rr + 4.0, r.min.y + rr + 6.0);
    let a = if ok { 1.0 } else { 0.35 };
    g.ring(c, rr, 6.0, v / 100.0, col, a);
    g.ring_value(c, rr, v, col, None, a);
    let x = c.x + rr + 14.0;
    let room = r.max.x - x;
    g.text_fit(Font::Title, 13.5, pos2(x, r.min.y + 4.0), col, name, 0.0, 0.0, room);
    g.text_fit(Font::Num, 12.5, pos2(x, r.min.y + 25.0), k::TEXT, l1, 0.0, 0.0, room);
    g.text_fit(Font::Ui, 12.0, pos2(x, r.min.y + 44.0), k::DIM, l2, 0.0, 0.0, room);
    let gr = Rect::from_min_max(pos2(r.min.x, c.y + rr + 22.0), r.max);
    if let Some(w) = warn {
        g.chip(&format!("{id}.warn"), pos2(r.max.x, gr.min.y - 22.0), None, w, k::CRIT, false, 1.0, 9.5);
    }
    g.graph(id, gr, d.hist, &[(get, col, true)], 100.0, 60.0, None);
}

/// Integrated GPU next to a discrete one, and the NPU. `None` when there is nothing to show.
pub fn accel_units(d: &Data) -> (Option<usize>, bool) {
    let primary = d.hw.primary_gpu();
    let second = (0..d.hw.gpus.len()).find(|&i| Some(i) != primary);
    (second, d.hw.npu.is_some())
}

pub fn accel_card(g: &mut Gfx, d: &Data, r: Rect, order: usize) {
    let (second, npu) = accel_units(d);
    let title = match (second.is_some(), npu) {
        (true, true) => "Graphics + NPU",
        (true, false) => "Graphics",
        _ => "NPU",
    };
    let sub = second
        .map(|i| d.hw.gpus[i].name.clone())
        .or_else(|| d.hw.npu.as_ref().map(|n| n.name.clone()))
        .unwrap_or_default();
    let co = g.card("acc", r, order, k::IGPU, icon::CIRCUITRY, title, &sub, 0.0);
    let b = co.body;
    let both = second.is_some() && npu;
    let half = if both { (b.width() - 24.0) * 0.5 } else { b.width() };
    if both {
        let x = b.min.x + half + 12.0;
        g.p.line_segment(
            [pos2(x, b.min.y + 4.0), pos2(x, b.max.y - 4.0)],
            egui::Stroke::new(1.0, g.c(k::BORDER, 1.0)),
        );
    }
    if let Some(i) = second {
        let info = &d.hw.gpus[i];
        let s = d.s.gpus.get(i).cloned().unwrap_or_default();
        let (load, _) = gpu_load(info, &s);
        let v = g.sm("igpu.v", load, 10.0);
        let f = g.sm("igpu.f", s.mhz.unwrap_or(0.0), 8.0);
        let l1 = if s.state == GpuState::Sleeping { "asleep".to_string() } else { format!("{f:.0} MHz") };
        let l2 =
            s.max_mhz.map(|m| format!("max {:.1} GHz", m / 1000.0)).unwrap_or_else(|| info.driver.clone());
        let get = move |h: &HistPoint| if i < MAX_GPU_HIST { h.gpu[i] } else { 0.0 };
        let ok = s.state == GpuState::Active;
        mini_unit(
            g,
            d,
            Rect::from_min_max(b.min, pos2(b.min.x + half, b.max.y)),
            "igpu",
            "Graphics",
            k::IGPU,
            ok,
            v,
            &l1,
            &l2,
            s.throttled.then_some("THROTTLED"),
            &get,
        );
    }
    if let Some(n) = &d.hw.npu {
        let s = d.s.npu.clone().unwrap_or_default();
        let v = g.sm("npu.v", s.busy, 10.0);
        let l1 = if !n.has_metrics {
            "present".to_string()
        } else if s.awake {
            format!("{:.0} MHz", s.mhz)
        } else {
            "asleep".into()
        };
        let l2 = if n.has_metrics {
            format!("{:.0} MB  ·  max {:.1} GHz", s.mem_mb, s.max_mhz / 1000.0)
        } else {
            format!("no metrics from {}", n.driver)
        };
        let rect = Rect::from_min_max(pos2(b.max.x - half, b.min.y), b.max);
        mini_unit(g, d, rect, "npu", "NPU", k::NPU, n.has_metrics, v, &l1, &l2, None, &|h: &HistPoint| h.npu);
    }
}

// ---------------------------------------------------------------- storage

fn usage_row(g: &mut Gfx, row: Rect, label: &str, used: f32, total: f32, col: Color32) {
    let cy = row.center().y;
    let lw = g.text(Font::Ui, 12.0, pos2(row.min.x, cy), k::DIM, label, 0.0, 0.5).max(40.0);
    let vw = g.text(
        Font::Num,
        12.0,
        pos2(row.max.x, cy),
        k::TEXT,
        &format!("{} / {}", gb(used), gb(total)),
        1.0,
        0.5,
    );
    g.hbar(
        Rect::from_min_max(pos2(row.min.x + lw + 8.0, cy - 3.0), pos2(row.max.x - vw - 12.0, cy + 3.0)),
        if total > 0.0 { used / total } else { 0.0 },
        col,
        None,
    );
}

pub fn disk_card(g: &mut Gfx, d: &Data, r: Rect, order: usize) {
    let sub = match d.hw.disks.len() {
        0 => String::new(),
        1 => d.hw.disks[0].model.clone(),
        n => format!("{}  +{} more", d.hw.disks[0].model, n - 1),
    };
    let co = g.card("disk", r, order, k::RD, icon::HARD_DRIVES, "Storage", &sub, 0.0);
    let b = co.body;
    let y = b.min.y + 9.0;
    let (rd, wr): (f32, f32) =
        (d.s.disks.iter().map(|x| x.read).sum(), d.s.disks.iter().map(|x| x.write).sum());
    let mut x = b.min.x;
    x += g.text(Font::Ui, 14.0, pos2(x, y), k::RD, icon::ARROW_DOWN, 0.0, 0.5) + 4.0;
    let rd_s = g.sm("d.r", rd, 8.0);
    x += g.text(Font::Num, 15.0, pos2(x, y), k::TEXT, &rate(rd_s), 0.0, 0.5) + 18.0;
    x += g.text(Font::Ui, 14.0, pos2(x, y), k::WR, icon::ARROW_UP, 0.0, 0.5) + 4.0;
    let wr_s = g.sm("d.w", wr, 8.0);
    let rates_end = x + g.text(Font::Num, 15.0, pos2(x, y), k::TEXT, &rate(wr_s), 0.0, 0.5) + 12.0;
    let busy = d.s.disks.iter().map(|x| x.busy).fold(0.0, f32::max);
    let bs = g.sm("d.b", busy, 8.0);
    let busy_txt = format!("{bs:.0}% busy");
    let bw = if b.max.x - g.tsize(Font::Ui, 12.0, &busy_txt).x > rates_end {
        g.text(Font::Ui, 12.0, pos2(b.max.x, y), k::DIM, &busy_txt, 1.0, 0.5)
    } else {
        f32::INFINITY
    };
    // hottest drive
    if let Some((t, crit)) =
        d.s.disks
            .iter()
            .zip(&d.hw.disks)
            .filter_map(|(s, i)| Some((s.temp?, i.temp_crit.unwrap_or(80.0))))
            .max_by(|a, b| a.0.total_cmp(&b.0))
    {
        let txt = format!("{} {}", icon::THERMOMETER, g.temp(t));
        let right = b.max.x - bw - 14.0;
        if right - g.tsize(Font::Num, 12.5, &txt).x > rates_end {
            g.text(Font::Num, 12.5, pos2(right, y), temp_col(t, crit), &txt, 1.0, 0.5);
        }
    }
    let rows = d.s.fs.len().min(if b.height() > 170.0 { 3 } else { 2 });
    let rows_h = rows as f32 * 24.0;
    let gr = Rect::from_min_max(pos2(b.min.x, b.min.y + 26.0), pos2(b.max.x, b.max.y - rows_h - 8.0));
    let mx = g.graph(
        "disk.g",
        gr,
        d.hist,
        &[(&|h: &HistPoint| h.disk_r, k::RD, true), (&|h: &HistPoint| h.disk_w, k::WR, true)],
        1.0,
        60.0,
        Some(1.0),
    );
    g.text(Font::Ui, 10.5, pos2(gr.max.x - 2.0, gr.min.y + 1.0), k::FAINT, &rate(mx), 1.0, 0.0);
    let cols = [k::RD, k::WR, k::NPU];
    for (i, f) in d.s.fs.iter().take(rows).enumerate() {
        let yy = b.max.y - rows_h + i as f32 * 24.0;
        let label = if f.mount.len() > 14 {
            format!("…{}", &f.mount[f.mount.len() - 12..])
        } else {
            f.mount.clone()
        };
        usage_row(
            g,
            Rect::from_min_max(pos2(b.min.x, yy), pos2(b.max.x, yy + 18.0)),
            &label,
            f.used,
            f.total,
            cols[i % 3],
        );
    }
}

// ---------------------------------------------------------------- thermals & power

pub fn thermal_card(g: &mut Gfx, d: &Data, r: Rect, order: usize, out: &mut Vec<Intent>) {
    let co = g.card("therm", r, order, k::WARN, icon::THERMOMETER, "Thermals & power", "", 40.0);
    let b = co.body;
    let btn = pos2(co.outer.max.x - 26.0, co.outer.min.y + 21.0);
    if g.icon_btn("sensors", btn, 12.0, icon::LIST_BULLETS, "All sensors", false, g.alpha) {
        out.push(Intent::OpenMenu(Menu::Sensors, pos2(btn.x - 300.0, btn.y + 16.0)));
    }
    // (priority, icon, label, temperature, critical) - lower priority rows go first when space is short
    enum Row {
        Temp(&'static str, String, Option<f32>, f32),
        Fans,
    }
    let mut rows: Vec<(u8, Row)> = Vec::new();
    rows.push((0, Row::Temp(icon::CPU, "CPU".into(), d.s.cpu.temp, d.hw.cpu.temp_crit.unwrap_or(100.0))));
    for (i, gi) in d.hw.gpus.iter().enumerate().take(2) {
        let s = d.s.gpus.get(i);
        let t = s.filter(|s| s.state == GpuState::Active).and_then(|s| s.temp);
        // Intel iGPUs have no temperature sensor of their own
        let intel_igpu =
            matches!(gi.backend, crate::platform::gpu::Backend::I915 | crate::platform::gpu::Backend::Xe)
                && gi.kind == GpuKind::Integrated;
        if intel_igpu && t.is_none() {
            continue;
        }
        let crit =
            s.and_then(|s| s.temp_crit).unwrap_or(if gi.vendor == GpuVendor::Nvidia { 90.0 } else { 100.0 });
        let label = if gi.kind == GpuKind::Discrete { gi.name.clone() } else { "Integrated GPU".into() };
        rows.push((
            if Some(i) == d.hw.primary_gpu() { 1 } else { 4 },
            Row::Temp(icon::GRAPHICS_CARD, label, t, crit),
        ));
    }
    if let Some((s, i)) =
        d.s.disks
            .iter()
            .zip(&d.hw.disks)
            .filter(|(s, _)| s.temp.is_some())
            .max_by(|a, b| a.0.temp.unwrap_or(0.0).total_cmp(&b.0.temp.unwrap_or(0.0)))
    {
        rows.push((
            3,
            Row::Temp(
                icon::HARD_DRIVE,
                format!("{} {}", i.kind.label(), i.name),
                s.temp,
                i.temp_crit.unwrap_or(80.0),
            ),
        ));
    }
    if !d.s.sensors.fans.is_empty() {
        rows.push((2, Row::Fans)); // above the drive: its temperature is also in the Storage card
    }
    if let Some(t) = d.s.power.temp {
        rows.push((5, Row::Temp(icon::BATTERY_HIGH, "Battery".into(), Some(t), 60.0)));
    }
    let bottom_h = if d.s.power.present || d.profile.is_some() { 34.0 } else { 0.0 };
    const ROW_H: f32 = 27.0;
    let fit = (((b.height() - bottom_h) / ROW_H).floor().max(0.0)) as usize;
    if rows.len() > fit {
        let mut by_prio: Vec<u8> = rows.iter().map(|r| r.0).collect();
        by_prio.sort_unstable();
        let cutoff = by_prio.get(fit.saturating_sub(1)).copied().unwrap_or(0);
        let mut kept = 0;
        rows.retain(|r| {
            let keep = r.0 <= cutoff && kept < fit;
            kept += usize::from(keep);
            keep
        });
    }
    let row_h = if rows.is_empty() {
        ROW_H
    } else {
        ((b.height() - bottom_h) / rows.len() as f32).clamp(ROW_H, 36.0)
    };
    let mut y = b.min.y;
    for (i, (_, row)) in rows.iter().enumerate() {
        match row {
            Row::Temp(ic, label, t, crit) => {
                let v = t.map(|t| g.sm(("th", label.as_str()), t, 6.0));
                let c = v.map_or(k::FAINT, |v| temp_col(v, *crit));
                let val = v.map(|v| g.temp(v)).unwrap_or_else(|| {
                    if *ic == icon::GRAPHICS_CARD { "asleep".into() } else { "--".into() }
                });
                let vw = g.text(Font::Num, 13.0, pos2(b.max.x, y), c, &val, 1.0, 0.0);
                g.text(Font::Ui, 13.0, pos2(b.min.x, y), c, ic, 0.0, 0.0);
                g.text_fit(
                    Font::Ui,
                    12.5,
                    pos2(b.min.x + 20.0, y),
                    k::DIM,
                    label,
                    0.0,
                    0.0,
                    b.width() - 32.0 - vw,
                );
                g.hbar(
                    Rect::from_min_max(pos2(b.min.x + 20.0, y + 19.0), pos2(b.max.x, y + 23.0)),
                    v.map_or(0.0, |v| v / crit),
                    c,
                    None,
                );
            }
            Row::Fans => {
                let fans = &d.s.sensors.fans;
                let txt = fans
                    .iter()
                    .take(3)
                    .enumerate()
                    .map(|(k, f)| format!("{:.0}", g.sm(("fan", k), f.rpm, 4.0)))
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                let frac = fans.iter().map(|f| f.rpm / f.max.max(1.0)).sum::<f32>() / fans.len() as f32;
                g.text(Font::Ui, 13.0, pos2(b.min.x, y), k::RX, icon::FAN, 0.0, 0.0);
                g.text(
                    Font::Ui,
                    12.5,
                    pos2(b.min.x + 20.0, y),
                    k::DIM,
                    if fans.len() == 1 { "Fan" } else { "Fans" },
                    0.0,
                    0.0,
                );
                g.text(Font::Num, 13.0, pos2(b.max.x, y), k::TEXT, &format!("{txt} rpm"), 1.0, 0.0);
                g.hbar(
                    Rect::from_min_max(pos2(b.min.x + 20.0, y + 19.0), pos2(b.max.x, y + 23.0)),
                    frac,
                    k::RX,
                    None,
                );
            }
        }
        let _ = i;
        y += row_h;
    }
    let cy = b.max.y - 25.0;
    let mut left = b.min.x;
    if d.s.power.present {
        left += battery_chip(g, d, "bat2", pos2(b.min.x, cy), 0.0, out) + 8.0;
    }
    if let Some(p) = d.profile {
        let (ic, col) = profile_icon(p);
        let label = crate::control::profiles::label(p);
        if b.max.x - chip_width(g, ic, &label) >= left {
            let (r, _) = g.chip("prof2", pos2(b.max.x, cy), Some(ic), &label, col, true, 1.0, 12.5);
            if r.clicked() {
                out.push(Intent::OpenMenu(Menu::Profile, r.rect.left_bottom() + vec2(-80.0, 6.0)));
            }
            g.tip(&r, format!("Power profile: {label}\nClick to choose another"));
        }
    }
}

// ---------------------------------------------------------------- network

pub fn net_card(g: &mut Gfx, d: &Data, r: Rect, order: usize) {
    let def = d.hw.net.default_if.clone().unwrap_or_default();
    let ifs = d.s.net.ifs.iter().find(|i| i.name == def);
    let sub = match ifs {
        Some(i) if i.wireless => {
            format!("{}   ·   Wi-Fi{}", i.name, i.signal.map(|s| format!(" {s:.0}%")).unwrap_or_default())
        }
        Some(i) => format!(
            "{}{}",
            i.name,
            i.speed
                .map(|s| if s >= 1000 {
                    format!("   ·   {} Gb/s", s / 1000)
                } else {
                    format!("   ·   {s} Mb/s")
                })
                .unwrap_or_default()
        ),
        None if def.is_empty() => "offline".into(),
        None => def.clone(),
    };
    let co = g.card(
        "net",
        r,
        order,
        k::RX,
        if ifs.is_some_and(|i| i.wireless) { icon::WIFI_HIGH } else { icon::NETWORK },
        "Network",
        &sub,
        0.0,
    );
    let b = co.body;
    let y = b.min.y + 9.0;
    let mut x = b.min.x;
    x += g.text(Font::Ui, 14.0, pos2(x, y), k::RX, icon::ARROW_DOWN, 0.0, 0.5) + 4.0;
    let rx = g.sm("n.r", d.s.net.rx, 8.0);
    x += g.text(Font::Num, 15.0, pos2(x, y), k::TEXT, &rate(rx), 0.0, 0.5) + 18.0;
    x += g.text(Font::Ui, 14.0, pos2(x, y), k::TX, icon::ARROW_UP, 0.0, 0.5) + 4.0;
    let tx = g.sm("n.t", d.s.net.tx, 8.0);
    g.text(Font::Num, 15.0, pos2(x, y), k::TEXT, &rate(tx), 0.0, 0.5);
    let gr = Rect::from_min_max(pos2(b.min.x, b.min.y + 26.0), b.max);
    let mx = g.graph(
        "net.g",
        gr,
        d.hist,
        &[(&|h: &HistPoint| h.net_rx, k::RX, true), (&|h: &HistPoint| h.net_tx, k::TX, true)],
        1.0,
        60.0,
        Some(0.05),
    );
    g.text(Font::Ui, 10.5, pos2(gr.max.x - 2.0, gr.min.y + 1.0), k::FAINT, &rate(mx), 1.0, 0.0);
}

// ---------------------------------------------------------------- processes

pub fn proc_card(g: &mut Gfx, d: &Data, r: Rect, order: usize, out: &mut Vec<Intent>) {
    use crate::platform::procs::ProcSort;
    let sort = d.sort;
    let sort_label = format!("sort: {}  {}", sort.label(), icon::CARET_DOWN);
    let reserve = 30.0 + g.tsize(Font::Ui, 11.5, &sort_label).x;
    let sub = match sort {
        ProcSort::Cpu => "top by CPU   ·   100% = 1 core",
        ProcSort::Memory => "top by memory",
        ProcSort::Gpu => "top by GPU   ·   busiest engine",
        ProcSort::Vram => "top by GPU memory",
        ProcSort::Network => "top by network (TCP)",
        ProcSort::Disk => "top by disk I/O",
    };
    let co = g.card("proc", r, order, k::TEXT, icon::LIST_BULLETS, "Processes", sub, reserve);
    let (resp, _) = g.chip(
        "psort",
        pos2(co.outer.max.x - 14.0, co.outer.min.y + 9.0),
        None,
        &sort_label,
        k::DIM,
        true,
        1.0,
        11.5,
    );
    if resp.clicked() {
        out.push(Intent::OpenMenu(Menu::ProcSort, resp.rect.left_bottom() + vec2(-40.0, 6.0)));
    }
    g.tip(&resp, "Choose what the list is sorted by.\nClick a process to end or kill it.");
    let b = co.body;
    let row_h = 23.0;
    let (c_second, c_main) = (b.max.x, b.max.x - 78.0);
    let c_bar = c_main - 110.0;
    let (main_h, second_h) = match sort {
        ProcSort::Cpu => ("CPU", "MEMORY"),
        ProcSort::Memory => ("MEMORY", "CPU"),
        ProcSort::Gpu => ("GPU", "GPU MEM"),
        ProcSort::Vram => ("GPU MEM", "GPU"),
        ProcSort::Network => ("NETWORK", "CPU"),
        ProcSort::Disk => ("DISK", "CPU"),
    };
    g.text(Font::Ui, 10.5, b.min, k::FAINT, "NAME", 0.0, 0.0);
    g.text(Font::Ui, 10.5, pos2(c_main, b.min.y), k::FAINT, main_h, 1.0, 0.0);
    g.text(Font::Ui, 10.5, pos2(c_second, b.min.y), k::FAINT, second_h, 1.0, 0.0);
    let mut y = b.min.y + 18.0;
    let rows = ((b.max.y - y) / row_h).max(0.0) as usize;
    if d.procs.is_empty() {
        let msg = match sort {
            ProcSort::Gpu | ProcSort::Vram => "No process of yours is using a GPU right now.",
            ProcSort::Network if !d.tcp_supported => "The kernel does not allow reading socket statistics.",
            ProcSort::Network => "No TCP traffic from your processes right now.",
            ProcSort::Disk => "No disk I/O from your processes right now.",
            _ => "",
        };
        g.text_fit(Font::Ui, 12.0, pos2(b.min.x, y + 6.0), k::DIM, msg, 0.0, 0.0, b.width());
        if matches!(sort, ProcSort::Gpu | ProcSort::Vram | ProcSort::Network | ProcSort::Disk) {
            g.text_fit(
                Font::Ui,
                11.0,
                pos2(b.min.x, y + 26.0),
                k::FAINT,
                "Other users' processes need root to inspect.",
                0.0,
                0.0,
                b.width(),
            );
        }
        return;
    }
    // bars for rates are relative to the busiest row
    let top = d
        .procs
        .iter()
        .map(|p| match sort {
            ProcSort::Network => p.net_kbs.unwrap_or(0.0),
            ProcSort::Disk => p.disk_mbs.unwrap_or(0.0),
            _ => 0.0,
        })
        .fold(0.0, f32::max)
        .max(1e-3);
    let vram_total =
        d.hw.primary_gpu()
            .and_then(|i| d.s.gpus.get(i))
            .and_then(|s| s.vram_total)
            .map(|t| t * 1024.0)
            .unwrap_or(d.s.mem.total * 1024.0);
    let pct = |v: f32| format!("{v:.0}%");
    let net_rate =
        |kbs: f32| if kbs >= 1024.0 { format!("{:.1} MB/s", kbs / 1024.0) } else { format!("{kbs:.0} KB/s") };
    for p in d.procs.iter().take(rows) {
        let cpu = g.sm(("pc", p.pid), p.cpu, 8.0);
        let (main_v, frac, second_v) = match sort {
            ProcSort::Cpu => (pct(cpu), cpu / 100.0, size_mb(p.mem_mb)),
            ProcSort::Memory => (size_mb(p.mem_mb), p.mem_mb / (d.s.mem.total * 1024.0).max(1.0), pct(cpu)),
            ProcSort::Gpu => {
                let v = g.sm(("pg", p.pid), p.gpu.unwrap_or(0.0), 8.0);
                (pct(v), v / 100.0, p.vram_mb.map(size_mb).unwrap_or_else(|| "-".into()))
            }
            ProcSort::Vram => {
                let v = p.vram_mb.unwrap_or(0.0);
                (size_mb(v), v / vram_total.max(1.0), p.gpu.map(pct).unwrap_or_else(|| "-".into()))
            }
            ProcSort::Network => {
                let v = g.sm(("pn", p.pid), p.net_kbs.unwrap_or(0.0), 8.0);
                (net_rate(v), v / top, pct(cpu))
            }
            ProcSort::Disk => {
                let v = g.sm(("pd", p.pid), p.disk_mbs.unwrap_or(0.0), 8.0);
                (rate(v), v / top, pct(cpu))
            }
        };
        let cy = y + row_h * 0.5;
        let row = Rect::from_min_max(pos2(b.min.x - 6.0, y), pos2(b.max.x + 6.0, y + row_h));
        let resp = g.interact(row, ("prow", p.pid), true);
        if resp.hovered() {
            g.p.rect_filled(row, egui::CornerRadius::same(6), g.c(k::TEXT, 0.04));
        }
        if resp.secondary_clicked() || resp.clicked() {
            let at = resp.interact_pointer_pos().unwrap_or(row.left_bottom());
            out.push(Intent::OpenMenu(Menu::Process { pid: p.pid, name: p.name.clone(), own: p.own }, at));
        }
        // a GPU-memory tag next to the name while sorting by CPU or memory
        let tag = matches!(sort, ProcSort::Cpu | ProcSort::Memory)
            .then_some(())
            .and(p.vram_mb)
            .map(|v| format!("GPU {}", size_mb(v)));
        let tag_w = tag.as_ref().map_or(0.0, |t| 28.0 + g.tsize(Font::Ui, 9.5, t).x);
        let nx = b.min.x
            + g.text_fit(
                Font::Ui,
                12.5,
                pos2(b.min.x, cy),
                k::TEXT,
                &p.name,
                0.0,
                0.5,
                c_bar - b.min.x - 12.0 - tag_w,
            )
            + 8.0;
        if let Some(t) = tag {
            g.chip(&format!("gp{}", p.pid), pos2(nx, cy - 10.0), None, &t, k::GPU, false, 0.0, 9.5);
        }
        let bar_col = match sort {
            ProcSort::Cpu if cpu > 90.0 => k::HOT,
            ProcSort::Cpu => k::CPU_P,
            ProcSort::Memory => k::RAM,
            ProcSort::Gpu => k::GPU,
            ProcSort::Vram => k::VRAM,
            ProcSort::Network => k::RX,
            ProcSort::Disk => k::RD,
        };
        g.hbar(Rect::from_min_max(pos2(c_bar, cy - 2.0), pos2(c_main - 72.0, cy + 2.0)), frac, bar_col, None);
        g.text(Font::Num, 12.5, pos2(c_main, cy), k::TEXT, &main_v, 1.0, 0.5);
        g.text(Font::Num, 12.5, pos2(c_second, cy), k::DIM, &second_v, 1.0, 0.5);
        y += row_h;
    }
}

// ---------------------------------------------------------------- layout

pub fn dashboard(g: &mut Gfx, d: &Data, o: Pos2, w_all: f32, h_all: f32, out: &mut Vec<Intent>) {
    let (pad, gap) = (14.0, 12.0);
    header(g, d, Rect::from_min_max(pos2(o.x + pad, o.y + 8.0), pos2(o.x + w_all - pad, o.y + 52.0)), out);
    let mut y = o.y + 60.0;
    let avail = o.y + h_all - pad - y - 2.0 * gap;
    let (h_a, h_b) = (avail * 0.40, avail * 0.31);
    let h_c = avail - h_a - h_b;
    let (x0, w) = (o.x + pad, w_all - 2.0 * pad);

    // row A: CPU + main GPU
    let primary = d.hw.primary_gpu();
    match primary {
        Some(i) => {
            let w_cpu = (w - gap) * 0.58;
            cpu_card(g, d, Rect::from_min_size(pos2(x0, y), vec2(w_cpu, h_a)));
            gpu_card(g, d, Rect::from_min_max(pos2(x0 + w_cpu + gap, y), pos2(x0 + w, y + h_a)), i);
        }
        None => cpu_card(g, d, Rect::from_min_size(pos2(x0, y), vec2(w, h_a))),
    }
    y += h_a + gap;

    // row B: memory, accelerators (if any), storage
    let (second, npu) = accel_units(d);
    let has_accel = second.is_some() || npu;
    let cols = if has_accel { 3.0 } else { 2.0 };
    let w3 = (w - (cols - 1.0) * gap) / cols;
    let mut x = x0;
    mem_card(g, d, Rect::from_min_size(pos2(x, y), vec2(w3, h_b)), 2);
    x += w3 + gap;
    if has_accel {
        accel_card(g, d, Rect::from_min_size(pos2(x, y), vec2(w3, h_b)), 3);
        x += w3 + gap;
    }
    disk_card(g, d, Rect::from_min_max(pos2(x, y), pos2(x0 + w, y + h_b)), 4);
    y += h_b + gap;

    // row C: thermals & power, network, processes
    let w_t = (w - 2.0 * gap) * 0.34;
    let w_n = (w - 2.0 * gap) * 0.28;
    thermal_card(g, d, Rect::from_min_size(pos2(x0, y), vec2(w_t, h_c)), 5, out);
    net_card(g, d, Rect::from_min_size(pos2(x0 + w_t + gap, y), vec2(w_n, h_c)), 6);
    proc_card(g, d, Rect::from_min_max(pos2(x0 + w_t + w_n + 2.0 * gap, y), pos2(x0 + w, y + h_c)), 7, out);
    g.alpha = 1.0;
}
