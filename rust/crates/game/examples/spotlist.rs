//! Live: open the Fishing page with the location popup closed, save the frame, open the "Select Priority
//! Fish" dropdown, save again and print what OCR reads, then close it. Only view changes; stop the other
//! bot first.
//!
//!   cargo run --release -p melvor-game --example spotlist -- <out.png>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_ocr::Line;
use melvor_window::{GameWindow, set_dpi_aware};

fn dump(lines: &[Line]) {
    for ln in lines {
        println!("{:>5} {:>5} {:>4} {:>3}  {}", ln.x, ln.y, ln.w, ln.h, ln.text);
    }
}

fn main() -> Result<()> {
    set_dpi_aware();
    let out = std::env::args().nth(1).context("output path")?;
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    if !g.open_skill("Fishing")? {
        anyhow::bail!("Fishing page did not open");
    }
    g.location_popup(false)?;
    std::thread::sleep(std::time::Duration::from_secs(1));
    g.snap()?.save(out.replace(".png", "_closed.png"))?;
    let lines = g.read(0.60, 0.10, 1.0, 0.95, 1.0)?;
    dump(&lines);
    let Some(cur) = g.current_spot_line()? else { anyhow::bail!("no spot dropdown") };
    println!("spot dropdown: {cur:?}");
    g.click(&cur, "open spot list", 1.2, false)?;
    g.snap()?.save(&out)?;
    println!("---- list open");
    dump(&g.read(0.40, 0.05, 1.0, 0.98, 1.0)?);
    g.click(&cur, "close spot list", 1.0, false)?;
    Ok(())
}
