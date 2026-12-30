//! Live: search one item in the Bank, save the frame with its panel and print the panel's lines. Only the view changes.
//! Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example panel_of -- "Mining Potion" out.png

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (name, out) = (args.first().context("item")?.clone(), args.get(1).context("output path")?.clone());
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    if g.open_bank()? {
        g.bank_matches(&name, |g, title, _| {
            println!("title: {title}");
            g.snap()?.save(&out)?;
            for l in g.bank_panel()? {
                println!("{:>5} {:>5} {:>4} {:>3}  {}", l.x, l.y, l.w, l.h, l.text);
            }
            Ok(false)
        })?;
        g.clear_bank_search()?;
    }
    Ok(())
}
