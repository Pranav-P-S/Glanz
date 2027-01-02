# Architecture

```
crates/
├── glanz/                 the application (unprivileged)
│   └── src/
│       ├── main.rs        CLI (clap), window setup (eframe + glow)
│       ├── config.rs      ~/.config/glanz/config.toml
│       ├── probe.rs       `glanz --probe` report
│       ├── snapshot.rs    `glanz --json`
│       ├── record.rs      CSV recording, from the window or `glanz --log`
│       ├── alerts.rs      limits and desktop notifications (own thread, off by default)
│       ├── platform/      hardware discovery and sampling (read-only, no root)
│       │   ├── mod.rs     Hardware (probed once), Snapshot (per sample), HistPoint (graph history)
│       │   ├── sampler.rs background thread, 4 Hz, publishes into Arc<Mutex<Shared>>
│       │   ├── cpu.rs gpu.rs npu.rs memory.rs disk.rs net.rs sensors.rs power.rs procs.rs system.rs
│       │   ├── readings.rs  the snapshot as a named list, for statistics and CSV
│       │   └── sysfs.rs   read helpers, SysFile (kept open, re-read with pread), pci.ids lookup
│       ├── control/       actions that change something
│       │   ├── mod.rs     Actions: one worker thread per click, busy flags, status message
│       │   ├── runner.rs  external commands: own process group, timeout, reaped, killed on exit
│       │   ├── privileged.rs  pkexec glanz-helper (or validated pkexec sh fallback)
│       │   ├── profiles.rs    power-profiles-daemon / tuned-ppd / system76-power / platform_profile
│       │   ├── kbd.rs         UPower keyboard backlight
│       │   ├── rgb.rs         OpenRGB CLI (native or Flatpak)
│       │   ├── session.rs     AccountsService next-login session (GDM / LightDM)
│       │   └── wayland.rs     stale Wayland socket clean-up + optional login hook
│       └── ui/            egui immediate-mode drawing
│           ├── mod.rs     App: frame pacing, window modes, fit-to-window zoom, input, menus
│           ├── draw.rs    primitives: ring gauges, scrolling graphs, chips, cards
│           ├── dashboard.rs strip.rs overlays.rs theme.rs
└── glanz-helper/          the privileged helper (std only, run by pkexec)
```

## Principles

1. **Probe once, then trust the probe.** `Hardware::probe()` decides which backends exist. Samplers
   open their sysfs files once and keep them open. A UI element exists only if its data source does.
2. **No root in the app.** Root-only writes go through `glanz-helper`. It validates every argument
   against sysfs choice lists, accepts no paths, starts no processes, and has no dependencies.
3. **Never wake hardware to measure it.** Runtime-PM state is checked before touching a discrete GPU.
4. **The UI thread never blocks.** Sampling is on its own thread. D-Bus calls and external commands
   run on short-lived workers. The UI only copies snapshots.
5. **Graceful absence.** Every reading is an `Option`. Missing hardware means a missing card or chip,
   never an error.

## Frame pacing

`ui::App` asks egui to repaint at the display refresh rate (vsync) for 1.5 s after any input, at
60 fps while focused or hovered, and at `idle_fps` otherwise. While the window is minimised, eframe
skips `ui()` and the sampler slows to 1 Hz. Graphs are drawn one sample interval behind real time and
interpolate the newest point, so they move smoothly at any frame rate.

## Adding a new data source

1. Detect it in the matching `platform/*.rs` `probe()` and record it in `Hardware`.
2. Read it in that module's sampler into a `Snapshot` field (`Option` when it can be missing).
3. Draw it in `ui/dashboard.rs` (and `ui/strip.rs` if it deserves a segment) only when present.
4. Add it to `platform/readings.rs` (statistics and CSV), `snapshot.rs` (JSON), `probe.rs` and
   `docs/HARDWARE.md`.
