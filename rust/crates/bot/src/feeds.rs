//! A bar step that mines what its bars need first (`"mine": true` on a Smithing until step on a bar). The ore belongs to
//! the step: its amount follows from the bars still short, on top of what ore rows of their own keep. "Adamantite Bar
//! until 50" with a row "Adamantite Ore until 100" mines to 150 ore, makes 50 bars and leaves the 100.
//!
//! A Cooking until step on a fish food (a Sea Bream supply) fishes its raw fish the same way: one raw fish per food, at
//! the spot that gives it, and then cooks.

use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use serde_json::{Value, json};
use tracing::info;

use crate::shop::thousands;
use crate::supplies::{Supply, supplies};
use crate::{Bot, until_item};

/// How long the Mining turn before the bars runs at most; what came in by then is smelted.
const MINE_MINUTES: (i64, i64) = (20, 30);

/// An input of the bars and how much of it there should be before smelting.
#[derive(Debug, Clone, PartialEq)]
pub struct Feed {
    pub item: String,
    pub per_bar: i64,
    pub have: i64,
    /// What ore rows of their own keep: never smelted by the bar step.
    pub kept: i64,
    /// For the bars still short.
    pub need: i64,
}

impl Feed {
    pub fn goal(&self) -> i64 {
        self.kept + self.need
    }
    pub fn short(&self) -> bool {
        self.have < self.goal()
    }
    /// Bars the stock above `kept` allows.
    fn bars(&self) -> i64 {
        (self.have - self.kept).max(0) / self.per_bar.max(1)
    }
}

/// Does this step gather its own input first: bars that mine their ore, or a fish food that fishes its raw fish?
pub fn has_feeds(step: &Step) -> bool {
    mines(step) || cooks(step)
}

/// A Cooking until step that names its food ("Sea Bream", a supply's step). Whether a spot gives the raw fish is known
/// only to the bot (`cook_inputs`).
pub fn cooks(step: &Step) -> bool {
    let target = step.target.as_deref().unwrap_or("").trim().to_lowercase();
    step.skill == "Cooking"
        && step.rest.get("until").and_then(Value::as_i64).is_some_and(|g| g > 0)
        && !target.is_empty()
        && !["auto", "best", "food"].contains(&target.as_str())
}

/// The raw fish of `food` when a fishing spot in `table` gives it: "Sea Bream" -> "Raw Sea Bream".
pub fn raw_fish(table: &melvor_game::fishing::FishTable, food: &str) -> Option<String> {
    let fish = food.trim();
    table.values().flat_map(|c| c.keys()).any(|f| f.eq_ignore_ascii_case(fish)).then(|| format!("Raw {fish}"))
}

/// Does this step mine for its bars?
pub fn mines(step: &Step) -> bool {
    step.skill == "Smithing"
        && step.rest.get("mine").and_then(Value::as_bool).unwrap_or(false)
        && step.rest.get("until").and_then(Value::as_i64).is_some_and(|g| g > 0)
        && until_item(step).ends_with(" Bar")
}

/// What rows of their own for this item keep in the bank: Mining rows of the rotation and the supplies list (the largest
/// goal).
pub fn kept(rotation: &[Step], supplies: &[Supply], item: &str) -> i64 {
    let listed = supplies.iter().filter(|s| s.item.eq_ignore_ascii_case(item)).map(|s| s.goal).max().unwrap_or(0);
    rotation
        .iter()
        .filter(|s| s.is_enabled() && s.skill == "Mining")
        .filter_map(|s| {
            let below = s.rest.get("only_while_stock_below").and_then(Value::as_array);
            let below = below.and_then(|c| Some((c.first()?.as_str()?.to_string(), c.get(1)?.as_i64()?)));
            let until = s.rest.get("until").and_then(Value::as_i64).map(|n| (until_item(s), n));
            [below, until].into_iter().flatten().filter(|(i, _)| i.eq_ignore_ascii_case(item)).map(|(_, n)| n).max()
        })
        .max()
        .unwrap_or(0)
        .max(listed)
}

/// The inputs for `bars` more bars.
pub fn feeds(inputs: &[(String, i64)], bars: i64, rotation: &[Step], supplies: &[Supply], mut have: impl FnMut(&str) -> i64) -> Vec<Feed> {
    inputs
        .iter()
        .map(|(item, per_bar)| Feed {
            item: item.clone(),
            per_bar: *per_bar,
            have: have(item),
            kept: kept(rotation, supplies, item),
            need: bars.max(0) * per_bar,
        })
        .collect()
}

/// How many bars to make now: what is short, as far as the inputs reach.
pub fn bars_now(short: i64, feeds: &[Feed]) -> i64 {
    feeds.iter().map(Feed::bars).min().unwrap_or(0).min(short.max(0))
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// (bars still short, the inputs) of a step that mines for its bars; None for another step, or while the save or the
    /// game's recipes cannot be read.
    pub(crate) fn step_feeds(&mut self, step: &Step) -> Option<(i64, Vec<Feed>)> {
        if !has_feeds(step) {
            return None;
        }
        let bar = until_item(step);
        let inputs = if cooks(step) {
            vec![(raw_fish(&self.rs.fish_table, &bar)?, 1)]
        } else {
            self.thief.game.get().bars.get(&bar).cloned()?
        };
        let short = (step.rest.get("until").and_then(Value::as_i64)? - self.stock_count(&bar)?).max(0);
        let (rotation, listed) = (self.cfg.rotation.clone(), supplies(&self.cfg));
        Some((short, feeds(&inputs, short, &rotation, &listed, |i| self.stock_count(i).unwrap_or(0))))
    }

    /// The Mining turn the bars need first, if any. Every input gets one turn per visit to the step: what is still
    /// short then waits for the next round.
    pub(crate) fn feed_step(&mut self, step: &Step) -> Option<Step> {
        let (_, feeds) = self.step_feeds(step)?;
        let f = feeds.into_iter().find(|f| f.short() && !self.fed.contains(&f.item))?;
        let bar = until_item(step);
        let (skill, verb) = if cooks(step) { ("Fishing", "fish") } else { ("Mining", "mine") };
        info!("{bar}: {} {} in the bank, {} for {bar} and {} kept -> {verb} to {}", f.have, f.item, f.need, f.kept, f.goal());
        self.fed.push(f.item.clone());
        serde_json::from_value(json!({
            "skill": skill, "target": f.item, "until": f.goal(), "for": bar, "minutes": [MINE_MINUTES.0, MINE_MINUTES.1],
        }))
        .ok()
    }

    /// The line under the step in the window: "Adamantite Ore 12 / 150 (50 for the bars, 100 kept); Coal 13,954 / 200".
    pub(crate) fn feed_note(&mut self, step: &Step) -> Option<String> {
        let (_, feeds) = self.step_feeds(step)?;
        Some(feeds.iter().map(feed_text).collect::<Vec<_>>().join("; "))
    }
}

fn feed_text(f: &Feed) -> String {
    let parts = if f.kept > 0 { format!(" ({} for the bars, {} kept)", thousands(f.need), thousands(f.kept)) } else { String::new() };
    format!("{} {} / {}{parts}", f.item, thousands(f.have), thousands(f.goal()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotation(json: &str) -> Vec<Step> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn the_ore_of_the_bars_comes_on_top_of_the_ore_row() {
        let r = rotation(
            r#"[{"skill":"Mining","target":"Adamantite Ore","until":100},
                {"skill":"Mining","target":"Adamantite Ore","until":900,"enabled":false},
                {"skill":"Smithing","target":"Adamantite Bar","until":50,"mine":true}]"#,
        );
        assert!(mines(&r[2]) && !mines(&r[0]));
        let inputs = [("Adamantite Ore".to_string(), 1), ("Coal".to_string(), 4)];
        let feeds = |i: &[(String, i64)], n: i64, r: &[Step], have: &dyn Fn(&str) -> i64| super::feeds(i, n, r, &[], have);
        let stock = |ore: i64| move |i: &str| if i == "Coal" { 1000 } else { ore };
        let f = feeds(&inputs, 50, &r, &stock(0));
        assert_eq!((f[0].goal(), f[0].short(), f[1].goal(), f[1].short()), (150, true, 200, false));
        assert_eq!(feed_text(&f[0]), "Adamantite Ore 0 / 150 (50 for the bars, 100 kept)");
        // 20 bars in the bank: only 30 more ore. The 100 of the row stay.
        assert_eq!(feeds(&inputs, 30, &r, &stock(0))[0].goal(), 130);
        assert_eq!(bars_now(50, &feeds(&inputs, 50, &r, &stock(150))), 50);
        assert_eq!(bars_now(50, &feeds(&inputs, 50, &r, &stock(120))), 20);
        assert_eq!(bars_now(50, &feeds(&inputs, 50, &r, &stock(100))), 0);
        // The same with the ore in the supplies list.
        let listed = [Supply { item: "Adamantite Ore".into(), min: 10, goal: 100 }];
        assert_eq!(super::feeds(&inputs, 50, &r[2..], &listed, stock(0))[0].goal(), 150);
    }

    #[test]
    fn a_fish_food_fishes_its_raw_fish() {
        let r = rotation(
            r#"[{"skill":"Cooking","target":"Sea Bream","until":500,"only":true},
                {"skill":"Cooking","target":"auto"},
                {"skill":"Cooking","target":"Sea Bream"}]"#,
        );
        assert!(cooks(&r[0]) && has_feeds(&r[0]) && !mines(&r[0]));
        assert!(!cooks(&r[1]) && !cooks(&r[2]));
        let mut table = melvor_game::fishing::FishTable::new();
        table.entry("Sea Edge".into()).or_default().insert("Sea Bream".into(), Some(0));
        assert_eq!(raw_fish(&table, "Sea Bream").as_deref(), Some("Raw Sea Bream"));
        assert_eq!(raw_fish(&table, "Apple Pie"), None);
        let f = super::feeds(&[("Raw Sea Bream".into(), 1)], 120, &r, &[], |_| 30);
        assert_eq!((f[0].goal(), f[0].short(), bars_now(120, &f)), (120, true, 30));
    }

    #[test]
    fn only_a_bar_with_a_goal_mines() {
        let r = rotation(
            r#"[{"skill":"Smithing","target":"Iron Bar","mine":true},
                {"skill":"Smithing","target":"Iron Platebody","until":3,"mine":true},
                {"skill":"Smithing","target":"Iron Bar","until":3}]"#,
        );
        assert!(r.iter().all(|s| !mines(s)));
    }
}
