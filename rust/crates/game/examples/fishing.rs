//! Fishing page reads over a saved frame: the spot dropdown, the fish of the shown spot with their bank
//! counts, the bait control and (when the bait list is open) its stack tiles. Nothing reaches the game.
//!
//!   cargo run --release -p melvor-game --example fishing -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("ui scale: {:.3} (measured {:?})", g.ui()?, g.measured_scale);
    println!("spot: {:?}", g.current_spot_line()?);
    let top = g.read_union(0.10, 0.05, 1.0, 0.45)?;
    println!("location cards (popup open): {:?}", g.location_cards(&top)?);
    if std::env::var("DUMP").is_ok() {
        for ln in g.read_union(0.62, 0.15, 0.95, 0.62)? {
            println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
        }
    }
    println!("fish: {:?}", g.read_spot_fish()?);
    match g.bait_state()? {
        Some(b) => {
            println!("bait: {:?} count {:?} label {:?} dropdown {:?}", b.name, b.count, b.label, b.dropdown);
            println!("bait tiles (list open): {:?}", g.bait_tiles(&b.dropdown)?);
        }
        None => println!("bait: no Select Bait label"),
    }
    Ok(())
}
