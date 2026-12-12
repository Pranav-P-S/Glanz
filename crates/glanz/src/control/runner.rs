//! Run an external command safely: own process group, hard timeout (SIGTERM, then SIGKILL to the whole
//! group), stdin from /dev/null, small captured output, always reaped. Children still running when
//! Glanz quits are terminated by [`terminate_all`].

use std::collections::HashSet;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Exit code of the command.
    Exited(i32),
    /// Did not finish in time and was killed.
    TimedOut,
    /// Could not be started (not installed, not executable).
    NotFound,
    /// Killed by a signal (e.g. Glanz quitting).
    Killed,
}

pub struct RunResult {
    pub outcome: Outcome,
    pub stdout: String,
    pub stderr: String,
    pub elapsed: Duration,
}

impl RunResult {
    pub fn ok(&self) -> bool {
        self.outcome == Outcome::Exited(0)
    }
}

fn children() -> &'static Mutex<HashSet<i32>> {
    static C: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// `GLANZ_DRY_RUN=1` replaces every command by a short sleep (UI tests without side effects).
pub fn dry_run() -> bool {
    std::env::var_os("GLANZ_DRY_RUN").is_some()
}

pub fn run(args: &[&str], timeout: Duration) -> RunResult {
    let t0 = Instant::now();
    let fail =
        |o| RunResult { outcome: o, stdout: String::new(), stderr: String::new(), elapsed: t0.elapsed() };
    let (prog, rest): (&str, Vec<&str>) =
        if dry_run() { ("sleep", vec!["0.3"]) } else { (args[0], args[1..].to_vec()) };
    let mut cmd = Command::new(prog);
    cmd.args(&rest).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let Ok(mut child) = cmd.spawn() else { return fail(Outcome::NotFound) };
    let pid = child.id() as i32;
    children().lock().unwrap_or_else(|e| e.into_inner()).insert(pid);

    // Drain pipes on helper threads so a chatty command can never block on a full pipe.
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.take(64 * 1024).read_to_string(&mut s);
        }
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.take(64 * 1024).read_to_string(&mut s);
        }
        s
    });

    let mut term_sent = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(_) => break None,
        }
        let el = t0.elapsed();
        if el > timeout && !term_sent {
            // SAFETY: plain kill(2) on the process group we created.
            unsafe { libc::kill(-pid, libc::SIGTERM) };
            term_sent = true;
        }
        if el > timeout + Duration::from_secs(3) {
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    children().lock().unwrap_or_else(|e| e.into_inner()).remove(&pid);
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    let outcome = match status {
        _ if term_sent => Outcome::TimedOut,
        Some(st) => st.code().map_or(Outcome::Killed, Outcome::Exited),
        None => Outcome::Killed,
    };
    RunResult { outcome, stdout, stderr, elapsed: t0.elapsed() }
}

/// Whether a program is on PATH (or an absolute path that exists and is executable).
pub fn which(prog: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let is_exec =
        |p: &std::path::Path| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if prog.contains('/') {
        let p = std::path::PathBuf::from(prog);
        return is_exec(&p).then_some(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    std::env::split_paths(&path).map(|d| d.join(prog)).find(|p| is_exec(p))
}

/// On exit: stop commands that are still running.
pub fn terminate_all() {
    let kids: Vec<i32> = children().lock().map(|c| c.iter().copied().collect()).unwrap_or_default();
    for pid in kids {
        // SAFETY: kill(2) on process groups we started.
        unsafe { libc::kill(-pid, libc::SIGTERM) };
    }
}
