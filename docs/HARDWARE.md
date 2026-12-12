# Hardware support

Glanz reads standard kernel interfaces, so anything a mainline driver exposes generally works without
model-specific code. This page lists where each reading comes from and what to check when one is
missing. Start with `glanz --probe`: it prints what was detected and which interface is used.

## CPU

| Reading | Source |
|---|---|
| Load (total, per core) | `/proc/stat` |
| Clocks | `cpufreq/scaling_cur_freq`, else `/proc/cpuinfo` (VMs) |
| Max clock | `cpufreq/cpuinfo_max_freq` |
| Hybrid layout | Intel: `/sys/devices/cpu_core/cpus` and `cpu_atom/cpus`. ARM: `cpu_capacity`. AMD Zen c-cores: max-clock clusters more than 20% apart |
| Temperature | hwmon `coretemp` (package + per core), `k10temp` (Tdie/Tctl), `zenpower`, `cpu_thermal`/`soc_thermal`. Else thermal zones `x86_pkg_temp`, `cpu-thermal`, `acpitz` |
| Critical temperature (gauge maximum) | hwmon `tempN_crit` / `tempN_max` |
| Package power | `/sys/class/powercap/intel-rapl:0/energy_uj` (Intel and AMD). Root-only on most kernels since 2020, so usually not shown |

## GPU

| Driver | Utilisation | Memory | Power | Clocks | Temperature | Notes |
|---|---|---|---|---|---|---|
| `nvidia` | NVML | VRAM, per process | draw + enforced cap | core, memory, max | yes | Needs `libnvidia-ml.so.1` (ships with the driver). Not queried while the GPU sleeps |
| `amdgpu` | `gpu_busy_percent` | VRAM, GTT | `power1_average`/`power1_input`, `power1_cap` | `freq1/2_input`, max from `pp_dpm_sclk` | hwmon | APU vs dGPU detected from `pp_dpm_pcie` |
| `i915` | 1 − RC6 residency | – | dGPU energy counter | `rps_act_freq_mhz`, `rps_RP0_freq_mhz` | dGPU only | throttle reasons shown |
| `xe` | 1 − `gtidle/idle_residency_ms` | – | dGPU energy counter | `freq0/act_freq`, `rp0_freq` | dGPU only | Lunar Lake, Battlemage and later |
| others (`panfrost`, `panthor`, `msm`, `v3d`, `asahi`, `nouveau`, …) | – (clock relative to max shown instead) | – | if hwmon has it | devfreq | if hwmon has it | |

Display-only devices (simpledrm, efifb, qxl, bochs, ASpeed BMC, SoC display controllers) are skipped.

**Sleeping discrete GPUs.** On hybrid laptops `power/runtime_status` is read first. While it is not
`active`, Glanz reads nothing else from the GPU. While the GPU is awake but idle for 5 s, polling stops
for 20 s, so runtime PM can suspend it.

## NPU

`/sys/class/accel/accel*`. Intel `intel_vpu` exposes `npu_busy_time_us`, clocks and memory. AMD
`amdxdna` and other accel drivers are listed without live metrics.

## Storage and filesystems

Physical block devices from `/sys/block` (loop, zram, dm, md, optical and empty card readers are
skipped). Throughput and busy % come from `/proc/diskstats`. Temperatures come from the NVMe hwmon, or
from `drivetemp` for SATA (load the module with `modprobe drivetemp`). Filesystems come from
`/proc/self/mounts`, one entry per device.

## Battery and charge control

Batteries are `power_supply` devices of type `Battery`, except peripherals (`scope=Device`).
Energy-based (`energy_*`) and charge-based (`charge_*` × design voltage) gauges are both supported.

| Interface | Typical machines | Values offered |
|---|---|---|
| `charge_control_end_threshold` (+ `start`) | ThinkPad, ASUS, Dell, Huawei, Samsung Galaxy Book, System76, MSI (msi-ec), Framework, Apple Silicon | 50–100 % (Huawei 40–100 %) |
| same, LG (`lg_laptop`) and Toshiba (`toshiba_acpi`) | | 80 % or 100 % only |
| `charge_types` (kernel 6.14+) | Lenovo IdeaPad / Legion (Long_Life), Dell (Standard, Adaptive, Custom, Fast) | as listed by the kernel |
| `ideapad_acpi/*/conservation_mode` | older kernels on IdeaPad / Legion | on / off |

Writes go through `glanz-helper` (see the README). If a laptop has a limit in its firmware setup but
nothing appears in `glanz --probe`, the kernel driver for that model does not expose it yet.

## Power profiles

Detected in this order: power-profiles-daemon or tuned-ppd (`org.freedesktop.UPower.PowerProfiles`,
then `net.hadess.PowerProfiles`), system76-power (`com.system76.PowerDaemon`), and
`/sys/firmware/acpi/platform_profile` (written through the helper). TLP and auto-cpufreq have no
profile API, so with them Glanz shows no profile chip.

## Reporting a machine

Open an issue with the full `glanz --probe` output and say what is missing or wrong. If you can, also
attach the output of `ls /sys/class/hwmon/*/` and `ls /sys/class/power_supply/*/`.
