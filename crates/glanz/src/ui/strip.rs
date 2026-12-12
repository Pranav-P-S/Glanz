//! The compact strip: a small always-on-top window with one segment per subsystem.

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, pos2};

use super::Intent;
use super::dashboard::{Data, gpu_load};
use super::draw::{Font, Gfx, ease_out};
use super::theme::{icon, k, mix, temp_col};
use crate::platform::gpu::GpuState;
use crate::platform::power::BatStatus;
use crate::platform::{HistPoint, MAX_GPU_HIST};

pub const SEG_W: f32 = 134.0;
pub const STRIP_H: f32 = 66.0;
pub const PAD: f32 = 10.0;
pub const BTN_W: f32 = 40.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seg {
    Cpu,
    Gpu(usize),
    Npu,
    Ram,
    Disk,
    Net,
    Power,
}

fn segments(d: &Data) -> Vec<Seg> {
    let mut v = vec![Seg::Cpu];
    let primary = d.hw.primary_gpu();
    if let Some(p) = primary {
        v.push(Seg::Gpu(p));
    }
    if let Some(i) = (0..d.hw.gpus.len()).find(|&i| Some(i) != primary) {
        v.push(Seg::Gpu(i));
    }
    if d.hw.npu.as_ref().is_some_and(|n| n.has_metrics) {
        v.push(Seg::Npu);
    }
    v.push(Seg::Ram);
    if !d.hw.disks.is_empty() {
        v.push(Seg::Disk);
    }
    v.push(if d.hw.power.batteries.is_empty() { Seg::Net } else { Seg::Power });
    v
}

/// Size of the strip in points for this machine.
pub fn size(d: &Data) -> egui::Vec2 {
    let n = segments(d).len() as f32;
    egui::vec2(PAD * 2.0 + SEG_W * n + BTN_W + 6.0, STRIP_H + 6.0)
}

#[allow(clippy::too_many_arguments)]
fn segment(
    g: &mut Gfx,
    d: &Data,
    r: Rect,
    id: &str,
    ic: &str,
    label: &str,
    col: Color32,
    value: &str,
    unit: &str,
    sub: &str,
    sub_col: Color32,
    get: &dyn Fn(&HistPoint) -> f32,
    max_v: f32,
    auto: bool,
) {
    let x = r.min.x + 10.0;
    g.text(Font::Ui, 12.0, pos2(x, r.min.y + 15.0), col, ic, 0.0, 0.5);
    g.text(Font::Ui, 11.0, pos2(x + 17.0, r.min.y + 15.0), k::DIM, label, 0.0, 0.5);
    let vy = r.min.y + 35.0;
    let w = g.text(Font::Num, 19.0, pos2(x, vy), k::TEXT, value, 0.0, 0.5);
    g.text(Font::Ui, 11.0, pos2(x + w + 2.0, vy + 3.0), k::DIM, unit, 0.0, 0.5);
    // The sub-line spans the whole segment, so the graph stays above it.
    g.text_fit(Font::Ui, 10.5, pos2(x, r.min.y + 53.0), sub_col, sub, 0.0, 0.5, r.max.x - 6.0 - x);
    let gr = Rect::from_min_max(pos2(r.min.x + 76.0, r.min.y + 12.0), pos2(r.max.x - 10.0, r.min.y + 42.0));
    g.graph(id, gr, d.hist, &[(get, col, true)], max_v, 30.0, auto.then_some(1.0));
}

pub fn strip(g: &mut Gfx, d: &Data, o: Pos2, w: f32, h: f32, hovered: bool, out: &mut Vec<Intent>) {
    let vis = g.sm("strip.hover", if hovered { 1.0 } else { 0.0 }, 8.0);
    g.alpha = (0.70 + 0.30 * vis) * ease_out(((g.now - g.start) / 0.3) as f32);
    let pill = Rect::from_min_max(pos2(o.x + 1.0, o.y + 1.0), pos2(o.x + w - 1.0, o.y + h - 1.0));
    g.p.rect_filled(pill, CornerRadius::same(10), g.c(k::CARD, 1.0));
    g.p.rect_stroke(
        pill,
        CornerRadius::same(10),
        Stroke::new(1.0, g.c(mix(k::BORDER, k::BORDER_HI, vis), 1.0)),
        StrokeKind::Inside,
    );

    let s = d.s;
    let mut x = pill.min.x + PAD;
    let segs = segments(d);
    for (n, seg) in segs.iter().enumerate() {
        let r = Rect::from_min_max(pos2(x, pill.min.y), pos2(x + SEG_W, pill.max.y));
        x += SEG_W;
        if n + 1 < segs.len() {
            g.p.line_segment(
                [pos2(x, pill.min.y + 14.0), pos2(x, pill.max.y - 14.0)],
                Stroke::new(1.0, g.c(k::BORDER, 1.0)),
            );
        }
        match *seg {
            Seg::Cpu => {
                let v = g.sm("s.cpu", s.cpu.total, 10.0);
                let sub = match s.cpu.temp {
                    Some(t) => format!("{}  {:.1} GHz", g.temp(t), s.cpu.mhz_p / 1000.0),
                    None => format!("{:.1} GHz", s.cpu.mhz_p / 1000.0),
                };
                let tc = s.cpu.temp.map_or(k::DIM, |t| temp_col(t, d.hw.cpu.temp_crit.unwrap_or(100.0)));
                segment(
                    g,
                    d,
                    r,
                    "s.cpu",
                    icon::CPU,
                    "CPU",
                    k::CPU_P,
                    &format!("{v:.0}"),
                    "%",
                    &sub,
                    tc,
                    &|h: &HistPoint| h.cpu,
                    100.0,
                    false,
                );
            }
            Seg::Gpu(i) => {
                let info = &d.hw.gpus[i];
                let gs = s.gpus.get(i).cloned().unwrap_or_default();
                let live = gs.state == GpuState::Active;
                let (load, _) = gpu_load(info, &gs);
                let v = g.sm(("s.gpu", i), load, 10.0);
                let is_primary = Some(i) == d.hw.primary_gpu();
                let (label, col) = if is_primary && info.kind == crate::platform::gpu::GpuKind::Discrete {
                    ("GPU", k::GPU)
                } else {
                    ("iGPU", k::IGPU)
                };
                let sub = if !live {
                    match gs.state {
                        GpuState::Sleeping => "asleep  ·  0 W".to_string(),
                        GpuState::Resting => "idle".into(),
                        _ => "no data".into(),
                    }
                } else {
                    match (gs.temp, gs.vram_used, gs.vram_total) {
                        (Some(t), Some(u), Some(tt)) if tt > 0.0 => format!("{}  {u:.1}/{tt:.0}G", g.temp(t)),
                        (Some(t), _, _) => g.temp(t),
                        _ => gs.mhz.map(|m| format!("{m:.0} MHz")).unwrap_or_default(),
                    }
                };
                let sub_col = if live {
                    gs.temp.map_or(k::DIM, |t| temp_col(t, gs.temp_crit.unwrap_or(90.0)))
                } else {
                    k::FAINT
                };
                let get = move |h: &HistPoint| if i < MAX_GPU_HIST { h.gpu[i] } else { 0.0 };
                let (val, unit) = if live { (format!("{v:.0}"), "%") } else { ("off".to_string(), "") };
                segment(
                    g,
                    d,
                    r,
                    &format!("s.gpu{i}"),
                    icon::GRAPHICS_CARD,
                    label,
                    col,
                    &val,
                    unit,
                    &sub,
                    sub_col,
                    &get,
                    100.0,
                    false,
                );
            }
            Seg::Npu => {
                let n = s.npu.clone().unwrap_or_default();
                let v = g.sm("s.npu", n.busy, 10.0);
                let sub = if n.awake { format!("{:.0} MHz", n.mhz) } else { "asleep".into() };
                segment(
                    g,
                    d,
                    r,
                    "s.npu",
                    icon::BRAIN,
                    "NPU",
                    k::NPU,
                    &format!("{v:.0}"),
                    "%",
                    &sub,
                    k::DIM,
                    &|h: &HistPoint| h.npu,
                    100.0,
                    false,
                );
            }
            Seg::Ram => {
                let mt = s.mem.total.max(0.001);
                let v = g.sm("s.ram", 100.0 * s.mem.used / mt, 10.0);
                let sub = format!("{:.1} / {:.0} GB", s.mem.used, s.mem.total);
                segment(
                    g,
                    d,
                    r,
                    "s.ram",
                    icon::MEMORY,
                    "RAM",
                    k::RAM,
                    &format!("{v:.0}"),
                    "%",
                    &sub,
                    k::DIM,
                    &|h: &HistPoint| h.mem,
                    100.0,
                    false,
                );
            }
            Seg::Disk => {
                let io: f32 = s.disks.iter().map(|x| x.read + x.write).sum();
                let io = g.sm("s.io", io, 8.0);
                let (val, unit) = if io >= 1000.0 {
                    (format!("{:.1}", io / 1024.0), "GB/s")
                } else {
                    (format!("{io:.0}"), "MB/s")
                };
                let busy = s.disks.iter().map(|x| x.busy).fold(0.0, f32::max);
                let temp = s.disks.iter().filter_map(|x| x.temp).fold(f32::NAN, f32::max);
                let sub = if temp.is_nan() {
                    format!("{busy:.0}% busy")
                } else {
                    format!("{}  ·  {busy:.0}% busy", g.temp(temp))
                };
                let label = d.hw.disks.first().map(|x| x.kind.label()).unwrap_or("DISK");
                segment(
                    g,
                    d,
                    r,
                    "s.ssd",
                    icon::HARD_DRIVE,
                    label,
                    k::RD,
                    &val,
                    unit,
                    &sub,
                    if temp.is_nan() { k::DIM } else { temp_col(temp, 80.0) },
                    &|h: &HistPoint| h.disk_r + h.disk_w,
                    1.0,
                    true,
                );
            }
            Seg::Net => {
                let rate = g.sm("s.net", s.net.rx + s.net.tx, 8.0);
                let (val, unit) = if rate >= 1.0 {
                    (format!("{rate:.1}"), "MB/s")
                } else {
                    (format!("{:.0}", rate * 1024.0), "KB/s")
                };
                let sub = format!("↓{:.1} ↑{:.1} MB/s", s.net.rx, s.net.tx);
                segment(
                    g,
                    d,
                    r,
                    "s.net",
                    icon::NETWORK,
                    "NET",
                    k::RX,
                    &val,
                    unit,
                    &sub,
                    k::DIM,
                    &|h: &HistPoint| h.net_rx + h.net_tx,
                    1.0,
                    true,
                );
            }
            Seg::Power => {
                let p = &s.power;
                if p.status == BatStatus::Discharging {
                    let sub = format!(
                        "{:.0}% left{}",
                        p.percent,
                        p.time_left_h.map(|h| format!(" · {}", super::draw::hours(h))).unwrap_or_default()
                    );
                    segment(
                        g,
                        d,
                        r,
                        "s.pwr",
                        icon::BATTERY_HIGH,
                        "BATTERY",
                        k::GOOD,
                        &format!("{:.0}", -p.watts),
                        "W",
                        &sub,
                        k::DIM,
                        &|h: &HistPoint| (-h.bat_w).max(0.0),
                        10.0,
                        true,
                    );
                } else {
                    let sub = if p.status == BatStatus::Charging {
                        format!("charging +{:.0} W", p.watts)
                    } else if p.protected() {
                        p.effective_limit()
                            .map(|l| format!("AC  ·  {l}% cap"))
                            .unwrap_or_else(|| "AC  ·  protected".into())
                    } else {
                        "on AC".into()
                    };
                    let ic =
                        if p.status == BatStatus::Charging { icon::BATTERY_CHARGING } else { icon::PLUG };
                    segment(
                        g,
                        d,
                        r,
                        "s.pwr",
                        ic,
                        "POWER",
                        k::RX,
                        &format!("{:.0}", p.percent),
                        "%",
                        &sub,
                        k::DIM,
                        &|h: &HistPoint| h.bat_pct,
                        100.0,
                        false,
                    );
                }
            }
        }
    }

    // controls fade in on hover
    let bx = pill.max.x - (BTN_W * 0.5 + 4.0);
    if g.icon_btn(
        "s.grow",
        pos2(bx, pill.min.y + 19.0),
        12.0,
        icon::ARROWS_OUT,
        "Dashboard  (C, or double-click)",
        false,
        vis,
    ) {
        out.push(Intent::ToggleCompact);
    }
    let pin_tip = if d.pinned { "Always on top: ON  (P)" } else { "Keep on top  (P)" };
    if g.icon_btn(
        "s.pin",
        pos2(bx, pill.max.y - 19.0),
        12.0,
        if d.pinned { icon::PUSH_PIN } else { icon::PUSH_PIN_SLASH },
        pin_tip,
        d.pinned,
        vis,
    ) {
        out.push(Intent::TogglePin);
    }
    g.alpha = 1.0;
}
