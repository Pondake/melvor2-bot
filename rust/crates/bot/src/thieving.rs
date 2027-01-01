//! Thieving in the rotation, ported from `Bot` in `bot/main.py`: `start_thieving`, `_thieving_fed`,
//! `eat_up`, `food_choices`, `best_thieving_location`, `stall_turn`, `thief_xp_of`, `backup_eat_limit`,
//! `note_auto_eat_short`, `tend_thief`, `stop_thieving` and `emergency_eat`. `eat_up`, `food_choices` and
//! `backup_eat_limit` serve Combat too.
//!
//! Thieving costs HP: it starts only with enough food equipped (equipped from the bank when short),
//! eats up to `eat_up_to` of max HP first, and while it runs the bot eats as a backup next to the
//! game's own auto-eat and leaves when the food is gone.
//!
//! While the last farm visit found herb plots without seeds, a Thieving turn goes to
//! `thieving.herb_seeds` (the Herbalist in Farmers Market) instead: herb seeds are sold nowhere.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_game::thieving::{ThiefTarget, Vitals, thief_rate};
use melvor_game::{norm, same_item, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::{Bot, now};

/// xp per success of the best targets (Miner +56 at Thieving 65); a read above is a misread.
pub const THIEF_XP_MAX: i64 = 400;
/// Every location is read again after this long, or on a Thieving level-up.
const SURVEY_SECONDS: f64 = 3.0 * 3600.0;
/// Time until the next look after a round that did not reach every location.
const SURVEY_AGAIN: f64 = 20.0 * 60.0;
/// Version of the survey format (Python: v2 stalls, v3 known xp kept, v4 xp misreads; v6 targets a read missed are kept).
const SURVEY_V: u32 = 7;

static MIN_TARGET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^min\s*(\d+)\s*%?$").unwrap());
static STALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bstall\b").unwrap());

/// One target as the survey read it: (name, success %, xp per success, seconds per attempt).
pub type SurveyTarget = (String, Option<f64>, Option<i64>, Option<f64>);

/// The last look at every Thieving location (`thief_survey` in the Python state file).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThiefSurvey {
    #[serde(default)]
    pub t: f64,
    #[serde(default)]
    pub level: Option<u32>,
    /// location -> its NPCs and stalls.
    #[serde(default)]
    pub spots: BTreeMap<String, Vec<SurveyTarget>>,
    #[serde(default)]
    pub v: u32,
}

/// An opponent that hits past the auto-eat line (`auto_eat_short` in the Python state file).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutoEatShort {
    pub t: f64,
    pub who: String,
    pub max_hit: i64,
    pub auto: i64,
}

/// The page whose HP header `eat_up` reads and whose Eat it presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HpPage {
    Thieving,
    Combat,
}

/// What a Thieving turn keeps in memory.
#[derive(Debug, Default)]
pub struct ThiefRun {
    /// (location, name) of the survey's best target.
    pub best: Option<(String, String)>,
    pub hp_unread: u32,
    pub last_hp_frac: Option<f64>,
    pub dud_eats: u32,
    pub food_zero: u32,
    pub last_emergency: f64,
    pub last_markers: Option<(Option<i64>, Option<i64>)>,
    pub saved_vitals: Option<(Option<i64>, Option<i64>)>,
    pub food_read_at: f64,
    pub eats: u64,
    pub vitals: Option<Vitals>,
    /// The last auto-eat line read on the HP bar.
    pub auto_line: Option<i64>,
    /// Another line than that one, and how many looks in a row showed it (`settle_line`).
    pub line_seen: Option<(i64, u32)>,
    /// The last misread food count logged, with the save's count.
    pub food_note: (Option<i64>, i64),
    /// Stalls already logged as left out for their max hit.
    pub risky_noted: std::collections::BTreeSet<String>,
    /// When Thieving last stopped to put on another food.
    pub food_swap_at: f64,
    /// Facts from the game's exe (uniques, xp, max hits), loaded in a thread.
    pub game: crate::gamedata::GameDataCell,
    /// The last "uniques" summary logged, and the target last announced for its unique.
    pub unique_summary: String,
    pub unique_noted: String,
}

/// The `max_hits` key for the current target: the first name (status detail, then the started target) that
/// matches a known key, else the first name given.
pub fn max_hit_key(known: &BTreeMap<String, i64>, names: &[String]) -> String {
    let names: Vec<&String> = names.iter().filter(|n| !n.is_empty()).collect();
    names
        .iter()
        .find_map(|n| known.keys().find(|k| same_item(n, k, 0.85)).cloned())
        .or_else(|| names.first().map(|n| n.to_string()))
        .unwrap_or_default()
}

/// The best target per location and over all, at `min_success`: ((rate, location, name), other
/// locations best first).
/// `avoid`: targets left out because they hit too hard.
pub fn rank_survey(
    survey: &ThiefSurvey,
    min_success: f64,
    stun: f64,
    avoid: &[String],
) -> (Option<(f64, String, String)>, Vec<String>) {
    let mut best: Option<(f64, String, String)> = None;
    let mut by_loc: Vec<(String, f64)> = Vec::new();
    for (loc, npcs) in &survey.spots {
        for (n, s, x, secs) in npcs {
            let Some(s) = s.filter(|s| *s >= min_success && !avoid.contains(n)) else { continue };
            let rate = thief_rate(s, *x, *secs, stun);
            if best.as_ref().is_none_or(|b| rate > b.0) {
                best = Some((rate, loc.clone(), n.clone()));
            }
            match by_loc.iter_mut().find(|(l, _)| l == loc) {
                Some(e) => e.1 = e.1.max(rate),
                None => by_loc.push((loc.clone(), rate)),
            }
        }
    }
    by_loc.sort_by(|a, b| b.1.total_cmp(&a.1));
    let others = by_loc.into_iter().map(|(l, _)| l).filter(|l| best.as_ref().is_none_or(|b| *l != b.1)).collect();
    (best, others)
}

type Markers = (Option<i64>, Option<i64>);

/// Did the markers on the HP bar (auto-eat, max hit) really move? A read differs a pixel from the one before: 130 and
/// 132 in turn filled the log with a line every three seconds.
fn markers_moved(last: Option<Markers>, read: Markers) -> bool {
    let same = |a: Option<i64>, b: Option<i64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= 3,
        (a, b) => a == b,
    };
    last.is_none_or(|l| !(same(l.0, read.0) && same(l.1, read.1)))
}

#[derive(Debug, PartialEq)]
enum LowFood {
    Fine,
    /// Nearly gone: stop and start again with another food.
    Swap,
    /// Gone, and a swap was tried just now.
    Out,
}

/// What to do with `left` pieces of food (the save's count) in the Thieving slot, `since_swap` seconds after the last swap.
fn low_food(left: Option<i64>, since_swap: f64) -> LowFood {
    match left {
        Some(n) if n <= 10 && since_swap > 600.0 => LowFood::Swap,
        Some(0) => LowFood::Out,
        _ => LowFood::Fine,
    }
}

impl<S: FrameSource + InputTarget> Bot<S> {
    fn thieving_cfg(&self) -> Value {
        self.cfg.rest.get("thieving").cloned().unwrap_or(Value::Object(Default::default()))
    }

    fn thieving_num(&self, key: &str, default: f64) -> f64 {
        self.thieving_cfg().get(key).and_then(Value::as_f64).unwrap_or(default)
    }

    /// The Thieving header's HP and food, the food count checked against the game's save. The chest icon
    /// in front of the count can read as a digit: 1,145 Glowfin came back as "81143" (2026-12-06). The
    /// save is up to a minute old, so a lower read (food eaten since) stands.
    pub(crate) fn thief_vitals(&mut self) -> Result<Vitals> {
        let mut v = self.g.read_vitals()?;
        if let Some(saved) = self.slot_food("Thieving")
            && v.food_count.is_none_or(|n| n > saved + 50)
        {
            // Once per pair of readings: the same misread came every look (10,000 lines in two days).
            if v.food_count.is_some() && self.thief.food_note != (v.food_count, saved) {
                self.thief.food_note = (v.food_count, saved);
                info!("thieving: header reads {:?} food, the save says {saved} - taking the save", v.food_count);
            }
            v.food_count = Some(saved);
        }
        // HP not read off the page: the save has it, up to some 10 s old (max HP is 10 per Hitpoints level).
        if v.hp.is_none() {
            self.read_save(0.0);
            let hp = self.save.as_ref().filter(|s| now() - s.header.written_unix < 20.0).and_then(|s| s.hp().ok());
            if let (Some(hp), Some(level)) = (hp, self.levels.get("Hitpoints"))
                && hp > 0
            {
                (v.hp, v.hp_max) = (Some(hp as i64), Some(*level as i64 * 10));
                debug!("thieving: HP not read, the save says {hp}");
            }
        }
        Ok(v)
    }

    /// Keep the measured HP bar ends in the state file.
    pub(crate) fn sync_bar_extent(&mut self) {
        let now: BTreeMap<_, _> = self.g.bar_extent.iter().map(|(k, v)| (k.clone(), *v)).collect();
        if now != self.rs.bar_extent {
            self.rs.bar_extent = now;
            self.save_state();
        }
    }

    /// Foods to equip, best healing first: at least `need` cooked, and not missing from the bank in the
    /// last hour. The Cooking page counts food in the slots too, and a food that ran out once stayed in
    /// the list: Salmon and Pike were tried while Sardine (334) and Beef (629) waited.
    pub(crate) fn food_choices(&mut self, need: i64) -> Result<Vec<(i64, String)>> {
        if self.rs.food.is_empty() || now() - self.thief.food_read_at > 600.0 {
            self.read_food()?;
            self.thief.food_read_at = now();
        }
        let t = now();
        let mut out: Vec<(i64, String)> = self
            .rs
            .food
            .iter()
            .filter(|(name, (stock, _))| {
                stock.unwrap_or(0) >= need && t - self.rs.food_missing.get(*name).copied().unwrap_or(0.0) > 3600.0
            })
            .map(|(name, (_, heals))| (heals.unwrap_or(0), name.clone()))
            .collect();
        out.sort_by(|a, b| b.cmp(a));
        Ok(out)
    }

    pub(crate) fn note_food_missing(&mut self) {
        if let Some(name) = self.g.bank_missing().map(String::from) {
            self.rs.food_missing.insert(name, now());
        }
    }

    /// Eat before starting: after a fight that ended at 6 of 320 HP the first hit could end the next one.
    /// Eats up to `eat_up_to` of max HP (the game's auto-eat does the rest). Thieving and Combat alike.
    pub(crate) fn eat_up(&mut self, mut v: Vitals, page: HpPage) -> Result<Vitals> {
        let what = match page {
            HpPage::Thieving => "thieving",
            HpPage::Combat => "combat",
        };
        let up_to = self.num("eat_up_to", 0.6);
        let Some(limit) = v.hp_max.map(|m| m as f64 * up_to) else { return Ok(v) };
        let (mut eaten, mut duds) = (0, 0);
        while v.hp.is_some_and(|hp| (hp as f64) < limit) && v.food_count.unwrap_or(0) > 0 && eaten < 10 {
            let before = v.hp.unwrap_or(0);
            let ate = match page {
                HpPage::Thieving => self.g.eat(true)?,
                HpPage::Combat => self.g.combat_eat()?,
            };
            if !ate || self.g.dry_run {
                break;
            }
            eaten += 1;
            self.thief.eats += 1;
            sleep(Duration::from_millis(500));
            v = match page {
                HpPage::Thieving => self.thief_vitals()?,
                HpPage::Combat => self.fight_vitals()?,
            };
            duds = if v.hp.is_some_and(|hp| hp <= before) { duds + 1 } else { 0 };
            if duds >= 3 {
                // Eating that does not heal means no food is left, whatever the header count says: on
                // 2026-12-05 the bot ate ten times at 169/400, started a stall, and the character died.
                warn!("{what}: ate {duds} times without healing (HP {:?}) - no food left", v.hp);
                v.food_count = Some(0);
                break;
            }
        }
        if eaten > 0 {
            info!("{what}: ate {eaten} before starting, HP {:?}/{:?}", v.hp, v.hp_max);
        }
        match page {
            HpPage::Thieving => self.thief.vitals = Some(v),
            HpPage::Combat => self.combat.vitals = Some(v),
        }
        Ok(v)
    }

    /// The opponent hits harder than the auto-eat line: one hit can go past it. From then on the Auto Eat
    /// upgrades in the Shop get priority (for a week after the last such fight).
    fn note_auto_eat_short(&mut self, max_hit: i64, auto: i64) {
        let t = now();
        let who = if self.target_name.is_empty() { self.current().skill.clone() } else { self.target_name.clone() };
        let first = self.rs.auto_eat_short.as_ref().is_none_or(|a| t - a.t > 7.0 * 86400.0);
        if first || self.rs.auto_eat_short.as_ref().is_some_and(|a| a.who != who) {
            let text = format!(
                "{who} hits up to {max_hit}, auto-eat only starts at {auto} HP: Auto Eat upgrades get priority in the Shop"
            );
            self.event("warn", &text);
        }
        self.rs.auto_eat_short = Some(AutoEatShort { t, who, max_hit, auto });
        self.save_state();
    }

    /// HP under which the bot eats itself, next to the game's own auto-eat.
    pub(crate) fn backup_eat_limit(&mut self, v: &Vitals, eat_below_pct: f64) -> Result<f64> {
        let hp_max = v.hp_max.unwrap_or(0);
        let (mut auto, mut max_hit) = self.g.hp_markers(v.hp, hp_max)?;
        self.sync_bar_extent();
        // The markers are a fraction of the bar times max HP: a max HP read as 4700 for 470 put the auto-eat line
        // at 1142 (2026-12-14, Evil Plant). Past 60% of max HP is a misread, and another line than the last one
        // has to come back a few looks in a row, up or down (`settle_line`).
        if let Some(a) = auto
            && hp_max > 0
            && a * 10 > hp_max * 6
        {
            debug!("HP bar: auto-eat read at {a} of {hp_max} - ignored");
            auto = None;
        }
        auto = auto.map(|a| {
            let read = exact_auto_line(a, hp_max);
            let line = settle_line(self.thief.auto_line, &mut self.thief.line_seen, read, hp_max);
            if line != read {
                debug!("HP bar: auto-eat read at {read}, the line stays at {line} until it comes back");
            }
            line
        });
        // A fight that only looked too strong because of a misread line gives the Shop's Auto Eat no priority.
        if let Some(a) = auto
            && self.rs.auto_eat_short.as_ref().is_some_and(|s| s.auto < a && s.max_hit < a)
        {
            self.rs.auto_eat_short = None;
            self.save_state();
        }
        if auto.is_some_and(|a| a > 0) {
            self.thief.auto_line = auto;
            if self.rs.auto_line != auto {
                self.rs.auto_line = auto;
                self.save_state();
            }
        } else if self.thief.auto_line.is_some_and(|a| hp_max == 0 || a < hp_max) {
            // The white auto-eat line is missed every other look (Evil Plant, 2026-12-12): the limit then fell
            // from 104 to 12 HP and the log flipped every second. The line follows the food, not the look.
            auto = self.thief.auto_line;
        }
        // The max-hit marker is not always read: at a Crafting Stall it came back as None, the limit fell to
        // the auto-eat line (97 of 400), and a hit of up to 109 killed the character (2026-12-06 09:42). A
        // target's max hit does not change: keep the highest one seen for it (not one near max HP: a misread).
        // The status bar detail is not always the target's plain name: match it, and the target the bot
        // started, against the names already known. With no key the limit fell back to 60% of max HP
        // (2026-12-06: eating at 234/400 at the Craftsman, max hit 53).
        let detail = self.status.as_ref().map(|s| s.detail.clone()).unwrap_or_default();
        // In a fight the target is the monster the save names; the status bar is cut there ("IL", "Damage:").
        let fight = self.current().skill == "Combat" && !self.target_name.is_empty();
        let names = if fight { vec![self.target_name.clone()] } else { vec![detail, self.target_name.clone()] };
        let key = max_hit_key(&self.rs.max_hits, &names);
        if !key.is_empty() {
            match max_hit {
                Some(m) if m > 0 => {
                    let known = self.rs.max_hits.get(&key).copied().unwrap_or(0);
                    if m > known && (hp_max == 0 || (m as f64) < hp_max as f64 * 0.6) {
                        self.rs.max_hits.insert(key.clone(), m);
                        self.save_state();
                    } else if known > m {
                        max_hit = Some(known); // a lower read (9 against Evil Plant's 11) is not the max hit
                    }
                }
                _ => {
                    if let Some(&m) = self.rs.max_hits.get(&key) {
                        max_hit = Some(m);
                    }
                }
            }
        }
        if auto.is_none() && max_hit.is_none() {
            if self.thief.last_markers != Some((None, None)) {
                self.thief.last_markers = Some((None, None));
                info!("HP bar: no markers read for {key:?} -> the bot eats below {eat_below_pct:.0}%");
            }
            return Ok(hp_max as f64 * eat_below_pct / 100.0); // no markers read: the old percentage
        }
        let mut limit = (auto.unwrap_or(0) as f64).max((max_hit.unwrap_or(0) as f64 * 1.1).round());
        if let (Some(a), Some(m)) = (auto, max_hit)
            && a > 0
            && m >= a
        {
            self.note_auto_eat_short(m, a);
            // The game's auto-eat cannot catch a hit that goes from above its line to 0, and HP also drops
            // between two looks: a Crafting Stall (max hit 109, auto-eat 98) left HP at 101-117 of 400 six
            // times in ten minutes. Keep a hit and a half in hand.
            limit = limit.max((m as f64 * 1.6).round());
            // A stall turn on a stall not seen before learns its max hit only here: Capital Seed Stall (135,
            // auto-eat 103) ran on for four more minutes, HP down to 103 of 400. Leave the stall turn now.
            if let Some((mode, _, stall)) = self.rs.thief_phase.clone()
                && mode == "stall"
                && !key.is_empty()
                && same_item(&key, if stall.is_empty() { &key } else { &stall }, 0.85)
            {
                warn!("thieving: {key} hits up to {m}, over the auto-eat line {a} - ending the stall turn");
                self.rs.thief_phase = Some(("npc".into(), now(), String::new()));
                self.save_state();
                self.verify = true; // the next tick picks the best NPC; stall_turn now leaves this stall out
            }
        }
        let moved = markers_moved(self.thief.last_markers, (auto, max_hit));
        if moved {
            self.thief.last_markers = Some((auto, max_hit));
            info!("HP bar: auto-eat at {auto:?}, max hit {max_hit:?} -> the bot eats below {limit}");
        }
        Ok(limit)
    }

    /// Thieving costs HP: only with enough food equipped; equip the best cooked food if needed.
    pub(crate) fn start_thieving(&mut self, step: &Step) -> Result<bool> {
        let need = self.thieving_num("min_food", 20.0) as i64;
        if !self.g.open_skill("Thieving")? {
            return Ok(false);
        }
        let mut v = self.thief_vitals()?;
        for _ in 0..2 {
            // A low count is read again before a trip to the bank.
            if v.food_count.unwrap_or(0) >= need {
                break;
            }
            sleep(Duration::from_millis(600));
            let again = self.thief_vitals()?;
            if again.food_count.unwrap_or(0) > v.food_count.unwrap_or(0) {
                v = again;
            }
        }
        self.thief.vitals = Some(v);
        self.thieving_fed(step, v, need, true)
    }

    /// Equip food when short, eat up, then pick and start the target (the rest of `start_thieving`).
    fn thieving_fed(&mut self, step: &Step, mut v: Vitals, need: i64, retry: bool) -> Result<bool> {
        if v.food_count.unwrap_or(0) < need {
            // The Cooking page counts food in the slots too: all Trout sat in the Combat slot and the bank
            // had none ("Trout not found"). Try the next food then.
            let choices = self.food_choices(need)?;
            for (heals, name) in choices.into_iter().take(6) {
                info!("thieving: {} food equipped, need {need} -> equip {name} (+{heals} HP)", v.food_count.unwrap_or(0));
                self.g.equip_food(&name, "Thieving")?;
                self.note_food_missing();
                if !self.g.open_skill("Thieving")? {
                    return Ok(false);
                }
                v = self.thief_vitals()?;
                if v.food_count.unwrap_or(0) >= need || self.g.bank.food_already_equipped {
                    break;
                }
            }
        }
        if v.food_count.unwrap_or(0) < need && self.g.bank.food_already_equipped {
            info!("thieving: the header reads {:?} food but the bank says it is equipped - going on", v.food_count);
            v.food_count = Some(need);
        }
        if v.food_count.unwrap_or(0) < need {
            self.skip_reason = format!("Thieving needs {need} food, {} equipped", v.food_count.unwrap_or(0));
            return Ok(false);
        }
        v = self.eat_up(v, HpPage::Thieving)?;
        if v.food_count == Some(0) {
            self.stop_thieving();
            if retry {
                // The header showed food that is not there (an empty slot read as "80"), so the count never
                // asked for new food and Thieving was skipped every round with 700 Glowfin in the bank.
                info!("thieving: the header count was wrong - equipping food");
                return self.thieving_fed(step, v, need, false);
            }
            self.skip_reason = "no food left (eating did not heal)".into();
            return Ok(false);
        }
        if let (Some(hp), Some(hp_max)) = (v.hp, v.hp_max)
            && hp >= hp_max
        {
            self.g.hp_markers(v.hp, hp_max)?; // full HP: measure the bar for the auto-eat markers
            self.sync_bar_extent();
        }
        // The row's target: "auto" (most xp at the minimum chance), "safest" (highest chance), "min 70%" (own
        // minimum) or an NPC by name ("Herbalist").
        let want = step.target.clone().unwrap_or_default().trim().to_string();
        let own_min = MIN_TARGET.captures(&want).and_then(|c| c[1].parse::<f64>().ok());
        let min_success = own_min.unwrap_or_else(|| self.thieving_num("min_success", 50.0));
        let lower = want.to_lowercase();
        let named = !matches!(lower.as_str(), "auto" | "best" | "uniques");
        if lower == "safest" || (!want.is_empty() && own_min.is_none() && named) {
            self.best_thieving_location(min_success)?; // keeps the survey fresh
            let spots = &self.rs.thief_survey.spots;
            let (loc, npc, floor) = if lower == "safest" {
                let pick = spots
                    .iter()
                    .flat_map(|(loc, npcs)| {
                        npcs.iter().filter_map(move |(n, s, x, _)| s.map(|s| (s, x.unwrap_or(0), loc.clone(), n.clone())))
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
                match pick {
                    Some((_, _, loc, n)) => (Some(loc), n, 0.0),
                    None => (None, String::new(), 0.0),
                }
            } else {
                let loc = spots.iter().find(|(_, npcs)| npcs.iter().any(|(n, ..)| similar(n, &want) >= 0.85)).map(|(l, _)| l.clone());
                (loc, want.clone(), self.thieving_num("npc_min_success", 30.0))
            };
            let name = match loc {
                Some(loc) if self.g.go_thieving_location(&loc)? => self.g.start_thieving_npc(&npc, floor)?,
                _ => None,
            };
            self.target_name = name.clone().unwrap_or_default();
            if name.is_none() {
                self.skip_reason = format!("Thieving: {want} not found (or under {floor}%)");
            }
            return Ok(name.is_some());
        }
        if own_min.is_none()
            && self.g.farm.seedless_tabs.contains("Herbs")
            && let Some((loc, npc, floor)) = herb_seed_target(&self.thieving_cfg())
            && self.g.go_thieving_location(&loc)?
            && let Some(name) = self.g.start_thieving_npc(&npc, floor)?
        {
            // Herb seeds are sold nowhere; the Herbalist drops them. Riskier than the usual minimum: the
            // backup eating (auto-eat line, 1.1x the max hit) and the HP watch handle the failures.
            self.target_name = name.clone();
            let doing = format!("Thieving: {name}");
            if self.announced != doing {
                self.announced = doing;
                self.event("activity", &format!("Thieving the {name} for herb seeds (the herb plots are empty)"));
            }
            return Ok(true);
        }
        if lower == "uniques" {
            // The user wants every NPC's unique, not 28 of one (Craftsman's Monocle): the safe target with a
            // Toolbelt unique not found yet and the most xp per second; none left -> the usual best xp.
            if let Some((loc, npc, missing)) = self.unique_target(min_success, v.hp_max)?
                && self.g.go_thieving_location(&loc)?
                && let Some(name) = self.g.start_thieving_npc(&npc, min_success)?
            {
                self.target_name = name.clone();
                if self.thief.unique_noted != name {
                    self.thief.unique_noted = name.clone();
                    self.event("activity", &format!("Thieving: {name} in {loc} for {} (not found yet)", missing.join(", ")));
                }
                return Ok(true);
            }
        }
        let others = self.best_thieving_location(min_success)?;
        if let Some((loc, stall)) = self.stall_turn() {
            if self.g.go_thieving_location(&loc)? {
                let floor = self.thieving_num("stall_min_success", 40.0);
                if let Some(name) = self.g.start_thieving_npc(&stall, floor)? {
                    self.target_name = name;
                    return Ok(true);
                }
            }
            self.rs.thief_phase = Some(("npc".into(), now(), String::new())); // the stall would not start
            self.save_state();
        }
        // The survey's pick by name: a fresh read of the page can miss the "+xp" under the portraits (at a
        // narrow window the sidebar covers them), and the plain start then fell back to the last card.
        let stun = self.thieving_num("stun_seconds", 3.0);
        let mut name = match self.thief.best.clone() {
            // A stall that would not start leaves its own location open: go back first.
            Some((loc, npc)) if self.g.go_thieving_location(&loc)? => self.g.start_thieving_npc(&npc, min_success)?,
            _ => None,
        };
        let avoid = self.thief_too_strong();
        if name.is_none() {
            name = self.g.start_thieving(min_success, stun, &avoid)?;
        }
        for loc in others.iter().take(2) {
            // The best location read nothing safe this time: try the next ones instead of skipping
            // Thieving with food in the bank.
            if name.is_some() {
                break;
            }
            info!("thieving: nothing safe read here - trying {loc}");
            if self.g.go_thieving_location(loc)? {
                name = self.g.start_thieving(min_success, stun, &avoid)?;
            }
        }
        self.target_name = name.clone().unwrap_or_default();
        if name.is_none() {
            // Not a failure that three tries can fix: move on in the rotation at once.
            self.skip_reason = format!("no Thieving target with a success chance of {min_success:.0}% or more");
        }
        Ok(name.is_some())
    }

    /// xp and seconds of a target: as read, else as read before. They are fixed per NPC, but at a narrow
    /// game window the sidebar covers the "+xp" under the portraits: a survey then gave every NPC "+?",
    /// rate 0, and a stall won (Market Seed Stall 2.65 xp/s over Craftsman 4.10).
    fn thief_xp_of(&mut self, t: &ThiefTarget) -> (Option<i64>, Option<f64>) {
        let known = self
            .rs
            .thief_xp
            .get(&t.name)
            .or_else(|| self.rs.thief_xp.iter().find(|(n, _)| similar(n, &t.name) >= 0.9).map(|(_, v)| v))
            .copied();
        let mut read = t.xp.filter(|&x| x != 0);
        // A misread "+xp" once gave Citizen 7111 and Bandit 2311 (real: single and low double digits), and
        // the bot thieved from Citizen for half an hour at "2495 xp/s". No target gives over THIEF_XP_MAX,
        // and a read more than three times the known value is a misread too.
        if let Some(r) = read {
            let known_xp = known.and_then(|k| k.0).filter(|&k| k != 0);
            if r > THIEF_XP_MAX || known_xp.is_some_and(|k| r > 3 * k) {
                info!("thieving: {} +{r} xp read - ignored (known {known_xp:?})", t.name);
                read = None;
            }
        }
        let xp = read.or_else(|| known.and_then(|k| k.0).filter(|&k| k <= THIEF_XP_MAX));
        let secs = t.seconds.or_else(|| known.and_then(|k| k.1));
        if read.is_some() {
            self.rs.thief_xp.insert(t.name.clone(), (xp, secs));
        }
        (xp, secs)
    }

    /// Surveyed targets whose max hit (the game's data, or seen on the HP bar) reaches 0.9x the auto-eat line: two hits
    /// between two looks can kill. Only a target named in the rotation still goes there.
    fn thief_too_strong(&mut self) -> Vec<String> {
        let game = self.thief.game.get();
        let line = self
            .thief
            .auto_line
            .map(|a| a as f64)
            .unwrap_or_else(|| self.g.combat.hp_max_seen.unwrap_or(0) as f64 * 0.25);
        if line <= 0.0 {
            return Vec::new();
        }
        let hit_of = |n: &String| {
            let known = game.thieving.iter().max_by(|a, b| similar(a.0, n).total_cmp(&similar(b.0, n)));
            let data = known.filter(|(k, _)| similar(k, n) >= 0.9).and_then(|(_, d)| d.damage).unwrap_or(0.0) as i64;
            data.max(self.rs.max_hits.get(n).copied().unwrap_or(0))
        };
        let names = self.rs.thief_survey.spots.values().flatten().map(|(n, ..)| n);
        names.filter(|n| hit_of(n) as f64 >= line * 0.9).cloned().collect()
    }

    /// Go to the location whose best safe target gives the most xp per second. Every location is looked
    /// at again every few hours and after a Thieving level-up; in between the last survey decides.
    /// Returns the other locations with a safe target, best first (fallbacks).
    fn best_thieving_location(&mut self, min_success: f64) -> Result<Vec<String>> {
        let level = self.levels.get("Thieving").copied();
        let survey = &self.rs.thief_survey;
        if survey.spots.is_empty() || now() - survey.t > SURVEY_SECONDS || survey.level != level || survey.v != SURVEY_V {
            let names: Vec<String> = self.g.thieving_locations()?.into_iter().map(|(n, _)| n).collect();
            let old = self.rs.thief_survey.spots.clone();
            let names = with_known_locations(names, old.keys());
            let mut spots = BTreeMap::new();
            let mut reached_all = true;
            for name in names {
                if self.g.go_thieving_location(&name)? {
                    // Already there: the switch returns at once and leaves the panel open over the cards.
                    self.g.close_thieving_locations()?;
                    let mut found = self.g.thieving_targets("")?;
                    if found.is_empty() {
                        sleep(Duration::from_millis(800)); // the page can still be drawing
                        found = self.g.thieving_targets("")?;
                    }
                    let mut read = Vec::new();
                    for t in &found {
                        let (xp, secs) = self.thief_xp_of(t);
                        read.push((t.name.clone(), t.success, xp, secs));
                    }
                    let missed = keep_known(&mut read, old.get(&name).map_or(&[], Vec::as_slice));
                    if !missed.is_empty() {
                        info!("thieving: not read in {name} this time, kept from before: {}", missed.join(", "));
                        self.g.keep_picture("thieving_targets_missed.png");
                    }
                    spots.insert(name, read);
                } else {
                    reached_all = false;
                    if let Some(before) = old.get(&name).filter(|v| !v.is_empty()) {
                        spots.insert(name, before.clone()); // the switch was not confirmed: keep the last reading
                    }
                }
            }
            if !spots.is_empty() {
                let text = spots
                    .iter()
                    .map(|(loc, npcs)| {
                        let list = npcs
                            .iter()
                            .map(|(n, s, x, _)| {
                                format!("{n} {:.0}% +{}", s.unwrap_or(0.0), x.map_or("?".into(), |x| x.to_string()))
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("{loc}: {list}")
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                info!("thieving: {text}");
                // With a location out of reach this round is looked at again soon, not in three hours.
                let t = if reached_all { now() } else { now() - SURVEY_SECONDS + SURVEY_AGAIN };
                self.rs.thief_survey = ThiefSurvey { t, level, spots, v: SURVEY_V };
                self.save_state();
            }
        }
        let stun = self.thieving_num("stun_seconds", 3.0);
        let avoid = self.thief_too_strong();
        let (best, others) = rank_survey(&self.rs.thief_survey, min_success, stun, &avoid);
        self.thief.best = None;
        if let Some((rate, loc, npc)) = best {
            info!("thieving: best target {npc} in {loc} ({rate:.2} xp/s)");
            if self.g.go_thieving_location(&loc)? {
                self.thief.best = Some((loc, npc));
            }
        }
        Ok(others)
    }

    /// For the Thieving target "uniques": (location, name, [missing uniques]) of the surveyed target with at
    /// least `min_success` whose Toolbelt unique (Fisherman's Raincoat) the save has never seen, the most xp per
    /// second first. A target whose max hit reaches 0.9x the auto-eat line is left out.
    fn unique_target(&mut self, min_success: f64, hp_max: Option<i64>) -> Result<Option<(String, String, Vec<String>)>> {
        self.best_thieving_location(min_success)?; // keeps the survey fresh
        let game = self.thief.game.get();
        let data = &game.thieving;
        self.read_save(600.0);
        let Some(save) = self.save.as_ref().filter(|s| s.header.age_seconds() < 24.0 * 3600.0) else {
            info!("thieving: uniques unknown (no save) - best xp");
            return Ok(None);
        };
        if data.is_empty() {
            info!("thieving: uniques unknown (no game data yet) - best xp");
            return Ok(None);
        }
        let line = self
            .thief
            .auto_line
            .map(|a| a as f64)
            .unwrap_or_else(|| hp_max.or(self.g.combat.hp_max_seen).unwrap_or(0) as f64 * 0.25);
        let stun = self.thieving_num("stun_seconds", 3.0);
        let mut best: Option<(f64, String, String, Vec<String>)> = None;
        let mut risky = Vec::new();
        for (loc, npcs) in &self.rs.thief_survey.spots {
            for (n, s, x, secs) in npcs {
                let Some(s) = s.filter(|s| *s >= min_success) else { continue };
                let Some((key, info)) = data.iter().max_by(|a, b| similar(a.0, n).total_cmp(&similar(b.0, n))) else {
                    continue;
                };
                if similar(key, n) < 0.9 {
                    continue;
                }
                let missing: Vec<&String> = info.uniques.iter().filter(|u| !save.ever_had(u)).collect();
                if missing.is_empty() {
                    continue;
                }
                let hit = (info.damage.unwrap_or(0.0) as i64).max(self.rs.max_hits.get(n).copied().unwrap_or(0));
                if line > 0.0 && hit as f64 >= line * 0.9 {
                    risky.push(format!("{n} ({hit})"));
                    continue;
                }
                let xp = x.or(info.xp.map(|v| v as i64));
                let seconds = secs.or(Some(info.interval.unwrap_or(3000.0) / 1000.0));
                let rate = thief_rate(s, xp, seconds, stun);
                if best.as_ref().is_none_or(|b| rate > b.0) {
                    let names = missing.iter().map(|u| melvor_save::display_name(u)).collect();
                    best = Some((rate, loc.clone(), n.clone(), names));
                }
            }
        }
        let mut summary = match &best {
            Some((_, loc, n, names)) => format!("{n} in {loc} for {}", names.join(", ")),
            None => "none left within reach".into(),
        };
        if !risky.is_empty() {
            summary += &format!("; max hit too high: {}", risky.join(", "));
        }
        if summary != self.thief.unique_summary {
            info!("thieving uniques: {summary}");
            self.thief.unique_summary = summary;
        }
        Ok(best.map(|(_, loc, n, names)| (loc, n, names)))
    }

    /// The stall to steal from now, or None for the best NPC. Stalls give less xp per second but have loot
    /// of their own, so they get `thieving.stall_share` (0.3) of the Thieving time: turns of `stall_minutes`
    /// (15), the stall visited longest ago first, any stall with at least `stall_min_success` (40%).
    fn stall_turn(&mut self) -> Option<(String, String)> {
        let share = self.thieving_num("stall_share", 0.3);
        let floor = self.thieving_num("stall_min_success", 40.0);
        let stalls: Vec<(String, String)> = self
            .rs
            .thief_survey
            .spots
            .iter()
            .flat_map(|(loc, npcs)| {
                npcs.iter()
                    .filter(|(n, ch, ..)| STALL.is_match(n) && ch.is_some_and(|c| c >= floor))
                    .map(move |(n, ..)| (loc.clone(), n.clone()))
            })
            .collect();
        // A stall whose max hit reaches the auto-eat line can kill between two looks: the Crafting Stall (max hit
        // 108-114, auto-eat 98-103 of 400) killed the character once and left HP at 110 on a later turn.
        let line = self
            .thief
            .auto_line
            .map(|a| a as f64)
            .unwrap_or_else(|| self.g.combat.hp_max_seen.unwrap_or(0) as f64 * 0.25);
        let risky: std::collections::BTreeSet<String> = stalls
            .iter()
            .filter(|(_, n)| line > 0.0 && self.rs.max_hits.get(n).copied().unwrap_or(0) as f64 >= line * 0.9)
            .map(|(_, n)| n.clone())
            .collect();
        let stalls: Vec<(String, String)> = stalls.into_iter().filter(|p| !risky.contains(&p.1)).collect();
        if !risky.is_subset(&self.thief.risky_noted) {
            self.thief.risky_noted.extend(risky.iter().cloned());
            let names: Vec<&str> = risky.iter().map(String::as_str).collect();
            info!("thieving: stalls left out, their max hit reaches the auto-eat line: {}", names.join(", "));
        }
        if share <= 0.0 || stalls.is_empty() {
            return None;
        }
        let t = now();
        let stall_len = self.thieving_num("stall_minutes", 15.0) * 60.0;
        let npc_len = stall_len * (1.0 - share.min(0.95)) / share;
        let (mode, since, name) = self.rs.thief_phase.clone().unwrap_or(("npc".into(), t, String::new()));
        if mode == "stall" {
            if t - since < stall_len {
                return stalls.into_iter().find(|p| p.1 == name);
            }
            self.rs.thief_phase = Some(("npc".into(), t, String::new()));
            self.save_state();
            return None;
        }
        if self.rs.thief_phase.is_none() {
            self.rs.thief_phase = Some(("npc".into(), t, String::new()));
        }
        if t - since < npc_len {
            return None;
        }
        let pick = stalls
            .into_iter()
            .min_by(|a, b| {
                let ra = self.rs.stall_runs.get(&a.1).copied().unwrap_or(0.0);
                let rb = self.rs.stall_runs.get(&b.1).copied().unwrap_or(0.0);
                ra.total_cmp(&rb)
            })
            .unwrap();
        self.rs.stall_runs.insert(pick.1.clone(), t);
        self.rs.thief_phase = Some(("stall".into(), t, pick.1.clone()));
        self.save_state();
        let text = format!("Thieving: {} in {} for its loot ({:.0} min)", pick.1, pick.0, stall_len / 60.0);
        self.event("activity", &text);
        Some(pick)
    }

    /// While thieving: eat when HP is low, leave when the food is gone. True = left Thieving.
    pub(crate) fn tend_thief(&mut self) -> Result<bool> {
        let eat_below = self.thieving_num("eat_below", 60.0);
        if !self.g.open_skill("Thieving")? {
            return Ok(false);
        }
        let mut v = self.thief_vitals()?;
        for _ in 0..2 {
            // One unreadable look is common; read again before giving up.
            if v.hp.is_some() && v.hp_max.is_some_and(|m| m > 0) {
                break;
            }
            sleep(Duration::from_millis(500));
            v = self.thief_vitals()?;
        }
        self.thief.vitals = Some(v);
        // The count of the save. A turn may start with `min_food` (20) pieces and use 76, and "out of food" waits for three
        // looks at an empty slot: some 40 seconds in which nothing heals, at up to 130 HP a hit.
        let left = self.slot_food("Thieving");
        match low_food(left, now() - self.thief.food_swap_at) {
            LowFood::Fine => {}
            LowFood::Swap => {
                info!("thieving: {} food left -> stopping to put on another food", left.unwrap_or(0));
                self.thief.food_swap_at = now();
                self.thief.food_zero = 0;
                self.stop_thieving();
                return Ok(true); // the next tick starts the step again, which equips a food with enough pieces
            }
            LowFood::Out if self.cfg.rotation.len() > 1 => {
                self.thief.food_zero = 0;
                self.stop_thieving();
                self.next_activity("out of food")?;
                return Ok(true);
            }
            LowFood::Out => {}
        }
        let (Some(mut hp), Some(hp_max)) = (v.hp, v.hp_max.filter(|m| *m > 0)) else {
            self.thief.hp_unread += 1;
            let low_before = self.thief.last_hp_frac.is_some_and(|f| f < eat_below / 100.0);
            if self.thief.hp_unread >= 3 || low_before {
                // HP 22/180 once stayed unread for minutes while Thieving went on: eat blind rather than
                // let the character die. Food is cheap.
                warn!("thieving: HP unreadable {} times -> eat to be safe", self.thief.hp_unread);
                self.g.eat(true)?;
            }
            return Ok(false);
        };
        self.thief.hp_unread = 0;
        self.thief.last_hp_frac = Some(hp as f64 / hp_max as f64);
        let limit = self.backup_eat_limit(&v, eat_below)?;
        let mut eaten = 0;
        while (hp as f64) < limit && v.food_count.unwrap_or(0) > 0 && eaten < 2 {
            info!("thieving: HP {hp}/{hp_max} -> eat");
            let before = hp;
            if !self.g.eat(true)? || self.g.dry_run {
                break;
            }
            eaten += 1;
            self.thief.eats += 1;
            v = self.thief_vitals()?;
            self.thief.vitals = Some(v);
            match v.hp {
                Some(now_hp) => {
                    self.thief.dud_eats = if now_hp <= before { self.thief.dud_eats + 1 } else { 0 };
                    hp = now_hp;
                }
                None => break,
            }
        }
        if self.thief.dud_eats >= 4 {
            // Eating does not heal: the food is gone even if the header still shows a count. HP went 169,
            // 67, 56, 20 and the character died while the bot kept clicking Eat (2026-12-05).
            self.thief.dud_eats = 0;
            warn!("thieving: eating does not heal (HP {:?}/{hp_max}) - no food left, stopping Thieving", v.hp);
            let text = format!("Thieving stopped at {}/{hp_max} HP: eating did not heal, the food is gone", hp);
            self.event("warn", &text);
            self.stop_thieving();
            self.thief.food_zero = 0;
            if self.cfg.rotation.len() > 1 {
                self.next_activity("out of food")?;
            }
            return Ok(true);
        }
        if self.thief.saved_vitals != Some((v.hp, v.food_count)) {
            self.thief.saved_vitals = Some((v.hp, v.food_count));
        }
        self.thief.food_zero = if v.food_count == Some(0) { self.thief.food_zero + 1 } else { 0 };
        if self.thief.food_zero >= 3 && self.cfg.rotation.len() > 1 {
            self.thief.food_zero = 0;
            self.next_activity("out of food")?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Press Stop on the running Thieving target: leaving the page keeps it running in the game.
    pub(crate) fn stop_thieving(&mut self) {
        let result = (|| -> Result<()> {
            let running = self.g.thieving_targets("")?.into_iter().find(|t| t.active && norm(&t.button.text) == "stop");
            if let Some(t) = running {
                self.g.click(&t.button, &format!("stop Thieving ({})", t.name), 0.0, true)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            // Stopping is a safety step; the next activity replaces it anyway.
            warn!("thieving: could not press Stop: {e:#}");
        }
    }

    /// While the user plays: eat during Thieving when HP is low, without leaving their page. Only when the
    /// Thieving page is already open (the header with HP and Eat is there).
    pub(crate) fn emergency_eat(&mut self) {
        let thieving = self.status.as_ref().is_some_and(|st| st.skill.as_deref() == Some("Thieving"));
        if !thieving || self.current().skill != "Thieving" || now() - self.thief.last_emergency < 3.0 {
            return;
        }
        self.thief.last_emergency = now();
        let eat_below = self.thieving_num("eat_below", 60.0);
        let Ok(Some(v)) = self.g.read_vitals_here() else { return };
        if let (Some(hp), Some(hp_max)) = (v.hp, v.hp_max.filter(|m| *m > 0))
            && (hp as f64) < hp_max as f64 * eat_below / 100.0
        {
            info!("thieving: HP {hp}/{hp_max} while you play -> eat");
            if let Err(e) = self.g.eat(false) {
                warn!("thieving: emergency eat failed: {e:#}");
            }
        }
    }
}

/// Where the herb-seed turn steals: `thieving.herb_seeds` {location, npc, min_success}, by default the
/// Herbalist in Farmers Market at 45%. `null`, `false` or `{}` switches the turn off.
fn herb_seed_target(tcfg: &Value) -> Option<(String, String, f64)> {
    let seed = match tcfg.get("herb_seeds") {
        None => return Some(("Farmers Market".into(), "Herbalist".into(), 45.0)),
        Some(Value::Object(o)) if !o.is_empty() => o,
        Some(_) => return None,
    };
    let text = |k: &str, d: &str| seed.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
    let floor = seed.get("min_success").and_then(Value::as_f64).unwrap_or(45.0);
    Some((text("location", "Farmers Market"), text("npc", "Herbalist"), floor))
}

/// The auto-eat line is a round share of max HP (25% at every max HP from 550 to 630); read from the pixels of the bar it
/// moved between 154 and 157 of 630, and a monster with max hit 140 was too strong in one turn and fine in the next.
fn exact_auto_line(read: i64, hp_max: i64) -> i64 {
    if hp_max <= 0 {
        return read;
    }
    let share = read as f64 / hp_max as f64;
    let round = (share * 20.0).round() / 20.0;
    if round > 0.0 && (share - round).abs() <= 0.015 { (hp_max as f64 * round + 1e-6).floor() as i64 } else { read }
}

/// The locations just read plus the ones known before that this read missed: Capital Marketplace was missed once and its four
/// targets were gone from the survey for three hours.
fn with_known_locations<'a>(mut names: Vec<String>, known: impl Iterator<Item = &'a String>) -> Vec<String> {
    if names.is_empty() {
        return names; // the panel did not open at all
    }
    for k in known {
        if !names.iter().any(|n| similar(n, k) >= 0.85) {
            names.push(k.clone());
        }
    }
    names
}

/// Add the targets known from the last survey that this read missed; gives their names. Six of twenty were missed in one
/// round and the Herbalist, the best one, was gone for three hours. Targets never leave a location.
fn keep_known(read: &mut Vec<SurveyTarget>, known: &[SurveyTarget]) -> Vec<String> {
    let missed: Vec<SurveyTarget> = known.iter().filter(|k| !read.iter().any(|r| similar(&r.0, &k.0) >= 0.85)).cloned().collect();
    let names = missed.iter().map(|m| m.0.clone()).collect();
    read.extend(missed);
    names
}

/// Looks in a row that have to show another auto-eat line before it counts.
const LINE_LOOKS: u32 = 4;
/// The same for a lower line. Auto Eat upgrades only raise it, so a lower one is a misread or the end of one: 96 for 160 was
/// read four times in a row and put "Auto Eat upgrades get priority" in the journal.
const LOWER_LINE_LOOKS: u32 = 20;

/// The auto-eat line after a look that read `read`. One misread (64 for 160, 2026-12-28) used to count at once, and the
/// right line was then refused for being more than twice that: for two days every better target was "too strong".
fn settle_line(old: Option<i64>, seen: &mut Option<(i64, u32)>, read: i64, hp_max: i64) -> i64 {
    let near = |a: i64, b: i64| (a - b).abs() <= (hp_max / 40).max(3);
    let Some(old) = old.filter(|o| *o > 0 && !near(*o, read)) else {
        *seen = None;
        return read;
    };
    let looks = seen.filter(|(line, _)| near(*line, read)).map_or(1, |(_, n)| n + 1);
    if looks >= if read < old { LOWER_LINE_LOOKS } else { LINE_LOOKS } {
        *seen = None;
        return read;
    }
    *seen = Some((read, looks));
    old
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_location_not_read_stays_in_the_survey() {
        let known = ["Old Harbour".to_string(), "Upper Market".to_string()];
        let read = |names: &[&str]| with_known_locations(names.iter().map(|n| n.to_string()).collect(), known.iter());
        assert_eq!(read(&["Upper Market", "New Town"]), ["Upper Market", "New Town", "Old Harbour"]);
        assert_eq!(read(&["Upper Markct", "Old Harbour"]), ["Upper Markct", "Old Harbour"]);
        assert!(read(&[]).is_empty());
    }

    #[test]
    fn a_target_not_read_stays_in_the_survey() {
        let t = |n: &str, s: f64| -> SurveyTarget { (n.to_string(), Some(s), Some(10), Some(3.0)) };
        let known = [t("Old Miller", 80.0), t("Village Baker", 90.0)];
        let mut read = vec![t("Village Bakcr", 91.0), t("Fruit Stall", 100.0)];
        assert_eq!(keep_known(&mut read, &known), ["Old Miller"]);
        assert_eq!(read, [t("Village Bakcr", 91.0), t("Fruit Stall", 100.0), t("Old Miller", 80.0)]);
        let mut nothing = Vec::new();
        assert_eq!(keep_known(&mut nothing, &known).len(), 2);
    }

    #[test]
    fn one_misread_does_not_move_the_auto_eat_line() {
        let mut seen = None;
        assert_eq!(settle_line(None, &mut seen, 160, 640), 160);
        // One look at 64, then the right line again.
        assert_eq!(settle_line(Some(160), &mut seen, 64, 640), 160);
        assert_eq!(settle_line(Some(160), &mut seen, 160, 640), 160);
        assert_eq!(seen, None);
        // Four looks at a lower line (2026-12-30) are not enough, twenty are.
        let mut line = 160;
        for look in 1..=20 {
            line = settle_line(Some(line), &mut seen, 96, 640);
            assert_eq!(line, if look < 20 { 160 } else { 96 });
        }
        assert_eq!(seen, None);
        // A new Hitpoints level moves it a little: at once.
        assert_eq!(settle_line(Some(157), &mut seen, 160, 640), 160);
    }

    #[test]
    fn a_wrong_auto_eat_line_heals_by_itself() {
        let (mut line, mut seen) = (64, None);
        for _ in 0..LINE_LOOKS - 1 {
            line = settle_line(Some(line), &mut seen, 160, 640);
            assert_eq!(line, 64);
        }
        assert_eq!(settle_line(Some(line), &mut seen, 160, 640), 160);
        // Different misreads do not add up.
        let mut seen = None;
        for read in [64, 300, 64, 300, 64, 300] {
            assert_eq!(settle_line(Some(160), &mut seen, read, 640), 160);
        }
    }

    #[test]
    fn the_auto_eat_line_is_a_round_share() {
        assert_eq!([151, 154, 157, 160].map(|a| exact_auto_line(a, 630)), [157; 4]);
        assert_eq!((exact_auto_line(143, 580), exact_auto_line(139, 560)), (145, 140));
        assert_eq!((exact_auto_line(170, 630), exact_auto_line(5, 630), exact_auto_line(98, 0)), (170, 5, 98));
    }

    #[test]
    fn a_pixel_is_no_new_marker() {
        assert!(markers_moved(None, (Some(130), Some(2))));
        assert!(!markers_moved(Some((Some(130), Some(2))), (Some(132), Some(2))));
        assert!(markers_moved(Some((Some(130), Some(2))), (Some(132), Some(11))));
        assert!(markers_moved(Some((Some(130), None)), (Some(130), Some(2))));
    }

    #[test]
    fn herb_seed_turn_config() {
        let herbalist = Some(("Farmers Market".to_string(), "Herbalist".to_string(), 45.0));
        assert_eq!(herb_seed_target(&serde_json::json!({})), herbalist);
        assert_eq!(herb_seed_target(&serde_json::json!({"herb_seeds": null})), None);
        assert_eq!(herb_seed_target(&serde_json::json!({"herb_seeds": {}})), None);
        assert_eq!(
            herb_seed_target(&serde_json::json!({"herb_seeds": {"npc": "Gardener", "min_success": 60}})),
            Some(("Farmers Market".to_string(), "Gardener".to_string(), 60.0))
        );
    }

    fn survey() -> ThiefSurvey {
        let mut spots = BTreeMap::new();
        spots.insert(
            "Lowtown".to_string(),
            vec![("Thug".to_string(), Some(100.0), Some(9), Some(3.0)), ("Bandit".to_string(), Some(40.0), Some(30), Some(3.0))],
        );
        spots.insert(
            "Farmers Market".to_string(),
            vec![
                ("Craftsman".to_string(), Some(80.0), Some(20), Some(3.0)),
                ("Cooking Stall".to_string(), Some(100.0), Some(10), Some(6.0)),
            ],
        );
        ThiefSurvey { t: 0.0, level: Some(40), spots, v: SURVEY_V }
    }

    #[test]
    fn best_target_by_rate_with_stun() {
        let (best, others) = rank_survey(&survey(), 50.0, 3.0, &[]);
        let (rate, loc, npc) = best.unwrap();
        assert_eq!((loc.as_str(), npc.as_str()), ("Farmers Market", "Craftsman"));
        assert!((rate - 16.0 / 3.6).abs() < 1e-9);
        assert_eq!(others, vec!["Lowtown".to_string()]);
    }

    #[test]
    fn food_is_changed_before_it_runs_out() {
        assert_eq!(low_food(Some(30), 1e9), LowFood::Fine);
        assert_eq!(low_food(Some(10), 1e9), LowFood::Swap);
        assert_eq!(low_food(Some(0), 1e9), LowFood::Swap);
        assert_eq!(low_food(Some(4), 60.0), LowFood::Fine); // no other food went on: use up what is there
        assert_eq!(low_food(Some(0), 60.0), LowFood::Out);
        assert_eq!(low_food(None, 1e9), LowFood::Fine); // no save: the page's count decides, as before
    }

    #[test]
    fn floor_keeps_risky_targets_out() {
        let (best, _) = rank_survey(&survey(), 90.0, 3.0, &[]);
        assert_eq!(best.unwrap().2, "Thug");
        // One that hits past the auto-eat line is no pick, however much xp it gives.
        let (best, others) = rank_survey(&survey(), 50.0, 3.0, &["Craftsman".to_string()]);
        assert_eq!(best.unwrap().2, "Thug");
        assert_eq!(others, vec!["Farmers Market".to_string()]);
    }

    #[test]
    fn python_survey_loads() {
        let s: ThiefSurvey = serde_json::from_str(
            r#"{"t": 1.5, "level": 47, "spots": {"Lowtown": [["Thug", 100.0, 9, 3.0], ["Bandit", null, null, null]]}, "v": 4}"#,
        )
        .unwrap();
        assert_eq!(s.spots["Lowtown"][1], ("Bandit".to_string(), None, None, None));
    }
}
