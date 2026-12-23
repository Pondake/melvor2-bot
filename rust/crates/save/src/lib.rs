//! Read the game's own save file: state without OCR (levels, bank, current action, food, HP).
//!
//! Read-only: the file is read into memory with sharing on and never opened for writing. The format
//! is described in `rust/SAVE_FORMAT.md`. The game rewrites the save about every 10 s, so values can
//! be that old; the screen stays the source for anything within a fight or a click sequence.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

/// Save format versions this reader was checked against (the game's `SaveVersion` enum value).
/// 33 = Alpha 0.11.8, 34 = 0.11.9 (same layout). A newer version is read only when it passes `Save::check`:
/// refusing every new number left the bot without the save for a day and a half after 0.11.9.
pub const KNOWN_VERSIONS: &[i32] = &[33, 34];

/// The newest `save_*.sav` of any Steam account under the game's data folder, if there is one.
pub fn find_save() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    let steam = PathBuf::from(appdata).join("Games By Malcs").join("Melvor Idle 2").join("steam");
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for account in std::fs::read_dir(steam).ok()?.flatten() {
        let Ok(saves) = std::fs::read_dir(account.path().join("saves")) else { continue };
        for f in saves.flatten() {
            let path = f.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if !(name.starts_with("save_") && name.ends_with(".sav")) {
                continue; // .bak and .tmp.stmp are the game's backup and half-written copies
            }
            let modified = f.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| modified > *t) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The decompressed save. The game flushes its Brotli stream without closing it, so the stream has
/// no final block: everything up to the end of the input is the data.
pub fn decompress(compressed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(compressed.len() * 16);
    let mut dec = brotli::Decompressor::new(compressed, 1 << 16);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match dec.read(&mut buf) {
            Ok(0) | Err(_) => break, // Err: the unfinished end of the stream
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    out
}

/// A cursor over .NET `BinaryWriter` output: little-endian numbers, strings with a 7-bit length prefix.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len()).context("save: read past the end")?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }

    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.bytes(4)?.try_into()?))
    }

    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.bytes(8)?.try_into()?))
    }

    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.bytes(8)?.try_into()?))
    }

    /// A length as written by `Write(int)`; negative is corrupt.
    pub fn count(&mut self) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 {
            bail!("save: negative length {n}");
        }
        Ok(n as usize)
    }

    pub fn string(&mut self) -> Result<String> {
        let (mut n, mut shift) = (0usize, 0);
        loop {
            let b = self.u8()?;
            n |= ((b & 0x7f) as usize) << shift;
            if b < 0x80 {
                break;
            }
            shift += 7;
            if shift > 28 {
                bail!("save: bad string length");
            }
        }
        Ok(String::from_utf8_lossy(self.bytes(n)?).into_owned())
    }

    /// A length-prefixed region (the game's `WriteInRegion`).
    pub fn region(&mut self) -> Result<Reader<'a>> {
        let n = self.count()?;
        Ok(Reader::new(self.bytes(n)?))
    }
}

/// The header the game writes before the state (also used for its save list).
#[derive(Debug, Clone, Default)]
pub struct Header {
    pub version: i32,
    pub character: String,
    pub gamemode: String,
    /// When the game wrote the save, as Unix seconds (UTC). The file's own modified time lags behind
    /// by about 20 s (Windows updates that metadata lazily), so the age comes from here.
    pub written_unix: f64,
    /// What runs, as the save list shows it: "Thieving" / "Crafting Stall".
    pub active_entity: String,
    pub active_action: String,
    pub total_level: i32,
    pub gp: i64,
    pub slayer_coins: i64,
}

/// One item stack in the bank. `item` is the game's id ("MelvorBase:Glowfin").
#[derive(Debug, Clone)]
pub struct Stack {
    pub item: String,
    pub quantity: i32,
    pub placeholder: bool,
    pub locked: bool,
    pub tab: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Save {
    pub header: Header,
    /// Entity id -> component key -> raw component bytes (for components not decoded yet).
    pub entities: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
}

pub const NS: &str = "MelvorBase:";

impl Save {
    /// Read and decode the save at `path` (read-only, into memory).
    pub fn load(path: &Path) -> Result<Self> {
        let compressed = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        Self::parse(&decompress(&compressed))
    }

    pub fn parse(raw: &[u8]) -> Result<Self> {
        let mut r = Reader::new(raw);
        let version = r.i32()?;
        let known = KNOWN_VERSIONS.contains(&version);
        if !known && version < KNOWN_VERSIONS.iter().copied().max().unwrap_or(0) {
            bail!("save format version {version} is not known to this reader (known: {KNOWN_VERSIONS:?})");
        }
        r.bytes(16)?; // save id
        let character = r.string()?;
        let gamemode = r.string()?;
        let written_unix = dotnet_binary_to_unix(r.i64()?);
        let active_entity = r.string()?;
        r.string()?; // its icon path
        let active_action = r.string()?;
        r.string()?; // its icon path
        let total_level = r.i32()?;
        let gp = r.i64()?;
        let slayer_coins = r.i64()?;
        r.bool()?; // demo
        let header =
            Header { version, character, gamemode, written_unix, active_entity, active_action, total_level, gp, slayer_coins };
        let mut entities = BTreeMap::new();
        for _ in 0..r.count()? {
            let id = r.string()?;
            let mut body = r.region()?;
            let mut comps = BTreeMap::new();
            for _ in 0..body.count()? {
                let key = body.string()?;
                comps.insert(key, body.region()?.data.to_vec());
            }
            entities.insert(id, comps);
        }
        let save = Self { header, entities };
        if !known {
            save.check().with_context(|| format!("save format version {version} is new and does not read like {KNOWN_VERSIONS:?}"))?;
        }
        Ok(save)
    }

    /// Is this version one the reader was checked against? If not, only `check` vouches for it.
    pub fn version_known(&self) -> bool {
        KNOWN_VERSIONS.contains(&self.header.version)
    }

    /// Does a save of an unknown version still have the layout this reader knows? The levels worked out from the xp
    /// must add up to the header's total level, and the bank, the equipment and the Toolbelt must read to plausible
    /// values: a moved or added field breaks at least one of these.
    pub fn check(&self) -> Result<()> {
        let levels = self.skill_levels();
        let sum: u32 = levels.iter().map(|(_, l)| l).sum();
        if levels.len() < 20 || i64::from(sum) != i64::from(self.header.total_level) {
            bail!("{} skills with {sum} levels, the header says {}", levels.len(), self.header.total_level);
        }
        let good = |id: &str| id.starts_with(NS) && id.len() > NS.len();
        let bank = self.bank()?;
        if bank.is_empty() || !bank.iter().all(|s| good(&s.item) && s.quantity >= 0) {
            bail!("the bank does not read");
        }
        if !self.equipped()?.iter().all(|(_, id, _)| good(id)) {
            bail!("the equipment does not read");
        }
        let tools = self.toolbelt();
        if tools.is_empty() || !tools.iter().all(|(_, _, id, qty)| good(id) && *qty >= 0) {
            bail!("the Toolbelt does not read");
        }
        if !(0..=990).contains(&self.hp()?) {
            bail!("the hitpoints do not read");
        }
        for activity in ["Combat", "Thieving"] {
            if self.selected_food(activity)?.is_some_and(|f| !good(&f)) {
                bail!("the food of {activity} does not read");
            }
        }
        Ok(())
    }

    pub fn component(&self, entity: &str, key: &str) -> Option<&[u8]> {
        self.entities.get(&format!("{NS}{entity}"))?.get(key).map(Vec::as_slice)
    }

    /// Experience of every skill that has it, as (skill, xp), in the save's order.
    pub fn skill_xp(&self) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        for (id, comps) in &self.entities {
            if let Some(xp) = comps.get("Experience").and_then(|b| Reader::new(b).f64().ok()) {
                out.push((id.trim_start_matches(NS).to_string(), xp));
            }
        }
        out
    }

    /// Level of every skill, from its xp with the game's standard table, capped at 99.
    pub fn skill_levels(&self) -> Vec<(String, u32)> {
        self.skill_xp().into_iter().map(|(s, xp)| (s, level_for_xp(xp, 99))).collect()
    }

    /// Every stack in the bank, tab by tab (placeholders included, with quantity 0).
    pub fn bank(&self) -> Result<Vec<Stack>> {
        let mut r = Reader::new(self.component("Bank", "Inventory").context("save: no bank inventory")?);
        r.i32()?; // default tab for new items
        let mut out = Vec::new();
        for tab in 0..r.count()? {
            r.i32()?; // max stacks
            r.i32()?; // min stack quantity
            r.i32()?; // max stack quantity
            r.bool()?; // stack combining allowed
            r.bool()?; // same-item stacks allowed
            for _ in 0..r.count()? {
                let quantity = r.i32()?;
                let placeholder = r.bool()?;
                let locked = r.bool()?;
                let item = r.string()?;
                out.push(Stack { item, quantity, placeholder, locked, tab });
            }
            r.string()?; // tab label
            for _ in 0..r.count()? {
                r.bool()?; // is product
                r.bool()?; // is ingredient
                r.string()?; // bank tag
            }
            if r.bool()? {
                r.string()?; // icon item
            }
        }
        Ok(out)
    }

    /// Whether the item was ever found: a bank stack (placeholders too), a Toolbelt slot, or the bank's
    /// statistics. A worn Toolbelt item leaves no placeholder (the Balaclava had no stack at all).
    pub fn ever_had(&self, item_id: &str) -> bool {
        let full = if item_id.starts_with(NS) { item_id.to_string() } else { format!("{NS}{item_id}") };
        if self.bank().is_ok_and(|b| b.iter().any(|s| s.item == full)) {
            return true;
        }
        // A BinaryWriter string: its length first (one byte below 128).
        let mut needle = vec![full.len() as u8];
        needle.extend_from_slice(full.as_bytes());
        self.entities.iter().any(|(ent, comps)| {
            comps.iter().any(|(key, data)| {
                (key == "Toolbelt" || (ent == &format!("{NS}Bank") && key == "Statistics"))
                    && data.windows(needle.len()).any(|w| w == needle.as_slice())
            })
        })
    }

    /// Pieces of an item in the bank (all stacks together), by id or by display name.
    pub fn bank_count(&self, item: &str) -> Result<i64> {
        Ok(self
            .bank()?
            .iter()
            .filter(|s| s.item == item || display_name(&s.item).eq_ignore_ascii_case(item))
            .map(|s| s.quantity as i64)
            .sum())
    }

    /// The food selected for an activity ("Combat", "Thieving", "Agility"), as an item id.
    pub fn selected_food(&self, activity: &str) -> Result<Option<String>> {
        let Some(bytes) = self.component(activity, "Food") else { return Ok(None) };
        let mut r = Reader::new(bytes);
        Ok(if r.bool()? { Some(r.string()?) } else { None })
    }

    /// What the selected Combat loadout wears, as (slot, item id, quantity), slot without the namespace
    /// ("Ammo", "Weapon"). Empty slots are left out; a two-handed weapon also fills "Offhand".
    pub fn equipped(&self) -> Result<Vec<(String, String, i32)>> {
        let mut r = Reader::new(self.component("Combat", "Equipment").context("save: no equipment")?);
        let mut out = Vec::new();
        for _ in 0..r.count()? {
            let slot = r.string()?;
            let mut body = r.region()?;
            let quantity = body.i32()?;
            body.bool()?; // filled by another slot's item (a 2H weapon in Offhand)
            if body.bool()? {
                out.push((slot.trim_start_matches(NS).to_string(), body.string()?, quantity));
            }
        }
        Ok(out)
    }

    /// Every filled Toolbelt slot of every skill: (skill, slot, item id, quantity). Per skill: a count, then per
    /// slot its name and a region (quantity, has item, item id when it has one). Combat's other loadouts follow:
    /// a count, then per loadout its name and a region with the same list of slots. They count too: 4,634 Melee
    /// Potions on the Melee loadout read as none while the Ranged one was selected.
    pub fn toolbelt(&self) -> Vec<(String, String, String, i32)> {
        let mut out = Vec::new();
        for (id, comps) in &self.entities {
            let Some(data) = comps.get("Toolbelt") else { continue };
            let mut r = Reader::new(data);
            let skill = id.trim_start_matches(NS);
            toolbelt_slots(&mut r, skill, &mut out);
            let Ok(loadouts) = r.count() else { continue };
            for _ in 0..loadouts {
                let (Ok(_name), Ok(mut body)) = (r.string(), r.region()) else { break };
                toolbelt_slots(&mut body, skill, &mut out);
            }
        }
        out
    }

    /// What the Combat Potion slot of the selected loadout holds: None when the save does not say, else the item id
    /// and its pieces (None inside for an empty slot).
    #[allow(clippy::option_option)]
    pub fn combat_potion(&self) -> Option<Option<(String, i32)>> {
        let mut slots = Vec::new();
        toolbelt_slots(&mut Reader::new(self.component("Combat", "Toolbelt")?), "Combat", &mut slots);
        Some(slots.into_iter().find(|(_, slot, _, n)| slot == "CombatPotion" && *n > 0).map(|(_, _, item, n)| (item, n)))
    }

    /// Was this Shop upgrade ever bought ("AutoEat2")? The component lists every purchase by its id.
    pub fn shop_bought(&self, id: &str) -> bool {
        let Some(data) = self.component("Shop", "Shop") else { return false };
        let name = format!("{NS}{id}");
        let mut want = vec![name.len() as u8]; // the length before it: "AutoEat2" is not "AutoEat25"
        want.extend_from_slice(name.as_bytes());
        data.windows(want.len()).any(|w| w == want)
    }

    /// The player's current hitpoints (one pool for every activity). The maximum is a computed stat and
    /// is not in the save.
    pub fn hp(&self) -> Result<i32> {
        let mut r = Reader::new(self.component("Combat", "Player").context("save: no player")?);
        r.region()?.i32()
    }
}

impl Header {
    /// Seconds since the game wrote this save.
    pub fn age_seconds(&self) -> f64 {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        now - self.written_unix
    }
}

/// A list of Toolbelt slots: a count, then per slot its name and region. Empty slots are left out.
fn toolbelt_slots(r: &mut Reader, skill: &str, out: &mut Vec<(String, String, String, i32)>) {
    let Ok(n) = r.count() else { return };
    for _ in 0..n {
        let (Ok(slot), Ok(mut body)) = (r.string(), r.region()) else { return };
        let (Ok(quantity), Ok(has)) = (body.i32(), body.bool()) else { return };
        if has && let Ok(item) = body.string() {
            out.push((skill.to_string(), slot.trim_start_matches(NS).to_string(), item, quantity));
        }
    }
}

/// `DateTime.ToBinary()` to Unix seconds. The top two bits are the kind; for local and UTC times the
/// rest is UTC ticks (100 ns since 0001-01-01).
pub fn dotnet_binary_to_unix(v: i64) -> f64 {
    const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
    let ticks = v & 0x3FFF_FFFF_FFFF_FFFF;
    (ticks - UNIX_EPOCH_TICKS) as f64 / 1e7
}

/// "MelvorBase:ThugChiefRing" -> "Thug Chief Ring". The game's own names come from its data files;
/// this is close enough to match the names OCR reads.
pub fn display_name(id: &str) -> String {
    let bare = id.rsplit(':').next().unwrap_or(id);
    let mut out = String::new();
    let chars: Vec<char> = bare.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let split = i > 0
            && ((c.is_uppercase() && (chars[i - 1].is_lowercase() || chars.get(i + 1).is_some_and(|n| n.is_lowercase())))
                || (c.is_ascii_digit() && !chars[i - 1].is_ascii_digit()));
        if split && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push(*c);
    }
    out
}

/// The game's standard xp table: xp needed for `level`.
pub fn xp_for_level(level: u32) -> f64 {
    let (mut sum, mut xp) = (0.0f64, 0.0f64);
    for i in 1..level {
        sum += (i as f64 + 300.0 * 2f64.powf(i as f64 / 7.0)).floor();
        xp = (0.25 * sum).floor();
    }
    xp
}

/// Level for an amount of xp with the standard table.
pub fn level_for_xp(xp: f64, cap: u32) -> u32 {
    let mut level = 1;
    while level < cap && xp >= xp_for_level(level + 1) {
        level += 1;
    }
    level
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xp_table_matches_the_game() {
        assert_eq!(xp_for_level(1), 0.0);
        assert_eq!(xp_for_level(2), 83.0);
        assert_eq!(xp_for_level(10), 1154.0);
        assert_eq!(xp_for_level(99), 13_034_431.0);
        assert_eq!(level_for_xp(0.0, 99), 1);
        assert_eq!(level_for_xp(82.9, 99), 1);
        assert_eq!(level_for_xp(83.0, 99), 2);
        assert_eq!(level_for_xp(2e8, 99), 99);
    }

    #[test]
    fn equipment_slots() {
        fn s(out: &mut Vec<u8>, t: &str) {
            out.push(t.len() as u8);
            out.extend_from_slice(t.as_bytes());
        }
        fn slot(out: &mut Vec<u8>, name: &str, qty: i32, other: bool, item: Option<&str>) {
            s(out, name);
            let mut body = qty.to_le_bytes().to_vec();
            body.push(other as u8);
            body.push(item.is_some() as u8);
            if let Some(i) = item {
                s(&mut body, i);
            }
            out.extend_from_slice(&(body.len() as i32).to_le_bytes());
            out.extend(body);
        }
        // As the game writes it (seen 2026-12-13): count, then per slot its name and a region (quantity,
        // filled by another slot's item, has item, item).
        let mut data = 3i32.to_le_bytes().to_vec();
        slot(&mut data, "MelvorBase:Cape", -1, false, None);
        slot(&mut data, "MelvorBase:Ammo", 597, false, Some("MelvorBase:SteelArrows"));
        slot(&mut data, "MelvorBase:Offhand", -1, true, Some("MelvorBase:MapleBow"));
        let mut save = Save::default();
        save.entities.entry(format!("{NS}Combat")).or_default().insert("Equipment".into(), data);
        let eq = save.equipped().unwrap();
        assert_eq!(eq.len(), 2);
        assert_eq!(eq[0], ("Ammo".to_string(), "MelvorBase:SteelArrows".to_string(), 597));
    }

    #[test]
    fn toolbelt_slots() {
        // As the game writes it (Fishing, 2026-12-13): count, then per slot its name and a region (quantity, has
        // item, item).
        let mut data = 2i32.to_le_bytes().to_vec();
        data.push(24);
        data.extend_from_slice(b"MelvorBase:FishingPotion");
        data.extend_from_slice(&5i32.to_le_bytes());
        data.extend_from_slice(&(-1i32).to_le_bytes());
        data.push(0);
        let item = b"MelvorBase:FishingPotionPIA";
        let mut body = 168i32.to_le_bytes().to_vec();
        body.push(1);
        body.push(item.len() as u8);
        body.extend_from_slice(item);
        data.push(22);
        data.extend_from_slice(b"MelvorBase:FishingTool");
        data.extend_from_slice(&(body.len() as i32).to_le_bytes());
        data.extend(body);
        let mut save = Save::default();
        save.entities.entry(format!("{NS}Fishing")).or_default().insert("Toolbelt".into(), data);
        let tb = save.toolbelt();
        assert_eq!(tb, vec![("Fishing".to_string(), "FishingTool".to_string(), "MelvorBase:FishingPotionPIA".to_string(), 168)]);
    }

    #[test]
    fn toolbelt_counts_every_loadout() {
        fn text(s: &str) -> Vec<u8> {
            let mut d = vec![s.len() as u8];
            d.extend_from_slice(s.as_bytes());
            d
        }
        fn region(body: Vec<u8>) -> Vec<u8> {
            let mut d = (body.len() as i32).to_le_bytes().to_vec();
            d.extend(body);
            d
        }
        fn slots(item: Option<(&str, i32)>) -> Vec<u8> {
            let mut d = 1i32.to_le_bytes().to_vec();
            d.extend(text("MelvorBase:CombatPotion"));
            let mut body = item.map_or(-1, |(_, n)| n).to_le_bytes().to_vec();
            body.push(item.is_some() as u8);
            if let Some((id, _)) = item {
                body.extend(text(id));
            }
            d.extend(region(body));
            d
        }
        let mut data = slots(None); // the selected loadout
        data.extend(1i32.to_le_bytes());
        data.extend(text("MelvorBase:Loadout1"));
        data.extend(region(slots(Some(("MelvorBase:MeleePotionP1A", 4634)))));
        let mut save = Save::default();
        save.entities.entry(format!("{NS}Combat")).or_default().insert("Toolbelt".into(), data);
        let want = ("Combat".to_string(), "CombatPotion".to_string(), "MelvorBase:MeleePotionP1A".to_string(), 4634);
        assert_eq!(save.toolbelt(), vec![want]);
        assert_eq!(save.combat_potion(), Some(None), "the selected loadout's slot is empty");
        let mut data = slots(Some(("MelvorBase:RangedPotionP1A", 160)));
        data.extend(0i32.to_le_bytes());
        save.entities.entry(format!("{NS}Combat")).or_default().insert("Toolbelt".into(), data);
        assert_eq!(save.combat_potion(), Some(Some(("MelvorBase:RangedPotionP1A".to_string(), 160))));
        assert_eq!(Save::default().combat_potion(), None);
    }

    #[test]
    fn shop_purchases_by_id() {
        let mut data = vec![0, 0, 1];
        for (n, id) in [(1464i32, "MelvorBase:BucketofSand"), (1, "MelvorBase:AutoEat2")] {
            data.extend(n.to_le_bytes());
            data.push(id.len() as u8);
            data.extend_from_slice(id.as_bytes());
        }
        let mut save = Save::default();
        save.entities.entry(format!("{NS}Shop")).or_default().insert("Shop".into(), data);
        assert!(save.shop_bought("AutoEat2"));
        assert!(!save.shop_bought("AutoEat3"));
        assert!(!save.shop_bought("AutoEat"));
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name("MelvorBase:ThugChiefRing"), "Thug Chief Ring");
        assert_eq!(display_name("MelvorBase:Glowfin"), "Glowfin");
        assert_eq!(display_name("MelvorBase:Copper2HSword"), "Copper 2H Sword");
    }

    /// A header and no entities, the way the game writes them.
    fn empty_save(version: i32) -> Vec<u8> {
        let mut v = version.to_le_bytes().to_vec();
        v.extend([0; 16]);
        v.extend([0, 0]); // character, game mode
        v.extend(0i64.to_le_bytes());
        v.extend([0; 4]); // what runs, with icons
        v.extend(0i32.to_le_bytes());
        v.extend([0; 16]); // gold, Slayer coins
        v.push(0); // demo
        v.extend(0i32.to_le_bytes());
        v
    }

    #[test]
    fn a_new_version_has_to_pass_the_check() {
        assert!(Save::parse(&empty_save(34)).is_ok());
        let err = format!("{:#}", Save::parse(&empty_save(35)).unwrap_err());
        assert!(err.contains("version 35 is new"), "{err}");
        assert!(Save::parse(&empty_save(32)).is_err()); // older ones are refused as before
    }

    #[test]
    fn strings_use_a_seven_bit_length() {
        let mut data = vec![0x83, 0x01];
        data.extend(std::iter::repeat_n(b'a', 131));
        assert_eq!(Reader::new(&data).string().unwrap().len(), 131);
    }

    #[test]
    fn ever_had_finds_toolbelt_and_statistics() {
        let mut save = Save::default();
        let id = "MelvorBase:TestHat";
        let mut data = vec![0u8, 3];
        data.push(id.len() as u8);
        data.extend_from_slice(id.as_bytes());
        save.entities.entry(format!("{NS}Thieving")).or_default().insert("Toolbelt".into(), data.clone());
        assert!(save.ever_had("TestHat"));
        assert!(!save.ever_had("TestCoat"));
        let mut stats = BTreeMap::new();
        stats.insert("Statistics".to_string(), data);
        save.entities.insert(format!("{NS}Bank"), stats);
        save.entities.remove(&format!("{NS}Thieving"));
        assert!(save.ever_had(id));
    }
}
