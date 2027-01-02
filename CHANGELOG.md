# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- Statistics (<kbd>S</kbd>): minimum, average and maximum of every load, temperature, clock, power,
  throughput and fan reading since the start, or since "Start over".
- Recording to CSV, one row a second, from the statistics menu. `glanz --log FILE [--every SECONDS]` does
  the same without a window, also over SSH. Existing files are never replaced.
- `glanz --json` prints one reading of everything for scripts and status bars.
- Desktop notifications when the CPU or GPU temperature, the memory use or the battery level stays beyond
  a limit for 10 seconds. Off by default; the limits are in the settings menu.

### Fixed
- <kbd>Q</kbd> froze the window instead of closing it, and the settings were not saved.

## [0.2.0] - 2026-12-12

First public release: a Rust rewrite of an earlier single-machine C++ tool ("glance"). It detects
the hardware at start-up instead of assuming one laptop, and runs on any modern distribution.

### Added
- Hardware detection at start-up. Cards, strip segments and controls appear only when present.
- GPUs: NVIDIA (NVML), AMD (amdgpu), Intel (i915, xe), generic devfreq/hwmon GPUs, several at once.
  A sleeping discrete GPU is never woken up just to be measured.
- CPUs: Intel hybrid P/E cores, AMD (k10temp, zenpower) including Zen c-cores, ARM big.LITTLE,
  CPUs without cpufreq (VMs).
- Intel NPU load.
- Battery charge limits through `charge_control_*_threshold`, `charge_types`, or IdeaPad
  conservation mode, with a privileged helper, a polkit policy, and a restore service for firmware
  that forgets the setting.
- Power profiles through power-profiles-daemon, tuned-ppd, system76-power or the ACPI platform
  profile.
- Keyboard backlight (UPower), native or Flatpak OpenRGB, all-sensors view, battery health, cycle
  count and time remaining, zram, multiple disks and filesystems, Wi-Fi signal.
- Process list sorting by CPU, RAM, GPU, GPU memory, network (TCP) or disk I/O, and ending or
  killing your own processes.
- Window sizing from the monitor: the dashboard opens fitted to the screen and the content zooms to
  fit the window. The compact strip is never wider than the screen.
- `glanz --probe` hardware report, settings menu, °F, configurable sample rate, `GLANZ_PROFILE=1`
  CPU-time report.
- Packaging: Makefile install, release tarball installer, `.deb`, `.rpm`, Arch PKGBUILD, RPM spec,
  CI on Ubuntu, Fedora, Arch and ARM64.

### Fixed (compared with glance)
- The battery charge-limit toggle did nothing. The privileged command started on mouse *press*, so
  the polkit agent could not grab the pointer and dismissed the request at once. Actions now run on
  release, wait for the click to settle, and retry once if dismissed instantly.
- Hard-coded paths (`BAT0`, `ideapad_acpi`, `coretemp`, Ubuntu fonts, `/usr/local/bin/battery-cap`)
  are replaced by detection.
- Network totals no longer double-count bridges, containers and VPN tunnels.
- The CPU core limit of 64 is removed.

[0.2.0]: https://github.com/Pranav-P-S/Glanz/releases/tag/v0.2.0
