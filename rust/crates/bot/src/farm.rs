//! The farm and ranch errands, ported from `Bot.tick` in `bot/main.py`: the farm is tended when the
//! sidebar shows the red "!" at Farming (looked for twice a minute), when the first growing plot is done
//! (`farm_ready_at`, from the plot timers), every `farming.check_minutes` (60) for watering and plot
//! prices, and every 45 minutes while plots lack seeds and the real mouse may switch their crop. A visit
//! with nothing to do mutes the badge until the next timer. Ranching is tended on its badge and on the
//! errand round (`errand_minutes`), never during Thieving or Combat. The window's "Choose crops" button
//! (`Controls::choose_crops`) starts a visit at once and lends the real mouse for it (`force_real_until`,
//! 180 s), idle or not.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::sync::atomic::Ordering;

use anyhow::Result;
use melvor_game::mill::mill_input;
use melvor_game::ranching::RanchLand;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

use crate::shop::thousands;
use crate::{Bot, now};

static SEED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bSeeds?\b").unwrap());

/// One land of the Ranching overview as the state file keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RanchLandState {
    pub land: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub animals: Option<(u32, u32)>,
    #[serde(default)]
    pub stats: BTreeMap<String, i64>,
    /// Bars set to 0 because they were low and then read nothing (OCR misses a lone "0").
    #[serde(default)]
    pub guessed: Vec<String>,
}

/// What the farm errand keeps while the bot runs (Python: attributes on `Bot`, not in the state file).
#[derive(Debug)]
pub struct FarmRun {
    pub last_farm_check: f64,
    /// When the first growing plot is done (from its timer); infinite: unknown.
    pub farm_ready_at: f64,
    badge_look: f64,
    badge_muted_until: f64,
    seed_fix_at: f64,
    ranch_due: bool,
    pub ranch_badge_muted_until: f64,
    last_ranch: f64,
    ranch_warned: f64,
    /// When the journal last said that a repair material is missing.
    fence_warned: f64,
    last_mill: f64,
    /// When the journal last said that the mill does not start.
    mill_warned: f64,
}

/// The Mill as last seen, for the window and the state file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MillState {
    pub product: String,
    pub running: Option<bool>,
    pub input: String,
    pub stored: Option<i64>,
    pub bank: Option<i64>,
    pub at: f64,
    /// Why the mill is not running when it should (no card, no crop), empty when fine.
    #[serde(default)]
    pub problem: String,
}

impl Default for FarmRun {
    fn default() -> Self {
        Self {
            last_farm_check: 0.0,
            farm_ready_at: f64::INFINITY,
            badge_look: 0.0,
            badge_muted_until: 0.0,
            seed_fix_at: 0.0,
            ranch_due: false,
            ranch_badge_muted_until: 0.0,
            last_ranch: 0.0,
            ranch_warned: 0.0,
            fence_warned: 0.0,
            last_mill: 0.0,
            mill_warned: 0.0,
        }
    }
}

/// Why the farm is due now, if it is (the badge look is separate: it costs an OCR pass).
pub fn farm_due_by_clock(now: f64, last_check: f64, check_minutes: f64, ready_at: f64) -> bool {
    now - last_check >= check_minutes * 60.0 || now >= ready_at
}

/// When to come back after a visit: the first timer read now (plus margin), but never later than a plot
/// expected before this visit that is still to come. A visit 2 min before Snape Grass was ripe did not
/// read its timer, took another plot's 15 min, and the ripe plot waited with the badge muted.
pub fn next_farm_visit(now: f64, expected: f64, ready_in: Option<f64>) -> f64 {
    let read = ready_in.map_or(f64::INFINITY, |r| now + r + 45.0);
    if expected.is_finite() && expected > now { read.min(expected) } else { read }
}

/// The same right after a visit from `start` to `end`. The timers are read during the visit, which takes up to a minute:
/// counted from its start the bot came back half a minute early, found nothing to do and came again a minute later.
/// A plot expected to ripen during the visit whose timer was not read is looked at again at once.
pub fn visit_after(start: f64, end: f64, expected: f64, ready_in: Option<f64>) -> f64 {
    let ripened = (expected > start && expected <= end).then_some(0.0);
    next_farm_visit(end, expected, ready_in.or(ripened))
}

/// May the sidebar badges be looked at now? Twice a minute at most, not right after a visit, not while muted.
pub fn badge_look_due(now: f64, last_check: f64, last_look: f64, muted_until: f64) -> bool {
    now - last_check >= 60.0 && now - last_look >= 30.0 && now >= muted_until
}

/// The journal line of a farm visit; empty when nothing was done.
pub fn farm_summary(done: &melvor_game::FarmDone) -> Vec<String> {
    let mut out: Vec<String> = [("harvested", done.harvested), ("planted", done.planted), ("watered", done.watered)]
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| format!("{n} {k}"))
        .collect();
    if !done.switched.is_empty() {
        out.push(format!("now growing {}", done.switched.join(", ")));
    }
    out
}

/// Fresh readings of the lands, with a bar that was low and now reads nothing set to 0 (OCR misses a
/// lone "0": Lands 1 and 4 went from 20% to unread and the warning dropped them). Only from a real
/// reading: a guessed 0 kept guessing itself, and Land 1 (fed, 100%) was reported at 0% for a day.
pub fn merge_lands(before: &[RanchLandState], lands: &[RanchLand], warn_below: i64) -> Vec<RanchLandState> {
    lands
        .iter()
        .map(|ld| {
            let mut out = RanchLandState {
                land: ld.land.clone(),
                name: ld.name.clone(),
                animals: ld.animals,
                stats: ld.stats.clone(),
                guessed: Vec::new(),
            };
            let old = before.iter().find(|b| b.land == ld.land);
            for k in ["food", "maintenance"] {
                if let Some(old) = old
                    && !out.stats.contains_key(k)
                    && old.stats.get(k).is_some_and(|v| *v < warn_below)
                    && !old.guessed.iter().any(|g| g == k)
                {
                    out.stats.insert(k.to_string(), 0);
                    out.guessed.push(k.to_string());
                }
            }
            out
        })
        .collect()
}

/// "Land 1 food 20%" for every food or maintenance bar below `warn_below`.
pub fn low_bars(lands: &[RanchLandState], warn_below: i64) -> Vec<String> {
    let mut out = Vec::new();
    for ld in lands {
        for (k, v) in &ld.stats {
            if (k == "food" || k == "maintenance") && *v < warn_below {
                let unread = if ld.guessed.contains(k) { " (unread, was low)" } else { "" };
                out.push(format!("{} {k} {v}%{unread}", ld.land));
            }
        }
    }
    out
}

impl<S: FrameSource + InputTarget> Bot<S> {
    fn section_flag(&self, section: &str, key: &str, default: bool) -> bool {
        self.cfg.rest.get(section).and_then(|s| s.get(key)).and_then(Value::as_bool).unwrap_or(default)
    }

    /// The farm and ranch errands of one tick. True when the bot went to the Farming or Ranching page
    /// (the tick ends there, as Python's errand round does). Never during a fight.
    pub(crate) fn farm_errand(&mut self) -> Result<bool> {
        let t = now();
        let skill = self.current().skill.clone();
        let fighting = skill == "Combat" && self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Combat"));
        if fighting && !self.fight_may_wait() {
            return Ok(false);
        }
        let mut farm_due = false;
        if self.section_flag("farming", "enabled", true) {
            let check = self.sub_num("farming", "check_minutes", 60.0);
            if self.ctl.choose_crops.swap(false, Ordering::SeqCst) {
                // The user's button: their consent to the real mouse for this one visit.
                self.ctl.force_real_until.store(((t + 180.0) * 1000.0) as u64, Ordering::SeqCst);
                farm_due = true;
                info!("farming: choosing crops now (asked for by the user)");
            } else if farm_due_by_clock(t, self.farm.last_farm_check, check, self.farm.farm_ready_at) {
                farm_due = true;
                self.farm.farm_ready_at = f64::INFINITY;
            } else if !self.g.farm.seedless_tabs.is_empty()
                && t - self.farm.seed_fix_at >= 45.0 * 60.0
                && self.real_mouse_may()
                && self.seeds_may_fit()
                && self.g.real_allowed()
            {
                // Plots wait for seeds while other crops have them: switch them as soon as the PC is idle,
                // before the screen locks or goes off (then the real mouse is refused).
                self.farm.seed_fix_at = t;
                farm_due = true;
                let tabs: Vec<&str> = self.g.farm.seedless_tabs.iter().map(String::as_str).collect();
                info!("farming: plots without seeds in {} - choosing other crops while the PC is idle", tabs.join(", "));
            } else if badge_look_due(t, self.farm.last_farm_check, self.farm.badge_look, self.farm.badge_muted_until) {
                self.farm.badge_look = t; // one look costs about half a second: twice a minute is enough
                let lit = self.g.badges(&["Farming", "Ranching"])?;
                if lit.get("Farming").copied().flatten() == Some(true) {
                    info!("farming: the sidebar shows something is ready");
                    farm_due = true;
                }
                if lit.get("Ranching").copied().flatten() == Some(true) && t >= self.farm.ranch_badge_muted_until {
                    info!("ranching: the sidebar shows the animals want something");
                    self.farm.ranch_due = true;
                }
            }
        }
        let mill_now = self.section_flag("mill", "enabled", true)
            && t - self.farm.last_mill >= self.sub_num("mill", "check_minutes", 30.0) * 60.0
            && (skill != "Thieving" || self.in_round); // a fight gets here only when it may wait
        let ranch_round = t - self.farm.last_ranch >= self.num("errand_minutes", 10.0) * 60.0;
        // Thieving needs the bot on its own page. A fight gets here only when it may wait (as for the farm), and then
        // only for the badge: with three Combat steps in a row the fences went unrepaired for two hours.
        let ranch_now = match skill.as_str() {
            "Thieving" if !self.in_round => false,
            "Combat" if fighting => self.farm.ranch_due,
            _ => farm_due || ranch_round || self.farm.ranch_due,
        } && self.section_flag("ranching", "enabled", true);
        if !farm_due && !ranch_now && !mill_now {
            return Ok(false);
        }
        if farm_due {
            self.tend_farm_now(t)?;
        }
        if mill_now {
            self.tend_mill_now(t)?;
        }
        if ranch_now {
            self.tend_ranch_now(t)?;
        }
        self.g.open_skill(&skill)?; // leave the Farming page (see PAGE_SKILLS)
        Ok(true)
    }

    /// Every crop the bank has had seeds of: its name, the seeds and the crop's pieces, from the save.
    fn known_crops(&mut self) -> Vec<(String, i64, i64)> {
        let stacks = self.bank_stacks().unwrap_or_default();
        let pieces = |crop: &str| stacks.iter().find(|(n, _)| n == crop).map_or(0, |(_, q)| *q);
        stacks.iter().filter_map(|(n, q)| n.strip_suffix(" Seed").map(|crop| (crop.to_string(), *q, pieces(crop)))).collect()
    }

    /// Is there an empty plot that could be planted with another crop by now? The Trees tab was visited every 45 minutes,
    /// and after every start, for a plot none of the seeds in the bank fits.
    fn seeds_may_fit(&mut self) -> bool {
        let known = self.known_crops();
        let level = self.levels.get("Farming").copied();
        let farm = &mut self.g.farm;
        let may = farm.seedless_tabs.iter().any(|tab| farm.barren.get(tab).is_none_or(|b| b.changed(&known, level)));
        if may && !farm.barren.is_empty() {
            // The pickers of these plots rest for hours after a look that found nothing.
            let waiting = &farm.seedless_crops;
            farm.crop_rest.retain(|plot, _| !waiting.iter().any(|c| plot.starts_with(&format!("{c}@"))));
        }
        may
    }

    fn tend_farm_now(&mut self, t: f64) -> Result<()> {
        self.farm.last_farm_check = t;
        info!("tending the farm");
        let may = self.real_mouse_may();
        self.g.farm.known_crops = self.known_crops();
        self.g.farm.level = self.levels.get("Farming").copied();
        let done = self.g.tend_farm(may);
        self.ctl.force_real_until.store(0, Ordering::SeqCst);
        let done = done?;
        if self.g.farm.real_failed {
            self.fishing.real_failed_at = now();
        }
        self.rs.plot_prices = self.g.farm.plot_prices.clone();
        let waiting: Vec<String> = self.g.farm.seedless_crops.iter().cloned().collect();
        let barren = self.g.farm.seedless_tabs.iter().all(|tab| self.g.farm.barren.contains_key(tab));
        let warn_hours = if barren { 24.0 } else { 3.0 };
        if !waiting.is_empty() && !self.g.dry_run && t - self.rs.seed_warned >= warn_hours * 3600.0 {
            // Say which plots wait and which seeds the bank has, so a stuck plot is never silent.
            self.rs.seed_warned = t;
            let seeds = self.seeds_in_bank();
            let have = if seeds.is_empty() {
                "no seeds seen".to_string()
            } else {
                seeds.iter().take(6).map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ")
            };
            let text = if barren {
                format!("Farming: the {} plot stays empty until seeds that fit it come in", waiting.join(", "))
            } else {
                format!(
                    "Farming: no seeds for {}. In the bank: {have}. The bot picks other crops when the PC is idle, or press Choose crops",
                    waiting.join(", ")
                )
            };
            self.event("warn", &text);
        }
        let summary = farm_summary(&done);
        if !summary.is_empty() && !self.g.dry_run {
            self.event("farm", &summary.join(", "));
        }
        // Come back when the first plot is done (its timer), not on the next hourly round: potatoes
        // stood ready while the badge was ignored after a visit seconds too early.
        // The timers read whole minutes: 15 s of margin came back a minute early, twice in a row.
        let before = self.farm.farm_ready_at;
        let end = now();
        self.farm.farm_ready_at = visit_after(t, end, before, self.g.farm.next_ready);
        if self.farm.farm_ready_at.is_finite() {
            let kept = if self.farm.farm_ready_at == before { " (expected before; its timer was not read now)" } else { "" };
            info!("farming: next plot ready in {} min{kept}", ((self.farm.farm_ready_at - end - 45.0) / 60.0).floor() as i64 + 1);
        }
        // The badge stays lit without work (Allotments keeps its dot): after any visit, ignore it until the next
        // timer, at most 30 min. Muting only after an idle visit gave four visits in four minutes, and 10 min cost a
        // 40 s visit every 10 min.
        let next = if self.farm.farm_ready_at.is_finite() { self.farm.farm_ready_at } else { t + 1800.0 };
        self.farm.badge_muted_until = (t + 1800.0).min(next);
        if summary.is_empty() {
            info!("farming: nothing to do - the sidebar badge is ignored until the next plot is ready");
        }
        Ok(())
    }

    /// Seeds in the bank from the save, most first.
    fn seeds_in_bank(&mut self) -> Vec<(String, i64)> {
        self.read_save(30.0);
        let Some(stacks) = self.save.as_ref().and_then(|s| s.bank().ok()) else { return Vec::new() };
        let mut seeds: BTreeMap<String, i64> = BTreeMap::new();
        for s in stacks {
            let name = melvor_save::display_name(&s.item);
            if SEED.is_match(&name) && s.quantity > 0 {
                *seeds.entry(name).or_default() += s.quantity as i64;
            }
        }
        let mut list: Vec<(String, i64)> = seeds.into_iter().collect();
        list.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        list
    }

    /// The Mill: make the configured product (`mill.product`, Quality Grain), keep its crop stocked inside
    /// (`mill.keep` pieces, refilled when under half) and keep it running. Grain also feeds ranch animals.
    fn tend_mill_now(&mut self, t: f64) -> Result<()> {
        self.farm.last_mill = t;
        let section = self.cfg.rest.get("mill").cloned().unwrap_or(Value::Null);
        let product = section.get("product").and_then(Value::as_str).unwrap_or("Quality Grain").to_string();
        let keep = self.sub_num("mill", "keep", 1000.0) as i64;
        let input = match section.get("input").and_then(Value::as_str).map(str::to_string).or_else(|| mill_input(&product).map(str::to_string)) {
            Some(i) => i,
            None => {
                warn!("mill: which crop does {product} take? Set mill.input in config.json");
                return Ok(());
            }
        };
        info!("tending the mill ({product}, refilled to {keep} {input})");
        let mut state = MillState { product: product.clone(), input: input.clone(), at: t, ..Default::default() };
        if !self.g.open_mill()? {
            state.problem = "the mill page did not open".into();
            self.rs.mill = Some(state);
            return Ok(());
        }
        let mut view = self.g.read_mill()?;
        info!("mill: {:?} {input} inside", view.input(&input).and_then(|i| i.stored));
        if view.selected().map(|p| p.name.as_str()) != Some(product.as_str()) {
            let Some(card) = view.products.iter().find(|p| p.name == product).cloned() else {
                warn!("mill: no card for {product} (locked?)");
                state.problem = format!("no card for {product}");
                self.rs.mill = Some(state);
                return Ok(());
            };
            // The game wants the mill stopped and collected before a product change.
            if view.running == Some(true) {
                self.g.mill_toggle(view.toggle.as_ref())?;
                self.g.mill_collect()?;
            }
            let from = view.selected().map_or("nothing".to_string(), |p| p.name.clone());
            if self.g.mill_select(&card)? {
                self.event("farm", &format!("Mill: switched from {from} to {product}"));
            } else {
                warn!("mill: {product} did not get selected");
            }
            view = self.g.read_mill()?;
        }
        let need = view.selected().and_then(|p| p.need).unwrap_or(1).max(1);
        if let Some(inp) = view.input(&input).cloned()
            && let Some(stored) = inp.stored
            && stored < keep / 2
        {
            let amount = (keep - stored).min(inp.bank.unwrap_or(0));
            if amount >= need {
                match self.g.mill_deposit(&inp, amount)? {
                    Some(after) if after > stored => {
                        if !self.g.dry_run {
                            self.event("farm", &format!("Mill: put {} {input} in ({} inside)", thousands(after - stored), thousands(after)));
                        }
                    }
                    other => warn!("mill: deposit of {amount} {input} not seen (now {other:?})"),
                }
                view = self.g.read_mill()?;
            } else {
                info!("mill: only {:?} {input} in the bank", inp.bank);
                state.problem = format!("no {input} in the bank");
            }
        }
        let inp = view.input(&input).cloned();
        let stored = inp.as_ref().and_then(|i| i.stored);
        if view.running == Some(false) && stored.is_some_and(|s| s >= need) {
            let now_running = self.g.mill_toggle(view.toggle.as_ref())?;
            if now_running == Some(true) {
                if !self.g.dry_run {
                    self.event("farm", &format!("Mill: started {product}"));
                }
            } else {
                // The button was out of sight at a larger UI scale and nothing said so: the mill stood still for 28 hours.
                warn!("mill: tried to start it but it reads {now_running:?}");
                state.problem = "it did not start".into();
                if !self.g.dry_run && t - self.farm.mill_warned > 6.0 * 3600.0 {
                    self.farm.mill_warned = t;
                    self.event("warn", &format!("Mill: stands still with {} {input} inside and did not start", thousands(stored.unwrap_or(0))));
                }
            }
            view.running = now_running.or(view.running);
        }
        state.running = view.running;
        state.stored = stored;
        state.bank = inp.and_then(|i| i.bank);
        self.rs.mill = Some(state);
        self.save_state();
        Ok(())
    }

    fn tend_ranch_now(&mut self, t: f64) -> Result<()> {
        self.farm.last_ranch = t;
        info!("tending the animals");
        let may = self.real_mouse_may();
        let did = self.g.tend_ranch(may)?;
        if self.g.farm.real_failed {
            self.fishing.real_failed_at = now();
        }
        if self.farm.ranch_due && (did.is_empty() || self.current().skill == "Combat") {
            // The badge stays lit while the overview is out of reach (inside an enclosure, no real mouse):
            // it opened Ranching every 30 s for hours. The errand round still looks every `errand_minutes`.
            self.farm.ranch_badge_muted_until = t + 30.0 * 60.0;
        }
        self.farm.ranch_due = false;
        self.rs.land_price = self.g.ranch_land()?.map(|(price, _)| price);
        if !did.is_empty() && !self.g.dry_run {
            self.event("farm", &format!("Ranching: {}", did.join(", ")));
        }
        // Per land from the overview (an open enclosure shows none: then the last reading stays).
        let warn_below = self.sub_num("ranching", "warn_below", 60.0) as i64;
        let lands = self.g.ranch_lands()?;
        // "Repair All Possible" repairs what the materials allow, and the click looks the same when one is missing: the
        // journal said "repaired" every ten minutes while a pasture needed an Adamantite Bar and went down.
        let was = self.rs.ranch_lands.iter().filter_map(|l| l.stats.get("maintenance").copied()).min();
        if let Some((land, pct)) = melvor_game::ranching::lowest_maintenance(&lands)
            && !self.g.dry_run
        {
            if was.is_some_and(|w| pct > w) {
                self.event("farm", &format!("Ranching: repaired the enclosures ({}% -> {pct}%)", was.unwrap_or(0)));
            } else if pct < 98 && t - self.farm.fence_warned > 6.0 * 3600.0 {
                self.farm.fence_warned = t;
                self.event("warn", &format!("Ranching: {land} stays at {pct}% after a repair - a material is missing (Ranching > Maintenance)"));
            }
        }
        if !lands.is_empty() {
            self.rs.ranch_lands = merge_lands(&self.rs.ranch_lands, &lands, warn_below);
            self.save_state();
        }
        let low = low_bars(&self.rs.ranch_lands, warn_below);
        if !low.is_empty() {
            warn!("ranching: {} - feed or tend the animals by hand", low.join(", "));
            if t - self.farm.ranch_warned > 3600.0 {
                self.farm.ranch_warned = t;
                self.event("warn", &format!("Ranching: {}. Feed or tend the animals by hand", low.join(", ")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use melvor_game::FarmDone;

    fn land(name: &str, stats: &[(&str, i64)]) -> RanchLand {
        RanchLand {
            land: name.into(),
            name: "Chickens".into(),
            animals: Some((3, 8)),
            stats: stats.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        }
    }

    #[test]
    fn an_expected_plot_is_not_forgotten_when_its_timer_is_missed() {
        // 08:36 said 9 min; an early visit at 08:44 read only another plot's 15 min
        let expected = 1000.0 + 9.0 * 60.0 + 45.0;
        let t = 1000.0 + 7.0 * 60.0;
        assert_eq!(next_farm_visit(t, expected, Some(15.0 * 60.0)), expected);
        // a shorter timer read now wins; a past expectation is gone
        assert_eq!(next_farm_visit(t, expected, Some(30.0)), t + 75.0);
        assert_eq!(next_farm_visit(expected + 10.0, expected, Some(600.0)), expected + 655.0);
        assert!(next_farm_visit(t, f64::INFINITY, None).is_infinite());
    }

    #[test]
    fn the_next_visit_counts_from_the_end_of_this_one() {
        // 56m 45s read near the end of a visit of a minute; the plot was ripe 30 s after the timer said
        assert_eq!(visit_after(1000.0, 1060.0, f64::INFINITY, Some(3405.0)), 1060.0 + 3405.0 + 45.0);
        // expected during the visit and not read: at once; with another timer read that one counts
        assert_eq!(visit_after(1000.0, 1060.0, 1030.0, None), 1105.0);
        assert_eq!(visit_after(1000.0, 1060.0, 1030.0, Some(96.0)), 1060.0 + 96.0 + 45.0);
        assert_eq!(visit_after(1000.0, 1060.0, 1500.0, Some(900.0)), 1500.0);
    }

    #[test]
    fn farm_clock() {
        // an hour after the last look, or once the first plot is done
        assert!(farm_due_by_clock(4000.0, 0.0, 60.0, f64::INFINITY));
        assert!(!farm_due_by_clock(3000.0, 0.0, 60.0, f64::INFINITY));
        assert!(farm_due_by_clock(3000.0, 0.0, 60.0, 2990.0));
    }

    #[test]
    fn badge_looks_twice_a_minute_and_not_while_muted() {
        assert!(badge_look_due(1000.0, 900.0, 960.0, 0.0));
        assert!(!badge_look_due(1000.0, 950.0, 0.0, 0.0)); // right after a visit
        assert!(!badge_look_due(1000.0, 900.0, 980.0, 0.0)); // looked 20 s ago
        assert!(!badge_look_due(1000.0, 900.0, 960.0, 1200.0)); // muted
    }

    #[test]
    fn summary_names_what_was_done() {
        let done = FarmDone { harvested: 2, planted: 3, switched: vec!["Onion".into()], ..Default::default() };
        assert_eq!(farm_summary(&done), vec!["2 harvested", "3 planted", "now growing Onion"]);
        assert!(farm_summary(&FarmDone { no_seeds: 2, ..Default::default() }).is_empty());
    }

    #[test]
    fn a_low_bar_that_reads_nothing_counts_as_zero_once() {
        let before = merge_lands(&[], &[land("Land 1", &[("food", 20), ("maintenance", 90)])], 60);
        let now = merge_lands(&before, &[land("Land 1", &[("maintenance", 90)])], 60);
        assert_eq!(now[0].stats.get("food"), Some(&0));
        assert_eq!(now[0].guessed, vec!["food".to_string()]);
        assert_eq!(low_bars(&now, 60), vec!["Land 1 food 0% (unread, was low)"]);
        // A guess never guesses itself again.
        let later = merge_lands(&now, &[land("Land 1", &[("maintenance", 90)])], 60);
        assert_eq!(later[0].stats.get("food"), None);
        // A bar that was fine and reads nothing stays unknown.
        let fine = merge_lands(&before, &[land("Land 1", &[("food", 100)])], 60);
        assert_eq!(fine[0].stats.get("maintenance"), None);
        assert!(low_bars(&fine, 60).is_empty());
    }
}
