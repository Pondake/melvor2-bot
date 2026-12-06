//! Live: open the Combat page and print the loadout header as `loadout()` reads it, with the lines around it.
//! Saves the frame as loadout.png. Only the page changes; stop the other bot first.
//!
//!   cargo run --release -p melvor-game --example loadout [-- <frame.png>]

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{FrameSource, GameWindow, ImageSource, set_dpi_aware};

fn report<S: FrameSource>(g: &mut Game<S>) -> Result<()> {
    println!("loadout: {:?}", g.loadout()?);
    for ln in g.read_union(0.08, 0.10, 0.40, 0.40)? {
        println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
    let (w, h) = g.snap()?.dimensions();
    println!("frame {w}x{h}");
    Ok(())
}

fn main() -> Result<()> {
    set_dpi_aware();
    match std::env::args().nth(1) {
        Some(frame) => {
            let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
            println!("ui scale: {:.3}", g.ui()?);
            report(&mut g)
        }
        None => {
            let mut g = Game::new(GameWindow::default())?;
            println!("ui scale: {:.3}", g.ui()?);
            if !g.open_combat()? {
                println!("Combat page not recognised: frame in loadout.png");
            }
            g.snap()?.save("loadout.png")?;
            report(&mut g)
        }
    }
}
