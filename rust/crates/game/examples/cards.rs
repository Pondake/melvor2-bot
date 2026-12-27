//! Live: print the cards of a skill's grid as the bot reads them, page by page. Scrolls and clicks nothing on a card.
//! With a target it starts that card, twice: the second time must say "already running" and click nothing. Stop the bot
//! first.
//!
//!   cargo run --release -p melvor-game --example cards -- Woodcutting ["best Tree"]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_game::grid::grid;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let skill = std::env::args().nth(1).unwrap_or_else(|| "Woodcutting".into());
    let mut g = Game::new(GameWindow::default())?;
    let spec = grid(&skill).context("this skill has no card grid")?;
    let st = g.status()?;
    println!("status: {:?} / {:?}", st.skill, st.detail);
    g.open_skill(&skill)?;
    let running = if st.skill.as_deref() == Some(skill.as_str()) { st.detail } else { String::new() };
    for (page, c) in g.scan_cards(&spec, 8, &running)? {
        println!("page {page}: {:?} kind {:?} button {:?} active {}", c.name, c.kind, c.button.text, c.active);
    }
    if let Some(target) = std::env::args().nth(2) {
        for round in 1..=2 {
            println!("round {round}: started {:?}", g.start_card(&skill, &target)?);
            std::thread::sleep(std::time::Duration::from_secs(4));
            let st = g.status()?;
            println!("round {round}: status {:?} / {:?}", st.skill, st.detail);
        }
    }
    Ok(())
}
