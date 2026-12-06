//! Live: open the Quests page and print what `read_quest` reads. Dry run: Start, Claim and Give are not
//! pressed and the real mouse is never used, so only the view changes. Stop the other bot first.
//!
//!   cargo run --release -p melvor-game --example quest

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut g = Game::new(GameWindow::default())?;
    g.dry_run = true;
    println!("{:#?}", g.read_quest(false)?);
    g.snap()?.save("quest_live.png")?;
    Ok(())
}
