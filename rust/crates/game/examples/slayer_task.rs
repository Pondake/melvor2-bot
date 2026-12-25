//! The Slayer Task block of the Combat page read from a saved frame, with the lines it was read from.
//!
//!   cargo run --release -p melvor-game --example slayer_task -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("ui scale: {:.3} (measured {:?})", g.ui()?, g.measured_scale);
    println!("task: {:?}", g.slayer_task()?);
    for ln in g.read_union(0.20, 0.64, 0.50, 0.92)? {
        println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
    Ok(())
}
