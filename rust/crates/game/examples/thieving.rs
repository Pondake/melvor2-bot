//! Live, read-only: open the Thieving page and print what the bot reads there (HP and food, the
//! location, the NPC and stall cards, the HP bar markers). Only view changes; stop the other bot first.
//! With a frame path: read that saved frame instead.
//!
//!   cargo run --release -p melvor-game --example thieving [-- <frame.png>]

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{FrameSource, GameWindow, ImageSource, set_dpi_aware};

fn report<S: FrameSource>(g: &mut Game<S>) -> Result<()> {
    let v = g.read_vitals()?;
    println!("vitals: {v:?}");
    println!("location: {:?}", g.thieving_location()?);
    if std::env::var("DUMP").is_ok() {
        for ln in g.read_union(0.10, 0.12, 0.61, 0.96)? {
            println!("  {:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
        }
    }
    for t in g.thieving_targets("")? {
        println!(
            "  {:<20} success {:?} xp {:?} secs {:?} active {} rate {:.2} button {:?}",
            t.name,
            t.success,
            t.xp,
            t.seconds,
            t.active,
            t.rate(3.0),
            t.button.text
        );
    }
    if let Some(m) = v.hp_max {
        println!("markers (auto-eat, max hit): {:?}", g.hp_markers(v.hp, m)?);
        let fill = g.hp_fill("thieving")?;
        println!("bar extent: {:?}  fill {fill:?}", g.bar_extent);
    }
    Ok(())
}

fn main() -> Result<()> {
    set_dpi_aware();
    match std::env::args().nth(1) {
        Some(frame) => {
            let mut g = Game::new(ImageSource::open(frame.as_ref())?)?;
            println!("ui scale: {:.3}", g.ui()?);
            report(&mut g)
        }
        None => {
            let mut g = Game::new(GameWindow::default())?;
            println!("ui scale: {:.3}", g.ui()?);
            if !g.open_skill("Thieving")? {
                anyhow::bail!("Thieving page did not open");
            }
            g.close_thieving_locations()?;
            g.snap()?.save("thieving_live.png")?;
            report(&mut g)
        }
    }
}
