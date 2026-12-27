//! The armour and weapon check, ported from `Bot` in `bot/main.py`: `check_armour`, `_check_melee_armour`,
//! `combat_styles`, `tier_bar`, `bar_reserved`, `gear_rank`, `upgrade_gear`, `gear_level`, `weapon_type` and
//! `sell_old_gear`. The bank and Smithing parts are `Game::gear_panel`, `equip_gear`, `smith_one` and
//! `upgrade_item`.
//!
//! Per piece (Helmet, Platebody, Platelegs, Gloves, Boots, the weapon and with a one-handed weapon a Shield)
//! the best normal tier the level allows is worn: the upgraded (u) piece first, else the normal one from the
//! bank, else one is made through the recipe chain. A better piece in the slot is never replaced, lower tiers
//! are sold, and within `armour.ahead_levels` of the next tier its piece is smithed ahead. One check is about
//! three minutes of bank work: it runs when Defence or Attack reaches a new tier (or will within
//! `ahead_levels`), or every `armour.every_hours`, in the errand round, never during Thieving or Combat.
//!
//! With a Ranged Combat step the Ranged loadout gets the leather set and the bow (`ranged.rs`).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use melvor_game::bank::{read_gear_panel, upgraded};
use melvor_game::{GearPanel, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::info;

use crate::{Bot, now};

/// The normal metal tiers and the level each needs (Defence for armour, Attack for weapons). Levels beyond
/// Iron were guesses; the Smithing recipe's own requirement replaces them once read (`gear_level`).
pub const ARMOUR_TIERS: &[(&str, u32)] =
    &[("Stone", 1), ("Copper", 10), ("Iron", 20), ("Steel", 30), ("Mithril", 40), ("Adamant", 50), ("Rune", 60), ("Dragon", 70)];
pub const ARMOUR_PIECES: &[&str] = &["Helmet", "Platebody", "Platelegs", "Gloves", "Boots"];
/// Smithing's melee weapons.
pub const WEAPON_TYPES: &[&str] = &["2H Sword", "Scimitar", "Sword", "Mallet", "Dagger"];
/// Ranged armour levels until the recipe is read (only for `gear_level`'s guess).
pub(crate) const RANGED_GUESS: &[(&str, u32)] = &[("Leather", 1), ("Hard Leather", 10), ("Studded Leather", 20)];

/// The normal weapon worn, found once in the bank (`weapon` in the Python state file).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Weapon {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub t: f64,
}

/// The levels of the last armour check (`armour_checked` in the Python state file).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArmourChecked {
    #[serde(default, rename = "Defence")]
    pub defence: Option<u32>,
    #[serde(default, rename = "Attack")]
    pub attack: Option<u32>,
    #[serde(default)]
    pub t: f64,
}

/// What the armour errand keeps in memory.
#[derive(Debug, Default)]
pub struct ArmourRun {
    pub errand_at: f64,
}

fn tier_level(tier: &str) -> Option<u32> {
    ARMOUR_TIERS.iter().find(|(t, _)| *t == tier).map(|(_, l)| *l)
}

/// The bar a tier is smithed from.
pub fn tier_bar(tier: &str) -> String {
    match tier {
        "Adamant" => "Adamantite Bar".into(),
        "Rune" => "Runite Bar".into(),
        _ => format!("{tier} Bar"),
    }
}

/// Which combat styles the rotation fights with: gear is only made and put on for those. An enabled Combat
/// step is melee unless it names another loadout ("loadout": "Ranged" / "Magic", or the target).
pub fn combat_styles(rotation: &[Step]) -> BTreeSet<&'static str> {
    rotation.iter().filter(|a| a.skill == "Combat" && a.is_enabled()).map(crate::combat::step_style).collect()
}

/// Is the bar of this tier what a rotation step gathers ("Smithing: Mithril Bar", or an "until" step on it)?
/// Then gear smithing leaves those bars alone: a "Mithril stock" rotation saw its bars become a Mithril
/// Platebody.
pub fn bar_reserved(rotation: &[Step], tier: &str) -> bool {
    let bar = tier_bar(tier);
    // A step that mines its own ore keeps a stock to use: what gear takes is made again next round.
    rotation.iter().filter(|a| a.is_enabled() && !crate::feeds::mines(a)).any(|a| {
        let named = a.rest.get("item").and_then(Value::as_str).or(a.target.as_deref()).unwrap_or("");
        similar(named, &bar) >= 0.9
    })
}

/// Order of a piece among the normal tiers: Stone 0, Copper 1 ... an upgraded (u) piece half a step above its
/// tier; unknown gear ranks high (it came from elsewhere and is left alone).
pub fn gear_rank(name: &str) -> f64 {
    let first = name.split_whitespace().next().unwrap_or("");
    let rank = ARMOUR_TIERS.iter().position(|(t, _)| *t == first).unwrap_or(ARMOUR_TIERS.len());
    rank as f64 + if upgraded(name) { 0.5 } else { 0.0 }
}

/// Tiers reached at a level (Stone 1, Copper 10 ...): a new one triggers the armour check.
pub fn tiers_reached(level: Option<u32>) -> usize {
    ARMOUR_TIERS.iter().filter(|(_, l)| *l <= level.unwrap_or(0)).count()
}

/// Is an armour check due? When Defence or Attack reaches a new tier, or will within `ahead` levels (then the
/// next pieces are smithed ahead), or `every_hours` after the last check.
pub fn armour_due(defence: Option<u32>, attack: Option<u32>, last: Option<&ArmourChecked>, ahead: u32, every_hours: f64, t: f64) -> bool {
    let soon = |l: Option<u32>| Some(l.unwrap_or(0) + ahead);
    let (ld, la) = last.map_or((None, None), |c| (c.defence, c.attack));
    let now_t = [tiers_reached(defence), tiers_reached(attack), tiers_reached(soon(defence)), tiers_reached(soon(attack))];
    let old_t = [tiers_reached(ld), tiers_reached(la), tiers_reached(soon(ld)), tiers_reached(soon(la))];
    now_t != old_t || t - last.map_or(0.0, |c| c.t) >= every_hours * 3600.0
}

/// A bank title without trailing icon scraps ("Stone Mallet e"); "2H" stays.
pub fn strip_icon_scraps(title: &str) -> String {
    let mut words: Vec<&str> = title.split_whitespace().collect();
    while words.last().is_some_and(|w| w.chars().count() <= 2 && *w != "2H") {
        words.pop();
    }
    words.join(" ")
}

/// A gear name as a key: "Mithril Boots (u)" on the bank page is "Mithril Boots U" in the save.
fn gear_key(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()
}

/// The normal gear pieces in `names`, per allowed tier.
pub fn owned_kinds(allowed: &[&str], names: &[String]) -> BTreeMap<String, BTreeSet<String>> {
    let mut owned: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for tier in allowed {
        for kind in names.iter().filter_map(|n| gear_kind(n, tier)) {
            owned.entry(tier.to_string()).or_default().insert(kind);
        }
    }
    owned
}

/// The kind of a normal gear piece of `tier` ("Iron Scimitar" -> "Scimitar"), or None for anything else.
pub fn gear_kind(name: &str, tier: &str) -> Option<String> {
    let kind = name.strip_prefix(tier)?.strip_prefix(' ')?;
    let known = ARMOUR_PIECES.iter().chain(WEAPON_TYPES).chain(&["Shield", "Defender"]).any(|k| *k == kind);
    known.then(|| kind.to_string())
}

/// Tier and kind of a normal piece by its name in the save ("Mithril Boots U" is Mithril, Boots); None for gear
/// from elsewhere.
pub fn normal_gear(name: &str) -> Option<(&'static str, String)> {
    let base = name.strip_suffix(" U").or_else(|| name.strip_suffix(" (u)")).unwrap_or(name);
    ARMOUR_TIERS.iter().find_map(|(tier, _)| gear_kind(base, tier).map(|kind| (*tier, kind)))
}

/// Old gear to sell: a piece of a tier below the best allowed, only when a better tier holds a piece of the same
/// kind. Being allowed to wear Steel sold the Iron Boots while no Steel Boots existed.
pub fn old_gear_to_sell(allowed: &[&str], owned: &BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
    let mut out = Vec::new();
    for (i, tier) in allowed.iter().enumerate().take(allowed.len().saturating_sub(1)) {
        let better: BTreeSet<&String> = allowed[i + 1..].iter().filter_map(|t| owned.get(*t)).flatten().collect();
        if let Some(have) = owned.get(*tier) {
            out.extend(have.iter().filter(|k| better.contains(k)).map(|k| format!("{tier} {k}")));
        }
    }
    out
}

/// The tiers to sell below the worn one of a piece. A worn piece that is not a normal tier (a Slayer helmet,
/// gear from elsewhere) sells nothing: Python then sold every normal tier of that piece, better ones smithed
/// ahead included.
pub fn tiers_below(worn_tier: &str) -> Vec<&'static str> {
    match ARMOUR_TIERS.iter().position(|(t, _)| *t == worn_tier) {
        Some(i) => ARMOUR_TIERS[..i].iter().map(|(t, _)| *t).collect(),
        None => Vec::new(),
    }
}

impl<S: FrameSource + InputTarget> Bot<S> {
    fn armour_flag(&self, key: &str, default: bool) -> bool {
        self.cfg.rest.get("armour").and_then(|a| a.get(key)).and_then(Value::as_bool).unwrap_or(default)
    }

    /// The errand round's armour part: when a new tier is reached (or near) or every `armour.every_hours`.
    pub(crate) fn armour_errand(&mut self) -> Result<()> {
        let t = now();
        if self.errands_must_wait() || !self.armour_flag("enabled", true) {
            return Ok(());
        }
        if t - self.armour.errand_at < self.num("errand_minutes", 10.0) * 60.0 {
            return Ok(());
        }
        self.armour.errand_at = t;
        if combat_styles(&self.cfg.rotation).is_empty() {
            return Ok(());
        }
        let (defence, attack) = (self.levels.get("Defence").copied(), self.levels.get("Attack").copied());
        let ahead = self.sub_num("armour", "ahead_levels", 3.0).max(0.0) as u32;
        let every = self.sub_num("armour", "every_hours", 6.0);
        if armour_due(defence, attack, self.rs.armour_checked.as_ref(), ahead, every, t) {
            self.check_armour()?;
        }
        Ok(())
    }

    /// Wear the best normal armour the levels allow; smith a missing piece; sell older sets. Pieces of a
    /// better set that cannot be worn yet stay in the bank; gear with bonuses from elsewhere is never sold.
    pub fn check_armour(&mut self) -> Result<()> {
        let Some(defence) = self.levels.get("Defence").copied() else { return Ok(()) };
        let mut changed = Vec::new();
        // "Equip To" puts a piece on the loadout selected on the Combat page: Steel went onto the Ranged set
        // that way, where it throws the ranged bonuses away. Metal armour only goes on with the Melee loadout
        // selected, and the user's choice is put back afterwards, also after an error.
        let before = if self.g.open_combat()? { self.g.loadout()? } else { None };
        let styles = combat_styles(&self.cfg.rotation);
        let result = (|| -> Result<()> {
            if !styles.contains("Melee") {
                info!("armour: no melee Combat step in the rotation - metal armour left alone");
            } else if before.as_deref().is_none_or(|b| similar(b, "Melee") >= 0.9) || self.g.set_loadout("Melee")? {
                self.check_melee_armour(defence, &mut changed)?;
            } else {
                info!("armour: the Melee loadout could not be selected - metal armour left alone");
            }
            if styles.contains("Ranged")
                && self.armour_flag("ranged", true)
                && before.is_some()
                && self.g.open_combat()?
                && self.g.set_loadout("Ranged")?
            {
                self.await_loadout_save(); // what the Ranged loadout wears comes from the save
                self.check_ranged_armour(&mut changed)?;
                self.check_bow(&mut changed)?;
                self.rs.magic_weapons.remove("Ranged"); // the bow is back on
            }
            Ok(())
        })();
        let restore = (|| -> Result<()> {
            if let Some(b) = &before
                && self.g.open_combat()?
                && similar(&self.g.loadout()?.unwrap_or_default(), b) < 0.9
            {
                self.g.set_loadout(b)?;
            }
            Ok(())
        })();
        result?;
        restore?;
        if self.armour_flag("sell_old", true) {
            self.sell_old_gear()?;
            if combat_styles(&self.cfg.rotation).contains("Ranged") {
                self.sell_old_ranged_gear()?;
            }
        }
        if !self.g.dry_run {
            // A dry run sold and smithed nothing: it is not a check.
            self.rs.armour_checked = Some(ArmourChecked { defence: Some(defence), attack: self.levels.get("Attack").copied(), t: now() });
            self.save_state();
        }
        if !changed.is_empty() {
            self.event("gear", &format!("Armour: {}", changed.join(", ")));
        }
        Ok(())
    }

    /// Bank: the panel of `name`, the search cleared after. None when it is not in the bank.
    fn gear_look(&mut self, name: &str) -> Result<Option<GearPanel>> {
        if self.gear_absent(name) {
            return Ok(None);
        }
        let info = self.g.gear_panel(name)?;
        self.g.clear_bank_search()?;
        Ok(info)
    }

    /// Does a save written in the last minutes show no bank slot for this piece? Searching the bank for a piece that
    /// is not there clicks every result twice: an armour check took 16 minutes that way.
    fn gear_absent(&mut self, name: &str) -> bool {
        let Some(stacks) = self.bank_stacks() else { return false };
        let fresh = self.save.as_ref().is_some_and(|s| now() - s.header.written_unix < 120.0);
        let key = gear_key(name);
        fresh && !stacks.iter().any(|(n, _)| gear_key(n) == key)
    }

    fn equip_better(&mut self, name: &str) -> Result<bool> {
        let rank = gear_rank(name);
        let keep = |worn: &str| gear_rank(worn) >= rank;
        self.g.equip_gear(name, Some(&keep))
    }

    /// Smith one piece: through the recipe chain (bars smelted from ore first when short: Mithril and Adamant
    /// gear never came because the bars were never there), else straight from the tier's Gear category.
    fn smith_piece(&mut self, tier: &str, name: &str, why: &str) -> Result<bool> {
        Ok(self.make_item(name, 1, 0, why)? || self.g.smith_one(&format!("{tier} Gear"), name)?)
    }

    /// The normal metal sets on the selected (Melee) loadout: best wearable piece, smithed when missing.
    fn check_melee_armour(&mut self, defence: u32, changed: &mut Vec<String>) -> Result<()> {
        let mut pieces: Vec<(String, &str, u32)> = ARMOUR_PIECES.iter().map(|p| (p.to_string(), "Defence", defence)).collect();
        let weapon = self.weapon_type()?;
        let attack = self.levels.get("Attack").copied();
        if let (Some(w), Some(attack)) = (weapon, attack)
            && self.armour_flag("weapon", true)
        {
            let two_handed = w.contains("2H");
            pieces.push((w, "Attack", attack)); // the weapon follows Attack the same way
            if !two_handed {
                pieces.push(("Shield".into(), "Defence", defence)); // a one-handed weapon leaves the off hand free
            }
        }
        let (smith, sell_old) = (self.armour_flag("smith", true), self.armour_flag("sell_old", true));
        for (piece, stat, level) in pieces {
            let mut best = Vec::new();
            for (tier, _) in ARMOUR_TIERS {
                if (stat == "Defence" || *tier != "Stone") && self.gear_level(tier, &piece)? <= level {
                    best.push(*tier);
                }
            }
            let mut worn_tier: Option<String> = None;
            for tier in best.iter().rev() {
                // best wearable first
                let name = format!("{tier} {piece}");
                let up_name = format!("{name} (u)");
                if !self.g.open_bank()? {
                    return Ok(());
                }
                // The upgraded piece of a tier ("Mithril Boots (u)") beats the normal one: wear it when there is one.
                let up = self.gear_look(&up_name)?;
                if let Some(u) = &up
                    && u.need.as_ref().is_none_or(|n| n.1 <= level)
                {
                    if u.worn {
                        worn_tier = Some(tier.to_string());
                        break;
                    }
                    if u.stack > 0 && u.can_equip() && self.equip_better(&up_name)? {
                        worn_tier = Some(tier.to_string());
                        changed.push(format!("put on {up_name}"));
                        break;
                    }
                }
                let info = self.gear_look(&name)?;
                if info.as_ref().is_some_and(|i| i.need.as_ref().is_some_and(|n| n.1 > level)) {
                    continue; // the guess was too low: this tier needs more
                }
                if let Some(i) = &info
                    && i.worn
                {
                    worn_tier = Some(tier.to_string());
                    if self.upgrade_gear(&name, i)? {
                        changed.push(format!("upgraded {name} and put it on"));
                    }
                    break;
                }
                // Never over a better piece: Steel Boots went on over Mithril Boots (u) at a Defence level the bot
                // thought too low for Mithril.
                let mut worn_now = info.as_ref().or(up.as_ref()).map(|p| p.replaces.clone()).unwrap_or_default();
                if worn_now.is_empty() {
                    // Not in the bank, so no panel to say what the slot holds: a worn piece would be smithed once more.
                    worn_now = self.worn_piece(&piece).unwrap_or_default();
                }
                if !worn_now.is_empty() && gear_rank(&worn_now) >= gear_rank(&name) {
                    info!("armour: {worn_now} stays on (better than or as good as {name})");
                    worn_tier = worn_now.split_whitespace().next().map(String::from);
                    break;
                }
                if let Some(i) = &info
                    && i.stack > 0
                {
                    if i.can_equip() && self.equip_better(&name)? {
                        worn_tier = Some(tier.to_string());
                        changed.push(format!("put on {name}"));
                    } else {
                        let holds = if i.replaces.is_empty() { "?" } else { i.replaces.as_str() };
                        info!("armour: {name} in the bank ({}) but not put on (Equip line: {}, slot holds: {holds})", i.stack, i.can_equip());
                    }
                    break; // making another would not help
                }
                if bar_reserved(&self.cfg.rotation, tier) {
                    info!("armour: {name} not smithed - the rotation stockpiles {}", tier_bar(tier));
                    break;
                }
                if smith && self.smith_piece(tier, &name, "for the armour")? {
                    if self.equip_better(&name)? {
                        worn_tier = Some(tier.to_string());
                        changed.push(format!("smithed and put on {name}"));
                    } else {
                        // Made but not put on: stop here. Going down the tiers smithed Steel, Iron, Copper and
                        // Stone Gloves in a row, none of them put on.
                        info!("armour: {name} made but not put on - stopping for {piece}");
                    }
                    break;
                }
            }
            if let Some(worn) = worn_tier.filter(|_| sell_old) {
                for tier in tiers_below(&worn) {
                    let name = format!("{tier} {piece}");
                    if self.stock_count(&name) == Some(0) || self.gear_absent(&name) {
                        continue;
                    }
                    self.sell_one(&name, " (old armour)", &mut |have, _, _| have)?;
                }
            }
            // Ahead of the next tier: within `ahead_levels` of its level the piece is smithed now, so it is in
            // the bank on the level-up, when the tier check puts it on. Better pieces are never sold as old.
            let ahead = self.sub_num("armour", "ahead_levels", 3.0).max(0.0) as u32;
            if ahead > 0 && smith {
                for (tier, _) in ARMOUR_TIERS {
                    if stat == "Attack" && *tier == "Stone" {
                        continue;
                    }
                    let need = self.gear_level(tier, &piece)?;
                    if !(level < need && need <= level + ahead) {
                        continue;
                    }
                    let name = format!("{tier} {piece}");
                    if bar_reserved(&self.cfg.rotation, tier) {
                        info!("armour: {name} not smithed ahead - the rotation stockpiles {}", tier_bar(tier));
                        break;
                    }
                    if !self.g.open_bank()? {
                        return Ok(());
                    }
                    let info = self.gear_look(&name)?;
                    let up = self.gear_look(&format!("{name} (u)"))?; // an upgraded piece is the same piece, better
                    let owned = [info, up].iter().flatten().any(|i| i.stack > 0 || i.worn);
                    if !owned && self.smith_piece(tier, &name, &format!("ahead of {stat} {need}"))? {
                        changed.push(format!("smithed {name} ahead (worn from {stat} {need})"));
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    /// The normal piece is worn: upgrade one into "<name> (u)" and put that on. The upgrade takes a piece from
    /// the bank (the worn one is not there), so a spare is smithed first; the rest of the cost (5,000 GP, some
    /// bars) the game checks, and a failed try rests a day.
    fn upgrade_gear(&mut self, name: &str, info: &GearPanel) -> Result<bool> {
        if !self.armour_flag("upgrade", true) || now() - self.rs.upgrade_failed.get(name).copied().unwrap_or(0.0) < 86400.0 {
            return Ok(false);
        }
        if !info.upgradable {
            // No Upgrade Item block on its panel: nothing to smith a spare for.
            self.note_upgrade_failed(name);
            return Ok(false);
        }
        if info.stack == 0 {
            let tier = name.split_whitespace().next().unwrap_or("");
            if bar_reserved(&self.cfg.rotation, tier) {
                return Ok(false);
            }
            if !self.smith_piece(tier, name, "to upgrade")? {
                self.note_upgrade_failed(name);
                return Ok(false);
            }
        }
        if let Some(gold) = self.shop.gold
            && gold > 0
            && gold < self.keep_gold()
        {
            return Ok(false);
        }
        let target = format!("{name} (u)");
        if self.g.upgrade_item(name, &target)? && !self.g.dry_run {
            let t = now();
            self.await_loadout_save(); // the save tells whether the upgrade happened
            let written = self.save.as_ref().is_some_and(|s| s.header.written_unix > t);
            if !(written && self.gear_absent(&target)) && self.g.equip_gear(&target, None)? {
                self.event("gear", &format!("Upgraded {name} into {target} and put it on"));
                return Ok(true);
            }
        }
        info!("armour: {name} could not be upgraded now (cost not covered, or no upgrade) - again in a day");
        self.note_upgrade_failed(name);
        Ok(false)
    }

    fn note_upgrade_failed(&mut self, name: &str) {
        self.rs.upgrade_failed.insert(name.to_string(), now());
        self.save_state();
    }

    /// Level needed to wear `tier piece`, read once from its recipe ("Requirements: Defence Level 20") and kept
    /// in `gear_req`. Until then the guess in `ARMOUR_TIERS`: those guesses (Mithril 40, Adamant 50) kept
    /// Mithril and Adamant gear from ever being made at Defence 33. Only a name the recipe index knows exactly
    /// is read: a looser match once stored Iron's level as Rune's ("Rune Platebody": 20).
    pub(crate) fn gear_level(&mut self, tier: &str, piece: &str) -> Result<u32> {
        let name = format!("{tier} {piece}");
        if let Some(&req) = self.rs.gear_req.get(&name) {
            return Ok(req);
        }
        let guess = tier_level(tier).or_else(|| RANGED_GUESS.iter().find(|(t, _)| *t == tier).map(|(_, l)| *l)).unwrap_or(99);
        let Some((skill, category)) = self.rs.recipe_index.items.get(&name).cloned() else { return Ok(guess) };
        if self.g.find_recipe_card(&skill, &category, &name)?.is_some()
            && let Some((stat, level)) = self.g.recipe_requirement()?
        {
            self.rs.gear_req.insert(name.clone(), level);
            self.rs.gear_req_skill.insert(name.clone(), stat.clone());
            self.save_state();
            info!("gear: {name} needs {stat} {level}");
            return Ok(level);
        }
        info!("gear: no level requirement read for {name} - guessing {guess}");
        Ok(guess)
    }

    /// The normal piece of this kind ("Boots", "2H Sword") the selected loadout wears, from the save, named as the bank
    /// does: "Mithril Boots (u)".
    fn worn_piece(&mut self, piece: &str) -> Option<String> {
        self.worn_items().into_iter().find(|n| normal_gear(n).is_some_and(|(_, k)| k == piece)).map(|n| match n.strip_suffix(" U") {
            Some(base) => format!("{base} (u)"),
            None => n,
        })
    }

    /// Tier and type of the normal weapon the selected loadout wears, from the save.
    pub(crate) fn worn_weapon(&mut self) -> Option<(&'static str, String)> {
        self.worn_items().iter().filter_map(|n| normal_gear(n)).find(|(_, k)| WEAPON_TYPES.contains(&k.as_str()))
    }

    /// Type of the normal weapon worn ("2H Sword"): from the save, else found once in the bank and remembered. A
    /// weapon from elsewhere (no normal tier worn) gives None: then the weapon is left alone. The remembered one is
    /// checked first: the user switched from a Copper 2H Sword to an Iron Scimitar with a shield, and a week-old memory
    /// would have swapped it back.
    pub(crate) fn weapon_type(&mut self) -> Result<Option<String>> {
        // A worn weapon does not always leave a 0 stack in the bank: the Mithril 2H Sword left none, so it counted as a
        // weapon from elsewhere and would never have made way for the next tier.
        if let Some((tier, kind)) = self.worn_weapon() {
            if self.rs.weapon.kind.as_deref() != Some(kind.as_str()) || self.rs.weapon.tier.as_deref() != Some(tier) {
                info!("weapon: wearing {tier} {kind}");
            }
            self.rs.weapon = Weapon { kind: Some(kind.clone()), tier: Some(tier.to_string()), t: now() };
            self.save_state();
            return Ok(Some(kind));
        }
        if let (Some(kind), Some(tier)) = (self.rs.weapon.kind.clone(), self.rs.weapon.tier.clone()) {
            if !self.g.open_bank()? {
                return Ok(None);
            }
            if self.gear_look(&format!("{tier} {kind}"))?.is_some_and(|i| i.worn) {
                return Ok(Some(kind));
            }
        }
        let attack = self.levels.get("Attack").copied().unwrap_or(1);
        let tiers: Vec<&str> = ARMOUR_TIERS.iter().filter(|(t, l)| *l <= attack + 10 && *t != "Stone").map(|(t, _)| *t).collect();
        // A worn weapon leaves a 0 stack in the bank: a name the save has no stack for at all was never owned
        // and is not looked up (25 bank searches took six minutes, every armour check).
        let stacks = self.bank_stacks();
        for tier in tiers.iter().rev() {
            for kind in WEAPON_TYPES {
                let name = format!("{tier} {kind}");
                if stacks.as_ref().is_some_and(|st| !st.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name))) {
                    continue;
                }
                if !self.g.open_bank()? {
                    return Ok(None);
                }
                if self.gear_look(&format!("{tier} {kind}"))?.is_some_and(|i| i.worn) {
                    self.rs.weapon = Weapon { kind: Some(kind.to_string()), tier: Some(tier.to_string()), t: now() };
                    info!("weapon: wearing {tier} {kind}");
                    self.save_state();
                    return Ok(Some(kind.to_string()));
                }
            }
        }
        self.rs.weapon = Weapon { kind: None, tier: None, t: now() };
        self.save_state();
        Ok(None)
    }

    /// Normal gear of every kind (weapons, shields, armour) from a tier below the best one both Attack and
    /// Defence allow: Stone now, Copper once Iron can be worn everywhere. A piece only goes when a better piece
    /// of the same kind is there (a stack, or worn); sold pieces stay in the bank as placeholders with 0.
    pub(crate) fn sell_old_gear(&mut self) -> Result<()> {
        let level = self.levels.get("Attack").copied().unwrap_or(0).min(self.levels.get("Defence").copied().unwrap_or(0));
        let allowed: Vec<&str> = ARMOUR_TIERS.iter().filter(|(_, l)| *l <= level).map(|(t, _)| *t).collect();
        if allowed.len() < 2 {
            return Ok(());
        }
        let saved = self.bank_stacks();
        let mut owned: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        if let Some(stacks) = &saved {
            let mut names: Vec<String> = stacks.iter().filter(|(_, n)| *n > 0).map(|(n, _)| n.clone()).collect();
            names.extend(self.worn_items());
            owned = owned_kinds(&allowed, &names);
        }
        // Only without a save: every result of every tier, one by one (a minute and a half).
        for tier in allowed.iter().filter(|_| saved.is_none()) {
            if !self.g.open_bank()? {
                return Ok(());
            }
            let mut found: BTreeSet<String> = BTreeSet::new();
            self.g.bank_matches(tier, |g, title, panel| {
                let name = strip_icon_scraps(title);
                if let Some(kind) = gear_kind(&name, tier) {
                    let px = g.px_fn()?;
                    let p = read_gear_panel(panel, &name, &px);
                    if p.stack > 0 || p.worn {
                        found.insert(kind);
                    }
                }
                Ok(true)
            })?;
            self.g.clear_bank_search()?;
            if !found.is_empty() {
                owned.entry(tier.to_string()).or_default().extend(found);
            }
        }
        if let (Some(tier), Some(kind)) = (self.rs.weapon.tier.clone(), self.rs.weapon.kind.clone()) {
            owned.entry(tier).or_default().insert(kind);
        }
        for name in old_gear_to_sell(&allowed, &owned) {
            if self.gear_absent(&name) {
                continue; // worn, not in the bank
            }
            self.sell_one(&name, " (old gear)", &mut |have, _, _| have)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(json: &str) -> Vec<Step> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn styles_from_the_rotation() {
        let r = steps(
            r#"[{"skill":"Combat"},{"skill":"Combat","loadout":"Ranged"},{"skill":"Combat","target":"magic","enabled":false},{"skill":"Mining"}]"#,
        );
        assert_eq!(combat_styles(&r), ["Melee", "Ranged"].into_iter().collect());
        assert!(combat_styles(&steps(r#"[{"skill":"Mining"}]"#)).is_empty());
    }

    #[test]
    fn bars_and_reserves() {
        assert_eq!(tier_bar("Adamant"), "Adamantite Bar");
        assert_eq!(tier_bar("Rune"), "Runite Bar");
        assert_eq!(tier_bar("Mithril"), "Mithril Bar");
        let r = steps(r#"[{"skill":"Smithing","target":"Mithril Bar"},{"skill":"Mining","target":"x","item":"Iron Bar","enabled":false}]"#);
        assert!(bar_reserved(&r, "Mithril"));
        assert!(!bar_reserved(&r, "Iron")); // switched off
        assert!(!bar_reserved(&r, "Steel"));
        assert!(!bar_reserved(&steps(r#"[{"skill":"Smithing","target":"Steel Bar","until":100,"mine":true}]"#), "Steel"));
    }

    #[test]
    fn gear_names_from_the_save() {
        assert_eq!(gear_key("Mithril Boots (u)"), gear_key("Mithril Boots U"));
        assert_ne!(gear_key("Mithril Boots"), gear_key("Mithril Boots U"));
        let names: Vec<String> = ["Mithril Boots U", "Iron Boots", "Steel 2H Sword", "Iron Bar"].map(String::from).into();
        let owned = owned_kinds(&["Iron", "Steel", "Mithril"], &names);
        assert_eq!(owned.get("Iron").unwrap().iter().collect::<Vec<_>>(), ["Boots"]);
        assert_eq!(owned.get("Steel").unwrap().iter().collect::<Vec<_>>(), ["2H Sword"]);
        assert!(!owned.contains_key("Mithril"));
        assert_eq!(normal_gear("Mithril 2H Sword"), Some(("Mithril", "2H Sword".into())));
        assert_eq!(normal_gear(&melvor_save::display_name("MelvorBase:Mithril2HSword")), Some(("Mithril", "2H Sword".into())));
        assert_eq!(normal_gear("Rune Helmet U"), Some(("Rune", "Helmet".into())));
        assert_eq!(normal_gear("Rune Helmet (u)"), Some(("Rune", "Helmet".into())));
        assert_eq!(normal_gear("Air Battlestaff"), None);
        assert_eq!(normal_gear("Maple Bow"), None);
    }

    #[test]
    fn ranks() {
        assert_eq!(gear_rank("Stone Helmet"), 0.0);
        assert_eq!(gear_rank("Mithril Boots"), 4.0);
        assert_eq!(gear_rank("Mithril Boots (u)"), 4.5);
        assert_eq!(gear_rank("Slayer Helmet"), 8.0);
        assert!(gear_rank("Steel Boots") < gear_rank("Mithril Boots (u)"));
    }

    #[test]
    fn tier_choice_and_trigger() {
        assert_eq!(tiers_reached(None), 0);
        assert_eq!(tiers_reached(Some(1)), 1);
        assert_eq!(tiers_reached(Some(29)), 3);
        assert_eq!(tiers_reached(Some(30)), 4);
        let last = ArmourChecked { defence: Some(25), attack: Some(22), t: 1000.0 };
        assert!(!armour_due(Some(26), Some(22), Some(&last), 3, 6.0, 2000.0));
        assert!(armour_due(Some(27), Some(22), Some(&last), 3, 6.0, 2000.0)); // Steel within 3 levels
        assert!(armour_due(Some(25), Some(22), Some(&last), 3, 6.0, 1000.0 + 6.0 * 3600.0));
        assert!(armour_due(Some(25), Some(22), None, 3, 6.0, 2000.0)); // never checked
        assert_eq!(tiers_below("Iron"), vec!["Stone", "Copper"]);
        assert!(tiers_below("Slayer").is_empty());
    }

    #[test]
    fn old_gear_needs_a_better_piece() {
        assert_eq!(strip_icon_scraps("Stone Mallet e"), "Stone Mallet");
        assert_eq!(strip_icon_scraps("Copper 2H"), "Copper 2H");
        assert_eq!(gear_kind("Copper 2H Sword", "Copper"), Some("2H Sword".into()));
        assert_eq!(gear_kind("Iron Bar", "Iron"), None);
        assert_eq!(gear_kind("Ironsteel Gear", "Iron"), None);
        let mut owned: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        owned.entry("Stone".into()).or_default().extend(["Boots".to_string(), "Helmet".to_string()]);
        owned.entry("Copper".into()).or_default().extend(["Boots".to_string()]);
        owned.entry("Iron".into()).or_default().extend(["Helmet".to_string(), "Boots".to_string()]);
        let sell = old_gear_to_sell(&["Stone", "Copper", "Iron"], &owned);
        assert_eq!(sell, vec!["Stone Boots", "Stone Helmet", "Copper Boots"]);
        assert!(old_gear_to_sell(&["Stone"], &owned).is_empty());
    }
}
