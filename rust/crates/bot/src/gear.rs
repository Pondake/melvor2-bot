//! Skill gear in the bank (`check_gear`) and the Farming scarecrow (`check_scarecrow`), from
//! `bot/main.py`. Both are bank errands: never during Thieving or Combat, which need their own page.

use std::collections::BTreeMap;

use anyhow::Result;
use melvor_game::toolbelt::SlotState;
use melvor_window::{FrameSource, InputTarget};
use tracing::info;

use crate::{Bot, now};

/// Errand clocks, kept in memory like Python's.
#[derive(Debug, Default)]
pub struct GearRun {
    pub gear_at: f64,
    pub scarecrow_at: f64,
    /// No bank and shop trip every 10 min while a scarecrow stack is not affordable.
    pub scarecrow_retry: f64,
    pub scarecrow_worn: bool,
    /// Skill -> Toolbelt items worn, as the last check read them (for the window).
    pub worn: BTreeMap<String, Vec<String>>,
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// Gold in the purse, from the save (the top bar misreads "20.2K" as "202K" at some scales).
    pub fn save_gold(&mut self) -> Option<i64> {
        self.read_save(30.0);
        self.save.as_ref().map(|s| s.header.gp)
    }

    /// The scarecrow and skill-gear part of the errand round. True when the bank was visited.
    pub(crate) fn gear_errand(&mut self) -> Result<bool> {
        let skill = self.current().skill.clone();
        let fighting = self.status.as_ref().is_some_and(|s| matches!(s.skill.as_deref(), Some("Combat" | "Thieving")));
        if matches!(skill.as_str(), "Thieving" | "Combat") || fighting {
            return Ok(false);
        }
        let t = now();
        let mut visited = false;
        // Every 3 h, and as soon as the logs for a stack are there while none is worn: Fletching and
        // Firemaking use the logs up again within the hour.
        let logs = self.stock_count("Normal Log").unwrap_or(0);
        let g = &self.gear;
        if self.sub_flag("farming", "use_scarecrow", true)
            && (t - g.scarecrow_at >= 3.0 * 3600.0
                || (!g.scarecrow_worn && logs >= 500 && t - g.scarecrow_at >= 600.0 && t >= g.scarecrow_retry))
        {
            self.gear.scarecrow_at = t;
            self.check_scarecrow()?;
            visited = true;
        }
        if self.sub_flag("gear", "enabled", true) && t - self.gear.gear_at >= self.sub_num("gear", "every_minutes", 120.0) * 60.0 {
            self.gear.gear_at = t;
            self.check_gear()?;
            visited = true;
        }
        if visited {
            self.g.open_skill(&skill)?; // back to the activity's own page
        }
        Ok(visited)
    }

    /// Keep a scarecrow on the Farming Toolbelt against pests: equip one from the bank, or buy a stack
    /// in the Shop (Farming > Farming Items & Materials) when gold and logs allow. The bot buys only when
    /// the buy button is green: the red "have" of a material chip is not always read.
    pub(crate) fn check_scarecrow(&mut self) -> Result<()> {
        let name = self
            .cfg
            .rest
            .get("farming")
            .and_then(|f| f.get("scarecrow"))
            .and_then(|v| v.as_str())
            .unwrap_or("Normal Scarecrow")
            .to_string();
        if !self.g.open_bank()? {
            return Ok(());
        }
        let mut info = self.g.gear_panel(&name)?;
        self.g.clear_bank_search()?;
        if info.as_ref().is_some_and(|i| i.worn) {
            self.gear.scarecrow_worn = true;
            return Ok(());
        }
        self.gear.scarecrow_worn = false;
        if !info.as_ref().is_some_and(|i| i.stack > 0) {
            let Some(card) = self.g.shop_item("Farming", &name)? else { return Ok(()) };
            let gold_need = card.costs.iter().filter(|(_, need)| *need >= 1000).map(|(_, need)| *need).max().unwrap_or(0);
            let short = card.costs.iter().any(|(have, need)| have < need);
            if short || !card.enabled {
                let costs: Vec<String> = card.costs.iter().map(|(h, n)| format!("{h}/{n}")).collect();
                info!("scarecrow: not affordable yet ({})", if costs.is_empty() { "costs unread".into() } else { costs.join(", ") });
                self.gear.scarecrow_retry = now() + 3600.0;
                return Ok(());
            }
            let gold = self.save_gold().unwrap_or(0);
            if gold - gold_need < self.keep_gold() {
                info!("scarecrow: would go below the gold to keep");
                return Ok(());
            }
            self.g.hold(&card.buy, &format!("buy {name}"), 4.0, true)?;
            if self.g.dry_run {
                return Ok(());
            }
            self.event("bought", &format!("{name} x100 for {gold_need} GP"));
            if !self.g.open_bank()? {
                return Ok(());
            }
            info = self.g.gear_panel(&name)?;
            self.g.clear_bank_search()?;
        }
        if info.is_some_and(|i| i.stack > 0 && i.can_equip()) && self.g.equip_gear(&name, None)? {
            self.gear.scarecrow_worn = true;
            self.event("gear", &format!("Put {name} on the Farming Toolbelt"));
        }
        Ok(())
    }

    /// Skill gear (Toolbelt items with a bonus) lying in the bank goes into a free slot of its skill.
    /// A taken slot is left alone: which of two items is better is the user's call, so that is only logged.
    pub(crate) fn check_gear(&mut self) -> Result<()> {
        let equip = self.sub_flag("gear", "equip", true);
        let mut worn: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in self.g.toolbelt_items(equip)? {
            let skill = e.skill.clone().unwrap_or_else(|| "?".into());
            let list = worn.entry(skill.clone()).or_default();
            for s in &e.slots {
                if !s.item.is_empty() && !list.contains(&s.item) {
                    list.push(s.item.clone());
                }
            }
            if e.topped_up > 0 {
                self.event("gear", &format!("{} topped up for {skill} (+{})", e.name, e.topped_up));
            } else if e.equipped {
                let bonuses = if e.bonuses.is_empty() { String::new() } else { format!(" ({})", e.bonuses.join(", ")) };
                self.event("gear", &format!("{} equipped for {skill}{bonuses}", e.name));
                worn.entry(skill).or_default().push(e.name.clone());
            } else if e.stack >= 1 && !e.slots.iter().any(|s| s.state == SlotState::Free) {
                let on = worn.get(&skill).map(|w| w.join(", ")).filter(|w| !w.is_empty()).unwrap_or("nothing read".into());
                info!("gear: {} is in the bank but {skill} has no free slot (worn: {on})", e.name);
            }
        }
        self.gear.worn = worn;
        Ok(())
    }
}
