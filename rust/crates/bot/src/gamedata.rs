//! Read-only facts from the game's own data, embedded as JSON in the local `Melvor2.exe` (Python
//! `bot/gamedata.py`). Only what the bot needs is extracted, at runtime, from the user's own install; none of
//! it is kept in the repository. The result is cached in `logs/gamedata.json` in the data folder, keyed on the
//! exe's size and modified time; the cache file is shared with the Python bot (same format).

use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

const APP_ID: u32 = 3218350;
const GAME_EXE: &str = "Melvor2.exe";
const CACHE_VERSION: u64 = 4;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A Thieving NPC or stall as the game defines it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThiefData {
    #[serde(default)]
    pub id: String,
    /// "NPC" or "Stall".
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub xp: Option<f64>,
    /// Milliseconds per attempt.
    #[serde(default)]
    pub interval: Option<f64>,
    /// The max hit on a failed attempt.
    #[serde(default)]
    pub damage: Option<f64>,
    /// Item ids of its rare drops that are Toolbelt items (Fisherman's Raincoat, Chef's Hat).
    #[serde(default)]
    pub uniques: Vec<String>,
}

/// A combat spell as the game defines it, in book order (the order of the spell grid).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpellData {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// "StandardSpells", "AdvancedSpells", ...
    #[serde(default)]
    pub book: String,
    /// The Magic level that unlocks it.
    #[serde(default)]
    pub level: u32,
    /// "Air", "Water", ...
    #[serde(default)]
    pub element: String,
    /// (rune item id without prefix, e.g. "AirRune", per cast).
    #[serde(default)]
    pub runes: Vec<(String, i64)>,
    #[serde(default)]
    pub max_hit: f64,
}

/// A staff or wand.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MagicWeapon {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Magic level needed; 0 when another skill is also required (Slayer weapons are left out).
    #[serde(default)]
    pub level: u32,
    #[serde(default)]
    pub element: String,
    /// Takes the offhand too (staves).
    #[serde(default)]
    pub two_handed: bool,
    /// Flat change of a rune's cost per cast (an Air Wand: ("AirRune", -1)).
    #[serde(default)]
    pub rune_bonus: Vec<(String, i64)>,
}

/// One way to make an item on a recipe page.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipeData {
    /// (item, pieces per make), by display name.
    pub inputs: Vec<(String, i64)>,
    /// (skill, level) it asks for.
    pub levels: Vec<(String, u32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameData {
    /// Display name -> data.
    #[serde(default)]
    pub thieving: BTreeMap<String, ThiefData>,
    #[serde(default)]
    pub spells: Vec<SpellData>,
    #[serde(default)]
    pub magic_weapons: Vec<MagicWeapon>,
    /// Bar -> what one takes, the ore first: "Steel Bar" -> [("Iron Ore", n), ("Coal", n)].
    #[serde(default)]
    pub bars: BTreeMap<String, Vec<(String, i64)>>,
    /// Recipe name -> the ways to make it (Cooking, Herblore, Crafting, ...). The cache file is no longer the old
    /// Python bot's: its "recipes" had another shape.
    #[serde(default, rename = "making")]
    pub recipes: BTreeMap<String, Vec<RecipeData>>,
}

#[derive(Serialize, Deserialize)]
struct Cache {
    key: Vec<u64>,
    data: GameData,
}

/// Loaded once per run, in a thread (a new game build takes ~15 s to read). None until it is done.
#[derive(Debug, Clone, Default)]
pub struct GameDataCell {
    data: Arc<Mutex<Option<Arc<GameData>>>>,
    started: bool,
}

impl GameDataCell {
    /// The facts, or an empty set while they load (the first call starts the load).
    pub fn get(&mut self) -> Arc<GameData> {
        if !self.started {
            self.started = true;
            let cell = self.data.clone();
            std::thread::Builder::new()
                .name("gamedata".into())
                .spawn(move || {
                    let data = load().unwrap_or_default();
                    if let Ok(mut c) = cell.lock() {
                        *c = Some(Arc::new(data));
                    }
                })
                .ok();
        }
        self.data.lock().ok().and_then(|d| d.clone()).unwrap_or_default()
    }
}

fn steam_root() -> Option<PathBuf> {
    let out = Command::new("reg")
        .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let from_reg = text
        .lines()
        .find(|l| l.contains("SteamPath"))
        .and_then(|l| l.split("REG_SZ").nth(1))
        .map(|p| PathBuf::from(p.trim()));
    from_reg.or_else(|| Some(PathBuf::from(r"C:\Program Files (x86)\Steam"))).filter(|p| p.exists())
}

/// Flat "key" "value" pairs of a Valve KeyValues file (the first of each key wins).
fn vdf_pairs(text: &str) -> BTreeMap<String, String> {
    let re = regex::Regex::new(r#""([^"]+)"\s+"([^"]*)""#).unwrap();
    let mut out = BTreeMap::new();
    for c in re.captures_iter(text) {
        out.entry(c[1].to_string()).or_insert_with(|| c[2].to_string());
    }
    out
}

fn manifest_path() -> Option<PathBuf> {
    let root = steam_root()?;
    let mut libraries = vec![root.clone()];
    if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")) {
        let re = regex::Regex::new(r#""path"\s+"([^"]+)""#).unwrap();
        libraries.extend(re.captures_iter(&vdf).map(|c| PathBuf::from(c[1].replace(r"\\", r"\"))));
    }
    libraries.into_iter().map(|l| l.join("steamapps").join(format!("appmanifest_{APP_ID}.acf"))).find(|p| p.exists())
}

pub fn game_exe() -> Option<PathBuf> {
    let manifest = manifest_path()?;
    let kv = vdf_pairs(&std::fs::read_to_string(&manifest).ok()?);
    let exe = manifest.parent()?.join("common").join(kv.get("installdir")?).join(GAME_EXE);
    exe.is_file().then_some(exe)
}

/// The parsed facts, from the cache when the exe has not changed; None when the exe is not found.
pub fn load() -> Option<GameData> {
    let exe = game_exe()?;
    let meta = std::fs::metadata(&exe).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let key = vec![CACHE_VERSION, meta.len(), mtime];
    let cache = melvor_store::data_dir().join("logs").join("gamedata.json");
    if let Ok(text) = std::fs::read_to_string(&cache)
        && let Ok(c) = serde_json::from_str::<Cache>(&text)
        && c.key == key
    {
        return Some(c.data);
    }
    let data = match read_exe(&exe) {
        Ok(d) => d,
        Err(e) => {
            warn!("gamedata: could not read {}: {e:#}", exe.display());
            return None;
        }
    };
    if let Some(dir) = cache.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(&Cache { key, data: data.clone() }) {
        let _ = std::fs::write(&cache, text);
    }
    info!(
        "gamedata: {} thieving targets, {} spells, {} staves and wands, {} bars, {} recipes read from the game",
        data.thieving.len(),
        data.spells.len(),
        data.magic_weapons.len(),
        data.bars.len(),
        data.recipes.len()
    );
    Some(data)
}

fn read_exe(exe: &Path) -> anyhow::Result<GameData> {
    let bytes = std::fs::read(exe)?;
    Ok(parse(&bytes))
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    memchr::memmem::find(&hay[from..], needle).map(|i| i + from)
}

fn rfind(hay: &[u8], needle: &[u8], before: usize) -> Option<usize> {
    memchr::memmem::rfind(&hay[..before.min(hay.len())], needle)
}

/// The JSON object that starts at `start` (a "{"), brace-matched; None when it does not parse.
fn object_at(m: &[u8], start: usize) -> Option<Value> {
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    let end = m.len().min(start + 400_000);
    for i in start..end {
        let c = m[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return serde_json::from_slice(&m[start..=i]).ok();
            }
        }
    }
    None
}

/// The object around `at`: the nearest `"Id": "` before it, and the "{" before that.
fn enclosing(m: &[u8], at: usize) -> Option<Value> {
    let id_at = rfind(m, br#""Id": ""#, at)?;
    object_at(m, rfind(m, b"{", id_at)?)
}

fn display(obj: &Value) -> String {
    let name = match obj.get("DisplayName") {
        Some(Value::Object(map)) => map
            .get("en")
            .or_else(|| map.get("Singular"))
            .or_else(|| map.get("En"))
            .and_then(Value::as_str)
            .or_else(|| map.values().find_map(Value::as_str))
            .map(str::to_string),
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    name.filter(|n| !n.is_empty()).unwrap_or_else(|| obj.get("Id").and_then(Value::as_str).unwrap_or("").to_string())
}

fn bare(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

/// Whether the item with this id is a Toolbelt item: its own object (the Id followed by its DisplayName)
/// names the Toolbelt capability.
fn is_toolbelt(m: &[u8], item_id: &str, cache: &mut BTreeMap<String, bool>) -> bool {
    let b = bare(item_id).to_string();
    if let Some(&known) = cache.get(&b) {
        return known;
    }
    let after_re = regex::bytes::Regex::new(r#"^,\s*"DisplayName""#).unwrap();
    let mut found = false;
    'outer: for needle in [format!(r#""Id": "{b}""#), format!(r#""Id": "MelvorBase:{b}""#)] {
        let needle = needle.as_bytes();
        let mut i = find(m, needle, 0);
        while let Some(at) = i {
            let tail = &m[at + needle.len()..(at + needle.len() + 80).min(m.len())];
            if after_re.is_match(tail) {
                found = rfind(m, b"{", at)
                    .and_then(|s| object_at(m, s))
                    .is_some_and(|obj| obj.get("Capabilities").is_some_and(|c| c.to_string().contains("MelvorBase:Toolbelt")));
                break 'outer;
            }
            i = find(m, needle, at + 1);
        }
    }
    cache.insert(b, found);
    found
}

/// Every Thieving NPC and stall with a rare drop table, and which of those drops are Toolbelt items.
pub fn parse(m: &[u8]) -> GameData {
    let mut recipes = Vec::new();
    for kind in ["NPC", "Stall"] {
        let pat = format!(r#""RecipeType": "MelvorBase:{kind}""#);
        let mut i = find(m, pat.as_bytes(), 0);
        while let Some(at) = i {
            if let Some(obj) = enclosing(m, at)
                && obj.get("RareDropTable").is_some_and(|r| !r.is_null())
            {
                recipes.push((kind, obj));
            }
            i = find(m, pat.as_bytes(), at + 1);
        }
    }
    let mut tools = BTreeMap::new();
    let mut thieving = BTreeMap::new();
    for (kind, obj) in recipes {
        let rares: Vec<String> = obj
            .get("RareDropTable")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|d| d.get("Item").and_then(Value::as_str)).map(str::to_string).collect())
            .unwrap_or_default();
        let uniques = rares.into_iter().filter(|r| !r.is_empty() && is_toolbelt(m, r, &mut tools)).collect();
        let num = |k: &str| obj.get(k).and_then(Value::as_f64);
        thieving.insert(
            display(&obj),
            ThiefData {
                id: obj.get("Id").and_then(Value::as_str).unwrap_or("").to_string(),
                kind: kind.to_string(),
                location: bare(obj.get("Category").and_then(Value::as_str).unwrap_or("")).to_string(),
                xp: num("BaseExperience"),
                interval: num("BaseInterval"),
                damage: num("Damage"),
                uniques,
            },
        );
    }
    let (spells, magic_weapons) = parse_magic(m);
    GameData { thieving, spells, magic_weapons, bars: parse_bars(m), recipes: parse_recipes(m) }
}

/// Things that grow, burn or are ground have ingredients too, but no recipe page: "Normal Log" takes a Normal Log.
const NO_RECIPE_PAGE: &[&str] = &["Allotments", "Herbs", "Trees", "Flowers", "Orchard", "MillFarm", "TheMill", "CompostBins", "Logs"];

/// Every recipe with its ingredients and the levels it asks for.
fn parse_recipes(m: &[u8]) -> BTreeMap<String, Vec<RecipeData>> {
    let mut out: BTreeMap<String, Vec<RecipeData>> = BTreeMap::new();
    let pat = br#""Ingredients": {"#;
    let mut i = find(m, pat, 0);
    while let Some(at) = i {
        i = find(m, pat, at + 1);
        let Some(obj) = enclosing(m, at) else { continue };
        let category = bare(obj.get("Category").and_then(Value::as_str).unwrap_or(""));
        let Some(items) = obj.pointer("/Ingredients/Items").and_then(Value::as_array) else { continue };
        if category.is_empty() || NO_RECIPE_PAGE.contains(&category) {
            continue;
        }
        let inputs: Vec<(String, i64)> = items
            .iter()
            .filter_map(|i| Some((melvor_save::display_name(i.get("Item")?.as_str()?), i.get("Quantity")?.as_i64()?)))
            .collect();
        let levels = obj
            .get("Requirements")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|r| r.get("Data"))
                    .filter(|d| d.get("IsOr").and_then(Value::as_bool) != Some(true))
                    .filter_map(|d| Some((bare(d.pointer("/Component/Entity")?.as_str()?).to_string(), d.get("Level")?.as_u64()? as u32)))
                    .collect()
            })
            .unwrap_or_default();
        let recipe = RecipeData { inputs, levels };
        let ways = out.entry(display(&obj)).or_default();
        if !recipe.inputs.is_empty() && !ways.contains(&recipe) {
            ways.push(recipe);
        }
    }
    out.retain(|_, ways| !ways.is_empty());
    out
}

/// The smelting recipes: every bar and its ingredients.
fn parse_bars(m: &[u8]) -> BTreeMap<String, Vec<(String, i64)>> {
    let mut bars = BTreeMap::new();
    let re = regex::bytes::Regex::new(r#""Category": "MelvorBase:Smelting""#).unwrap();
    for c in re.find_iter(m) {
        let Some(obj) = enclosing(m, c.start()) else { continue };
        let name = display(&obj);
        let Some(items) = obj.pointer("/Ingredients/Items").and_then(Value::as_array).filter(|_| name.ends_with(" Bar")) else { continue };
        let items: Vec<(String, i64)> = items
            .iter()
            .filter_map(|i| Some((melvor_save::display_name(i.get("Item")?.as_str()?), i.get("Quantity")?.as_i64()?)))
            .collect();
        if !items.is_empty() {
            bars.entry(name).or_insert(items);
        }
    }
    bars
}

/// The level a requirement list asks of `skill` ("Magic"); None when it names none.
fn level_of(reqs: Option<&Value>, skill: &str) -> Option<u32> {
    reqs?.as_array()?.iter().find_map(|r| {
        let data = r.get("Data")?;
        let entity = data.get("Component")?.get("Entity")?.as_str()?;
        (bare(entity) == skill).then(|| data.get("Level").and_then(Value::as_u64).unwrap_or(0) as u32)
    })
}

fn other_skill(reqs: Option<&Value>, skill: &str) -> bool {
    reqs.and_then(Value::as_array).is_some_and(|a| {
        a.iter().any(|r| {
            r.pointer("/Data/Component/Entity").and_then(Value::as_str).is_some_and(|e| bare(e) != skill)
        })
    })
}

/// Every spell of every book (in the order the game lists them) and every staff and wand.
fn parse_magic(m: &[u8]) -> (Vec<SpellData>, Vec<MagicWeapon>) {
    let mut spells = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let book_re = regex::bytes::Regex::new(r#""Book": "MelvorBase:(\w+)""#).unwrap();
    for c in book_re.captures_iter(m) {
        let at = c.get(0).map_or(0, |g| g.start());
        let Some(obj) = enclosing(m, at) else { continue };
        let id = obj.get("Id").and_then(Value::as_str).unwrap_or("").to_string();
        if id.is_empty() || obj.get("RuneCosts").is_none() || !seen.insert(id.clone()) {
            continue;
        }
        let runes = obj
            .get("RuneCosts")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|r| Some((bare(r.get("Item")?.as_str()?).to_string(), r.get("Quantity")?.as_i64()?)))
                    .collect()
            })
            .unwrap_or_default();
        let max_hit = obj
            .pointer("/Stats/Stats")
            .and_then(Value::as_array)
            .and_then(|a| a.iter().find(|s| s.get("Stat").and_then(Value::as_str) == Some("MelvorBase:SpellMaxHit")))
            .and_then(|s| s.get("Value").and_then(Value::as_f64))
            .unwrap_or(0.0);
        spells.push(SpellData {
            name: display(&obj),
            book: bare(&String::from_utf8_lossy(&c[1])).to_string(),
            level: level_of(obj.get("UnlockRequirements"), "Magic").unwrap_or(1),
            element: bare(obj.get("Element").and_then(Value::as_str).unwrap_or("")).to_string(),
            runes,
            max_hit,
            id,
        });
    }
    let mut weapons = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let type_re = regex::bytes::Regex::new(r#""Type": "MelvorBase:(Staff|Wand)""#).unwrap();
    for c in type_re.captures_iter(m) {
        let at = c.get(0).map_or(0, |g| g.start());
        let Some(obj) = enclosing(m, at) else { continue };
        let id = obj.get("Id").and_then(Value::as_str).unwrap_or("").to_string();
        let Some(eq) = obj.pointer("/Capabilities/MelvorBase:Equipment") else { continue };
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let reqs = eq.get("Requirements");
        let level = if other_skill(reqs, "Magic") { 0 } else { level_of(reqs, "Magic").unwrap_or(1) };
        let element = obj
            .pointer("/Capabilities/MelvorBase:Weapon/Elements/0")
            .and_then(Value::as_str)
            .map(|e| bare(e).to_string())
            .unwrap_or_default();
        let rune_bonus = eq
            .pointer("/Bonuses/Component")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|b| b.pointer("/Stat/Name").and_then(Value::as_str) == Some("FlatRuneCost"))
                    .filter_map(|b| {
                        let rune = b.pointer("/LocalContext/Rune")?.as_str()?;
                        Some((bare(rune).to_string(), b.get("Value")?.as_f64()? as i64))
                    })
                    .collect()
            })
            .unwrap_or_default();
        weapons.push(MagicWeapon {
            name: display(&obj),
            level,
            element,
            two_handed: eq.get("OccupiesSlots").and_then(Value::as_array).is_some_and(|a| !a.is_empty()),
            rune_bonus,
            id,
        });
    }
    (spells, weapons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_thieving_targets_and_their_toolbelt_uniques() {
        // Made-up names: the shape of the game's embedded data, none of its content.
        let blob = br#"xx {"Id": "MelvorBase:TestHat", "DisplayName": {"en": "Test Hat"}, "Capabilities": {"T": "MelvorBase:Toolbelt"}}
            {"Id": "MelvorBase:TestCoin", "DisplayName": {"en": "Test Coin"}, "Capabilities": {}}
            {"Id": "MelvorBase:TestNpc", "DisplayName": {"en": "Test Npc"}, "RecipeType": "MelvorBase:NPC",
             "Category": "MelvorBase:TestTown", "BaseExperience": 12, "BaseInterval": 3000, "Damage": 40,
             "RareDropTable": [{"Item": "MelvorBase:TestHat"}, {"Item": "MelvorBase:TestCoin"}]}
            {"Id": "MelvorBase:NoRares", "RecipeType": "MelvorBase:Stall", "RareDropTable": null} yy"#;
        let data = parse(blob);
        assert_eq!(data.thieving.len(), 1);
        let npc = &data.thieving["Test Npc"];
        assert_eq!(npc.location, "TestTown");
        assert_eq!((npc.xp, npc.interval, npc.damage), (Some(12.0), Some(3000.0), Some(40.0)));
        assert_eq!(npc.uniques, vec!["MelvorBase:TestHat".to_string()]);
    }

    #[test]
    fn reads_spells_and_magic_weapons() {
        // Made-up names: the shape of the game's embedded data, none of its content.
        let blob = br#"{"Id": "MelvorBase:TestBolt", "DisplayName": "Test Bolt", "Book": "MelvorBase:StandardSpells",
              "Element": "MelvorBase:Air", "Stats": {"Stats": [{"Stat": "MelvorBase:SpellMaxHit", "Value": 25}]},
              "RuneCosts": [{"Item": "MelvorBase:AirRune", "Quantity": 2}, {"Item": "MelvorBase:MindRune", "Quantity": 1}],
              "UnlockRequirements": [{"Type": "MelvorBase:Level", "Data": {"Component": {"Entity": "MelvorBase:Magic"}, "Level": 5}}]}
            {"Id": "TestWand", "DisplayName": {"Singular": "Test Wand", "Plural": "Test Wands"}, "Capabilities": {
              "MelvorBase:Equipment": {"Type": "MelvorBase:Weapon", "OccupiesSlots": null,
                "Requirements": [{"Type": "MelvorBase:Level", "Data": {"Component": {"Entity": "MelvorBase:Magic"}, "Level": 1}}],
                "Bonuses": {"Component": [{"Stat": {"Name": "FlatRuneCost"}, "Value": -1, "LocalContext": {"Rune": "MelvorBase:AirRune"}}]}},
              "MelvorBase:Weapon": {"Type": "MelvorBase:Wand", "Elements": ["MelvorBase:Air"]}}}
            {"Id": "TestStaff", "DisplayName": {"Singular": "Test Staff"}, "Capabilities": {
              "MelvorBase:Equipment": {"Type": "MelvorBase:Weapon", "OccupiesSlots": ["MelvorBase:Offhand"],
                "Requirements": [{"Type": "MelvorBase:Level", "Data": {"Component": {"Entity": "MelvorBase:Magic"}, "Level": 75}},
                                 {"Type": "MelvorBase:Level", "Data": {"Component": {"Entity": "MelvorBase:Slayer"}, "Level": 65}}]},
              "MelvorBase:Weapon": {"Type": "MelvorBase:Staff", "Elements": ["MelvorBase:Fire"]}}}"#;
        let (spells, weapons) = parse_magic(blob);
        assert_eq!(spells.len(), 1);
        let s = &spells[0];
        assert_eq!((s.name.as_str(), s.book.as_str(), s.level, s.element.as_str()), ("Test Bolt", "StandardSpells", 5, "Air"));
        assert_eq!(s.runes, vec![("AirRune".to_string(), 2), ("MindRune".to_string(), 1)]);
        assert_eq!(s.max_hit, 25.0);
        assert_eq!(weapons.len(), 2);
        assert_eq!((weapons[0].name.as_str(), weapons[0].level, weapons[0].two_handed), ("Test Wand", 1, false));
        assert_eq!(weapons[0].rune_bonus, vec![("AirRune".to_string(), -1)]);
        assert_eq!((weapons[1].level, weapons[1].two_handed, weapons[1].element.as_str()), (0, true, "Fire"));
    }

    #[test]
    fn reads_the_bars() {
        // Made-up names: the shape of the game's embedded data, none of its content.
        let blob = br#"{"Id": "TestBar", "DisplayName": "Test Bar", "Category": "MelvorBase:Smelting", "Ingredients": {
              "Items": [{"Item": "MelvorBase:TestOre", "Quantity": 2}, {"Item": "MelvorBase:Coal", "Quantity": 7}], "Currencies": []}}
            {"Id": "TestGlass", "DisplayName": "Test Glass", "Category": "MelvorBase:Smelting", "Ingredients": {"Items": []}}"#;
        let bars = parse_bars(blob);
        assert_eq!(bars.len(), 1);
        assert_eq!(bars["Test Bar"], vec![("Test Ore".to_string(), 2), ("Coal".to_string(), 7)]);
    }

    #[test]
    fn reads_recipes_with_every_ingredient() {
        // Made-up names: the shape of the game's embedded data, none of its content.
        let blob = br#"{"Id": "TestPie", "DisplayName": "Test Pie", "Category": "MelvorBase:Pies", "Ingredients": {
              "Items": [{"Item": "MelvorBase:TestDough", "Quantity": 1}, {"Item": "MelvorBase:TestFruit", "Quantity": 2}], "Currencies": []},
              "Requirements": [{"Type": "MelvorBase:Level", "Data": {"Component": {"Entity": "MelvorBase:Cooking"}, "Level": 50, "IsOr": false}}]}
            {"Id": "TestFruit", "DisplayName": "Test Fruit", "Category": "MelvorBase:Orchard", "Ingredients": {
              "Items": [{"Item": "MelvorBase:TestSeed", "Quantity": 3}]}}"#;
        let r = parse_recipes(blob);
        assert_eq!(r.len(), 1);
        assert_eq!(r["Test Pie"][0].inputs, vec![("Test Dough".to_string(), 1), ("Test Fruit".to_string(), 2)]);
        assert_eq!(r["Test Pie"][0].levels, vec![("Cooking".to_string(), 50)]);
    }

    #[test]
    fn python_cache_format_reads() {
        let text = r#"{"key": [1, 10, 20], "data": {"thieving": {"A": {"id": "x", "kind": "NPC", "location": "L",
            "xp": 5, "interval": 3000, "damage": null, "uniques": ["MelvorBase:Y"]}}}}"#;
        let c: Cache = serde_json::from_str(text).unwrap();
        assert_eq!(c.key, vec![1, 10, 20]);
        assert_eq!(c.data.thieving["A"].uniques, vec!["MelvorBase:Y".to_string()]);
    }
}
