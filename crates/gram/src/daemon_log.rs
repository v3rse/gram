//! The shared location for the daemon log and the report that reads it.

use std::{
    env, fs,
    fs::OpenOptions,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use gram_core::logline::{DiagnosticLog, EventCode, Field, Level, LogEvent, format_line};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_BYTES: u64 = 1024 * 1024;

pub(crate) fn log_path() -> Option<PathBuf> {
    crate::host::paths::log_directory().map(|directory| directory.join("gram.log"))
}

/// Bound reads even if an old log predates rotation. Never treat a partial
/// first line as a new event.
pub(crate) fn read_tail(path: &std::path::Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(MAX_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut bytes)?;
    let tail = String::from_utf8_lossy(&bytes);
    if start == 0 {
        return Ok(tail.into_owned());
    }
    Ok(tail
        .split_once('\n')
        .map_or("", |(_, rest)| rest)
        .to_owned())
}

pub struct DaemonLog {
    path: PathBuf,
    min_level: Level,
}

impl DaemonLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            min_level: Level::Info,
        }
    }

    pub fn with_min_level(mut self, min_level: Level) -> Self {
        self.min_level = min_level;
        self
    }

    pub fn from_env() -> DiagnosticLog {
        let Some(path) = log_path() else {
            return DiagnosticLog::default();
        };
        let log = Self::new(path);
        let level = env::var("GRAM_LOG").ok().and_then(|value| {
            Level::ALL
                .into_iter()
                .find(|level| level.as_str().eq_ignore_ascii_case(value.trim()))
        });
        match level {
            Some(level) => log.with_min_level(level).sink(),
            None => log.sink(),
        }
    }

    pub fn sink(self) -> DiagnosticLog {
        let warned = AtomicBool::new(false);
        DiagnosticLog::filtered(self.min_level, move |level, code, fields| {
            if self.write(level, code, fields).is_err() && !warned.swap(true, Ordering::Relaxed) {
                eprintln!("Cannot write the gram log.");
            }
        })
    }

    fn write(&self, level: Level, code: EventCode, fields: &[Field<'_>]) -> io::Result<()> {
        let time = OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .map_err(io::Error::other)?;
        let mut line = format_line(&LogEvent {
            time: &time,
            level,
            code,
            fields,
        })
        .map_err(io::Error::other)?;
        line.push('\n');

        let directory = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or_else(|| io::Error::other("log path must have a parent directory"))?;
        // Keep the lock on a separate inode so it still protects the path after rotation.
        let lock_path = self.path.with_extension("log.lock");
        let open_lock = || {
            OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&lock_path)
        };
        let lock = match open_lock() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(directory)?;
                open_lock()?
            }
            result => result?,
        };
        lock.lock()?;
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&self.path)?;
        let size = file.metadata()?.len();
        if size + line.len() as u64 <= MAX_BYTES {
            return file.write_all(line.as_bytes());
        }

        // Retain about half the log to amortize rotation. Replace it atomically so a
        // report can keep reading either snapshot, even during rotation.
        file.seek(SeekFrom::Start(size.saturating_sub(MAX_BYTES / 2)))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        let start = tail
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(tail.len(), |i| i + 1);
        // The lock is still held. Clear a staging file left by an interrupted rotation.
        let next_path = self.path.with_extension("log.rotate");
        match fs::remove_file(&next_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
        let mut next = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&next_path)?;
        if let Some(end) = tail.iter().rposition(|byte| *byte == b'\n') {
            next.write_all(&tail[start..end + 1])?;
        }
        next.write_all(line.as_bytes())?;
        fs::rename(next_path, &self.path)
    }
}
