//! Fireflies in a Jar: the jars and Fireflies in the save, then (live, with `--bank`) the bank panel of
//! each skill's jar as the jar check reads it. The bank is opened and searched; nothing is equipped or
//! made. Stop the other bot first.
//!
//!   cargo run --release -p melvor-bot --example fireflies [-- --bank] [skills ...]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    tracing_subscriber::fmt().with_env_filter("info").init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bank = args.iter().any(|a| a == "--bank");
    let mut skills: Vec<String> = args.into_iter().filter(|a| a != "--bank").collect();
    if skills.is_empty() {
        skills = ["Farming", "Ranching", "Firemaking", "Combat"].map(String::from).to_vec();
    }
    let save = melvor_save::Save::load(&melvor_save::find_save().context("no save found")?)?;
    for s in save.bank()? {
        let name = melvor_save::display_name(&s.item);
        if ["Firefl", "Glass", "Sand"].iter().any(|w| name.contains(w)) {
            println!("save: {name} x{}", s.quantity);
        }
    }
    if !bank {
        return Ok(());
    }
    let mut g = Game::new(GameWindow::default())?;
    for skill in skills {
        let name = format!("Fireflies in a Jar ({skill})");
        if !g.open_bank()? {
            anyhow::bail!("bank did not open");
        }
        match g.gear_panel(&name)? {
            Some(p) => println!(
                "{name}: stack {} worn {} can_equip {} replaces {:?} upgradable {}",
                p.stack,
                p.worn,
                p.can_equip(),
                p.replaces,
                p.upgradable
            ),
            None => println!("{name}: not in the bank"),
        }
        g.clear_bank_search()?;
    }
    Ok(())
}
