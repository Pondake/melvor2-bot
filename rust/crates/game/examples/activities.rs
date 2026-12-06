//! Agility, Hunting and location-panel reads over a saved frame. Nothing reaches the game.
//!
//!   cargo run --release -p melvor-game --example activities -- <frame.png> [agility|hunting|locations]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut args = std::env::args().skip(1);
    let frame = args.next().context("frame path")?;
    let what = args.next().unwrap_or_else(|| "all".into());
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    g.ui()?;
    if matches!(what.as_str(), "locations" | "agility" | "all") {
        println!("location header: {:?}", g.thieving_location()?);
        println!("location panel open: {}", g.thieving_panel_open()?);
    }
    if matches!(what.as_str(), "agility" | "all") {
        for c in g.agility_courses()? {
            println!(
                "  course {:<12} {:?}% {:?}s +{:?} -> {:.3} xp/s at ({}, {})",
                c.name,
                c.success,
                c.seconds,
                c.xp,
                c.xp_per_second(),
                c.start.x,
                c.start.y
            );
        }
    }
    if matches!(what.as_str(), "hunting" | "all") {
        for (name, line) in g.hunting_locations()? {
            println!("  location {name:<20} at ({}, {})", line.x, line.y);
        }
        for (name, btn) in g.hunting_animals()? {
            println!("  animal {name:<20} Select at ({}, {})", btn.x, btn.y);
        }
        println!("animal xp: {:?}", g.hunting_animal_xp()?);
        println!("trap type: {:?}", g.hunting_trap_type()?);
        println!("trap tiles: {:?}", g.hunting_trap_tiles()?);
    }
    Ok(())
}
