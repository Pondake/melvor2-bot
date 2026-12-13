//! Live: print the stance buttons and the current stance, click <name>, print the stance again. Saves
//! stance_before.png and stance_after.png. Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example stance -- Block

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let name = std::env::args().nth(1).unwrap_or_else(|| "Block".into());
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    g.open_combat()?;
    println!("stance now: {:?}", g.current_stance()?);
    for b in g.stance_buttons()? {
        println!("button {:?} at {},{} {}x{}", b.text, b.x, b.y, b.w, b.h);
    }
    g.snap()?.save("stance_before.png")?;
    println!("set: {}", g.set_stance(&name)?);
    std::thread::sleep(std::time::Duration::from_secs(1));
    println!("stance after: {:?}", g.current_stance()?);
    g.snap()?.save("stance_after.png")?;
    Ok(())
}
