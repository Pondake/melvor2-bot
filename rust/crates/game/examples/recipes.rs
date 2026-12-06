//! Recipe page reads over a saved frame: categories, cards with have / need and xp, the panel's
//! inputs and the Create button. Nothing reaches the game.
//!
//!   cargo run --release -p melvor-game --example recipes -- <frame.png> [category]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut args = std::env::args().skip(1);
    let frame = args.next().context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    g.ui()?;
    let cats = g.recipe_categories()?;
    println!("categories: {cats:?}");
    let category = args.next().or_else(|| cats.first().cloned()).unwrap_or_default();
    for r in g.category_recipes("Test", &category)? {
        println!("  {:<28} {}/{} xp {:?} below {} at ({}, {})", r.name, r.raw, r.need, r.xp, r.below, r.line.x, r.line.y);
    }
    println!("inputs: {:?}", g.recipe_inputs()?);
    println!("create: {:?}", g.create_button()?);
    println!("anvil: {:?}", g.anvil_box()?);
    println!("panel (heals, stock): {:?}", g.recipe_panel()?);
    Ok(())
}
