//! Smelting errand and the "smeltable" Mining target, ported from `Bot.check_smelting`, the smelt hold in
//! `Bot.tick` and `Bot.smeltable_ore` in `bot/main.py`.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Result;
use melvor_game::{same_item, similar};
use melvor_window::{FrameSource, InputTarget};
use serde_json::Value;
use tracing::info;

use crate::{Bot, now, until_item};

/// Bars from low to high: the same ore makes the higher one first (Iron Ore: Ironsteel, Steel, then Iron).
pub const BAR_ORDER: &[&str] = &[
    "Copper Bar",
    "Bronze Bar",
    "Iron Bar",
    "Silver Bar",
    "Steel Bar",
    "Ironsteel Bar",
    "Gold Bar",
    "Mithril Bar",
    "Adamant Bar",
    "Adamantite Bar",
    "Rune Bar",
    "Runite Bar",
    "Dragonite Bar",
];

/// Bars that also take Coal.
pub const COAL_BARS: &[&str] =
    &["Steel Bar", "Ironsteel Bar", "Mithril Bar", "Adamant Bar", "Adamantite Bar", "Rune Bar", "Runite Bar"];

/// The ore a bar is smelted from, where it is not "<name> Ore".
pub fn ore_for_bar(bar: &str) -> String {
    match bar {
        "Steel Bar" | "Ironsteel Bar" => "Iron Ore".into(),
        "Bronze Bar" => "Copper Ore".into(),
        "Adamant Bar" => "Adamantite Ore".into(),
        "Rune Bar" => "Runite Ore".into(),
        _ => bar.replace(" Bar", " Ore"),
    }
}

fn bar_rank(bar: &str) -> Option<usize> {
    BAR_ORDER.iter().position(|b| *b == bar)
}

/// Better bars the same ore makes, best first, among the bars the Smelting tab shows.
pub fn better_bars<'a>(bar: &str, shown: impl Iterator<Item = &'a String>) -> Vec<String> {
    let ore = ore_for_bar(bar);
    let rank = bar_rank(bar).unwrap_or(BAR_ORDER.len());
    let mut better: Vec<String> = shown
        .filter(|b| b.as_str() != bar && ore_for_bar(b) == ore && bar_rank(b).is_some_and(|r| r > rank))
        .cloned()
        .collect();
    better.sort_by_key(|b| std::cmp::Reverse(bar_rank(b)));
    better
}

/// The page tells which bars are unlocked, the save how much ore there is: "214 / 1" read as 2,141 Gold Ore.
/// An ore the save does not give keeps the count of the page.
pub fn exact_counts(counts: &mut BTreeMap<String, (i64, i64)>, mut in_bank: impl FnMut(&str) -> Option<i64>) {
    for (bar, (have, _)) in counts.iter_mut().filter(|(bar, _)| bar.ends_with(" Bar")) {
        if let Some(n) = in_bank(&ore_for_bar(bar)) {
            *have = n;
        }
    }
}

/// One entry of the Mining wish list: (share of goal, -tier, ore, have, goal); the smallest wins.
type Want = (f64, i64, String, i64, i64);

/// What the smithy is doing, kept in memory only.
#[derive(Debug, Default)]
pub struct Smithy {
    /// A smelt the bot started (or found running) holds the rotation.
    pub smelting: bool,
    pub since: f64,
    /// The bar the bot's own smelt makes (None for one found running).
    pub bar: Option<String>,
    pub last_check: f64,
    /// Bar -> (ore in the bank, ore per bar), as the Smelting tab last showed it.
    pub counts: BTreeMap<String, (i64, i64)>,
    pub read_at: f64,
    /// Bar -> when it did not start (left alone for two hours).
    pub failed: BTreeMap<String, f64>,
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// A bar that did not start rests 2 h; kept in the state file so a restart does not try it at once
    /// (Mithril Bar without Coal was pressed again after every restart).
    fn note_smelt_failed(&mut self, bar: String) {
        let t = now();
        self.smithy.failed.insert(bar.clone(), t);
        self.rs.smelt_failed.insert(bar, t);
        self.save_state();
    }

    pub(crate) fn smelting_rules(&self) -> Vec<(String, i64, Option<i64>)> {
        let rules = self.cfg.rest.get("smelting").and_then(|s| s.get("rules")).and_then(Value::as_array);
        rules
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let bar = r.get("bar")?.as_str()?.to_string();
                let min_ore = r.get("min_ore").and_then(Value::as_i64).unwrap_or(0);
                Some((bar, min_ore, r.get("until").and_then(Value::as_i64)))
            })
            .collect()
    }

    /// Is `item` the goal of an enabled "until" step? Then it is a stockpile: never smelted away, also
    /// once the goal is reached (3,000 Iron Ore went into Iron Bars seven minutes after its goal was met).
    pub fn until_gathering(&self, item: &str) -> bool {
        // An ore of the supplies list is a stock too.
        item.ends_with(" Ore") && crate::supplies::supplies(&self.cfg).iter().any(|s| s.item.eq_ignore_ascii_case(item)) || self.cfg.rotation.iter().any(|a| a.is_enabled() && a.rest.contains_key("until") && same_item(&until_item(a), item, 0.85))
    }

    /// The goal of the enabled until step on this item, if any (the largest when several).
    pub fn until_goal(&self, item: &str) -> Option<i64> {
        self.cfg
            .rotation
            .iter()
            .filter(|a| a.is_enabled() && same_item(&until_item(a), item, 0.85))
            .filter_map(|a| a.rest.get("until").and_then(serde_json::Value::as_i64))
            .max()
    }

    /// A Smithing step makes this bar: the errand must leave its ore and Coal to it.
    fn smithing_step_makes(&self, bar: &str) -> bool {
        self.cfg
            .rotation
            .iter()
            .any(|a| a.is_enabled() && a.skill == "Smithing" && same_item(a.target.as_deref().unwrap_or(""), bar, 0.85))
    }

    /// The smelting errand: smelt the first rule whose ore reached its minimum. True when a smelt started.
    pub(crate) fn check_smelting(&mut self) -> Result<bool> {
        let rules = self.smelting_rules();
        if rules.is_empty() {
            return Ok(false);
        }
        let mut counts = self.g.read_smelting()?;
        exact_counts(&mut counts, |ore| self.bank_count(ore));
        if !counts.is_empty() {
            (self.smithy.counts, self.smithy.read_at) = (counts.clone(), now());
        }
        let shown: Vec<String> = counts.iter().map(|(k, (h, n))| format!("{k} {h}/{n}")).collect();
        info!("smelting counts: {}", if shown.is_empty() { "none read".into() } else { shown.join(", ") });
        let fallback_on = self.cfg.rest.get("smelting").and_then(|s| s.get("fallback")).and_then(Value::as_bool).unwrap_or(false);
        for (rule_bar, min_ore, until) in rules {
            let Some(&(have, _)) = counts.get(&rule_bar) else { continue };
            if have < min_ore {
                continue;
            }
            if let Some(goal) = until
                && self.bank_count(&rule_bar).is_some_and(|bars| bars >= goal)
            {
                continue; // enough of this bar in the bank
            }
            let ore = ore_for_bar(&rule_bar);
            if self.until_gathering(&ore) {
                info!("smelting: {ore} is kept for a rotation goal - no {rule_bar} now");
                continue;
            }
            // With a better bar unlocked (Ironsteel, Steel) the ore waits for its Coal instead of becoming
            // the plain bar: 3,000 Iron Ore once went into Iron Bars while Coal was 0.
            let better = better_bars(&rule_bar, counts.keys());
            let fallback = if better.is_empty() || fallback_on { vec![rule_bar.clone()] } else { vec![] };
            if fallback.is_empty() {
                info!("smelting: {ore} waits for {} (no plain {rule_bar})", better.join(" or "));
            }
            let coal = self.bank_count("Coal").unwrap_or(0);
            for bar in better.into_iter().chain(fallback) {
                let coal_bar = COAL_BARS.contains(&bar.as_str());
                // A coal bar that failed at 0 Coal may go again once Coal is in.
                if now() - self.smithy.failed.get(&bar).copied().unwrap_or(0.0) < 2.0 * 3600.0 && !(coal_bar && coal >= 50) {
                    continue;
                }
                if self.smithing_step_makes(&bar) {
                    info!("smelting: {bar} is made by a Smithing step - left to it");
                    continue;
                }
                info!("rule: {rule_bar} ore {have} >= {min_ore} -> smelt {bar}");
                if !self.g.smelt(&bar)? {
                    self.note_smelt_failed(bar); // not even pressed (no Create)
                    continue;
                }
                if !self.g.dry_run {
                    std::thread::sleep(Duration::from_millis(2500));
                    // One misread status bar made every running bar look stopped: look on the page too.
                    let started = self.g.status()?.skill.as_deref() == Some("Smithing") || self.g.creating_stop()? || {
                        std::thread::sleep(Duration::from_secs(1));
                        self.g.status()?.skill.as_deref() == Some("Smithing")
                    };
                    if !started {
                        info!("smelting: {bar} did not start (another ingredient missing?) - not again for 2 h");
                        self.note_smelt_failed(bar);
                        continue;
                    }
                }
                (self.smithy.smelting, self.smithy.since, self.smithy.bar) = (true, now(), Some(bar.clone()));
                self.rs.smelt_since = self.smithy.since;
                self.save_state();
                self.event("smelt", &format!("Smelting {bar} ({have} {ore})"));
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The smelt hold, at the top of the tick. True when the tick ends here.
    pub(crate) fn hold_for_smelting(&mut self) -> Result<bool> {
        let Some(st) = self.status.clone() else { return Ok(false) };
        let smithing = st.skill.as_deref() == Some("Smithing");
        let bar_like = st.detail.is_empty() || st.detail.contains("Bar") || st.detail.contains("Molten Glass");
        // The current step's own smelt (a rotation step or a supply) is no errand to wait for.
        let own = self.current().skill == "Smithing";
        if !self.smithy.smelting && smithing && bar_like && !own && !self.cfg.rotation.iter().any(|a| a.skill == "Smithing") {
            // A smelt that runs when the bot starts is left to finish; smithed gear is not (it would use
            // every bar and hold the rotation for hours).
            info!("smelting {} is running: letting it finish", if st.detail.is_empty() { "bars" } else { &st.detail });
            // A hold that began before a restart keeps its start (within the cap plus a margin).
            let cap = self.sub_num("smelting", "max_minutes", 20.0) * 60.0;
            let since = if now() - self.rs.smelt_since < cap + 600.0 { self.rs.smelt_since } else { now() };
            (self.smithy.smelting, self.smithy.since, self.smithy.bar) = (true, since, None);
            self.rs.smelt_since = since;
        }
        if !self.smithy.smelting {
            return Ok(false);
        }
        if smithing {
            // A big pile smelts for hours, and meanwhile nothing else ran. After `max_minutes` the rotation
            // takes over and the next smelt waits an hour.
            let cap = self.sub_num("smelting", "max_minutes", 20.0) * 60.0;
            if now() - self.smithy.since < cap {
                return Ok(true);
            }
            info!("smelting for {:.0} min: back to the rotation, next smelt in an hour", cap / 60.0);
            self.smithy.last_check = now() + 3600.0 - self.sub_num("smelting", "check_minutes", 10.0) * 60.0;
            self.rs.smelt_rest_until = now() + 3600.0;
            self.save_state();
        } else if now() - self.smithy.since < 60.0 {
            // Done within a minute: a second ingredient ran out at once (Mithril Bar at 1 Coal stopped after
            // 6 s, and the next errand round would start it again). Rest it like a bar that did not start.
            info!("smelting stopped within a minute (an ingredient ran out?) - that bar not again for 2 h");
            if let Some(bar) = self.smithy.bar.take() {
                self.note_smelt_failed(bar);
            }
        } else {
            info!("smelting finished");
        }
        self.smithy.smelting = false;
        self.try_start()?;
        Ok(true)
    }

    /// The smelting errand when due. True when a smelt started (the tick ends).
    pub(crate) fn smelt_errand(&mut self) -> Result<bool> {
        let every = self.sub_num("smelting", "check_minutes", 10.0) * 60.0;
        if self.current().skill == "Smithing" || self.sub.is_some() || self.supply.is_some() || now() - self.smithy.last_check < every || now() < self.rs.smelt_rest_until {
            return Ok(false);
        }
        self.smithy.last_check = now();
        self.check_smelting()
    }

    /// The ore Mining should go for: one the smithy can smelt now, furthest below its smelting rule.
    /// None when every useful ore is stocked (then the highest ore is fine).
    pub(crate) fn smeltable_ore(&mut self) -> Result<Option<String>> {
        if self.smithy.counts.is_empty() || now() - self.smithy.read_at > 1800.0 {
            let mut counts = self.g.read_smelting()?;
            exact_counts(&mut counts, |ore| self.bank_count(ore));
            if !counts.is_empty() {
                (self.smithy.counts, self.smithy.read_at) = (counts, now());
            }
        }
        let rules: BTreeMap<String, i64> = self.smelting_rules().into_iter().map(|(b, m, _)| (b, m)).collect();
        let keep = self.cfg.rest.get("sell").and_then(|s| s.get("keep_ores")).and_then(Value::as_i64).unwrap_or(200);
        let cards: Vec<String> = match self.g.last_cards.get("Mining") {
            Some(c) if !c.is_empty() => c.iter().map(|(n, _)| n.clone()).collect(),
            _ => self.rs.known_targets.get("Mining").cloned().unwrap_or_default(),
        };
        let tier = |name: &str, cut: f64| cards.iter().position(|c| similar(c, name) >= cut);
        let running = match &self.status {
            Some(st) if st.skill.as_deref() == Some("Mining") => st.detail.clone(),
            _ => String::new(),
        };
        let mut want: Vec<Want> = Vec::new();
        for (bar, &(have, _)) in &self.smithy.counts {
            let ore = ore_for_bar(bar);
            let t = tier(&ore, 0.9);
            if !cards.is_empty() && t.is_none() {
                continue; // that ore is not unlocked (or never seen) in Mining
            }
            let goal = rules.get(bar).copied().unwrap_or(keep);
            if have < goal {
                want.push((have as f64 / goal.max(1) as f64, -(t.unwrap_or(0) as i64), ore, have, goal));
            }
        }
        // Steel, Mithril and better bars take Coal besides their ore.
        let coal_bars = self.smithy.counts.keys().any(|b| COAL_BARS.contains(&b.as_str()) && b != "Ironsteel Bar");
        let coal_tier = tier("Coal", 0.9);
        let known_coal =
            self.rs.known_targets.get("Mining").is_some_and(|k| k.iter().any(|c| similar(c, "Coal") >= 0.9));
        if coal_bars && (coal_tier.is_some() || known_coal || cards.is_empty()) {
            let coal = self.bank_count("Coal").unwrap_or(0);
            let goal = self.sub_num("mining", "coal_goal", 400.0) as i64;
            if coal < goal {
                // Half weight: at 0 Coal and 0 Gold Ore the higher ore won the tie every time.
                want.push((coal as f64 / goal.max(1) as f64 * 0.5 - 0.01, -(coal_tier.unwrap_or(0) as i64), "Coal".into(), coal, goal));
            }
        }
        // Runecrafting runs on Rune Essence, which only Mining brings in.
        if self.cfg.rotation.iter().any(|a| a.skill == "Runecrafting" && a.is_enabled()) {
            let goal = self.sub_num("runecrafting", "essence_goal", 200.0) as i64;
            let t = tier("Rune Essence", 0.85);
            if let Some(have) = self.bank_count("Rune Essence")
                && have < goal
                && (t.is_some() || cards.is_empty())
            {
                want.push((have as f64 / goal.max(1) as f64 * 0.5 - 0.01, -(t.unwrap_or(0) as i64), "Rune Essence".into(), have, goal));
            }
        }
        if want.is_empty() {
            info!("mining: every ore the smithy can use is stocked - highest ore instead");
            return Ok(None);
        }
        // Stay on the running ore while it is still short: no hopping between ores every check.
        let keep_on = want.iter().find(|w| !running.is_empty() && similar(&running, &w.2) >= 0.85).cloned();
        let pick = keep_on.unwrap_or_else(|| {
            want.iter().cloned().min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).expect("want is not empty")
        });
        let why = match pick.2.as_str() {
            "Rune Essence" => "Runecrafting",
            "Coal" => "better bars",
            _ => "smelting",
        };
        info!("mining: {} for {why} ({} of {})", pick.2, pick.3, pick.4);
        Ok(Some(pick.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ores_for_bars() {
        assert_eq!(ore_for_bar("Ironsteel Bar"), "Iron Ore");
        assert_eq!(ore_for_bar("Mithril Bar"), "Mithril Ore");
        assert_eq!(ore_for_bar("Bronze Bar"), "Copper Ore");
    }

    #[test]
    fn the_save_corrects_the_ore_counts() {
        let mut counts = BTreeMap::from([
            ("Gold Bar".to_string(), (2141, 1)),
            ("Ironsteel Bar".to_string(), (134, 3)),
            ("Silver Bar".to_string(), (22, 1)),
            ("Molten Glass".to_string(), (50, 1)),
        ]);
        exact_counts(&mut counts, |ore| match ore {
            "Gold Ore" => Some(214),
            "Iron Ore" => Some(135),
            "Molten Glass" => Some(9), // what it makes, not what it takes
            _ => None,
        });
        assert_eq!(counts["Gold Bar"], (214, 1));
        assert_eq!(counts["Ironsteel Bar"], (135, 3));
        assert_eq!(counts["Silver Bar"], (22, 1));
        assert_eq!(counts["Molten Glass"], (50, 1));
    }

    #[test]
    fn iron_ore_goes_to_the_best_bar_first() {
        let shown: Vec<String> = ["Iron Bar", "Steel Bar", "Ironsteel Bar", "Copper Bar"].map(String::from).to_vec();
        assert_eq!(better_bars("Iron Bar", shown.iter()), vec!["Ironsteel Bar".to_string(), "Steel Bar".to_string()]);
        assert!(better_bars("Copper Bar", shown.iter()).is_empty());
    }
}
