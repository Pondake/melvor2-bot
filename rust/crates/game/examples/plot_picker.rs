//! Live: open a Farming tab, save it, open the product picker of its first plot, save that and close it again. Nothing is
//! chosen or planted. Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example plot_picker -- "Compost Bins" tab.png picker.png

use std::time::Duration;

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_game::farming::PICKER_SELECT_DX;
use melvor_game::text::find;
use melvor_ocr::Line;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (tab, page, picker) = (args.first().context("tab")?, args.get(1).context("path")?, args.get(2).context("path")?);
    let mut g = Game::new(GameWindow::default())?;
    g.open_skill("Farming")?;
    let row = g.read_union(0.08, 0.04, 0.85, 0.24)?;
    let head = find(&row, tab, 0.85).cloned().context("tab not found")?;
    g.click(&head, "tab", 1.0, false)?;
    g.snap()?.save(page)?;
    let lines = g.farm_lines()?;
    for l in &lines {
        println!("{:>5} {:>5} {:>4} {:>3}  {}", l.x, l.y, l.w, l.h, l.text);
    }
    let heads = g.plot_headers(&lines)?;
    println!("{heads:?}");
    let (head, _) = heads.first().context("no plot")?.clone();
    let select = Line { x: head.x + g.px(PICKER_SELECT_DX)? - 4, w: 8, ..head };
    g.click(&select, "open the picker", 1.0, false)?;
    std::thread::sleep(Duration::from_millis(500));
    g.snap()?.save(picker)?;
    g.click(&select, "close the picker", 0.5, false)?;
    Ok(())
}
