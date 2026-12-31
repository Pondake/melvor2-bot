//! The Grain Mill, live: what is read, and with an amount a deposit of the selected product's input. "start" instead of an amount
//! starts a mill that stands still. Stop the bot first.
//!
//!   cargo run --release -p melvor-game --example mill -- [amount|start] [folder]
//!
//! `folder`: where the frames of a failed deposit and of the end go.

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_game::mill::mill_input;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut g = Game::new(GameWindow::default())?;
    g.logs_dir = args.get(1).map(Into::into);
    println!("open: {}", g.open_mill()?);
    let view = g.read_mill()?;
    for i in &view.inputs {
        println!("input {:<12} stored {:?} of {:?}, bank {:?}, box {:?}, deposit {:?}", i.name, i.stored, i.cap, i.bank, i.amount_box, i.deposit);
    }
    let product = view.selected().context("no product selected")?.name.clone();
    println!("selected: {product}");
    println!("running: {:?}, toggle in sight: {}", view.running, view.toggle.is_some());
    if args.first().is_some_and(|a| a == "start") {
        if view.running == Some(false) {
            println!("running after: {:?}", g.mill_toggle(view.toggle.as_ref())?);
        }
    } else if let Some(amount) = args.first() {
        let name = mill_input(&product).context("no input known")?;
        let input = view.input(name).context("input not on the page")?.clone();
        println!("stored after: {:?}", g.mill_deposit(&input, amount.parse()?)?);
    }
    g.keep_picture("mill_after.png");
    Ok(())
}
