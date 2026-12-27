//! Live: open every piece of a container in the bank and close the dialog, then look up another item to prove the bank
//! takes clicks again. Stop the bot first. A dialog without a readable Confirm is kept as item_opened.png.
//!
//!   cargo run --release -p melvor-game --example open_container -- "Eagle Nest" "Garlic" [picture folder]

use anyhow::{Context, Result};
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut args = std::env::args().skip(1);
    let name = args.next().context("container name")?;
    let other = args.next().context("item to look up afterwards")?;
    let mut g = Game::new(GameWindow::default())?;
    g.logs_dir = args.next().map(Into::into);
    println!("opened: {:?}", g.open_items(&name)?);
    println!("dialog still there: {}", g.confirm_item_opened()?.is_some());
    println!("{other} found: {}", g.open_bank()? && g.bank_select(&other)?.is_some());
    g.clear_bank_search()
}
