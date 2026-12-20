//! Live: list every Toolbelt item in the bank with its slots. Without `--equip` only the view changes
//! (bank search and item clicks); with it, free slots are filled. Stop the other bot first.
//!
//!   cargo run --release -p melvor-game --example toolbelt [-- --equip]

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let equip = std::env::args().any(|a| a == "--equip");
    let mut g = Game::new(GameWindow::default())?;
    for e in g.toolbelt_items(equip, &[])? {
        println!("{} [{:?}] x{} bonuses {:?}", e.name, e.skill, e.stack, e.bonuses);
        for s in &e.slots {
            println!("    slot {} {:?} {:?}", s.n, s.state, s.item);
        }
        if e.equipped || e.topped_up > 0 {
            println!("    equipped {} topped up {}", e.equipped, e.topped_up);
        }
    }
    Ok(())
}
