//! The round along the Thieving locations as the bot does it, with a picture of every page it read. Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example thief_survey -- <folder>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let folder = std::env::args().nth(1).context("folder for the pictures")?;
    let mut g = Game::new(GameWindow::default())?;
    g.logs_dir = Some(folder.into());
    println!("open: {}", g.open_skill("Thieving")?);
    let names: Vec<String> = g.thieving_locations()?.into_iter().map(|(n, _)| n).collect();
    println!("{names:?}");
    for name in names {
        if !g.go_thieving_location(&name)? {
            println!("{name}: not reached");
            continue;
        }
        g.close_thieving_locations()?;
        let targets: Vec<String> = g.thieving_targets("")?.into_iter().map(|t| t.name).collect();
        println!("{name}: {targets:?}");
        g.keep_picture(&format!("survey_{}.png", name.replace(|c: char| !c.is_alphanumeric(), "_")));
    }
    Ok(())
}
