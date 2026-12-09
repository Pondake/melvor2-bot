//! Parse the game's exe the Rust way and compare with the cache the Python bot wrote (read-only).
fn main() -> anyhow::Result<()> {
    let exe = melvor_bot::gamedata::game_exe().ok_or_else(|| anyhow::anyhow!("game exe not found"))?;
    let t = std::time::Instant::now();
    let rust = melvor_bot::gamedata::parse(&std::fs::read(&exe)?);
    println!("parsed {} targets in {:.1} s", rust.thieving.len(), t.elapsed().as_secs_f64());
    let cache = melvor_store::data_dir().join("logs").join("gamedata.json");
    let py: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(cache)?)?;
    let py: melvor_bot::gamedata::GameData = serde_json::from_value(py["data"].clone())?;
    println!("python cache {} targets, equal: {}", py.thieving.len(), py == rust);
    for (k, v) in &rust.thieving {
        if py.thieving.get(k) != Some(v) {
            println!("differs: {k}");
        }
    }
    Ok(())
}
