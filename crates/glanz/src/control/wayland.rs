//! Stale Wayland sockets: logging out of Wayland and back into X11 quickly (or while a background job
//! keeps the user manager alive) can leave `$XDG_RUNTIME_DIR/wayland-0` behind. Snap apps such as
//! Firefox then pick Wayland and fail with "cannot open display".
//!
//! A socket is only removed if (a) no compositor holds its `.lock` (the test libwayland-server itself
//! uses) and (b) connecting to it is refused. A live compositor fails both tests, so it is never touched.

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        // SAFETY: getuid has no preconditions.
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })))
}

/// Returns the names removed.
pub fn clean_stale_sockets() -> Vec<String> {
    let dir = runtime_dir();
    let own = std::env::var("WAYLAND_DISPLAY").ok().filter(|w| !w.is_empty() && !w.starts_with('/'));
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut removed = Vec::new();
    let Ok(rd) = fs::read_dir(&dir) else { return removed };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("wayland-") || name.contains('.') || Some(&name) == own.as_ref() {
            continue;
        }
        let sock = dir.join(&name);
        let lock = dir.join(format!("{name}.lock"));
        let Ok(md) = fs::symlink_metadata(&sock) else { continue };
        if !md.file_type().is_socket() || md.uid() != uid {
            continue;
        }
        let mut lock_held = false;
        let have_lock = lock.exists();
        if let Ok(f) = fs::File::open(&lock) {
            // SAFETY: flock on a file descriptor we own.
            let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if r != 0 {
                lock_held = std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK);
            } else {
                unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
            }
        }
        if lock_held {
            continue;
        }
        let refused =
            matches!(UnixStream::connect(&sock), Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused);
        if !refused {
            continue;
        }
        if fs::remove_file(&sock).is_ok() {
            if have_lock {
                let _ = fs::remove_file(&lock);
            }
            removed.push(name);
        }
    }
    removed
}

const UNIT: &str = "glanz-wayland-cleanup.service";

/// Install / remove a systemd user unit that cleans stale sockets at every graphical login, before
/// the shell and snap apps start.
pub fn login_hook(install: bool) -> anyhow::Result<String> {
    use anyhow::Context;
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    let dir = cfg.join("systemd/user");
    let unit = dir.join(UNIT);
    let systemctl = |args: &[&str]| std::process::Command::new("systemctl").arg("--user").args(args).status();
    if !install {
        let _ = systemctl(&["disable", "--quiet", UNIT]);
        let _ = fs::remove_file(&unit);
        let _ = systemctl(&["daemon-reload"]);
        return Ok("login hook removed".into());
    }
    let exe = std::env::current_exe().context("cannot find the glanz executable")?;
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    fs::write(
        &unit,
        format!(
            "# Written by `glanz --install-login-hook` (remove with `glanz --remove-login-hook`)\n\
             [Unit]\nDescription=Glanz: remove stale Wayland sockets left by an earlier login\n\
             Before=graphical-session-pre.target\nPartOf=graphical-session-pre.target\n\n\
             [Service]\nType=oneshot\nExecStart={} --clean-stale-wayland\nTimeoutStartSec=10\n\n\
             [Install]\nWantedBy=graphical-session-pre.target\n",
            exe.display()
        ),
    )
    .with_context(|| format!("write {}", unit.display()))?;
    let ok = systemctl(&["daemon-reload"]).is_ok_and(|s| s.success())
        && systemctl(&["enable", "--quiet", UNIT]).is_ok_and(|s| s.success());
    anyhow::ensure!(ok, "wrote {} but `systemctl --user enable` failed", unit.display());
    Ok(format!("login hook installed: {}", unit.display()))
}
