//! The spell grid. With a frame: find "Standard Spells" and print which of the first cells is green (the
//! selected spell). Live: select spell <index> (book order) on the loadout selected now; stop the other bot
//! first.
//!
//!   cargo run --release -p melvor-game --example spells -- <frame.png>
//!   cargo run --release -p melvor-game --example spells -- --select <index> <name>

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_game::combat::{spell_cell, spell_cell_green, style_from_lines, words_only};
use melvor_window::{GameWindow, ImageSource, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--select") {
        let index: usize = args.get(1).context("index")?.parse()?;
        let name = args.get(2).cloned().unwrap_or_else(|| format!("spell {index}"));
        let mut g = Game::new(GameWindow::default())?;
        println!("ui scale: {:.3}", g.ui()?);
        g.open_combat()?;
        println!("selected: {}", g.select_spell(index, &name)?);
        g.snap()?.save("spells.png")?;
        return Ok(());
    }
    let mut g = Game::new(ImageSource::open(args.first().context("frame")?.as_ref())?)?;
    println!("ui scale: {:.3}", g.ui()?);
    let px = g.px_fn()?;
    println!("combat style: {:?}", style_from_lines(&g.read_union(0.24, 0.18, 0.40, 0.32)?, &px));
    let lines = g.read_union(0.22, 0.16, 0.42, 0.34)?;
    let Some(std) = lines.iter().find(|l| l.text.contains("Standard")).map(|l| words_only(l, "Standard")) else { return Ok(()) };
    println!("button {:?} at x {} w {}", std.text, std.x, std.w);
    let img = g.snap()?;
    for i in 0..8 {
        let (x, y) = spell_cell(&std, i, &px);
        println!("cell {i} at {x},{y}: green {}", spell_cell_green(&img, x, y, &px));
    }
    Ok(())
}
