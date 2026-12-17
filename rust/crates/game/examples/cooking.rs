//! The Cooking page, live: every food recipe the bot reads. Only looks, makes nothing. Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example cooking -- [category ...]

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut categories: Vec<String> = std::env::args().skip(1).collect();
    if categories.is_empty() {
        categories.push("Basic Food".into());
    }
    let mut g = Game::new(GameWindow::default())?;
    for r in g.survey_cooking(&categories)? {
        println!("{:<22} raw {:>6}  heals {:?}  cooked {:?}", r.name, r.raw, r.heals, r.stock);
    }
    Ok(())
}
