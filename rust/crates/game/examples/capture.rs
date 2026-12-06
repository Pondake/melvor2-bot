//! Live: open a page and save the frame, for the read-only examples (farming, shop). Only view changes:
//! a skill page from the sidebar, or the Shop with one of its categories. Stop the other bot first.
//!
//!   cargo run --release -p melvor-game --example capture -- <page> <out.png> [shop category]

use anyhow::{Context, Result, bail};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let page = args.first().context("page")?;
    let out = args.get(1).context("output path")?;
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    let opened = if page == "Shop" {
        let ok = g.open_shop()?;
        if ok && let Some(cat) = args.get(2) {
            match g.shop_category(cat)? {
                Some(line) => {
                    g.click(&line, "shop category", 1.0, false)?;
                    true
                }
                None => false,
            }
        } else {
            ok
        }
    } else {
        g.open_skill(page)?
    };
    if !opened {
        bail!("{page} did not open");
    }
    std::thread::sleep(std::time::Duration::from_secs(1));
    g.snap()?.save(out)?;
    println!("saved {out}");
    Ok(())
}
