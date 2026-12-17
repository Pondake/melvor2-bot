//! Live: open a page, click points (frame px) and save the frame after each click as <prefix>-<n>.png, and
//! print the OCR lines of a region. Posted clicks only; stop the other bot first. For looking at screens the
//! bot does not handle yet.
//!
//!   cargo run --release -p melvor-game --example click_look -- <page> <prefix> [x,y ...]
//!
//! The page "Shop:Fishing" is a category of the Shop.

use anyhow::{Context, Result, bail};
use melvor_game::Game;
use melvor_ocr::Line;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let page = args.first().context("page")?;
    let prefix = args.get(1).context("prefix")?;
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    let opened = if let Some(category) = page.strip_prefix("Shop:") {
        g.open_shop_category(category, 1.2)?
    } else if page == "Combat" {
        g.open_combat()?
    } else if page == "-" {
        true
    } else {
        g.open_skill(page)?
    };
    if !opened {
        bail!("{page} did not open");
    }
    g.snap()?.save(format!("{prefix}-0.png"))?;
    for (n, pt) in args.iter().skip(2).enumerate() {
        let (x, y) = pt.split_once(',').context("x,y")?;
        let (x, y): (i32, i32) = (x.parse()?, y.parse()?);
        let line = Line { text: format!("point {x},{y}"), x: x - 2, y: y - 2, w: 4, h: 4 };
        g.click(&line, "look", 1.2, false)?;
        g.snap()?.save(format!("{prefix}-{}.png", n + 1))?;
    }
    println!("saved {prefix}-*.png");
    Ok(())
}
