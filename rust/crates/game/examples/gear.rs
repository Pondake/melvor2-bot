//! Live: print the bank's gear panel (`gear_panel`) for items, and with `--equip` put each on the loadout
//! selected on the Combat page (`--loadout <name>` selects one first). Saves the last bank frame as gear.png.
//! Stop the other bot first.
//!
//!   cargo run --release -p melvor-game --example gear -- [--loadout Ranged] [--equip] "Air Staff" ...

use anyhow::Result;
use melvor_game::Game;
use melvor_window::{GameWindow, set_dpi_aware};

fn main() -> Result<()> {
    set_dpi_aware();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let equip = args.iter().any(|a| a == "--equip");
    args.retain(|a| a != "--equip");
    let loadout = args.iter().position(|a| a == "--loadout").map(|i| {
        let name = args.get(i + 1).cloned().unwrap_or_default();
        args.drain(i..(i + 2).min(args.len()));
        name
    });
    let mut g = Game::new(GameWindow::default())?;
    println!("ui scale: {:.3}", g.ui()?);
    if let Some(l) = &loadout {
        g.open_combat()?;
        println!("loadout {l}: {}", g.set_loadout(l)?);
    }
    for name in &args {
        g.open_bank()?;
        println!("{name:?}: {:?}", g.gear_panel(name)?);
        g.snap()?.save("gear.png")?;
        g.clear_bank_search()?;
        if equip {
            println!("  equipped: {}", g.equip_gear(name, None)?);
        }
    }
    Ok(())
}
