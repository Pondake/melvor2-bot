//! The courses of the Agility page read from a saved frame, with the lines they were read from.
//!
//!   cargo run --release -p melvor-game --example agility_frame -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("ui scale: {:.3} (measured {:?})", g.ui()?, g.measured_scale);
    for c in g.agility_courses()? {
        println!("{:<12} {:?}% {:?}s +{:?}", c.name, c.success, c.seconds, c.xp);
    }
    for ln in g.read_union(0.22, 0.10, 0.98, 0.60)? {
        println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
    Ok(())
}
