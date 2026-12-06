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
