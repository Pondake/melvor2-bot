//! What a recipe takes, from the game's own data, held against the save: the recipe pages only show the first
//! ingredient, so Apple Pie (Sweet Dough in stock, no Apple) was tried 68 times in a row, a few minutes each round.
//!
//! A recipe that lacks an ingredient or a level is left out before its page is even opened, and the supplies list says
//! what is missing. Without the save or the game's data nothing is known and the old way counts: press Create and look.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use melvor_game::bank::same_last_word;
use melvor_game::text::other_item;
use melvor_game::{Recipe, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use tracing::info;

use crate::gamedata::RecipeData;
use crate::recipes::potion_key;
use crate::{Bot, now, until_item};

/// Made by the bot itself when Herblore has nothing ready (`supply_vials`).
const VIAL: &str = "Empty Vial";
/// Runes crafted at once for a potion that has none: a batch takes about ten.
const POTION_RUNES: i64 = 40;

/// A name the way OCR may read it: letters and digits only, with 1/l/I and 0/O as one ("Slayer Potion PI-A").
fn read_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| match c.to_ascii_lowercase() {
            'i' | 'l' => '1',
            'o' => '0',
            c => c,
        })
        .collect()
}

/// The recipes for `name`; several when the game has more than one way to make it.
pub fn recipes_for<'a>(all: &'a BTreeMap<String, Vec<RecipeData>>, name: &str) -> Option<&'a Vec<RecipeData>> {
    let key = read_key(name);
    if let Some((_, r)) = all.iter().find(|(n, _)| read_key(n) == key) {
        return Some(r);
    }
    if name.contains("Potion") {
        return None; // tiers differ by one letter: no guessing
    }
    all.iter()
        .filter(|(n, _)| same_last_word(n, name) && !other_item(n, name))
        .map(|(n, r)| (similar(n, name), r))
        .filter(|(s, _)| *s >= 0.9)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, r)| r)
}

/// What stands between the bot and one make: "Apple (0 of 2)", "Cooking level 50". Empty when one way works.
pub fn lacks(ways: &[RecipeData], stock: &BTreeMap<String, i64>, levels: &BTreeMap<String, u32>) -> Vec<String> {
    let mut first = None;
    for way in ways {
        let mut out: Vec<String> = way
            .levels
            .iter()
            .filter(|(skill, need)| levels.get(skill).is_some_and(|have| have < need))
            .map(|(skill, need)| format!("{skill} level {need}"))
            .collect();
        for (item, need) in way.inputs.iter().filter(|(i, _)| i != VIAL) {
            let have = stock.get(item).copied().unwrap_or(0);
            if have < *need {
                out.push(format!("{item} ({have} of {need})"));
            }
        }
        if out.is_empty() {
            return out;
        }
        first.get_or_insert(out);
    }
    first.unwrap_or_default()
}

/// What the potions in stock-keeping take and how much of it no sale may touch: enough for `makes` makes of every
/// potion that is `wanted` and that the levels allow. Vials are left out, the bot makes those.
pub fn potion_inputs(
    all: &BTreeMap<String, Vec<RecipeData>>,
    levels: &BTreeMap<String, u32>,
    makes: i64,
    wanted: impl Fn(&str) -> bool,
) -> BTreeMap<String, i64> {
    let mut out: BTreeMap<String, i64> = BTreeMap::new();
    for way in all.iter().filter(|(n, _)| n.contains("Potion") && wanted(n)).flat_map(|(_, ways)| ways) {
        if way.levels.iter().any(|(skill, need)| levels.get(skill).is_some_and(|have| have < need)) {
            continue;
        }
        for (item, need) in way.inputs.iter().filter(|(i, _)| i != VIAL) {
            let keep = out.entry(item.clone()).or_default();
            *keep = (*keep).max(need * makes);
        }
    }
    out
}

/// The runes to craft before `name` can be made, when runes that Runecrafting can make now are all it lacks.
pub fn missing_runes(
    all: &BTreeMap<String, Vec<RecipeData>>,
    name: &str,
    stock: &BTreeMap<String, i64>,
    levels: &BTreeMap<String, u32>,
) -> Option<Vec<String>> {
    let craftable = |rune: &str| {
        rune.ends_with(" Rune")
            && all.get(rune).is_some_and(|ways| {
                ways.iter().any(|w| w.levels.iter().any(|(s, _)| s == "Runecrafting")) && lacks(ways, stock, levels).is_empty()
            })
    };
    recipes_for(all, name)?.iter().find_map(|way| {
        let low = way.levels.iter().any(|(skill, need)| levels.get(skill).is_some_and(|have| have < need));
        let short = |(i, need): &&(String, i64)| i != VIAL && stock.get(i).copied().unwrap_or(0) < *need;
        let missing: Vec<String> = way.inputs.iter().filter(short).map(|(i, _)| i.clone()).collect();
        (!low && !missing.is_empty() && missing.iter().all(|i| craftable(i))).then_some(missing)
    })
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// What the bank lacks to make each of `names` once; a name is left out when nothing is known about it.
    pub(crate) fn lacking(&mut self, names: &[String]) -> BTreeMap<String, Vec<String>> {
        let data = self.thief.game.get();
        if data.recipes.is_empty() || !self.save_is_fresh() {
            return BTreeMap::new();
        }
        let Some((stock, levels)) = self.stock_and_levels() else { return BTreeMap::new() };
        names.iter().filter_map(|n| Some((n.clone(), lacks(recipes_for(&data.recipes, n)?, &stock, &levels)))).collect()
    }

    /// What sales leave for the potions the bot keeps in stock ("all potions" in the rotation or the supplies). 45 Beef went
    /// for 450 GP as food with no use, and half an hour later Cooking Potion could not be made for want of Beef.
    pub(crate) fn kept_for_potions(&mut self) -> BTreeMap<String, i64> {
        let keeps = self.cfg.rotation.iter().any(|s| s.is_enabled() && crate::recipes::all_potions_step(s))
            || crate::supplies::supplies(&self.cfg).iter().any(|s| s.item.trim().eq_ignore_ascii_case(crate::recipes::ALL_POTIONS));
        if !keeps {
            return BTreeMap::new();
        }
        let data = self.thief.game.get();
        potion_inputs(&data.recipes, &self.levels, crate::recipes::POTION_GOAL, |n| self.potion_on(n, "make"))
    }

    fn stock_and_levels(&mut self) -> Option<(BTreeMap<String, i64>, BTreeMap<String, u32>)> {
        let stock = self.bank_stacks()?.into_iter().collect();
        Some((stock, self.levels.iter().map(|(s, l)| (s.clone(), *l)).collect()))
    }

    /// Leave out the recipes that cannot be made; returns them with what they lack.
    pub(crate) fn drop_lacking(&mut self, skill: &str, recipes: &mut Vec<Recipe>) -> BTreeMap<String, Vec<String>> {
        let names: Vec<String> = recipes.iter().map(|r| r.name.clone()).collect();
        let mut lacking = self.lacking(&names);
        // The page decides about the first ingredient: a recipe it shows none of is dropped by the callers anyway.
        lacking.retain(|name, what| !what.is_empty() && recipes.iter().any(|r| r.name == *name && r.raw >= r.need.max(1)));
        if !lacking.is_empty() {
            let shown: Vec<String> = lacking.iter().map(|(n, w)| format!("{n} needs {}", w.join(" and "))).collect();
            info!("{skill}: left out: {}", shown.join("; "));
            recipes.retain(|r| !lacking.contains_key(&r.name));
        }
        lacking
    }

    /// What keeps the step of a supply from making it. Empty when it can start, when nothing is known, or when the step
    /// brings its own inputs in (ore for bars, raw fish for a fish food).
    pub(crate) fn step_lacks(&mut self, step: &Step) -> Vec<String> {
        if !["Cooking", "Fletching", "Runecrafting", "Crafting", "Herblore", "Smithing"].contains(&step.skill.as_str())
            || crate::recipes::all_potions_step(step)
            || self.step_feeds(step).is_some()
        {
            return Vec::new();
        }
        let item = until_item(step);
        if item.contains("Potion") {
            return Vec::new(); // any tier will do: the Herblore page is read for that
        }
        self.lacking(std::slice::from_ref(&item)).remove(&item).unwrap_or_default()
    }

    /// Of these potions (by `potion_key`) the ones no known tier of which can be made now, not even after crafting runes.
    pub(crate) fn unmakeable_potions(&mut self) -> Vec<String> {
        let runes = self.potion_runes();
        self.potions_lacking().into_iter().filter(|k| !runes.contains_key(k)).collect()
    }

    /// Per potion (`potion_key`) that cannot be made now the runes to craft first. A Magic turn cast Earth Wave until the
    /// last Earth Rune was gone; nothing in the rotation or the supplies makes those, so Magic Potion stayed at 0.
    fn potion_runes(&mut self) -> BTreeMap<String, Vec<String>> {
        let short = self.potions_lacking();
        let data = self.thief.game.get();
        if short.is_empty() {
            return BTreeMap::new();
        }
        let Some((stock, levels)) = self.stock_and_levels() else { return BTreeMap::new() };
        let mut out = BTreeMap::new();
        for name in data.recipes.keys().filter(|n| n.contains("Potion") && short.contains(&potion_key(n))) {
            if let Some(runes) = missing_runes(&data.recipes, name, &stock, &levels)
                && !runes.iter().any(|r| now() - self.rs.failed_recipes.get(&format!("Runecrafting|{r}")).copied().unwrap_or(0.0) < 7200.0)
            {
                out.entry(potion_key(name)).or_insert(runes);
            }
        }
        out
    }

    /// Before the all-potions step reads the Herblore page: craft the runes that potions under `goal` wait for.
    pub(crate) fn craft_potion_runes(&mut self, goal: i64) -> Result<()> {
        let wanted = self.potion_runes();
        if wanted.is_empty() {
            return Ok(());
        }
        let stock = self.potion_stock();
        let runes: BTreeSet<String> = wanted
            .into_iter()
            .filter(|(potion, _)| stock.get(potion).copied().unwrap_or(0) < goal && self.potion_on(potion, "make"))
            .flat_map(|(_, runes)| runes)
            .collect();
        for rune in runes {
            info!("Herblore: a potion waits for {rune} - crafting {POTION_RUNES}");
            if !self.make_item(&rune, POTION_RUNES, 0, "for the potions")? {
                self.rs.failed_recipes.insert(format!("Runecrafting|{rune}"), now());
                self.save_state();
            }
        }
        Ok(())
    }

    fn potions_lacking(&mut self) -> Vec<String> {
        let data = self.thief.game.get();
        let names: Vec<String> = data.recipes.keys().filter(|n| n.contains("Potion")).cloned().collect();
        let lacking = self.lacking(&names);
        let mut kinds: BTreeMap<String, bool> = BTreeMap::new();
        for (name, what) in &lacking {
            *kinds.entry(potion_key(name)).or_default() |= what.is_empty();
        }
        kinds.into_iter().filter(|(_, can)| !can).map(|(k, _)| k).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(inputs: &[(&str, i64)], level: u32) -> RecipeData {
        RecipeData { inputs: inputs.iter().map(|(i, n)| (i.to_string(), *n)).collect(), levels: vec![("Cooking".into(), level)] }
    }

    #[test]
    fn a_missing_second_ingredient_is_named() {
        let levels = BTreeMap::from([("Cooking".to_string(), 65)]);
        let stock = BTreeMap::from([("Sweet Dough".to_string(), 40), ("Apple".to_string(), 1)]);
        let pie = recipe(&[("Sweet Dough", 1), ("Apple", 2)], 50);
        assert_eq!(lacks(std::slice::from_ref(&pie), &stock, &levels), vec!["Apple (1 of 2)"]);
        // A second way that works is enough.
        assert!(lacks(&[pie, recipe(&[("Sweet Dough", 3)], 1)], &stock, &levels).is_empty());
        assert_eq!(lacks(&[recipe(&[], 70)], &stock, &levels), vec!["Cooking level 70"]);
        // Vials are made when they run out.
        assert!(lacks(&[recipe(&[(VIAL, 1)], 1)], &stock, &levels).is_empty());
    }

    #[test]
    fn sales_leave_what_potions_take() {
        let with = |level: u32, inputs: &[(&str, i64)]| {
            vec![RecipeData { inputs: inputs.iter().map(|(i, n)| (i.to_string(), *n)).collect(), levels: vec![("Herblore".into(), level)] }]
        };
        let all = BTreeMap::from([
            ("Stew Potion P1-A".to_string(), with(5, &[(VIAL, 1), ("Leaf", 1), ("Steak", 1)])),
            ("Stew Potion P2-A".to_string(), with(5, &[("Leaf", 2), ("Steak", 3)])),
            ("Late Potion P1-A".to_string(), with(50, &[("Claw", 1)])),
            ("Off Potion P1-A".to_string(), with(5, &[("Fang", 1)])),
            ("Steak Pie".to_string(), with(1, &[("Dough", 1)])),
        ]);
        let levels = BTreeMap::from([("Herblore".to_string(), 9)]);
        let kept = potion_inputs(&all, &levels, 50, |n| !n.starts_with("Off"));
        assert_eq!(kept, BTreeMap::from([("Leaf".to_string(), 100), ("Steak".to_string(), 150)]));
    }

    #[test]
    fn a_potion_that_only_lacks_runes_gets_them_first() {
        let with = |skill: &str, inputs: &[(&str, i64)]| {
            vec![RecipeData { inputs: inputs.iter().map(|(i, n)| (i.to_string(), *n)).collect(), levels: vec![(skill.into(), 5)] }]
        };
        let all = BTreeMap::from([
            ("Glow Rune".to_string(), with("Runecrafting", &[("Pebble", 1)])),
            ("Shine Potion P1-A".to_string(), with("Herblore", &[(VIAL, 1), ("Leaf", 1), ("Glow Rune", 1)])),
            ("Dull Potion P1-A".to_string(), with("Herblore", &[("Glow Rune", 1), ("Claw", 1)])),
        ]);
        let levels = BTreeMap::from([("Runecrafting".to_string(), 9), ("Herblore".to_string(), 9)]);
        let mut stock = BTreeMap::from([("Pebble".to_string(), 50), ("Leaf".to_string(), 5)]);
        let runes = |stock: &BTreeMap<String, i64>, name: &str| missing_runes(&all, name, stock, &levels);
        assert_eq!(runes(&stock, "Shine Potion P1-A"), Some(vec!["Glow Rune".to_string()]));
        assert_eq!(runes(&stock, "Dull Potion P1-A"), None); // the claw is no rune
        stock.insert("Glow Rune".into(), 3);
        assert_eq!(runes(&stock, "Shine Potion P1-A"), None); // nothing missing
        stock.remove("Glow Rune");
        stock.remove("Pebble");
        assert_eq!(runes(&stock, "Shine Potion P1-A"), None); // the rune cannot be made either
    }

    #[test]
    fn recipe_names_as_the_screen_gives_them() {
        let names = ["Slayer Potion P1-A", "Slayer Potion P2-A", "Air Rune", "Fire Rune", "Mithril Arrows", "Mithril Arrowtips"];
        let all: BTreeMap<String, Vec<RecipeData>> = names.iter().enumerate().map(|(i, n)| (n.to_string(), vec![recipe(&[], i as u32)])).collect();
        let level = |name: &str| recipes_for(&all, name).map(|r| r[0].levels[0].1);
        assert_eq!(level("Slayer Potion PI-A"), Some(0));
        assert_eq!(level("SlayerPotion P2-A"), Some(1));
        assert_eq!(level("Slayer Potion P3-A"), None);
        assert_eq!(level("Fire Rune"), Some(3));
        assert_eq!(level("Mthril Arrows"), Some(4));
        assert_eq!(level("Chaos Rune"), None);
    }
}
