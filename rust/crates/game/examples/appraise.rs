//! Live: the sale price of items as the price lookup reads it (`appraise_item`: presses "All" in the Sell
//! block, sells nothing). An item without a price keeps its frame as appraise_<name>.png. Only the Bank page and its search change; stop the other bot first.
//!
//!   cargo run --release -p melvor-game --example appraise -- "Oak Log" "Trout"

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    for name in std::env::args().skip(1) {
        let t = std::time::Instant::now();
        let worth = g.appraise_item(&name)?;
        println!("{name:?}: {worth:?} ({:.1} s)", t.elapsed().as_secs_f64());
        if worth.is_none_or(|w| w.0 == 0) && g.bank_select(&name)?.is_some() {
            // No price or no stack: keep the frame and what the Sell block read gave.
            let file = format!("appraise_{}.png", name.replace(' ', "_"));
            g.snap()?.save(&file)?;
            let (rows, offer) = g.sell_rows()?;
            println!("  sell block {offer:?} ({file})");
            for ln in rows {
                println!("    {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
            }
            g.clear_bank_search()?;
        }
    }
    Ok(())
}
