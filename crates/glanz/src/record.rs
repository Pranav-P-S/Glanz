//! Writes readings to a CSV file, one row at a time: in the background while the window is open, or from
//! the command line with `glanz --log`.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::platform::readings::{self, Reading};
use crate::platform::sampler::Shared;
use crate::platform::system;

/// Quote a field when it needs it (RFC 4180).
fn field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.into() }
}

fn header(readings: &[Reading]) -> String {
    let mut line = String::from("time");
    for r in readings {
        line += &format!(",{}", field(&format!("{} ({})", r.name, r.unit.label())));
    }
    line + "\n"
}

/// One row with the columns of the header. Readings that are missing stay empty.
fn row(time: &str, columns: &[String], readings: &[Reading]) -> String {
    let mut line = String::from(time);
    for (i, c) in columns.iter().enumerate() {
        line.push(',');
        let same = readings.get(i).filter(|r| r.name == *c);
        if let Some(v) = same.or_else(|| readings.iter().find(|r| r.name == *c)).and_then(|r| r.value) {
            line += &format!("{v:.2}");
        }
    }
    line + "\n"
}

/// Write a header and then a row every `every`, until `run` turns false or nobody reads the output.
fn write_rows(
    out: &mut impl Write,
    every: Duration,
    run: &AtomicBool,
    mut read: impl FnMut() -> Vec<Reading>,
) -> std::io::Result<()> {
    let first = read();
    let columns: Vec<String> = first.iter().map(|r| r.name.clone()).collect();
    let mut next = Instant::now();
    let mut text = header(&first);
    while run.load(Ordering::Relaxed) {
        text += &row(&system::timestamp(), &columns, &read());
        match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(()), // e.g. `| head`
            r => r?,
        }
        text.clear();
        next = (next + every).max(Instant::now()); // no burst of rows after a suspend
        while run.load(Ordering::Relaxed) && Instant::now() < next {
            std::thread::sleep(
                next.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)),
            );
        }
    }
    Ok(())
}

/// Never replaces a file: an earlier recording may be all there is of it.
fn create(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// `glanz --log`: record until interrupted. "-" writes to the standard output.
pub fn run(path: &Path, every: Duration, shared: &Mutex<Shared>) -> anyhow::Result<()> {
    let run = AtomicBool::new(true);
    let read = || {
        let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
        readings::list(&sh.hw, &sh.latest)
    };
    if path == Path::new("-") {
        return Ok(write_rows(&mut std::io::stdout(), every, &run, read)?);
    }
    let mut file = create(path).map_err(|e| anyhow::anyhow!("cannot create {}: {e}", path.display()))?;
    eprintln!("recording to {} every {} s, stop with Ctrl+C", path.display(), every.as_secs());
    Ok(write_rows(&mut file, every, &run, read)?)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    #[default]
    Off,
    Recording(PathBuf),
    Failed(String),
}

/// Records in the background, one row a second.
#[derive(Default)]
pub struct Recorder {
    status: Arc<Mutex<Status>>,
    run: Option<Arc<AtomicBool>>,
}

impl Recorder {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn start(&mut self, dir: PathBuf, shared: Arc<Mutex<Shared>>) {
        self.stop();
        let run = Arc::new(AtomicBool::new(true));
        // a new status for each recording, so an old thread can't write into it
        self.status = Arc::new(Mutex::new(Status::Off));
        let (status, flag) = (self.status.clone(), run.clone());
        let set = move |s| *status.lock().unwrap_or_else(|e| e.into_inner()) = s;
        let work = move || {
            let path = dir.join(format!("glanz-{}.csv", system::file_stamp()));
            let result = std::fs::create_dir_all(&dir).and_then(|()| create(&path)).and_then(|mut file| {
                set(Status::Recording(path));
                write_rows(&mut file, Duration::from_secs(1), &flag, || {
                    let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                    readings::list(&sh.hw, &sh.latest)
                })
            });
            if let Err(e) = result {
                set(Status::Failed(e.to_string()));
            }
        };
        if std::thread::Builder::new().name("glanz-record".into()).spawn(work).is_ok() {
            self.run = Some(run);
        }
    }

    pub fn stop(&mut self) {
        if let Some(run) = self.run.take() {
            run.store(false, Ordering::Relaxed);
        }
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = Status::Off;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::readings::Unit;

    fn reading(name: &str, value: Option<f32>) -> Reading {
        Reading { name: name.into(), unit: Unit::Celsius, value }
    }

    #[test]
    fn fields_are_quoted_when_needed() {
        assert_eq!(header(&[reading("a, \"b\"", None)]), "time,\"a, \"\"b\"\" (°C)\"\n");
    }

    #[test]
    fn rows_keep_their_columns() {
        let columns = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let r = [reading("b", Some(2.0)), reading("c", None), reading("new", Some(9.0))];
        assert_eq!(row("t", &columns, &r), "t,,2.00,\n");
    }

    #[test]
    fn rows_are_written_until_stopped() {
        let run = AtomicBool::new(true);
        let mut out = Vec::new();
        let mut reads = 0;
        write_rows(&mut out, Duration::ZERO, &run, || {
            reads += 1;
            run.store(reads < 4, Ordering::Relaxed);
            vec![reading("a", Some(reads as f32))]
        })
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4); // the header and three rows
        assert!(lines[3].ends_with(",4.00"));
    }

    #[test]
    fn a_closed_pipe_is_not_an_error() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        assert!(write_rows(&mut Closed, Duration::ZERO, &AtomicBool::new(true), Vec::new).is_ok());
    }

    #[test]
    fn an_existing_file_is_never_replaced() {
        let path = std::env::temp_dir().join(format!("glanz-test-{}.csv", std::process::id()));
        std::fs::write(&path, "keep").unwrap();
        assert!(create(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep");
        std::fs::remove_file(&path).unwrap();
    }
}
