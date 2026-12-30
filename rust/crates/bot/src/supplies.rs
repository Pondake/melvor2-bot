//! The supplies list (`config.json` > `supplies`): items the bank should never run out of, each with a minimum and a
//! goal. The bot keeps them up by itself, also when no rotation step makes them: an item under its minimum gets a turn
//! between two rotation steps (`Bot.supply`, a step made from the item's name) and is filled up to its goal, over several
//! turns when one is not enough. At most one such turn between two steps, so the rotation goes on. A turn that brought
//! nothing in rests the item for an hour.
//!
//! The same end-of-turn hook counts steps that fail round after round (`Bot::turn_over`): for two days Herblore made
//! no potion while every round only logged a skip.

use std::collections::BTreeMap;

use melvor_game::bank::potion_base;
use melvor_store::{Config, Step};
use melvor_window::{FrameSource, InputTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::info;

use crate::recipes::{ALL_POTIONS, all_potions_step, potion_id_base, potion_key};
use crate::{Bot, combat, now, step_key, until_item};

/// Failures in a row of one step, and turns in a row that brought none of a supply, before the journal warns.
const FAILS_TO_WARN: u32 = 3;
/// Rounds of the rotation under the minimum before the journal warns.
const ROUNDS_TO_WARN: u32 = 2;
/// The same warning comes back at most this often (seconds).
const WARN_AGAIN: f64 = 24.0 * 3600.0;
/// A round shorter than this is the rotation skipping through its steps, not a round.
const MIN_ROUND: f64 = 30.0 * 60.0;
/// A save older than this says nothing about the bank now.
const SAVE_MAX_AGE: f64 = 600.0;
/// Minutes a supply turn takes at most (scaled with the skill's level, as a rotation step's).
const TURN_MINUTES: (i64, i64) = (10, 20);
/// An item whose turn brought nothing in, or that the user skipped, rests this long.
const REST: f64 = 3600.0;
/// After a supply turn this long the next rotation step comes first.
const REAL_TURN: f64 = 120.0;

/// One row of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Supply {
    pub item: String,
    pub min: i64,
    pub goal: i64,
}

/// The rows of the config; a row without an item or with a goal under its minimum is left out.
pub fn supplies(cfg: &Config) -> Vec<Supply> {
    let rows = cfg.rest.get("supplies").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .filter_map(|r| {
            let item = r.get("item").and_then(Value::as_str)?.trim().to_string();
            let min = r.get("min").and_then(Value::as_i64)?;
            let goal = r.get("goal").and_then(Value::as_i64).unwrap_or(min);
            (!item.is_empty() && min > 0 && goal >= min).then_some(Supply { item, min, goal })
        })
        .collect()
}

/// What the bot remembers about a supply, by item.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SupplyState {
    /// Pieces at the end of the last turn (all potions: of every kind together).
    pub total: Option<i64>,
    /// When the count last rose between two looks, and by how much.
    pub rose_at: f64,
    pub rose_by: i64,
    /// Turns in a row of the step that makes it which brought nothing in.
    pub fails: u32,
    pub fails_warned: f64,
    /// Rounds of the rotation in a row under the minimum.
    pub rounds: u32,
    pub rounds_warned: f64,
    /// How often a step was skipped for want of this item.
    pub starved: u32,
    /// It fell under its minimum and is being filled up to its goal.
    pub filling: bool,
    /// When its last own turn ended, and until when it rests after one that brought nothing in.
    pub turn_at: f64,
    pub rest_until: f64,
}

/// The step that makes `item` up to `goal`, from its name and (`recipe`: skill and category) the recipe index. None: the
/// bot does not know how to get it.
pub fn supply_step(item: &str, goal: i64, recipe: Option<(String, String)>) -> Option<Step> {
    let item = item.trim();
    let of = |skill: &str, target: String| json!({"skill": skill, "target": target, "until": goal, "minutes": [TURN_MINUTES.0, TURN_MINUTES.1]});
    let step = if item.eq_ignore_ascii_case(ALL_POTIONS) || item.contains("Potion") {
        of("Herblore", item.to_string())
    } else if let Some(wood) = item.strip_suffix(" Log").or_else(|| item.strip_suffix(" Logs")) {
        of("Woodcutting", format!("{wood} Tree"))
    } else if item.ends_with(" Ore") || ["Coal", "Stone", "Rune Essence"].contains(&item) {
        of("Mining", item.to_string())
    } else if item.starts_with("Raw ") {
        of("Fishing", item.to_string())
    } else if item.ends_with(" Bar") {
        let mut s = of("Smithing", item.to_string());
        s["mine"] = json!(true);
        s
    } else {
        // Runes are named after what they are, so one the index missed is still known.
        let rune = || item.ends_with(" Rune").then(|| ("Runecrafting".to_string(), "Standard Runes".to_string()));
        let (skill, category) = recipe.or_else(rune)?;
        let mut s = of(&skill, item.to_string());
        s["only"] = json!(true);
        s["categories"] = json!([category]);
        s
    };
    serde_json::from_value(step).ok()
}

/// Which waiting supply goes first: the one whose own turn was longest ago, then the shortest for its minimum.
/// (last turn, stock, minimum) each.
fn supply_order(a: (f64, i64, i64), b: (f64, i64, i64)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0).then((a.1 * b.2).cmp(&(b.1 * a.2)))
}

impl SupplyState {
    /// A turn ended with `total` in stock. `made`: that turn was of the step that makes it, and it was short.
    fn look(&mut self, total: i64, made: bool, t: f64) {
        match self.total {
            Some(before) if total > before => (self.rose_at, self.rose_by, self.fails) = (t, total - before, 0),
            Some(_) if made => self.fails += 1,
            _ => {}
        }
        self.total = Some(total);
    }

    /// A round ended; true when the warning is due.
    fn round(&mut self, low: bool, t: f64) -> bool {
        self.rounds = if low { self.rounds + 1 } else { 0 };
        let due = self.rounds >= ROUNDS_TO_WARN && t - self.rounds_warned > WARN_AGAIN;
        if due {
            self.rounds_warned = t;
        }
        due
    }
}

/// How often a step failed in a row, and when the journal last said so.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StepFails {
    pub count: u32,
    pub warned_at: f64,
}

/// How a turn ended, from the reason the rotation moves on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// It did its work.
    Ran,
    /// Nothing to say about it: not its turn, enough in stock, or cut short.
    Idle,
    /// It could not do what it is for.
    Failed,
}

pub fn turn_end(reason: &str) -> TurnEnd {
    const RAN: &[&str] = &["min done", "topped up", "down to the reserve", "every potion stocked", "out of arrows or runes"];
    const IDLE: &[&str] = &[
        "reached",
        "enough (goal",
        "switched off",
        "no longer needed",
        "low priority",
        "by the user",
        "of the turn left",
        "still being read",
        "above the reserve",
        "no potion under",
    ];
    if RAN.iter().any(|w| reason.contains(w)) {
        TurnEnd::Ran
    } else if IDLE.iter().any(|w| reason.contains(w)) {
        TurnEnd::Idle
    } else {
        TurnEnd::Failed
    }
}

/// The same for a turn that got something going first (`worked`): Cooking that ends because the raw food is used up did its
/// work. It counted as a failure, and the journal warned after three such turns.
pub fn turn_end_after(reason: &str, worked: bool) -> TurnEnd {
    // "no Raw Sea Bream for Sea Bream" after 207 were cooked.
    let used_up = reason.starts_with("nothing to ") || (reason.starts_with("no ") && reason.contains(" for "));
    if worked && used_up { TurnEnd::Ran } else { turn_end(reason) }
}

/// Does this step bring in the item?
pub fn makes(step: &Step, item: &str) -> bool {
    if all_potions_step(step) {
        return item.eq_ignore_ascii_case(ALL_POTIONS) || item.contains("Potion");
    }
    let only_below = step.rest.get("only_while_stock_below").and_then(Value::as_array).and_then(|c| c.first()).and_then(Value::as_str);
    let made = until_item(step);
    if item.contains("Potion") && made.contains("Potion") {
        return potion_key(item) == potion_key(&made);
    }
    made.eq_ignore_ascii_case(item) || only_below.is_some_and(|i| i.eq_ignore_ascii_case(item))
}

/// Was a step skipped for want of this item? The reasons name the item or its kind ("runes for 12 casts only").
pub fn starved_by(item: &str, reason: &str) -> bool {
    let (item, reason) = (item.to_lowercase(), reason.to_lowercase());
    if item == "rune essence" {
        return reason.contains("nothing to make for runecrafting");
    }
    reason.contains(&item)
        || (item.ends_with(" rune") && reason.contains("runes for"))
        || (item.contains("arrow") && reason.contains("no arrows"))
}

/// How long a potion that did not start counts as one that cannot be made.
const POTION_FAILED_FOR: f64 = 12.0 * 3600.0;

/// The potions that help the skills the rotation trains: key -> name ("fishingpotion" -> "Fishing Potion").
fn trained_potions<'a>(rotation: &[Step], names: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
    let skills: Vec<String> = rotation
        .iter()
        .filter(|s| s.is_enabled())
        .map(|s| if s.skill == "Combat" { combat::step_style(s).to_string() } else { s.skill.clone() })
        .map(|s| potion_key(&format!("{s} Potion")))
        .collect();
    names
        .filter_map(|n| {
            let name = potion_base(n);
            let key = potion_key(&name);
            skills.contains(&key).then_some((key, name))
        })
        .collect()
}

/// A supply as it stands now.
#[derive(Debug, Clone, Default, PartialEq)]
struct Reading {
    /// Pieces in stock; for "all potions" those of the scarcest kind.
    have: i64,
    /// What a turn can raise: the pieces, for "all potions" of every kind together.
    total: i64,
    /// "all potions": the kinds under the minimum, with their count.
    low_kinds: Vec<String>,
}

/// A supply for the window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SupplyNote {
    pub item: String,
    /// None when the save cannot be read.
    pub have: Option<i64>,
    pub min: i64,
    pub goal: i64,
    pub low_kinds: Vec<String>,
    /// What its own turn does ("Runecrafting Air Rune"); None when the bot does not know how to make it.
    pub source: Option<String>,
    /// What its step needs first: "Apple (0 of 2)". It gets no turn until that is there.
    pub lacks: Vec<String>,
    /// Under its minimum or being filled up from there, and until when it rests after a turn without result.
    pub filling: bool,
    pub rest_until: f64,
    pub rose_at: f64,
    pub rose_by: i64,
    pub fails: u32,
    pub starved: u32,
}

/// The supply turn that runs now, for the window.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SupplyTurn {
    pub item: String,
    /// The skill of its step.
    pub skill: String,
    pub have: Option<i64>,
    pub goal: i64,
}

impl SupplyNote {
    pub fn low(&self) -> bool {
        self.have.is_some_and(|h| h < self.min)
    }
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// None when the save cannot be read (then nothing is counted).
    fn read_supply(&mut self, s: &Supply) -> Option<Reading> {
        self.read_save(5.0);
        self.save.as_ref()?.bank().ok()?;
        if s.item.eq_ignore_ascii_case(ALL_POTIONS) {
            let seen: Vec<String> = self.rs.items_seen.iter().filter_map(|i| potion_id_base(i)).collect();
            let made = self.rs.recipe_index.items.keys().filter(|k| k.contains("Potion")).map(String::as_str);
            let mut kinds = trained_potions(&self.cfg.rotation, seen.iter().map(String::as_str).chain(made));
            kinds.retain(|_, name| self.potion_on(name, "make")); // switched off in Settings > Potions
            let stock = self.potion_stock();
            let count = |key: &String| stock.get(key).copied().unwrap_or(0);
            // A kind whose recipe did not start (an ingredient is missing) cannot be topped up: it stays in the list of
            // what is low, but Fishing Potion at 0 must not hide that the others are stocked.
            let mut failed: Vec<String> = self
                .rs
                .failed_recipes
                .iter()
                .filter(|(_, at)| now() - **at < POTION_FAILED_FOR)
                .filter_map(|(k, _)| k.strip_prefix("Herblore|"))
                .map(|n| potion_key(&potion_base(n)))
                .collect();
            failed.extend(self.unmakeable_potions());
            let makeable = kinds.keys().filter(|k| count(k) >= s.min || !failed.contains(k)).map(count).min();
            let have = makeable.or_else(|| kinds.keys().map(count).min())?;
            let low_kinds = kinds.iter().filter(|(k, _)| count(k) < s.min).map(|(k, n)| format!("{n} {}", count(k))).collect();
            return Some(Reading { have, total: stock.values().sum(), low_kinds });
        }
        let have = if s.item.contains("Potion") {
            self.potion_stock().get(&potion_key(&s.item)).copied().unwrap_or(0)
        } else {
            self.bank_count(&s.item).unwrap_or(0) // the save is fine: none in the bank
        };
        Some(Reading { have, total: have, low_kinds: Vec::new() })
    }

    pub(crate) fn save_is_fresh(&mut self) -> bool {
        self.read_save(5.0);
        self.save.as_ref().is_some_and(|s| now() - s.header.written_unix < SAVE_MAX_AGE)
    }

    /// The rotation leaves `step` for `reason`: count failures in a row, and look at the supplies.
    pub(crate) fn turn_over(&mut self, step: &Step, reason: &str) {
        let (end, t) = (turn_end_after(reason, self.worked), now());
        let key = step_key(step);
        match end {
            TurnEnd::Ran => {
                self.rs.step_fails.remove(&key);
            }
            TurnEnd::Failed => {
                let f = self.rs.step_fails.entry(key.clone()).or_default();
                f.count += 1;
                if f.count >= FAILS_TO_WARN && t - f.warned_at > WARN_AGAIN {
                    f.warned_at = t;
                    let text = format!("{key} failed {} times in a row: {reason}", f.count);
                    self.event("warn", &text);
                }
            }
            TurnEnd::Idle => {}
        }
        if !self.save_is_fresh() {
            return;
        }
        for s in supplies(&self.cfg) {
            let Some(r) = self.read_supply(&s) else { continue };
            let source = makes(step, &s.item);
            let st = self.rs.supplies.entry(s.item.clone()).or_default();
            st.look(r.total, source && end != TurnEnd::Idle && r.have < s.goal, t);
            if end == TurnEnd::Failed && !source && r.have < s.min && starved_by(&s.item, reason) {
                st.starved += 1;
                info!("supplies: {key} went without {} ({} of {}): {reason}", s.item, r.have, s.min);
            }
            // Only at a turn that makes the item: the old count came up after any turn and named that one ("35 turns of
            // Combat Magic brought in no Apple Pie").
            if source && st.fails >= FAILS_TO_WARN && t - st.fails_warned > WARN_AGAIN {
                st.fails_warned = t;
                let text = format!("Supplies: {} turns of {key} brought in no {} ({} of {})", st.fails, s.item, r.have, s.goal);
                self.event("warn", &text);
            }
        }
        self.supply_notes_at = 0.0;
    }

    /// The rotation starts again at its first step: warn about what stays under its minimum.
    pub(crate) fn round_over(&mut self) {
        let t = now();
        if t - self.rs.supply_round_at < MIN_ROUND || !self.save_is_fresh() {
            return;
        }
        self.rs.supply_round_at = t;
        for s in supplies(&self.cfg) {
            let Some(r) = self.read_supply(&s) else { continue };
            let st = self.rs.supplies.entry(s.item.clone()).or_default();
            if !st.round(r.have < s.min, t) {
                continue;
            }
            let what = if r.low_kinds.is_empty() { format!("{} {}", s.item, r.have) } else { r.low_kinds.join(", ") };
            let none = self.step_for(&s).is_none() && !self.cfg.rotation.iter().any(|a| a.is_enabled() && makes(a, &s.item));
            let lacks = self.step_for(&s).map(|step| self.step_lacks(&step)).unwrap_or_default();
            let hint = match (none, lacks.is_empty()) {
                (true, _) => "; the bot does not know how to make it".to_string(),
                (_, false) => format!("; it needs {}", lacks.join(" and ")),
                _ => String::new(),
            };
            let text = format!("Supplies: under the minimum of {} for {} rounds: {what}{hint}", s.min, self.rs.supplies[&s.item].rounds);
            self.event("warn", &text);
        }
        self.save_state();
    }

    /// The step that makes a supply.
    fn step_for(&self, s: &Supply) -> Option<Step> {
        let index = &self.rs.recipe_index;
        supply_step(&s.item, s.goal, index.items.get(&s.item).cloned().or_else(|| index.lookup(&s.item)))
    }

    /// The supply that gets the next turn, if one is short. Under its minimum an item starts to fill, up to its goal.
    pub(crate) fn waiting_supply(&mut self) -> Option<(Supply, Step)> {
        if !self.save_is_fresh() {
            return None;
        }
        let t = now();
        let mut waiting: Vec<((f64, i64, i64), Supply, Step)> = Vec::new();
        for s in supplies(&self.cfg) {
            let Some(r) = self.read_supply(&s) else { continue };
            let st = self.rs.supplies.entry(s.item.clone()).or_default();
            st.filling = r.have < s.min || (st.filling && r.have < s.goal);
            let (order, ready) = ((st.turn_at, r.have, s.min), st.filling && t >= st.rest_until);
            if ready
                && let Some(step) = self.step_for(&s)
                && self.step_lacks(&step).is_empty()
            {
                waiting.push((order, s, step));
            }
        }
        waiting.sort_by(|a, b| supply_order(a.0, b.0));
        waiting.into_iter().next().map(|(_, s, step)| (s, step))
    }

    /// Begin a supply turn when one is due; true when it stands in for the rotation now.
    pub(crate) fn begin_supply(&mut self) -> bool {
        let Some((s, step)) = self.waiting_supply() else { return false };
        let have = self.read_supply(&s).map_or(0, |r| r.have);
        info!("supplies: {} {have} of {} -> {} until {}", s.item, s.min, step_key(&step), s.goal);
        self.event("supply", &format!("Supplies: {} is short ({have}), making it up to {}", s.item, s.goal));
        self.supply_from = self.read_supply(&s).map(|r| r.total);
        self.supply = Some((s.item, step));
        true
    }

    /// A supply turn ended. True when it did real work: then the rotation's step comes first again.
    pub(crate) fn supply_over(&mut self, item: &str, reason: &str) -> bool {
        let t = now();
        let long = t - self.supply_began > REAL_TURN;
        let Some(s) = supplies(&self.cfg).into_iter().find(|s| s.item == item) else { return long };
        self.save_read_at = 0.0;
        let after = self.read_supply(&s);
        let rose = match (self.supply_from.take(), &after) {
            (Some(before), Some(r)) => r.total - before,
            _ => 0,
        };
        let have = after.as_ref().map_or(0, |r| r.have);
        let potions = s.item.eq_ignore_ascii_case(ALL_POTIONS);
        let skipped = reason.contains("by the user");
        let st = self.rs.supplies.entry(s.item.clone()).or_default();
        st.turn_at = t;
        // One turn makes every potion it can: what is still short lacks an ingredient, so it rests as well.
        if skipped || rose <= 0 || potions {
            st.rest_until = t + REST;
        }
        if have >= s.goal {
            st.filling = false;
        }
        let text = if skipped {
            format!("Supplies: {} skipped, again in an hour at the earliest", s.item)
        } else if rose <= 0 {
            format!("Supplies: no {} came in ({reason}); again in an hour", s.item)
        } else if potions {
            let short = after.map(|r| r.low_kinds.join(", ")).filter(|k| !k.is_empty());
            format!("Supplies: +{rose} potions{}", short.map_or(String::new(), |k| format!("; still short: {k}")))
        } else {
            format!("Supplies: {} +{rose}, now {have} of {}", s.item, s.goal)
        };
        self.event("supply", &text);
        self.supply_notes_at = 0.0;
        self.save_state();
        long
    }

    /// The supply turn for the window.
    pub(crate) fn supply_turn(&mut self) -> Option<SupplyTurn> {
        let (item, skill) = self.supply.as_ref().map(|s| (s.0.clone(), s.1.skill.clone()))?;
        let s = supplies(&self.cfg).into_iter().find(|s| s.item == item)?;
        Some(SupplyTurn { have: self.read_supply(&s).map(|r| r.have), goal: s.goal, item, skill })
    }

    /// The list for the window, worked out at most every 10 s (the window's snapshot is made every tick).
    pub(crate) fn supply_notes(&mut self) -> Vec<SupplyNote> {
        if now() - self.supply_notes_at < 10.0 {
            return self.supply_notes.clone();
        }
        self.supply_notes_at = now();
        self.next_supply = self.waiting_supply().map(|(s, _)| s.item);
        let mut notes = Vec::new();
        for s in supplies(&self.cfg) {
            let r = self.read_supply(&s);
            let st = self.rs.supplies.get(&s.item).cloned().unwrap_or_default();
            let step = self.step_for(&s);
            let lacks = step.as_ref().map(|step| self.step_lacks(step)).unwrap_or_default();
            notes.push(SupplyNote {
                lacks,
                have: r.as_ref().map(|r| r.have),
                low_kinds: r.map(|r| r.low_kinds).unwrap_or_default(),
                source: step.as_ref().map(step_key),
                filling: st.filling,
                rest_until: st.rest_until,
                item: s.item,
                min: s.min,
                goal: s.goal,
                rose_at: st.rose_at,
                rose_by: st.rose_by,
                fails: st.fails,
                starved: st.starved,
            });
        }
        self.supply_notes = notes.clone();
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(v: Value) -> Step {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn bad_rows_are_left_out() {
        let cfg: Config = serde_json::from_value(json!({"supplies": [
            {"item": "Air Rune", "min": 200, "goal": 1000},
            {"item": " ", "min": 1, "goal": 2},
            {"item": "Mind Rune", "min": 500, "goal": 100},
            {"item": "Willow Log", "min": 50},
            "nonsense"
        ]}))
        .unwrap();
        let got: Vec<(String, i64, i64)> = supplies(&cfg).into_iter().map(|s| (s.item, s.min, s.goal)).collect();
        assert_eq!(got, [("Air Rune".to_string(), 200, 1000), ("Willow Log".to_string(), 50, 50)]);
        assert!(supplies(&Config::default()).is_empty());
    }

    #[test]
    fn a_step_for_every_kind_of_item() {
        let key = |item: &str, recipe: Option<(&str, &str)>| {
            supply_step(item, 100, recipe.map(|(s, c)| (s.to_string(), c.to_string()))).map(|s| step_key(&s))
        };
        assert_eq!(key("Normal Log", None).unwrap(), "Woodcutting Normal Tree");
        assert_eq!(key("Rune Essence", None).unwrap(), "Mining Rune Essence");
        assert_eq!(key("Raw Lobster", None).unwrap(), "Fishing Raw Lobster");
        assert_eq!(key("all potions", None).unwrap(), "Herblore all potions");
        assert_eq!(key("Mind Rune", Some(("Runecrafting", "Standard Runes"))).unwrap(), "Runecrafting Mind Rune");
        assert!(key("Torn Sail", None).is_none());
        let bar = supply_step("Adamantite Bar", 100, None).unwrap();
        assert!(crate::feeds::mines(&bar) && makes(&bar, "Adamantite Bar"));
        // Its own count ends the turn: the step counts the item itself.
        for item in ["Normal Log", "Raw Lobster", "Coal", "Adamantite Bar"] {
            assert_eq!(until_item(&supply_step(item, 5, None).unwrap()), item);
        }
    }

    #[test]
    fn the_longest_waiting_goes_first() {
        let mut v = vec![("potions", (50.0, 0, 10)), ("mind", (0.0, 126, 200)), ("essence", (0.0, 0, 100))];
        v.sort_by(|a, b| supply_order(a.1, b.1));
        assert_eq!(v.iter().map(|x| x.0).collect::<Vec<_>>(), ["essence", "mind", "potions"]);
    }

    #[test]
    fn reasons_of_the_log() {
        for r in ["15 min done", "1 potions topped up"] {
            assert_eq!(turn_end(r), TurnEnd::Ran, "{r}");
        }
        for r in [
            "1005 Normal Log in the bank, goal 1000 reached",
            "903 Rune Essence in the bank, enough (goal 300)",
            "under 3 min of the turn left",
            "skipped by the user",
            "switched off",
            "no potion under 50 with ingredients",
        ] {
            assert_eq!(turn_end(r), TurnEnd::Idle, "{r}");
        }
        for r in [
            "Apple Pie did not start (an ingredient is missing)",
            "nothing to make for Herblore",
            "Magic: runes for 12 casts of Fire Strike only (want 50)",
            "could not start 3x",
        ] {
            assert_eq!(turn_end(r), TurnEnd::Failed, "{r}");
        }
    }

    #[test]
    fn out_of_ingredients_after_work_is_no_failure() {
        assert_eq!(turn_end_after("nothing to cook", true), TurnEnd::Ran);
        assert_eq!(turn_end_after("nothing to cook", false), TurnEnd::Failed);
        assert_eq!(turn_end_after("no Raw Sea Bream for Sea Bream", true), TurnEnd::Ran);
        assert_eq!(turn_end_after("no Raw Sea Bream for Sea Bream", false), TurnEnd::Failed);
        // A turn that started and then could not go on for another reason still failed.
        assert_eq!(turn_end_after("could not start 3x", true), TurnEnd::Failed);
        assert_eq!(turn_end_after("switched off", true), TurnEnd::Idle);
    }

    #[test]
    fn the_step_that_makes_it() {
        let air = step(json!({"skill": "Runecrafting", "target": "Air Rune", "only": true}));
        assert!(makes(&air, "Air Rune"));
        assert!(!makes(&air, "Fire Rune"));
        assert!(makes(&step(json!({"skill": "Woodcutting", "target": "Willow Tree", "until": 200})), "Willow Log"));
        let potions = step(json!({"skill": "Herblore", "target": "all potions", "until": 50}));
        assert!(makes(&potions, "all potions") && makes(&potions, "Fishing Potion"));
        assert!(!makes(&potions, "Air Rune"));
    }

    #[test]
    fn who_goes_without() {
        assert!(starved_by("Fire Rune", "Magic: runes for 12 casts of Fire Strike only (want 50)"));
        assert!(starved_by("Rune Essence", "nothing to make for Runecrafting"));
        assert!(!starved_by("Willow Log", "nothing to make for Runecrafting"));
    }

    #[test]
    fn turns_without_a_rise_count() {
        let mut s = SupplyState::default();
        s.look(10, true, 1.0); // the first look has nothing to compare with
        assert_eq!(s.fails, 0);
        s.look(10, true, 2.0);
        s.look(8, false, 3.0); // used up in another step
        s.look(8, true, 4.0);
        assert_eq!(s.fails, 2);
        s.look(120, true, 5.0);
        assert_eq!((s.fails, s.rose_by, s.rose_at), (0, 112, 5.0));
    }

    #[test]
    fn a_warning_after_two_rounds_and_again_after_a_day() {
        let mut s = SupplyState::default();
        let t = 1e9;
        assert!(!s.round(true, t));
        assert!(s.round(true, t + 9000.0));
        assert!(!s.round(true, t + 18000.0));
        assert!(s.round(true, t + 9000.0 + WARN_AGAIN + 1.0));
        assert!(!s.round(false, t) && s.rounds == 0);
    }

    #[test]
    fn potions_of_the_skills_in_the_rotation() {
        let rotation = [
            step(json!({"skill": "Fishing"})),
            step(json!({"skill": "Combat", "loadout": "Ranged"})),
            step(json!({"skill": "Mining", "enabled": false})),
        ];
        let names = ["Fishing Potion P2-A", "Fishing Potion PI-A", "Ranged Potion", "Mining Potion", "Slayer Potion"];
        let got = trained_potions(&rotation, names.into_iter());
        assert_eq!(got.into_values().collect::<Vec<_>>(), ["Fishing Potion", "Ranged Potion"]);
    }
}
