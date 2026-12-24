//! Skill gear in the bank (`check_gear`), the Farming scarecrow (`check_scarecrow`) and Fireflies in a Jar
//! (`check_fireflies`), from `bot/main.py`. All are bank errands: never during Thieving or Combat, which need
//! their own page.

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
    pub fireflies_at: f64,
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
        if self.errands_must_wait() {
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
        if !self.round_in_fight {
            visited |= self.fireflies_round()?;
        }
        if visited {
            self.g.open_skill(&skill)?; // back to the activity's own page
        }
        Ok(visited)
    }

    /// The Fireflies in a Jar when due. Never beside a fight: making a jar would end the fight.
    pub(crate) fn fireflies_round(&mut self) -> Result<bool> {
        let every = self.sub_num("fireflies", "every_hours", 4.0) * 3600.0;
        if !self.sub_flag("fireflies", "enabled", true) || now() - self.gear.fireflies_at < every {
            return Ok(false);
        }
        self.gear.fireflies_at = now();
        self.check_fireflies()?;
        Ok(true)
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
        // The save knows what sits in a Toolbelt slot: no bank visit for it.
        self.read_save(30.0);
        if self.save.as_ref().is_some_and(|s| on_toolbelt(&s.toolbelt(), &name)) {
            self.gear.scarecrow_worn = true;
            return Ok(());
        }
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
        // The bank read can miss the stack (a wrong search result): the save knows. Four stacks of 100 were
        // bought in one day with 194 in the bank.
        let saved = self.bank_count(&name);
        if !info.as_ref().is_some_and(|i| i.stack > 0) && saved.is_some_and(|n| n > 0) {
            info!("scarecrow: the bank read found none but the save has {} - not buying", saved.unwrap_or(0));
            if !self.g.open_bank()? {
                return Ok(());
            }
            info = self.g.gear_panel(&name)?;
            self.g.clear_bank_search()?;
            if !info.as_ref().is_some_and(|i| i.stack > 0) {
                return Ok(()); // the next check tries again; never buy what the bank has
            }
        }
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
                self.gear.scarecrow_retry = now() + 3600.0; // a bank search and a Shop visit every errand round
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
        let off = self.potions_off("equip");
        for e in self.g.toolbelt_items(equip, &off)? {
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
                if e.name.starts_with("Fireflies in a Jar") {
                    // A worn jar leaves the bank: without this note the jar check took it as used up and made
                    // another one within the hour.
                    self.rs.jars_on.insert(skill.clone(), now());
                }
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

    /// Keep a Fireflies in a Jar on the Toolbelt of each listed skill (a Utility slot; the jars are used up).
    /// A missing one is made: Molten Glass from Bucket of Sand (Smithing), a Glass Jar (Crafting, 2 glass),
    /// then Firefly + jar upgraded in the bank, and put on.
    /// Pieces of a skill's Fireflies jar in the bank, by item id from the save (0 when unknown).
    fn jar_in_save(&mut self, skill: &str) -> i64 {
        self.read_save(0.0);
        let id = format!("MelvorBase:FirefliesinaJar{}", skill.replace(' ', ""));
        self.save.as_ref().and_then(|s| s.bank_count(&id).ok()).unwrap_or(0)
    }

    /// After an Upgrade: did the save's count of the jar rise? The save is written every few seconds.
    fn await_jar(&mut self, skill: &str, before: i64) -> bool {
        for _ in 0..6 {
            if self.jar_in_save(skill) > before {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        false
    }

    pub(crate) fn check_fireflies(&mut self) -> Result<()> {
        let skills: Vec<String> = self
            .cfg
            .rest
            .get("fireflies")
            .and_then(|f| f.get("skills"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_else(|| ["Farming", "Ranching", "Firemaking", "Combat"].map(String::from).to_vec());
        let assume_worn = self.sub_num("fireflies", "assume_worn_hours", 24.0) * 3600.0;
        let mut missing = Vec::new();
        for skill in skills {
            let name = jar_name(&skill);
            // Put on within the last day, or its slot still locked: no bank search (four searches of about 13 s
            // each found "not found" every round for a jar sitting on the Toolbelt).
            let t = now();
            if t - self.rs.jars_on.get(&skill).copied().unwrap_or(0.0) < assume_worn
                || t - self.rs.jars_locked.get(&skill).copied().unwrap_or(0.0) < 24.0 * 3600.0
            {
                continue;
            }
            if !self.g.open_bank()? {
                return Ok(());
            }
            let info = self.g.gear_panel(&name)?;
            self.g.clear_bank_search()?;
            if info.as_ref().is_some_and(|i| i.worn) {
                continue;
            }
            if let Some(i) = info.as_ref().filter(|i| i.stack > 0) {
                if !i.can_equip() {
                    // e.g. Combat: its Toolbelt slot is still a Shop purchase
                    self.rs.jars_locked.insert(skill.clone(), now());
                } else if self.g.equip_gear(&name, Some(&keep_non_jar))? && !self.g.dry_run {
                    self.rs.jars_on.insert(skill.clone(), now());
                    self.event("gear", &format!("Put {name} on the Toolbelt"));
                } else if i.replaces.is_empty() || keep_non_jar(&i.replaces) {
                    // The slot holds other gear (a Scarecrow): no jar for this skill, and none made, for a day.
                    info!("fireflies: {skill}'s Utility slot holds {} - no jar", i.replaces);
                    self.rs.jars_locked.insert(skill.clone(), now());
                }
                continue;
            }
            // The bank read can miss the stack ("Fireflies in aJar (Ranching)"): a second Ranching jar was made
            // with one in the bank (2026-12-14). The save knows.
            if self.jar_in_save(&skill) > 0 {
                info!("fireflies: the bank read missed {name}, the save has it - not making one");
                self.rs.jars_locked.insert(skill.clone(), now());
                continue;
            }
            // Not in the bank: on the Toolbelt (no placeholder, so the bank shows nothing), or used up. A jar
            // put on in the last day counts as worn (above); after that a new one is made.
            missing.push(skill);
        }
        self.save_state();
        if missing.is_empty() {
            return Ok(());
        }
        let n = missing.len() as i64;
        info!("fireflies: making jars for {}", missing.join(", "));
        self.g.make_count("Smithing", "Smelting", "Molten Glass", 2 * n, 2.5)?;
        let jars = self.g.make_count("Crafting", "Materials & Gems", "Glass Jar", n, 3.0)?;
        let take = if jars > 0 { jars as usize } else { missing.len() };
        let (mut made, mut failed) = (Vec::new(), Vec::new());
        for skill in missing.into_iter().take(take) {
            let name = jar_name(&skill);
            let before = self.jar_in_save(&skill);
            if !self.g.upgrade_item("Firefly", &name)? || self.g.dry_run {
                continue;
            }
            // Holding Upgrade is no proof: the Farming jar stayed at 0 twice while the journal said "made".
            let info = if self.g.open_bank()? { self.g.gear_panel(&name)? } else { None };
            self.g.clear_bank_search()?;
            if !info.is_some_and(|i| i.stack > 0 || i.worn) && !self.await_jar(&skill, before) {
                self.rs.jars_locked.insert(skill.clone(), now()); // rest a day instead of spending glass every round
                failed.push(skill);
                continue;
            }
            if self.g.equip_gear(&name, Some(&keep_non_jar))? {
                self.rs.jars_on.insert(skill.clone(), now());
                made.push(format!("{skill} (put on)"));
            } else {
                made.push(skill);
            }
        }
        self.save_state();
        if !made.is_empty() {
            self.event("gear", &format!("Fireflies in a Jar made for {}", made.join(", ")));
        }
        if !failed.is_empty() {
            let text = format!(
                "Fireflies in a Jar could not be made for {} (nothing came in after Upgrade); tried again tomorrow",
                failed.join(", ")
            );
            self.event("warn", &text);
        }
        Ok(())
    }
}

/// Is this item in a Toolbelt slot, by the save (skill, slot, item id, pieces)?
fn on_toolbelt(slots: &[(String, String, String, i32)], name: &str) -> bool {
    slots.iter().any(|(_, _, item, n)| *n > 0 && melvor_save::display_name(item).eq_ignore_ascii_case(name))
}

fn jar_name(skill: &str) -> String {
    format!("Fireflies in a Jar ({skill})")
}

/// A Fireflies jar only goes into a free Utility slot or over a used jar, never over other gear: the Farming jar
/// took the one Farming Utility slot from the Normal Scarecrow, and the plots lost their pest protection.
fn keep_non_jar(worn: &str) -> bool {
    !worn.trim().is_empty() && !worn.to_lowercase().contains("firefl")
}

#[cfg(test)]
mod tests {
    use super::on_toolbelt;

    #[test]
    fn a_worn_scarecrow_needs_no_bank_visit() {
        let slot = |id: &str, n| ("Farming".to_string(), "FarmingUtility1".to_string(), format!("MelvorBase:{id}"), n);
        assert!(on_toolbelt(&[slot("NormalScarecrow", 1)], "Normal Scarecrow"));
        assert!(!on_toolbelt(&[slot("NormalScarecrow", 0), slot("StrawHat", 1)], "Normal Scarecrow"));
    }
}
