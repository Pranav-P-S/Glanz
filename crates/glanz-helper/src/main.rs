//! `glanz-helper`: the only part of Glanz that runs as root.
//!
//! Glanz starts it through `pkexec` (polkit action `io.github.pranav-p-s.glanz.power`). It accepts a
//! handful of commands, validates every argument against what the kernel itself advertises in sysfs, and
//! writes exactly one kind of attribute per command. It never runs other programs, never follows paths
//! given by the caller, and has no dependencies beyond the Rust standard library.
//!
//! Settings that the firmware forgets at reboot are remembered in `/etc/glanz/power.conf` and re-applied
//! by `glanz-helper restore`, which the `glanz-restore.service` unit runs at boot and after resume.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const PSU: &str = "/sys/class/power_supply";
const IDEAPAD: &str = "/sys/bus/platform/drivers/ideapad_acpi";
const PROFILE: &str = "/sys/firmware/acpi/platform_profile";
const PROFILE_CHOICES: &str = "/sys/firmware/acpi/platform_profile_choices";
const STATE_DIR: &str = "/etc/glanz";
const STATE_FILE: &str = "/etc/glanz/power.conf";

const USAGE: &str = "\
usage: glanz-helper <command> [args]

commands (must run as root, normally through pkexec):
  charge-threshold <battery> <end> [<start>]   set charge_control_end/start_threshold (percent)
  charge-type <battery> <type>                 set charge_types / charge_type (e.g. Standard, Long_Life)
  conservation <on|off>                        Lenovo IdeaPad conservation mode (legacy interface)
  platform-profile <name>                      write /sys/firmware/acpi/platform_profile
  restore                                      re-apply the charge settings saved in /etc/glanz/power.conf
  forget                                       delete the saved settings
  --version                                    print the version";

/// Exit codes understood by the Glanz UI.
mod code {
    pub const OK: u8 = 0;
    pub const USAGE: u8 = 2;
    pub const INVALID: u8 = 3;
    pub const WRITE_FAILED: u8 = 4;
    pub const NOT_ROOT: u8 = 5;
}

struct Fail(u8, String);

type Res = Result<(), Fail>;

fn invalid(msg: impl Into<String>) -> Fail {
    Fail(code::INVALID, msg.into())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return ExitCode::from(code::USAGE);
    };
    if cmd == "--version" || cmd == "-V" {
        println!("glanz-helper {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if cmd == "--help" || cmd == "-h" {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if !is_root() {
        eprintln!("glanz-helper must run as root (use pkexec)");
        return ExitCode::from(code::NOT_ROOT);
    }
    let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let result = match (cmd, rest.as_slice()) {
        ("charge-threshold", [bat, end]) => charge_threshold(bat, end, None, true),
        ("charge-threshold", [bat, end, start]) => charge_threshold(bat, end, Some(start), true),
        ("charge-type", [bat, ty]) => charge_type(bat, ty, true),
        ("conservation", [v]) => conservation(v, true),
        ("platform-profile", [name]) => platform_profile(name),
        ("restore", []) => restore(),
        ("forget", []) => forget(),
        _ => Err(Fail(code::USAGE, USAGE.to_string())),
    };
    match result {
        Ok(()) => ExitCode::from(code::OK),
        Err(Fail(c, msg)) => {
            eprintln!("glanz-helper: {msg}");
            ExitCode::from(c)
        }
    }
}

/// Effective UID from /proc (keeps the helper free of libc bindings).
fn is_root() -> bool {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("Uid:"))
                .and_then(|l| l.split_whitespace().nth(1).map(|e| e == "0"))
        })
        .unwrap_or(false)
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// sysfs attributes must be written in one write() call, without O_CREAT/O_TRUNC.
fn write_attr(path: &Path, value: &str) -> Res {
    let mut f = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| Fail(code::WRITE_FAILED, format!("open {}: {e}", path.display())))?;
    f.write_all(value.as_bytes()).map_err(|e| {
        Fail(code::WRITE_FAILED, format!("the kernel rejected {value:?} for {}: {e}", path.display()))
    })
}

/// `Fast Standard [Long_Life]` -> (["Fast", "Standard", "Long_Life"], Some("Long_Life"))
fn parse_choices(s: &str) -> (Vec<String>, Option<String>) {
    let mut all = Vec::new();
    let mut sel = None;
    for w in s.split_whitespace() {
        let clean = w.trim_matches(|c| c == '[' || c == ']').to_string();
        if w.starts_with('[') {
            sel = Some(clean.clone());
        }
        all.push(clean);
    }
    (all, sel)
}

/// A battery name as the kernel shows it under /sys/class/power_supply, and nothing else.
fn battery_dir(name: &str) -> Result<PathBuf, Fail> {
    let ok_chars = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'));
    if name.is_empty() || name.len() > 48 || !ok_chars || name.starts_with('.') {
        return Err(invalid(format!("invalid battery name {name:?}")));
    }
    let dir = Path::new(PSU).join(name);
    if read(&dir.join("type")).as_deref() != Some("Battery") {
        return Err(invalid(format!("{name} is not a battery")));
    }
    Ok(dir)
}

fn percent(s: &str, min: u8) -> Result<u8, Fail> {
    match s.parse::<u8>() {
        Ok(v) if (min..=100).contains(&v) => Ok(v),
        _ => Err(invalid(format!("{s:?} is not a percentage between {min} and 100"))),
    }
}

fn charge_threshold(bat: &str, end: &str, start: Option<&&str>, save: bool) -> Res {
    let dir = battery_dir(bat)?;
    let end_v = percent(end, 1)?;
    let end_p = dir.join("charge_control_end_threshold");
    if !end_p.exists() {
        return Err(invalid(format!("{bat} has no charge_control_end_threshold")));
    }
    let start_p = dir.join("charge_control_start_threshold");
    let start_v = match start {
        Some(s) => {
            let v = percent(s, 0)?;
            if v >= end_v {
                return Err(invalid("the start threshold must be below the end threshold"));
            }
            if !start_p.exists() {
                return Err(invalid(format!("{bat} has no charge_control_start_threshold")));
            }
            Some(v)
        }
        None => None,
    };
    // Drivers such as thinkpad_acpi reject start >= end at every step, so order the two writes.
    let cur_end = read(&end_p).and_then(|s| s.parse::<u8>().ok()).unwrap_or(100);
    match start_v {
        Some(sv) if sv >= cur_end => {
            write_attr(&end_p, &end_v.to_string())?;
            write_attr(&start_p, &sv.to_string())?;
        }
        Some(sv) => {
            write_attr(&start_p, &sv.to_string())?;
            write_attr(&end_p, &end_v.to_string())?;
        }
        None => write_attr(&end_p, &end_v.to_string())?,
    }
    if save {
        let line = match start_v {
            Some(sv) => format!("charge-threshold {bat} {end_v} {sv}"),
            None => format!("charge-threshold {bat} {end_v}"),
        };
        remember(&format!("charge-threshold {bat}"), &line);
    }
    Ok(())
}

fn charge_type(bat: &str, ty: &str, save: bool) -> Res {
    let dir = battery_dir(bat)?;
    // charge_types (kernel 6.14+) lists every choice; older charge_type shows only the current one.
    let path = ["charge_types", "charge_type"]
        .iter()
        .map(|a| dir.join(a))
        .find(|p| p.exists())
        .ok_or_else(|| invalid(format!("{bat} has no charge_types attribute")))?;
    let (choices, _) = parse_choices(&read(&path).unwrap_or_default());
    let known = ["Trickle", "Fast", "Standard", "Adaptive", "Custom", "Long_Life", "Bypass"];
    let allowed =
        if path.ends_with("charge_types") { choices.iter().any(|c| c == ty) } else { known.contains(&ty) };
    if !allowed {
        return Err(invalid(format!("{ty:?} is not offered by {} ({})", path.display(), choices.join(", "))));
    }
    write_attr(&path, ty)?;
    if save {
        remember(&format!("charge-type {bat}"), &format!("charge-type {bat} {ty}"));
    }
    Ok(())
}

fn ideapad_conservation_path() -> Option<PathBuf> {
    fs::read_dir(IDEAPAD).ok()?.flatten().map(|e| e.path().join("conservation_mode")).find(|p| p.exists())
}

fn conservation(v: &str, save: bool) -> Res {
    let val = match v {
        "on" | "1" => "1",
        "off" | "0" => "0",
        _ => return Err(invalid("conservation takes on or off")),
    };
    let path =
        ideapad_conservation_path().ok_or_else(|| invalid("no ideapad_acpi conservation_mode found"))?;
    write_attr(&path, val)?;
    if save {
        remember("conservation", &format!("conservation {}", if val == "1" { "on" } else { "off" }));
    }
    Ok(())
}

fn platform_profile(name: &str) -> Res {
    let (choices, _) = parse_choices(&read(Path::new(PROFILE_CHOICES)).unwrap_or_default());
    if !choices.iter().any(|c| c == name) {
        return Err(invalid(format!(
            "{name:?} is not one of the platform profiles ({})",
            choices.join(", ")
        )));
    }
    write_attr(Path::new(PROFILE), name)
}

// ---- persistence ---------------------------------------------------------------------------------

fn saved_lines() -> Vec<String> {
    fs::read_to_string(STATE_FILE)
        .map(|s| {
            s.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).map(str::to_string).collect()
        })
        .unwrap_or_default()
}

/// Replace the saved line whose first words are `key` (or add it). Failures are not fatal: the
/// setting itself has been applied, it just will not survive a reboot.
fn remember(key: &str, line: &str) {
    let mut lines: Vec<String> =
        saved_lines().into_iter().filter(|l| !(l == key || l.starts_with(&format!("{key} ")))).collect();
    lines.push(line.to_string());
    let body = format!(
        "# Written by glanz-helper. Re-applied at boot and after resume by glanz-restore.service.\n\
         # Remove this file (or run `pkexec glanz-helper forget`) to stop re-applying.\n{}\n",
        lines.join("\n")
    );
    let tmp = format!("{STATE_FILE}.tmp");
    let ok = fs::create_dir_all(STATE_DIR).is_ok()
        && fs::write(&tmp, body).is_ok()
        && fs::rename(&tmp, STATE_FILE).is_ok();
    if !ok {
        eprintln!("glanz-helper: applied, but could not save {STATE_FILE}");
    }
}

fn restore() -> Res {
    for line in saved_lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let r = match w.as_slice() {
            ["charge-threshold", bat, end] => charge_threshold(bat, end, None, false),
            ["charge-threshold", bat, end, start] => charge_threshold(bat, end, Some(start), false),
            ["charge-type", bat, ty] => charge_type(bat, ty, false),
            ["conservation", v] => conservation(v, false),
            _ => Err(invalid(format!("ignoring unknown line {line:?}"))),
        };
        if let Err(Fail(_, msg)) = r {
            eprintln!("glanz-helper restore: {msg}");
        }
    }
    Ok(())
}

fn forget() -> Res {
    match fs::remove_file(STATE_FILE) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Fail(code::WRITE_FAILED, format!("remove {STATE_FILE}: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_parse() {
        let (all, sel) = parse_choices("Fast Standard [Long_Life]");
        assert_eq!(all, ["Fast", "Standard", "Long_Life"]);
        assert_eq!(sel.as_deref(), Some("Long_Life"));
        let (all, sel) = parse_choices("low-power [balanced] performance");
        assert_eq!(all.len(), 3);
        assert_eq!(sel.as_deref(), Some("balanced"));
    }

    #[test]
    fn battery_names_are_validated() {
        for bad in ["", "..", "../BAT0", "BAT0/../x", "a b", ".hidden"] {
            assert!(battery_dir(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn percent_range() {
        assert!(percent("80", 1).is_ok());
        assert!(percent("0", 1).is_err());
        assert!(percent("101", 1).is_err());
        assert!(percent("-5", 0).is_err());
        assert!(percent("8O", 0).is_err());
    }
}
