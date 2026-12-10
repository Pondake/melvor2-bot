//! The Rust bot from the command line, like `python -m bot.main`.
//!
//!   melvor-rust-bot [--dry-run] [--ticks N] [-v] [--config <json>] [--state <json>]
//!
//! It refuses to start while another bot runs (`melvor_window::guard`). Not shipped: never build it
//! as `MelvorBot.exe` or publish it under a `v*` tag (the Python self-updater would install it).
//! Hotkeys (global): Ctrl+Alt+P pause/resume, Ctrl+Alt+Q stop.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use melvor_bot::{Bot, Controls, hotkeys};
use melvor_game::Game;
use melvor_window::{GameWindow, guard, set_dpi_aware};
use tracing::info;
use tracing_subscriber::fmt::writer::MakeWriterExt;

struct Args {
    dry_run: bool,
    ticks: u64,
    verbose: bool,
    config: Option<PathBuf>,
    state: Option<PathBuf>,
}

fn args() -> Result<Args> {
    let mut a = Args { dry_run: false, ticks: 0, verbose: false, config: None, state: None };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dry-run" => a.dry_run = true,
            "--ticks" => a.ticks = it.next().unwrap_or_default().parse()?,
            "-v" | "--verbose" => a.verbose = true,
            "--config" => a.config = it.next().map(PathBuf::from),
            "--state" => a.state = it.next().map(PathBuf::from),
            "-h" | "--help" => {
                println!("melvor-rust-bot [--dry-run] [--ticks N] [-v] [--config <json>] [--state <json>]");
                std::process::exit(0);
            }
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }
    Ok(a)
}

fn main() -> Result<()> {
    let a = args()?;
    let file = melvor_store::logfile::LogFile::open(&melvor_store::logfile::log_path(&melvor_store::data_dir()));
    tracing_subscriber::fmt()
        .with_env_filter(if a.verbose { "debug" } else { "info" })
        .with_target(false)
        .with_timer(melvor_store::logfile::LocalTime)
        .with_writer(std::io::stderr.and(move || file.clone()))
        .init();
    set_dpi_aware();
    let _one = guard::claim()?; // never two bots on the game
    let dir = melvor_store::data_dir();
    let config = a.config.unwrap_or_else(|| dir.join("config.json"));
    let cfg: melvor_store::Config = melvor_store::load(&config)?;
    if cfg.rotation.is_empty() {
        bail!("{} has no rotation", config.display());
    }
    // Its own state file while the port runs next to the Python bot: the Python state stays untouched.
    let state = a.state.unwrap_or_else(|| dir.join("logs").join("rust_state.json"));
    let ctl = Arc::new(Controls::default());
    hotkeys(ctl.clone());
    let mut g = Game::new(GameWindow::default())?;
    g.dry_run = a.dry_run;
    g.logs_dir = Some(dir.join("logs"));
    let mut bot = Bot::new(g, cfg, ctl, Some(state));
    info!(
        "Rust bot started{}: {} rotation steps, config {}",
        if a.dry_run { " (dry run)" } else { "" },
        bot.cfg.rotation.len(),
        config.display()
    );
    bot.run(a.ticks);
    Ok(())
}
