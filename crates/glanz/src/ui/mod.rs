//! The window: frame pacing, dashboard / compact-strip modes, input and menus.
//!
//! Frame pacing: the display refresh rate while you interact, 60 fps while focused or hovered but
//! untouched (graphs scroll a few px/s, more frames add nothing), a low background rate otherwise, and
//! no drawing at all while minimised. Sampling runs separately on its own thread.

mod dashboard;
pub mod draw;
mod overlays;
mod strip;
pub mod theme;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use egui::{Pos2, Vec2, ViewportCommand, WindowLevel, pos2, vec2};

use crate::alerts::Alerts;
use crate::config::Config;
use crate::control::Actions;
use crate::control::privileged::Request;
use crate::control::profiles::ProfileBackend;
use crate::platform::{Hardware, Sampler, now_s};
use crate::record::Recorder;
use draw::{Anim, Gfx};

pub const APP_ID: &str = "io.github.Pranav_P_S.Glanz";
const CALM_FPS: f64 = 60.0;
/// Frame-rate cap while the user interacts (pointer moving, clicks, keys).
const BUSY_FPS: f64 = 120.0;
const BUSY_HOLD_S: f64 = 1.5;
/// Smallest dashboard window, in logical pixels (i.e. independent of Glanz's zoom). The layout zooms
/// out to fit, so this only keeps the window from becoming unusably small.
const DASH_MIN_LOGICAL: Vec2 = vec2(640.0, 420.0);
/// The dashboard is laid out for at least this many points; smaller windows zoom out to fit.
const DESIGN: Vec2 = vec2(1180.0, 700.0);

#[derive(Debug, Clone, PartialEq)]
pub enum Menu {
    Battery,
    Profile,
    Settings,
    Sensors,
    Stats,
    ProcSort,
    Process { pid: u32, name: String, own: bool },
}

#[derive(Debug, Clone)]
pub enum Intent {
    ToggleCompact,
    TogglePin,
    ToggleHelp,
    OpenMenu(Menu, Pos2),
    CloseMenu,
    Kbd(i32),
    Rgb,
    Session,
    ProcSort(crate::platform::procs::ProcSort),
    Charge(Request, String),
    Profile(String),
    Kill(u32, bool),
    Zoom(f32),
    SampleRate(u32),
    ResetStats,
    Record(bool),
    AlertsChanged,
    TestAlert,
    Quit,
}

pub struct Options {
    pub fixed_fps: u32,
    pub print_stats: bool,
}

pub struct App {
    cfg: Config,
    sampler: Sampler,
    actions: Actions,
    alerts: Alerts,
    recorder: Recorder,
    anim: Anim,
    opts: Options,
    start: f64,
    last: f64,
    last_input: f64,
    fps: f32,
    fps_frames: u32,
    fps_t: f64,
    stat_frames: u32,
    stat_t: f64,
    frame: u64,
    /// frame number of the last mode switch (geometry is not recorded while the WM settles)
    mode_frame: u64,
    compact: bool,
    pinned: bool,
    show_help: bool,
    menu: Option<(Menu, Pos2)>,
    /// menu closed by a press outside it, and when: the release of that same click must not reopen it
    menu_closed: Option<(Menu, f64)>,
    strip_size: Vec2,
    /// The user's preferred zoom (Ctrl +/-). The zoom actually used may be lower so things fit.
    zoom: f32,
    /// Zoom in effect when the window was last sized (the strip is re-sized when it changes).
    applied_zoom: f32,
    /// The current monitor in physical pixels, straight from the window system. egui's own
    /// `monitor_size` is in zoomed points and lags one frame behind a zoom change, which made the
    /// fit-to-screen zoom oscillate, so it is not used for sizing.
    monitor_px: Option<Vec2>,
    /// The dashboard was maximized (or full screen) when the strip was opened: restore that state.
    restore_max: bool,
    /// Frame at which to size the window again. Window managers apply un-maximize asynchronously and
    /// may restore the old geometry after our resize, so the size is re-sent once things settle.
    reapply_at: Option<u64>,
    /// Frame at which to re-maximize the dashboard when coming back from the strip.
    maximize_at: Option<u64>,
    /// When the previous frame started (for the interactive frame-rate cap).
    last_frame: f64,
    /// GLANZ_PROFILE: (CPU in our drawing code, CPU of the whole main thread, frames, since)
    prof: Option<(Duration, Duration, u32, f64, Duration)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: Config, hw: Hardware, opts: Options) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::install_fonts(&ctx);
        style(&ctx);
        ctx.options_mut(|o| o.zoom_with_keyboard = false); // Ctrl +/-/0 handled in keys()
        ctx.set_zoom_factor(cfg.ui.zoom);
        let profiles = Arc::new(ProfileBackend::detect());
        let repaint = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        let actions = Actions::new(&cfg, profiles.clone(), repaint);
        let sampler = Sampler::start(hw, cfg.ui.sample_interval_ms, profiles);
        let alerts = Alerts::start(cfg.alerts.clone(), cfg.ui.fahrenheit, sampler.shared.clone());
        let now = now_s();
        Self {
            compact: cfg.ui.compact,
            pinned: cfg.ui.pinned,
            zoom: cfg.ui.zoom,
            cfg,
            sampler,
            actions,
            alerts,
            recorder: Recorder::default(),
            anim: Anim::default(),
            opts,
            start: now,
            last: now,
            last_input: now,
            fps: 0.0,
            fps_frames: 0,
            fps_t: now,
            stat_frames: 0,
            stat_t: now,
            frame: 0,
            mode_frame: 0,
            show_help: false,
            menu: None,
            menu_closed: None,
            applied_zoom: 0.0,
            monitor_px: None,
            restore_max: false,
            reapply_at: None,
            maximize_at: None,
            last_frame: now,
            prof: std::env::var_os("GLANZ_PROFILE")
                .map(|_| (Duration::ZERO, Duration::ZERO, 0, now, crate::platform::sampler::thread_cpu())),
            strip_size: vec2(900.0, 72.0),
        }
    }

    /// Size the window for the current mode. All limits are computed in physical pixels and converted
    /// with the *current* scale, so they never grow with Glanz's zoom and always fit the monitor.
    fn apply_mode(&mut self, ctx: &egui::Context) {
        let ppp = ctx.pixels_per_point();
        let zoom = ctx.zoom_factor().max(0.1);
        let mon = self.monitor_px.map(|m| m / ppp); // monitor in points
        let w = &self.cfg.window;
        let clamp_pos = |x: f32, y: f32, size: Vec2| -> Pos2 {
            // keep at least part of the window on screen, even if the monitor layout changed
            match mon {
                Some(m) => pos2(
                    x.clamp(0.0, (m.x - size.x.min(m.x) * 0.5).max(0.0)),
                    y.clamp(0.0, (m.y - 60.0).max(0.0)),
                ),
                None => pos2(x.max(0.0), y.max(0.0)),
            }
        };
        if self.compact {
            let sz = self.strip_size;
            // No Resizable(false): winit implements it by pinning the size hints to the *current* size,
            // which right after leaving a maximized dashboard is still the whole screen (GNOME then
            // re-maximizes). min = max = strip size already makes it non-resizable.
            ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(sz));
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(sz));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(sz));
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
            let pos = match (w.strip_x, w.strip_y, mon) {
                (Some(x), Some(y), _) => Some(clamp_pos(x / ppp, y / ppp, sz)),
                (_, _, Some(m)) => Some(pos2((m.x - sz.x - 24.0).max(0.0), 24.0)),
                _ => None,
            };
            if let Some(p) = pos {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(p));
            }
        } else {
            let mut min = DASH_MIN_LOGICAL / zoom;
            if let Some(m) = mon {
                min = min.min(m * 0.6);
            }
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(Vec2::INFINITY));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min));
            ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
            let wanted = match (w.dash_w, w.dash_h) {
                (Some(dw), Some(dh)) => vec2(dw / ppp, dh / ppp),
                _ => DESIGN * 1.04 / zoom, // DESIGN is in logical pixels
            };
            // never larger than the screen (minus room for panels and the title bar)
            let size = match mon {
                Some(m) => wanted.min(vec2(m.x * 0.94, m.y * 0.88)).max(min),
                None => wanted,
            };
            if self.restore_max {
                // maximized again a few frames later (see `ToggleCompact`), once the decorations are back
                self.mode_frame = self.frame;
                self.applied_zoom = zoom;
                return;
            }
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if self.pinned {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            }));
            match (w.dash_x, w.dash_y, mon) {
                (Some(x), Some(y), _) => {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(clamp_pos(x / ppp, y / ppp, size)))
                }
                (_, _, Some(m)) => ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(
                    ((m.x - size.x) * 0.5).max(0.0),
                    ((m.y - size.y) * 0.5).max(0.0),
                ))),
                _ => {}
            }
        }
        self.mode_frame = self.frame;
        self.applied_zoom = zoom;
    }

    /// Remember where the window is (in physical pixels, so zoom and scale changes do not distort it).
    fn record_geometry(&mut self, ctx: &egui::Context) {
        if self.frame < self.mode_frame + 20 {
            return;
        }
        let ppp = ctx.pixels_per_point();
        let (outer, inner, minimized, maximized, fullscreen) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.outer_rect,
                v.inner_rect,
                v.minimized == Some(true),
                v.maximized == Some(true),
                v.fullscreen == Some(true),
            )
        });
        if minimized || maximized || fullscreen {
            return;
        }
        let w = &mut self.cfg.window;
        if let Some(o) = outer {
            if self.compact {
                (w.strip_x, w.strip_y) = (Some(o.min.x * ppp), Some(o.min.y * ppp));
            } else {
                (w.dash_x, w.dash_y) = (Some(o.min.x * ppp), Some(o.min.y * ppp));
            }
        }
        if let Some(i) = inner.filter(|_| !self.compact) {
            (w.dash_w, w.dash_h) = (Some((i.width() * ppp).max(400.0)), Some((i.height() * ppp).max(300.0)));
        }
    }

    fn handle(&mut self, ctx: &egui::Context, intents: Vec<Intent>) {
        for it in intents {
            match it {
                Intent::ToggleCompact => {
                    // Window managers apply maximize / un-maximize asynchronously and ignore size
                    // requests until they have, so state changes and sizing happen in separate steps.
                    self.record_geometry(ctx);
                    self.menu = None;
                    self.show_help = false;
                    self.last_input = now_s();
                    self.maximize_at = None;
                    if !self.compact {
                        let (maxed, full) = ctx.input(|i| {
                            let v = i.viewport();
                            (v.maximized == Some(true), v.fullscreen == Some(true))
                        });
                        self.restore_max = maxed || full;
                        self.compact = true;
                        // Always leave maximized / full screen (winit's flag can lag behind the WM).
                        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                        if self.restore_max {
                            self.mode_frame = self.frame; // hold zoom while the WM un-maximizes
                            self.reapply_at = Some(self.frame + 8); // then size the strip
                        } else {
                            self.apply_mode(ctx);
                            self.reapply_at = Some(self.frame + 10); // and once more after the WM settles
                        }
                    } else {
                        self.compact = false;
                        self.apply_mode(ctx); // decorations, size limits (and size unless maximizing)
                        if self.restore_max {
                            self.maximize_at = Some(self.frame + 8);
                        } else {
                            self.reapply_at = Some(self.frame + 10);
                        }
                    }
                }
                Intent::TogglePin => {
                    self.pinned = !self.pinned;
                    if !self.compact {
                        let lvl = if self.pinned { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
                        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(lvl));
                    }
                }
                Intent::ToggleHelp => self.show_help = !self.show_help,
                Intent::OpenMenu(m, at) => {
                    let just_closed =
                        self.menu_closed.as_ref().is_some_and(|(c, t)| *c == m && now_s() - t < 0.6);
                    self.menu = if just_closed || self.menu.as_ref().is_some_and(|(cur, _)| *cur == m) {
                        None
                    } else {
                        Some((m, at))
                    };
                    self.menu_closed = None;
                }
                Intent::CloseMenu => self.menu = None,
                Intent::Kbd(level) => self.actions.set_kbd(level),
                Intent::Rgb => {
                    let path = crate::config::path();
                    self.actions.toggle_rgb(move |on| crate::config::save_rgb_state(&path, on));
                }
                Intent::Session => self.actions.toggle_session(),
                Intent::ProcSort(sort) => {
                    self.cfg.ui.process_sort = sort;
                    self.sampler.controls.proc_sort.store(sort.as_u8(), Ordering::Relaxed);
                    self.sampler.controls.wake.store(true, Ordering::Relaxed);
                }
                Intent::Charge(req, label) => self.actions.set_charge(req, label),
                Intent::Profile(p) => self.actions.set_profile(p),
                Intent::Kill(pid, force) => {
                    // SAFETY: kill(2) with a pid from /proc; the kernel enforces permissions.
                    let r =
                        unsafe { libc::kill(pid as i32, if force { libc::SIGKILL } else { libc::SIGTERM }) };
                    if r != 0 {
                        log::warn!("kill {pid}: {}", std::io::Error::last_os_error());
                    }
                    self.sampler.controls.wake.store(true, Ordering::Relaxed);
                }
                Intent::Zoom(z) => {
                    self.zoom = z.clamp(0.7, 2.0);
                    self.cfg.ui.zoom = self.zoom;
                }
                Intent::SampleRate(ms) => {
                    self.sampler.controls.interval_ms.store(ms, Ordering::Relaxed);
                    self.sampler.controls.wake.store(true, Ordering::Relaxed);
                }
                Intent::ResetStats => {
                    self.sampler.shared.lock().unwrap_or_else(|e| e.into_inner()).stats.reset();
                }
                Intent::Record(true) => {
                    self.recorder.start(crate::config::data_dir(), self.sampler.shared.clone());
                }
                Intent::Record(false) => self.recorder.stop(),
                Intent::AlertsChanged => self.alerts.set(self.cfg.alerts.clone(), self.cfg.ui.fahrenheit),
                Intent::TestAlert => self.alerts.test(),
                Intent::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
            }
        }
    }

    fn keys(&mut self, ctx: &egui::Context, intents: &mut Vec<Intent>) {
        use egui::Key;
        let typing = ctx.egui_wants_keyboard_input();
        ctx.input(|i| {
            if i.modifiers.command && !typing {
                let z = self.zoom;
                if i.key_pressed(Key::Equals) || i.key_pressed(Key::Plus) {
                    intents.push(Intent::Zoom(z + 0.1));
                }
                if i.key_pressed(Key::Minus) {
                    intents.push(Intent::Zoom(z - 0.1));
                }
                if i.key_pressed(Key::Num0) {
                    intents.push(Intent::Zoom(1.0));
                }
            }
            if typing || i.modifiers.ctrl || i.modifiers.alt {
                return;
            }
            if i.key_pressed(Key::C) {
                intents.push(Intent::ToggleCompact);
            }
            if i.key_pressed(Key::S) && !self.compact {
                let x = (i.content_rect().max.x - overlays::STATS_WIDTH - 40.0).max(8.0);
                intents.push(Intent::OpenMenu(Menu::Stats, pos2(x, 54.0)));
            }
            if i.key_pressed(Key::P) {
                intents.push(Intent::TogglePin);
            }
            if i.key_pressed(Key::H)
                || i.key_pressed(Key::Questionmark)
                || (i.key_pressed(Key::Slash) && i.modifiers.shift)
            {
                intents.push(Intent::ToggleHelp);
            }
            if i.key_pressed(Key::Escape) && self.show_help {
                intents.push(Intent::ToggleHelp);
            }
            if i.key_pressed(Key::Q) {
                // not sent from here: egui's input is locked, so a window command would wait forever
                intents.push(Intent::Quit);
            }
            if i.key_pressed(Key::F) {
                self.cfg.ui.idle_fps = match self.cfg.ui.idle_fps {
                    0..=15 => 30,
                    16..=30 => 60,
                    _ => 15,
                };
            }
        });
    }

    fn save(&mut self) {
        if let Some(rgb) = self.actions.view().rgb {
            self.cfg.rgb.last_state = rgb.on;
        }
        self.cfg.ui.compact = self.compact;
        self.cfg.ui.pinned = self.pinned;
        self.cfg.ui.zoom = self.zoom;
        if let Err(e) = self.cfg.save() {
            log::warn!("could not save settings: {e:#}");
        }
    }
}

fn style(ctx: &egui::Context) {
    use theme::k;
    let mut v = egui::Visuals::dark();
    v.panel_fill = k::BG;
    v.window_fill = theme::hex(0x0E1218);
    v.window_stroke = egui::Stroke::new(1.0, k::BORDER_HI);
    v.override_text_color = Some(k::TEXT);
    v.selection.bg_fill = theme::alpha(k::CPU_P, 0.35);
    v.widgets.hovered.weak_bg_fill = theme::hex(0x1A212B);
    v.widgets.inactive.weak_bg_fill = theme::hex(0x121820);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.interaction.tooltip_delay = 0.25;
    });
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Minimised: eframe does not call ui(); sample slowly and wake rarely.
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        let want = if minimized { 1000 } else { self.cfg.ui.sample_interval_ms };
        self.sampler.controls.interval_ms.store(want, Ordering::Relaxed);
        if minimized {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save();
        self.actions.shutdown();
        self.alerts.stop();
        self.recorder.stop();
        self.sampler.stop();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let prof_t0 = crate::platform::sampler::thread_cpu();
        self.ui_inner(ui, frame);
        if let Some((ours, all, frames, since, last)) = &mut self.prof {
            let now_cpu = crate::platform::sampler::thread_cpu();
            *ours += now_cpu.saturating_sub(prof_t0);
            *all += now_cpu.saturating_sub(*last); // includes egui tessellation + GL of the previous frame
            *last = now_cpu;
            *frames += 1;
            let el = now_s() - *since;
            if el >= 10.0 {
                eprintln!(
                    "ui: {:.1} fps | our drawing {:.3} ms/frame | main thread {:.3} ms/frame = {:.1}% of a core",
                    *frames as f64 / el,
                    ours.as_secs_f64() * 1000.0 / *frames as f64,
                    all.as_secs_f64() * 1000.0 / *frames as f64,
                    all.as_secs_f64() / el * 100.0
                );
                (*ours, *all, *frames, *since) = (Duration::ZERO, Duration::ZERO, 0, now_s());
            }
        }
    }
}

impl App {
    fn ui_inner(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = now_s();
        let dt = ((now - self.last) as f32).min(0.1);
        self.last = now;
        self.frame += 1;
        if self.reapply_at.is_some_and(|f| self.frame >= f) {
            self.reapply_at = None;
            self.apply_mode(&ctx);
        }
        if self.maximize_at.is_some_and(|f| self.frame >= f) {
            self.maximize_at = None;
            if !self.compact {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
                self.restore_max = false;
            }
        }
        if self.monitor_px.is_none() || self.frame % 120 == 1 {
            // re-checked every couple of seconds: the window may move to another monitor
            if let Some(m) = frame.winit_window().and_then(|w| w.current_monitor()).map(|m| m.size()) {
                self.monitor_px = Some(vec2(m.width as f32, m.height as f32));
            }
        }
        if self.frame == 2 {
            self.apply_mode(&ctx); // first real frame: pixels_per_point is known now
        }
        // frame rate bookkeeping
        self.fps_frames += 1;
        self.stat_frames += 1;
        if now - self.fps_t >= 0.5 {
            self.fps = (self.fps_frames as f64 / (now - self.fps_t)) as f32;
            self.fps_frames = 0;
            self.fps_t = now;
        }
        if self.opts.print_stats && now - self.stat_t >= 2.0 {
            println!("{:.1} fps", self.stat_frames as f64 / (now - self.stat_t));
            self.stat_frames = 0;
            self.stat_t = now;
        }
        // Effective zoom: the user's zoom, reduced so the dashboard always fits the window. The window's
        // physical size comes from this frame's input (size and scale from the same source), so a zoom
        // change can never feed back into the next measurement; small differences are ignored.
        // The strip instead zooms out so it is never wider than the monitor.
        let native = ctx.native_pixels_per_point().unwrap_or(1.0);
        let target = if self.frame < 3 {
            self.zoom
        } else if self.compact {
            match self.monitor_px {
                Some(m) => self.zoom.min(m.x * 0.96 / (native * self.strip_size.x)).max(0.45),
                None => self.zoom,
            }
        } else if self.frame < self.mode_frame + 20 {
            // just switched from the strip: the window is still strip-sized for a few frames
            ctx.zoom_factor().min(self.zoom)
        } else {
            let px = ctx.input(|i| i.viewport_rect().size() * i.pixels_per_point);
            let fit = (px.x / (native * DESIGN.x)).min(px.y / (native * DESIGN.y));
            self.zoom.min(fit).max(0.45)
        };
        let target = (target * 100.0).floor() / 100.0;
        let current = ctx.zoom_factor();
        if (target - current).abs() > 0.015 || (target == self.zoom && target != current) {
            log::debug!("zoom {current:.3} -> {target:.3}");
            ctx.set_zoom_factor(target);
        }
        if self.compact && self.frame > 2 && (ctx.zoom_factor() - self.applied_zoom).abs() > 0.004 {
            self.apply_mode(&ctx); // the strip's pixel size follows its zoom
        }

        let (focused, hovered, input) = ctx.input(|i| {
            let input = !i.events.is_empty() || i.pointer.is_moving() || i.pointer.any_down();
            (i.focused, i.pointer.has_pointer(), input)
        });
        if input {
            self.last_input = now;
        }
        let live = focused || hovered || self.show_help || self.menu.is_some();
        let busy = now - self.last_input < BUSY_HOLD_S;
        let cap = if self.opts.fixed_fps > 0 {
            self.opts.fixed_fps as f64
        } else if !live {
            self.cfg.ui.idle_fps.max(1) as f64
        } else if busy {
            0.0
        } else {
            CALM_FPS
        };
        if cap == 0.0 {
            // While you interact: follow the display (vsync), but no faster than BUSY_FPS. A 240 Hz
            // panel would otherwise quadruple the cost for motion nobody can see in a monitor.
            let since = now - self.last_frame;
            if since >= 1.0 / BUSY_FPS {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(1.0 / BUSY_FPS - since));
            }
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64(1.0 / cap));
        }
        self.last_frame = now;
        self.sampler.controls.want_procs.store(!self.compact, Ordering::Relaxed);
        self.sampler.controls.proc_sort.store(self.cfg.ui.process_sort.as_u8(), Ordering::Relaxed);

        let mut intents = Vec::new();
        self.keys(&ctx, &mut intents);
        let full = ui.max_rect();
        let (w, h) = (full.width(), full.height());
        let view = self.actions.view();
        let recording = self.recorder.status();
        let alert_status = self.alerts.status();
        let shared = self.sampler.shared.clone();
        let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
        let interval = self.sampler.controls.interval_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let data = dashboard::Data {
            hw: &sh.hw,
            s: &sh.latest,
            hist: &sh.history,
            procs: &sh.procs,
            profile: sh.profile.as_deref(),
            profile_choices: &sh.profile_choices,
            view: &view,
            fps: self.fps,
            live,
            pinned: self.pinned,
            show_help: self.show_help,
            sort: sh.procs_sort,
            tcp_supported: sh.tcp_supported,
            stats: &sh.stats,
            recording: &recording,
            alert_status: &alert_status,
            show_stats: self.cfg.ui.show_stats,
            fahrenheit: self.cfg.ui.fahrenheit,
        };
        // the strip's width depends on what the machine has
        let want_strip = strip::size(&data);
        if (want_strip - self.strip_size).length() > 0.5 {
            self.strip_size = want_strip;
            if self.compact {
                self.apply_mode(&ctx);
            }
        }
        let mut g = Gfx {
            ui,
            p: ui.painter().clone(),
            now,
            start: self.start,
            dt,
            alpha: 1.0,
            anim: &mut self.anim,
            hot: false,
            fahrenheit: self.cfg.ui.fahrenheit,
            lag: interval,
        };
        if sh.samples == 0 {
            g.text(draw::Font::Ui, 14.0, full.center(), theme::k::DIM, "starting…", 0.5, 0.5);
        } else if self.compact {
            strip::strip(&mut g, &data, full.min, w, h, hovered, &mut intents);
        } else {
            // OLED pixel shift: the whole layout walks a ±2 px pattern, one step every 2 minutes.
            const SHIFT: [(f32, f32); 13] = [
                (0., 0.),
                (1., 0.),
                (1., 1.),
                (0., 1.),
                (-1., 1.),
                (-1., 0.),
                (-1., -1.),
                (0., -1.),
                (1., -1.),
                (2., 0.),
                (0., 2.),
                (-2., 0.),
                (0., -2.),
            ];
            let o = if self.cfg.ui.oled_shift {
                let (x, y) = SHIFT[(now / 120.0) as usize % SHIFT.len()];
                pos2(full.min.x + x, full.min.y + y)
            } else {
                full.min
            };
            dashboard::dashboard(&mut g, &data, o, w, h, &mut intents);
            overlays::help(&mut g, &data, w, h, self.show_help, self.cfg.ui.idle_fps, &mut intents);
        }
        let hot = g.hot;
        // compact strip: drag on empty space moves it, double-click opens the dashboard
        if self.compact && hovered && !hot && self.menu.is_none() {
            let (pressed, double) = ctx.input(|i| {
                (i.pointer.primary_pressed(), i.pointer.button_double_clicked(egui::PointerButton::Primary))
            });
            if double {
                intents.push(Intent::ToggleCompact);
            } else if pressed {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }
        if let Some((m, at)) = self.menu.clone()
            && !overlays::menu(&ctx, &data, &mut self.cfg, &m, at, &mut intents)
        {
            self.menu = None;
            self.menu_closed = Some((m, now));
        }
        drop(sh);
        self.record_geometry(&ctx);
        self.handle(&ctx, intents);
    }
}
