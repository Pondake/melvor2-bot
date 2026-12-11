//! Farming and Ranching reads over a saved frame: the sidebar badges, the farm tab row, the plot headers,
//! green buttons, timers and the price of the next plot; on a Ranching frame the lands and the land for
//! sale. Nothing reaches the game.
//!
//!   cargo run --release -p melvor-game --example farming -- <frame.png>
//!   (DUMP=1 prints every line of the page read)

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_game::farming::timer_seconds;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("ui scale: {:.3} (measured {:?})", g.ui()?, g.measured_scale);
    println!("badges: {:?}", g.badges(&["Farming", "Ranching"])?);
    println!("farm tabs: {:?}", g.read_farm_tabs()?);
    let lines = g.farm_lines()?;
    if std::env::var("DUMP").is_ok() {
        for ln in &lines {
            println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
        }
    }
    println!("green buttons: {:?}", g.green_buttons(0.10, 0.10, 0.95, 0.95)?);
    for (head, product) in g.plot_headers(&lines)? {
        println!("plot at {},{}: {product:?}", head.x, head.cy());
    }
    let timers: Vec<String> =
        lines.iter().filter_map(|ln| timer_seconds(&ln.text).map(|s| format!("{:?} = {s:.0} s", ln.text))).collect();
    println!("timers: {timers:?}");
    g.note_timers("probe")?;
    println!("next ready: {:?}", g.farm.next_ready);
    println!("plot price: {:?}", g.plot_price()?);
    println!("ranch lands: {:#?}", g.ranch_lands()?);
    println!("ranch land for sale: {:?}", g.ranch_land()?);
    Ok(())
}
