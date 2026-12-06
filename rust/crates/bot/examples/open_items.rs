//! Containers in the bank, from the save; with `--open`, open them live as the errand round does.
//! `--open` clicks in the game: stop the other bot first.
//!
//!   cargo run --release -p melvor-bot --example open_items [-- --open] [names ...]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

const DEFAULT: [&str; 5] = ["Bird Nest", "Bait Box", "Seaweed Clump", "Eagle Nest", "Small Survey Findings"];

fn main() -> Result<()> {
    set_dpi_aware();
    tracing_subscriber::fmt().with_env_filter("info").init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let open = args.iter().any(|a| a == "--open");
    let mut names: Vec<String> = args.into_iter().filter(|a| a != "--open").collect();
    if names.is_empty() {
        names = DEFAULT.iter().map(|s| s.to_string()).collect();
    }
    let save = melvor_save::Save::load(&melvor_save::find_save().context("no save found")?)?;
    let stacks = save.bank()?;
    let mut have = Vec::new();
    for name in &names {
        let pieces: u64 = stacks
            .iter()
            .filter(|s| melvor_save::display_name(&s.item).eq_ignore_ascii_case(name))
            .map(|s| s.quantity as u64)
            .sum();
        println!("{name}: {pieces}");
        if pieces > 0 {
            have.push(name.clone());
        }
    }
    if !open {
        return Ok(());
    }
    let mut g = Game::new(GameWindow::default())?;
    for name in have {
        let (opened, got) = g.open_items(&name)?;
        println!("opened {opened} {name}: {got:?}");
    }
    Ok(())
}
