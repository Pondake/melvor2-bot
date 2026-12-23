//! Parse the game's exe the Rust way and compare with the cache the Python bot wrote (read-only).
fn main() -> anyhow::Result<()> {
    let exe = melvor_bot::gamedata::game_exe().ok_or_else(|| anyhow::anyhow!("game exe not found"))?;
    let t = std::time::Instant::now();
    let rust = melvor_bot::gamedata::parse(&std::fs::read(&exe)?);
    println!("parsed {} targets in {:.1} s", rust.thieving.len(), t.elapsed().as_secs_f64());
    for s in rust.spells.iter().take(8) {
        println!("spell {} {} lvl {} {} {:?} max {}", s.book, s.name, s.level, s.element, s.runes, s.max_hit);
    }
    for w in rust.magic_weapons.iter().take(14) {
        println!("weapon {} lvl {} {} 2h {} {:?}", w.name, w.level, w.element, w.two_handed, w.rune_bonus);
    }
    println!("{} recipes, {} bars", rust.recipes.len(), rust.bars.len());
    for n in ["Apple Pie", "Magic Potion P1-A", "Molten Glass", "Air Rune", "Adamant Arrows"] {
        println!("recipe {n}: {:?}", rust.recipes.get(n));
    }
    println!("{} spells, {} weapons", rust.spells.len(), rust.magic_weapons.len());
    let cache = melvor_store::data_dir().join("logs").join("gamedata.json");
    let py: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(cache)?)?;
    let py: melvor_bot::gamedata::GameData = serde_json::from_value(py["data"].clone())?;
    println!("cached {} targets, equal: {}", py.thieving.len(), py.thieving == rust.thieving);
    for (k, v) in &rust.thieving {
        if py.thieving.get(k) != Some(v) {
            println!("differs: {k}");
        }
    }
    Ok(())
}
