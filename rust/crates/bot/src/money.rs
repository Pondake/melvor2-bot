//! GP per minute per activity and the sale prices behind it (`flush_drops`, `money_factor` and the price
//! queue in `bot/main.py`). The status bar's own GP/hr (inputs already subtracted) is sampled every tick;
//! at the end of a turn its median becomes the activity's `gp_rate`. Without it the bot values what the
//! turn brought in: Python counts item notices, here the save's bank before and after the turn is compared
//! (pieces gained x known sale price, inputs not subtracted). Gained items without a price are queued and
//! looked up in the bank's Sell block (`appraise_item`, sells nothing), three per errand round. While the
//! bot saves for a priority Shop item, `money_factor` makes the best earners' turns longer.

use std::collections::BTreeMap;

use anyhow::Result;
use melvor_window::{FrameSource, InputTarget};
use tracing::info;

use crate::{Bot, now};

/// The turn being measured.
#[derive(Debug, Default)]
pub struct MoneyRun {
    /// Activity key ("Woodcutting best Tree") of the turn.
    pub key: String,
    pub since: f64,
    /// The status bar's GP/hr readings during the turn.
    pub samples: Vec<i64>,
    /// Bank pieces per item when the turn began; None when the save could not be read.
    pub bank: Option<BTreeMap<String, i64>>,
}

/// Pieces gained per item between two bank snapshots, most first.
pub(crate) fn gains(before: &BTreeMap<String, i64>, after: &[(String, i64)]) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = after
        .iter()
        .map(|(name, n)| (name.clone(), n - before.get(name).copied().unwrap_or(0)))
        .filter(|(_, n)| *n > 0)
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Gains without the items the bot moved itself (put on, taken off, made): those are no loot.
pub(crate) fn own_left_out(got: Vec<(String, i64)>, moved: &[String]) -> Vec<(String, i64)> {
    got.into_iter().filter(|(name, _)| !moved.iter().any(|m| melvor_game::bank::is_result(m, name))).collect()
}

/// The median of the readings; None for fewer than three.
pub(crate) fn median(samples: &[i64]) -> Option<i64> {
    if samples.len() < 3 {
        return None;
    }
    let mut s = samples.to_vec();
    s.sort_unstable();
    Some(s[s.len() / 2])
}

/// Turn length factor while saving: `boost` (1.5) within 80% of the best GP/min, `cut` (0.7) under 25%.
pub(crate) fn money_factor(rates: &BTreeMap<String, f64>, mine: Option<f64>, boost: f64, cut: f64) -> f64 {
    let best = rates.values().copied().fold(0.0, f64::max);
    let Some(mine) = mine.filter(|_| rates.len() >= 3 && best > 0.0) else { return 1.0 };
    if mine >= best * 0.8 {
        boost
    } else if mine < best * 0.25 {
        cut
    } else {
        1.0
    }
}

impl<S: FrameSource + InputTarget> Bot<S> {
    pub(crate) fn activity_key(&self) -> String {
        let step = self.current();
        format!("{} {}", step.skill, step.target.as_deref().unwrap_or("")).trim().to_string()
    }

    /// A status-bar GP/hr reading while the current step's skill runs.
    pub(crate) fn note_gp_sample(&mut self) {
        let Some(st) = self.status.as_ref() else { return };
        if let Some(gp) = st.gp_hour
            && st.skill.as_deref() == Some(self.current().skill.as_str())
        {
            self.money.samples.push(gp);
        }
    }

    /// The factor for the current step's next turn (1 unless saving and `money.steer`).
    pub(crate) fn turn_money_factor(&self) -> f64 {
        if !self.sub_flag("money", "steer", true) || !self.shop.saving {
            return 1.0;
        }
        let key = self.activity_key();
        let f = money_factor(
            &self.rs.gp_rate,
            self.rs.gp_rate.get(&key).copied(),
            self.sub_num("money", "boost", 1.5),
            self.sub_num("money", "cut", 0.7),
        );
        if f != 1.0 {
            info!("{key} earns {:?} GP/min while saving -> turn x{f:.1}", self.rs.gp_rate.get(&key));
        }
        f
    }

    /// End the measured turn (journal line, `gp_rate`, unknown prices queued) and start measuring the
    /// current step.
    pub(crate) fn flush_turn(&mut self) {
        let run = std::mem::take(&mut self.money);
        let stacks = self.bank_stacks();
        if !run.key.is_empty() {
            self.close_turn(&run, stacks.as_deref());
        }
        self.money = MoneyRun {
            key: self.activity_key(),
            since: now(),
            samples: Vec::new(),
            bank: stacks.map(|s| s.into_iter().collect()),
        };
    }

    fn close_turn(&mut self, run: &MoneyRun, stacks: Option<&[(String, i64)]>) {
        let minutes = ((now() - run.since) / 60.0).round().max(1.0);
        let moved = std::mem::take(&mut self.g.bank.moved);
        let got = match (&run.bank, stacks) {
            (Some(before), Some(after)) => own_left_out(gains(before, after), &moved),
            _ => Vec::new(),
        };
        let game_hour = median(&run.samples);
        if let Some(hour) = game_hour {
            // The first game figure replaces the old estimate, which left out the inputs used up.
            let rate = hour as f64 / 60.0;
            let old = self.rs.gp_game_keys.contains(&run.key).then(|| self.rs.gp_rate.get(&run.key).copied()).flatten();
            self.rs.gp_game_keys.insert(run.key.clone());
            self.rs.gp_rate.insert(run.key.clone(), round1(old.map_or(rate, |o| 0.5 * o + 0.5 * rate)));
        }
        if got.is_empty() {
            self.save_state();
            return;
        }
        let mut worth = 0.0;
        for (name, n) in &got {
            match self.price_of(name) {
                Some(p) => worth += *n as f64 * p,
                None if !self.rs.price_queue.contains(name)
                    && self.rs.price_failed.get(name).is_none_or(|t| now() - t > 86400.0) =>
                {
                    self.rs.price_queue.push(name.clone())
                }
                None => {}
            }
        }
        let rate = worth / minutes;
        if game_hour.is_none() && minutes >= 3.0 && !self.rs.gp_game_keys.contains(&run.key) {
            let old = self.rs.gp_rate.get(&run.key).copied();
            self.rs.gp_rate.insert(run.key.clone(), round1(old.map_or(rate, |o| 0.5 * o + 0.5 * rate)));
        }
        let parts: Vec<String> = got.iter().take(8).map(|(name, n)| format!("+{n} {name}")).collect();
        let money = match game_hour {
            Some(h) => format!(" ({h:+} GP/hr by the game)"),
            None if worth > 0.0 => format!(" (~{worth:.0} GP, {rate:.0} GP/min)"),
            None => String::new(),
        };
        self.event("loot", &format!("{}, {minutes:.0} min: {}{money}", run.key, parts.join(", ")));
        self.save_state();
    }

    /// Sale prices of queued items, at most three per errand round. True when the bank was visited.
    pub(crate) fn look_up_prices(&mut self) -> Result<bool> {
        let n = self.rs.price_queue.len().min(self.sub_num("money", "prices_per_round", 3.0) as usize);
        if n == 0 {
            return Ok(false);
        }
        let names: Vec<String> = self.rs.price_queue.drain(..n).collect();
        self.save_state();
        for name in names {
            if self.price_of(&name).is_some() {
                continue;
            }
            match self.g.appraise_item(&name)? {
                Some((_, each)) if each > 0.0 => {
                    info!("price: {name} {each:.0} GP each");
                    self.note_price(&name, each);
                }
                // Sells for nothing, or no Sell block read: not again for a day.
                Some(_) | None => {
                    info!("price: {name} not appraised");
                    self.rs.price_failed.insert(name, now());
                }
            }
        }
        self.save_state();
        Ok(true)
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_bot_moved_is_no_loot() {
        let got = vec![("Mithril Arrows".into(), 382), ("Bone".into(), 85), ("Adamant Arrowtips".into(), 208), ("Air Battlewand".into(), 1)];
        let moved = vec!["Mithril Arrows".to_string(), "Adamant Arrowtips".into(), "Adamant Arrows".into(), "Air Battlewand".into()];
        assert_eq!(own_left_out(got, &moved), vec![("Bone".into(), 85)]);
        // Arrowtips made for the quiver keep loot arrows apart: other last word.
        let got = vec![("Mithril Arrows".into(), 40)];
        assert_eq!(own_left_out(got.clone(), &["Mithril Arrowtips".to_string()]), got);
    }

    #[test]
    fn gains_only_count_rises() {
        let before: BTreeMap<String, i64> = [("Oak Log".into(), 100), ("Coal".into(), 50)].into();
        let after = vec![("Oak Log".into(), 160), ("Coal".into(), 20), ("Bird Nest".into(), 2)];
        assert_eq!(gains(&before, &after), vec![("Oak Log".into(), 60), ("Bird Nest".into(), 2)]);
    }

    #[test]
    fn median_needs_three() {
        assert_eq!(median(&[5, 1]), None);
        assert_eq!(median(&[3600, 100, 4000]), Some(3600));
    }

    #[test]
    fn factor_follows_the_best() {
        let rates: BTreeMap<String, f64> = [("a".into(), 100.0), ("b".into(), 50.0), ("c".into(), 10.0)].into();
        assert_eq!(money_factor(&rates, Some(90.0), 1.5, 0.7), 1.5);
        assert_eq!(money_factor(&rates, Some(50.0), 1.5, 0.7), 1.0);
        assert_eq!(money_factor(&rates, Some(10.0), 1.5, 0.7), 0.7);
        assert_eq!(money_factor(&rates, None, 1.5, 0.7), 1.0);
        let two: BTreeMap<String, f64> = [("a".into(), 100.0), ("b".into(), 50.0)].into();
        assert_eq!(money_factor(&two, Some(100.0), 1.5, 0.7), 1.0);
    }
}
