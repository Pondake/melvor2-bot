//! Combat in the rotation, ported from `Bot` in `bot/main.py`: `start_combat`, `choose_stance`, `note_task`,
//! `drop_misread_too_hard`, `too_hard_now`, `food_budget_spent` and `tend_fight`. The Combat page itself
//! (vitals, Eat, stance, loadout, the area popup, the Slayer block) is in `melvor_game::combat`.
//!
//! A fight costs food: it starts only with `combat.min_food` equipped in the Combat slot (equipped from the
//! bank when short) and HP eaten up to `eat_up_to` first. While it runs the bot looks again within about a
//! second, skips every errand, eats as a backup next to the game's auto-eat (`backup_eat_limit`, shared with
//! Thieving), runs when HP stays within one hit after eating, and leaves a monster that eats the food too fast
//! (`too_hard`, kept out for `too_hard_hours`).
//!
//! Python's guard lets a fight go on while the user plays (the bot keeps clicking in their game). Not
//! ported: the guard is never bypassed here. While the user plays, `emergency_eat_fight` only eats, unguarded,
//! when the Combat page is already open, as Thieving's emergency eat does.
//!
//! Quest fights (`quest_fight`) live in `quest.rs` and use `tend_fight` from here.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_game::combat::{MELEE, MasterTask};
use melvor_game::thieving::Vitals;
use melvor_game::{UserActive, similar};
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::recipes::{potion_id_base, potion_key};
use crate::thieving::HpPage;
use melvor_store::Step;
use crate::{Bot, now};

const COMBAT_XP: &[&str] = &["Attack", "Strength", "Defence", "Hitpoints", "Ranged", "Magic"];

static ATE_FOOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ate (\d+) food").unwrap());

/// A monster that ate the food too fast or left HP within one hit (`too_hard` in the Python state file).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TooHard {
    #[serde(default)]
    pub t: f64,
    #[serde(default)]
    pub why: String,
}

/// The food count over one fight (Python: `fight_log`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FightLog {
    pub monster: String,
    pub started: f64,
    /// When the count below was taken as the baseline.
    pub t: f64,
    /// Food equipped at `t`.
    pub food: i64,
    /// Looks in a row at or below the reserve.
    pub low: u32,
    /// A higher count read once (more food equipped?); believed when read again.
    pub up: Option<i64>,
}

impl FightLog {
    pub fn new(monster: &str, t: f64, food: i64) -> Self {
        Self { monster: monster.into(), started: t, t, food, low: 0, up: None }
    }
}

/// What a Combat turn keeps in memory.
#[derive(Debug, Default)]
pub struct CombatRun {
    /// HP at the last look of a fight this bot watches; None when no fight is watched.
    pub last_hp: Option<i64>,
    /// The last max HP read: a misread "242/4007" leaves none.
    pub last_hp_max: Option<i64>,
    /// The biggest HP drop between two looks.
    pub worst_drop: i64,
    pub fight: Option<FightLog>,
    pub slayer_read_at: f64,
    /// The task a Ranged or Magic turn works on, for the window only: `RunState.slayer` stays Melee's.
    pub turn_task: Option<(String, i64, i64)>,
    /// This fight is not Melee's own task (another master's, or the fixed monster). The Combat page's task block
    /// shows the master fought last: with Melee on Allevia's Rainbow Slime, or on the fixed monster, it overwrote
    /// Melee's Magic Cow and the journal said "Task done: Magic Cow" twice with 10 kills to go.
    /// False by default, so a fight resumed after a restart keeps following the task block as before.
    pub other_task: bool,
    /// The task last jumped to during a fight, and when: one jump per task, not one per look.
    pub jumped: (String, f64),
    pub vitals: Option<Vitals>,
    pub last_emergency: f64,
    /// "Air Strike with Air Wand": the journal names a Magic setup once.
    pub magic_doing: String,
    /// No loadout named "Magic" was found: Magic is cast from the Ranged loadout until then.
    pub no_magic_loadout_until: f64,
    /// Staves and wands that could not be put on, and when.
    pub magic_failed: BTreeMap<String, f64>,
    /// Style -> when its potion could not be put on.
    pub potion_failed: BTreeMap<String, f64>,
    /// The last page/save food disagreement logged.
    pub food_note: (Option<i64>, i64),
    /// Combat xp of the fight that runs (`XpWatch`).
    pub xp: XpWatch,
    /// The turn (`started_at`) that was started again once because it did no damage.
    pub stalled_turn: f64,
    /// The last look at the monster's stats panel: (time, monster, max hit).
    pub panel_hit: (f64, String, i64),
    /// The loadout of a running fight was compared with the step's once since the start.
    pub loadout_checked: bool,
    /// Activity -> the last food count the save gave, and when (the save is not readable on every look).
    pub slot_food_seen: BTreeMap<String, (i64, f64)>,
}

/// No combat xp for this long: the fight does no damage.
const NO_XP_SECONDS: f64 = 240.0;

/// Combat xp at the looks of a fight, from the save. Out of runes (3 of 4 Air Runes) the bot stood in front of a Red
/// Slime for a quarter of an hour without casting, and without arrows a whole Ranged turn killed nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct XpWatch {
    xp: f64,
    rose_at: f64,
    seen_at: f64,
}

impl XpWatch {
    /// A look at `xp` at time `t`; true when it has not risen for `NO_XP_SECONDS`. A gap between two looks (the user
    /// played) starts the clock again.
    pub fn stalled(&mut self, xp: f64, t: f64) -> bool {
        if xp > self.xp || self.seen_at == 0.0 || t - self.seen_at > 200.0 {
            (self.xp, self.rose_at) = (xp, t);
        }
        self.seen_at = t;
        t - self.rose_at > NO_XP_SECONDS
    }
}

/// The combat style a Combat step fights with: "Melee" unless it names another ("loadout": "Ranged" / "Magic",
/// or the target).
pub fn step_style(step: &Step) -> &'static str {
    let loadout = step.rest.get("loadout").and_then(Value::as_str).unwrap_or("");
    let named = format!("{loadout} {}", step.target.as_deref().unwrap_or("")).to_lowercase();
    if named.contains("ranged") {
        "Ranged"
    } else if named.contains("mag") {
        "Magic"
    } else {
        "Melee"
    }
}

/// Leave a fight before the food runs out: when it eats more than `max_per_min` pieces a minute (the game's
/// auto-eat and the bot's own) after the first 3 minutes, or when two looks in a row show `reserve` or less.
/// Rainbow Slime ate the whole stack in nine minutes and left 6 of 320 HP. A count that rises is believed only
/// when read twice, and a drop of more than max(200, half the stack) within 10 minutes is a misread: one "8000"
/// became the base and the next good read looked like 8000 pieces eaten ("ate 8000 food in 9 min").
pub fn food_budget_spent(fl: &mut FightLog, count: i64, t: f64, max_per_min: f64, reserve: i64) -> Option<String> {
    if count > fl.food {
        if fl.up == Some(count) {
            (fl.food, fl.t, fl.up) = (count, t, None);
        } else {
            fl.up = Some(count);
        }
        return None;
    }
    fl.up = None;
    let used = fl.food - count;
    if used > 200.max(fl.food / 2) && t - fl.t < 600.0 {
        (fl.food, fl.t) = (count, t);
        return None;
    }
    let minutes = (t - fl.t) / 60.0;
    let rate = if minutes >= 3.0 { used as f64 / minutes } else { 0.0 };
    if rate > max_per_min {
        return Some(format!("ate {used} food in {minutes:.0} min"));
    }
    fl.low = if count <= reserve { fl.low + 1 } else { 0 };
    if fl.low >= 2 && used > 0 {
        return Some(format!("only {count} food left after eating {used} in {minutes:.0} min"));
    }
    None
}

/// Does the game's own auto-eat cover a minute away from this fight? HP does not come back by itself, so in a long fight
/// it hovers between the auto-eat line and that line plus one meal: asking for 60% of max HP kept a ripe farm waiting at
/// 300 of 530 against a monster that hits for 11.
pub fn auto_eat_covers(hp: Option<i64>, auto: i64, hit: i64) -> bool {
    hit * 2 <= auto && hp.is_some_and(|h| h > auto)
}

/// The key of a "too hard" mark: a monster too hard for one style is not so for another. Melee ate 7 food in 3 minutes
/// on Rainbow Slime an hour after Magic had finished a task of them on 27 food in half an hour, and the mark kept
/// Magic and Ranged off that master's task for a day as well.
fn hard_key(monster: &str, style: &str) -> String {
    format!("{monster} | {style}")
}

/// Is a fight found running at the start Melee's own Slayer task (`mine`)? With one master for every style it always is.
fn resumed_own(style: &str, vary: bool, mine: Option<&str>, target: &str) -> bool {
    style == "Melee" && (!vary || mine.is_some_and(|m| similar(m, target) >= 0.85))
}

/// A monster the user keeps out until an Auto Eat upgrade is bought: the auto-eat line also rises with the Hitpoints
/// level, and at 610 HP that alone let Magic Cow (max hit 137) through.
pub fn waits_for_auto_eat(list: &[String], monster: &str, owned: bool) -> bool {
    !owned && list.iter().any(|m| similar(m, monster) >= 0.85)
}

/// Is a bank visit for the style's potion worth it? Any in the bank while the slot holds few of it.
pub fn potion_due(bank: i64, worn: i64) -> bool {
    bank > 0 && worn < 50
}

/// Why `monster` is skipped for now by `style`, or None. A mark lasts `hours`; one without a style (from before they
/// had one) is Melee's.
pub fn too_hard_now(marks: &BTreeMap<String, TooHard>, monster: &str, style: &str, t: f64, hours: f64) -> Option<String> {
    let same = |key: &str| {
        let (name, by) = key.rsplit_once(" | ").unwrap_or((key, "Melee"));
        by == style && similar(name, monster) >= 0.85
    };
    marks.iter().find(|(key, e)| same(key) && t - e.t < hours * 3600.0).map(|(_, e)| {
        if e.why.is_empty() { "ate the food too fast".to_string() } else { e.why.clone() }
    })
}

/// Forget "too hard" marks that came from a misread food count: no fight eats 500 pieces. One misread "8000"
/// kept Evil Plant, the fallback monster, out for a day.
pub fn drop_misread_too_hard(marks: &mut BTreeMap<String, TooHard>) {
    marks.retain(|name, e| {
        let misread = ATE_FOOD.captures(&e.why).and_then(|c| c[1].parse::<i64>().ok()).is_some_and(|n| n > 500);
        if misread {
            info!("combat: {name} was marked too hard by a misread ({}) - forgotten", e.why);
        }
        !misread
    });
}

/// The melee skill to train: the lowest of Attack, Strength and Defence (ties: in that order).
pub fn lowest_melee(levels: &BTreeMap<String, u32>) -> Option<&'static str> {
    let stats: Vec<(&'static str, u32)> = MELEE.iter().map(|s| levels.get(*s).map(|l| (*s, *l))).collect::<Option<_>>()?;
    stats.iter().min_by_key(|(_, l)| *l).map(|(s, _)| *s)
}

/// The melee convention until the tooltips have been read: Stab and Accurate train Attack, Slash Attack and
/// Strength (seen with a 2H Sword: both rose), Crush and Powerful Strength, Block Defence.
pub fn default_stance_table() -> Vec<(String, Vec<String>)> {
    let table: [(&str, &[&str]); 6] = [
        ("Stab", &["Attack"]),
        ("Accurate", &["Attack"]),
        ("Slash", &["Attack", "Strength"]),
        ("Crush", &["Strength"]),
        ("Powerful", &["Strength"]),
        ("Block", &["Defence"]),
    ];
    table.iter().map(|(s, k)| (s.to_string(), k.iter().map(|x| x.to_string()).collect())).collect()
}

/// What the tooltips said, and the convention for every stance they said nothing about. The Slash tooltip of a 2H
/// Sword was never read, so no stance trained Attack and the fight stayed on Block: Defence went to 65 with Attack at 44.
pub fn stance_table(known: &[(String, Vec<String>)]) -> Vec<(String, Vec<String>)> {
    let mut table: Vec<(String, Vec<String>)> = known.iter().filter(|(_, v)| !v.is_empty()).cloned().collect();
    for (stance, trains) in default_stance_table() {
        if !table.iter().any(|(s, _)| similar(s, &stance) >= 0.9) {
            table.push((stance, trains));
        }
    }
    table
}

/// The stance for `lowest` among those the weapon has (a button on the page): one that trains only that skill,
/// else one that trains it among others.
pub fn stance_pick(table: &[(String, Vec<String>)], lowest: &str, on_page: &[String]) -> Option<String> {
    let has: Vec<&(String, Vec<String>)> = table.iter().filter(|(s, _)| on_page.iter().any(|b| similar(b, s) >= 0.9)).collect();
    has.iter()
        .find(|(_, t)| t.len() == 1 && t[0] == lowest)
        .or_else(|| has.iter().find(|(_, t)| t.iter().any(|k| k == lowest)))
        .map(|(s, _)| s.clone())
}

impl<S: FrameSource + InputTarget> Bot<S> {
    /// The rotation's step is Combat and the status bar shows a fight.
    pub(crate) fn fighting(&self) -> bool {
        self.current().skill == "Combat" && self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Combat"))
    }

    fn combat_cfg(&self) -> Value {
        self.cfg.rest.get("combat").cloned().unwrap_or(Value::Object(Default::default()))
    }

    /// A combat setting: the current Combat step's own ("mode", "area", "monster", "stance") first, then the
    /// "combat" section of the config.
    fn combat_str(&self, key: &str, default: &str) -> String {
        if let Some(v) = self.cfg.rotation.get(self.idx).filter(|s| s.skill == "Combat").and_then(|s| s.rest.get(key)).and_then(Value::as_str) {
            return v.to_string();
        }
        self.combat_cfg().get(key).and_then(Value::as_str).unwrap_or(default).to_string()
    }

    /// A yes/no combat setting, the step's own first.
    fn combat_flag(&self, key: &str, default: bool) -> bool {
        if let Some(v) = self.cfg.rotation.get(self.idx).filter(|s| s.skill == "Combat").and_then(|s| s.rest.get(key)).and_then(Value::as_bool) {
            return v;
        }
        self.combat_cfg().get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    /// "slayer" (follow the task) or "fixed" (the configured area and monster). A Ranged or Magic step fights
    /// the fixed monster unless it says otherwise: the Slayer task is set for the melee level.
    fn combat_mode(&self) -> String {
        let step = self.cfg.rotation.get(self.idx).filter(|s| s.skill == "Combat");
        if let Some(m) = step.and_then(|s| s.rest.get("mode")).and_then(Value::as_str) {
            return m.to_string();
        }
        if step.is_some_and(|s| step_style(s) != "Melee") {
            return "fixed".into();
        }
        self.combat_str("mode", "slayer")
    }

    /// Select the loadout a step's style fights with: Melee, Ranged, or Magic (the Ranged loadout hosts Magic
    /// until a loadout named "Magic" exists). The loadout that is selected, None when none could be.
    fn select_style_loadout(&mut self, style: &str) -> Result<Option<String>> {
        let current = self.g.loadout()?.unwrap_or_default();
        let mut wanted = vec![style.to_string()];
        if style == "Magic" {
            if now() < self.combat.no_magic_loadout_until {
                wanted = vec!["Ranged".into()];
            } else {
                wanted.push("Ranged".into());
            }
        }
        for name in wanted {
            if similar(&current, &name) >= 0.9 {
                return Ok(Some(name));
            }
            if self.fighting() {
                self.run_from_fight()?; // the loadout changes between fights only
                self.g.open_combat()?;
            }
            if self.g.set_loadout(&name)? {
                self.await_loadout_save();
                return Ok(Some(name));
            }
            if name == "Magic" {
                info!("combat: no Magic loadout (a Shop purchase) - Magic is cast from the Ranged loadout");
                self.combat.no_magic_loadout_until = now() + 6.0 * 3600.0;
            }
        }
        Ok(None)
    }

    /// Every loadout has its own food: the save read before a switch counts the old loadout's (the Ranged
    /// loadout's stack let a Melee fight start with an empty Salmon slot, and it ran 9 seconds later). Mark the
    /// food as changed and wait up to 30 s for the game to write a save after the switch.
    pub(crate) fn await_loadout_save(&mut self) {
        let t = now();
        self.g.bank.food_changed_at = t;
        while now() - t < 30.0 {
            self.read_save(0.0);
            if self.save.as_ref().is_some_and(|s| s.header.written_unix > t) {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        info!("combat: no save written within 30 s of the loadout switch - the page's food count decides");
    }

    /// May the farm be tended during this fight? Only when the game's own auto-eat covers it: the monster's
    /// highest hit seen is at most half the auto-eat line, HP is above that line (`auto_eat_covers`) and the Combat
    /// slot holds 20 or more food. A rotation of Magic, Ranged and Melee turns (Evil Plant, max hit 11, auto-eat at 103) left the
    /// ripe plots waiting for two hours.
    pub(crate) fn fight_may_wait(&mut self) -> bool {
        // The auto-eat marker is not read on every bar (after a restart it stayed unread for hours and the farm
        // waited through two fights): a fifth of max HP is below where the game's auto-eat fires (~23% seen).
        let Some(auto) = self.auto_eat_line() else {
            return false;
        };
        let names = [self.status.as_ref().map(|s| s.detail.clone()).unwrap_or_default(), self.target_name.clone()];
        let Some(hit) = names
            .iter()
            .filter(|n| !n.is_empty())
            .find_map(|n| self.rs.max_hits.iter().find(|(k, _)| similar(k, n) >= 0.85).map(|(_, m)| *m))
        else {
            return false;
        };
        let food_ok = self.slot_food("Combat").is_some_and(|f| f >= 20);
        food_ok && auto_eat_covers(self.combat.last_hp, auto, hit)
    }

    /// Where the game's auto-eat starts: the line on the HP bar (this run, else the last one read), else a fifth
    /// of max HP (the bar, else 10 per Hitpoints level).
    fn auto_eat_line(&self) -> Option<i64> {
        let max = self.combat.last_hp_max.filter(|m| *m > 0).or_else(|| self.levels.get("Hitpoints").map(|l| *l as i64 * 10));
        self.thief.auto_line.filter(|a| *a > 0).or(self.rs.auto_line.filter(|a| *a > 0)).or_else(|| max.map(|m| m / 5))
    }

    /// Is a stronger auto-eat in the Shop than the one the character has? Each upgrade is +5% of max HP.
    pub(crate) fn auto_eat_owned(&self) -> bool {
        self.save.as_ref().is_some_and(|s| s.shop_bought("AutoEat2") || s.shop_bought("AutoEat3"))
    }

    /// Monsters kept out until an Auto Eat upgrade is bought (`combat.wait_for_auto_eat`).
    pub(crate) fn auto_eat_list(&self) -> Vec<String> {
        self.sub_list("combat", "wait_for_auto_eat").unwrap_or_default()
    }

    /// The potion of the style that fights ("Ranged Potion") in the selected loadout's Combat slot. Each loadout has its
    /// own slot and the gear check only saw the one selected at that moment: 160 Ranged Potions lay in the bank while
    /// the Ranged loadout fought without one. True when the bank was visited.
    fn wear_style_potion(&mut self, style: &str) -> Result<bool> {
        if !self.sub_flag("gear", "enabled", true) || !self.sub_flag("gear", "equip", true) {
            return Ok(false);
        }
        let want = format!("{style} Potion");
        if !self.potion_on(&want, "equip") {
            return Ok(false); // switched off in Settings > Potions
        }
        self.read_save(0.0);
        let Some(save) = self.save.as_ref() else { return Ok(false) };
        let is_want = |id: &str| potion_id_base(id).is_some_and(|b| potion_key(&b) == potion_key(&want));
        let bank: i64 = save.bank().unwrap_or_default().iter().filter(|s| is_want(&s.item)).map(|s| s.quantity as i64).sum();
        let Some(slot) = save.combat_potion() else { return Ok(false) };
        let worn = slot.filter(|(id, _)| is_want(id)).map_or(0, |(_, n)| n as i64);
        if !potion_due(bank, worn) || now() - self.combat.potion_failed.get(style).copied().unwrap_or(0.0) < 2.0 * 3600.0 {
            return Ok(false);
        }
        match self.g.wear_potion(&want)? {
            Some(_) if self.g.dry_run => {}
            Some((_, held)) => {
                // The panel's "Sell 1 for" is the amount to sell, not the stack: All moves what the save counted.
                let over = if held.is_empty() || worn > 0 { String::new() } else { format!(", in place of {held}") };
                self.event("gear", &format!("{want} on the {style} loadout (+{bank}{over})"));
            }
            None => {
                info!("combat: {want} could not be put on ({bank} in the bank)");
                self.combat.potion_failed.insert(style.to_string(), now());
            }
        }
        Ok(true)
    }

    fn combat_hard(&self, monster: &str) -> Option<String> {
        let style = step_style(self.current());
        if waits_for_auto_eat(&self.auto_eat_list(), monster, self.auto_eat_owned()) {
            return Some("waits for an Auto Eat upgrade".into());
        }
        if let Some(why) = too_hard_now(&self.rs.too_hard, monster, style, now(), self.sub_num("combat", "too_hard_hours", 24.0)) {
            return Some(why);
        }
        // A monster whose known max hit reaches the auto-eat line costs the bot food all the time: Mangrove Mantis
        // (137 at a line of 131) was tried again every day and left after three minutes and 9 to 12 food.
        let line = self.auto_eat_line()?;
        let hit = self.rs.max_hits.iter().filter(|(k, _)| similar(k, monster) >= 0.85).map(|(_, h)| *h).max()?;
        (hit as f64 >= line as f64 * 0.9).then(|| format!("hits up to {hit}, auto-eat starts at {line}"))
    }

    /// The Combat page's HP and food, the food count checked against the game's save (the chest icon in
    /// front of the count reads as a digit, as on the Thieving header).
    pub(crate) fn fight_vitals(&mut self) -> Result<Vitals> {
        self.g.combat.hp_max_level = self.levels.get("Hitpoints").map(|l| *l as i64 * 10);
        let mut v = self.g.combat_vitals()?;
        // Both ways: a read of "1" with 1,938 Sea Bream in the slot skipped a whole Melee turn ("needs 20 food").
        if let Some(saved) = self.slot_food("Combat")
            && v.food_count != Some(saved)
        {
            // Once per pair of readings: the same misread came every look (1,765 lines in an hour).
            // The page runs a few pieces ahead of the save in a fight: only a real misread is worth a line.
            if v.food_count.is_some_and(|n| n.abs_diff(saved) > 50) && self.combat.food_note != (v.food_count, saved) {
                self.combat.food_note = (v.food_count, saved);
                info!("combat: page reads {:?} food, the save says {saved} - taking the save", v.food_count);
            }
            v.food_count = Some(saved);
        }
        Ok(v)
    }

    /// Remember the Slayer task; a new monster is a line in the journal.
    fn note_task(&mut self, task: &(String, i64, i64)) {
        let old = self.rs.slayer.clone();
        // "Rainbow Slirne" for "Rainbow Slime" at the same 100 / 128 is the same task misread: keep the old name.
        if let Some(o) = &old
            && o.0 != task.0
            && similar(&o.0, &task.0) >= 0.8
            && (o.1, o.2) == (task.1, task.2)
        {
            return;
        }
        if old.as_ref().is_none_or(|o| o.0 != task.0) {
            if let Some(o) = &old {
                // Ranged and Magic turns take another master's task: the one before is then left, not done. The last count
                // seen can be a minute old.
                let text = if o.1 * 10 >= o.2 * 7 { format!("Task done: {} ({} kills)", o.0, o.2) } else { format!("Task left for another master's: {} ({} of {})", o.0, o.1, o.2) };
                self.event("slayer", &text);
            }
            self.event("slayer", &format!("New task: {}, {} of {}", task.0, task.1, task.2));
        }
        if old.as_ref() != Some(task) {
            self.rs.slayer = Some(task.clone());
            self.save_state();
        }
    }

    /// The stance to click, or None to leave the user's. "keep" (the default; "auto" in old configs) leaves it:
    /// what a stance trains depends on the weapon, and the tooltip that said so no longer shows for a posted
    /// hover. "balance": the stance that trains the lowest melee skill, its tooltips read once per weapon with
    /// the real mouse (only while the user is away). Any other word is a stance name.
    fn choose_stance(&mut self, wanted: &str) -> Result<Option<String>> {
        let wanted = wanted.trim();
        let lower = wanted.to_lowercase();
        if wanted.is_empty() || lower == "keep" || lower == "auto" {
            return Ok(None);
        }
        if lower != "balance" {
            return Ok(Some(wanted.to_string()));
        }
        let Some(lowest) = lowest_melee(&self.levels) else { return Ok(None) };
        let weapon = self.worn_weapon().map(|(_, k)| k).or_else(|| self.rs.weapon.kind.clone()).unwrap_or_else(|| "unknown".into());
        let mut known: Vec<(String, Vec<String>)> =
            self.rs.stance_map.get(&weapon).map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        if known.is_empty() && self.real_mouse_may() && self.g.real_allowed() {
            match self.g.stance_trains_real() {
                Ok(read) => {
                    known = read.into_iter().filter(|(_, v)| !v.is_empty()).collect();
                    if !known.is_empty() {
                        self.rs.stance_map.insert(weapon, known.iter().cloned().collect());
                        self.save_state();
                    }
                }
                Err(e) if e.is::<UserActive>() => return Err(e),
                Err(e) => {
                    warn!("combat: stance tooltips not read with the real mouse: {e:#}");
                    self.fishing.real_failed_at = now();
                }
            }
        }
        let table = stance_table(&known);
        let on_page: Vec<String> = self.g.stance_buttons()?.iter().map(|ln| ln.text.trim().to_string()).collect();
        let pick = stance_pick(&table, lowest, &on_page);
        let stats: Vec<String> = MELEE.iter().map(|s| format!("{s} {}", self.levels.get(*s).copied().unwrap_or(0))).collect();
        match &pick {
            Some(p) => info!("stance: {lowest} is lowest ({}) -> {p}", stats.join(", ")),
            None => warn!(
                "stance: {lowest} is lowest ({}) but none of [{}] trains it - the stance stays",
                stats.join(", "),
                on_page.join(", ")
            ),
        }
        Ok(pick)
    }

    /// Fight the Slayer task's monster (or the configured one), with enough food in the Combat slot.
    pub(crate) fn start_combat(&mut self, step: &Step) -> Result<bool> {
        let style = step_style(step);
        let area = self.combat_str("area", "Corrupted Farmlands");
        let fallback = self.combat_str("monster", "Evil Plant");
        let need = self.sub_num("combat", "min_food", 20.0) as i64;
        let (fighting, detail) = match &self.status {
            Some(st) if st.skill.as_deref() == Some("Combat") => (true, st.detail.clone()),
            _ => (false, String::new()),
        };
        if !self.g.open_combat()? {
            return Ok(false);
        }
        let Some(loadout) = self.select_style_loadout(style)? else {
            self.skip_reason = format!("the loadout for {style} could not be selected");
            return Ok(false);
        };
        let fighting = fighting && self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Combat"));
        let worn_style = self.g.combat_style()?;
        info!("combat: {style} step, loadout {loadout}, weapon style {}", worn_style.as_deref().unwrap_or("?"));
        if style == "Ranged" && (self.rs.magic_weapons.remove("Ranged").is_some() || worn_style.as_deref().is_some_and(|w| w != "Ranged")) {
            // Magic was cast from this loadout: the bow goes back on.
            let mut changed = Vec::new();
            self.check_bow(&mut changed)?;
            self.save_state();
            if !changed.is_empty() {
                self.event("gear", &changed.join(", "));
            }
            self.g.open_combat()?;
        }
        if style == "Magic" && !self.prepare_magic(&loadout)? {
            return Ok(false);
        }
        if style != "Melee" {
            let now_style = self.g.combat_style()?;
            if now_style.as_deref().is_some_and(|w| w != style) {
                self.skip_reason = format!("the {loadout} loadout fights with {} instead of {style}", now_style.unwrap_or_default());
                return Ok(false);
            }
        }
        if !fighting && self.wear_style_potion(style)? && !self.g.open_combat()? {
            return Ok(false);
        }
        let mut v = self.fight_vitals()?;
        // Eating that does not heal means the slot is empty whatever the page read ("815" with the chest icon
        // read as a digit while the save was stale): equip food and eat again, once.
        for round in 0..2 {
        if round == 1 {
            v.food_count = Some(0);
        }
        if v.food_count.unwrap_or(0) < need {
            // Best food first; a failed bank visit or a stack sitting in another skill's slot moves on to the
            // next food instead of skipping the fight.
            for (heals, name) in self.food_choices(need)?.into_iter().take(6) {
                info!("combat: {} food equipped, need {need} -> equip {name} (+{heals} HP)", v.food_count.unwrap_or(0));
                self.g.equip_food(&name, "Combat")?;
                self.note_food_missing();
                if !self.g.open_combat()? {
                    return Ok(false);
                }
                v = self.fight_vitals()?;
                if v.food_count.unwrap_or(0) >= need {
                    break;
                }
            }
        }
        self.combat.vitals = Some(v);
        if v.food_count.unwrap_or(0) < need {
            self.skip_reason = format!("Combat needs {need} food, {} equipped", v.food_count.unwrap_or(0));
            return Ok(false);
        }
        v = self.eat_up(v, HpPage::Combat)?;
        if v.food_count != Some(0) {
            break;
        }
        if round == 1 {
            self.skip_reason = "no food left (eating did not heal)".into();
            return Ok(false);
        }
        info!("combat: eating did not heal - equipping food");
        }
        // Markers from a Thieving target or the last monster are not this fight's.
        self.thief.last_markers = None;
        if let (Some(hp), Some(hp_max)) = (v.hp, v.hp_max)
            && hp >= hp_max
        {
            self.g.hp_markers(v.hp, hp_max)?; // full HP before the fight: measure the bar for the markers
            self.sync_bar_extent();
        }
        // Slayer mode: the task names the monster and "Jump To Enemy" finds it. Without a readable task the
        // configured area and monster are the fallback.
        let slayer = self.combat_mode() == "slayer";
        let mut task = if slayer { self.g.slayer_task()? } else { None };
        if slayer && task.is_none() {
            // One read without the block sent Melee to the fixed monster for a whole turn, without a word in the log.
            sleep(Duration::from_secs_f64(1.5));
            task = self.g.slayer_task()?;
            if task.is_none() {
                info!("combat: the Slayer Task block was not read");
                self.g.keep_picture("slayer_task_not_read.png");
            }
        }
        // Melee keeps its own master. The task block shows the master fought last: after a Magic turn on Allevia's task
        // Melee took Rainbow Slime, ran after 7 minutes and fought Evil Plant while Kuren's Golbin (83 of 129) waited.
        let mut melee_card: Option<MasterTask> = None;
        // With the block not read, the popup still tells the task of Melee's master.
        let has_task = task.is_some() || (slayer && self.rs.melee_master.is_some());
        if style == "Melee" && has_task && self.combat_flag("vary_masters", true) {
            let cards = self.g.slayer_masters()?;
            if !cards.is_empty() && !self.g.close_masters()? {
                self.skip_reason = "the Slayer Masters popup did not close".into();
                return Ok(false);
            }
            if self.rs.melee_master.is_none()
                && let Some(t) = &task
                && let Some(c) = cards.iter().find(|c| similar(&c.monster, &t.0) >= 0.8)
            {
                info!("combat: Melee's Slayer master is {}", c.master);
                self.rs.melee_master = Some(c.master.clone());
            }
            let own = self.rs.melee_master.clone();
            if let Some(c) = cards.iter().find(|c| c.enabled && Some(&c.master) == own.as_ref() && c.total.unwrap_or(0) > 0) {
                if task.as_ref().is_some_and(|t| similar(&t.0, &c.monster) < 0.8) {
                    info!("combat: the task block shows {}, Melee's master {} has {}", task.as_ref().unwrap().0, c.master, c.monster);
                }
                task = Some((c.monster.clone(), c.done.unwrap_or(0), c.total.unwrap_or(0)));
                melee_card = Some(c.clone());
            }
        }
        let mut monster = fallback.clone();
        let mut task_hard = false;
        if let Some(t) = &task {
            self.note_task(t);
            monster = t.0.clone();
            info!("combat: Slayer task {} {}/{}", t.0, t.1, t.2);
        }
        if let Some(hard) = self.combat_hard(&monster) {
            if task.is_some() && similar(&fallback, &monster) < 0.8 && self.combat_hard(&fallback).is_none() {
                info!("combat: {monster} is too strong ({hard}) - fighting {fallback} instead");
                (task, monster, task_hard) = (None, fallback.clone(), true);
            } else {
                self.skip_reason = format!("{monster} is too strong for now ({hard})");
                return Ok(false);
            }
        }
        // Ranged and Magic take the task of another Slayer master than Melee's, the one fought longest ago, instead
        // of the fixed monster: all three styles fought Evil Plant (combat level 5) for days (the user's wish,
        // 2026-12-14). The masters' tasks the bot cannot do (too strong, Fight Now dark) are passed over.
        let mut master_pick: Option<MasterTask> = None;
        // Melee does the same when its own task is too strong: the fixed monster brought no Slayer kill for a whole turn.
        if (style != "Melee" || task_hard) && self.combat_flag("vary_masters", true) {
            let tasks = self.g.slayer_masters()?;
            if !tasks.is_empty() && !self.g.close_masters()? {
                // An open popup takes every later click (the loadout list opened Kuren's card instead).
                self.skip_reason = "the Slayer Masters popup did not close".into();
                return Ok(false);
            }
            let melee = self.rs.slayer.as_ref().map(|t| t.0.clone());
            let running = if fighting { tasks.iter().find(|t| t.enabled && similar(&detail, &t.monster) >= 0.8).cloned() } else { None };
            let too_hard = |m: &str| self.combat_hard(m).is_some();
            // The turn's own task goes on after a restart or a trip for arrows: the fight is left for those, and the
            // master of longest ago then came first (Scarecrow 69/131 was dropped for Mangrove Mantis).
            let pick = running
                .or_else(|| turn_master(&tasks, &self.rs.master_runs, self.started_at, &too_hard))
                .or_else(|| pick_master(&tasks, melee.as_deref(), &self.rs.master_runs, &too_hard))
                // Only Melee's task is left: that one too still brings Slayer progress, the fixed monster none.
                .or_else(|| pick_master(&tasks, None, &self.rs.master_runs, &too_hard));
            if let Some(t) = pick {
                info!("combat: {style} takes {}'s task {} ({}/{})", t.master, t.monster, t.done.unwrap_or(0), t.total.unwrap_or(0));
                monster = t.monster.clone();
                master_pick = Some(t);
            }
        }
        if master_pick.is_none() && !task_hard && task.is_some() {
            master_pick = melee_card; // through the master's Fight Now: Jump To Enemy goes to the task block's monster
        }
        self.combat.other_task = !(style == "Melee"
            && !task_hard
            && task.is_some()
            && master_pick.as_ref().is_none_or(|t| self.rs.melee_master.as_ref().is_none_or(|m| *m == t.master)));
        self.combat.turn_task = master_pick.as_ref().map(|t| (t.monster.clone(), t.done.unwrap_or(0), t.total.unwrap_or(0))).filter(|t| t.2 > 0);
        (self.combat.last_hp, self.combat.worst_drop) = (None, 0);
        self.combat.fight = Some(FightLog::new(&monster, now(), v.food_count.unwrap_or(0)));
        self.combat.xp = XpWatch::default();
        if fighting && similar(&detail, &monster) >= 0.8 {
            info!("Combat: already fighting {monster}");
        } else {
            // Melee stances only fit the Melee loadout (Ranged has Accurate / Long-Range): leave others alone.
            let loadout = self.g.loadout()?.unwrap_or_else(|| "Melee".into());
            let stance = if similar(&loadout, "Melee") >= 0.9 { self.choose_stance(&self.combat_str("stance", "keep"))? } else { None };
            // Only a Ranged step needs arrows: a Magic step on the Ranged loadout spent 4 minutes making them.
            if style == "Ranged" && similar(&loadout, "Ranged") >= 0.9 {
                let arrows = self.ensure_ammo(false)?;
                self.g.open_combat()?;
                if !arrows {
                    self.skip_reason = "no arrows for the bow".into();
                    return Ok(false);
                }
            }
            if let Some(stance) = stance
                && similar(&self.g.current_stance()?.unwrap_or_default(), &stance) < 0.9
                && self.g.set_stance(&stance)?
            {
                self.event("activity", &format!("Combat stance {stance} (trains the lowest melee skill)"));
            }
            let started = if let Some(t) = &master_pick {
                // Read again for the button (the popup was closed for the arrows and the stance).
                let again = self.g.slayer_masters()?;
                match again.iter().find(|c| c.enabled && c.master == t.master) {
                    Some(c) => {
                        self.rs.master_runs.insert(t.master.clone(), now());
                        self.save_state();
                        self.g.fight_master(c)?
                    }
                    None => {
                        if !again.is_empty() {
                            self.g.close_masters()?;
                        }
                        monster = fallback.clone();
                        self.g.start_fight(&area, &monster, "Combat Areas")?
                    }
                }
            } else if task.is_some() {
                self.g.jump_to_enemy()?
            } else {
                self.g.start_fight(&area, &monster, "Combat Areas")?
            };
            if !started {
                return Ok(false);
            }
            // The food clock starts with the fight, not with the preparation: 9 minutes of arrow making counted
            // as fight time, so Mangrove Mantis "ate 32 food in 16 min" in a 7-minute fight before the bot ran.
            if let Some(fl) = self.combat.fight.as_mut() {
                fl.t = now();
            }
        }
        self.target_name = monster;
        Ok(true)
    }

    /// Leave the running fight; the status bar no longer counts as fighting afterwards (so `next_activity`
    /// does not run a second time).
    pub(crate) fn run_from_fight(&mut self) -> Result<()> {
        self.g.run_from_combat()?;
        self.combat.last_hp = None;
        if let Some(st) = self.status.as_mut()
            && st.skill.as_deref() == Some("Combat")
        {
            st.skill = None;
        }
        Ok(())
    }

    /// The monster the save names. A finished Slayer task goes on with the next one by itself: Rainbow Slime ate the
    /// food, and Blue Slime, the task before it, was kept out for a day.
    fn name_fight(&mut self) {
        self.read_save(5.0);
        let since = self.combat.fight.as_ref().map_or(now() - 30.0, |f| f.started);
        let Some(head) = self.save.as_ref().map(|s| &s.header).filter(|h| h.written_unix > since) else { return };
        if head.active_entity == "Combat" && !head.active_action.is_empty() && head.active_action != self.target_name {
            info!("combat: the fight is with {} (was {})", head.active_action, self.target_name);
            self.target_name = head.active_action.clone();
        }
    }

    /// The max hit of a monster not met before, from its stats panel; believed when two looks agree. A weak monster has
    /// no marker on the HP bar: without a max hit the farm, the fences and the mill waited through an hour of fights
    /// with Giant Chicken and Golbin.
    fn learn_max_hit(&mut self) -> Result<()> {
        let who = self.target_name.clone();
        if who.is_empty()
            || self.current().skill != "Combat"
            || now() - self.combat.panel_hit.0 < 5.0
            || self.rs.max_hits.keys().any(|k| similar(k, &who) >= 0.85)
        {
            return Ok(());
        }
        self.combat.panel_hit.0 = now();
        let Some(hit) = self.g.enemy_max_hit()? else { return Ok(()) };
        if self.combat.panel_hit.1 == who && self.combat.panel_hit.2 == hit {
            info!("combat: {who} hits up to {hit} by its stats panel");
            self.rs.max_hits.insert(who, hit);
            self.save_state();
        } else {
            self.combat.panel_hit = (now(), who, hit);
        }
        Ok(())
    }

    /// No combat xp came in for a while, by a save that is being written.
    fn fight_stalled(&mut self) -> bool {
        self.read_save(15.0);
        let Some(save) = self.save.as_ref().filter(|s| now() - s.header.written_unix < 90.0) else { return false };
        let xp = save.skill_xp().iter().filter(|(s, _)| COMBAT_XP.contains(&s.as_str())).map(|(_, xp)| xp).sum();
        self.combat.xp.stalled(xp, now())
    }

    /// Out of arrows or runes, by a save written since this fight began. Waiting for `XpWatch` left the character idle
    /// for four minutes each time.
    fn out_of_shots(&mut self) -> bool {
        let style = step_style(self.current());
        let Some(since) = self.combat.fight.as_ref().map(|f| f.started) else { return false };
        self.read_save(15.0);
        let Some(save) = self.save.as_ref().filter(|s| s.header.written_unix > since + 30.0) else { return false };
        match style {
            "Ranged" => save.equipped().is_ok_and(|e| !e.iter().any(|(slot, _, n)| slot == "Ammo" && *n > 0)),
            "Magic" => {
                let cost = self.rs.spell_cost.clone();
                cost.iter().any(|(rune, n)| *n > 0 && self.bank_by_id(rune).is_some_and(|have| have < *n))
            }
            _ => false,
        }
    }

    /// Mark the monster as too hard for this step's style: it is kept out for `too_hard_hours`.
    fn mark_too_hard(&mut self, monster: &str, why: &str) {
        let key = hard_key(monster, step_style(self.current()));
        self.rs.too_hard.insert(key, TooHard { t: now(), why: why.to_string() });
        self.save_state();
    }

    /// During a fight: eat when HP is low; run when the food is gone or one more hit could end it. True =
    /// left Combat.
    pub(crate) fn tend_fight(&mut self) -> Result<bool> {
        let eat_below = self.sub_num("combat", "eat_below", 50.0);
        if !self.g.open_combat()? {
            return Ok(false);
        }
        self.name_fight();
        let mut v = self.fight_vitals()?;
        self.combat.vitals = Some(v);
        let (Some(mut hp), Some(hp_max)) = (v.hp, v.hp_max.filter(|m| *m > 0)) else {
            debug!("combat: HP not readable this tick");
            return Ok(false);
        };
        self.combat.last_hp_max = Some(hp_max);
        if let Some(last) = self.combat.last_hp
            && last > hp
        {
            self.combat.worst_drop = self.combat.worst_drop.max(last - hp);
        }
        // The game eats by itself below its auto-eat line (white marker on the HP bar). The bot only eats as a
        // backup: below that line or within reach of the monster's max hit (orange marker). Eating up to 2.2
        // times the worst drop between two looks ate 72 pieces in nine minutes.
        let limit = self.backup_eat_limit(&v, eat_below)?;
        self.learn_max_hit()?;
        self.g.win.reuse = None; // the reads of this look are done: what follows waits for the screen to change
        let mut eaten = 0;
        while (hp as f64) < limit && v.food_count.unwrap_or(0) > 0 && eaten < 2 {
            info!("combat: HP {hp}/{hp_max} (eat below {limit:.0}) -> eat");
            if !self.g.combat_eat()? || self.g.dry_run {
                break;
            }
            eaten += 1;
            self.thief.eats += 1;
            v = self.fight_vitals()?;
            self.combat.vitals = Some(v);
            match v.hp {
                Some(h) => hp = h,
                None => break,
            }
        }
        self.combat.last_hp = Some(hp);
        let (max_per_min, reserve) = (self.sub_num("combat", "max_food_per_min", 2.0), self.sub_num("combat", "food_reserve", 5.0) as i64);
        if self.combat.fight.is_none() && self.current().skill == "Combat" {
            // A fight that already ran when the bot started: without a record nothing watched its arrows, runes, xp or
            // food for the rest of the turn.
            self.combat.fight = Some(FightLog::new(&self.target_name, now(), v.food_count.unwrap_or(0)));
            self.combat.xp = XpWatch::default();
            // Nor is it known whose task it is, and the task block shows the master fought last: after a restart with
            // Melee on Evil Plant it read Allevia's Rainbow Slime, and Melee's Magic Cow counted as done at 148 of 158.
            let mine = self.rs.slayer.as_ref().map(|t| t.0.as_str());
            self.combat.other_task = !resumed_own(step_style(self.current()), self.combat_flag("vary_masters", true), mine, &self.target_name);
        }
        let spent = match (self.combat.fight.as_mut(), v.food_count) {
            (Some(fl), Some(count)) => food_budget_spent(fl, count, now(), max_per_min, reserve),
            _ => None,
        };
        let monster = if self.target_name.is_empty() { "the fight".to_string() } else { self.target_name.clone() };
        let many = self.cfg.rotation.len() > 1;
        if let Some(spent) = spent
            && !self.g.dry_run
        {
            warn!("combat: {spent} - running from {monster}");
            self.mark_too_hard(&monster, &spent);
            let hours = self.sub_num("combat", "too_hard_hours", 24.0);
            self.event("warn", &format!("Ran from {monster}: {spent}. Skipped for {hours} h"));
            self.run_from_fight()?;
            // With time left the turn goes on against another monster: the Slayer task falls back to the
            // configured one now that this one is kept out. Ran from Rainbow Slime after 4 of 32 minutes and
            // the Melee turn was lost to Fishing.
            let left = self.started_at + self.duration - now();
            if many && self.duration > 0.0 && left > 600.0 && v.food_count.unwrap_or(0) > reserve {
                info!("combat: {:.0} min of the turn left - another monster", left / 60.0);
                self.try_start()?;
            } else if many {
                self.next_activity("the fight eats the food too fast")?;
            }
            return Ok(true);
        }
        if v.food_count == Some(0) && many {
            self.next_activity("out of food")?;
            return Ok(true);
        }
        let out = many && !self.g.dry_run && self.out_of_shots();
        if self.combat.fight.is_some() && many && !self.g.dry_run && (out || self.fight_stalled()) {
            let left = self.started_at + self.duration - now();
            // Out of runes or arrows may happen more than once in a turn: each start takes a kind that is there.
            let again = (out || self.combat.stalled_turn != self.started_at) && self.duration > 0.0 && left > 300.0;
            if out {
                info!("combat: out of arrows or runes against {monster}");
            } else {
                warn!("combat: no combat xp from {monster} for {:.0} min", NO_XP_SECONDS / 60.0);
                self.event("warn", &format!("No damage done to {monster} for {:.0} min (out of arrows or runes?)", NO_XP_SECONDS / 60.0));
            }
            self.run_from_fight()?;
            self.ranged.ammo_at = 0.0; // look at the arrows again
            if again {
                // The start picks a spell the runes allow, or arrows that are there.
                if !out {
                    self.combat.stalled_turn = self.started_at;
                }
                self.try_start()?;
            } else {
                self.next_activity(if out { "out of arrows or runes" } else { "the fight did no damage" })?;
            }
            return Ok(true);
        }
        // Run when one more hit could end it. Under 25% is normal now (the game eats at its own line), so the
        // old "below a quarter" rule would run from every fight.
        let max_hit = self.thief.last_markers.and_then(|m| m.1).filter(|m| *m > 0);
        let danger = max_hit.map_or(hp_max as f64 * 0.15, |m| m as f64);
        if (hp as f64) <= danger && !self.g.dry_run {
            // One read is not enough to run on: "171/390" came back as "1/390" and the bot left a fight it was
            // winning. Two more looks; the best of them decides.
            let mut looks = Vec::new();
            for _ in 0..2 {
                sleep(Duration::from_millis(600));
                if let Some(h) = self.g.combat_vitals()?.hp {
                    looks.push(h);
                }
            }
            if looks.iter().any(|h| *h as f64 > danger) {
                info!("combat: HP read {hp}, then {looks:?} - not running");
                return Ok(false);
            }
            // Still this low after eating: the food cannot keep up with this monster.
            warn!("combat: HP {hp}/{hp_max} after eating - running");
            self.event("warn", &format!("Ran from {monster}: HP {hp} of {hp_max} after eating"));
            if !self.target_name.is_empty() {
                self.mark_too_hard(&monster, &format!("HP {hp} of {hp_max} after eating"));
            }
            self.run_from_fight()?;
            if many {
                self.next_activity("fight too dangerous")?;
            }
            return Ok(true);
        }
        let own = self.combat_mode() == "slayer" && !self.combat.other_task;
        if own && now() - self.combat.slayer_read_at > 45.0 {
            self.combat.slayer_read_at = now(); // not every look: reading costs time the fight does not wait for
            if let Some(task) = self.g.slayer_task()? {
                self.note_task(&task);
                self.read_save(15.0);
                let saved = self
                    .save
                    .as_ref()
                    .map(|s| &s.header)
                    .filter(|h| now() - h.written_unix < 60.0 && h.active_entity == "Combat" && !h.active_action.is_empty())
                    .map(|h| h.active_action.clone());
                let seen = self.status.as_ref().filter(|st| st.skill.as_deref() == Some("Combat")).map(|st| st.detail.clone());
                let exact = saved.is_some();
                if let Some(fight) = saved.or(seen)
                    && other_monster(&fight, &task.0, exact)
                    && (self.combat.jumped.0 != task.0 || now() - self.combat.jumped.1 > 600.0)
                    && self.combat_hard(&task.0).is_none()
                {
                    info!("combat: fighting {fight} but the Slayer task is {} -> jump", task.0);
                    self.combat.jumped = (task.0.clone(), now());
                    if self.g.jump_to_enemy()? {
                        self.target_name = task.0.clone();
                    }
                }
            }
        }
        // Another master's task (Ranged, Magic): read for the window, which showed Melee's task at a standstill.
        if !own && self.current().skill == "Combat" && now() - self.combat.slayer_read_at > 45.0 {
            self.combat.slayer_read_at = now();
            if let Some(task) = self.g.slayer_task()?
                && similar(&task.0, &self.target_name) >= 0.85
            {
                self.combat.turn_task = Some(task);
            }
        }
        Ok(false)
    }

    /// While the user plays: eat during a fight when HP is low, without leaving their page and past the guard
    /// (only Eat is clicked). Only when the Combat page is already open.
    pub(crate) fn emergency_eat_fight(&mut self) {
        let fighting = self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Combat"));
        if !fighting || self.current().skill != "Combat" || now() - self.combat.last_emergency < 3.0 {
            return;
        }
        self.combat.last_emergency = now();
        let eat_below = self.sub_num("combat", "eat_below", 50.0);
        if !matches!(self.g.combat_here(), Ok(true)) {
            return;
        }
        let Ok(v) = self.g.combat_vitals() else { return };
        if let (Some(hp), Some(hp_max)) = (v.hp, v.hp_max.filter(|m| *m > 0))
            && (hp as f64) < hp_max as f64 * eat_below / 100.0
        {
            info!("combat: HP {hp}/{hp_max} while you play -> eat");
            if let Err(e) = self.g.combat_eat_unguarded() {
                warn!("combat: emergency eat failed: {e:#}");
            }
        }
    }
}

/// Is the monster fought another one than the Slayer task's? `exact`: the name is the save's, so complete: "Golbin" is
/// not "Mind Golbin" and "Mind Golbin" not "Golbin Ambusher" (both fights went on for nothing after the task was done).
/// A name from the status bar can be cut ("Slime", "IL"): only a clearly different one counts.
pub fn other_monster(fight: &str, task: &str, exact: bool) -> bool {
    let (f, t) = (fight.trim().to_lowercase(), task.trim().to_lowercase());
    if t.len() < 3 {
        return false;
    }
    if exact {
        return similar(&f, &t) < 0.85;
    }
    let first = t.split_whitespace().next().unwrap_or("");
    f.len() >= 4 && !f.contains(first) && !t.contains(&f) && similar(&f, &t) < 0.6
}

/// The task this turn already fought (its master's run is younger than the turn's start, the last one first), while it can
/// still be done.
pub fn turn_master(tasks: &[MasterTask], runs: &BTreeMap<String, f64>, turn: f64, too_hard: &dyn Fn(&str) -> bool) -> Option<MasterTask> {
    let run = |t: &MasterTask| runs.get(&t.master).copied().filter(|at| *at >= turn);
    tasks
        .iter()
        .filter(|t| t.enabled && run(t).is_some() && !too_hard(&t.monster))
        .filter(|t| !matches!((t.done, t.total), (Some(d), Some(n)) if n > 0 && d >= n))
        .max_by(|a, b| run(a).unwrap_or(0.0).total_cmp(&run(b).unwrap_or(0.0)))
        .cloned()
}

/// The Slayer master task a Ranged or Magic turn fights: Fight Now green, not Melee's task, not too strong, not
/// finished; the master fought longest ago first.
pub fn pick_master(
    tasks: &[MasterTask],
    melee: Option<&str>,
    runs: &BTreeMap<String, f64>,
    too_hard: &dyn Fn(&str) -> bool,
) -> Option<MasterTask> {
    tasks
        .iter()
        .filter(|t| t.enabled && !t.master.is_empty() && t.monster.len() >= 3)
        .filter(|t| !matches!((t.done, t.total), (Some(d), Some(n)) if n > 0 && d >= n))
        .filter(|t| melee.is_none_or(|m| similar(m, &t.monster) < 0.8))
        .filter(|t| !too_hard(&t.monster))
        .min_by(|a, b| runs.get(&a.master).copied().unwrap_or(0.0).total_cmp(&runs.get(&b.master).copied().unwrap_or(0.0)))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::{potion_due, waits_for_auto_eat};

    #[test]
    fn a_monster_waits_for_auto_eat() {
        let list = vec!["Magic Cow".to_string()];
        assert!(waits_for_auto_eat(&list, "Magic Cow", false));
        assert!(!waits_for_auto_eat(&list, "Magic Cow", true));
        assert!(!waits_for_auto_eat(&list, "Rainbow Slime", false));
        assert!(!waits_for_auto_eat(&[], "Magic Cow", false));
    }

    #[test]
    fn potions_are_fetched_when_the_slot_runs_low() {
        assert!(potion_due(160, 0));
        assert!(potion_due(50, 12));
        assert!(!potion_due(0, 0));
        assert!(!potion_due(160, 200));
    }

    #[test]
    fn the_next_task_is_another_monster() {
        use super::other_monster;
        assert!(other_monster("Golbin", "Mind Golbin", true));
        assert!(other_monster("Mind Golbin", "Golbin Ambusher", true));
        assert!(other_monster("Red Slime", "Blue Slime", true));
        assert!(!other_monster("Rainbow Slime", "Rainbow Slirne", true));
        assert!(!other_monster("Slime", "Rainbow Slime", false)); // a cut status read
        assert!(other_monster("Evil Plant", "Mind Golbin", false));
    }

    #[test]
    fn the_farm_does_not_wait_for_full_hp() {
        use super::auto_eat_covers;
        assert!(auto_eat_covers(Some(300), 132, 11));
        assert!(auto_eat_covers(Some(140), 132, 11));
        assert!(!auto_eat_covers(Some(100), 132, 11)); // auto-eat should have fired: something is off
        assert!(!auto_eat_covers(Some(500), 132, 76)); // two hits past the line
        assert!(!auto_eat_covers(None, 132, 11));
    }

    #[test]
    fn masters_skip_melee_hard_and_recent() {
        use melvor_ocr::Line;
        let card = |m: &str, mon: &str, done: i64, en: bool| MasterTask {
            master: m.into(),
            monster: mon.into(),
            area: String::new(),
            done: Some(done),
            total: Some(100),
            enabled: en,
            button: Line { text: "Fight Now".into(), x: 0, y: 0, w: 10, h: 10 },
        };
        let tasks = vec![
            card("Kuren", "Jack O Lantern", 33, true),
            card("Allevia", "Rainbow Slime", 11, true),
            card("Satsgar", "Mangrove Mantis", 3, true),
            card("Fells", "Carrion Crow", 0, false),
        ];
        let runs = BTreeMap::from([("Kuren".to_string(), 50.0)]);
        let pick = pick_master(&tasks, Some("Rainbow Slime"), &runs, &|_| false).unwrap();
        assert_eq!(pick.master, "Satsgar");
        let pick = pick_master(&tasks, Some("Rainbow Slime"), &runs, &|m| m == "Mangrove Mantis").unwrap();
        assert_eq!(pick.master, "Kuren");
        assert!(pick_master(&tasks, Some("Rainbow Slime"), &runs, &|m| m != "Rainbow Slime").is_none());
        // Started again within a turn that began at 40: Kuren's task goes on, unless it is too strong.
        assert_eq!(turn_master(&tasks, &runs, 40.0, &|_| false).unwrap().master, "Kuren");
        assert!(turn_master(&tasks, &runs, 60.0, &|_| false).is_none());
        assert!(turn_master(&tasks, &runs, 40.0, &|m| m == "Jack O Lantern").is_none());
    }
    use super::*;

    #[test]
    fn a_fight_without_xp_stalls() {
        let mut w = XpWatch::default();
        assert!(!w.stalled(1000.0, 10.0));
        assert!(!w.stalled(1000.0, 200.0));
        assert!(w.stalled(1000.0, 260.0));
        assert!(!w.stalled(1004.0, 270.0)); // a hit
        assert!(!w.stalled(1004.0, 900.0)); // the user played in between
    }

    #[test]
    fn budget_rate_after_three_minutes() {
        let mut fl = FightLog::new("Rainbow Slime", 0.0, 100);
        assert_eq!(food_budget_spent(&mut fl, 95, 120.0, 2.0, 5), None); // 2 min: no rate yet
        assert_eq!(food_budget_spent(&mut fl, 80, 240.0, 2.0, 5), Some("ate 20 food in 4 min".into()));
        let mut ok = FightLog::new("Evil Plant", 0.0, 100);
        assert_eq!(food_budget_spent(&mut ok, 96, 240.0, 2.0, 5), None);
    }

    #[test]
    fn budget_misreads() {
        let mut fl = FightLog::new("Evil Plant", 0.0, 300);
        assert_eq!(food_budget_spent(&mut fl, 8000, 60.0, 2.0, 5), None); // one high read
        assert_eq!(fl.food, 300);
        assert_eq!(food_budget_spent(&mut fl, 299, 90.0, 2.0, 5), None);
        assert_eq!(fl.up, None);
        assert_eq!(food_budget_spent(&mut fl, 500, 100.0, 2.0, 5), None);
        assert_eq!(food_budget_spent(&mut fl, 500, 110.0, 2.0, 5), None); // read twice: new food
        assert_eq!((fl.food, fl.t), (500, 110.0));
        assert_eq!(food_budget_spent(&mut fl, 3, 200.0, 2.0, 5), None); // 497 gone in 90 s: a misread
        assert_eq!((fl.food, fl.t), (3, 200.0));
    }

    #[test]
    fn budget_reserve_needs_two_looks() {
        let mut fl = FightLog::new("Scarecrow", 0.0, 30);
        assert_eq!(food_budget_spent(&mut fl, 5, 1200.0, 2.0, 5), None);
        assert_eq!(food_budget_spent(&mut fl, 4, 1260.0, 2.0, 5), Some("only 4 food left after eating 26 in 21 min".into()));
        let mut fl = FightLog::new("Scarecrow", 0.0, 30);
        assert_eq!(food_budget_spent(&mut fl, 5, 1200.0, 2.0, 5), None);
        assert_eq!(food_budget_spent(&mut fl, 6, 1260.0, 2.0, 5), None); // the count rose once: not believed yet
        assert_eq!(food_budget_spent(&mut fl, 5, 1320.0, 2.0, 5), None); // low again from 0
    }

    #[test]
    fn a_fight_found_running() {
        assert!(resumed_own("Melee", true, Some("Magic Cow"), "Magic Cow"));
        assert!(!resumed_own("Melee", true, Some("Magic Cow"), "Evil Plant"));
        assert!(!resumed_own("Magic", true, Some("Magic Cow"), "Magic Cow"));
        assert!(!resumed_own("Melee", true, None, "Evil Plant"));
        assert!(resumed_own("Melee", false, None, "Evil Plant"));
    }

    #[test]
    fn too_hard_marks() {
        let mut marks = BTreeMap::new();
        marks.insert("Rainbow Slime".to_string(), TooHard { t: 1000.0, why: "ate 30 food in 9 min".into() });
        marks.insert("Evil Plant".to_string(), TooHard { t: 1000.0, why: "ate 8000 food in 9 min".into() });
        assert_eq!(too_hard_now(&marks, "Rainbow Slime", "Melee", 2000.0, 24.0), Some("ate 30 food in 9 min".into()));
        assert_eq!(too_hard_now(&marks, "Rainbow Slime", "Magic", 2000.0, 24.0), None);
        assert_eq!(too_hard_now(&marks, "Rainbow Slime", "Melee", 1000.0 + 25.0 * 3600.0, 24.0), None);
        assert_eq!(too_hard_now(&marks, "Scarecrow", "Melee", 2000.0, 24.0), None);
        marks.insert(hard_key("Blue Slime", "Ranged"), TooHard { t: 1000.0, why: "ate 30 food in 15 min".into() });
        assert!(too_hard_now(&marks, "Blue Slime", "Ranged", 2000.0, 24.0).is_some());
        assert!(too_hard_now(&marks, "Blue Slime", "Melee", 2000.0, 24.0).is_none());
        drop_misread_too_hard(&mut marks);
        assert!(marks.contains_key("Rainbow Slime"));
        assert!(!marks.contains_key("Evil Plant"));
    }

    #[test]
    fn stance_for_the_lowest_skill() {
        let mut levels = BTreeMap::new();
        assert_eq!(lowest_melee(&levels), None);
        levels.extend([("Attack".to_string(), 30), ("Strength".to_string(), 25), ("Defence".to_string(), 25)]);
        assert_eq!(lowest_melee(&levels), Some("Strength")); // a tie goes to the first in order
        let page: Vec<String> = ["Slash", "Crush", "Block"].iter().map(|s| s.to_string()).collect();
        let table = default_stance_table();
        assert_eq!(stance_pick(&table, "Strength", &page), Some("Crush".into()));
        assert_eq!(stance_pick(&table, "Defence", &page), Some("Block".into()));
        assert_eq!(stance_pick(&table, "Attack", &page), Some("Slash".into())); // a 2H Sword has no Stab
        let sword: Vec<String> = ["Stab", "Slash", "Block"].iter().map(|s| s.to_string()).collect();
        assert_eq!(stance_pick(&table, "Attack", &sword), Some("Stab".into()));
        assert_eq!(stance_pick(&table, "Strength", &sword), Some("Slash".into()));
        assert_eq!(stance_pick(&table, "Attack", &[]), None);
        // The tooltip of Slash was not read: what the others said stays, Slash follows the convention.
        let part = vec![
            ("Block".to_string(), vec!["Defence".to_string()]),
            ("Crush".to_string(), vec!["Strength".to_string()]),
            ("Slash".to_string(), vec![]),
        ];
        assert_eq!(stance_pick(&stance_table(&part), "Attack", &page), Some("Slash".into()));
        // A tooltip that was read wins over the convention.
        let other = stance_table(&[("Slash".to_string(), vec!["Strength".to_string()])]);
        assert_eq!(stance_pick(&other, "Attack", &page), None);
        // From tooltips: Slash trains Attack and Strength, nothing trains only Attack.
        let read = vec![
            ("Slash".to_string(), vec!["Attack".to_string(), "Strength".to_string()]),
            ("Crush".to_string(), vec!["Strength".to_string()]),
            ("Block".to_string(), vec!["Defence".to_string()]),
        ];
        assert_eq!(stance_pick(&read, "Attack", &page), Some("Slash".into()));
        assert_eq!(stance_pick(&read, "Strength", &page), Some("Crush".into()));
    }
}
