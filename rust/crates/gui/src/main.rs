//! The Rust bot's control window, like `python -m bot.gui` (`bot/gui.py`).
//!
//!   melvor-rust-gui [--start] [--dry-run] [--config <json>] [--state <json>] [--screenshot <png>]
//!                   [--tab journal|shop|ores|settings|log] [--page <settings page>]
//!   melvor-rust-gui --install | --uninstall   (Start menu entry and app-list entry for this user; `install.rs`)
//!
//! `--screenshot` draws the window once, saves it as a PNG and exits (to check the layout without anyone
//! looking). The bot itself starts only with Start (or `--start`), and refuses while another bot runs.
//! Not shipped: never build it as `MelvorBot.exe` or publish it under a `v*` tag (the Python self-updater
//! would install it).

#![windows_subsystem = "windows"]

mod app;
mod autostart;
mod icon;
mod install;
mod settings;
mod settings_view;
mod stone;
mod theme;

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use eframe::egui;
use tracing_subscriber::fmt::writer::MakeWriterExt;

/// The newest lines of the technical log, for the window.
#[derive(Clone, Default)]
pub struct LogBuf(pub Arc<Mutex<VecDeque<String>>>);

const LOG_LINES: usize = 3000;

impl Write for LogBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        if let Ok(mut q) = self.0.lock() {
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                q.push_back(line.to_string());
            }
            while q.len() > LOG_LINES {
                q.pop_front();
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The window title (the magnet finds this window by it).
pub const TITLE: &str = "Melvor Rust Bot";

pub struct Args {
    pub start: bool,
    pub dry_run: bool,
    pub config: PathBuf,
    pub state: PathBuf,
    pub screenshot: Option<PathBuf>,
    /// The tab to open on, and the settings page ("Rotation", "General", ...).
    pub tab: Option<String>,
    pub page: Option<String>,
    pub install: bool,
    pub uninstall: bool,
}

fn args() -> Result<Args> {
    let dir = melvor_store::data_dir();
    let mut a = Args {
        start: false,
        dry_run: false,
        config: dir.join("config.json"),
        // Its own state file while the port runs next to the Python bot: the Python state stays untouched.
        state: dir.join("logs").join("rust_state.json"),
        screenshot: None,
        tab: None,
        page: None,
        install: false,
        uninstall: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut path = || it.next().map(PathBuf::from).ok_or_else(|| anyhow!("{arg} needs a path"));
        match arg.as_str() {
            "--start" => a.start = true,
            "--dry-run" => a.dry_run = true,
            "--install" => a.install = true,
            "--uninstall" => a.uninstall = true,
            "--config" => a.config = path()?,
            "--state" => a.state = path()?,
            "--screenshot" => a.screenshot = Some(path()?),
            "--tab" => a.tab = Some(it.next().ok_or_else(|| anyhow!("--tab needs a name"))?),
            "--page" => a.page = Some(it.next().ok_or_else(|| anyhow!("--page needs a name"))?),
            other => bail!("unknown argument {other:?}"),
        }
    }
    Ok(a)
}

fn main() -> Result<()> {
    let a = args()?;
    if install::handle_start(a.install, a.uninstall) {
        return Ok(());
    }
    let log = LogBuf::default();
    let writer = log.clone();
    let file = melvor_store::logfile::LogFile::open(&melvor_store::logfile::log_path(&melvor_store::data_dir()));
    tracing_subscriber::fmt()
        .with_env_filter("info")
        .with_target(false)
        .with_ansi(false)
        .with_timer(melvor_store::logfile::LocalTime)
        .with_writer((move || writer.clone()).and(move || file.clone()))
        .init();
    melvor_window::set_dpi_aware();
    // Its own taskbar group and icon, apart from the Python bot's "Melvor2Bot.Gui".
    melvor_window::desktop::set_app_id("Melvor2Bot.RustGui");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_icon(std::sync::Arc::new(icon::window_icon()))
            .with_inner_size([1340.0, 900.0])
            // Narrower than this and the settings fields fall off the right edge (as in the Python window).
            .with_min_inner_size([1280.0, 780.0]),
        ..Default::default()
    };
    eframe::run_native("Melvor Rust Bot", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, a, log)))))
        .map_err(|e| anyhow!("window failed: {e}"))
}
