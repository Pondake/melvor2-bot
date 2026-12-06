//! Bank page reads over a saved frame: the header, the tabs (and which ones a search lit), the
//! selected item's panel as gear, food and description, and its Sell block. Nothing reaches the game.
//!
//!   cargo run --release -p melvor-game --example bank -- <frame.png> [item name]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_game::bank::{food_slot, item_description, panel_titles, read_gear_panel};
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut args = std::env::args().skip(1);
    let frame = args.next().context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("ui {:.3} (factor {:.3})", g.ui()?, g.win.factor);
    println!("bank header shown: {}", g.bank_header_shown()?);
    let tabs = g.bank_tabs()?;
    println!("tabs: {:?}", tabs.iter().map(|t| (t.text.as_str(), t.cx())).collect::<Vec<_>>());
    println!("result tabs: {:?}", g.result_tabs(&tabs)?.iter().map(|t| (t.text.as_str(), t.cx())).collect::<Vec<_>>());
    let px = g.px_fn()?;
    let panel = g.bank_panel()?;
    for ln in &panel {
        println!("  panel {:>4},{:>4} h{:>2} {:?}", ln.x, ln.y, ln.h, ln.text);
    }
    let titles = panel_titles(&panel, &px);
    println!("titles: {titles:?}");
    let name = args.next().or_else(|| titles.iter().find(|t| !t.is_empty()).cloned()).unwrap_or_default();
    println!("item {name:?}");
    println!("gear: {:?}", read_gear_panel(&panel, &name, &px));
    for slot in ["Combat", "Thieving", "Agility"] {
        println!("food slot {slot}: {:?}", food_slot(&panel, slot, &px));
    }
    let h = g.img.as_ref().map_or(0, |i| i.height());
    println!("info: {:?}", item_description(&panel, &name, h as f64 * 0.62));
    println!("sell: {:?}", g.sell_rows()?.1);
    Ok(())
}
