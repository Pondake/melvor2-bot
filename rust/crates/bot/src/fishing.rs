//! Fishing in the rotation, ported from `Bot` in `bot/main.py`: `start_fishing` (spot choice with the
//! fish table, waiting fish and the food goal), `read_food`, `waiting_fish`, `food_heals_if_low` and the
//! bait look every `fishing.bait_minutes` while the user is away.
//!
//! The real mouse back-off after a refusal lives here for now (Python keeps `real_failed_at` on the
//! game and checks it in `real_mouse_ok`); it belongs to a bot-wide `real_mouse_ok` once that is ported.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use anyhow::Result;
use melvor_game::fishing::{FishSpot, FishTable, SpotRules, choose_spot, waiting_fish};
use melvor_game::{Recipe, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

use crate::{Bot, now};

/// Food names the Cooking page gives that are real names ("Shrimp", "Raw Beef"), not misreads.
static FOOD_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][a-z']+(?: [A-Za-z']+)*$").unwrap());

/// What the bot keeps about Fishing while it runs (not in the state file, as in Python).
#[derive(Debug, Default)]
pub struct FishingRun {
    /// Bait ran out: the next fishing run goes to the bait-box spot.
    pub bait_needed: bool,
    /// Every spot name a survey has read; one survey can miss a location.
    pub known_spots: BTreeSet<String>,
    pub last_bait_check: f64,
    /// When Windows last refused the real mouse (0: not since the user was back).
    pub real_failed_at: f64,
    refused_noted: bool,
}

/// A Fishing spot as earlier surveys read it. Its xp never changes, and an unlocked location stays unlocked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnownSpot {
    pub location: String,
    pub name: String,
    pub xp: i64,
    pub rares_done: bool,
    /// Surveys that read this xp in a row: from the second on it stands in for a read that failed.
    pub seen: u32,
}

/// Is this the name of a fish? The tooltip lists the catch under the spot's name; with that name unread the first fish took
/// its place ("Sea Bream" for Sea Edge), and that spot is in no list.
fn is_fish(name: &str, fish: &[String]) -> bool {
    fish.iter().any(|f| similar(f, name) >= 0.85)
}

/// Give a spot that was read as one of its fish its own name back: the known spot in that location with that xp. Without one
/// it is left out.
fn own_names(known: &mut Vec<KnownSpot>, spots: Vec<FishSpot>, fish: &[String]) -> Vec<FishSpot> {
    known.retain(|k| !is_fish(&k.name, fish));
    let mut out: Vec<FishSpot> = Vec::new();
    let (misread, good): (Vec<FishSpot>, Vec<FishSpot>) = spots.into_iter().partition(|s| is_fish(&s.name, fish));
    out.extend(good);
    for mut s in misread {
        let own = known.iter().find(|k| k.xp == s.xp && similar(&k.location, &s.location) >= 0.85);
        info!("fishing: a spot was read as the fish {} - {}", s.name, own.map_or("left out", |k| k.name.as_str()));
        if let Some(k) = own
            && !out.iter().any(|o| similar(&o.name, &k.name) >= 0.85)
        {
            s.name = k.name.clone();
            out.push(s);
        }
    }
    out
}

/// Learn the spots just read and add the known ones this survey missed. Gives all spots and the names added.
fn with_known(known: &mut Vec<KnownSpot>, mut spots: Vec<FishSpot>) -> (Vec<FishSpot>, Vec<String>) {
    for s in &spots {
        match known.iter_mut().find(|k| similar(&k.name, &s.name) >= 0.85) {
            Some(k) => {
                k.seen = if k.xp == s.xp { k.seen.saturating_add(1) } else { 1 };
                (k.location, k.name, k.xp, k.rares_done) = (s.location.clone(), s.name.clone(), s.xp, s.rares_done);
            }
            None => {
                let (location, name) = (s.location.clone(), s.name.clone());
                known.push(KnownSpot { location, name, xp: s.xp, rares_done: s.rares_done, seen: 1 });
            }
        }
    }
    let mut added = Vec::new();
    for k in known.iter().filter(|k| k.seen >= 2) {
        if !spots.iter().any(|s| similar(&s.name, &k.name) >= 0.85) {
            added.push(k.name.clone());
            spots.push(FishSpot { location: k.location.clone(), name: k.name.clone(), xp: k.xp, rares_done: k.rares_done });
        }
    }
    (spots, added)
}

/// The `fishing` section's weights for `choose_spot`, with Python's defaults.
pub fn spot_rules(f: &Value) -> SpotRules {
    let d = SpotRules::default();
    let num = |key: &str, default: f64| f.get(key).and_then(Value::as_f64).unwrap_or(default);
    SpotRules {
        bait_spot: f.get("bait_spot").and_then(Value::as_str).unwrap_or("").to_string(),
        rares_done_weight: num("rares_done_weight", d.rares_done_weight),
        backlog_limit: num("backlog_limit", d.backlog_limit as f64) as i64,
        cookable_boost: num("cookable_boost", d.cookable_boost),
        backlog_weight: num("backlog_weight", d.backlog_weight),
        heal_scale: num("heal_scale", d.heal_scale),
        variety: num("variety", d.variety),
    }
}

/// Food -> HP while good food runs low (fewer than `food_goal` pieces healing `good_heal` or more), so
/// Fishing goes for Lobster and Salmon instead of the spot with the most xp.
pub fn food_heals_if_low(food: &BTreeMap<String, (Option<i64>, Option<i64>)>, f: &Value) -> Option<BTreeMap<String, i64>> {
    let good = f.get("good_heal").and_then(Value::as_i64).unwrap_or(150);
    let goal = f.get("food_goal").and_then(Value::as_i64).unwrap_or(300);
    let stock: i64 = food.values().filter(|(_, h)| h.unwrap_or(0) >= good).map(|(s, _)| s.unwrap_or(0)).sum();
    if food.is_empty() || stock >= goal {
        return None;
    }
    info!("good food low ({stock} pieces healing {good}+): fishing prefers fish that heals more");
    Some(food.iter().filter_map(|(name, (_, h))| h.filter(|h| *h != 0).map(|h| (name.clone(), h))).collect())
}

/// A Fishing target that names a fish ("Raw Lobster" or "Lobster"): the unlocked spot that gives it, the one
/// with the most xp when several do. None when no spot is known to give it.
pub fn spot_for_fish<'a>(want: &str, spots: &'a [FishSpot], table: &FishTable) -> Option<&'a FishSpot> {
    let fish = want.trim().strip_prefix("Raw ").unwrap_or(want.trim());
    if fish.is_empty() {
        return None;
    }
    spots
        .iter()
        .filter(|s| {
            table
                .iter()
                .filter(|(spot, _)| similar(spot, &s.name) >= 0.8)
                .any(|(_, catch)| catch.keys().any(|f| similar(f, fish) >= 0.85))
        })
        .max_by_key(|s| s.xp)
}

impl<S: FrameSource + InputTarget> Bot<S> {
    fn fishing_cfg(&self) -> Value {
        self.cfg.rest.get("fishing").cloned().unwrap_or(Value::Object(Default::default()))
    }

    /// The bank's raw fish from the save into the fish table (the survey's counts go stale between surveys).
    fn fish_counts_from_save(&mut self) {
        let fish: BTreeSet<String> = self.rs.fish_table.values().flat_map(|m| m.keys().cloned()).collect();
        let counts: BTreeMap<String, i64> =
            fish.into_iter().filter_map(|f| self.bank_count(&format!("Raw {f}")).map(|n| (f, n))).collect();
        for spot_fish in self.rs.fish_table.values_mut() {
            for (fish, have) in spot_fish.iter_mut() {
                if let Some(n) = counts.get(fish) {
                    *have = Some(*n);
                }
            }
        }
    }

    /// The recipes show the raw fish left: keep the fish table current.
    pub(crate) fn note_raw_fish(&mut self, recipes: &[Recipe]) {
        for r in recipes {
            for spot_fish in self.rs.fish_table.values_mut() {
                for (fish, have) in spot_fish.iter_mut() {
                    if similar(fish, &r.name) >= 0.85 {
                        *have = Some(r.raw);
                    }
                }
            }
        }
    }

    /// Survey the Cooking page: the food stock (Thieving uses it) and which fish can be cooked.
    pub(crate) fn read_food(&mut self) -> Result<Vec<Recipe>> {
        let categories: Vec<String> = self
            .cfg
            .rest
            .get("cooking")
            .and_then(|c| c.get("categories"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_else(|| vec!["Basic Food".into()]);
        let recipes = self.g.survey_cooking(&categories)?;
        for r in &recipes {
            self.rs.food.insert(r.name.clone(), (r.stock, r.heals));
        }
        self.note_raw_fish(&recipes);
        if !recipes.is_empty() {
            self.rs.food.retain(|k, _| FOOD_NAME.is_match(k) && k.split(' ').next().is_some_and(|w| w.chars().count() > 2));
            self.save_state();
        }
        Ok(recipes)
    }

    /// Fish piled up in the bank that Cooking cannot cook yet (its level is too low).
    pub fn waiting_fish(&self) -> BTreeMap<String, i64> {
        if self.rs.fish_table.is_empty() || self.rs.food.is_empty() {
            return BTreeMap::new();
        }
        let limit = spot_rules(&self.fishing_cfg()).backlog_limit;
        let cookable: BTreeSet<String> = self.rs.food.keys().cloned().collect();
        waiting_fish(&self.rs.fish_table, &cookable, limit)
    }

    /// May the real mouse be tried? After Windows refused it (screen locked, or the display went off
    /// after an hour away) every retry fails until the user is back: try again only after input since
    /// the refusal. Before, it failed every 10 minutes all night.
    pub(crate) fn real_mouse_may(&mut self) -> bool {
        let failed = self.fishing.real_failed_at;
        if failed > 0.0 {
            if melvor_window::desktop::user_idle_seconds() > now() - failed {
                if !self.fishing.refused_noted {
                    info!("real mouse not now: refused while the screen was locked or off - waiting for the user to come back");
                    self.fishing.refused_noted = true;
                }
                return false;
            }
            (self.fishing.real_failed_at, self.fishing.refused_noted) = (0.0, false);
        }
        true
    }

    /// Pick a spot and fish there. `recheck` (already fishing): only move for a newly unlocked best spot.
    pub(crate) fn start_fishing(&mut self, step: &Step, recheck: bool) -> Result<bool> {
        let f = self.fishing_cfg();
        let flag = |key: &str, default: bool| f.get(key).and_then(Value::as_bool).unwrap_or(default);
        if !flag("auto_spot", true) {
            return if recheck { Ok(true) } else { self.g.start_fishing() };
        }
        let rules = spot_rules(&f);
        let steady = SpotRules { variety: 0.0, ..rules.clone() };
        let aware = flag("cooking_aware", true);
        if aware && self.rs.food.is_empty() {
            self.read_food()?; // which recipes are unlocked = which fish can be cooked
        }
        // The tooltips of six of the seven locations stayed away in two surveys in a row, and Fishing went to Gusty
        // Cliffside (+160) instead of Glowing Rift (+248).
        let fish: Vec<String> = self.rs.fish_table.values().flat_map(|f| f.keys().cloned()).collect::<BTreeSet<_>>().into_iter().collect();
        let read = own_names(&mut self.rs.spots, self.g.survey_fishing()?, &fish);
        self.rs.fish_table.retain(|spot, found| !(found.is_empty() && is_fish(spot, &fish)));
        let (spots, added) = with_known(&mut self.rs.spots, read);
        if !added.is_empty() {
            info!("fishing: not read this time, known from before: {}", added.join(", "));
        }
        self.save_state();
        let known = self.fishing.known_spots.clone();
        self.fishing.known_spots.extend(spots.iter().map(|s| s.name.clone())); // accumulate: one survey can miss a location
        let (mut fish, mut cookable): (Option<FishTable>, Option<BTreeSet<String>>) = (None, None);
        if aware && !spots.is_empty() && !self.rs.food.is_empty() {
            let entry = |table: &FishTable, name: &str| {
                table.iter().find(|(k, _)| similar(k, name) >= 0.8).map(|(_, v)| v.clone())
            };
            let age = now() - self.rs.fish_read_at;
            // Which fish a spot gives never changes: survey (every spot opened, 2.5 min with the character idle)
            // only for an empty table, a spot never surveyed, or once a week. The counts come from the save.
            // Before, a spot that never reads (Glowing Depths) and a 3-hour refresh made every Fishing turn start
            // with the whole survey.
            if self.rs.fish_table.is_empty()
                || age > 7.0 * 86400.0
                || (age > 3600.0 && spots.iter().any(|s| entry(&self.rs.fish_table, &s.name).is_none()))
            {
                // A spot the survey could not read keeps its earlier entry: the v0.11.8 spot list often does not
                // read, and an empty survey wiped the table. One never read at all gets an empty entry, so it
                // does not bring the survey back every turn.
                let fresh = self.g.survey_fish(&spots)?;
                for (spot, found) in fresh {
                    if !found.is_empty() {
                        self.rs.fish_table.insert(spot, found);
                    } else if entry(&self.rs.fish_table, &spot).is_none() {
                        self.rs.fish_table.insert(spot, BTreeMap::new());
                    }
                }
                for s in &spots {
                    if entry(&self.rs.fish_table, &s.name).is_none() {
                        self.rs.fish_table.insert(s.name.clone(), BTreeMap::new());
                    }
                }
                self.rs.fish_read_at = now();
                self.save_state();
            } else {
                self.fish_counts_from_save();
            }
            fish = Some(spots.iter().map(|s| (s.name.clone(), entry(&self.rs.fish_table, &s.name).unwrap_or_default())).collect());
            cookable = Some(self.rs.food.keys().cloned().collect());
            let waiting = self.waiting_fish();
            if !waiting.is_empty() {
                let level = self.levels.get("Cooking").copied();
                let next = self.g.recipes.cooking_locked.iter().copied().filter(|n| level.is_none_or(|l| *n > l)).min();
                let mut piles: Vec<(&String, &i64)> = waiting.iter().collect();
                piles.sort_by_key(|(_, c)| -**c);
                info!(
                    "cannot be cooked yet (Cooking {}, next recipe at {}): {} -> prefer spots with fish Cooking can use",
                    level.map_or("?".into(), |l| l.to_string()),
                    next.map_or("?".into(), |n| n.to_string()),
                    piles.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", ")
                );
            }
        }
        // A row that names a spot or a fish stays there: the re-check after a level-up does not move it.
        let want = step.target.as_deref().unwrap_or("").trim().to_string();
        let fixed: Option<FishSpot> = spots
            .iter()
            .filter(|s| !want.is_empty() && similar(&s.name, &want) >= 0.8)
            .max_by(|a, b| similar(&a.name, &want).total_cmp(&similar(&b.name, &want)))
            .or_else(|| spot_for_fish(&want, &spots, &self.rs.fish_table))
            .cloned();
        if recheck && let Some(f) = &fixed {
            let current = self.status.as_ref().map(|s| s.detail.clone()).unwrap_or_default();
            if similar(&f.name, &current) >= 0.8 {
                self.g.location_popup(false)?;
                return Ok(true);
            }
        }
        let spot: Option<FishSpot> = if let Some(f) = fixed {
            info!("fishing: {want} -> {}", f.name);
            Some(f)
        } else if recheck {
            let best = choose_spot(&spots, &steady, false, fish.as_ref(), cookable.as_ref(), None).cloned();
            let current = self.status.as_ref().map(|s| s.detail.clone()).unwrap_or_default();
            // Stay when already on the best spot, or when the best one is not new (the bot may have chosen
            // another spot on purpose, for variety or bait). With no earlier survey (bot just started)
            // "not the best" is enough to move.
            // The spot it fishes at missing from the survey says nothing about how good it is.
            let seen = spots.iter().any(|s| similar(&s.name, &current) >= 0.8);
            let stay = match &best {
                None => true,
                Some(_) if !current.is_empty() && !seen => {
                    info!("fishing: {current} was not read this time - staying");
                    true
                }
                Some(b) => similar(&b.name, &current) >= 0.8 || known.iter().any(|k| similar(&b.name, k) >= 0.8),
            };
            if stay {
                self.g.location_popup(false)?;
                return Ok(true);
            }
            let best = best.unwrap();
            info!("better fishing spot: {} (+{} xp)", best.name, best.xp);
            Some(best)
        } else {
            // The row's target: "auto" (xp, food fish while good food runs low), "food" (always the fish that
            // heals most), "xp" (most xp, food ignored) or a spot by name.
            let bait_needed = self.fishing.bait_needed;
            // Python's max: the first of equal ones.
            let mut named: Option<&FishSpot> = None;
            for s in spots.iter().filter(|s| !want.is_empty() && similar(&s.name, &want) >= 0.8) {
                if named.is_none_or(|n| similar(&s.name, &want) > similar(&n.name, &want)) {
                    named = Some(s);
                }
            }
            if let Some(s) = named {
                Some(s.clone())
            } else if want.eq_ignore_ascii_case("food") {
                let heals: BTreeMap<String, i64> =
                    self.rs.food.iter().filter_map(|(n, (_, h))| h.filter(|h| *h != 0).map(|h| (n.clone(), h))).collect();
                choose_spot(&spots, &steady, bait_needed, fish.as_ref(), cookable.as_ref(), Some(&heals)).cloned()
            } else if want.eq_ignore_ascii_case("xp") {
                choose_spot(&spots, &steady, bait_needed, None, None, None).cloned()
            } else {
                let heals = food_heals_if_low(&self.rs.food, &f);
                choose_spot(&spots, &rules, bait_needed, fish.as_ref(), cookable.as_ref(), heals.as_ref()).cloned()
            }
        };
        let Some(spot) = spot else {
            warn!("Fishing: no spots read; fishing at the current spot");
            return self.g.start_fishing();
        };
        if self.fishing.bait_needed && similar(&spot.name, &rules.bait_spot) >= 0.8 {
            info!("out of bait: fishing at {} for bait boxes (open them in the bank)", spot.name);
        }
        let may = self.real_mouse_may();
        let out = self.g.start_fishing_at(&spot, flag("use_bait", false), may)?;
        if out.real_failed {
            self.fishing.real_failed_at = now();
        }
        self.fishing.bait_needed = out.bait_needed;
        if out.bait_needed {
            let to = if rules.bait_spot.is_empty() { "the best spot" } else { rules.bait_spot.as_str() };
            warn!("no bait left: next fishing run goes to {to}");
        }
        self.target_name = if out.started { spot.name.clone() } else { String::new() };
        Ok(out.started)
    }

    /// While fishing and the user is away: move to the biggest bait stack now and then, so every bait
    /// gets used and an empty stack never stays selected.
    pub(crate) fn tend_bait(&mut self) -> Result<()> {
        let f = self.fishing_cfg();
        let fishing_now = self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Fishing"));
        let every = f.get("bait_minutes").and_then(Value::as_f64).unwrap_or(15.0) * 60.0;
        if !f.get("use_bait").and_then(Value::as_bool).unwrap_or(false)
            || !fishing_now
            || now() - self.fishing.last_bait_check < every
            || !self.real_mouse_may()
            || !self.g.real_allowed()
        {
            return Ok(());
        }
        self.fishing.last_bait_check = now();
        info!("choosing the bait");
        if self.g.open_skill("Fishing")? {
            let (left, real_failed) = self.g.choose_bait(true)?;
            if real_failed {
                self.fishing.real_failed_at = now();
            }
            if !left {
                self.event("warn", "Fishing: every bait stack is empty");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_from_config_with_python_defaults() {
        let f: Value = serde_json::from_str(r#"{"variety": 0.1, "bait_spot": "Dock Waters", "backlog_limit": 150}"#).unwrap();
        let r = spot_rules(&f);
        assert_eq!((r.variety, r.bait_spot.as_str(), r.backlog_limit), (0.1, "Dock Waters", 150));
        assert_eq!((r.rares_done_weight, r.cookable_boost, r.backlog_weight, r.heal_scale), (0.6, 2.0, 0.2, 150.0));
    }

    #[test]
    fn heals_only_while_good_food_is_low() {
        let f = Value::Object(Default::default());
        let mut food = BTreeMap::from([
            ("Lobster".to_string(), (Some(100), Some(200))),
            ("Shrimp".to_string(), (Some(900), Some(30))),
            ("Junk".to_string(), (Some(5), None)),
        ]);
        // 100 pieces healing 150+ < 300: the heals of every food that heals.
        let heals = food_heals_if_low(&food, &f).unwrap();
        assert_eq!(heals, BTreeMap::from([("Lobster".to_string(), 200), ("Shrimp".to_string(), 30)]));
        food.insert("Swordfish".into(), (Some(250), Some(250)));
        assert_eq!(food_heals_if_low(&food, &f), None);
        assert_eq!(food_heals_if_low(&BTreeMap::new(), &f), None);
    }

    #[test]
    fn a_spot_not_read_is_known_from_before() {
        let spot = |l: &str, n: &str, xp: i64| FishSpot { location: l.into(), name: n.into(), xp, rares_done: false };
        let all = vec![spot("Coast", "Windy Bay", 92), spot("Deep", "Bright Rift", 248)];
        let mut known = Vec::new();
        assert_eq!(with_known(&mut known, all.clone()), (all.clone(), vec![]));
        // Read once only: that may have been a misread.
        assert_eq!(with_known(&mut known.clone(), all[..1].to_vec()).0.len(), 1);
        with_known(&mut known, all.clone());
        assert_eq!(with_known(&mut known, all[..1].to_vec()), (all.clone(), vec!["Bright Rift".to_string()]));
        // Another xp than before: not trusted until it is read twice.
        with_known(&mut known, vec![spot("Deep", "Bright Rift", 24)]);
        assert_eq!(with_known(&mut known, vec![]).0, all[..1].to_vec());
    }

    #[test]
    fn a_spot_is_not_named_after_its_fish() {
        let spot = |l: &str, n: &str, xp: i64| FishSpot { location: l.into(), name: n.into(), xp, rares_done: false };
        let fish = vec!["Blue Carp".to_string(), "Perch".to_string()];
        let mut known = Vec::new();
        with_known(&mut known, vec![spot("Pier", "Blue Edge", 115), spot("Pier", "Pier Walk", 50), spot("Pier", "Blue Carp", 115)]);
        // The wrong name is forgotten and the spot gets its own back; a fish at an unknown spot is left out.
        let read = vec![spot("Pier", "Blue Carp", 115), spot("Pier", "Pier Walk", 50), spot("Coast", "Perch", 115)];
        let names: Vec<String> = own_names(&mut known, read, &fish).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["Pier Walk", "Blue Edge"]);
        assert!(!known.iter().any(|k| k.name == "Blue Carp"));
        // Both read: one stays.
        let both = vec![spot("Pier", "Blue Edge", 115), spot("Pier", "Blue Carp", 115)];
        assert_eq!(own_names(&mut known, both, &fish).len(), 1);
    }

    #[test]
    fn a_fish_target_finds_its_spot() {
        let spot = |n: &str, xp: i64| FishSpot { location: "L".into(), name: n.into(), xp, rares_done: false };
        let spots = vec![spot("Rocky Shores", 90), spot("Windy Bay", 60), spot("Gusty Cliffside", 70)];
        let mut table = FishTable::new();
        table.insert("Rocky Shores".into(), [("Lobster".to_string(), None), ("Sardine".to_string(), None)].into());
        table.insert("Windy Bay".into(), [("Cod".to_string(), None), ("Mackerel".to_string(), None)].into());
        table.insert("Gusty Cliffside".into(), [("Cod".to_string(), None)].into());
        assert_eq!(spot_for_fish("Raw Lobster", &spots, &table).map(|s| s.name.as_str()), Some("Rocky Shores"));
        assert_eq!(spot_for_fish("Cod", &spots, &table).map(|s| s.name.as_str()), Some("Gusty Cliffside"));
        assert!(spot_for_fish("Raw Shark", &spots, &table).is_none());
    }
}

