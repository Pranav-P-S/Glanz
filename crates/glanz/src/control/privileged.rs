//! Root-only changes (battery charge limits, ACPI platform profile) go through `pkexec glanz-helper`.
//!
//! When the helper is not installed (e.g. running straight from `cargo run`), the same validated write
//! is done with `pkexec sh -c 'printf %s "$1" > "$2"'`: it works on any distribution with polkit, but
//! asks for the password every time and does not persist across reboots.
//!
//! Why the short delay before pkexec: a polkit agent (GNOME Shell, KDE, lxpolkit...) needs to grab the
//! pointer and keyboard to show its dialog. Starting pkexec while a mouse button is still held down over
//! our window makes that grab fail under X11 and the agent answers "Request dismissed" at once. Clicks
//! are handled on release, and we additionally retry once if the request is dismissed instantly.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::runner::{self, Outcome};

pub const POLICY_FILE: &str = "io.github.pranav-p-s.glanz.policy";

const HELPER_PATHS: [&str; 4] = [
    "/usr/libexec/glanz/glanz-helper",
    "/usr/lib/glanz/glanz-helper",
    "/usr/local/libexec/glanz/glanz-helper",
    "/usr/local/lib/glanz/glanz-helper",
];

/// The installed helper, if it is owned by root (pkexec would refuse anything else anyway).
pub fn helper_path() -> Option<&'static str> {
    use std::os::unix::fs::MetadataExt;
    HELPER_PATHS.into_iter().find(|p| Path::new(p).metadata().is_ok_and(|m| m.uid() == 0 && m.is_file()))
}

pub fn policy_installed() -> bool {
    ["/usr/share/polkit-1/actions", "/usr/local/share/polkit-1/actions"]
        .iter()
        .any(|d| Path::new(d).join(POLICY_FILE).exists())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Threshold { battery: String, end: u8, start: Option<u8> },
    ChargeType { battery: String, ty: String },
    Conservation(bool),
    PlatformProfile(String),
}

impl Request {
    fn helper_args(&self) -> Vec<String> {
        match self {
            Request::Threshold { battery, end, start } => {
                let mut v = vec!["charge-threshold".into(), battery.clone(), end.to_string()];
                if let Some(s) = start {
                    v.push(s.to_string());
                }
                v
            }
            Request::ChargeType { battery, ty } => vec!["charge-type".into(), battery.clone(), ty.clone()],
            Request::Conservation(on) => vec!["conservation".into(), if *on { "on" } else { "off" }.into()],
            Request::PlatformProfile(p) => vec!["platform-profile".into(), p.clone()],
        }
    }

    /// The same change as plain sysfs writes, in a safe order (fallback without the helper).
    fn writes(&self) -> Vec<(PathBuf, String)> {
        let psu = |b: &str, a: &str| PathBuf::from("/sys/class/power_supply").join(b).join(a);
        match self {
            Request::Threshold { battery, end, start } => {
                let end_w = (psu(battery, "charge_control_end_threshold"), end.to_string());
                match start {
                    Some(s) => {
                        let cur_end: u8 = crate::platform::sysfs::read_num(&end_w.0).unwrap_or(100);
                        let start_w = (psu(battery, "charge_control_start_threshold"), s.to_string());
                        if *s >= cur_end { vec![end_w, start_w] } else { vec![start_w, end_w] }
                    }
                    None => vec![end_w],
                }
            }
            Request::ChargeType { battery, ty } => vec![(psu(battery, "charge_types"), ty.clone())],
            Request::Conservation(on) => {
                crate::platform::sysfs::list("/sys/bus/platform/drivers/ideapad_acpi")
                    .into_iter()
                    .map(|d| d.join("conservation_mode"))
                    .find(|p| p.exists())
                    .map(|p| vec![(p, if *on { "1" } else { "0" }.to_string())])
                    .unwrap_or_default()
            }
            Request::PlatformProfile(p) => {
                vec![(PathBuf::from("/sys/firmware/acpi/platform_profile"), p.clone())]
            }
        }
    }

    /// Values come from sysfs choice lists or are numbers, but never pass anything odd to a root shell.
    fn safe(&self) -> bool {
        let ok = |s: &str| {
            !s.is_empty()
                && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
        };
        match self {
            Request::Threshold { battery, end, start } => {
                ok(battery) && *end <= 100 && start.is_none_or(|s| s < *end)
            }
            Request::ChargeType { battery, ty } => ok(battery) && ok(ty),
            Request::Conservation(_) => true,
            Request::PlatformProfile(p) => ok(p),
        }
    }
}

fn explain(r: &runner::RunResult, via_helper: bool) -> String {
    let detail = r.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    match r.outcome {
        Outcome::Exited(126) => "Authentication was cancelled".into(),
        Outcome::Exited(127) => "Not authorized (wrong password, or no polkit agent is running)".into(),
        Outcome::Exited(3) if via_helper => {
            format!("Refused: {}", detail.trim_start_matches("glanz-helper: "))
        }
        Outcome::Exited(4) if via_helper => {
            format!("The kernel rejected it: {}", detail.trim_start_matches("glanz-helper: "))
        }
        Outcome::Exited(c) => format!(
            "Failed (exit {c}){}",
            if detail.is_empty() { String::new() } else { format!(": {detail}") }
        ),
        Outcome::TimedOut => "No answer to the password dialog within 2 minutes".into(),
        Outcome::NotFound => "pkexec is not installed (install polkit)".into(),
        Outcome::Killed => "Cancelled".into(),
    }
}

/// `sh -c 'printf %s "$1" > "$2" && ...' glanz value1 path1 ...`: values and paths are passed as
/// arguments, never spliced into the script, so nothing in them is interpreted by the shell.
fn shell_writes(sh: &str, writes: &[(PathBuf, String)]) -> Vec<String> {
    let script = (0..writes.len())
        .map(|k| format!("printf %s \"${}\" > \"${}\"", 2 * k + 1, 2 * k + 2))
        .collect::<Vec<_>>()
        .join(" && ");
    let mut v = vec![sh.to_string(), "-c".into(), script, "glanz".into()];
    for (path, value) in writes {
        v.push(value.clone());
        v.push(path.to_string_lossy().into_owned());
    }
    v
}

/// Apply a privileged change. Blocks until the user answers the polkit dialog (call from a worker).
pub fn apply(req: &Request) -> Result<(), String> {
    if !req.safe() {
        return Err("Refused an unexpected value".into());
    }
    let Some(pkexec) = runner::which("pkexec") else {
        return Err("pkexec is not installed (install polkit / policykit-1)".into());
    };
    let pkexec = pkexec.to_string_lossy().into_owned();
    let (argv, via_helper): (Vec<String>, bool) = match helper_path() {
        Some(h) => {
            let mut v = vec![pkexec, h.to_string()];
            v.extend(req.helper_args());
            (v, true)
        }
        None => {
            let writes = req.writes();
            if writes.is_empty() {
                return Err("Not supported on this machine".into());
            }
            let sh =
                runner::which("sh").map(|p| p.to_string_lossy().into_owned()).unwrap_or("/bin/sh".into());
            let mut v = vec![pkexec];
            v.extend(shell_writes(&sh, &writes));
            (v, false)
        }
    };
    let args: Vec<&str> = argv.iter().map(String::as_str).collect();
    std::thread::sleep(Duration::from_millis(250));
    let mut r = runner::run(&args, Duration::from_secs(120));
    // Dismissed within a second: the agent could not show its dialog (pointer grab race). Retry once.
    if r.outcome == Outcome::Exited(126) && r.elapsed < Duration::from_millis(1500) {
        std::thread::sleep(Duration::from_millis(700));
        r = runner::run(&args, Duration::from_secs(120));
        if r.outcome == Outcome::Exited(126) && r.elapsed < Duration::from_millis(1500) {
            return Err(
                "The password dialog could not open: is a polkit authentication agent running?".into()
            );
        }
    }
    if r.ok() { Ok(()) } else { Err(explain(&r, via_helper)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_fallback_writes_in_order_and_literally() {
        let dir = std::env::temp_dir().join(format!("glanz-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("start"), dir.join("end"));
        // a value with shell metacharacters must arrive verbatim
        let writes = vec![(a.clone(), "75".to_string()), (b.clone(), "$(echo pwned); 80".to_string())];
        let argv = shell_writes("/bin/sh", &writes);
        let args: Vec<&str> = argv.iter().map(String::as_str).collect();
        let r = runner::run(&args, Duration::from_secs(5));
        assert!(r.ok(), "{:?} {}", r.outcome, r.stderr);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "75");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "$(echo pwned); 80");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unsafe_values_are_refused() {
        assert!(!Request::ChargeType { battery: "BAT0".into(), ty: "x; rm -rf /".into() }.safe());
        assert!(!Request::Threshold { battery: "../x".into(), end: 80, start: None }.safe());
        assert!(!Request::Threshold { battery: "BAT0".into(), end: 80, start: Some(90) }.safe());
        assert!(Request::Threshold { battery: "BAT0".into(), end: 80, start: Some(75) }.safe());
        assert!(Request::PlatformProfile("balanced".into()).safe());
    }

    #[test]
    fn helper_args() {
        let r = Request::Threshold { battery: "BAT1".into(), end: 80, start: Some(75) };
        assert_eq!(r.helper_args(), ["charge-threshold", "BAT1", "80", "75"]);
        assert_eq!(Request::Conservation(true).helper_args(), ["conservation", "on"]);
    }
}
