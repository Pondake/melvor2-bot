//! Start the Rust bot when the user signs in to Windows, as `bot/autostart.py` does for the Python bot: a
//! shortcut in the user's Startup folder that runs this window with `--start`. Off unless the user ticks
//! it (Settings > General). Its own shortcut ("Melvor Rust Bot"), so it never replaces the Python one;
//! with both ticked both would start, and the second refuses to run next to the first.

use std::path::PathBuf;

use anyhow::{Context, Result};

fn startup_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
}

pub fn link() -> PathBuf {
    startup_dir().join("Melvor Rust Bot.lnk")
}

pub fn enabled() -> bool {
    link().exists()
}

/// The Python bot's Startup shortcut: with it on as well, two bots would race at sign-in.
pub fn python_enabled() -> bool {
    startup_dir().join("Melvor Bot.lnk").exists()
}

pub fn set_enabled(on: bool) -> Result<()> {
    let link = link();
    if !on {
        if link.exists() {
            std::fs::remove_file(&link).with_context(|| format!("removing {}", link.display()))?;
        }
        return Ok(());
    }
    set_enabled_for(&std::env::current_exe()?)
}

/// The autostart shortcut, pointing at `exe` (the installed copy after an install).
pub fn set_enabled_for(exe: &std::path::Path) -> Result<()> {
    let link = link();
    let data = melvor_store::data_dir();
    let icon = data.join("logs").join("melvor-rust-bot.ico");
    crate::icon::write_ico(&icon)?;
    melvor_window::desktop::create_shortcut(&link, exe, "--start", &data, &icon, "Melvor Idle 2 helper bot (Rust)")
}
