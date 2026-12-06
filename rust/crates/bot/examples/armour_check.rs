//! One armour check as the errand round makes it (melee set, and the Ranged set with a Ranged Combat step),
//! with the given config and state file. Dry run unless `--live`: then pieces are made and put on. The bank,
//! the Combat page and the loadouts are opened either way: stop the other bot first.
//!
//!   cargo run --release -p melvor-bot --example armour_check -- <config.json> <state.json> [--live]

use std::sync::Arc;

use anyhow::{Context, Result};
use melvor_bot::{Bot, Controls};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    tracing_subscriber::fmt().with_env_filter("info").with_target(false).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = args.first().context("config path")?;
    let state = args.get(1).context("state path")?;
    let cfg: melvor_store::Config = melvor_store::load(std::path::Path::new(config))?;
    let mut g = Game::new(GameWindow::default())?;
    g.dry_run = !args.iter().any(|a| a == "--live");
    let mut bot = Bot::new(g, cfg, Arc::new(Controls::default()), Some(state.into()));
    bot.refresh_save();
    bot.check_armour()
}
