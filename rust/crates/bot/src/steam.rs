//! Starting and restarting the game (Python `bot/steam.py` and `Bot.ensure_game` / `restart_hung_game`).
//!
//! No game window and no `Melvor2.exe`: open `steam://rungameid/3218350` (starts Steam too), at most every
//! `game_launch.retry_minutes` (5). A window that stays unreadable for `restart_hung_minutes` (20) is closed
//! (WM_CLOSE, then taskkill) and started again: on 2026-11-26 Windows ran out of memory and the game window
//! gave "PrintWindow failed" for five hours. After a new window appears the bot looks at the start screen
//! every few seconds and presses Load (one character) before the ticks begin.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::Ordering;

use anyhow::Result;
use melvor_game::nav::StartScreen;
use melvor_window::{FrameSource, InputTarget, guard};
use serde_json::Value;
use tracing::{info, warn};

use crate::{Bot, now};

const GAME_EXE: &str = "Melvor2.exe";
const APP_ID: u32 = 3218350;
/// No console window for the helper processes.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Process ids of the running game.
pub fn game_pids() -> Vec<u32> {
    guard::process_ids(GAME_EXE)
}

/// Start the game through Steam (Steam starts too when it is closed).
pub fn launch_game() -> Result<()> {
    // explorer hands the URL to its protocol handler (Steam) without a console window.
    Command::new("explorer.exe").arg(format!("steam://rungameid/{APP_ID}")).creation_flags(CREATE_NO_WINDOW).spawn()?;
    Ok(())
}

/// End every game process at once (after WM_CLOSE did not).
pub fn kill_game() {
    for pid in game_pids() {
        let _ = Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).creation_flags(CREATE_NO_WINDOW).status();
    }
}

/// The game's own process state while it starts.
#[derive(Debug, Default)]
pub struct GameLaunch {
    /// The last look found no game window: it may still be loading.
    pub missing: bool,
    pub launched_at: f64,
    /// Since when the window could not be read (0 = it can).
    pub capture_failed_since: f64,
}

impl<S: FrameSource + InputTarget> Bot<S> {
    fn launch_cfg(&self, key: &str, default: f64) -> f64 {
        self.cfg.rest.get("game_launch").and_then(|g| g.get(key)).and_then(Value::as_f64).unwrap_or(default)
    }

    fn launch_enabled(&self) -> bool {
        self.cfg.rest.get("game_launch").and_then(|g| g.get("enabled")).and_then(Value::as_bool).unwrap_or(true)
    }

    /// No game window: start the game through Steam. The game then opens on Character Selection, where
    /// `wait_for_start_screen` loads the one character.
    pub(crate) fn ensure_game(&mut self) {
        self.launch.missing = true;
        if !self.launch_enabled() {
            return;
        }
        let t = now();
        if t - self.launch.launched_at < self.launch_cfg("retry_minutes", 5.0) * 60.0 {
            return; // Steam and the game take a minute or two to come up
        }
        if !game_pids().is_empty() {
            return; // the game runs but has no window yet (loading)
        }
        self.launch.launched_at = t;
        warn!("game not running - starting it through Steam");
        self.event("warn", "The game was not running: started it through Steam");
        if let Err(e) = launch_game() {
            warn!("could not start the game: {e:#}");
        }
    }

    /// A game window that cannot be read for a long time is broken: close it, kill it if it does not go,
    /// and let `ensure_game` start it again.
    pub(crate) fn restart_hung_game(&mut self) {
        let t = now();
        if self.launch.capture_failed_since == 0.0 {
            self.launch.capture_failed_since = t;
        }
        let limit = self.launch_cfg("restart_hung_minutes", 20.0);
        if !self.launch_enabled() || limit <= 0.0 || t - self.launch.capture_failed_since < limit * 60.0 {
            return;
        }
        let minutes = ((t - self.launch.capture_failed_since) / 60.0).round();
        warn!("game window unreadable for {minutes} min - restarting the game");
        self.event("warn", &format!("The game window could not be read for {minutes} min: restarted the game"));
        self.g.win.close();
        for _ in 0..12 {
            if self.ctl.wait(5.0) || game_pids().is_empty() {
                break;
            }
        }
        kill_game();
        self.launch.capture_failed_since = 0.0;
        self.launch.launched_at = 0.0; // the next "not found" starts it at once
    }

    /// A window that just appeared is still loading: the first tick read an empty start screen as "nothing
    /// running" and switched the rotation before Load. So look every few seconds until Character Selection
    /// (press Load) or the game. Errors while there is no window yet (`size`) end the tick as before.
    pub(crate) fn wait_for_start_screen(&mut self) -> Result<()> {
        if !self.launch.missing {
            return Ok(());
        }
        self.g.win.size()?; // still no window: the caller waits and tries again
        info!("game window appeared - waiting for the start screen");
        self.launch.missing = false;
        let deadline = now() + 180.0;
        let mut seen = StartScreen::Loading;
        while now() < deadline && !self.ctl.stop.load(Ordering::SeqCst) {
            seen = self.g.start_screen()?;
            if matches!(seen, StartScreen::Game | StartScreen::Choose) {
                break; // with several characters the user picks
            }
            self.ctl.wait(if seen == StartScreen::Loading { 2.0 } else { 4.0 });
        }
        info!("start screen: {seen:?}");
        Ok(())
    }
}
