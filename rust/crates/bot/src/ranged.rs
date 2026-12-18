//! The Ranged set, ported from `Bot` in `bot/main.py`: leather armour (`_check_ranged_armour`), the bow
//! (`_check_bow`), the arrows (`best_arrows`, `ensure_ammo`) and the tier lists from the recipe index
//! (`ranged_tiers`, `fletching_tiers`, `ranged_allows`).
//!
//! Only with an enabled Combat step that fights Ranged (`combat_styles`). The armour check selects the Ranged
//! loadout for this part, so "Equip To" puts the pieces there, and puts the user's loadout back after.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use melvor_window::{FrameSource, InputTarget};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::armour::RANGED_GUESS;
use crate::{Bot, now};

/// Leather armour pieces: Crafting > Leather Armour and whatever Beastcrafting or Crafting adds later.
pub const RANGED_PIECES: &[&str] = &["Cowl", "Body", "Chaps", "Vambraces", "Boots"];
/// Ranged levels until the Fletching recipe is read. Tiers come from the recipe index.
pub const BOW_GUESS: &[(&str, u32)] = &[
    ("Normal", 1),
    ("Oak", 5),
    ("Willow", 20),
    ("Teak", 25),
    ("Maple", 30),
    ("Mahogany", 35),
    ("Yew", 40),
    ("Magic", 50),
    ("Redwood", 60),
];
pub const ARROW_GUESS: &[(&str, u32)] =
    &[("Stone", 1), ("Copper", 5), ("Iron", 10), ("Steel", 20), ("Mithril", 30), ("Adamant", 40), ("Rune", 50), ("Dragon", 60)];

fn guess(table: &[(&str, u32)], tier: &str, default: u32) -> u32 {
    table.iter().find(|(t, _)| *t == tier).map_or(default, |(_, l)| *l)
}

/// Tiers of leather armour the recipe index knows ("Leather", "Hard Leather" ...), lowest first.
pub fn ranged_tiers(items: &BTreeMap<String, (String, String)>) -> Vec<String> {
    let mut tiers = BTreeSet::new();
    for (name, (skill, _)) in items {
        let words: Vec<&str> = name.split_whitespace().collect();
        if matches!(skill.as_str(), "Crafting" | "Beastcrafting") && words.len() >= 2 && RANGED_PIECES.contains(words.last().unwrap()) {
            tiers.insert(words[..words.len() - 1].join(" "));
        }
    }
    let mut tiers: Vec<String> = tiers.into_iter().collect();
    tiers.sort_by_key(|t| (guess(RANGED_GUESS, t, 50), t.clone()));
    tiers
}

/// Tiers of a Fletching item the recipe index knows ("Normal", "Oak" ... for "Bow"), lowest first. Two-word
/// names only: no Crossbows, no "Headless Arrows".
pub fn fletching_tiers(items: &BTreeMap<String, (String, String)>, piece: &str, table: &[(&str, u32)]) -> Vec<String> {
    let mut tiers = BTreeSet::new();
    for (name, (skill, _)) in items {
        let words: Vec<&str> = name.split_whitespace().collect();
        if skill == "Fletching" && words.len() == 2 && words[1] == piece && !matches!(words[0], "Headless" | "Short" | "Long") {
            tiers.insert(words[0].to_string());
        }
    }
    let mut tiers: Vec<String> = tiers.into_iter().collect();
    tiers.sort_by_key(|t| (guess(table, t, 99), t.clone()));
    tiers
}

/// Order of a bow among the known tiers; another bow (from elsewhere) ranks high and stays on, no bow at
/// all ranks low and is replaced.
pub fn bow_rank(name: &str, tiers: &[String]) -> f64 {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() == 2
        && words[1] == "Bow"
        && let Some(i) = tiers.iter().position(|t| t == words[0])
    {
        return i as f64;
    }
    // A bow word ("Longbow", "Crossbow"), not "bow" anywhere: the Rainbow Staff ranked as the best bow and the
    // Ranged step was skipped for a staff on the Ranged loadout.
    let bow = words.iter().any(|w| {
        let w = w.to_lowercase();
        w.ends_with("bow") && w != "rainbow" && w != "elbow"
    });
    if bow { 1000.0 } else { -1.0 }
}

/// Ranged armour to sell: per piece, every lower tier once a better wearable tier has a stack in the bank, and
/// the spares of that best tier above one (one stays for an upgrade). `pieces[piece]` holds (tier, count in the
/// bank, wearable) best tier last. Returns (item, how many).
pub fn ranged_downgrades(pieces: &BTreeMap<String, Vec<(String, i64, bool)>>) -> Vec<(String, i64)> {
    let mut out = Vec::new();
    for (piece, tiers) in pieces {
        let Some(best) = tiers.iter().rposition(|(_, n, ok)| *n > 0 && *ok) else { continue };
        for (i, (tier, n, _)) in tiers.iter().enumerate() {
            if i < best && *n > 0 {
                out.push((format!("{tier} {piece}"), *n));
            }
        }
        let (tier, n, _) = &tiers[best];
        if *n > 1 {
            out.push((format!("{tier} {piece}"), n - 1));
        }
    }
    out
}

/// Arrows for `seconds` of shooting (951 an hour at a 3 s bow, arrows picked up again left out), at most an hour's.
pub fn arrows_for(seconds: f64) -> i64 {
    (seconds.clamp(0.0, 3600.0) / 3600.0 * 1000.0).ceil() as i64
}

/// What the Ranged part keeps between runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AmmoState {
    /// Arrows -> when the whole stack went on. Equipped arrows leave no count in the bank (a placeholder), so
    /// an empty stack after that is not a reason to make more: the next stack that comes in goes on too.
    #[serde(default)]
    pub on: BTreeMap<String, f64>,
}

/// In memory: the last arrow check.
#[derive(Debug, Default)]
pub struct RangedRun {
    pub ammo_at: f64,
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// Is `tier piece` wearable? The level comes from its recipe (`gear_level`), else from `table`.
    fn ranged_allows(&mut self, tier: &str, piece: &str, table: &[(&str, u32)]) -> Result<bool> {
        let name = format!("{tier} {piece}");
        let mut need = self.rs.gear_req.get(&name).copied();
        if need.is_none() && self.rs.recipe_index.items.contains_key(&name) {
            need = Some(self.gear_level(tier, piece)?);
        }
        let need = need.filter(|n| *n < 99).unwrap_or_else(|| guess(table, tier, 99));
        let stat = self.rs.gear_req_skill.get(&name).cloned().unwrap_or_else(|| "Ranged".into());
        Ok(need <= self.levels.get(&stat).copied().unwrap_or(1))
    }

    /// The best arrows the Ranged level allows, among those the recipe index knows.
    pub(crate) fn best_arrows(&mut self) -> Result<Option<String>> {
        let mut best = None;
        for tier in fletching_tiers(&self.rs.recipe_index.items, "Arrows", ARROW_GUESS) {
            if self.ranged_allows(&tier, "Arrows", ARROW_GUESS)? {
                best = Some(format!("{tier} Arrows"));
            }
        }
        Ok(best)
    }

    /// Ranged loadout (selected): keep arrows on. The bank's stack goes on with All; with too few, more are
    /// made first (`ammo.arrows`, "best" by default, up to `ammo.goal`). At most every 30 min unless `force`.
    /// False when there are no arrows to put on: a bow without arrows does no damage.
    pub(crate) fn ensure_ammo(&mut self, force: bool) -> Result<bool> {
        let t = now();
        if !force && t - self.ranged.ammo_at < 1800.0 {
            return Ok(true);
        }
        self.ranged.ammo_at = t;
        let mut name = self.cfg.rest.get("ammo").and_then(|a| a.get("arrows")).and_then(|v| v.as_str()).unwrap_or("best").to_string();
        if name == "best" {
            name = self.best_arrows()?.unwrap_or_else(|| "Stone Arrows".into());
        }
        let (goal, min) = (self.sub_num("ammo", "goal", 200.0) as i64, self.sub_num("ammo", "min", 50.0) as i64);
        // Enough for the rest of the turn: a bow shoots about 950 arrows an hour, so a minimum of 300 is gone after
        // 19 of 30 minutes. With ten minutes left it is too much: making 600 more took eight of them.
        let left = if self.duration > 0.0 { self.started_at + self.duration - t } else { 1800.0 };
        let turn = arrows_for(left);
        let (goal, min) = (goal.max(turn), if self.duration > 0.0 { turn.max(50) } else { min.max(turn) });
        // The quiver of the selected loadout, from the save: with enough on, nothing is made or equipped. Every
        // Ranged turn made ~500 arrows (8 minutes) while 597 sat in the quiver, unseen.
        self.read_save(30.0);
        let worn = self.save.as_ref().and_then(|s| s.equipped().ok()).and_then(|e| e.into_iter().find(|(slot, _, _)| slot == "Ammo"));
        if let Some((_, item, n)) = &worn
            && melvor_save::display_name(item).eq_ignore_ascii_case(&name)
            && *n as i64 >= min
        {
            info!("ranged: {n} {name} in the quiver");
            return Ok(true);
        }
        let mut have = self.stock_count(&name);
        // Also with a stack put on before: it runs out unseen (the quiver stood empty for two Ranged turns while
        // the bank's 0 was taken for "all of it is worn"). Arrows made on top join the worn stack.
        if let Some(n) = have
            && n < min
            && self.make_item(&name, goal, 0, "for the Ranged loadout")?
        {
            self.read_save(0.0);
            have = self.stock_count(&name).or(Some(n + goal));
        }
        // None made, but the quiver still holds some of the right ones: shoot those, do not swap them for a lower tier.
        if have == Some(0)
            && let Some((_, item, n)) = &worn
            && melvor_save::display_name(item).eq_ignore_ascii_case(&name)
            && *n >= 50
        {
            info!("ranged: no more {name} made, {n} in the quiver");
            return Ok(true);
        }
        if have == Some(0) {
            // None made: a lower tier the level allows, if the bank holds some.
            let mut other = None;
            for tier in fletching_tiers(&self.rs.recipe_index.items, "Arrows", ARROW_GUESS).into_iter().rev() {
                let alt = format!("{tier} Arrows");
                if alt != name && self.ranged_allows(&tier, "Arrows", ARROW_GUESS)? && self.stock_count(&alt).unwrap_or(0) > 0 {
                    other = Some(alt);
                    break;
                }
            }
            match other {
                Some(alt) => name = alt,
                None => {
                    warn!("ranged: no {name} in the bank and none made - no arrows to put on");
                    return Ok(false);
                }
            }
        }
        // The quiver's arrows go back to the bank when others go on: they are no loot.
        let worn = self.save.as_ref().and_then(|s| s.equipped().ok()).unwrap_or_default();
        for (slot, item, _) in worn {
            if slot == "Ammo" {
                self.g.bank.moved.push(melvor_save::display_name(&item));
            }
        }
        if self.g.equip_ammo(&name)? && !self.g.dry_run {
            self.rs.ammo.on.insert(name.clone(), now());
            self.save_state();
            self.event("gear", &format!("{name} put on the Ranged loadout (whole stack)"));
            return Ok(true);
        }
        // Nothing went on: only a quiver that still holds arrows may fight. Ten Ranged turns shot nothing
        // while this went on as if the arrows were worn.
        self.read_save(0.0);
        let left = self.save.as_ref().and_then(|s| s.equipped().ok());
        let left = left.map(|e| e.into_iter().find(|(slot, _, _)| slot == "Ammo").map_or(0, |(_, _, n)| n));
        if left == Some(0) && !self.g.dry_run {
            warn!("ranged: {name} not put on and the quiver is empty");
            self.ranged.ammo_at = 0.0;
            return Ok(false);
        }
        Ok(true)
    }

    /// Ranged loadout (selected): the best bow the Ranged level allows; made in Fletching when missing. A bow from
    /// elsewhere (not a normal Fletching tier) is left on.
    pub(crate) fn check_bow(&mut self, changed: &mut Vec<String>) -> Result<()> {
        let tiers = fletching_tiers(&self.rs.recipe_index.items, "Bow", BOW_GUESS);
        let mut wearable = Vec::new();
        for t in &tiers {
            if self.ranged_allows(t, "Bow", BOW_GUESS)? {
                wearable.push(t.clone());
            }
        }
        info!("ranged: bows {tiers:?}, wearable {wearable:?}");
        let worn_now = self.worn_items();
        for tier in wearable.iter().rev() {
            let name = format!("{tier} Bow");
            let rank = bow_rank(&name, &tiers);
            let keep = |worn: &str| bow_rank(worn, &tiers) >= rank;
            if let Some(w) = worn_now.iter().find(|w| bow_rank(w, &tiers) >= rank && w.to_lowercase().ends_with("bow")) {
                info!("ranged: {w} is worn (save)");
                return Ok(());
            }
            if !self.g.open_bank()? {
                return Ok(());
            }
            let info = self.g.gear_panel(&name)?;
            self.g.clear_bank_search()?;
            if info.as_ref().is_some_and(|i| i.worn) {
                info!("ranged: {name} is worn");
                return Ok(());
            }
            if let Some(i) = info.filter(|i| i.stack > 0) {
                if self.g.equip_gear(&name, Some(&keep))? {
                    changed.push(format!("put on {name} (Ranged)"));
                } else {
                    let holds = if i.replaces.is_empty() { "?" } else { i.replaces.as_str() };
                    info!("ranged: {name} in the bank but not put on (slot holds: {holds})");
                }
                return Ok(());
            }
            if self.make_item(&name, 1, 0, "for the Ranged set")? {
                if self.g.equip_gear(&name, Some(&keep))? {
                    changed.push(format!("fletched and put on {name} (Ranged)"));
                }
                return Ok(());
            }
        }
        Ok(())
    }

    /// Ranged loadout (selected): per piece the best leather tier the levels allow, crafted through the recipe
    /// chain when missing (hides -> Leather -> the piece).
    /// Sell Ranged armour below the best tier there is a stack of (`ranged_downgrades`); the counts come from the
    /// save. Leather Cowls stayed in the bank next to six Hard Leather Cowls.
    pub(crate) fn sell_old_ranged_gear(&mut self) -> Result<()> {
        let tiers = ranged_tiers(&self.rs.recipe_index.items);
        self.read_save(30.0);
        let mut pieces: BTreeMap<String, Vec<(String, i64, bool)>> = BTreeMap::new();
        for piece in RANGED_PIECES {
            for tier in &tiers {
                let name = format!("{tier} {piece}");
                if !self.rs.recipe_index.items.contains_key(&name) {
                    continue;
                }
                let n = self.save.as_ref().and_then(|s| s.bank_count(&name).ok()).unwrap_or(0);
                let need = self.gear_level(tier, piece)?;
                let stat = self.rs.gear_req_skill.get(&name).cloned().unwrap_or_else(|| "Ranged".into());
                let ok = need <= self.levels.get(&stat).copied().unwrap_or(1);
                pieces.entry(piece.to_string()).or_default().push((tier.clone(), n, ok));
            }
        }
        for (name, n) in ranged_downgrades(&pieces) {
            info!("ranged: selling {n} {name} (a better piece is in the bank)");
            self.sell_one(&name, " (old gear)", &mut |have, _, worn| if worn { 0 } else { have.min(n) })?;
        }
        Ok(())
    }

    /// Display names of what the selected loadout wears, from the save (empty when it cannot be read). A worn
    /// piece leaves no bank stack: the check took a worn Studded Leather Cowl, Chaps and Maple Bow for missing
    /// and crafted spares of all three.
    pub(crate) fn worn_items(&mut self) -> Vec<String> {
        self.read_save(30.0);
        self.save
            .as_ref()
            .and_then(|s| s.equipped().ok())
            .map(|e| e.into_iter().map(|(_, item, _)| melvor_save::display_name(&item)).collect())
            .unwrap_or_default()
    }

    pub(crate) fn check_ranged_armour(&mut self, changed: &mut Vec<String>) -> Result<()> {
        let worn = self.worn_items();
        let tiers = ranged_tiers(&self.rs.recipe_index.items);
        for piece in RANGED_PIECES {
            let mut wearable = Vec::new();
            for tier in &tiers {
                let name = format!("{tier} {piece}");
                if !self.rs.recipe_index.items.contains_key(&name) {
                    continue;
                }
                let need = self.gear_level(tier, piece)?;
                let stat = self.rs.gear_req_skill.get(&name).cloned().unwrap_or_else(|| "Ranged".into());
                if need <= self.levels.get(&stat).copied().unwrap_or(1) {
                    wearable.push(tier.clone());
                }
            }
            info!("ranged: {piece}: wearable {wearable:?}");
            for tier in wearable.iter().rev() {
                // best wearable first
                let name = format!("{tier} {piece}");
                if worn.iter().any(|w| is_piece_or_upgrade(w, &name)) {
                    info!("ranged: {name} is worn (save)");
                    break;
                }
                // An upgraded piece in the bank goes on first. The save names it "Chainmail Cowl U"; the bank search
                // for the plain name selected the (u) placeholder, read 0 pieces, and a new Chainmail Cowl was
                // crafted on every check (six were in the bank).
                let upgraded = format!("{name} (u)");
                if self.bank_stacks().is_some_and(|b| b.iter().any(|(n, q)| *q > 0 && is_upgrade(n, &name))) {
                    if !self.g.open_bank()? {
                        return Ok(());
                    }
                    if self.g.equip_gear(&upgraded, None)? {
                        changed.push(format!("put on {upgraded} (Ranged)"));
                    } else {
                        info!("ranged: {upgraded} in the bank (save) but not put on");
                    }
                    break;
                }
                if !self.g.open_bank()? {
                    return Ok(());
                }
                let info = self.g.gear_panel(&name)?;
                self.g.clear_bank_search()?;
                if let Some(i) = &info
                    && let Some((stat, level)) = &i.need
                    && *level > self.levels.get(stat).copied().unwrap_or(0)
                {
                    info!("ranged: {name} needs a higher level (its panel says so)");
                    continue;
                }
                if info.as_ref().is_some_and(|i| i.worn) {
                    info!("ranged: {name} is worn");
                    break;
                }
                if info.is_none() {
                    info!("ranged: no {name} in the bank");
                }
                if let Some(i) = info.filter(|i| i.stack > 0) {
                    if i.can_equip() && self.g.equip_gear(&name, None)? {
                        changed.push(format!("put on {name} (Ranged)"));
                    } else {
                        // In the bank but not put on: making another changes nothing (five Leather pieces were
                        // crafted on every check while 72 Leather Cowls sat in the bank). Say why, and stop.
                        let holds = if i.replaces.is_empty() { "?" } else { i.replaces.as_str() };
                        info!("armour: {name} in the bank ({}) but not put on (Equip line: {}, slot holds: {holds})", i.stack, i.can_equip());
                    }
                    break;
                }
                let banked = self.bank_stacks().and_then(|b| b.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)).map(|(_, q)| *q)).unwrap_or(0);
                if banked > 0 {
                    info!("ranged: the save has {banked} {name} in the bank but the panel did not - not making another");
                    break;
                }
                if self.make_item(&name, 1, 0, "for the Ranged set")? {
                    if self.g.equip_gear(&name, None)? {
                        changed.push(format!("crafted and put on {name} (Ranged)"));
                    }
                    break;
                }
            }
        }
        Ok(())
    }
}

/// "Chainmail Cowl U" (the save) or "Chainmail Cowl (u)" (the bank) for "Chainmail Cowl".
fn is_upgrade(item: &str, name: &str) -> bool {
    let item = item.trim().to_lowercase();
    let name = name.to_lowercase();
    item == format!("{name} u") || item == format!("{name} (u)")
}

fn is_piece_or_upgrade(item: &str, name: &str) -> bool {
    item.trim().eq_ignore_ascii_case(name) || is_upgrade(item, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_last_the_turn() {
        assert_eq!(arrows_for(1800.0), 500);
        assert_eq!(arrows_for(-5.0), 0);
        assert_eq!(arrows_for(1e9), 1000);
    }

    #[test]
    fn upgraded_pieces_count_as_the_piece() {
        assert!(is_piece_or_upgrade("Chainmail Cowl U", "Chainmail Cowl"));
        assert!(is_piece_or_upgrade("Chainmail Cowl (u)", "Chainmail Cowl"));
        assert!(is_piece_or_upgrade("Chainmail Cowl", "Chainmail Cowl"));
        assert!(!is_piece_or_upgrade("Chainmail Chaps U", "Chainmail Cowl"));
        assert!(!is_upgrade("Chainmail Cowl", "Chainmail Cowl"));
    }

    fn index(names: &[(&str, &str)]) -> BTreeMap<String, (String, String)> {
        names.iter().map(|(n, s)| (n.to_string(), (s.to_string(), "x".into()))).collect()
    }

    #[test]
    fn tiers_from_the_index() {
        let items = index(&[
            ("Hard Leather Body", "Crafting"),
            ("Leather Cowl", "Crafting"),
            ("Leather Boots", "Crafting"),
            ("Studded Leather Chaps", "Beastcrafting"),
            ("Iron Boots", "Smithing"),
            ("Willow Bow", "Fletching"),
            ("Normal Bow", "Fletching"),
            ("Oak Crossbow", "Fletching"),
            ("Headless Arrows", "Fletching"),
            ("Iron Arrows", "Fletching"),
            ("Stone Arrows", "Fletching"),
        ]);
        assert_eq!(ranged_tiers(&items), ["Leather", "Hard Leather", "Studded Leather"]);
        assert_eq!(fletching_tiers(&items, "Bow", BOW_GUESS), ["Normal", "Willow"]);
        assert_eq!(fletching_tiers(&items, "Arrows", ARROW_GUESS), ["Stone", "Iron"]);
    }

    #[test]
    fn bows_rank_by_tier() {
        let tiers = vec!["Normal".to_string(), "Oak".to_string()];
        assert!(bow_rank("Oak Bow", &tiers) > bow_rank("Normal Bow", &tiers));
        assert_eq!(bow_rank("Shortbow of the Sun", &tiers), 1000.0);
        assert_eq!(bow_rank("Bronze Dagger", &tiers), -1.0);
    }

    #[test]
    fn a_rainbow_staff_is_no_bow() {
        let tiers = vec!["Normal".to_string(), "Oak".to_string(), "Willow".to_string()];
        assert_eq!(bow_rank("Willow Bow", &tiers), 2.0);
        assert!(bow_rank("Rainbow Staff", &tiers) < 0.0);
        assert_eq!(bow_rank("Magic Longbow", &tiers), 1000.0);
    }

    #[test]
    fn leather_downgrades() {
        let mut pieces = BTreeMap::new();
        pieces.insert("Cowl".to_string(), vec![("Leather".to_string(), 4, true), ("Hard Leather".to_string(), 6, true), ("Studded Leather".to_string(), 0, false)]);
        pieces.insert("Body".to_string(), vec![("Leather".to_string(), 2, true), ("Hard Leather".to_string(), 0, true)]);
        pieces.insert("Boots".to_string(), vec![("Leather".to_string(), 1, true), ("Hard Leather".to_string(), 3, false)]);
        let sell = ranged_downgrades(&pieces);
        assert!(sell.contains(&("Leather Cowl".to_string(), 4)));
        assert!(sell.contains(&("Hard Leather Cowl".to_string(), 5)));
        assert!(sell.contains(&("Leather Body".to_string(), 1)));
        // Hard Leather Boots cannot be worn yet: the Leather pair stays.
        assert!(!sell.iter().any(|(n, _)| n.contains("Boots")));
    }
}

