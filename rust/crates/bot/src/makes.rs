//! Where a recipe lives and making an item with what goes into it, ported from `Bot.recipe_location`
//! and `Bot.make_item` in `bot/main.py`.

use std::collections::BTreeMap;

use anyhow::Result;
use melvor_game::{same_item, similar};
use melvor_window::{FrameSource, InputTarget};
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::{Bot, now};

/// The recipe skills the index reads, in this order (the first page that makes an item wins).
pub const INDEX_SKILLS: &[&str] = &["Fletching", "Smithing", "Crafting", "Runecrafting", "Herblore", "Cooking", "Beastcrafting"];

/// Every recipe on every recipe page: item -> (skill, category). Same JSON shape as Python's `recipe_index`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecipeIndex {
    #[serde(default)]
    pub t: f64,
    #[serde(default)]
    pub items: BTreeMap<String, (String, String)>,
    /// Items a whole read of the recipe pages did not find, and when. Rune Platebody is not on the Rune Gear page yet:
    /// every armour check read all pages again for it (3.5 minutes every 6 hours).
    #[serde(default)]
    pub missing: BTreeMap<String, f64>,
}

/// How long an item no page showed is not searched for again with a whole read (seconds).
const MISSING_FOR: f64 = 24.0 * 3600.0;

impl RecipeIndex {
    /// The (skill, category) that makes `item`, when the index knows it.
    pub fn lookup(&self, item: &str) -> Option<(String, String)> {
        let (name, loc) = self.items.iter().max_by(|a, b| similar(a.0, item).total_cmp(&similar(b.0, item)))?;
        same_item(name, item, 0.85).then(|| loc.clone())
    }

    /// May the pages be read again for `item`? At most every 6 hours, and once a day for an item they did not show.
    fn worth_reading(&self, item: &str, t: f64) -> bool {
        (self.items.is_empty() || t - self.t >= 6.0 * 3600.0) && self.missing.get(item).is_none_or(|at| t - at >= MISSING_FOR)
    }

    /// The last whole read (at `self.t`) did not show `item`. That read counts for every item still missing: kept apart,
    /// Rune Platebody and Rune Platelegs took turns and each started a whole read of its own.
    fn not_shown(&mut self, item: &str) {
        self.missing.insert(item.to_string(), self.t);
        let found: Vec<String> = self.missing.keys().filter(|k| self.lookup(k).is_some()).cloned().collect();
        self.missing.retain(|k, _| !found.contains(k));
        for at in self.missing.values_mut() {
            *at = self.t;
        }
    }

    /// Add what the index misses; what it knows stays. True when something came in.
    pub fn learn(&mut self, items: impl IntoIterator<Item = (String, (String, String))>) -> bool {
        let before = self.items.len();
        for (name, loc) in items {
            self.items.entry(name).or_insert(loc);
        }
        self.items.len() > before
    }
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// (skill, category) of the recipe that makes `item`. Building the index opens each recipe skill's
    /// categories (a few minutes): only when `refresh_ok`, and at most every 6 hours once it holds items.
    pub fn recipe_location(&mut self, item: &str, refresh_ok: bool) -> Result<Option<(String, String)>> {
        if let Some(loc) = self.rs.recipe_index.lookup(item) {
            return Ok(Some(loc));
        }
        if !refresh_ok {
            return Ok(None);
        }
        if !self.rs.recipe_index.worth_reading(item, now()) {
            if !self.rs.recipe_index.missing.contains_key(item) {
                self.rs.recipe_index.not_shown(item); // a read of the last hours covers this one too
            }
            return Ok(None);
        }
        let mut found: BTreeMap<String, (String, String)> = BTreeMap::new();
        for &skill in INDEX_SKILLS {
            // The page has to really be open: once Runecrafting stayed on Crafting and its categories went
            // into the index under the wrong skill.
            if !self.g.open_skill(skill)? || !self.g.on_page(skill)? {
                continue;
            }
            for category in self.g.recipe_categories()? {
                for r in self.g.category_recipes(skill, &category)? {
                    found.entry(r.name).or_insert_with(|| (skill.to_string(), category.clone()));
                }
            }
        }
        if !found.is_empty() {
            info!("recipes: {} recipes in the index", found.len());
            // A read can miss a card (Death Rune, the last of its list): what the index knew before stays in it. Without
            // that a rebuild forgot Death Rune, and its supply stood at 85 of 300 for hours without a word.
            let old = std::mem::replace(&mut self.rs.recipe_index, RecipeIndex { t: now(), items: found, missing: BTreeMap::new() });
            self.rs.recipe_index.learn(old.items);
            self.rs.recipe_index.missing = old.missing;
            if self.rs.recipe_index.lookup(item).is_none() {
                self.rs.recipe_index.not_shown(item);
            }
            self.save_state();
        }
        Ok(self.rs.recipe_index.lookup(item))
    }

    /// Make about `amount` of `item`: first what goes into it when that is short and has a recipe itself
    /// (two levels deep: Stone -> Stone Arrowtips -> Stone Arrows), then the item.
    pub fn make_item(&mut self, item: &str, amount: i64, depth: u32, why: &str) -> Result<bool> {
        self.g.bank.moved.push(item.to_string()); // made, not found: no loot
        let Some((skill, category)) = self.recipe_location(item, true)? else {
            info!("make: no recipe makes {item}");
            return Ok(false);
        };
        let Some(recipe) = self.g.find_recipe_card(&skill, &category, item)? else {
            info!("make: {item} not found in {skill} > {category}");
            return Ok(false);
        };
        let mut io = self.g.recipe_io()?;
        if let Some(own) = io.inputs.keys().find(|k| k.eq_ignore_ascii_case(item)).cloned() {
            // The output row taken for an ingredient: "Earth Rune needs 1080 more Earth Rune", and none was made.
            let (qty, _) = io.inputs.remove(&own).unwrap_or((1, 0));
            io.output = io.output.max(qty);
        }
        let output = io.output.max(1);
        let makes = (amount + output - 1) / output; // each make gives `output` pieces
        let mut seen: Vec<String> = Vec::new();
        for (read, (qty, have)) in &io.inputs {
            let name = &whole_input(read, item, self.rs.recipe_index.items.keys());
            if seen.contains(name) {
                continue; // one input read twice, whole and cut: the arrowtips were made twice
            }
            seen.push(name.clone());
            // The card's count is OCR ("3.47K" Stone read as 3, so Stone Arrowtips "needed 29 more stone"); the
            // save's bank count is exact when it can be read.
            let have = self.stock_count(name).map_or(*have, |n| n.max(*have));
            let short = qty * makes - have;
            if short <= 0 {
                continue;
            }
            if depth >= 2 || !self.make_item(name, short, depth + 1, why)? {
                info!("make: {item} needs {short} more {name}");
                return Ok(false);
            }
        }
        // Gear takes several steps of a length that varies: Stop came before the first Adamant Platelegs was done, "Made 1"
        // went into the journal and the old ones stayed on. The save tells what really came in; too little time = longer.
        let before = self.written_stacks(0.0);
        let mut seconds = io.seconds.unwrap_or(3.0);
        for attempt in 1..=3 {
            let made = self.g.make_count(&skill, &category, &recipe.name, makes, seconds)?;
            if made <= 0 {
                return Ok(false);
            }
            let after = if self.g.dry_run { None } else { self.written_stacks(now()) };
            let got = match (&before, &after) {
                (Some(b), Some(a)) => came_in(b, a, item, io.inputs.keys(), made * output),
                _ => made * output, // no save to check by
            };
            if got > 0 {
                self.event("game", &format!("Made {got} {} {why}", recipe.name));
                return Ok(true);
            }
            info!("make: no {item} came in after {:.0} s (try {attempt})", makes as f64 * seconds);
            if makes > 5 {
                break;
            }
            seconds = (seconds * 2.0).max(6.0);
        }
        Ok(false)
    }

    /// Pieces per item in the bank by a save written after `since` (waits up to 25 s for one); None without such a save.
    fn written_stacks(&mut self, since: f64) -> Option<BTreeMap<String, i64>> {
        let t = now();
        loop {
            self.read_save(0.0);
            if let Some(save) = self.save.as_ref().filter(|s| s.header.written_unix > since) {
                let mut out = BTreeMap::new();
                for s in save.bank().ok()? {
                    *out.entry(melvor_save::display_name(&s.item)).or_default() += s.quantity as i64;
                }
                return Some(out);
            }
            if now() - t > 25.0 {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}

/// How many pieces of `item` a make brought in, from the bank before and after. `item` and the inputs are names off the
/// screen and can be misread ("Mthril Arrovvtips"), and a piece never had before has no stack: an input that went down
/// means it was made too (then `planned`, the count asked for).
fn came_in<'a>(before: &BTreeMap<String, i64>, after: &BTreeMap<String, i64>, item: &str, inputs: impl Iterator<Item = &'a String>, planned: i64) -> i64 {
    let count = |m: &BTreeMap<String, i64>, k: &str| m.get(k).copied().unwrap_or(0);
    if let Some((k, _)) = after.iter().find(|(k, _)| k.eq_ignore_ascii_case(item))
        && count(after, k) > count(before, k)
    {
        return count(after, k) - count(before, k);
    }
    let fell = inputs.into_iter().any(|input| {
        let best = before.keys().filter(|k| same_item(k, input, 0.8)).max_by(|a, b| similar(a, input).total_cmp(&similar(b, input)));
        best.is_some_and(|k| count(after, k) < count(before, k))
    });
    if fell { planned } else { 0 }
}

/// An input name of which only the first word was read ("Mthril" on the card of Mithril Arrows): the part made for this
/// very item ("Mithril Arrowtips"), when the index knows one. Otherwise the name as read.
fn whole_input<'a>(read: &str, item: &str, mut known: impl Iterator<Item = &'a String>) -> String {
    let tier = item.split_whitespace().next().unwrap_or(item);
    if read.split_whitespace().count() != 1 || item.split_whitespace().count() < 2 || similar(read, tier) < 0.75 {
        return read.to_string();
    }
    let stem = item.trim_end_matches('s');
    known.find(|k| k.starts_with(stem) && k.as_str() != item && k.as_str() != stem).cloned().unwrap_or_else(|| read.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebuilt_index_keeps_what_the_read_missed() {
        let at = |c: &str| ("Runecrafting".to_string(), c.to_string());
        let mut index = RecipeIndex { t: 1.0, items: [("Air Rune".to_string(), at("Standard Runes"))].into(), ..Default::default() };
        assert!(index.lookup("Death Rune").is_none());
        assert!(index.learn([("Air Rune".to_string(), at("Old")), ("Death Rune".to_string(), at("Standard Runes"))]));
        assert_eq!(index.lookup("Death Rune"), Some(at("Standard Runes")));
        assert_eq!(index.lookup("Air Rune"), Some(at("Standard Runes"))); // the newer read wins
        assert!(!index.learn([("Death Rune".to_string(), at("Old"))]));
    }

    #[test]
    fn an_item_no_page_shows_is_searched_once_a_day() {
        let hour = 3600.0;
        let mut index = RecipeIndex::default();
        assert!(index.worth_reading("Rune Platebody", 0.0)); // empty
        index.learn([("Air Rune".to_string(), ("Runecrafting".to_string(), "Standard Runes".to_string()))]);
        index.missing.insert("Rune Platebody".into(), 0.0);
        assert!(!index.worth_reading("Rune Platebody", 7.0 * hour));
        assert!(index.worth_reading("Stone Arrows", 7.0 * hour)); // another item may
        assert!(!index.worth_reading("Stone Arrows", 5.0 * hour));
        assert!(index.worth_reading("Rune Platebody", 25.0 * hour));
    }

    #[test]
    fn one_read_counts_for_every_missing_item() {
        let hour = 3600.0;
        let mut index = RecipeIndex { t: 30.0 * hour, ..Default::default() };
        index.learn([("Rune Boots".to_string(), ("Smithing".to_string(), "Rune Gear".to_string()))]);
        index.missing = [("Rune Platebody".to_string(), 0.0), ("Rune Boots".to_string(), 0.0)].into();
        index.not_shown("Rune Platelegs");
        assert!(!index.worth_reading("Rune Platebody", 40.0 * hour) && !index.worth_reading("Rune Platelegs", 40.0 * hour));
        assert!(!index.missing.contains_key("Rune Boots")); // found since
        assert!(index.worth_reading("Rune Platebody", 55.0 * hour));
    }

    #[test]
    fn made_shows_in_the_item_or_its_inputs() {
        let bank = |list: &[(&str, i64)]| list.iter().map(|(k, n)| (k.to_string(), *n)).collect::<BTreeMap<String, i64>>();
        let bars = ["Mithril Bar".to_string()];
        let before = bank(&[("Mithril Bar", 100), ("Mithril Arrowtips", 5)]);
        let after = bank(&[("Mithril Bar", 90), ("Mithril Arrowtips", 105)]);
        assert_eq!(came_in(&before, &after, "Mithril Arrowtips", bars.iter(), 99), 100);
        assert_eq!(came_in(&before, &after, "Mthril Arrovvtips", bars.iter(), 99), 99); // misread: the bars tell
        assert_eq!(came_in(&before, &before, "Mthril Arrovvtips", bars.iter(), 99), 0);
        // Worn arrows have no stack, and the tips that went down are not the arrows.
        let tips = ["Mithril Arrowtips".to_string()];
        let used = bank(&[("Mithril Bar", 100), ("Mithril Arrowtips", 1)]);
        assert_eq!(came_in(&before, &used, "Mithril Arrows", tips.iter(), 40), 40);
    }

    #[test]
    fn a_cut_input_is_the_part_for_the_item() {
        let known: Vec<String> = ["Iron Arrowtips", "Mithril Arrows", "Mithril Arrowtips", "Mithril Bar"].map(String::from).to_vec();
        assert_eq!(whole_input("Mthril", "Mithril Arrows", known.iter()), "Mithril Arrowtips");
        assert_eq!(whole_input("Headless Arrow", "Mithril Arrows", known.iter()), "Headless Arrow");
        assert_eq!(whole_input("Feathers", "Mithril Arrows", known.iter()), "Feathers");
        assert_eq!(whole_input("Mithril", "Mithril Platebody", known.iter()), "Mithril");
    }

    #[test]
    fn index_lookup_needs_the_same_item() {
        let mut idx = RecipeIndex::default();
        idx.items.insert("Iron Platebody".into(), ("Smithing".into(), "Iron Gear".into()));
        idx.items.insert("Stone Arrows".into(), ("Fletching".into(), "Arrows".into()));
        assert_eq!(idx.lookup("Iron Platebody"), Some(("Smithing".into(), "Iron Gear".into())));
        assert_eq!(idx.lookup("Rune Platebody"), None);
        let json = r#"{"t": 1.0, "items": {"Stone Arrows": ["Fletching", "Arrows"]}}"#;
        let back: RecipeIndex = serde_json::from_str(json).unwrap();
        assert_eq!(back.lookup("Stone Arrows"), Some(("Fletching".into(), "Arrows".into())));
    }
}
