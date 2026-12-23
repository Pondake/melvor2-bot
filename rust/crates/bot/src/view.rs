//! The facts the window shows in its status card, Shop tab and Ores tab, ported from `_update_overview`
//! in `bot/gui.py`. The bot fills them after every tick (`publish`); the window never calls into the game.

use std::collections::BTreeSet;

use melvor_window::{FrameSource, InputTarget};

use crate::farm::RanchLandState;
use crate::shop::{thousands, upgrade_missing};
use crate::{Bot, now};

/// A row of a small table and how it is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Plain,
    Muted,
    Warn,
    Bad,
    Good,
}

/// One farm tab: plots growing of all, and a word for the rest.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FarmRow {
    pub tab: String,
    pub growing: u32,
    pub plots: u32,
    /// "growing", "empty" or "no seeds".
    pub note: String,
    pub tone: Tone,
}

/// An upgrade in the Shop and what it still lacks; `ready` = can be bought now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShopRow {
    pub category: String,
    pub name: String,
    pub need: String,
    pub ready: bool,
    /// `upgrade_key`: what the window writes in `shop.save_for`.
    pub key: String,
}

/// A bar on the Smelting tab: ore in the bank and the rule's minimum.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OreRow {
    pub bar: String,
    pub ore: String,
    pub rule: String,
    pub ready: bool,
}

/// Everything the status card says besides the rotation; empty strings and lists are left out there.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub hp: String,
    pub equipped: String,
    pub equipped_out: bool,
    pub slayer: String,
    pub smelting: String,
    pub farm: Vec<FarmRow>,
    pub farm_when: String,
    pub bank: String,
    pub bank_warn: bool,
    pub food: String,
    pub cooking: String,
    pub fire: String,
    pub ranch: Vec<RanchLandState>,
    pub ranch_warn_below: i64,
    /// The Mill: product, state, crop inside and in the bank; `mill_warn` when it stands still.
    pub mill: String,
    pub mill_warn: bool,
    pub gear: String,
    pub shop: Vec<ShopRow>,
    pub ores: Vec<OreRow>,
}

/// "3 min", "1 h 05 min".
pub fn fmt_wait(sec: f64) -> String {
    let m = (sec.max(0.0) / 60.0).ceil() as i64;
    if m >= 60 { format!("{} h {:02} min", m / 60, m % 60) } else { format!("{m} min") }
}

/// Per farm tab: growing/plots and what the rest is (empty for want of seeds is red).
pub fn farm_rows(tabs: &std::collections::BTreeMap<String, (u32, u32)>, seedless: &BTreeSet<String>) -> Vec<FarmRow> {
    tabs.iter()
        .filter(|(_, (_, n))| *n > 0)
        .map(|(tab, &(g, n))| {
            let (note, tone) = if g >= n {
                ("growing", Tone::Muted)
            } else if seedless.contains(tab) {
                ("no seeds", Tone::Bad)
            } else {
                ("empty", Tone::Warn)
            };
            FarmRow { tab: tab.clone(), growing: g, plots: n, note: note.into(), tone }
        })
        .collect()
}

/// Cleaned Toolbelt item names: "Hobforge Gloves (1) (S) Sell Item a 1,574" -> "Hobforge Gloves".
pub fn gear_name(item: &str) -> String {
    let mut s = item.to_string();
    for cut in [" (", " Sell Item"] {
        if let Some(i) = s.find(cut) {
            s.truncate(i);
        }
    }
    s.trim().to_string()
}

impl<S: FrameSource + InputTarget> Bot<S> {
    pub(crate) fn facts(&self, running: bool) -> Facts {
        let mut f = Facts::default();
        let t = now();
        // HP and food: the newest look of Thieving or Combat.
        if let Some(v) = self.thief.vitals.or(self.combat.vitals) {
            if let (Some(hp), Some(max)) = (v.hp, v.hp_max) {
                f.hp = format!("{hp}/{max}");
            }
            if let Some(heal) = v.food_heal {
                let count = v.food_count.map_or("?".to_string(), thousands);
                f.equipped = format!("{count} pieces, +{heal} HP each");
                f.equipped_out = v.food_count == Some(0);
            }
        }
        let turn = self.combat.turn_task.as_ref().filter(|_| self.current().skill == "Combat" && crate::combat::step_style(self.current()) != "Melee");
        if let Some((monster, done, need)) = turn.or(self.rs.slayer.as_ref()) {
            f.slayer = format!("{monster}, {done} of {need}");
        }
        f.smelting = if self.smithy.smelting {
            "running".into()
        } else if !running {
            String::new()
        } else if self.smelting_rules().is_empty() {
            "no rules".into()
        } else {
            let every = self.sub_num("smelting", "check_minutes", 10.0) * 60.0;
            format!("check in {}", fmt_wait((self.smithy.last_check + every).max(self.rs.smelt_rest_until) - t))
        };
        f.farm = farm_rows(&self.g.farm.farm_tabs, &self.g.farm.seedless_tabs);
        if running {
            let ready = self.farm.farm_ready_at;
            f.farm_when = if ready.is_finite() && ready > t {
                format!("Next ripe in {}", fmt_wait(ready - t))
            } else {
                let every = self.sub_num("farming", "check_minutes", 60.0) * 60.0;
                format!("Next look in {}", fmt_wait(self.farm.last_farm_check + every - t))
            };
        }
        if let Some(st) = &self.status
            && let (Some(used), Some(max)) = (st.bank_used, st.bank_max)
        {
            let free = max.saturating_sub(used);
            let full = self.bank_full();
            f.bank = format!("{used}/{max} ({free} free){}", if full { ". Full: known items only" } else { "" });
            f.bank_warn = full || free as f64 <= self.num("bank_warn_free", 2.0);
        }
        // Cooked food in stock, best healing first.
        let mut food: Vec<(&String, i64, i64)> =
            self.rs.food.iter().filter_map(|(n, (c, h))| c.filter(|c| *c > 0).map(|c| (n, c, h.unwrap_or(0)))).collect();
        food.sort_by_key(|(_, _, h)| -h);
        if !self.rs.food.is_empty() {
            f.food = if food.is_empty() {
                "none cooked".into()
            } else {
                food.iter().map(|(n, c, h)| format!("{n} {} (+{h})", thousands(*c))).collect::<Vec<_>>().join(", ")
            };
        }
        let waiting = self.waiting_fish();
        let level = self.levels.get("Cooking").copied();
        // Only with fish in play (Python shows it once a Cooking turn has read the page): a Mining rotation
        // said "fish per spot not read yet" all the time.
        let fishy = self.cfg.rotation.iter().any(|s| s.is_enabled() && matches!(s.skill.as_str(), "Cooking" | "Fishing"));
        if (level.is_some() && fishy) || !waiting.is_empty() {
            let next = self.g.recipes.cooking_locked.iter().copied().filter(|n| level.is_none_or(|l| *n > l)).min();
            let mut text = format!("Cooking {}", level.map_or("?".into(), |l| l.to_string()));
            if let Some(n) = next {
                text += &format!(", next recipe at {n}");
            }
            let mut piles: Vec<(&String, &i64)> = waiting.iter().collect();
            piles.sort_by_key(|(_, c)| -**c);
            text += &if !piles.is_empty() {
                format!(". Not cookable yet: {}", piles.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", "))
            } else if !self.rs.fish_table.is_empty() {
                ". Everything in stock is cookable".into()
            } else {
                ". Fish per spot not read yet; that happens at the first fishing session".into()
            };
            f.cooking = text;
        }
        if !self.fire_logs.is_empty() {
            let logs: Vec<String> = self.fire_logs.iter().filter(|(_, c)| *c > 0).map(|(n, c)| format!("{n} {}", thousands(*c))).collect();
            f.fire = format!("To burn: {}", if logs.is_empty() { "no logs".into() } else { logs.join(", ") });
        }
        f.ranch = self.rs.ranch_lands.clone();
        f.ranch_warn_below = self.sub_num("ranching", "warn_below", 60.0) as i64;
        if let Some(m) = &self.rs.mill {
            let state = match m.running {
                Some(true) => "running",
                Some(false) => "stopped",
                None => "state unread",
            };
            let mut text = format!("{}, {state}", m.product);
            if let Some(s) = m.stored {
                text += &format!("; {} {} inside", thousands(s), m.input);
            }
            if let Some(b) = m.bank {
                text += &format!(", {} in the bank", thousands(b));
            }
            if !m.problem.is_empty() {
                text += &format!(" ({})", m.problem);
            }
            f.mill = text;
            f.mill_warn = m.running != Some(true);
        }
        f.gear = self
            .gear
            .worn
            .iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(skill, items)| format!("{skill}: {}", items.iter().map(|i| gear_name(i)).collect::<Vec<_>>().join(", ")))
            .collect::<Vec<_>>()
            .join("; ");
        let gold = self.shop.gold.or(self.save.as_ref().map(|s| s.header.gp));
        let keep = self.keep_gold();
        f.shop = self
            .rs
            .shop
            .entries
            .iter()
            .map(|e| {
                let missing = upgrade_missing(e, &self.levels, gold, keep);
                let need = if missing.is_empty() {
                    "can be bought".to_string()
                } else {
                    missing.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join("; ")
                };
                ShopRow { category: e.category.clone(), name: e.name.clone(), need, ready: missing.is_empty(), key: crate::shop::upgrade_key(e) }
            })
            .collect();
        f.shop.sort_by(|a, b| (!a.ready, &a.category, &a.name).cmp(&(!b.ready, &b.category, &b.name)));
        let rules: std::collections::BTreeMap<String, i64> = self.smelting_rules().into_iter().map(|(b, m, _)| (b, m)).collect();
        let bars: BTreeSet<&String> = rules.keys().chain(self.smithy.counts.keys()).collect();
        f.ores = bars
            .into_iter()
            .map(|bar| {
                let have = self.smithy.counts.get(bar);
                let rule = rules.get(bar);
                OreRow {
                    bar: bar.clone(),
                    ore: have.map_or("-".into(), |(h, n)| format!("{h} (needs {n})")),
                    rule: rule.map_or("-".into(), |r| r.to_string()),
                    ready: matches!((have, rule), (Some((h, _)), Some(r)) if h >= r),
                }
            })
            .collect();
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn farm_rows_say_why_plots_are_empty() {
        let tabs = [("Herbs".to_string(), (1, 3)), ("Allotments".to_string(), (4, 4)), ("Trees".to_string(), (0, 0))].into();
        let rows = farm_rows(&tabs, &["Herbs".to_string()].into());
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].note.as_str(), rows[0].tone), ("growing", Tone::Muted));
        assert_eq!((rows[1].note.as_str(), rows[1].tone), ("no seeds", Tone::Bad));
    }

    #[test]
    fn gear_names_lose_the_panel_text() {
        assert_eq!(gear_name("Hobforge Gloves (1) (S) Sell Item a 1,574 All but1 All 1"), "Hobforge Gloves");
        assert_eq!(fmt_wait(125.0), "3 min");
        assert_eq!(fmt_wait(3900.0), "1 h 05 min");
    }
}
