//! Does the save (or the copy given as an argument) read, and would it pass as a new format version? Read-only.
//! `cargo run --release -p melvor-save --example check [-- <file>]`

use anyhow::{Context, Result};
use melvor_save::{Save, decompress, find_save};

fn main() -> Result<()> {
    let path = std::env::args().nth(1).map(Into::into).or_else(find_save).context("no save found")?;
    let mut raw = decompress(&std::fs::read(&path)?);
    println!("{}: version {}", path.display(), i32::from_le_bytes(raw[..4].try_into()?));
    raw[..4].copy_from_slice(&9999i32.to_le_bytes()); // read as a version nobody has seen
    let save = Save::parse(&raw)?;
    println!("passes the check: {} levels, {} stacks, {} hp", save.header.total_level, save.bank()?.len(), save.hp()?);
    println!("food: {:?}, potion: {:?}", save.selected_food("Combat")?, save.combat_potion());
    println!("worn: {:?}", save.equipped()?);
    for (skill, slot, item, n) in save.toolbelt() {
        println!("toolbelt: {skill} {slot}: {item} x{n}");
    }
    Ok(())
}
