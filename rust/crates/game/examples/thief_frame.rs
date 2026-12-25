//! The targets of the Thieving page read from a saved frame.
//!
//!   cargo run --release -p melvor-game --example thief_frame -- <frame.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let frame = std::env::args().nth(1).context("frame path")?;
    let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
    println!("{:?}", g.read_vitals()?);
    let (_, eat) = g.eat_header()?;
    if let Some(e) = eat {
        for (dx, up, w, h) in [(800, 22, 700, 44), (560, 22, 420, 44), (480, 18, 260, 36)] {
            let x = (e.cx() - g.px(dx as f64)?).max(0);
            let (y, w, h) = (e.cy() - g.px(up as f64)?, g.px(w as f64)?, g.px(h as f64)?);
            println!("eat {} {} white {:?}", e.cx(), e.cy(), g.read_white_text(x, y, w, h)?);
        }
    }
    for t in g.thieving_targets("")? {
        println!("{:<20} {:?}% xp {:?} {:?}s active {}", t.name, t.success, t.xp, t.seconds, t.active);
    }
    for ln in g.read_union(0.10, 0.12, 0.61, 0.96)? {
        println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
    Ok(())
}
