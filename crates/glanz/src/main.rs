//! Glanz: a light, smooth hardware monitor for Linux.

mod alerts;
mod config;
mod control;
mod platform;
mod probe;
mod record;
mod snapshot;
mod ui;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "glanz", version, about = "A light, smooth hardware monitor for Linux", long_about = None)]
struct Cli {
    /// Render at a fixed frame rate instead of adaptive pacing (for measuring overhead)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=1000))]
    fps: Option<u32>,
    /// Print the measured frame rate every 2 s
    #[arg(long)]
    stats: bool,
    /// Start in the compact strip
    #[arg(long)]
    compact: bool,
    /// Use X11 (XWayland) even in a Wayland session
    #[arg(long)]
    x11: bool,
    /// Print what hardware and controls were detected, then exit
    #[arg(long)]
    probe: bool,
    /// Print one reading of everything as JSON, then exit
    #[arg(long, conflicts_with = "probe")]
    json: bool,
    /// Record readings to a new CSV file without opening a window ("-" for standard output)
    #[arg(long, value_name = "FILE", conflicts_with_all = ["probe", "json"])]
    log: Option<std::path::PathBuf>,
    /// Seconds between two rows of --log
    #[arg(long, value_name = "SECONDS", default_value_t = 1, requires = "log",
          value_parser = clap::value_parser!(u64).range(1..=86_400))]
    every: u64,
    /// Delete Wayland sockets left by an earlier login, then exit
    #[arg(long)]
    clean_stale_wayland: bool,
    /// Run --clean-stale-wayland at every graphical login (systemd user unit)
    #[arg(long, conflicts_with = "remove_login_hook")]
    install_login_hook: bool,
    /// Remove that unit again
    #[arg(long)]
    remove_login_hook: bool,
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let cli = Cli::parse();

    if cli.clean_stale_wayland {
        let removed = control::wayland::clean_stale_sockets();
        if removed.is_empty() {
            println!("no stale Wayland sockets");
        } else {
            println!("removed stale Wayland socket(s): {}", removed.join(", "));
        }
        return Ok(());
    }
    if cli.install_login_hook || cli.remove_login_hook {
        println!("{}", control::wayland::login_hook(cli.install_login_hook)?);
        return Ok(());
    }

    let mut cfg = config::Config::load();
    if cli.compact {
        cfg.ui.compact = true;
    }
    let hw = platform::Hardware::probe();
    if cli.probe {
        print!("{}", probe::report(&hw));
        return Ok(());
    }

    if cli.json || cli.log.is_some() {
        let interval_ms = if cli.json { 250 } else { 1000 };
        let profiles = std::sync::Arc::new(control::profiles::ProfileBackend::detect());
        let sampler = platform::Sampler::start(hw, interval_ms, profiles);
        if let Some(path) = &cli.log {
            snapshot::wait(&sampler, 2)?;
            // half-way between two samples, so that every row meets a new one
            std::thread::sleep(std::time::Duration::from_millis(u64::from(interval_ms) / 2));
            return record::run(path, std::time::Duration::from_secs(cli.every), &sampler.shared);
        }
        snapshot::wait(&sampler, 6)?;
        let sh = sampler.shared.lock().unwrap_or_else(|e| e.into_inner());
        println!("{:#}", snapshot::json(&sh));
        return Ok(());
    }

    if (cli.x11 || cfg.ui.prefer_x11) && std::env::var_os("DISPLAY").is_some() {
        // SAFETY: no other threads exist yet (the sampler and workers start inside the app).
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }

    // A modest first size: the real one (saved geometry, or a default that fits the monitor) is applied
    // on the first frame, once the display scale is known. eframe also clamps this to the monitor.
    let size = egui::vec2(1024.0, 640.0);
    let mut vp = egui::ViewportBuilder::default()
        .with_title("Glanz")
        .with_app_id(ui::APP_ID)
        .with_inner_size(size)
        .with_min_inner_size([480.0, 60.0])
        .with_transparent(false);
    if cfg.ui.compact {
        vp = vp
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size([900.0, 72.0])
            .with_window_level(egui::WindowLevel::AlwaysOnTop);
    } else if cfg.ui.pinned {
        vp = vp.with_window_level(egui::WindowLevel::AlwaysOnTop);
    }
    let options = eframe::NativeOptions {
        viewport: vp,
        glow_options: eframe::egui_glow::GlowConfiguration { vsync: true, ..Default::default() },
        renderer: eframe::Renderer::Glow,
        centered: cfg.window.dash_x.is_none(),
        persist_window: false,
        ..Default::default()
    };
    let opts = ui::Options { fixed_fps: cli.fps.unwrap_or(0), print_stats: cli.stats };
    eframe::run_native("Glanz", options, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, cfg, hw, opts)))))
        .map_err(|e| anyhow::anyhow!("could not open the window: {e}"))
}
