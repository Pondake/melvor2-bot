//! Navigation over a saved frame: what `open_skill` would click. Nothing reaches the game.
//!
//!   cargo run --release -p melvor-game --example nav -- <frame.png> <skill>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut args = std::env::args().skip(1);
    let frame = args.next().context("frame path")?;
    let skill = args.next().context("skill name")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    g.ui()?;
    let opened = g.open_skill(&skill)?;
    println!("open_skill({skill:?}) = {opened}, factor {:.3}", g.win.factor);
    for action in &g.win.raw.actions {
        println!("  {action:?}");
    }
    Ok(())
}
