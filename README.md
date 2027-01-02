<div align="center">

<img src="data/icons/hicolor/scalable/apps/io.github.Pranav_P_S.Glanz.svg" width="104" alt="Glanz icon">

# Glanz

**A fast, good-looking hardware monitor for Linux that adapts to the machine it runs on.**

CPU · GPU · NPU · memory · storage · network · sensors · battery,<br>
plus battery charge limits, power profiles and lighting controls, on any distribution.

[![CI](https://github.com/Pranav-P-S/Glanz/actions/workflows/ci.yml/badge.svg)](https://github.com/Pranav-P-S/Glanz/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Pranav-P-S/Glanz?sort=semver&color=2ea043)](https://github.com/Pranav-P-S/Glanz/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Pranav-P-S/Glanz/total?color=0969da)](https://github.com/Pranav-P-S/Glanz/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange.svg)](https://www.rust-lang.org)
![Linux x86_64 | ARM64](https://img.shields.io/badge/platform-Linux%20x86__64%20%7C%20ARM64-lightgrey)

[**Install**](#install) · [Features](#features) · [Usage](#usage) · [Hardware support](docs/HARDWARE.md) · [Changelog](CHANGELOG.md)

<br>

<img src="docs/images/dashboard.png" alt="The Glanz dashboard: CPU, GPU, memory, iGPU and NPU, storage, thermals, network and processes" width="100%">

<sub>The dashboard on a hybrid laptop during a Rust build: Intel P/E cores, a sleeping NVIDIA GPU, an Intel iGPU and NPU.</sub>

<img src="docs/images/strip.png" alt="The Glanz compact strip" width="100%">

<sub>Press <kbd>C</kbd> for the compact strip, a slim always-on-top bar.</sub>

</div>

## Why Glanz

- **It adapts to your machine.** At start-up Glanz probes procfs, sysfs, NVML and D-Bus and shows
  only the cards, chips and controls the machine actually has. Scales come from the hardware: maximum
  clocks, critical temperatures, fan maximums, GPU power caps, and which charge limits the firmware
  accepts. Nothing is hard-coded to one laptop, desktop or GPU vendor.
- **It never wakes a sleeping GPU.** On hybrid laptops it checks the discrete GPU's power state
  first, and only queries NVIDIA or AMD while the GPU is already awake. Then it backs off so the GPU
  can power down again. Tools that poll the GPU constantly keep it awake and cost battery life.
- **Smooth, and light on resources.** Graphs scroll at your display's refresh rate while you
  interact, then drop to a low rate in the background. Nothing is drawn while minimised. Typical
  cost while visible: about 5% of one CPU core and 100 MB of RAM (60 fps, Intel Core Ultra 9).
- **It does things too, not only watch.** It sets battery charge limits (one password prompt,
  through polkit), switches power profiles, toggles keyboard and RGB lighting, and ends runaway
  processes.
- **Two layouts.** A full dashboard, or a slim strip that stays on top while you work.
- **One self-contained binary.** Written in Rust. OpenGL, X11/Wayland and NVML are loaded at run
  time, so the release build runs on any distribution with glibc 2.35 or newer: Ubuntu 22.04+,
  Debian 12+, Fedora, Arch, openSUSE Tumbleweed and their derivatives.

## Features

| Area | What you get |
|---|---|
| **CPU** | Intel, AMD and ARM. Hybrid layouts (Intel P/E cores, ARM big.LITTLE, AMD Zen c-cores) shown as separate groups. Per-core load, clocks and temperature (coretemp, k10temp, zenpower, SoC thermal zones). Package power when RAPL is readable. |
| **GPU** | **NVIDIA** (proprietary driver, via NVML): utilisation, VRAM, power and cap, clocks, P-state, video encoder/decoder, per-process use. **AMD** (amdgpu): utilisation, VRAM/GTT, power, clocks, temperature, fan. **Intel** (i915 and xe): activity, clocks, throttling. **Others** (Mali, Adreno, Apple, VideoCore, nouveau): clocks and temperature where the driver exposes them. Several GPUs at once. |
| **NPU** | Intel NPU (intel_vpu) with live load. AMD XDNA and other accelerators are listed. |
| **Memory** | RAM, cache, swap, zram compression. |
| **Storage** | NVMe, SATA SSD/HDD, eMMC/SD, virtio: throughput, busy %, temperature, space per filesystem (btrfs subvolumes counted once). |
| **Network** | Physical interfaces only, so bridges, containers and VPN tunnels are not double-counted. Wi-Fi signal and link speed. |
| **Sensors** | Every hwmon temperature and fan: Super I/O chips on desktops; ThinkPad, Dell, ASUS and Lenovo EC fans on laptops. |
| **Battery** | Several batteries, time left, health, cycle count, charge/discharge power. |
| **Charge limit** | `charge_control_end/start_threshold` (ThinkPad, ASUS, Dell, Huawei, LG, Toshiba, Samsung Galaxy Book, System76, MSI, Framework, Apple Silicon), `charge_types` (Lenovo Long Life, Dell Adaptive/Custom), and IdeaPad/Legion `conservation_mode`. |
| **Power profile** | power-profiles-daemon, tuned-ppd (Fedora), system76-power (Pop!_OS), or the ACPI platform profile. |
| **Statistics** | Minimum, average and maximum of every reading, and recording to a CSV file. |
| **Alerts** | Optional desktop notifications when a CPU or GPU temperature, the memory use or the battery level stays beyond your limit for 10 seconds. Off by default. |
| **Scripting** | `glanz --json` for one reading of everything, `glanz --log` to record without a window. |
| **Processes** | Top processes sorted by **CPU, RAM, GPU, GPU memory, network or disk I/O**. Click a process to end or kill it. |
| **Extras** | Keyboard backlight (UPower), RGB on/off (OpenRGB, native or Flatpak), next-login X11/Wayland switch (GDM/LightDM), °C/°F, OLED pixel shift. |

Run `glanz --probe` to see exactly what Glanz detects on your machine.

## Install

### Prebuilt packages

Download from the [**latest release**](https://github.com/Pranav-P-S/Glanz/releases/latest). Packages
are built for `x86_64` and `aarch64` and include the app, the desktop entry, the charge-limit helper
and its polkit policy.

| Distribution | Install |
|---|---|
| **Debian, Ubuntu, Mint, Pop!_OS** | `sudo apt install ./glanz_*.deb` |
| **Fedora, RHEL, openSUSE** | `sudo dnf install ./glanz-*.rpm` (openSUSE: `sudo zypper install ./glanz-*.rpm`) |
| **Any other distribution** | `tar xf glanz-*-linux.tar.gz && cd glanz-*-linux && sudo ./install.sh` |
| **Arch, Manjaro, EndeavourOS** | `cd packaging/arch && makepkg -si` from a clone of this repository |

Every file in a release has a matching `.sha256` checksum. The tarball installs to `/usr/local`, and
`sudo ./install.sh --uninstall` removes it again.

At run time Glanz needs OpenGL 3.3 and polkit. NVIDIA statistics need the proprietary driver, which
ships `libnvidia-ml.so.1`.

### From source

You need Rust 1.95 or newer ([rustup](https://rustup.rs)) and a C toolchain
(`build-essential` / `gcc` / `base-devel`).

```sh
git clone https://github.com/Pranav-P-S/Glanz.git
cd Glanz
make                 # cargo build --release
sudo make install    # installs to /usr/local; `sudo make uninstall` removes it
```

Use `PREFIX=/usr` for a system-wide install, and `LIBEXECDIR=/usr/lib` on Arch. `make deb` and
`make rpm` build packages (they need `cargo-deb` and `cargo-generate-rpm`).

## Usage

Start **Glanz** from your application menu, or run `glanz`.

| Key | Action |
|---|---|
| <kbd>C</kbd> | Switch between the dashboard and the compact strip (or double-click the strip) |
| <kbd>S</kbd> | Statistics, and recording to a CSV file |
| <kbd>P</kbd> | Keep the window on top |
| <kbd>F</kbd> | Cycle the background frame rate (15 / 30 / 60 fps) |
| <kbd>Ctrl</kbd> + <kbd>+</kbd> / <kbd>−</kbd> / <kbd>0</kbd> | Zoom in / out / reset |
| <kbd>H</kbd> or <kbd>?</kbd> | Help |
| <kbd>Q</kbd> | Quit |

Click the chips in the header to change the battery charge limit, power profile, keyboard backlight,
RGB lighting or next-login session. Use the **sort** dropdown on the Processes card to rank processes
by CPU, RAM, GPU, GPU memory, network or disk.

```text
glanz [--compact] [--x11] [--fps N] [--stats] [--probe]
      [--json] [--log FILE [--every SECONDS]]
      [--clean-stale-wayland] [--install-login-hook | --remove-login-hook]
```

Settings live in `~/.config/glanz/config.toml`. The gear menu covers most of them.

### Record and script

`--json` and `--log` need no display, so they also work over SSH and in scripts:

```sh
glanz --json | jq .cpu.temperature_c         # one value for a status bar
glanz --log load.csv --every 5               # a row every 5 seconds until Ctrl+C
glanz --log - | cut -d, -f1,2                # CSV on standard output
```

Each row holds the readings of that moment, with empty fields for a device that sleeps. Sizes are GiB,
rates MiB/s and temperatures °C. Recordings from the statistics menu go to `~/.local/share/glanz`, and
Glanz never replaces an existing file. Process names appear in the JSON output but not in the CSV files.

<details>
<summary><b>Where the per-process GPU, network and disk numbers come from</b></summary>

GPU use comes from NVML for NVIDIA and from DRM `fdinfo` for AMD and Intel. Network is per-process
TCP traffic from `sock_diag` (the same source as `ss`). Disk is `/proc/<pid>/io`. Linux only lets a
normal user inspect their own processes this way, so these three sorts cover your own processes.
UDP traffic (for example QUIC) is not included.

</details>

## Battery charge limits and security

Glanz itself never runs as root. Changing a charge limit or the ACPI platform profile goes through
**`glanz-helper`**, a small, dependency-free program that polkit runs as root through `pkexec`. It
accepts only a handful of commands, and checks every value against what the kernel advertises in
sysfs. You enter your password once; polkit then remembers it for a few minutes (`auth_admin_keep`).

Some firmware forgets the limit at reboot. For those machines the helper saves the setting in
`/etc/glanz/power.conf`, and `glanz-restore.service` re-applies it at boot and after resume.

Power profiles (power-profiles-daemon, tuned-ppd, system76-power) and the keyboard backlight (UPower)
need no password. To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Troubleshooting

<details>
<summary><b>The GPU card says "asleep"</b></summary>

That's intended. The discrete GPU is powered down, and Glanz won't wake it just to read zeros. Live
statistics appear as soon as an application uses the GPU.
</details>

<details>
<summary><b>The window doesn't stay on top, or forgets its position, on Wayland</b></summary>

Wayland doesn't let applications position their own windows or keep them on top, and GNOME ignores
those requests. Start Glanz with `--x11`, or turn on "use X11 / XWayland" in settings. On KDE Plasma
a window rule works too.
</details>

<details>
<summary><b>No battery menu, or the charge limit doesn't stick</b></summary>

Run `glanz --probe`. Under "Battery" it shows which charge-control interface the kernel exposes, if
any, and whether the helper and polkit policy are installed. If your laptop's vendor driver isn't
covered, please open a
<a href="https://github.com/Pranav-P-S/Glanz/issues/new?template=hardware_support.yml">hardware support issue</a>
with that output.
</details>

<details>
<summary><b>Something on my machine is missing or wrong</b></summary>

Open a
<a href="https://github.com/Pranav-P-S/Glanz/issues/new?template=hardware_support.yml">hardware support issue</a>
with the output of `glanz --probe`. <a href="docs/HARDWARE.md">docs/HARDWARE.md</a> lists where every
reading comes from.
</details>

## Contributing

Bug reports, hardware reports and pull requests are welcome. Reports from machines that aren't
covered yet help the most. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

```sh
make test     # unit tests
make lint     # rustfmt + clippy -D warnings
make probe    # hardware report
GLANZ_DRY_RUN=1 cargo run            # external commands become no-ops (safe UI testing)
GLANZ_PROFILE=1 cargo run --release  # CPU time per data source and per frame
```

## License

[MIT](LICENSE) © 2026 Pranav P S. Icons by [Phosphor](https://phosphoricons.com) (MIT), via
egui-phosphor. Built with [egui](https://github.com/emilk/egui).
