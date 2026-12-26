//! Recipe skills in the rotation, ported from `Bot` in `bot/main.py`: `start_cooking`,
//! `start_firemaking`, `tend_fire` and `start_recipe_skill` (Fletching, Runecrafting, Crafting,
//! Herblore, Smithing).
//!
//! Herblore with nothing to make gets Vials first (`supply_vials`, at most hourly).

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use std::collections::BTreeMap;

use melvor_game::bank::potion_base;
use melvor_game::text::other_item;
use melvor_game::{Recipe, same_item, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde_json::Value;
use tracing::{info, warn};

use crate::{Bot, now};

/// Skills made on a recipe page like Cooking's (Cooking and Firemaking have their own rules).
pub const RECIPE_SKILLS: &[&str] = &["Fletching", "Runecrafting", "Crafting", "Herblore", "Smithing"];

static LEVEL_GOAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)level\s*(\d+)").unwrap());
static LEVEL_TARGET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^level\s*\d").unwrap());
/// Herblore target that keeps a stock of every potion: `until` is the pieces per potion (default
/// `POTION_GOAL`), bank and Toolbelt together.
pub const ALL_POTIONS: &str = "all potions";
pub const POTION_GOAL: i64 = 50;

/// Is this the Herblore step that keeps every potion in stock?
pub fn all_potions_step(step: &Step) -> bool {
    step.skill == "Herblore" && step.target.as_deref().is_some_and(|t| t.trim().eq_ignore_ascii_case(ALL_POTIONS))
}

/// The potions to make, most short first: per potion (its name without the tier code) the highest recipe in
/// reading order that has its first ingredient, while the stock is under `goal`. `stock` is keyed by the same
/// base name. Returns (stock, recipe).
pub fn potions_to_make(recipes: &[Recipe], stock: &BTreeMap<String, i64>, goal: i64) -> Vec<(i64, Recipe)> {
    let mut best: BTreeMap<String, Recipe> = BTreeMap::new();
    for r in recipes.iter().filter(|r| r.name.contains("Potion") && r.raw >= r.need.max(1)) {
        best.insert(potion_key(&r.name), r.clone()); // later = higher tier
    }
    let mut out: Vec<(i64, Recipe)> = best
        .into_iter()
        .map(|(base, r)| (stock.get(&base).copied().unwrap_or(0), r))
        .filter(|(have, _)| *have < goal)
        .collect();
    out.sort_by_key(|(have, _)| *have);
    out
}

/// Seconds of a batch whose times do not read from the panel: the slowest one seen (Farming Potion, 142 s).
const SLOW_BATCH: f64 = 145.0;

/// Without a potion after this long (s) an ingredient is missing: one batch, and the save is written some 10 s behind.
/// A fixed 75 s stopped every Farming Potion (137 s before the first bottle) as "another ingredient missing".
pub fn first_batch(batch: f64) -> f64 {
    batch + 30.0
}

/// The longest wait (s) for `n` potions at `batch` seconds per 10 or more, with room for the save's delay.
pub fn topup_seconds(n: i64, batch: f64) -> f64 {
    (30.0 + (n as f64 / 10.0).ceil() * batch).min(900.0)
}

/// The next lower tier of the same potion with its first ingredient in the bank (recipes come lowest tier first).
pub fn lower_tier(recipes: &[Recipe], r: &Recipe) -> Option<Recipe> {
    let at = recipes.iter().position(|x| x.name == r.name)?;
    recipes[..at].iter().rev().find(|x| potion_key(&x.name) == potion_key(&r.name) && x.raw >= x.need.max(1)).cloned()
}

/// The key a potion is counted under: lower-case letters up to "potion", so "Melee Potion PI-A", the merged status
/// read "Meleepotion" and the save's "Melee Potion" all give "meleepotion". With the spaced name as key a status
/// read of "Meleepotion" never matched the stock, the step took it for short and made 10,336 of a goal of 50.
/// May the bot make (`what` "make") or put on ("equip") this potion? `potions` in the config holds the ones switched
/// off in Settings > Potions: {"Melee Potion": {"make": false, "equip": false}}. Everything else is on.
pub fn potion_allowed(potions: Option<&Value>, name: &str, what: &str) -> bool {
    let key = potion_key(name);
    potions
        .and_then(Value::as_object)
        .and_then(|m| m.iter().find(|(k, _)| potion_key(k) == key))
        .and_then(|(_, v)| v.get(what))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

pub fn potion_key(name: &str) -> String {
    let s: String = name.chars().filter(|c| c.is_ascii_alphabetic()).collect::<String>().to_lowercase();
    match s.rfind("potion") {
        Some(i) => s[..i + "potion".len()].to_string(),
        None => s,
    }
}

/// A potion's name without its tier, from the save's item id: "MelvorBase:PoisonFishPotionP1A" gives "Poison Fish
/// Potion". The display name ("Poison Fish Potion P 1A") kept the tier, `potion_base` did not cut it, and every
/// potion counted 0: the all-potions step went on making a stocked Poison Fish Potion (5,340 of a goal of 50).
pub fn potion_id_base(item: &str) -> Option<String> {
    let id = item.rsplit(':').next().unwrap_or(item);
    let at = id.rfind("Potion")?;
    Some(melvor_save::display_name(&id[..at + "Potion".len()]))
}

static CHOOSING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(best|least|random|level\s*\d)").unwrap());

/// Level at which an activity is done: `until_level`, or a target like "level 5".
pub fn goal_level(step: &Step) -> Option<u32> {
    if let Some(n) = step.rest.get("until_level").and_then(Value::as_u64) {
        return Some(n as u32);
    }
    LEVEL_GOAL.captures(step.target.as_deref().unwrap_or("")).and_then(|m| m[1].parse().ok())
}

/// Most xp per make, counted down for recipes with input for fewer than `enough` makes.
fn score(r: &Recipe, enough: i64) -> f64 {
    let makes = r.raw / r.need.max(1);
    r.xp.unwrap_or(1) as f64 * (makes as f64 / enough.max(1) as f64).min(1.0)
}

/// Order to try recipes in: categories as listed (basic first); within one, the most xp per make, and
/// recipes within 15% of the best take turns (made longest ago first). A named recipe goes first.
pub fn recipe_order(recipes: &[Recipe], made: &std::collections::BTreeMap<String, f64>, enough: i64, wanted: &str) -> Vec<Recipe> {
    let ready: Vec<&Recipe> = recipes.iter().filter(|r| r.raw >= r.need).collect();
    let mut categories: Vec<&str> = Vec::new();
    for r in recipes {
        if !categories.contains(&r.category.as_str()) {
            categories.push(&r.category);
        }
    }
    let mut order: Vec<Recipe> = Vec::new();
    for category in categories {
        let mut ranked: Vec<&Recipe> = ready.iter().copied().filter(|r| r.category == category).collect();
        ranked.sort_by(|a, b| score(b, enough).total_cmp(&score(a, enough))); // stable, like Python's sort
        let Some(first) = ranked.first() else { continue };
        let top = score(first, enough);
        let mut close: Vec<&Recipe> = ranked.iter().copied().filter(|r| score(r, enough) >= 0.85 * top).collect();
        close.sort_by(|a, b| made.get(&a.name).unwrap_or(&0.0).total_cmp(made.get(&b.name).unwrap_or(&0.0)));
        let rest: Vec<&Recipe> = ranked.iter().copied().filter(|r| !close.iter().any(|c| std::ptr::eq(*c, *r))).collect();
        order.extend(close.into_iter().chain(rest).cloned());
    }
    order.sort_by_key(|r| similar(&r.name, wanted) < 0.8); // stable: a named recipe goes first
    order
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// `potion_allowed` with this bot's config.
    pub(crate) fn potion_on(&self, name: &str, what: &str) -> bool {
        potion_allowed(self.cfg.rest.get("potions"), name, what)
    }

    /// The potions switched off for putting on (Settings > Potions).
    pub(crate) fn potions_off(&self, what: &str) -> Vec<String> {
        let map = self.cfg.rest.get("potions").and_then(Value::as_object);
        map.map(|m| m.keys().filter(|k| !self.potion_on(k, what)).cloned().collect()).unwrap_or_default()
    }

    /// A number in a config section (`cooking.min_raw`).
    pub(crate) fn sub_num(&self, section: &str, key: &str, default: f64) -> f64 {
        self.cfg.rest.get(section).and_then(|s| s.get(key)).and_then(Value::as_f64).unwrap_or(default)
    }

    fn doing(&self, skill: &str, name: &str) -> bool {
        self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some(skill) && similar(&st.detail, name) >= 0.8 && !other_item(&st.detail, name))
    }

    /// Cook the best-healing food there are ingredients for (or the recipe the step names).
    pub(crate) fn start_cooking(&mut self, step: &Step) -> Result<bool> {
        let mut categories: Vec<String> = self
            .cfg
            .rest
            .get("cooking")
            .and_then(|c| c.get("categories"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_else(|| vec!["Basic Food".into()]);
        let min_raw = self.sub_num("cooking", "min_raw", 10.0) as i64;
        // A recipe by name may sit in another category than the configured ones: Apple Pie is in Intermediate Food,
        // and with Basic Food only the step skipped for "no raw fish".
        let named = step.target.as_deref().map(str::trim).filter(|w| !w.is_empty() && !["auto", "best", "food"].contains(&w.to_lowercase().as_str()));
        if let Some(want) = named
            && let Some((_, category)) = self.recipe_location(want, false)?.filter(|(s, _)| s == "Cooking")
            && !categories.contains(&category)
        {
            categories.push(category);
        }
        let mut recipes = self.g.survey_cooking(&categories)?;
        for r in &recipes {
            self.rs.food.insert(r.name.clone(), (r.stock, r.heals));
        }
        self.note_raw_fish(&recipes);
        if !recipes.is_empty() {
            self.save_state();
        }
        let lacking = self.drop_lacking("Cooking", &mut recipes);
        let full = self.bank_full();
        // A fish an until step keeps a stock of is not cooked ("Fishing Raw Shrimp until 150"): the game cooks
        // until the fish is gone.
        let reserved: Vec<String> = recipes.iter().filter(|r| self.until_gathering(&format!("Raw {}", r.name))).map(|r| r.name.clone()).collect();
        if !reserved.is_empty() {
            info!("Cooking: not cooking {} (an until step keeps that raw fish)", reserved.join(", "));
        }
        // With a full bank only food already in stock: a food never made is a new item, and would be lost.
        // Only the first ingredient is read: a recipe that did not start (Apple Pie with Sweet Dough but no Apple)
        // rests 2 h. Before, the step pressed Create every minute for 25 minutes.
        let t = now();
        let rested = |r: &Recipe| t - self.rs.failed_recipes.get(&format!("Cooking|{}", r.name)).copied().unwrap_or(0.0) > 7200.0;
        let ready: Vec<&Recipe> = recipes
            .iter()
            .filter(|r| r.raw >= min_raw && (!full || r.stock.unwrap_or(0) > 0) && !reserved.contains(&r.name) && rested(r))
            .collect();
        if ready.is_empty() {
            self.skip_reason = "nothing to cook".into();
            return Ok(false);
        }
        let want = step.target.as_deref().unwrap_or("").trim();
        let best = if !want.is_empty() && !["auto", "best"].contains(&want.to_lowercase().as_str()) {
            // A recipe by name ("Lobster"): that one, while there is fish for it.
            match ready.iter().find(|r| similar(&r.name, want) >= 0.85) {
                Some(r) => *r,
                None => {
                    let what = lacking.iter().find(|(n, _)| similar(n, want) >= 0.85).map(|(_, w)| w.join(" and "));
                    self.skip_reason = what.map_or_else(|| format!("no ingredients for {want}"), |w| format!("{want} needs {w}"));
                    return Ok(false);
                }
            }
        } else {
            // Python's max: the first of equal ones.
            let mut best = ready[0];
            for r in &ready[1..] {
                if r.heals > best.heals {
                    best = r;
                }
            }
            best
        };
        if self.doing("Cooking", &best.name) {
            info!("Cooking: {} already running", best.name);
        } else {
            if !self.g.cook(best)? {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_secs_f64(2.5));
            let mut st = self.g.status()?;
            if st.skill.as_deref() != Some("Cooking") {
                // A lost click left 30 Raw Mackerel uncooked and ended the turn: look again, then press Create once more.
                std::thread::sleep(Duration::from_secs_f64(2.0));
                st = self.g.status()?;
                if st.skill.as_deref() != Some("Cooking") && self.g.cook(best)? {
                    info!("Cooking: {} had not started - pressed Create again", best.name);
                    std::thread::sleep(Duration::from_secs_f64(2.5));
                    st = self.g.status()?;
                }
            }
            // The recipe itself must run: Chicken still cooking from the turn before counted as Apple Pie for 7 min.
            let other = !st.detail.trim().is_empty() && similar(&st.detail, &best.name) < 0.7 && !st.detail.contains(&best.name);
            if st.skill.as_deref() != Some("Cooking") || other {
                if other {
                    let _ = self.g.stop_creating("Cooking");
                }
                self.rs.failed_recipes.insert(format!("Cooking|{}", best.name), now());
                self.save_state();
                info!("Cooking: {} did not start (another ingredient missing?) - not again for 2 h", best.name);
                self.skip_reason = format!("{} did not start (an ingredient is missing)", best.name);
                return Ok(false);
            }
            self.rs.failed_recipes.remove(&format!("Cooking|{}", best.name));
        }
        self.target_name = best.name.clone();
        Ok(true)
    }

    /// Burn the highest log recipe there are logs for (the list is in unlock order), and leave the
    /// reserve of every kind: shop upgrades and Fletching need them.
    pub(crate) fn start_firemaking(&mut self) -> Result<bool> {
        let logs = self.g.survey_firemaking()?;
        self.fire_logs = logs.iter().map(|r| (r.name.clone(), r.raw)).collect();
        let base_keep = self.sub_num("firemaking", "keep", 200.0) as i64;
        let min_logs = self.sub_num("firemaking", "min_logs", 10.0) as i64;
        // An until step on a log ("Maple Tree until 1000") raises its reserve to that goal.
        let keeps: Vec<i64> = logs.iter().map(|r| self.until_goal(&r.name).unwrap_or(0).max(base_keep)).collect();
        let Some(i) = (0..logs.len()).rev().find(|&i| logs[i].raw - keeps[i] >= min_logs) else {
            self.skip_reason = format!("no logs to burn above the reserve of {base_keep}");
            return Ok(false);
        };
        let (best, keep) = (logs[i].clone(), keeps[i]);
        if self.doing("Firemaking", &best.name) {
            info!("Firemaking: {} already burning", best.name);
        } else if !self.g.burn(&best)? {
            return Ok(false);
        }
        self.target_name = best.name.clone();
        if keep > 0 && self.cfg.rotation.len() > 1 {
            // The game burns until the logs are gone; leave in time to keep the reserve.
            let budget = (best.raw - keep) as f64 * self.g.recipes.burn_interval;
            self.duration = if self.duration > 0.0 { self.duration.min(budget) } else { budget };
            info!("Firemaking: {} {} to burn, keep {keep} -> at most {:.0} min", best.raw - keep, best.name, self.duration / 60.0);
        }
        Ok(true)
    }

    /// While burning: look at the log count every couple of minutes and stop at the reserve. The time
    /// estimate alone burned 734 Normal Logs down to 37. True = left Firemaking.
    pub(crate) fn tend_fire(&mut self) -> Result<bool> {
        let burning_now = self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Firemaking"));
        if !burning_now || now() - self.fire_look < 120.0 {
            return Ok(false);
        }
        self.fire_look = now();
        let base_keep = self.sub_num("firemaking", "keep", 200.0) as i64;
        let logs = self.g.survey_firemaking()?;
        self.fire_logs = logs.iter().map(|r| (r.name.clone(), r.raw)).collect();
        let name = if self.target_name.is_empty() {
            self.status.as_ref().map(|s| s.detail.clone()).unwrap_or_default()
        } else {
            self.target_name.clone()
        };
        let burning = logs.iter().find(|r| similar(&r.name, &name) >= 0.8);
        let keep = burning.and_then(|b| self.until_goal(&b.name)).unwrap_or(0).max(base_keep);
        if let Some(burning) = burning
            && burning.raw <= keep
        {
            info!("Firemaking: {} {} left, the reserve is {keep} -> stop", burning.raw, burning.name);
            self.g.stop_burning()?;
            if self.cfg.rotation.len() > 1 {
                self.next_activity(&format!("{} down to the reserve", burning.name))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Make something on a recipe page, mostly to train the skill up to a goal level.
    pub(crate) fn start_recipe_skill(&mut self, step: &Step) -> Result<bool> {
        let skill = step.skill.as_str();
        if let Some(goal) = goal_level(step)
            && let Some(&level) = self.levels.get(skill)
            && level >= goal
        {
            self.skip_reason = format!("{skill} is level {level}, goal {goal} reached");
            return Ok(false);
        }
        // A step that makes one named recipe only ("Air Rune" with "only", or an until step) does not count
        // another recipe of the skill as doing it: a resumed "Air Rune only" step went on making Fire Runes.
        let wanted_only = step.target.clone().unwrap_or_default();
        let all_potions = all_potions_step(step);
        // A Herblore until step for one potion makes its shortfall and stops, like the all-potions step: left
        // running, "Poison Fish Potion until 500" reached 1,720 while a nine-minute errand round kept the until check
        // away (2026-12-13; potions come at about 3 a second).
        let potion_until = skill == "Herblore"
            && !all_potions
            && step.rest.get("until").and_then(Value::as_i64).is_some_and(|g| g > 0)
            && potion_key(&wanted_only).ends_with("potion");
        let topup = all_potions || potion_until;
        let only_named = !all_potions
            && !wanted_only.is_empty()
            && !CHOOSING.is_match(&wanted_only)
            && !LEVEL_TARGET.is_match(&wanted_only)
            && (step.rest.get("only").and_then(Value::as_bool).unwrap_or(false) || step.rest.contains_key("until"));
        if let Some(st) = self.status.clone()
            && st.skill.as_deref() == Some(skill)
        {
            let stocked = potion_until || all_potions && {
                let goal = step.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0).unwrap_or(POTION_GOAL);
                self.potion_stock().get(&potion_key(&st.detail)).is_some_and(|n| *n >= goal)
            };
            if stocked {
                // Stop it first: the next Create may not start (an herb missing), and the stocked potion still
                // running then passed for the new one (Mining Potion P2-B "started" while Melee Potion went on).
                info!("{skill}: making {} - stopping it to make only what is short", st.detail);
                self.g.stop_creating(skill)?;
            } else if !only_named || st.detail.is_empty() || similar(&st.detail, &wanted_only) >= 0.9 && !other_item(&st.detail, &wanted_only) {
                info!("{skill}: already making {}", if st.detail.is_empty() { "something" } else { &st.detail });
                self.target_name = st.detail.clone();
                return Ok(true);
            }
            if !stocked {
                info!("{skill}: making {}, but this step makes {wanted_only} only - switching", st.detail);
            }
        }
        let categories: Option<Vec<String>> = step
            .rest
            .get("categories")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect());
        let wanted = step.target.clone().unwrap_or_default();
        let categories = match categories {
            None if all_potions => None, // every category
            // Smithing has 15 categories: a named target reads only the one that makes it.
            None if !wanted.is_empty() && goal_level(step).is_none() => self
                .recipe_location(&wanted, false)?
                .filter(|(s, _)| s == skill)
                .map(|(_, category)| vec![category]),
            other => other,
        };
        if all_potions {
            let goal = step.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0).unwrap_or(POTION_GOAL);
            self.craft_potion_runes(goal)?;
        }
        let mut recipes = self.g.survey_recipes(skill, categories.as_deref())?;
        if skill == "Herblore"
            && !recipes.is_empty()
            && !recipes.iter().any(|r| r.raw >= r.need)
            && now() - self.vials_tried > 3600.0
        {
            // Every potion starts with a Vial. Make some: sand (Shop) -> Molten Glass -> Pack of Vials.
            self.vials_tried = now();
            if self.supply_vials()? {
                recipes = self.g.survey_recipes(skill, categories.as_deref())?;
            }
        }
        if skill == "Herblore" {
            self.name_potions(&mut recipes);
        }
        let seen: Vec<_> = recipes.iter().map(|r| (r.name.clone(), (skill.to_string(), r.category.clone()))).collect();
        if !self.rs.recipe_index.items.is_empty() && self.rs.recipe_index.learn(seen) {
            self.save_state();
        }
        let on_page: Vec<String> = recipes.iter().map(|r| r.name.clone()).collect();
        let lacking = self.drop_lacking(skill, &mut recipes);
        let enough = self.sub_num("recipes", "min_makes", 100.0) as i64;
        let made = self.rs.recipes_made.get(skill).cloned().unwrap_or_default();
        let mut order = recipe_order(&recipes, &made, enough, &wanted);
        let mut short: BTreeMap<String, i64> = BTreeMap::new();
        let mut topped = 0usize;
        if all_potions {
            let goal = step.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0).unwrap_or(POTION_GOAL);
            let stock = self.potion_stock();
            let mut todo = potions_to_make(&recipes, &stock, goal);
            todo.retain(|(_, r)| self.potion_on(&r.name, "make"));
            let shown: Vec<String> = todo.iter().map(|(n, r)| format!("{} {n}/{goal}", r.name)).collect();
            info!("Herblore: potions under {goal}: {}", if shown.is_empty() { "none that can be made".into() } else { shown.join(", ") });
            short = todo.iter().map(|(n, r)| (potion_key(&r.name), goal - n)).collect();
            order = todo.into_iter().map(|(_, r)| r).collect();
            if order.is_empty() {
                self.skip_reason = format!("no potion under {goal} with ingredients");
                return Ok(false);
            }
        }
        if potion_until {
            let goal = step.rest.get("until").and_then(Value::as_i64).unwrap_or(POTION_GOAL);
            let have = self.potion_stock().get(&potion_key(&wanted_only)).copied().unwrap_or(0);
            if have >= goal {
                self.skip_reason = format!("{have} {wanted_only}, goal {goal} reached");
                return Ok(false);
            }
            short.insert(potion_key(&wanted_only), goal - have);
        }
        // A supply or until step, or a Smithing step that names its recipe: that recipe or nothing.
        let named = !all_potions && !wanted.is_empty() && !CHOOSING.is_match(&wanted) && !LEVEL_TARGET.is_match(&wanted);
        let only = step.rest.get("only").and_then(Value::as_bool).unwrap_or(false) || step.rest.contains_key("until");
        if !all_potions && (only || (skill == "Smithing" && named)) && !wanted.is_empty() {
            let read = std::mem::take(&mut order);
            order = named_recipes(read.clone(), &wanted);
            if let Some((name, what)) = lacking.iter().find(|(n, _)| order.is_empty() && same_item(n, &wanted, 0.9)) {
                self.skip_reason = format!("{name} needs {}", what.join(" and "));
                return Ok(false);
            }
            if order.is_empty()
                && let Some(guess) = unread_named(&read, &wanted, step)
            {
                // The last card of a list is not read on every look: "Death Rune" was missing twice and the supply
                // turn ended as "nothing to make" with 1,500 Rune Essence in the bank. create_recipe scrolls for it.
                info!("{skill}: {wanted} not among the cards read - looking for it in {}", guess.category);
                order = vec![guess];
            }
        }
        // A recipe that did not start lacks an ingredient the bot cannot see (only the first is read):
        // leave it alone for two hours. A named recipe gets one try per turn anyway.
        if !named {
            let t = now();
            order.retain(|r| t - self.rs.failed_recipes.get(&format!("{skill}|{}", r.name)).copied().unwrap_or(0.0) > 7200.0);
        }
        // A Smithing step for pure xp may use the Sacrificial Anvil ("anvil": true): outputs are destroyed for
        // their sale value, with a chance of 1.1x xp or 1.1x value. Never on a step whose items are needed.
        self.g.recipes.anvil_want = skill == "Smithing" && anvil_allowed(step, &self.cfg.rotation);
        // What runs before the first Create: a recipe that cannot start leaves it running.
        let running = if order.is_empty() { None } else { self.g.status()?.skill };
        let mut queue: std::collections::VecDeque<Recipe> = order.into();
        while let Some(r) = queue.pop_front() {
            if !self.g.create_recipe(skill, &r)? || self.g.dry_run {
                continue;
            }
            std::thread::sleep(Duration::from_secs_f64(2.5));
            let key = format!("{skill}|{}", r.name);
            let mut st_now = self.g.status()?;
            if st_now.skill.as_deref() != Some(skill) && st_now.skill == running {
                // What ran before still runs: a lost click, or a slow game. Look once more and press Create again before
                // the recipe is passed over for two hours (a Woodcutting Potion with every ingredient in stock was).
                std::thread::sleep(Duration::from_secs_f64(2.0));
                st_now = self.g.status()?;
                if st_now.skill.as_deref() != Some(skill) && self.g.create_recipe(skill, &r)? {
                    info!("{skill}: {} had not started - pressed Create again", r.name);
                    std::thread::sleep(Duration::from_secs_f64(2.5));
                    st_now = self.g.status()?;
                }
            }
            let now_doing = st_now.skill.clone();
            if let Some(other) = now_doing.as_deref().filter(|s| *s != skill && running.as_deref() != Some(*s)) {
                // Another skill started: this was not the skill's page. Trying the rest of the list
                // would only make one wrong recipe after another.
                warn!("{skill}: Create started {other} - wrong page, stopping here");
                self.skip_reason = format!("{skill} page did not open ({other} started)");
                return Ok(false);
            }
            // The all-potions step wants the potion it pressed Create for, not one still running from before.
            let detail = st_now.detail.clone();
            let other_potion = all_potions && is_other_potion(&detail, &r.name, on_page.iter().map(String::as_str));
            if other_potion {
                info!("{skill}: Create for {} but {detail} runs - taken as not started", r.name);
                // Left running, 726 Prayer Potions came in while the bot went on with the list.
                self.g.stop_creating(skill)?;
            }
            if now_doing.as_deref() == Some(skill) && !other_potion {
                self.target_name = r.name.clone();
                self.rs.failed_recipes.remove(&key);
                self.rs.recipes_made.entry(skill.to_string()).or_default().insert(r.name.clone(), now());
                self.save_state();
                if topup {
                    // Make only what is short, then stop: left running, 10,336 Melee Potions were made for a goal of
                    // 50 and the herbs for the other potions went with them. The save says when it is enough: one batch
                    // (about 10 potions) takes some 30 s of preparing, heating, stirring and bottling, so a wait worked
                    // out from a speed stopped it before the first batch, and no potion came in for two days.
                    let n = short.get(&potion_key(&r.name)).copied().unwrap_or(POTION_GOAL);
                    let key = potion_key(&r.name);
                    let before = (step.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0).unwrap_or(POTION_GOAL)) - n;
                    let read = self.g.potion_batch_seconds()?;
                    let batch = read.unwrap_or(SLOW_BATCH);
                    info!("{skill}: a batch of {} takes {batch:.0} s{}", r.name, if read.is_some() { "" } else { " at most (not read)" });
                    let (began, limit) = (now(), topup_seconds(n, batch));
                    let mut after = before;
                    // Looks in a row at which nothing ran: three give the save time to show the last batch.
                    let mut idle = 0;
                    while now() - began < limit && !self.ctl.stop.load(std::sync::atomic::Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_secs(5));
                        self.save_read_at = 0.0;
                        after = self.potion_stock().get(&key).copied().unwrap_or(0);
                        self.publish();
                        if after >= before + n || (after <= before && now() - began > first_batch(batch)) {
                            break;
                        }
                        idle = if self.g.status()?.skill.is_none() { idle + 1 } else { 0 };
                        if idle >= 3 {
                            info!("{skill}: {} ended by itself (an ingredient ran out)", r.name);
                            break;
                        }
                    }
                    self.g.stop_creating(skill)?;
                    if after <= before {
                        self.rs.failed_recipes.insert(format!("{skill}|{}", r.name), now());
                        self.save_state();
                        info!("{skill}: {} ran but none came in (another ingredient missing?) - not again for 2 h", r.name);
                        continue;
                    }
                    info!("{skill}: made {} {} ({after} now)", after - before, r.name);
                    topped += 1;
                    continue;
                }
                return Ok(true);
            }
            self.rs.failed_recipes.insert(key, now());
            self.save_state();
            info!("{skill}: {} did not start (another ingredient missing?) - not again for 2 h", r.name);
            // Woodcutting Potion P2-B lacks Attuned Essence, but P1-A only takes a herb and a stick.
            if all_potions && let Some(lower) = lower_tier(&recipes, &r) {
                queue.push_front(lower);
            }
        }
        if topped > 0 {
            self.gear.gear_at = 0.0; // the next errand round puts the new potions on
            self.skip_reason = format!("{topped} potions topped up");
            return Ok(false);
        }
        self.skip_reason = format!("nothing to make for {skill}");
        Ok(false)
    }

    /// Pieces of every potion (name without the tier code) in the bank and on the Toolbelt, from the save.
    pub(crate) fn potion_stock(&mut self) -> BTreeMap<String, i64> {
        self.read_save(30.0);
        let mut stock: BTreeMap<String, i64> = BTreeMap::new();
        let Some(save) = self.save.as_ref() else { return stock };
        let mut add = |item: &str, n: i64| {
            if let Some(base) = potion_id_base(item).filter(|_| n > 0) {
                *stock.entry(potion_key(&base)).or_default() += n;
            }
        };
        for s in save.bank().unwrap_or_default() {
            add(&s.item, s.quantity as i64);
        }
        for (_, _, item, n) in save.toolbelt() {
            add(&item, n as i64);
        }
        stock
    }

    /// The all-potions step while it runs: the potion being made reached the goal -> the next short one, or the
    /// step ends. Looked at every 30 s: potions come fast (451 Fletching Potions in the 2 minutes between looks).
    /// True when it acted.
    pub(crate) fn tend_potions(&mut self, step: &Step) -> Result<bool> {
        if now() - self.potions_look < 30.0 {
            return Ok(false);
        }
        self.potions_look = now();
        let goal = step.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0).unwrap_or(POTION_GOAL);
        let making = self.status.as_ref().filter(|s| s.skill.as_deref() == Some("Herblore")).map(|s| s.detail.clone());
        let Some(making) = making.filter(|d| !d.is_empty()) else { return Ok(false) };
        let have = self.potion_stock().get(&potion_key(&making)).copied().unwrap_or(0);
        if have < goal {
            return Ok(false);
        }
        info!("Herblore: {have} {} - goal {goal} reached, next potion", potion_base(&making));
        self.gear.gear_at = 0.0;
        if !self.start_recipe_skill(step)? {
            self.g.stop_creating("Herblore")?;
            let reason = if self.skip_reason.is_empty() { "every potion stocked".to_string() } else { self.skip_reason.clone() };
            self.next_activity(&reason)?;
        }
        Ok(true)
    }
}

/// A named recipe the card read missed: a card in the step's category (else the first read) renamed, so
/// `create_recipe` scrolls the list for it. None when nothing was read at all.
pub(crate) fn unread_named(read: &[Recipe], wanted: &str, step: &Step) -> Option<Recipe> {
    let cats: Vec<String> = step
        .rest
        .get("categories")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let base = read.iter().find(|r| cats.iter().any(|c| similar(c, &r.category) >= 0.85)).or_else(|| read.first())?;
    Some(Recipe { name: wanted.to_string(), raw: 0, stock: None, heals: None, xp: None, below: true, ..base.clone() })
}

/// The recipes a named step may make: the best match only. "Fire Rune" scores 0.82 against "Air Rune", and an
/// "Air Rune only" step made Fire Runes.
pub(crate) fn named_recipes(order: Vec<Recipe>, wanted: &str) -> Vec<Recipe> {
    // The first word has to match: with "Air Rune" not read, "Fire Rune" was the best match at 0.82.
    let order: Vec<Recipe> = order.into_iter().filter(|r| same_item(&r.name, wanted, 0.8)).collect();
    let top = order.iter().map(|r| similar(&r.name, wanted)).fold(0.0, f64::max);
    if top < 0.8 {
        return Vec::new();
    }
    order.into_iter().filter(|r| similar(&r.name, wanted) >= top - 1e-9).collect()
}

/// May this Smithing step run with the Sacrificial Anvil on? Only when it asks for it, has no until goal and
/// does not burn bars another step stockpiles ("Smithing: Mithril Bar", an until step on them). A bar
/// target is made from ore, so only gear checks the bars: Python checked bar targets too, and the step's own
/// "Iron Bar" then reserved its bars and the anvil never came on.
pub(crate) fn anvil_allowed(step: &Step, rotation: &[Step]) -> bool {
    if !step.rest.get("anvil").and_then(Value::as_bool).unwrap_or(false) || step.rest.contains_key("until") {
        return false;
    }
    let target = step.target.as_deref().unwrap_or("").trim();
    if target.ends_with(" Bar") {
        return true;
    }
    match target.split_whitespace().next() {
        Some(tier) => !crate::armour::bar_reserved(rotation, tier),
        None => true,
    }
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// Give the potions on the Herblore page the game's names, once each, and clear names no potion has from the recipe
    /// index: "Huntina Potion" stood on the list as a potion of its own, at 0 of 50 for good.
    fn name_potions(&mut self, recipes: &mut Vec<Recipe>) {
        let known: Vec<String> = self.thief.game.get().recipes.keys().filter(|n| n.contains("Potion")).cloned().collect();
        if known.is_empty() {
            return;
        }
        let mut seen = std::collections::BTreeSet::new();
        recipes.retain_mut(|r| {
            if melvor_game::recipe::potion_tier(&r.name).is_none() {
                return true;
            }
            let Some(name) = true_potion(&r.name, known.iter()) else { return false };
            r.name = name;
            seen.insert(r.name.clone())
        });
        let keys: std::collections::BTreeSet<String> = known.iter().map(|k| potion_key(k)).collect();
        self.rs.recipe_index.items.retain(|name, (skill, _)| skill != "Herblore" || !name.to_lowercase().contains("potion") || keys.contains(&potion_key(name)));
    }
}

/// The potion a card's name was read from, by the game's own list: "Huntina Potion PI-A" is Hunting Potion. The tier stays
/// as read. None when no potion of the game is close ("yer Potion PI-A", a name cut off).
fn true_potion<'a>(read: &str, known: impl Iterator<Item = &'a String>) -> Option<String> {
    let base = |n: &str| n.to_ascii_lowercase().find("potion").map(|at| n[..at].trim().to_string());
    let read = read.trim();
    let mine = base(read)?;
    let tier = read.get(mine.len()..)?.trim_start().get("potion".len()..)?.trim();
    let best = known.filter_map(|k| base(k)).max_by(|a, b| similar(&mine, a).total_cmp(&similar(&mine, b)))?;
    (similar(&mine, &best) >= 0.8).then(|| format!("{best} Potion {tier}").trim().to_string())
}

/// Does the status bar (`detail`) show another potion than `wanted`? A read that lost the first word ("Potion PI-A" for
/// Slow Potion) is no other potion, nor is a misread whose closest potion is the wanted one: "SlovvPotionPI-A" counted
/// as another, so Slow Potion was left running unwatched and called "did not start" (seven times in a day).
fn is_other_potion<'a>(detail: &str, wanted: &str, names: impl Iterator<Item = &'a str>) -> bool {
    let (read, want) = (potion_key(detail), potion_key(wanted));
    if detail.is_empty() || want.ends_with(&read) {
        return false;
    }
    let closest = names.map(potion_key).max_by(|a, b| similar(a, &read).total_cmp(&similar(b, &read)));
    similar(&read, &want) < 0.8 || closest != Some(want)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_misread_card_gets_the_games_name() {
        let known: Vec<String> = ["Hunting Potion P1-A", "Mining Potion P2-A", "Slayer Potion P1-A", "Prayer Potion P1-A", "Illness Cure Potion P1-A", "Crafting Potion P1-A", "Runecrafting Potion P1-A"]
            .map(String::from)
            .into();
        let name = |read: &str| true_potion(read, known.iter());
        assert_eq!(name("Huntina Potion PI-A").as_deref(), Some("Hunting Potion PI-A"));
        assert_eq!(name("Mining potion P2-A").as_deref(), Some("Mining Potion P2-A"));
        assert_eq!(name("Runecrafting Potion PI-A").as_deref(), Some("Runecrafting Potion PI-A"));
        assert_eq!(name("Crafting Potion PI-A").as_deref(), Some("Crafting Potion PI-A"));
        assert_eq!((name("yer Potion PI-A"), name("Potion"), name("Ily")), (None, None, None));
    }

    #[test]
    fn a_misread_potion_is_the_closest_one() {
        let names = ["Slow Potion PI-A", "Slayer Potion PI-A", "Mining Potion P2-B", "Magic Potion PI-A", "Melee Potion PI-A"];
        let other = |detail, wanted| is_other_potion(detail, wanted, names.iter().copied());
        assert!(!other("SlovvPotionPI-A", "Slow Potion PI-A"));
        assert!(!other("Potion PI-A", "Slow Potion PI-A") && !other("", "Slow Potion PI-A"));
        assert!(names.iter().all(|n| other("Chicken", n) && other("RuneEssence", n)));
        assert!(other("Meleepotion PI-A", "Mining Potion P2-B") && other("Slow Potion PI-A", "Slayer Potion PI-A"));
    }
    use melvor_ocr::Line;
    use std::collections::BTreeMap;

    #[test]
    fn a_named_step_never_takes_a_neighbour() {
        let line = Line { text: String::new(), x: 0, y: 0, w: 1, h: 1 };
        let cards = |names: &[&str]| names.iter().map(|n| Recipe::new(n, "Standard Runes", line.clone(), 9)).collect::<Vec<_>>();
        assert_eq!(named_recipes(cards(&["Air Rune", "Fire Rune"]), "Fire Rune").len(), 1);
        // Air Rune not read: nothing, not the Fire Rune next to it.
        assert!(named_recipes(cards(&["Water Rune", "Fire Rune"]), "Air Rune").is_empty());
    }

    #[test]
    fn potions_can_be_switched_off() {
        let cfg = serde_json::json!({"Melee Potion": {"make": false, "equip": false}, "Ranged Potion": {"equip": false}});
        assert!(!potion_allowed(Some(&cfg), "Melee Potion PI-A", "make"));
        assert!(!potion_allowed(Some(&cfg), "Meleepotion", "equip"));
        assert!(potion_allowed(Some(&cfg), "Ranged Potion PI-A", "make"));
        assert!(!potion_allowed(Some(&cfg), "Ranged Potion", "equip"));
        assert!(potion_allowed(Some(&cfg), "Fishing Potion P2-B", "make"));
        assert!(potion_allowed(None, "Melee Potion", "make"));
    }

    #[test]
    fn potion_keys_match_across_spellings() {
        let k = potion_key("Melee Potion");
        assert_eq!(potion_key("Meleepotion"), k);
        assert_eq!(potion_key("Melee Potion PI-A"), k);
        assert_eq!(potion_key("MeleePotionP2-B"), k);
        assert_ne!(potion_key("Mining Potion P2-B"), k);
    }

    #[test]
    fn potion_ids_lose_their_tier() {
        assert_eq!(potion_id_base("MelvorBase:PoisonFishPotionP1A").as_deref(), Some("Poison Fish Potion"));
        assert_eq!(potion_id_base("MelvorBase:FishingPotionP2B").as_deref(), Some("Fishing Potion"));
        assert_eq!(potion_base("Poison Fish Potion PI-A"), "Poison Fish Potion");
        assert_eq!(potion_id_base("MelvorBase:Feathers"), None);
    }

    #[test]
    fn all_potions_tops_up_the_shortest() {
        let line = Line { text: String::new(), x: 0, y: 0, w: 1, h: 1 };
        let r = |n: &str, raw: i64| Recipe::new(n, "Skilling Potions", line.clone(), raw);
        let recipes = vec![
            r("Fishing Potion PI-A", 5),
            r("Fishing Potion P2-A", 3), // higher tier, has ingredients: wins over P1
            r("Mining Potion PI-A", 0),  // no ingredients: skipped
            r("Cooking Potion PI-A", 9),
            r("Fletching Potion PI-A", 9),
        ];
        let stock = BTreeMap::from([(potion_key("Fishing Potion"), 30), (potion_key("Fletching Potion"), 50)]);
        let todo: Vec<String> = potions_to_make(&recipes, &stock, 50).into_iter().map(|(_, r)| r.name).collect();
        assert_eq!(todo, vec!["Cooking Potion PI-A", "Fishing Potion P2-A"]);
        assert_eq!(lower_tier(&recipes, &recipes[1]).unwrap().name, "Fishing Potion PI-A");
        assert!(lower_tier(&recipes, &recipes[0]).is_none());
        assert!(topup_seconds(50, 30.0) >= 5.0 * 29.0 && topup_seconds(5000, 30.0) <= 900.0);
        assert!(first_batch(142.3) > 142.3 + 10.0 && topup_seconds(50, 142.3) > 5.0 * 142.3);
    }

    #[test]
    fn anvil_only_for_pure_xp_steps() {
        let step = |v: serde_json::Value| serde_json::from_value::<Step>(v).unwrap();
        let bars = step(serde_json::json!({"skill": "Smithing", "target": "Iron Bar", "anvil": true}));
        let plate = step(serde_json::json!({"skill": "Smithing", "target": "Mithril Platebody", "anvil": true}));
        let stock = step(serde_json::json!({"skill": "Smithing", "target": "Mithril Bar", "until": 500}));
        // A bar step burns what it smelts from ore, even though its own target names the bar.
        assert!(anvil_allowed(&bars, std::slice::from_ref(&bars)));
        assert!(anvil_allowed(&plate, std::slice::from_ref(&plate)));
        // Never with a goal, without the tick, or on bars another step stockpiles.
        assert!(!anvil_allowed(&stock, std::slice::from_ref(&stock)));
        assert!(!anvil_allowed(&step(serde_json::json!({"skill": "Smithing", "target": "Iron Bar"})), &[]));
        assert!(!anvil_allowed(&plate, &[plate.clone(), stock.clone()]));
    }

    fn r(name: &str, category: &str, raw: i64, need: i64, xp: i64) -> Recipe {
        let mut r = Recipe::new(name, category, Line { text: name.into(), x: 0, y: 0, w: 1, h: 1 }, raw);
        r.need = need;
        r.xp = Some(xp);
        r
    }

    #[test]
    fn willow_bow_beats_a_few_oak_bows() {
        // Oak Bow: 8 logs, 4 makes, +16 -> 0.64; Willow Bow: 420 logs, +33 -> 33.
        let list = [r("Oak Bow", "Bows", 8, 2, 16), r("Willow Bow", "Bows", 420, 2, 33)];
        let order = recipe_order(&list, &BTreeMap::new(), 100, "best");
        assert_eq!(order[0].name, "Willow Bow");
    }

    #[test]
    fn close_recipes_take_turns() {
        let list = [r("Mind Rune", "Runes", 500, 1, 10), r("Water Rune", "Runes", 500, 1, 9)];
        let made = BTreeMap::from([("Mind Rune".to_string(), 100.0)]);
        assert_eq!(recipe_order(&list, &made, 100, "best")[0].name, "Water Rune");
    }

    #[test]
    fn named_recipe_first_and_goals() {
        let list = [r("Arrow Shaft", "Arrows", 500, 1, 5), r("Normal Bow", "Bows", 500, 1, 8)];
        assert_eq!(recipe_order(&list, &BTreeMap::new(), 100, "Normal Bow")[0].name, "Normal Bow");
        let step: Step = serde_json::from_str(r#"{"skill": "Fletching", "target": "level 5"}"#).unwrap();
        assert_eq!(goal_level(&step), Some(5));
    }

    #[test]
    fn a_named_step_makes_only_its_recipe() {
        let order = vec![r("Fire Rune", "Standard Runes", 643, 1, 7), r("Air Rune", "Standard Runes", 643, 1, 5)];
        let names: Vec<String> = named_recipes(order.clone(), "Air Rune").into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["Air Rune"]);
        assert!(named_recipes(order.clone(), "Nature Rune").is_empty());
        let step: Step = serde_json::from_value(serde_json::json!({"skill": "Runecrafting", "target": "Death Rune", "categories": ["Standard Runes"]})).unwrap();
        let guess = unread_named(&order, "Death Rune", &step).unwrap();
        assert_eq!((guess.name.as_str(), guess.category.as_str()), ("Death Rune", "Standard Runes"));
        assert!(unread_named(&[], "Death Rune", &step).is_none());
    }
}
