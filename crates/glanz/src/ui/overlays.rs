//! Help overlay and the small menus (battery, power profile, settings, sensors, process).

use egui::{
    Align2, Color32, CornerRadius, Id, Order, Pos2, Rect, RichText, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::dashboard::Data;
use super::draw::{Font, Gfx, hours};
use super::theme::{k, mix};
use super::{Intent, Menu};
use crate::config::Config;
use crate::control::Task;
use crate::control::privileged::Request;
use crate::control::profiles;
use crate::platform::power::{BatStatus, ChargeControl};

pub fn help(g: &mut Gfx, d: &Data, w: f32, h: f32, show: bool, idle_fps: u32, out: &mut Vec<Intent>) {
    let a = g.sm("help", if show { 1.0 } else { 0.0 }, 14.0);
    if a < 0.01 {
        return;
    }
    g.alpha = a;
    g.p.rect_filled(Rect::from_min_size(Pos2::ZERO, vec2(w, h)), CornerRadius::ZERO, g.c(k::BG, 0.78));
    let (pw, ph) = ((w - 40.0).min(580.0), (h - 30.0).min(560.0));
    let c = pos2(w * 0.5, h * 0.5 + (1.0 - a) * 12.0);
    let p = Rect::from_center_size(c, vec2(pw, ph));
    g.p.rect_filled(p, CornerRadius::same(16), g.c(k::CARD, 1.0));
    g.p.rect_stroke(p, CornerRadius::same(16), Stroke::new(1.0, g.c(k::BORDER_HI, 1.0)), StrokeKind::Inside);
    let mut y = p.min.y + 26.0;
    g.text(Font::Title, 17.0, pos2(p.min.x + 26.0, y), k::TEXT, "Shortcuts", 0.0, 0.5);
    y += 34.0;
    let fps = format!("background frame rate (now {idle_fps} fps)");
    let mut keys: Vec<(&str, &str)> = vec![
        ("C", "compact strip  /  dashboard"),
        ("P", "keep window on top"),
        ("F", &fps),
        ("Ctrl  +  /  -  /  0", "zoom in / out / reset"),
        ("drag strip", "move the compact strip"),
        ("double-click strip", "back to the dashboard"),
    ];
    if d.profile.is_some() {
        keys.push(("power chip", "choose the power profile"));
    }
    if d.s.power.present {
        keys.push(("battery chip", "charge limit and battery health"));
    }
    if d.view.kbd.is_some() {
        keys.push(("keyboard chip", "keyboard backlight level"));
    }
    if d.view.rgb.is_some() {
        keys.push(("RGB chip", "RGB lighting on / off (OpenRGB)"));
    }
    if d.view.session.is_some() {
        keys.push(("session chip", "X11 / Wayland at next login"));
    }
    keys.extend([("click a process", "end or kill it"), ("H  or  ?", "this help"), ("Q", "quit")]);
    for (key, what) in keys {
        g.chip(&format!("hk{key}"), pos2(p.min.x + 26.0, y - 12.0), None, key, k::CPU_P, false, 0.0, 11.5);
        g.text(Font::Ui, 13.0, pos2(p.min.x + 210.0, y), k::TEXT, what, 0.0, 0.5);
        y += 28.0;
    }
    y += 8.0;
    for line in [
        "Draws at the display's refresh rate while you use it, 60 fps while it sits",
        "focused, the background rate otherwise, and nothing when minimised.",
        "A sleeping discrete GPU is never woken just to be measured.",
    ] {
        g.text(Font::Ui, 12.0, pos2(p.min.x + 26.0, y), k::DIM, line, 0.0, 0.0);
        y += 17.0;
    }
    if show && !g.hot && g.ui.input(|i| i.pointer.any_click()) && !g.ui.rect_contains_pointer(p) {
        out.push(Intent::ToggleHelp);
    }
    g.alpha = 1.0;
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(k::TEXT).strong().size(14.0));
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(k::DIM).size(12.0));
}

fn type_label(t: &str) -> (&'static str, &'static str) {
    match t {
        "Standard" => ("Standard", "charge to 100%"),
        "Long_Life" => ("Long life", "battery care: stop well below full (about 60-80%)"),
        "Adaptive" => ("Adaptive", "the firmware learns your usage pattern"),
        "Fast" => ("Fast", "rapid charge (more wear)"),
        "Trickle" => ("Trickle", "slow charge"),
        "Custom" => ("Custom", "use the start/stop thresholds"),
        "Bypass" => ("Bypass", "run from AC without charging"),
        _ => ("Other", ""),
    }
}

/// Draws the open menu. Returns false when it should close.
pub fn menu(
    ctx: &egui::Context,
    d: &Data,
    cfg: &mut Config,
    menu: &Menu,
    at: Pos2,
    out: &mut Vec<Intent>,
) -> bool {
    let mut keep = true;
    let resp = egui::Area::new(Id::unique("glanz-menu"))
        .order(Order::Foreground)
        .fixed_pos(at)
        .constrain(true)
        .pivot(Align2::LEFT_TOP)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(14).corner_radius(12).show(ui, |ui| {
                ui.set_min_width(250.0);
                ui.set_max_width(420.0);
                match menu {
                    Menu::Battery => battery_menu(ui, d, out),
                    Menu::Profile => profile_menu(ui, d, out),
                    Menu::Settings => settings_menu(ui, cfg, out),
                    Menu::Sensors => sensors_menu(ui, d),
                    Menu::ProcSort => proc_sort_menu(ui, d, out),
                    Menu::Process { pid, name, own } => process_menu(ui, *pid, name, *own, out),
                }
            })
        });
    let rect = resp.response.rect;
    let clicked_outside =
        ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        keep = false;
    }
    if out.iter().any(|i| matches!(i, Intent::CloseMenu)) {
        keep = false;
    }
    keep
}

fn battery_menu(ui: &mut Ui, d: &Data, out: &mut Vec<Intent>) {
    let p = &d.s.power;
    let model = if d.hw.power.battery_model.is_empty() {
        String::new()
    } else {
        format!("  ·  {}", d.hw.power.battery_model)
    };
    heading(ui, &format!("Battery{model}"));
    let state = match p.status {
        BatStatus::Charging => "charging",
        BatStatus::Discharging => "on battery",
        BatStatus::Full => "full",
        BatStatus::NotCharging => "plugged in, holding charge",
        BatStatus::Unknown => "",
    };
    let eta = p
        .time_left_h
        .map(|h| {
            format!(
                "  ·  {} {}",
                hours(h),
                if p.status == BatStatus::Charging { "to target" } else { "left" }
            )
        })
        .unwrap_or_default();
    note(ui, &format!("{:.0}%  ·  {state}  ·  {:+.1} W{eta}", p.percent, p.watts));
    let mut health = Vec::new();
    if let Some(h) = p.health {
        health.push(format!("health {h:.0}%"));
    }
    if let Some(c) = p.cycles {
        health.push(format!("{c} cycles"));
    }
    if let Some(e) = p.energy_full_wh {
        health.push(format!("{e:.1} Wh"));
    }
    if !health.is_empty() {
        note(ui, &health.join("  ·  "));
    }
    ui.add_space(6.0);
    ui.separator();
    if d.hw.power.charge.is_empty() {
        note(ui, "This machine's firmware exposes no charge-limit control to Linux.");
        return;
    }
    let busy = d.view.busy(Task::Charge);
    for ctl in &d.hw.power.charge {
        match ctl {
            ChargeControl::Threshold { battery, has_start, presets, .. } => {
                heading(ui, "Stop charging at");
                ui.horizontal_wrapped(|ui| {
                    for &v in presets {
                        let cur = p.limit_end == Some(v);
                        if ui.add_enabled(!busy, egui::Button::selectable(cur, format!("{v}%"))).clicked()
                            && !cur
                        {
                            // Resume charging a few percent below the stop point so it does not cycle on every tick.
                            let start = has_start.then(|| if v >= 100 { 0 } else { v.saturating_sub(5) });
                            out.push(Intent::Charge(
                                Request::Threshold { battery: battery.clone(), end: v, start },
                                format!("Charge limit {v}%"),
                            ));
                        }
                    }
                });
                if let (Some(s), true) = (p.limit_start, *has_start)
                    && s > 0
                {
                    note(ui, &format!("Charging resumes below {s}%."));
                }
            }
            ChargeControl::Types { battery, choices } => {
                heading(ui, "Charging mode");
                for c in choices {
                    let (name, what) = type_label(c);
                    let cur = p.charge_type.as_deref() == Some(c.as_str());
                    let text = if name == "Other" { c.clone() } else { format!("{name}  —  {what}") };
                    if ui.add_enabled(!busy, egui::Button::selectable(cur, text)).clicked() && !cur {
                        out.push(Intent::Charge(
                            Request::ChargeType { battery: battery.clone(), ty: c.clone() },
                            format!("Charging mode: {name}"),
                        ));
                    }
                }
            }
            ChargeControl::Conservation { .. } => {
                heading(ui, "Conservation mode");
                let on = p.conservation == Some(true);
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::selectable(on, "On  —  stop at about 80% (60% on older models)"),
                    )
                    .clicked()
                    && !on
                {
                    out.push(Intent::Charge(Request::Conservation(true), "Conservation mode on".into()));
                }
                if ui.add_enabled(!busy, egui::Button::selectable(!on, "Off  —  charge to 100%")).clicked()
                    && on
                {
                    out.push(Intent::Charge(Request::Conservation(false), "Conservation mode off".into()));
                }
            }
        }
        ui.add_space(4.0);
    }
    ui.separator();
    if busy {
        note(ui, "Waiting for the password dialog …");
    } else if d.view.helper_installed {
        note(ui, "Changes ask for your password once (polkit)\nand are re-applied after reboot.");
    } else {
        note(
            ui,
            "Changes ask for your password (pkexec).\nInstall glanz-helper (see README) to keep\nthem across reboots and ask less often.",
        );
    }
    if d.view.msg_age < 10.0 {
        ui.label(RichText::new(&d.view.msg).color(mix(k::WARN, k::TEXT, 0.3)).size(12.0));
    }
}

fn profile_menu(ui: &mut Ui, d: &Data, out: &mut Vec<Intent>) {
    heading(ui, "Power profile");
    let busy = d.view.busy(Task::Profile);
    for c in d.profile_choices {
        let cur = d.profile == Some(c.as_str());
        let (ic, col) = super::dashboard::profile_icon(c);
        let text =
            RichText::new(format!("{ic}   {}", profiles::label(c))).color(if cur { col } else { k::TEXT });
        if ui.add_enabled(!busy, egui::Button::selectable(cur, text)).clicked() && !cur {
            out.push(Intent::Profile(c.clone()));
            out.push(Intent::CloseMenu);
        }
    }
    if d.view.profile_needs_auth {
        ui.separator();
        note(ui, "Uses the ACPI platform profile: asks for your password.");
    }
}

fn settings_menu(ui: &mut Ui, cfg: &mut Config, out: &mut Vec<Intent>) {
    heading(ui, "Settings");
    ui.add_space(4.0);
    let mut zoom = cfg.ui.zoom;
    if ui.add(egui::Slider::new(&mut zoom, 0.7..=2.0).step_by(0.05).text("zoom")).changed() {
        out.push(Intent::Zoom(zoom));
    }
    ui.add(egui::Slider::new(&mut cfg.ui.idle_fps, 5..=60).text("background fps"));
    ui.horizontal(|ui| {
        ui.label("sample every");
        for (ms, label) in [(250u32, "250 ms"), (500, "500 ms"), (1000, "1 s")] {
            if ui.selectable_label(cfg.ui.sample_interval_ms == ms, label).clicked() {
                cfg.ui.sample_interval_ms = ms;
                out.push(Intent::SampleRate(ms));
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label("temperature");
        ui.selectable_value(&mut cfg.ui.fahrenheit, false, "°C");
        ui.selectable_value(&mut cfg.ui.fahrenheit, true, "°F");
    });
    ui.checkbox(&mut cfg.ui.oled_shift, "OLED pixel shift (moves the layout 1-2 px every 2 min)");
    ui.checkbox(&mut cfg.ui.show_stats, "show Glanz's own CPU / memory use");
    ui.checkbox(&mut cfg.ui.prefer_x11, "use X11 / XWayland (window pinning on GNOME Wayland; restart)");
    ui.separator();
    note(ui, &format!("Glanz {}  ·  config: {}", env!("CARGO_PKG_VERSION"), crate::config::path().display()));
}

fn sensors_menu(ui: &mut Ui, d: &Data) {
    heading(ui, "All sensors");
    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
        let mut chip = "";
        egui::Grid::new("sensors").num_columns(2).spacing([24.0, 3.0]).show(ui, |ui| {
            for t in &d.s.sensors.temps {
                if t.chip != chip {
                    chip = &t.chip;
                    ui.label(RichText::new(&t.chip).color(k::CPU_P).strong());
                    ui.end_row();
                }
                ui.label(RichText::new(&t.label).color(k::DIM));
                let crit = t.crit.map(|c| format!("   (crit {c:.0})")).unwrap_or_default();
                let v = if d.fahrenheit {
                    format!("{:.0} °F", t.value * 9.0 / 5.0 + 32.0)
                } else {
                    format!("{:.1} °C", t.value)
                };
                ui.label(
                    RichText::new(format!("{v}{crit}"))
                        .color(super::theme::temp_col(t.value, t.crit.unwrap_or(100.0)))
                        .monospace(),
                );
                ui.end_row();
            }
            if !d.s.sensors.fans.is_empty() {
                ui.label(RichText::new("Fans").color(k::RX).strong());
                ui.end_row();
                for f in &d.s.sensors.fans {
                    ui.label(RichText::new(&f.label).color(k::DIM));
                    ui.label(RichText::new(format!("{:.0} rpm", f.rpm)).monospace());
                    ui.end_row();
                }
            }
        });
        if d.s.sensors.temps.is_empty() && d.s.sensors.fans.is_empty() {
            note(ui, "No hwmon sensors found.");
        }
    });
}

fn proc_sort_menu(ui: &mut Ui, d: &Data, out: &mut Vec<Intent>) {
    use crate::platform::procs::ProcSort;
    heading(ui, "Sort processes by");
    for s in ProcSort::ALL {
        let what = match s {
            ProcSort::Cpu => "processor time",
            ProcSort::Memory => "resident memory",
            ProcSort::Gpu => "busiest GPU engine",
            ProcSort::Vram => "dedicated GPU memory",
            ProcSort::Network => "TCP traffic in + out",
            ProcSort::Disk => "storage reads + writes",
        };
        if ui.add(egui::Button::selectable(d.sort == s, format!("{}  —  {what}", s.label()))).clicked() {
            out.push(Intent::ProcSort(s));
            out.push(Intent::CloseMenu);
        }
    }
    ui.separator();
    note(ui, "GPU, network and disk cover your own processes:\nLinux needs root to inspect other users'.");
}

fn process_menu(ui: &mut Ui, pid: u32, name: &str, own: bool, out: &mut Vec<Intent>) {
    heading(ui, &format!("{name}  ·  pid {pid}"));
    if !own {
        note(ui, "Owned by another user: Glanz cannot signal it.");
    }
    if ui.add_enabled(own, egui::Button::new("End  (SIGTERM, lets it clean up)")).clicked() {
        out.push(Intent::Kill(pid, false));
        out.push(Intent::CloseMenu);
    }
    if ui
        .add_enabled(
            own,
            egui::Button::new(
                RichText::new("Kill  (SIGKILL, immediately)").color(Color32::from_rgb(0xF8, 0x71, 0x71)),
            ),
        )
        .clicked()
    {
        out.push(Intent::Kill(pid, true));
        out.push(Intent::CloseMenu);
    }
}
