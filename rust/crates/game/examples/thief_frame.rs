//! The targets of the Thieving page read from a saved frame.
//!
//!   cargo run --release -p melvor-game --example thief_frame -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    for t in g.thieving_targets("")? {
        println!("{:<20} {:?}% xp {:?} {:?}s active {}", t.name, t.success, t.xp, t.seconds, t.active);
    }
    for ln in g.read_union(0.10, 0.12, 0.61, 0.96)? {
        println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
    Ok(())
}
