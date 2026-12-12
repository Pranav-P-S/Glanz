//! `glanz --probe`: a plain-text report of what was detected, for bug reports and new hardware.

use std::fmt::Write;

use crate::control::{kbd, privileged, profiles::ProfileBackend, rgb, session};
use crate::platform::{Hardware, sensors};

pub fn report(hw: &Hardware) -> String {
    let mut o = String::new();
    let s = &hw.system;
    let yes = |b: bool| if b { "yes" } else { "no" };
    let _ = writeln!(o, "Glanz {}  ·  hardware probe\n", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(o, "system     {}  ·  kernel {}", s.os, s.kernel);
    let _ = writeln!(o, "machine    {}{}", s.model, if s.is_laptop { "  (laptop)" } else { "" });
    let _ = writeln!(
        o,
        "session    {} / {}",
        if s.session_type.is_empty() { "?" } else { &s.session_type },
        if s.desktop.is_empty() { "?" } else { &s.desktop }
    );

    let c = &hw.cpu;
    let _ = writeln!(o, "\ncpu        {} ({})", c.model, c.vendor);
    let _ = writeln!(
        o,
        "           {} logical / {} physical, hybrid: {}",
        c.ncpu,
        c.physical_cores,
        yes(c.hybrid)
    );
    if c.hybrid {
        use crate::platform::cpu::CoreKind;
        let _ = writeln!(
            o,
            "           {} performance + {} efficiency threads",
            c.count(CoreKind::Performance),
            c.count(CoreKind::Efficiency)
        );
    }
    let _ = writeln!(
        o,
        "           max {:.0} MHz, driver {}, governor {}",
        c.max_mhz,
        c.freq_driver.as_deref().unwrap_or("-"),
        c.governor.as_deref().unwrap_or("-")
    );
    let _ = writeln!(
        o,
        "           temperature: {}{}",
        c.temp_source.as_deref().unwrap_or("not found"),
        if c.per_core_temp { " (per core)" } else { "" }
    );
    let _ = writeln!(
        o,
        "           package power (RAPL): {}",
        if c.rapl_readable { "readable" } else { "needs root, not shown" }
    );

    if hw.gpus.is_empty() {
        let _ = writeln!(o, "\ngpu        none with a driver");
    }
    for (i, g) in hw.gpus.iter().enumerate() {
        let _ = writeln!(
            o,
            "\ngpu {i}      {}  [{:?}, {:?}]\n           driver {}  ·  backend {:?}  ·  pci {}  ·  runtime PM {}  ·  utilisation {}",
            g.name,
            g.vendor,
            g.kind,
            g.driver,
            g.backend,
            g.pci.as_deref().unwrap_or("-"),
            yes(g.runtime_pm),
            yes(g.has_util)
        );
    }
    match &hw.npu {
        Some(n) => {
            let _ = writeln!(
                o,
                "\nnpu        {} (driver {}), live metrics: {}",
                n.name,
                n.driver,
                yes(n.has_metrics)
            );
        }
        None => {
            let _ = writeln!(o, "\nnpu        none");
        }
    }
    let _ = writeln!(o);
    for d in &hw.disks {
        let _ = writeln!(
            o,
            "disk       {}  {}  {}  {:.0} GB  temp {}",
            d.name,
            d.kind.label(),
            d.model,
            d.size_gb,
            if d.temp_crit.is_some() { "yes (with limit)" } else { "-" }
        );
    }
    let _ = writeln!(o, "network    default route via {}", hw.net.default_if.as_deref().unwrap_or("-"));

    let p = &hw.power;
    let _ = writeln!(
        o,
        "\nbattery    {}{}",
        if p.batteries.is_empty() { "none".to_string() } else { p.batteries.join(", ") },
        if p.battery_model.is_empty() { String::new() } else { format!("  ({})", p.battery_model) }
    );
    let _ = writeln!(o, "ac adapter {}", yes(p.has_ac_adapter));
    if p.charge.is_empty() && !p.batteries.is_empty() {
        let _ = writeln!(o, "charge     no charge-limit interface exposed by the firmware/kernel");
    }
    for ctl in &p.charge {
        let _ = writeln!(o, "charge     {ctl:?}");
    }
    let _ = writeln!(
        o,
        "helper     {}  ·  polkit policy {}",
        privileged::helper_path().unwrap_or("not installed (falls back to pkexec + sh, asks every time)"),
        if privileged::policy_installed() { "installed" } else { "not installed" }
    );

    let prof = ProfileBackend::detect();
    let (active, choices) = prof.read();
    let _ = writeln!(
        o,
        "\nprofiles   {}  ·  active {}  ·  choices {}",
        prof.name(),
        active.as_deref().unwrap_or("-"),
        choices.join(", ")
    );
    let _ = writeln!(
        o,
        "kbd light  {}",
        kbd::Kbd::detect().map(|k| format!("UPower, {} levels", k.max)).unwrap_or_else(|| "none".into())
    );
    let _ = writeln!(
        o,
        "openrgb    {}",
        rgb::detect().map(|i| format!("{i:?}")).unwrap_or_else(|| "not installed".into())
    );
    let _ = writeln!(
        o,
        "session    {}",
        session::SessionCtl::detect()
            .map(|s| format!("switchable ({})", s.desktop_name))
            .unwrap_or_else(|| "switching not supported here".into())
    );

    let mut ss = sensors::SensorSampler::new();
    let snap = ss.sample();
    let _ = writeln!(o, "\nsensors    {} temperatures, {} fans", snap.temps.len(), snap.fans.len());
    for f in &snap.fans {
        let _ = writeln!(o, "           {}: {:.0} rpm (max {:.0})", f.label, f.rpm, f.max);
    }
    let _ = writeln!(
        o,
        "processes  network sort: {}",
        crate::platform::procs::tcp_socket_count()
            .map(|n| format!("TCP socket statistics readable ({n} sockets)"))
            .unwrap_or_else(|| "socket statistics refused by the kernel".into())
    );
    let _ = writeln!(o, "\nhwmon chips:");
    for (name, path) in sensors::hwmon_chips() {
        let _ = writeln!(o, "  {:<28} {}", name, path.display());
    }
    o
}
