//! Live: the sale price of items as the price lookup reads it (`appraise_item`: presses "All" in the Sell
//! block, sells nothing). Only the Bank page and its search change; stop the other bot first.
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
        println!("{name:?}: {:?} ({:.1} s)", g.appraise_item(&name)?, t.elapsed().as_secs_f64());
    }
    Ok(())
}
