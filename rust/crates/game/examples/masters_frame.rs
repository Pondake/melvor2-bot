//! The cards of the Slayer Masters popup read from a saved frame.
//!
//!   cargo run --release -p melvor-game --example masters_frame -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    for t in g.read_masters()? {
        println!("{:<12} {:<16} {:?} / {:?} enabled {}", t.master, t.monster, t.done, t.total, t.enabled);
    }
    for ln in g.read_union(0.03, 0.08, 0.76, 0.45)? {
        println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
    Ok(())
}
