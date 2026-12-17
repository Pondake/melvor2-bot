//! The raw OCR lines of the Bank's item panel in a saved frame, and what the Sell block makes of them.
//!
//!   cargo run --release -p melvor-game --example bank_panel -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    g.ui()?;
    let mut lines = g.read_union(0.685, 0.06, 1.0, 0.95)?;
    lines.sort_by_key(|l| (l.cy(), l.cx()));
    for l in &lines {
        println!("{:<40} {:>5},{:<5} {}x{}", l.text, l.x, l.y, l.w, l.h);
    }
    println!("sell block: {:?}", g.sell_rows()?);
    Ok(())
}
