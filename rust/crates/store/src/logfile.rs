//! The technical log on disk, like Python's `logs/bot.log` (`setup_logging` in `bot/gui.py`). The Rust bot
//! writes `logs/rust_bot.log` while both run side by side. Unlike Python, the file does not grow forever:
//! past `MAX_BYTES` at start it moves to `rust_bot.log.1` (one old file kept).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;

/// Past this size the log is set aside at the next start.
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// `logs/rust_bot.log` under the data folder.
pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("rust_bot.log")
}

/// An append-only log file, shared by every writer the subscriber makes. Without a file (no folder,
/// no rights) writes go nowhere: a log problem must never stop the bot.
#[derive(Clone, Default)]
pub struct LogFile(Arc<Mutex<Option<File>>>);

impl LogFile {
    pub fn open(path: &Path) -> Self {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
            let _ = std::fs::rename(path, path.with_extension("log.1"));
        }
        let file = OpenOptions::new().create(true).append(true).open(path).ok();
        Self(Arc::new(Mutex::new(file)))
    }
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut f) = self.0.lock()
            && let Some(f) = f.as_mut()
        {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Ok(mut f) = self.0.lock()
            && let Some(f) = f.as_mut()
        {
            let _ = f.flush();
        }
        Ok(())
    }
}

/// Local wall-clock time "18:37:05", as the Python log has it (tracing's default is UTC with the date).
pub struct LocalTime;

impl FormatTime for LocalTime {
    fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
        write!(w, "{}", chrono::Local::now().format("%H:%M:%S"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_sets_a_big_log_aside() {
        let dir = std::env::temp_dir().join(format!("melvor-logfile-{}", std::process::id()));
        let path = dir.join("logs").join("rust_bot.log");
        let mut f = LogFile::open(&path);
        f.write_all(b"one\n").unwrap();
        drop(f);
        let mut f = LogFile::open(&path);
        f.write_all(b"two\n").unwrap();
        drop(f);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        std::fs::write(&path, vec![b'x'; (MAX_BYTES + 1) as usize]).unwrap();
        let mut f = LogFile::open(&path);
        f.write_all(b"fresh\n").unwrap();
        drop(f);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fresh\n");
        assert!(path.with_extension("log.1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
