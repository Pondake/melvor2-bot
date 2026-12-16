//! The raw OCR lines of the recipe cards in a saved frame, with the count read under each: which of the two fails.
//!
//!   cargo run --release -p melvor-game --example recipe_lines -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    g.ui()?;
    let mut lines = g.read_union(0.24, 0.12, 0.57, 0.95)?;
    lines.sort_by_key(|l| (l.cy(), l.cx()));
    for l in &lines {
        println!("{:<34} {:>5},{:<5} {}x{}  count {:?}", l.text, l.x, l.y, l.w, l.h, g.count_below(&lines, l)?);
    }
    Ok(())
}
