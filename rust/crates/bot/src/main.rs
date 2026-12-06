//! The Rust bot from the command line, like `python -m bot.main`.
//!
//!   melvor-rust-bot [--dry-run] [--ticks N] [-v] [--config <json>] [--state <json>]
//!
//! It refuses to start while another bot runs (`melvor_window::guard`). Not shipped: never build it
//! as `MelvorBot.exe` or publish it under a `v*` tag (the Python self-updater would install it).
//! Hotkeys (global): Ctrl+Alt+P pause/resume, Ctrl+Alt+Q stop.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Result, bail};
use melvor_bot::{Bot, Controls};
use melvor_game::Game;
use melvor_window::{GameWindow, guard, set_dpi_aware};
use tracing::{info, warn};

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

/// Ctrl+Alt+P pause/resume, Ctrl+Alt+Q stop, on a thread of their own (hotkeys belong to a thread).
fn hotkeys(ctl: Arc<Controls>) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey};
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};
    std::thread::spawn(move || unsafe {
        let mods = MOD_ALT | MOD_CONTROL | MOD_NOREPEAT;
        if RegisterHotKey(None, 1, mods, 'P' as u32).is_err() || RegisterHotKey(None, 2, mods, 'Q' as u32).is_err() {
            warn!("could not register Ctrl+Alt+P / Ctrl+Alt+Q (in use?)");
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_HOTKEY {
                match msg.wParam.0 {
                    1 => ctl.toggle_pause(),
                    2 => {
                        info!("stop requested (Ctrl+Alt+Q)");
                        ctl.stop.store(true, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
        }
    });
}

fn main() -> Result<()> {
    let a = args()?;
    tracing_subscriber::fmt()
        .with_env_filter(if a.verbose { "debug" } else { "info" })
        .with_target(false)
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
