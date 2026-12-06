//! Agility and Hunting in the rotation, ported from `Bot` in `bot/main.py`: the Agility arm of
//! `start_activity` and `start_hunting` (with `hunt_survey`, `hunt_failed` and traps made with
//! `make_count`).
//!
//! Not ported yet: food for Agility. Python equips food in the Agility slot (from the bank) when the
//! chosen course is below 100% success, so the game's auto-eat covers the failed runs.

use std::collections::BTreeMap;

use anyhow::Result;
use melvor_game::hunting::HuntStart;
use melvor_game::similar;
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::info;

use crate::{Bot, now};

/// An animal that would not start (a tool or trap missing) is passed over this long.
const HUNT_RETRY_SECONDS: f64 = 3.0 * 3600.0;
/// Every location is read again after this long, or on a Hunting level-up.
const HUNT_SURVEY_SECONDS: f64 = 3.0 * 3600.0;

/// What the last look at every Hunting location found (`hunt_survey` in the Python state file).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HuntSurvey {
    #[serde(default)]
    pub t: f64,
    /// Hunting level at the time.
    #[serde(default)]
    pub level: Option<u32>,
    /// location -> animal -> xp per catch (the middle of "+54-162").
    #[serde(default)]
    pub spots: BTreeMap<String, BTreeMap<String, f64>>,
}

/// (location, animal) to try, best xp per catch first, without animals that failed in the last hours.
/// `target` "best" takes every animal; a name only that one.
pub fn hunt_order(survey: &HuntSurvey, target: &str, failed: &BTreeMap<String, f64>, t: f64) -> Vec<(String, String)> {
    let mut pairs: Vec<(f64, &str, &str)> = survey
        .spots
        .iter()
        .flat_map(|(loc, animals)| animals.iter().map(move |(a, x)| (*x, loc.as_str(), a.as_str())))
        .collect();
    // Python: sorted(..., reverse=True) on (xp, location, animal).
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(a.1)).then(b.2.cmp(a.2)));
    if target != "best" {
        pairs.retain(|p| similar(p.2, target) >= 0.8);
    }
    pairs
        .into_iter()
        .filter(|(_, _, a)| t - failed.get(*a).copied().unwrap_or(0.0) > HUNT_RETRY_SECONDS)
        .map(|(_, loc, a)| (loc.to_string(), a.to_string()))
        .collect()
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// A number in a config section (`hunting.traps_goal`).
    fn activity_num(&self, section: &str, key: &str, default: f64) -> f64 {
        self.cfg.rest.get(section).and_then(|s| s.get(key)).and_then(Value::as_f64).unwrap_or(default)
    }

    /// Pieces of the food selected for an activity, from the game's save; None when it cannot be read.
    /// None while the save predates the last food equipped: Beef was equipped for Combat, the page read 80,
    /// and a save from before the click said 0, so the fight was skipped for "no food" (2026-12-06).
    pub(crate) fn slot_food(&mut self, activity: &str) -> Option<i64> {
        self.read_save(30.0);
        let changed = self.g.bank.food_changed_at;
        if changed > 0.0 && self.save.as_ref().is_some_and(|s| s.header.written_unix < changed) {
            self.read_save(0.0); // the game may have written a newer one since
        }
        let save = self.save.as_ref()?;
        if save.header.written_unix < changed {
            return None;
        }
        match save.selected_food(activity).ok()? {
            Some(item) => save.bank_count(&item).ok(),
            None => Some(0),
        }
    }

    /// Run the course with the most xp per second among the safe ones.
    pub(crate) fn start_agility(&mut self) -> Result<bool> {
        if self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Agility")) {
            return Ok(true);
        }
        let min_success = self.activity_num("agility", "min_success", 80.0);
        let min_food = self.activity_num("agility", "min_food", 20.0);
        // TODO(bank): below 100% a failed run hurts (Climb 3: 1-42 HP) and Python then equips food in
        // the Agility slot (`food_choices` + `equip_food`). Until the bank is ported, a course under 100%
        // is only taken when the save shows enough food in that slot already.
        let fed = self.slot_food("Agility").is_some_and(|n| n as f64 >= min_food);
        let floor = if fed { min_success } else { min_success.max(100.0) };
        match self.g.start_agility(floor)? {
            Some(course) => {
                self.target_name = course.name;
                Ok(true)
            }
            None => {
                self.skip_reason = format!("no Agility course with {floor}% success or more");
                Ok(false)
            }
        }
    }

    /// Hunt the best animal that works (or the step's target), best first; out of traps: make some in
    /// Crafting ("Basic <trap type>") and try again. An animal that does not start (a tool missing) is
    /// passed over for a few hours.
    pub(crate) fn start_hunting(&mut self, step: &Step) -> Result<bool> {
        let target = step.target.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| "best".into());
        if !self.g.open_skill("Hunting")? {
            return Ok(false);
        }
        let t = now();
        let level = self.levels.get("Hunting").copied();
        let survey = &self.rs.hunt_survey;
        if survey.spots.is_empty() || t - survey.t > HUNT_SURVEY_SECONDS || survey.level != level {
            // Every unlocked location, every animal with its xp: the best is not always in the first.
            let mut spots = BTreeMap::new();
            for (loc, _) in self.g.hunting_locations()? {
                if self.g.go_hunting_location(&loc)? {
                    let mut xp = self.g.hunting_animal_xp()?;
                    if xp.is_empty() {
                        xp = self.rs.hunt_survey.spots.get(&loc).cloned().unwrap_or_default();
                    }
                    spots.insert(loc, xp);
                }
            }
            if !spots.is_empty() {
                let seen: Vec<String> = spots
                    .iter()
                    .map(|(loc, animals)| {
                        let list: Vec<String> = animals.iter().map(|(a, x)| format!("{a} {x:.0}")).collect();
                        format!("{loc}: {}", list.join(", "))
                    })
                    .collect();
                info!("hunting: {}", seen.join("; "));
                self.rs.hunt_survey = HuntSurvey { t, level, spots };
                self.save_state();
            }
        }
        let order = hunt_order(&self.rs.hunt_survey, &target, &self.rs.hunt_failed, t);
        if let (Some(st), Some((_, first))) = (&self.status, order.first())
            && st.skill.as_deref() == Some("Hunting")
            && similar(st.detail.split(" I").next().unwrap_or(""), first) >= 0.7
        {
            self.target_name = first.clone();
            return Ok(true); // already on the best animal
        }
        for (loc, name) in order {
            if !self.g.go_hunting_location(&loc)? {
                continue;
            }
            let mut got = self.g.start_hunting(&name)?;
            if let HuntStart::NoTraps(kind) = &got {
                let trap = if kind.is_empty() {
                    self.cfg.rest.get("hunting").and_then(|h| h.get("trap")).and_then(Value::as_str).unwrap_or("Basic Snare").to_string()
                } else {
                    format!("Basic {kind}")
                };
                let goal = self.activity_num("hunting", "traps_goal", 40.0) as i64;
                let seconds = self.activity_num("hunting", "trap_seconds", 2.0);
                // String, Stick ...: Python notes the inputs left as stock; here the save has the bank counts.
                let made = self.g.make_count("Crafting", "Hunting Traps", &trap, goal, seconds)?;
                if made > 0 {
                    self.event("activity", &format!("Made {made} {trap} for Hunting"));
                    got = self.g.start_hunting(&name)?;
                }
            }
            if let HuntStart::Started(animal) = got {
                self.target_name = animal;
                return Ok(true);
            }
            self.rs.hunt_failed.insert(name, t);
            self.save_state();
        }
        self.skip_reason = "no animal could be hunted (traps or tools missing)".into();
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn survey() -> HuntSurvey {
        let spot = |pairs: &[(&str, f64)]| pairs.iter().map(|(a, x)| (a.to_string(), *x)).collect();
        HuntSurvey {
            t: 0.0,
            level: Some(40),
            spots: BTreeMap::from([
                ("Bushlands".to_string(), spot(&[("Wild Chicken", 30.0), ("Wild Cow", 60.0)])),
                ("Woodlands".to_string(), spot(&[("Wild Boar", 395.0)])),
            ]),
        }
    }

    #[test]
    fn best_animal_first() {
        let order = hunt_order(&survey(), "best", &BTreeMap::new(), 100_000.0);
        let animals: Vec<&str> = order.iter().map(|(_, a)| a.as_str()).collect();
        assert_eq!(animals, ["Wild Boar", "Wild Cow", "Wild Chicken"]);
        assert_eq!(order[0].0, "Woodlands");
    }

    #[test]
    fn failed_animals_rest_and_names_filter() {
        let failed = BTreeMap::from([("Wild Boar".to_string(), 99_000.0)]);
        let order = hunt_order(&survey(), "best", &failed, 100_000.0);
        assert_eq!(order[0].1, "Wild Cow");
        let later = hunt_order(&survey(), "best", &failed, 99_000.0 + HUNT_RETRY_SECONDS + 1.0);
        assert_eq!(later[0].1, "Wild Boar");
        let named = hunt_order(&survey(), "Wild Cow", &BTreeMap::new(), 100_000.0);
        assert_eq!(named, [("Bushlands".to_string(), "Wild Cow".to_string())]);
    }

    #[test]
    fn python_survey_loads() {
        let json = r#"{"t": 1795865000.27, "level": 53, "spots": {"Swamps": {"Tracking Stick": 647.0}}}"#;
        let s: HuntSurvey = serde_json::from_str(json).unwrap();
        assert_eq!(s.level, Some(53));
        assert_eq!(s.spots["Swamps"]["Tracking Stick"], 647.0);
    }
}
