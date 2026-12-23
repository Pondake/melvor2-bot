//! What a recipe takes, from the game's own data, held against the save: the recipe pages only show the first
//! ingredient, so Apple Pie (Sweet Dough in stock, no Apple) was tried 68 times in a row, a few minutes each round.
//!
//! A recipe that lacks an ingredient or a level is left out before its page is even opened, and the supplies list says
//! what is missing. Without the save or the game's data nothing is known and the old way counts: press Create and look.

use std::collections::BTreeMap;

use melvor_game::bank::same_last_word;
use melvor_game::text::other_item;
use melvor_game::{Recipe, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use tracing::info;

use crate::gamedata::RecipeData;
use crate::recipes::potion_key;
use crate::{Bot, until_item};

/// Made by the bot itself when Herblore has nothing ready (`supply_vials`).
const VIAL: &str = "Empty Vial";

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

impl<S: FrameSource + InputTarget> Bot<S> {
    /// What the bank lacks to make each of `names` once; a name is left out when nothing is known about it.
    pub(crate) fn lacking(&mut self, names: &[String]) -> BTreeMap<String, Vec<String>> {
        let data = self.thief.game.get();
        if data.recipes.is_empty() || !self.save_is_fresh() {
            return BTreeMap::new();
        }
        let Some(stock) = self.bank_stacks().map(|s| s.into_iter().collect::<BTreeMap<_, _>>()) else { return BTreeMap::new() };
        let levels: BTreeMap<String, u32> = self.levels.iter().map(|(s, l)| (s.clone(), *l)).collect();
        names.iter().filter_map(|n| Some((n.clone(), lacks(recipes_for(&data.recipes, n)?, &stock, &levels)))).collect()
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

    /// Of these potions (by `potion_key`) the ones no known tier of which can be made now.
    pub(crate) fn unmakeable_potions(&mut self) -> Vec<String> {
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
