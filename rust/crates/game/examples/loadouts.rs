//! Live: print the names in the Combat page's loadout list (opens and closes it). Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example loadouts

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    g.open_combat()?;
    println!("selected: {:?}", g.loadout()?);
    println!("options: {:?}", g.loadout_options()?);
    Ok(())
}
