//! The category column of a recipe page in a saved frame: the raw OCR lines and the categories found in them.
//!
//!   cargo run --release -p melvor-game --example categories -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    g.ui()?;
    let mut lines = g.read_union(0.10, 0.08, 0.335, 0.96)?;
    lines.sort_by_key(|l| (l.cy(), l.cx()));
    for l in &lines {
        println!("{:<34} {:>5},{:<5} {}x{}", l.text, l.x, l.y, l.w, l.h);
    }
    println!("categories: {:?}", g.recipe_categories()?);
    Ok(())
}
