//! `glanz --json`: one reading of everything, for scripts and status bars.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::platform::cpu::CoreKind;
use crate::platform::power::BatStatus;
use crate::platform::sampler::Shared;
use crate::platform::{Sampler, gpu::GpuState, system};

/// Two decimals are more than any sensor delivers. Values that are missing become null.
fn num(v: impl Into<Option<f32>>) -> Value {
    match v.into().filter(|v| v.is_finite()) {
        Some(v) => json!((f64::from(v) * 100.0).round() / 100.0),
        None => Value::Null,
    }
}

fn nums(v: &[f32]) -> Vec<Value> {
    v.iter().map(|&x| num(x)).collect()
}

/// Wait for this many samples. Rates need two, and processes are read once a second.
pub fn wait(sampler: &Sampler, samples: u64) -> anyhow::Result<()> {
    let start = Instant::now();
    while sampler.shared.lock().unwrap_or_else(|e| e.into_inner()).samples < samples {
        anyhow::ensure!(start.elapsed() < Duration::from_secs(20), "no readings after 20 s");
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Sizes are GiB, rates MiB/s, temperatures °C, clocks MHz and power W.
pub fn json(sh: &Shared) -> Value {
    let (hw, s) = (&sh.hw, &sh.latest);
    let gpus: Vec<Value> = hw
        .gpus
        .iter()
        .zip(&s.gpus)
        .map(|(g, x)| {
            json!({
                "name": g.name,
                "driver": g.driver,
                "state": match x.state {
                    GpuState::Active => "active",
                    GpuState::Sleeping => "sleeping",
                    GpuState::Resting => "resting",
                    GpuState::NoData => "no data",
                },
                "load_percent": num(x.util),
                "memory_used_gib": num(x.vram_used),
                "memory_total_gib": num(x.vram_total),
                "temperature_c": num(x.temp),
                "power_w": num(x.power_w),
                "clock_mhz": num(x.mhz),
            })
        })
        .collect();
    let disks: Vec<Value> = hw
        .disks
        .iter()
        .zip(&s.disks)
        .map(|(d, x)| {
            json!({
                "name": d.name,
                "model": d.model,
                "read_mib_s": num(x.read),
                "write_mib_s": num(x.write),
                "busy_percent": num(x.busy),
                "temperature_c": num(x.temp),
            })
        })
        .collect();
    let filesystems: Vec<Value> =
        s.fs.iter()
            .map(|f| json!({ "mount": f.mount, "used_gib": num(f.used), "total_gib": num(f.total) }))
            .collect();
    let interfaces: Vec<Value> = s
        .net
        .ifs
        .iter()
        .map(
            |i| json!({ "name": i.name, "up": i.up, "download_mib_s": num(i.rx), "upload_mib_s": num(i.tx) }),
        )
        .collect();
    let temperatures: Vec<Value> = s
        .sensors
        .temps
        .iter()
        .map(|t| {
            json!({
                "chip": t.chip,
                "label": t.label,
                "temperature_c": num(t.value),
                "critical_c": num(t.crit),
            })
        })
        .collect();
    let fans: Vec<Value> =
        s.sensors.fans.iter().map(|f| json!({ "label": f.label, "rpm": num(f.rpm) })).collect();
    let battery = s.power.present.then(|| {
        json!({
            "percent": num(s.power.percent),
            "power_w": num(s.power.watts),
            "status": match s.power.status {
                BatStatus::Charging => "charging",
                BatStatus::Discharging => "discharging",
                BatStatus::Full => "full",
                BatStatus::NotCharging => "not charging",
                BatStatus::Unknown => "unknown",
            },
            "on_ac": s.power.on_ac,
            "hours_left": num(s.power.time_left_h),
            "health_percent": num(s.power.health),
            "cycles": s.power.cycles,
            "charge_limit_percent": s.power.limit_end,
        })
    });
    let npu = hw.npu.as_ref().map(|n| {
        json!({
            "name": n.name,
            "load_percent": num(s.npu.as_ref().map(|x| x.busy)),
            "clock_mhz": num(s.npu.as_ref().map(|x| x.mhz)),
        })
    });
    let processes: Vec<Value> = sh
        .procs
        .iter()
        .take(10)
        .map(|p| {
            json!({ "pid": p.pid, "name": p.name, "cpu_percent": num(p.cpu), "memory_mib": num(p.mem_mb) })
        })
        .collect();
    json!({
        "glanz": env!("CARGO_PKG_VERSION"),
        "time": system::timestamp(),
        "system": {
            "host": hw.system.host,
            "os": hw.system.os,
            "kernel": hw.system.kernel,
            "model": hw.system.model,
            "uptime_s": s.uptime.round(),
        },
        "cpu": {
            "model": hw.cpu.model,
            "load_percent": num(s.cpu.total),
            "per_core_percent": nums(&s.cpu.per_core),
            "efficiency_cores": hw.cpu.count(CoreKind::Efficiency),
            "clock_mhz": nums(&s.cpu.mhz),
            "temperature_c": num(s.cpu.temp),
            "power_w": num(s.cpu.power_w),
            "load_average": nums(&s.cpu.load),
        },
        "memory": {
            "used_gib": num(s.mem.used),
            "cache_gib": num(s.mem.cache),
            "total_gib": num(s.mem.total),
            "swap_used_gib": num(s.mem.swap_used),
            "swap_total_gib": num(s.mem.swap_total),
        },
        "gpus": gpus,
        "npu": npu,
        "disks": disks,
        "filesystems": filesystems,
        "network": {
            "download_mib_s": num(s.net.rx),
            "upload_mib_s": num(s.net.tx),
            "interfaces": interfaces,
        },
        "battery": battery,
        "power_profile": sh.profile,
        "temperatures": temperatures,
        "fans": fans,
        "top_processes": processes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_short_and_missing_ones_are_null() {
        assert_eq!(num(12.3).to_string(), "12.3");
        assert_eq!(num(None), Value::Null);
        assert_eq!(num(f32::NAN), Value::Null);
    }
}
