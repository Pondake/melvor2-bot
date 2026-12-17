//! The own HP bar in a saved Combat frame: the HP text, the red fill and the two markers. Also the Slayer Task block.
//!
//!   cargo run --release -p melvor-game --example hp_bar -- <frame.png> [left right y]
//!
//! `left right y`: the bar's ends and row as remembered in the state file (`bar_extent`), in scaled frame px.

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut g = Game::new(ImageSource::open(args.first().context("frame path")?.as_ref())?)?;
    println!("ui {:.3}", g.ui()?);
    for ln in g.read(0.11, 0.04, 0.60, 0.20, 1.0)? {
        println!("  {:<30} {:>5},{:<5} {}x{}", ln.text, ln.x, ln.y, ln.w, ln.h);
    }
    if let [_, left, right, y] = args.as_slice() {
        g.bar_extent.insert("combat".into(), (left.parse()?, right.parse()?, 2386, y.parse()?));
    }
    let v = g.combat_vitals()?;
    println!("hp {:?}/{:?}  fill {:?}", v.hp, v.hp_max, g.hp_fill("combat")?);
    println!("markers (auto-eat, max hit) {:?}", g.hp_markers(v.hp, v.hp_max.unwrap_or(0))?);
    println!("extent {:?}", g.bar_extent);
    for ln in g.read_union(0.20, 0.64, 0.50, 0.92)? {
        println!("  {:<30} {:>5},{:<5} {}x{}", ln.text, ln.x, ln.y, ln.w, ln.h);
    }
    println!("slayer task {:?}", g.slayer_task()?);
    Ok(())
}
