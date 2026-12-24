//! Magic: which spell to cast and which staff or wand to hold for it. The spells, their rune costs and level,
//! and every staff and wand come from the game's own data (`gamedata`); the runes and weapons owned come from
//! the save's bank. The spell grid on the Combat page follows the book's order, so a spell's place in the
//! standard book is its cell.
//!
//! The game has two loadouts at the start (Melee, Ranged); a third ("Battle Loadout") is a Shop purchase that
//! needs Attack, Ranged and Magic 10. Until a loadout named "Magic" exists, Magic is cast from the Ranged
//! loadout with the staff or wand in place of the bow; the next Ranged turn puts the bow back (`check_bow`).

use std::collections::BTreeMap;

use anyhow::Result;
use tracing::{info, warn};

use melvor_window::{FrameSource, InputTarget};

use crate::gamedata::{MagicWeapon, SpellData};
use crate::{Bot, now};
use melvor_game::text::same_item;

/// What a Magic turn casts.
#[derive(Debug, Clone, PartialEq)]
pub struct MagicPlan {
    pub spell: SpellData,
    /// The spell's cell in the standard book's grid.
    pub index: usize,
    pub weapon: MagicWeapon,
    /// Casts the runes in the bank pay for (i64::MAX when the weapon pays every rune).
    pub casts: i64,
}

/// Runes per cast with this weapon (a wand takes one of its element's rune off).
fn cost_with(spell: &SpellData, weapon: &MagicWeapon) -> Vec<(String, i64)> {
    spell
        .runes
        .iter()
        .map(|(rune, n)| {
            let bonus: i64 = weapon.rune_bonus.iter().filter(|(r, _)| r == rune).map(|(_, b)| *b).sum();
            (rune.clone(), (n + bonus).max(0))
        })
        .collect()
}

fn casts(cost: &[(String, i64)], have: &BTreeMap<String, i64>) -> i64 {
    cost.iter()
        .filter(|(_, n)| *n > 0)
        .map(|(rune, n)| have.get(rune).copied().unwrap_or(0) / n)
        .min()
        .unwrap_or(i64::MAX)
}

/// Changing spell and weapon when the runes run out takes about as long as this many casts.
const SWITCH_CASTS: i64 = 30;

/// The damage of a turn of `want` casts that starts with `first`: its own casts, then the best spell the runes left
/// allow. Out of runes the turn goes on with another spell (`out_of_shots`), so a strong spell need not last: Air
/// Strike won a 28-minute turn from Air Wave with runes for 144 casts at three times the max hit.
fn turn_damage(first: &MagicPlan, all: &[MagicPlan], have: &BTreeMap<String, i64>, want: i64, min_casts: i64) -> f64 {
    let hit = |p: &MagicPlan| p.spell.max_hit.max(1.0);
    let used = first.casts.min(want);
    let mut left = have.clone();
    for (rune, n) in cost_with(&first.spell, &first.weapon) {
        if let Some(h) = left.get_mut(&rune) {
            *h -= n * used;
        }
    }
    // The bot starts again with more than 5 minutes left only, about 100 casts.
    let rest = if want - used > 100 { want - used - SWITCH_CASTS } else { 0 };
    let next = all
        .iter()
        .map(|p| (hit(p), casts(&cost_with(&p.spell, &p.weapon), &left)))
        .filter(|(_, n)| *n >= min_casts)
        .map(|(h, n)| h * n.min(rest) as f64)
        .fold(0.0, f64::max);
    hit(first) * used as f64 + next
}

/// The standard spell the Magic level allows that gives the most damage over a turn of `want_casts`, and the
/// weapon for it: among the owned staves and wands the level allows, the one that saves the most runes, then the
/// highest. Without a turn length the highest spell with runes for `min_casts`.
/// Err says why nothing can be cast.
pub fn plan_magic(
    spells: &[SpellData],
    weapons: &[MagicWeapon],
    level: u32,
    have: &BTreeMap<String, i64>,
    owned: &dyn Fn(&MagicWeapon) -> bool,
    min_casts: i64,
    want_casts: i64,
) -> Result<MagicPlan, String> {
    let usable: Vec<&MagicWeapon> = weapons.iter().filter(|w| w.level > 0 && w.level <= level && owned(w)).collect();
    if usable.is_empty() {
        return Err(format!("no staff or wand for Magic {level} in the bank"));
    }
    let mut best: Option<MagicPlan> = None;
    let mut all: Vec<MagicPlan> = Vec::new();
    let mut most: Option<(i64, String)> = None;
    for (index, spell) in spells.iter().filter(|s| s.book == "StandardSpells").enumerate() {
        if spell.level > level {
            continue;
        }
        // An elemental staff or wand casts its own element only: with the Air Wand on, Water, Earth and Fire
        // Strike stayed grey in the spell grid (2026-12-12).
        let Some(weapon) = usable
            .iter()
            .filter(|w| element_fits(w, spell))
            .max_by_key(|w| (casts(&cost_with(spell, w), have), w.level))
            .copied()
            .cloned()
        else {
            continue;
        };
        let n = casts(&cost_with(spell, &weapon), have);
        if most.as_ref().is_none_or(|(m, _)| n > *m) {
            most = Some((n, spell.name.clone()));
        }
        if n < min_casts {
            continue;
        }
        let plan = MagicPlan { spell: spell.clone(), index, weapon, casts: n };
        all.push(plan.clone());
        let better = best.as_ref().is_none_or(|b| (spell.level, spell.max_hit as i64) > (b.spell.level, b.spell.max_hit as i64));
        if better {
            best = Some(plan);
        }
    }
    if want_casts > 0 {
        let worth = |p: &MagicPlan| (turn_damage(p, &all, have, want_casts, min_casts), p.spell.level);
        best = all.iter().max_by(|a, b| worth(a).partial_cmp(&worth(b)).unwrap_or(std::cmp::Ordering::Equal)).cloned();
    }
    best.ok_or_else(|| match most {
        Some((n, name)) => format!("runes for {n} casts of {name} only (want {min_casts})"),
        None => format!("no spell unlocked at Magic {level}"),
    })
}

/// Can this weapon cast this spell? Elemental staves and wands only cast their own element; any other
/// (Rainbow Staff) casts every one.
pub fn element_fits(w: &MagicWeapon, spell: &SpellData) -> bool {
    const ELEMENTS: [&str; 4] = ["Air", "Water", "Earth", "Fire"];
    !ELEMENTS.contains(&w.element.as_str()) || w.element == spell.element
}

/// Wizard gear pieces and the order they are tried in for a spell of `element`: Adept, then the spell's own
/// element, then Basic. The bank panel's level requirement decides what can go on.
pub const WIZARD_PIECES: [&str; 4] = ["Hat", "Robes", "Bottoms", "Boots"];

pub fn wizard_order(element: &str, piece: &str) -> Vec<String> {
    let mut tiers = vec!["Adept".to_string()];
    if ["Air", "Water", "Earth", "Fire"].contains(&element) {
        tiers.push(element.to_string());
    }
    tiers.push("Basic".into());
    tiers.iter().map(|t| format!("{t} Wizard {piece}")).collect()
}

/// The Equipment slot of a wizard piece, as the save names it.
fn wizard_slot(piece: &str) -> &'static str {
    match piece {
        "Hat" => "Helmet",
        "Robes" => "Torso",
        "Bottoms" => "Legs",
        _ => "Boots",
    }
}

/// How many pieces of `order` rank above what the slot holds (an item id without prefix; None: empty). Anything that is
/// no wizard gear stays on; an upgraded piece ("EarthWizardBootsU") ranks as its own tier.
pub fn worth_trying(order: &[String], worn: Option<&str>) -> usize {
    let Some(worn) = worn else { return order.len() };
    if !worn.contains("Wizard") {
        return 0;
    }
    let id = worn.strip_suffix('U').unwrap_or(worn);
    order.iter().position(|n| n.replace(' ', "") == id).unwrap_or(order.len())
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// What the Magic loadout wears by slot, from a save that shows `weapon` (an id) in hand: that proves it was written
    /// after the loadout and the weapon changed. None when no such save comes within 15 s.
    fn worn_with(&mut self, weapon: &str) -> Option<BTreeMap<String, String>> {
        let until = now() + 15.0;
        loop {
            self.save_read_at = 0.0;
            self.read_save(0.0);
            let worn = self.save.as_ref().and_then(|s| s.equipped().ok()).unwrap_or_default();
            let worn: BTreeMap<String, String> =
                worn.into_iter().map(|(slot, id, _)| (slot, id.rsplit(':').next().unwrap_or_default().to_string())).collect();
            if worn.get("Weapon").is_some_and(|w| w == weapon) {
                return Some(worn);
            }
            if now() > until {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }

    /// The Magic loadout: put on the best wizard gear the bank holds (a stack in the save) and the level allows,
    /// at most every 6 hours per element. A piece the slot already holds that ranks higher in `wizard_order`, or
    /// any other item, stays. What is worn comes from the save: with Adept on everywhere the bank searches for lesser
    /// pieces took two minutes at every change of element. Bank open afterwards; the Combat page is opened again.
    fn check_magic_armour(&mut self, element: &str, weapon: &str) -> Result<()> {
        let t = now();
        if t - self.rs.magic_armour_at.get(element).copied().unwrap_or(0.0) < 6.0 * 3600.0 {
            return Ok(());
        }
        self.rs.magic_armour_at.insert(element.to_string(), t);
        let mut changed = Vec::new();
        let worn = self.worn_with(weapon);
        for piece in WIZARD_PIECES {
            let mut order = wizard_order(element, piece);
            if let Some(worn) = &worn {
                order.truncate(worth_trying(&order, worn.get(wizard_slot(piece)).map(String::as_str)));
            }
            for (rank, name) in order.iter().enumerate() {
                let id = name.replace(' ', "");
                if self.bank_by_id(&id).is_none_or(|n| n <= 0) {
                    continue;
                }
                if !self.g.open_bank()? {
                    return Ok(());
                }
                let info = self.g.gear_panel(name)?;
                self.g.clear_bank_search()?;
                let Some(info) = info.filter(|i| i.stack > 0 || i.worn) else { continue };
                if info.worn {
                    break;
                }
                if let Some((stat, level)) = &info.need
                    && *level > self.levels.get(stat).copied().unwrap_or(0)
                {
                    info!("magic: {name} needs {stat} {level}");
                    continue;
                }
                let better: Vec<String> = order[..rank].to_vec();
                let keep = move |worn: &str| !worn.contains("Wizard") || better.iter().any(|b| same_item(b, worn, 0.9));
                if self.g.equip_gear(name, Some(&keep))? {
                    changed.push(format!("put on {name} (Magic)"));
                }
                break;
            }
        }
        self.save_state();
        if !changed.is_empty() {
            self.event("gear", &changed.join(", "));
        }
        self.g.open_combat()?;
        Ok(())
    }

    /// Pieces of an item in the bank by its game id without prefix ("AirRune"), from the save.
    pub(crate) fn bank_by_id(&mut self, id: &str) -> Option<i64> {
        self.read_save(30.0);
        let save = self.save.as_ref()?;
        save.bank_count(&format!("MelvorBase:{id}")).ok()
    }

    /// Combat page, the loadout for Magic selected (`loadout`): put the staff or wand on and pick the spell.
    /// False with `skip_reason` set when nothing can be cast.
    pub(crate) fn prepare_magic(&mut self, loadout: &str) -> Result<bool> {
        let data = self.thief.game.get();
        if data.spells.is_empty() {
            self.skip_reason = "the game's spell list is still being read".into();
            return Ok(false);
        }
        let level = self.levels.get("Magic").copied().unwrap_or(1);
        let mut have = BTreeMap::new();
        for spell in &data.spells {
            for (rune, _) in &spell.runes {
                if !have.contains_key(rune) {
                    let n = self.bank_by_id(rune).unwrap_or(0);
                    have.insert(rune.clone(), n);
                }
            }
        }
        let worn = self.rs.magic_weapons.get(loadout).cloned();
        let mut in_bank = BTreeMap::new();
        for w in data.magic_weapons.iter().filter(|w| w.level > 0 && w.level <= level) {
            if let Some(n) = self.bank_by_id(&w.id) {
                in_bank.insert(w.name.clone(), n);
            }
        }
        // Only a stack counts, or the staff or wand the bot put on this loadout itself: the save keeps 0 entries
        // for wands that are gone (Water, Fire and Earth Wand were planned one after another, never found). One
        // that could not be put on, or a spell that would not stay selected, is passed over for a day.
        let t = now();
        let failed: Vec<String> =
            self.combat.magic_failed.iter().filter(|(_, at)| t - **at < 86400.0).map(|(n, _)| n.clone()).collect();
        let owned = |w: &MagicWeapon| {
            !failed.contains(&w.name) && (in_bank.get(&w.name).is_some_and(|n| *n > 0) || worn.as_deref() == Some(w.name.as_str()))
        };
        let spells: Vec<SpellData> =
            data.spells.iter().filter(|sp| !failed.contains(&format!("spell:{}", sp.name))).cloned().collect();
        let min_casts = self.sub_num("magic", "min_casts", 50.0) as i64;
        // About one cast per 3 s for what is left of the turn.
        let left = if self.duration > 0.0 { (self.started_at + self.duration - t).clamp(0.0, self.duration) } else { 0.0 };
        let want_casts = (left / 3.0) as i64;
        let plan = match plan_magic(&spells, &data.magic_weapons, level, &have, &owned, min_casts, want_casts) {
            // The grid index counts every standard spell, also the ones passed over.
            Ok(mut p) => {
                if let Some(i) = data.spells.iter().filter(|sp| sp.book == "StandardSpells").position(|sp| sp.name == p.spell.name) {
                    p.index = i;
                }
                p
            }
            Err(why) => {
                self.skip_reason = format!("Magic: {why}");
                return Ok(false);
            }
        };
        let casts = if plan.casts == i64::MAX { "no runes needed".to_string() } else { format!("runes for {} casts", plan.casts) };
        info!("magic: {} with {} on {loadout} ({casts})", plan.spell.name, plan.weapon.name);
        if self.rs.magic_weapons.get(loadout) != Some(&plan.weapon.name) {
            if !self.put_on_magic_weapon(loadout, &plan.weapon.name)? {
                self.combat.magic_failed.insert(plan.weapon.name.clone(), now());
                info!("magic: {} could not be put on - planning without it", plan.weapon.name);
                // The next plan can be what is worn already: it picks its spell on the Combat page, not in the bank.
                self.g.open_combat()?;
                return self.prepare_magic(loadout);
            }
            self.g.open_combat()?;
        }
        if loadout == "Magic" {
            self.check_magic_armour(&plan.spell.element, &plan.weapon.id)?;
        }
        for _ in 0..2 {
            if self.g.select_spell(plan.index, &plan.spell.name)? {
                self.rs.spell_cost = cost_with(&plan.spell, &plan.weapon);
                self.save_state();
                let doing = format!("{} with {}", plan.spell.name, plan.weapon.name);
                if self.combat.magic_doing != doing {
                    self.event("activity", &format!("Magic: casting {doing} ({casts})"));
                    self.combat.magic_doing = doing;
                }
                return Ok(true);
            }
        }
        // Water Strike would not stay selected with the Air Wand on (2026-12-12): take the next best spell.
        // Pass over the weapon first: Air Strike would not stay selected with the Air Battlestaff, the whole spell was
        // passed over and Water Strike with runes for 79 casts left the character idle for 26 minutes, while the Air
        // Battlewand casts Air Strike fine (656 casts, 2026-12-14). The spell goes only when it fails again.
        warn!("magic: {} did not stay selected with {} on {loadout} - planning without it", plan.spell.name, plan.weapon.name);
        let tried = format!("weapon-tried:{}", plan.spell.name);
        if self.combat.magic_failed.get(&tried).is_some_and(|at| now() - *at < 86400.0) {
            self.combat.magic_failed.insert(format!("spell:{}", plan.spell.name), now());
        }
        self.combat.magic_failed.insert(plan.weapon.name.clone(), now());
        self.combat.magic_failed.insert(tried, now());
        self.prepare_magic(loadout)
    }

    /// Put a staff or wand on the selected loadout from the bank, unless the bank says it is worn there.
    fn put_on_magic_weapon(&mut self, loadout: &str, name: &str) -> Result<bool> {
        if !self.g.open_bank()? {
            return Ok(false);
        }
        let info = self.g.gear_panel(name)?;
        self.g.clear_bank_search()?;
        let done = if info.as_ref().is_some_and(|i| i.worn) {
            true
        } else {
            let put = self.g.equip_gear(name, None)?;
            if put {
                self.event("gear", &format!("{name} put on the {loadout} loadout"));
            }
            put
        };
        if done {
            self.rs.magic_weapons.insert(loadout.to_string(), name.to_string());
            self.rs.magic_weapon_at = now();
            self.save_state();
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lesser_wizard_gear_is_not_looked_up() {
        let order = wizard_order("Earth", "Boots"); // Adept, Earth, Basic
        assert_eq!(worth_trying(&order, Some("AdeptWizardBoots")), 0);
        assert_eq!(worth_trying(&order, Some("EarthWizardBootsU")), 1);
        assert_eq!(worth_trying(&order, Some("BasicWizardBoots")), 2);
        assert_eq!(worth_trying(&order, Some("FireWizardBoots")), 3); // another element: any of them
        assert_eq!(worth_trying(&order, None), 3);
        assert_eq!(worth_trying(&order, Some("AdamantBoots")), 0);
    }

    fn spell(name: &str, level: u32, element: &str, runes: &[(&str, i64)], max_hit: f64) -> SpellData {
        SpellData {
            id: name.replace(' ', ""),
            name: name.into(),
            book: "StandardSpells".into(),
            level,
            element: element.into(),
            runes: runes.iter().map(|(r, n)| (r.to_string(), *n)).collect(),
            max_hit,
        }
    }

    fn weapon(name: &str, level: u32, bonus: &[(&str, i64)]) -> MagicWeapon {
        MagicWeapon {
            id: name.replace(' ', ""),
            name: name.into(),
            level,
            element: name.split(' ').next().unwrap_or("").into(),
            two_handed: name.ends_with("Staff"),
            rune_bonus: bonus.iter().map(|(r, n)| (r.to_string(), *n)).collect(),
        }
    }

    fn book() -> Vec<SpellData> {
        vec![
            spell("Air Strike", 1, "Air", &[("AirRune", 2), ("MindRune", 1)], 25.0),
            spell("Water Strike", 5, "Water", &[("WaterRune", 2), ("MindRune", 1)], 25.0),
            spell("Earth Strike", 10, "Earth", &[("EarthRune", 2), ("MindRune", 1)], 25.0),
        ]
    }

    fn runes(list: &[(&str, i64)]) -> BTreeMap<String, i64> {
        list.iter().map(|(r, n)| (r.to_string(), *n)).collect()
    }

    #[test]
    fn the_wand_of_the_spells_element_saves_runes() {
        let weapons = vec![weapon("Air Wand", 1, &[("AirRune", -1)]), weapon("Water Wand", 1, &[("WaterRune", -1)])];
        let have = runes(&[("AirRune", 105), ("MindRune", 2169), ("WaterRune", 175)]);
        let plan = plan_magic(&book(), &weapons, 1, &have, &|_| true, 50, 0).unwrap();
        assert_eq!((plan.spell.name.as_str(), plan.index, plan.weapon.name.as_str(), plan.casts), ("Air Strike", 0, "Air Wand", 105));
        // Magic 5: Water Strike is higher; with the Water Wand 175 Water Runes pay 175 casts.
        let plan = plan_magic(&book(), &weapons, 5, &have, &|_| true, 50, 0).unwrap();
        assert_eq!((plan.spell.name.as_str(), plan.index, plan.weapon.name.as_str(), plan.casts), ("Water Strike", 1, "Water Wand", 175));
    }

    #[test]
    fn too_few_runes_falls_back_or_says_why() {
        let weapons = vec![weapon("Air Wand", 1, &[("AirRune", -1)])];
        let have = runes(&[("AirRune", 500), ("MindRune", 2169), ("WaterRune", 20)]);
        // Water Strike pays 10 casts only: Air Strike it is.
        let plan = plan_magic(&book(), &weapons, 5, &have, &|_| true, 50, 0).unwrap();
        assert_eq!(plan.spell.name, "Air Strike");
        // Plenty of Water Runes but only the Air Wand: it casts air spells only.
        let plan = plan_magic(&book(), &weapons, 10, &runes(&[("AirRune", 500), ("MindRune", 500), ("WaterRune", 900)]), &|_| true, 50, 0).unwrap();
        assert_eq!(plan.spell.name, "Air Strike");
        let err = plan_magic(&book(), &weapons, 5, &runes(&[("AirRune", 10), ("MindRune", 5)]), &|_| true, 50, 0).unwrap_err();
        assert!(err.contains("5 casts of Air Strike"), "{err}");
        let err = plan_magic(&book(), &weapons, 5, &have, &|_| false, 50, 0).unwrap_err();
        assert!(err.contains("no staff or wand"), "{err}");
        // Water Strike pays 87 casts, Air Strike 250 at the same max hit: a turn of 250 casts takes Air Strike, no switch.
        // One of 600 uses both up, the higher spell first.
        let have = runes(&[("AirRune", 500), ("MindRune", 2169), ("WaterRune", 175)]);
        let weapons2 = vec![weapon("Staff", 1, &[])];
        assert_eq!(plan_magic(&book(), &weapons2, 5, &have, &|_| true, 50, 0).unwrap().spell.name, "Water Strike");
        assert_eq!(plan_magic(&book(), &weapons2, 5, &have, &|_| true, 50, 250).unwrap().spell.name, "Air Strike");
        assert_eq!(plan_magic(&book(), &weapons2, 5, &have, &|_| true, 50, 600).unwrap().spell.name, "Water Strike");
        // A bolt at twice the max hit with runes for most of the turn beats a strike that lasts it all.
        let mut bolts = book();
        bolts.push(spell("Air Bolt", 17, "Air", &[("AirRune", 3), ("ChaosRune", 1)], 50.0));
        let have = runes(&[("AirRune", 1044), ("MindRune", 1001), ("ChaosRune", 1930)]);
        let wand = vec![weapon("Air Battlewand", 1, &[("AirRune", -1)])];
        assert_eq!(plan_magic(&bolts, &wand, 20, &have, &|_| true, 50, 560).unwrap().spell.name, "Air Bolt");
        // Runes for 144 waves: they go first, the strikes fill the rest of the turn.
        let mut waves = book();
        waves.push(spell("Air Wave", 40, "Air", &[("AirRune", 4), ("DeathRune", 1)], 75.0));
        let have = runes(&[("AirRune", 1726), ("MindRune", 706), ("DeathRune", 144)]);
        assert_eq!(plan_magic(&waves, &wand, 47, &have, &|_| true, 50, 560).unwrap().spell.name, "Air Wave");
        // Not for a handful of casts.
        let have = runes(&[("AirRune", 1726), ("MindRune", 706), ("DeathRune", 20)]);
        assert_eq!(plan_magic(&waves, &wand, 47, &have, &|_| true, 50, 560).unwrap().spell.name, "Air Strike");
        // A staff above the level is no use.
        let err = plan_magic(&book(), &[weapon("Air Staff", 20, &[])], 5, &have, &|_| true, 50, 0).unwrap_err();
        assert!(err.contains("no staff or wand"), "{err}");
    }
}
