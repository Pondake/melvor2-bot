//! Live: open the Fishing page and its location popup, read the location cards a few times and save every frame as
//! <prefix>-<n>.png. Only view changes; stop the other bot first. Read a saved frame with `--example fishing`.
//!
//!   cargo run --release -p melvor-game --example fishing_locations -- <prefix> [times] [location to select first]

use anyhow::{Context, Result, bail};
use melvor_game::Game;
use melvor_game::text::find;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let prefix = std::env::args().nth(1).context("prefix")?;
    let times: usize = std::env::args().nth(2).map_or(Ok(4), |n| n.parse())?;
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    if !g.open_skill("Fishing")? {
        bail!("Fishing page did not open");
    }
    let lines = g.location_popup(true)?;
    if let Some(want) = std::env::args().nth(3) {
        let card = find(&lines, &want, 0.8).cloned().context("location not on the page")?;
        g.click(&card, "select location", 1.2, false)?;
        g.location_popup(false)?;
        g.location_popup(true)?;
    }
    for n in 1..=times {
        g.snap()?.save(format!("{prefix}-{n}.png"))?;
        let lines = g.read_union(0.10, 0.05, 1.0, 0.45)?;
        let cards = g.location_cards(&lines)?;
        println!("{n}: {} cards: {:?}", cards.len(), cards.iter().map(|c| c.0.text.as_str()).collect::<Vec<_>>());
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    g.location_popup(false)?;
    Ok(())
}
