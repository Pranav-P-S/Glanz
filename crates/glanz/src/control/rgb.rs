//! RGB lighting on/off through the OpenRGB command line (native package or the Flathub flatpak).
//! Colours and effects are designed in OpenRGB itself; "on" loads a saved profile when one exists.

use std::path::PathBuf;
use std::time::Duration;

use super::runner;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    Native(PathBuf),
    Flatpak,
}

const FLATPAK_ID: &str = "org.openrgb.OpenRGB";

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn detect() -> Option<Install> {
    if let Some(p) = runner::which("openrgb") {
        return Some(Install::Native(p));
    }
    let user = home().join(".local/share/flatpak/app").join(FLATPAK_ID);
    let system = PathBuf::from("/var/lib/flatpak/app").join(FLATPAK_ID);
    (user.exists() || system.exists()).then_some(Install::Flatpak)
}

pub fn profile_exists(install: &Install, name: &str) -> bool {
    let cfg = match install {
        Install::Native(_) => std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"))
            .join("OpenRGB"),
        Install::Flatpak => home().join(".var/app").join(FLATPAK_ID).join("config/OpenRGB"),
    };
    // OpenRGB 1.0 keeps profiles in a subfolder, 0.9 next to the config
    [cfg.join("profiles"), cfg].iter().any(|d| d.join(format!("{name}.orp")).exists())
}

fn base_cmd(install: &Install) -> Vec<String> {
    match install {
        Install::Native(p) => vec![p.to_string_lossy().into_owned()],
        // No session/a11y bus and no document portal: the one-shot CLI needs none of them.
        Install::Flatpak => [
            "flatpak",
            "run",
            "--die-with-parent",
            "--no-session-bus",
            "--no-a11y-bus",
            "--no-documents-portal",
            "--command=openrgb",
            FLATPAK_ID,
        ]
        .map(String::from)
        .to_vec(),
    }
}

/// Returns a message for the UI.
pub fn switch(install: &Install, on: bool, profile: &str, device: &str) -> Result<String, String> {
    let mut args = base_cmd(install);
    args.push("--noautoconnect".into());
    let used_profile = on && profile_exists(install, profile);
    if !on {
        args.extend(["-d", device, "-m", "Static", "-c", "000000"].map(String::from));
    } else if used_profile {
        args.extend(["-p".to_string(), profile.to_string()]);
    } else {
        args.extend(["-d", device, "-m", "Rainbow Wave"].map(String::from));
    }
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    // Only clean up flatpak's session helper if this switch is what started it.
    let helper_was_running = install == &Install::Flatpak
        && runner::run(
            &["systemctl", "--user", "is-active", "--quiet", "flatpak-session-helper.service"],
            Duration::from_secs(10),
        )
        .ok();
    let r = runner::run(&argv, Duration::from_secs(30));
    if install == &Install::Flatpak && !helper_was_running {
        stop_flatpak_helper_later();
    }
    match r.outcome {
        runner::Outcome::Exited(0) => Ok(if !on {
            "RGB off".into()
        } else if used_profile {
            format!("RGB on (profile {profile})")
        } else {
            "RGB on (Rainbow Wave)".into()
        }),
        runner::Outcome::Exited(c) => Err(format!("OpenRGB failed (exit {c})")),
        runner::Outcome::TimedOut => Err("OpenRGB did not finish within 30 s".into()),
        _ => Err("OpenRGB could not be started".into()),
    }
}

/// `flatpak run` starts flatpak-session-helper; stop it again a little later if no flatpak app runs,
/// so an RGB switch leaves nothing behind.
fn stop_flatpak_helper_later() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static GEN: AtomicU64 = AtomicU64::new(0);
    let generation = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(15));
        if GEN.load(Ordering::SeqCst) != generation || runner::dry_run() {
            return; // a newer switch owns the clean-up
        }
        let ps = runner::run(&["flatpak", "ps", "--columns=instance"], Duration::from_secs(10));
        if ps.ok() && ps.stdout.trim().is_empty() {
            runner::run(
                &["systemctl", "--user", "stop", "flatpak-session-helper.service"],
                Duration::from_secs(15),
            );
        }
    });
}
