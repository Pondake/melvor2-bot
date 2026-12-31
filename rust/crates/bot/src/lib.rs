//! The bot loop, ported from `Bot` in `bot/main.py`: the rotation, turn lengths, standing back for the
//! user, pop-ups and the window's troubles.
//!
//! So far the card skills (Mining, Woodcutting, Astrology), Fishing, the recipe skills (Cooking, Firemaking,
//! Fletching, Runecrafting, Crafting, Herblore, Smithing), Thieving, Agility, Hunting and Combat (melee,
//! Slayer tasks) are started. A fight is never left alone: the errands wait and the bot looks again within
//! about a second. Errands: smelting, farm and ranch, the Shop with selling and goals, the melee armour and
//! weapon, the Ranged set (leather, bow, arrows), containers, Toolbelt gear, the scarecrow and Fireflies in a
//! Jar, and the quest in progress (not its fights).
//! Levels and bank counts come from the game's save file (`melvor-save`) when it can be read.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use melvor_game::grid::grid;
use melvor_game::text::other_item;
use melvor_game::{Game, Status, UserActive, same_item, similar};
use melvor_store::{Config, Step};
use melvor_window::{FrameSource, InputTarget, WindowError, WindowErrorKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

mod activities;
mod armour;
mod combat;
mod farm;
mod feeds;
mod fishing;
pub mod gamedata;
mod gear;
mod inputs;
mod learn;
mod magic;
mod makes;
mod money;
mod quest;
mod ranged;
mod recipes;
mod shop;
mod smithing;
mod steam;
mod supplies;
mod thieving;
pub mod view;

pub use activities::{HuntSurvey, hunt_order};
pub use armour::{ARMOUR_TIERS, ArmourChecked, Weapon, gear_rank};
pub use combat::{FightLog, TooHard, food_budget_spent};
pub use farm::RanchLandState;
pub use makes::{INDEX_SKILLS, RecipeIndex};
pub use recipes::{RECIPE_SKILLS, goal_level, recipe_order};
pub use supplies::{SupplyNote, SupplyState, SupplyTurn};
pub use smithing::{BAR_ORDER, better_bars, ore_for_bar};
pub use thieving::{ThiefSurvey, rank_survey};

/// Skills whose page shows in the status bar while it is open. With Ranching left open by the user a running fight
/// looked ended four times, and starting it again broke it off.
pub const PAGE_SKILLS: &[&str] = &["Farming", "Ranching"];

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Start/stop/pause from outside the loop (hotkeys, the window later).
#[derive(Default)]
pub struct Controls {
    pub stop: AtomicBool,
    pub paused: AtomicBool,
    /// End the current turn at the next tick ("Next activity").
    pub skip: AtomicBool,
    /// "Choose crops": a farm visit with the real mouse now, for plots that wait for seeds (the user's consent).
    pub choose_crops: AtomicBool,
    /// Until when (ms since the epoch) the real mouse counts as allowed by the user, idle or not.
    pub force_real_until: AtomicU64,
}

impl Controls {
    pub fn toggle_pause(&self) {
        let was = self.paused.fetch_xor(true, Ordering::SeqCst);
        info!("{}", if was { "resumed" } else { "paused" });
    }

    /// Sleep up to `seconds`; true when a stop was asked meanwhile.
    pub fn wait(&self, seconds: f64) -> bool {
        let end = std::time::Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        while std::time::Instant::now() < end {
            if self.stop.load(Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100).min(end - std::time::Instant::now()));
        }
        self.stop.load(Ordering::SeqCst)
    }
}

/// Ctrl+Alt+P pause/resume, Ctrl+Alt+Q stop, on a thread of their own (hotkeys belong to a thread).
pub fn hotkeys(ctl: Arc<Controls>) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey};
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};
    std::thread::spawn(move || unsafe {
        let mods = MOD_ALT | MOD_CONTROL | MOD_NOREPEAT;
        if RegisterHotKey(None, 1, mods, 'P' as u32).is_err() || RegisterHotKey(None, 2, mods, 'Q' as u32).is_err() {
            warn!("could not register Ctrl+Alt+P / Ctrl+Alt+Q (in use?)");
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_HOTKEY {
                match msg.wParam.0 {
                    1 => ctl.toggle_pause(),
                    2 => {
                        info!("stop requested (Ctrl+Alt+Q)");
                        ctl.stop.store(true, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
        }
    });
}

/// What the window shows, published by the bot after every tick (the window never calls into the game).
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// "Starting", "Running", "Paused", "Yielding" (the user plays), "Waiting", "Stopped".
    pub state: String,
    /// The rotation: (skill, target, enabled).
    pub steps: Vec<(String, String, bool)>,
    pub idx: usize,
    /// When the current turn began and how long it runs (seconds; 0 = until its goal or for good).
    pub started_at: f64,
    pub duration: f64,
    /// The status bar: skill and what it works on.
    pub skill: Option<String>,
    pub detail: Option<String>,
    pub bank: Option<(u64, u64)>,
    pub gp_hour: Option<i64>,
    /// Gold from the save.
    pub gold: Option<i64>,
    pub levels: BTreeMap<String, u32>,
    /// The newest journal lines, oldest first.
    pub events: Vec<Event>,
    /// Activity -> GP per minute.
    pub gp_rate: BTreeMap<String, f64>,
    /// Why the last step was skipped, if it was.
    pub skip_reason: String,
    pub dry_run: bool,
    /// Per step of the bot's rotation (same order as `steps`): what the bot knows about it.
    pub notes: Vec<Option<StepNote>>,
    /// A quest step the bot leaves to the user ("Action for you").
    pub user_action: Option<String>,
    /// Crops whose plots wait for seeds (the window then offers "Choose crops").
    pub seedless: Vec<String>,
    /// The status card's other facts, the Shop and the Ores tables.
    pub facts: view::Facts,
    /// Per step: the ore a bar step mines first ("Adamantite Ore 12 / 150 (50 for the bars, 100 kept)").
    pub feeds: Vec<Option<String>>,
    /// The Mining turn (skill, target) a bar step does now, before its bars.
    pub sub: Option<(String, String)>,
    /// The supply that gets this turn instead of a rotation step, and the one that gets the next.
    pub supply: Option<SupplyTurn>,
    pub next_supply: Option<String>,
    /// The current step's "until" goal: (item, pieces in the bank, goal).
    pub until: Option<(String, Option<i64>, i64)>,
    /// The supplies list with what is in stock.
    pub supplies: Vec<SupplyNote>,
}

/// What the bot knows about a rotation step, for the window (`Bot::step_note`, Python `step_note`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepNote {
    /// "995 / 3,250", "goal reached: 3,300 / 3,250", "level 5 reached", or the reason of the last skip.
    pub text: String,
    /// Skipped for good until something changes (goal or level reached, helper no longer needed).
    pub done: bool,
    /// When the step was last skipped, for a skip note.
    pub skipped_at: Option<f64>,
}

/// Where the rotation is, for the state file: a restart carries on from here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cycle {
    pub idx: usize,
    pub skill: String,
    #[serde(default)]
    pub target: String,
    pub started_at: f64,
    pub duration: f64,
    /// The Mining turn a bar step was doing, and the inputs that had theirs.
    #[serde(default)]
    pub sub: Option<Step>,
    #[serde(default)]
    pub fed: Vec<String>,
    /// The supply turn (item, step) that ran before the step at `idx`, with the stock it began from.
    #[serde(default)]
    pub supply: Option<(String, Step)>,
    #[serde(default)]
    pub supply_from: Option<i64>,
}

/// A journal line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub t: f64,
    pub kind: String,
    pub text: String,
}

/// What the Rust bot keeps between runs. Its own file while the port is tested next to the Python bot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RustState {
    /// The save format last read, and when the journal last said the save cannot be read.
    #[serde(default)]
    pub save_version: i32,
    #[serde(default)]
    pub save_warned: f64,
    #[serde(default)]
    pub cycle: Option<Cycle>,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub known_targets: BTreeMap<String, Vec<String>>,
    /// Food from the Cooking page: name -> (cooked pieces in the bank, HP per piece).
    #[serde(default)]
    pub food: BTreeMap<String, (Option<i64>, Option<i64>)>,
    /// skill -> recipe -> when it was last started (recipes close in xp take turns).
    #[serde(default)]
    pub recipes_made: BTreeMap<String, BTreeMap<String, f64>>,
    /// "skill|recipe" -> when it did not start (left alone for two hours).
    #[serde(default)]
    pub failed_recipes: BTreeMap<String, f64>,
    /// Every recipe page's recipes: item -> (skill, category).
    #[serde(default)]
    pub recipe_index: RecipeIndex,
    /// The last look at every Hunting location.
    #[serde(default)]
    pub hunt_survey: HuntSurvey,
    /// Hunting: animal -> when it last would not start (passed over for 3 hours). Python keeps this in
    /// memory only; kept here so a restart does not try a hopeless animal again at once.
    #[serde(default)]
    pub hunt_failed: BTreeMap<String, f64>,
    /// Fishing spot -> fish it gives -> raw pieces in the bank (slow to read: kept, refreshed every 3 h).
    #[serde(default)]
    pub fish_table: melvor_game::fishing::FishTable,
    #[serde(default)]
    pub fish_read_at: f64,
    /// Every Fishing spot a survey has read: a location whose tooltip does not show keeps its spots.
    #[serde(default)]
    pub spots: Vec<fishing::KnownSpot>,
    /// The last look at every Thieving location.
    #[serde(default)]
    pub thief_survey: thieving::ThiefSurvey,
    /// Thieving target -> (xp per success, seconds per attempt), as last read (fixed per target).
    #[serde(default)]
    pub thief_xp: BTreeMap<String, (Option<i64>, Option<f64>)>,
    /// ("npc" or "stall", since, stall name): the stall share's clock, in wall time.
    #[serde(default)]
    pub thief_phase: Option<(String, f64, String)>,
    /// Stall -> when it was last stolen from.
    #[serde(default)]
    pub stall_runs: BTreeMap<String, f64>,
    /// When the journal last named the plots waiting for seeds (at most every 3 h, also across restarts: four
    /// restarts in half an hour wrote the same warning four times).
    #[serde(default)]
    pub seed_warned: f64,
    /// When a Ranged or Magic turn last fought each Slayer master's task (the least recent goes next).
    #[serde(default)]
    pub master_runs: BTreeMap<String, f64>,
    /// Own HP bar ends per page (combat, thieving): (left, right, frame width, row y).
    #[serde(default)]
    pub bar_extent: BTreeMap<String, (i32, i32, u32, i32)>,
    /// The auto-eat line last read off the HP bar: a restart forgot it, and the first Ranged turn after one
    /// took Mangrove Mantis (max hit 137 at a line of 139) and ate 7 food in 3 minutes.
    #[serde(default)]
    pub auto_line: Option<i64>,
    /// The last opponent that hit past the auto-eat line.
    #[serde(default)]
    pub auto_eat_short: Option<thieving::AutoEatShort>,
    /// Food -> when the bank search did not find it (passed over for an hour).
    #[serde(default)]
    pub food_missing: BTreeMap<String, f64>,
    /// Thieving target or monster -> the highest max hit seen on the HP bar.
    #[serde(default)]
    pub max_hits: BTreeMap<String, i64>,
    /// Bar -> when it last did not start (rests 2 h).
    #[serde(default)]
    pub smelt_failed: BTreeMap<String, f64>,
    /// When the current smelt hold began, and until when the next smelt waits after a capped hold. Kept so
    /// a restart neither smelts again at once nor gives a running smelt a fresh 20 minutes (Python keeps
    /// both in memory: a restart during a hold held the rotation for another 20 min).
    #[serde(default)]
    pub smelt_since: f64,
    #[serde(default)]
    pub smelt_rest_until: f64,
    /// Arrows put on the Ranged loadout.
    #[serde(default)]
    pub ammo: ranged::AmmoState,
    /// Skill -> when its Fireflies in a Jar went on the Toolbelt (a worn jar leaves the bank).
    #[serde(default)]
    pub jars_on: BTreeMap<String, f64>,
    /// Skill -> when a jar could not go on or could not be made (rests a day).
    #[serde(default)]
    pub jars_locked: BTreeMap<String, f64>,
    /// Item ids any save's bank held (placeholders included): a new id is a new item.
    #[serde(default)]
    pub items_seen: std::collections::BTreeSet<String>,
    /// New items waiting to be looked up in the bank.
    #[serde(default)]
    pub learn_queue: Vec<String>,
    /// Items learned from their bank panel: name -> kind and description.
    #[serde(default)]
    pub item_catalog: BTreeMap<String, learn::CatalogItem>,
    /// Activity ("Woodcutting best Tree") -> GP per minute it brought in.
    #[serde(default)]
    pub gp_rate: BTreeMap<String, f64>,
    /// Activities whose `gp_rate` comes from the game's own GP/hr.
    #[serde(default)]
    pub gp_game_keys: std::collections::BTreeSet<String>,
    /// Gained items whose sale price is not known yet.
    #[serde(default)]
    pub price_queue: Vec<String>,
    /// Item -> when its price could not be read (no Sell block, not found): not queued again for a day.
    #[serde(default)]
    pub price_failed: BTreeMap<String, f64>,
    /// Low-priority step ("Woodcutting best Bush", `every_hours`) -> when it last started.
    #[serde(default)]
    pub step_runs: BTreeMap<String, f64>,
    /// Step -> how often in a row it could not do its work.
    #[serde(default)]
    pub step_fails: BTreeMap<String, supplies::StepFails>,
    /// Item of the supplies list -> what the bot saw of it.
    #[serde(default)]
    pub supplies: BTreeMap<String, SupplyState>,
    /// When the rotation last began a new round, for the supplies warnings.
    #[serde(default)]
    pub supply_round_at: f64,
    /// Farming tab -> gold price of its next plot for sale.
    #[serde(default)]
    pub plot_prices: BTreeMap<String, i64>,
    /// The Ranching overview, land by land.
    #[serde(default)]
    pub ranch_lands: Vec<RanchLandState>,
    /// Price of the next Ranching land for sale.
    #[serde(default)]
    pub land_price: Option<i64>,
    /// The Mill as last seen.
    #[serde(default)]
    pub mill: Option<farm::MillState>,
    /// The Shop errand: last look, price votes, failed purchases, goals done, item prices.
    #[serde(default)]
    pub shop: shop::ShopState,
    /// The quest step seen last.
    #[serde(default)]
    pub quest: Option<quest::QuestMemory>,
    /// A quest step left to the user ("Quest Tree Trimming 2: slay 1 Tainted Treant"), for the window.
    #[serde(default)]
    pub user_action: Option<String>,
    /// The Slayer task as last read: (monster, kills done, kills needed).
    #[serde(default)]
    pub slayer: Option<(String, i64, i64)>,
    /// The Slayer master whose task Melee fights. The task block on the Combat page shows the master fought last,
    /// also by a Ranged or Magic turn.
    #[serde(default)]
    pub melee_master: Option<String>,
    /// Monster -> when and why it was left (ate the food too fast, HP within one hit).
    #[serde(default)]
    pub too_hard: BTreeMap<String, TooHard>,
    /// Loadout -> the staff or wand the bot put on it for Magic ("Ranged" hosts Magic until a "Magic" loadout
    /// exists; the next Ranged turn puts the bow back).
    #[serde(default)]
    pub magic_weapons: BTreeMap<String, String>,
    /// Runes per cast of the selected spell. Kept over a restart: without it running out was noticed four minutes late.
    #[serde(default)]
    pub spell_cost: Vec<(String, i64)>,
    /// Element of the spell -> when the wizard gear for it was last checked on the Magic loadout.
    #[serde(default)]
    pub magic_armour_at: BTreeMap<String, f64>,
    #[serde(default)]
    pub magic_weapon_at: f64,
    /// Weapon type -> stance -> the melee skills it trains, from the stance tooltips.
    #[serde(default)]
    pub stance_map: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// The normal weapon worn.
    #[serde(default)]
    pub weapon: Weapon,
    /// Gear -> level needed to wear it, from its recipe ("Mithril Helmet": 40).
    #[serde(default)]
    pub gear_req: BTreeMap<String, u32>,
    /// Gear -> the skill of that level ("Hard Leather Body": "Ranged").
    #[serde(default)]
    pub gear_req_skill: BTreeMap<String, String>,
    /// The levels of the last armour check.
    #[serde(default)]
    pub armour_checked: Option<ArmourChecked>,
    /// Gear -> when its upgrade last failed (rests a day). Python keeps this in memory only.
    #[serde(default)]
    pub upgrade_failed: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Starting,
    Running,
    Paused,
    Yielding,
    Waiting,
}

/// `minutes` is a number (fixed), [min, max] (random each time) or missing/0 (stay).
pub fn minutes_range(step: &Step) -> (f64, f64) {
    match &step.minutes {
        Some(Value::Array(a)) if !a.is_empty() => {
            let lo = a[0].as_f64().unwrap_or(0.0);
            let hi = a[a.len() - 1].as_f64().unwrap_or(0.0);
            (lo.min(hi), lo.max(hi))
        }
        Some(Value::Number(n)) => {
            let m = n.as_f64().unwrap_or(0.0);
            (m, m)
        }
        _ => (0.0, 0.0),
    }
}

/// With a (nearly) full bank a new kind of item is lost. These only add to stacks that exist already (Mining
/// and Woodcutting on a card done before, Firemaking, Cooking a food already in stock) or rarely give items
/// at all (Astrology).
pub const SAFE_WHEN_FULL: &[&str] = &["Mining", "Woodcutting", "Firemaking", "Cooking", "Astrology"];

/// The card to use while the bank is full: the last one done before that fits the target ("best Tree" keeps
/// to trees, a name keeps to that card). None when no card was done before: its items would have no place.
pub fn known_card(known: &[String], target: &str) -> Option<String> {
    let words: Vec<&str> = target.split_whitespace().collect();
    let first = words.first().map(|w| w.to_lowercase()).unwrap_or_default();
    let kind = if words.len() > 1 && first == "best" { words[1].to_lowercase() } else { String::new() };
    let choosing = ["best", "least", "random"].contains(&first.as_str());
    known
        .iter()
        // 0.9, not 0.8: "Oak Tree" and "Teak Tree" score 0.82.
        .rfind(|n| (kind.is_empty() || n.to_lowercase().contains(&kind)) && (choosing || similar(n, target) >= 0.9))
        .cloned()
}

/// The watchdog: the status bar shows another card than the step started ("Oak Tree" while it wants "Teak
/// Tree"). An icon scrap after the name ("Copper Ore Ill") is no mismatch.
pub fn card_mismatch(want: &str, detail: &str) -> bool {
    // OCR reads "m" as "rn" ("Norrnal Tree"): the watchdog restarted a running Normal Tree for it.
    let squash = |s: &str| s.to_lowercase().replace(' ', "").replace("rn", "m");
    let other = similar(detail, want) < 0.9 || other_item(detail, want);
    !want.is_empty() && !detail.is_empty() && other && !squash(detail).contains(&squash(want))
}

/// "Mining best": a step's skill and target, as the window and the skip notes name it.
pub fn step_key(step: &Step) -> String {
    format!("{} {}", step.skill, step_target(step)).trim().to_string()
}

/// A step's target as the window names it: a Ranged or Magic Combat step by its style.
pub fn step_target(step: &Step) -> String {
    match combat::step_style(step) {
        style @ ("Ranged" | "Magic") if step.skill == "Combat" => style.to_string(),
        _ => step.target.clone().unwrap_or_default(),
    }
}

/// An item's name from its id in the save, a potion's without its tier ("MelvorBase:FishingPotionP1A" -> "Fishing Potion").
pub fn item_name(id: &str) -> String {
    recipes::potion_id_base(id).unwrap_or_else(|| melvor_save::display_name(id))
}

/// The item an "until" step counts: `item`, else its target. A tree card gives logs ("Teak Tree" counts "Teak Log").
pub fn until_item(step: &Step) -> String {
    let item = step.rest.get("item").and_then(Value::as_str).or(step.target.as_deref()).unwrap_or("").trim().to_string();
    if step.skill == "Woodcutting"
        && let Some(base) = item.strip_suffix(" Tree")
    {
        return format!("{base} Log");
    }
    // A Fishing until step counts the raw fish ("Lobster" -> "Raw Lobster"), the item the catch brings in.
    if step.skill == "Fishing" && !item.is_empty() && !item.starts_with("Raw ") {
        return format!("Raw {item}");
    }
    item
}

pub struct Bot<S: FrameSource + InputTarget> {
    pub g: Game<S>,
    pub cfg: Config,
    pub ctl: Arc<Controls>,
    pub state: RunState,
    pub status: Option<Status>,
    pub rs: RustState,
    state_path: Option<PathBuf>,
    pub idx: usize,
    /// The Mining turn of a bar step (`feeds`): it stands in for the step while it runs.
    sub: Option<Step>,
    /// The inputs mined during this visit to the step.
    fed: Vec<String>,
    /// A supply (item, its step) that gets a turn before the rotation step at `idx`.
    supply: Option<(String, Step)>,
    /// The stock and the time it began with, and the supply whose turn is next.
    supply_from: Option<i64>,
    supply_began: f64,
    /// A supply had a real turn and no rotation step has run since.
    rotation_due: bool,
    next_supply: Option<String>,
    /// The upkeep round of a step without an end (`upkeep_round`): when the last one was, and whether one runs now.
    round_at: f64,
    in_round: bool,
    started_at: f64,
    duration: f64,
    picked_start: bool,
    failures: u32,
    skips: usize,
    /// Something was started in this turn.
    worked: bool,
    skip_reason: String,
    quiet_until: f64,
    /// When the full pop-up check last ran (in a fight a quick look stands in for it).
    popup_checked_at: f64,
    verify: bool,
    level: Option<u32>,
    last_reselect: f64,
    target_name: String,
    /// The Agility course this run picked; empty when unknown (after a restart, or its title was not read).
    agility_course: String,
    announced: String,
    /// Skill levels from the save file (or the status bar).
    pub levels: BTreeMap<String, u32>,
    save: Option<melvor_save::Save>,
    save_read_at: f64,
    /// Since when the save cannot be read (0 = it can), and when the log last said so.
    save_failed_since: f64,
    save_warned_at: f64,
    /// The bank's size as the top bar showed it last.
    bank_size: Option<u64>,
    /// When the user last had the game in front with recent input (ms since the epoch), set by a thread.
    pub game_front_at: Arc<AtomicU64>,
    /// Last look at the log count while burning.
    fire_look: f64,
    /// Logs on the Firemaking page as last read (name, pieces), for the window.
    fire_logs: Vec<(String, i64)>,
    /// The smelting errand's memory.
    smithy: smithing::Smithy,
    fishing: fishing::FishingRun,
    thief: thieving::ThiefRun,
    farm: farm::FarmRun,
    /// The Shop errand's memory.
    shop: shop::ShopRun,
    gear: gear::GearRun,
    money: money::MoneyRun,
    /// The last look at the Quests page.
    quest_at: f64,
    /// The Shop and gear rounds run beside this fight (`fight_may_wait`).
    round_in_fight: bool,
    /// The last fight looked at was too strong for them: they run before the next one instead.
    rounds_blocked: bool,
    combat: combat::CombatRun,
    armour: armour::ArmourRun,
    ranged: ranged::RangedRun,
    /// What the window shows, refreshed after every tick.
    pub view: Arc<Mutex<Snapshot>>,
    /// A new config from the window, taken over at the next loop pass (`update_config`).
    pub inbox: Arc<Mutex<Option<Config>>>,
    /// Step key ("Mining best") -> (reason, when) of its last skip, for the window's notes.
    last_skips: BTreeMap<String, (String, f64)>,
    /// The supplies list for the window, and when it was worked out.
    supply_notes: Vec<SupplyNote>,
    supply_notes_at: f64,
    /// Starting and restarting the game.
    launch: steam::GameLaunch,
    /// Since when the status bar shows another card than the step started (the watchdog).
    mismatch_since: Option<f64>,
    /// A target the user picked by hand, kept until the next activity.
    user_pick: String,
    /// (status detail, first seen) of a target that is not the step's while the user played.
    pick_seen: (String, f64),
    /// When the bot last stood back for the user.
    yielded_at: f64,
    /// When vials were last made for Herblore (at most hourly).
    vials_tried: f64,
    /// The all-potions step looked at its stock then.
    potions_look: f64,
}

/// May a supply get a turn now? After a real one not before a rotation step ran: a skipped step (Flax Bush with enough
/// String) does not count, unless every step of the rotation was skipped.
fn supply_may(rotation_due: bool, skips: usize, steps: usize) -> bool {
    !rotation_due || skips >= steps
}

/// A restart is no reason for an upkeep round: the first one comes ten minutes later (seconds, of the hour).
const ROUND_AFTER_START: f64 = 3000.0;

/// Is it time to break off a step without an end for the upkeep? `ends`: the step has a time or a goal of its own, so
/// the rounds and the supplies get their turn when it is over. `every` 0 turns the rounds off.
fn upkeep_due(ends: bool, since_round: f64, ran: f64, every: f64) -> bool {
    !ends && every > 0.0 && since_round >= every && ran >= every.min(600.0)
}

/// `only_while_stock_below` decides whether an until step begins; once it runs, its own goal ends it.
fn past_the_gate(step: &Step, ran: f64) -> bool {
    step.rest.get("until").and_then(Value::as_i64).is_some_and(|n| n > 0) && ran > 5.0
}

/// May the farm have its turn with little to go? A few fish too many do no harm, and a supply of 110 fish counts as "little
/// to go" for its whole turn: a ripe plot waited 25 minutes. Ore and bars stop at what other rows keep, so there it waits.
fn farm_near_the_goal(skill: &str) -> bool {
    skill == "Fishing"
}

/// Thieving and a running fight need the bot on their own page: the long rounds (bank, Shop, gear, quests) wait. A Combat
/// step whose fight has not started yet does not.
/// `beside`: this fight is weak enough to run on alone.
fn errands_wait(step: &str, doing: Option<&str>, beside: bool) -> bool {
    step == "Thieving" || doing == Some("Thieving") || (doing == Some("Combat") && !beside)
}

impl<S: FrameSource + InputTarget> Bot<S> {
    pub fn new(mut g: Game<S>, cfg: Config, ctl: Arc<Controls>, state_path: Option<PathBuf>) -> Self {
        let mut rs: RustState = state_path.as_ref().and_then(|p| melvor_store::load(p).ok()).unwrap_or_default();
        combat::drop_misread_too_hard(&mut rs.too_hard);
        if !rs.recipe_index.items.is_empty() {
            // Requirements read before `same_item` may belong to another tier ("Rune Platebody": 20 was
            // Iron's): keep only items the recipe index knows by that exact name.
            let known = &rs.recipe_index.items;
            rs.gear_req.retain(|k, _| known.contains_key(k));
        }
        g.bar_extent.extend(rs.bar_extent.iter().map(|(k, v)| (k.clone(), *v)));
        let smithy = smithing::Smithy { failed: rs.smelt_failed.clone(), ..Default::default() };
        Self {
            g,
            cfg,
            ctl,
            state: RunState::Starting,
            status: None,
            rs,
            state_path,
            sub: None,
            fed: Vec::new(),
            supply: None,
            supply_from: None,
            supply_began: 0.0,
            rotation_due: false,
            next_supply: None,
            round_at: now() - ROUND_AFTER_START,
            in_round: false,
            idx: 0,
            started_at: 0.0,
            duration: 0.0,
            picked_start: false,
            failures: 0,
            skips: 0,
            worked: false,
            skip_reason: String::new(),
            quiet_until: 0.0,
            popup_checked_at: 0.0,
            verify: false,
            level: None,
            last_reselect: 0.0,
            target_name: String::new(),
            agility_course: String::new(),
            announced: String::new(),
            levels: BTreeMap::new(),
            save: None,
            save_read_at: 0.0,
            save_failed_since: 0.0,
            save_warned_at: 0.0,
            bank_size: None,
            game_front_at: Arc::new(AtomicU64::new(0)),
            fire_look: 0.0,
            fire_logs: Vec::new(),
            smithy,
            fishing: Default::default(),
            thief: Default::default(),
            farm: Default::default(),
            shop: Default::default(),
            gear: Default::default(),
            money: Default::default(),
            quest_at: 0.0,
            round_in_fight: false,
            rounds_blocked: false,
            combat: Default::default(),
            armour: Default::default(),
            ranged: Default::default(),
            view: Default::default(),
            inbox: Default::default(),
            last_skips: BTreeMap::new(),
            supply_notes: Vec::new(),
            supply_notes_at: 0.0,
            launch: Default::default(),
            mismatch_since: None,
            user_pick: String::new(),
            pick_seen: (String::new(), 0.0),
            yielded_at: 0.0,
            vials_tried: 0.0,
            potions_look: 0.0,
        }
    }

    fn num(&self, key: &str, default: f64) -> f64 {
        self.cfg.rest.get(key).and_then(Value::as_f64).unwrap_or(default)
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        self.cfg.rest.get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn tick_seconds(&self) -> f64 {
        self.cfg.tick_seconds.as_ref().and_then(|n| n.as_f64()).unwrap_or(10.0)
    }

    pub fn current(&self) -> &Step {
        self.sub.as_ref().or(self.supply.as_ref().map(|s| &s.1)).unwrap_or(&self.cfg.rotation[self.idx])
    }

    /// Is there something else to go on to: another step, or a supply?
    fn can_switch(&self) -> bool {
        self.cfg.rotation.len() > 1 || self.supply.is_some() || !supplies::supplies(&self.cfg).is_empty()
    }

    pub fn save_state(&self) {
        if let Some(path) = &self.state_path
            && let Err(e) = melvor_store::save(path, &self.rs)
        {
            warn!("state not saved: {e:#}");
        }
    }

    pub fn event(&mut self, kind: &str, text: &str) {
        let mut text = text.to_string();
        if self.g.dry_run {
            text.push_str(" (dry run)");
        }
        info!("[{kind}] {text}");
        self.rs.events.push(Event { t: now(), kind: kind.into(), text });
        let n = self.rs.events.len();
        if n > 400 {
            self.rs.events.drain(..n - 400);
        }
        self.save_state();
    }

    /// Read the game's save now (levels, bank). For the examples; the tick reads it by itself.
    pub fn refresh_save(&mut self) {
        self.read_save(0.0);
    }

    /// The game's save, read again when it is older than `max_age` seconds. Levels follow it.
    fn read_save(&mut self, max_age: f64) {
        if now() - self.save_read_at < max_age {
            return;
        }
        self.save_read_at = now();
        let Some(path) = melvor_save::find_save() else { return };
        match melvor_save::Save::load(&path) {
            Ok(save) => {
                let levels = save.skill_levels();
                let gained = levels_gained(&self.levels, &levels);
                self.levels.extend(levels);
                for text in gained {
                    self.event("level", &text);
                }
                let (version, known) = (save.header.version, save.version_known());
                self.save = Some(save);
                self.save_failed_since = 0.0;
                if self.rs.save_version != version {
                    self.rs.save_version = version;
                    if !known {
                        self.event("warn", &format!("Game update: save format {version} is new, but it reads like the old one"));
                    }
                }
                self.note_new_items();
            }
            Err(e) => {
                // Said once a minute at most: a new save format once filled the log with 110,000 of these.
                let t = now();
                if t - self.save_warned_at > 60.0 {
                    self.save_warned_at = t;
                    warn!("save not read: {e:#}");
                }
                if self.save_failed_since == 0.0 {
                    self.save_failed_since = t;
                } else if t - self.save_failed_since > 600.0 && t - self.rs.save_warned > 12.0 * 3600.0 {
                    self.rs.save_warned = t;
                    self.event("warn", &format!("The save has not been readable for 10 min ({e:#}): counts and levels come from the screen only"));
                }
            }
        }
    }

    /// Pieces of an item in the bank, from the save; None when it cannot be read.
    pub fn bank_count(&mut self, item: &str) -> Option<i64> {
        self.read_save(30.0);
        let save = self.save.as_ref()?;
        let stacks = save.bank().ok()?;
        let best = stacks
            .iter()
            .map(|s| (melvor_save::display_name(&s.item), s))
            .filter(|(n, _)| same_item(n, item, 0.9))
            .map(|(n, s)| (similar(&n, item), s))
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        let name = best.1.item.clone();
        save.bank_count(&name).ok()
    }

    /// Stand back while the user plays: `UserActive` when they used the game moments ago.
    pub fn make_guard(&self) -> Box<dyn FnMut() -> Result<()>> {
        let yield_to_user = self.flag("yield_to_user", true);
        let yield_seconds = self.num("yield_seconds", 20.0);
        let after_leaving = self.num("yield_after_leaving", 3.0);
        let front = self.game_front_at.clone();
        let title = melvor_window::WINDOW_TITLE;
        Box::new(move || {
            if !yield_to_user {
                return Ok(());
            }
            match melvor_window::game_user_idle(title) {
                Some(idle) if idle < yield_seconds => Err(UserActive.into()),
                Some(_) => Ok(()),
                // The user just switched away from the game: a short pause, not the full wait.
                None if now() * 1000.0 - (front.load(Ordering::SeqCst) as f64) < after_leaving * 1000.0 => {
                    Err(UserActive.into())
                }
                None => Ok(()),
            }
        })
    }

    /// May the bot use the real mouse now? Only while the user is away (`real_mouse.idle_minutes`), the
    /// screen is not locked and no other app makes sound. Changes of the answer are logged, not every look.
    pub fn make_real_ok(&self) -> Box<dyn FnMut() -> bool> {
        let rcfg = self.cfg.rest.get("real_mouse");
        let enabled = rcfg.and_then(|r| r.get("enabled")).and_then(Value::as_bool).unwrap_or(true);
        let idle = rcfg.and_then(|r| r.get("idle_minutes")).and_then(Value::as_f64).unwrap_or(2.0) * 60.0;
        let when = melvor_window::desktop::RealWhen::parse(rcfg.and_then(|r| r.get("when")).and_then(Value::as_str).unwrap_or("screens_on"));
        melvor_window::desktop::watch_displays();
        let mut note = String::new();
        let ctl = self.ctl.clone();
        Box::new(move || {
            if !enabled {
                return false;
            }
            let Some(pid) = melvor_window::window_pid(melvor_window::WINDOW_TITLE) else { return false };
            let forced = now() * 1000.0 < ctl.force_real_until.load(Ordering::SeqCst) as f64;
            let (ok, why) = if forced {
                // The user pressed "Choose crops": their consent for this one visit, idle or not.
                if melvor_window::desktop::screen_locked() {
                    (false, "screen locked".to_string())
                } else {
                    (true, "asked for by the user".to_string())
                }
            } else {
                melvor_window::desktop::may_use_real_mouse(pid, idle, when)
            };
            let key = if ok { "ok".to_string() } else { why.split(' ').next().unwrap_or("").to_string() };
            if key != note {
                info!("real mouse {}: {why}", if ok { "allowed" } else { "not now" });
                note = key;
            }
            ok
        })
    }

    /// Background thread: note when the user last had the game in front with recent input.
    pub fn watch_front(&self) {
        let (front, ctl) = (self.game_front_at.clone(), self.ctl.clone());
        let yield_seconds = self.num("yield_seconds", 20.0);
        std::thread::spawn(move || {
            while !ctl.stop.load(Ordering::SeqCst) {
                let real = melvor_window::desktop::REAL_ACTIVE.load(Ordering::SeqCst);
                if !real
                    && let Some(idle) = melvor_window::game_user_idle(melvor_window::WINDOW_TITLE)
                    && idle < yield_seconds
                {
                    front.store((now() * 1000.0) as u64, Ordering::SeqCst);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }

    fn skill_rank(&self, skill: &str) -> Option<u32> {
        if skill == "Combat" {
            return ["Attack", "Strength", "Defence"].iter().filter_map(|s| self.levels.get(*s).copied()).min();
        }
        self.levels.get(skill).copied()
    }

    /// The level a step trains: a Ranged or Magic Combat step goes by that skill, other Combat steps by the
    /// lowest melee skill.
    fn step_rank(&self, step: &Step) -> Option<u32> {
        match (step.skill.as_str(), combat::step_style(step)) {
            ("Combat", "Ranged") => self.levels.get("Ranged").copied(),
            ("Combat", "Magic") => self.levels.get("Magic").copied(),
            _ => self.skill_rank(&step.skill),
        }
    }

    /// How much longer (or shorter) a turn of `step` is than its configured minutes: compared with the
    /// middle level of the rotation, as the square root of the ratio and within 0.6 to 1.6 times.
    pub fn level_factor(&self, step: &Step) -> (f64, Option<u32>) {
        let level = self.step_rank(step);
        let Some(level) = level.filter(|_| self.flag("level_scaling", true)) else { return (1.0, level) };
        let mut ranks: Vec<u32> = self.cfg.rotation.iter().filter(|a| a.is_enabled()).filter_map(|a| self.step_rank(a)).collect();
        ranks.sort_unstable();
        if ranks.len() < 3 {
            return (1.0, Some(level));
        }
        let middle = ranks[ranks.len() / 2] as f64;
        ((middle / level.max(1) as f64).sqrt().clamp(0.6, 1.6), Some(level))
    }

    /// Start the clock for the current activity with a fresh (random) duration.
    fn begin_activity(&mut self) {
        self.flush_turn(); // the last turn's loot and GP/min
        let (lo, mut hi) = minutes_range(self.current());
        self.duration = 0.0;
        self.user_pick.clear(); // a target the user chose by hand holds for one turn only
        if self.current().rest.contains_key("until") && self.sub.is_none() && self.supply.is_none() {
            hi = 0.0; // runs until the bank holds the goal; the tick checks the count
        }
        let (mut factor, mut level) = (1.0, None);
        if hi > 0.0 && self.can_switch() {
            (factor, level) = self.level_factor(&self.current().clone());
            let floor = self.num("min_turn_minutes", 8.0).min(lo);
            let money = self.turn_money_factor();
            self.duration = ((lo + (hi - lo) * fastrand::f64()) * factor * money).max(floor) * 60.0;
        }
        self.started_at = now();
        self.failures = 0;
        self.level = None;
        if self.duration > 0.0 {
            let note = if (factor - 1.0).abs() > 0.01 {
                format!(" (level {}, x{factor:.2})", level.map_or("?".into(), |l| l.to_string()))
            } else {
                String::new()
            };
            info!("{} for {:.0} min{note}", self.current().skill, self.duration / 60.0);
        }
        self.rs.cycle = Some(self.cycle());
        self.save_state();
    }

    fn cycle(&self) -> Cycle {
        let step = &self.cfg.rotation[self.idx];
        Cycle {
            sub: self.sub.clone(),
            fed: self.fed.clone(),
            supply: self.supply.clone(),
            supply_from: self.supply_from,
            idx: self.idx,
            skill: step.skill.clone(),
            target: step.target.clone().unwrap_or_default(),
            started_at: self.started_at,
            duration: self.duration,
        }
    }

    pub fn seconds_to_switch(&self) -> Option<f64> {
        (self.duration > 0.0 && self.started_at > 0.0).then(|| (self.started_at + self.duration - now()).max(0.0))
    }

    /// First tick: carry on at the saved step with the time that was left, or with what the game is
    /// doing if it is in the rotation, else start at the top.
    fn pick_start(&mut self, st: &Status) {
        self.picked_start = true;
        if let Some(c) = self.rs.cycle.clone()
            && let Some(step) = self.cfg.rotation.get(c.idx)
            && step.skill == c.skill
            && step.target.clone().unwrap_or_default() == c.target
        {
            (self.idx, self.started_at, self.duration) = (c.idx, c.started_at, c.duration);
            let parent = c.supply.as_ref().map_or(step, |s| &s.1);
            (self.sub, self.fed) = (c.sub.filter(|_| feeds::has_feeds(parent)), c.fed);
            (self.supply, self.supply_from, self.supply_began) = (c.supply, c.supply_from, c.started_at);
            let left = match self.seconds_to_switch() {
                Some(l) if l <= 0.0 => "its time is up".to_string(),
                Some(l) => format!("{:.0} min left", l / 60.0),
                None => "no time limit".into(),
            };
            match &self.supply {
                Some((item, _)) => info!("resuming the supply {item} ({}), before step {} ({}), {left}", step_key(self.current()), self.idx + 1, c.skill),
                None => info!("resuming the rotation at step {} ({}), {left}", self.idx + 1, c.skill),
            }
            (self.verify, self.failures, self.level) = (true, 0, None);
            self.flush_turn(); // count from here: the rest of a resumed turn had no loot line
            return;
        }
        let skills: Vec<&str> = self.cfg.rotation.iter().map(|a| a.skill.as_str()).collect();
        match st.skill.as_deref().and_then(|s| skills.iter().position(|k| *k == s)) {
            Some(i) if self.flag("start_with_current", true) => {
                self.idx = i;
                info!("game is already doing {}: continuing with it", skills[i]);
                self.verify = true; // same skill is not enough: a better card may be unlocked
            }
            _ => self.idx = 0,
        }
        self.begin_activity();
    }

    /// The rotation goes on: the bars after their ore, else a supply that is short, else the next step.
    fn next_activity(&mut self, reason: &str) -> Result<()> {
        if self.cfg.rotation.len() == 1 && self.sub.is_none() && self.supply.is_none() && self.waiting_supply().is_none() {
            if reason.ends_with("min done") {
                self.begin_activity(); // the only step, and nothing is short: it just goes on
                return Ok(());
            }
        }
        if self.fighting() {
            self.run_from_fight()?; // never leave a fight running unwatched
        }
        self.turn_over(&self.current().clone(), reason);
        self.worked = false;
        if self.sub.take().is_some() {
            // The ore turn of a bar step is over: now the bars, from what came in.
            info!("switch ({reason}) -> {} {}", self.current().skill, step_target(self.current()));
            self.begin_activity();
            return self.try_start();
        }
        self.fed.clear();
        // After a supply turn that took its time a step of the rotation comes first, so the rotation never waits long.
        if let Some((item, _)) = self.supply.take() {
            if self.supply_over(&item, reason) {
                self.rotation_due = true;
                // The supply's own "nothing left to cook" counted as a skipped rotation step. With one step in the rotation
                // that was all of them, so supply followed on supply and Thieving waited for an hour.
                self.skips = 0;
            }
        } else {
            self.idx = (self.idx + 1) % self.cfg.rotation.len();
            if self.idx == 0 {
                self.round_over();
            }
        }
        if supply_may(self.rotation_due, self.skips, self.cfg.rotation.len()) && self.begin_supply() {
            self.supply_began = now();
            self.begin_activity();
            return self.try_start();
        }
        info!("switch ({reason}) -> {}", self.current().skill);
        self.begin_activity();
        self.try_start()
    }

    /// The upkeep of a step without an end. Everything that waits for a turn to be over (the mill, the bank, the Shop,
    /// the gear, a supply that is short) would wait forever: with Thieving as the only step the mill stood empty for two
    /// days. Once an hour the step stops, the rounds that are due run, a supply gets its turn and the step goes on.
    fn upkeep_round(&mut self) -> Result<()> {
        self.round_at = now();
        let step = self.current().clone();
        info!("upkeep: {} stops for the rounds that wait for it", step.skill);
        self.event("activity", "Upkeep: mill, bank, Shop, gear and supplies");
        if step.skill == "Thieving" {
            if self.g.open_skill("Thieving")? {
                self.stop_thieving();
            }
        } else if self.fighting() {
            self.run_from_fight()?;
        }
        self.turn_over(&step, "min done");
        self.in_round = true;
        let done = self.upkeep_errands();
        self.in_round = false;
        if let Err(e) = done {
            // The user came back, or a page did not open: the step first, the rest in ten minutes.
            self.round_at = now() - ROUND_AFTER_START;
            return Err(e);
        }
        info!("upkeep: done after {:.1} min", (now() - self.round_at) / 60.0);
        if self.begin_supply() {
            self.supply_began = now();
        }
        self.begin_activity();
        self.try_start()
    }

    fn upkeep_errands(&mut self) -> Result<()> {
        self.farm_errand()?; // with the mill and the ranch
        self.shop_errand()?;
        self.gear_errand()?;
        self.quest_errand()?;
        self.armour_errand()
    }

    /// The goal of an "until" step, when the bank holds it: (pieces, goal).
    fn until_reached(&mut self, step: &Step) -> Option<(i64, i64)> {
        if recipes::all_potions_step(step) {
            return None; // the step itself picks the short potions and ends when none is left (`tend_potions`)
        }
        let goal = step.rest.get("until").and_then(Value::as_i64)?;
        let item = until_item(step);
        if goal <= 0 || item.is_empty() {
            return None;
        }
        let have = self.bank_count(&item)?;
        (have >= goal).then_some((have, goal))
    }

    fn start_current(&mut self) -> Result<bool> {
        let step = self.current().clone();
        let skill = step.skill.as_str();
        let target = step.target.clone().unwrap_or_else(|| "best".into());
        info!("start activity {}/{}: {skill} {target}", self.idx + 1, self.cfg.rotation.len());
        self.target_name.clear();
        if !step.is_enabled() {
            self.skip_reason = "switched off".into();
            return Ok(false);
        }
        let guard = self.bank_full();
        if guard && !SAFE_WHEN_FULL.contains(&skill) {
            self.skip_reason = format!("bank full: {skill} could bring new kinds of items");
            return Ok(false);
        }
        if let Some(cond) = step.rest.get("only_while_below").and_then(Value::as_array)
            && let (Some(other), Some(goal)) = (cond.first().and_then(Value::as_str), cond.get(1).and_then(Value::as_u64))
            && let Some(level) = self.levels.get(other)
            && *level as u64 >= goal
        {
            self.skip_reason = format!("{other} is level {level}, no longer needed");
            self.last_reselect = now();
            return Ok(false);
        }
        // A low-priority step starts at most once per `every_hours`. Only when the turn begins: a level-up
        // re-check in the middle of the turn found its own start "too recent" and cut the turn short.
        if let Some(every) = step.rest.get("every_hours").and_then(Value::as_f64).filter(|e| *e > 0.0) {
            let last = self.rs.step_runs.get(&step_key(&step)).copied().unwrap_or(0.0);
            if now() - last < every * 3600.0 && last < self.started_at - 5.0 {
                let left = (every * 3600.0 - (now() - last)) / 3600.0;
                self.skip_reason = format!("low priority: again in {left:.1} h");
                self.last_reselect = now();
                return Ok(false);
            }
        }
        if let Some((have, goal)) = self.until_reached(&step) {
            self.skip_reason = format!("{have} {} in the bank, goal {goal} reached", until_item(&step));
            self.last_reselect = now();
            return Ok(false);
        }
        if let Some(cond) = step.rest.get("only_while_stock_below").and_then(Value::as_array)
            && let (Some(item), Some(goal)) = (cond.first().and_then(Value::as_str), cond.get(1).and_then(Value::as_i64))
            && let Some(have) = self.bank_count(item)
            && have >= goal
            && !past_the_gate(&step, now() - self.started_at)
        {
            self.skip_reason = format!("{have} {item} in the bank, enough (goal {goal})");
            self.last_reselect = now();
            return Ok(false);
        }
        if self.sub.is_none() && feeds::has_feeds(&step) {
            if let Some(sub) = self.feed_step(&step) {
                self.sub = Some(sub);
                self.begin_activity();
                return self.start_current();
            }
            if let Some((short, feeds)) = self.step_feeds(&step)
                && feeds::bars_now(short, &feeds) == 0
            {
                let lacks: Vec<&str> = feeds.iter().filter(|f| f.short()).map(|f| f.item.as_str()).collect();
                self.skip_reason = format!("no {} for {target}", lacks.join(" or "));
                self.last_reselect = now();
                return Ok(false);
            }
        }
        let ok = if grid(skill).is_some() {
            let target = if let Some(saving) = self.goal_target(&step, &target) {
                saving // a Shop goal's material, or Normal Logs for the ranch
            } else if skill == "Mining" && target.split_whitespace().next() == Some("smeltable") {
                self.smeltable_ore()?.unwrap_or_else(|| "best Ore Vein".into())
            } else {
                target
            };
            let target = if guard && skill != "Astrology" {
                // No upgrades now: only a card done before, so its items already have a place.
                let known = self.rs.known_targets.get(skill).cloned().unwrap_or_default();
                match known_card(&known, &target) {
                    Some(card) => card,
                    None => {
                        self.skip_reason = format!("bank full: no {skill} card done before");
                        return Ok(false);
                    }
                }
            } else {
                target
            };
            let name = self.g.start_card(skill, &target)?;
            self.target_name = name.clone().unwrap_or_default();
            if let Some(name) = name {
                let done = self.rs.known_targets.entry(skill.to_string()).or_default();
                done.retain(|n| *n != name);
                done.push(name); // most recent last
                self.save_state();
                true
            } else {
                false
            }
        } else if skill == "Fishing" {
            self.start_fishing(&step, false)?
        } else if skill == "Cooking" {
            self.start_cooking(&step)?
        } else if skill == "Firemaking" {
            self.start_firemaking()?
        } else if skill == "Thieving" {
            self.start_thieving(&step)?
        } else if skill == "Agility" {
            self.start_agility()?
        } else if skill == "Hunting" {
            self.start_hunting(&step)?
        } else if skill == "Combat" {
            self.start_combat(&step)?
        } else if RECIPE_SKILLS.contains(&skill) {
            self.start_recipe_skill(&step)?
        } else {
            self.skip_reason = "not ported to Rust yet".into();
            false
        };
        self.last_reselect = now();
        Ok(ok)
    }

    /// Must the bank, Shop, gear and quest rounds wait? See `errands_wait`.
    pub(crate) fn errands_must_wait(&self) -> bool {
        !self.in_round && errands_wait(&self.current().skill, self.status.as_ref().and_then(|s| s.skill.as_deref()), self.round_in_fight)
    }

    /// The Shop and gear rounds beside a weak fight, on the farm's terms. At the start of a turn they left the character
    /// idle for five minutes.
    fn rounds_beside_fight(&mut self) -> Result<()> {
        self.rounds_blocked = !self.fight_may_wait();
        if self.rounds_blocked {
            return Ok(());
        }
        self.round_in_fight = true;
        let done = self.shop_errand().and_then(|()| self.gear_errand());
        self.round_in_fight = false;
        done.map(|_| ())
    }

    fn try_start(&mut self) -> Result<()> {
        self.skip_reason.clear();
        self.publish(); // a start can take minutes (potions are made in it): the window shows the new turn from here
        // Between two fights nothing has to wait: the farm, the fences and the mill get their turn here, also when
        // the monsters of the rotation are too strong to leave alone.
        if self.current().skill == "Combat" && !self.fighting() {
            self.farm_errand()?;
            // The other rounds too, at the start of a turn only: with the rune goals reached the rotation was three
            // Combat steps in a row, and the Shop, the sales and the gear were not looked at for hours.
            if now() - self.started_at < 120.0 {
                if self.rounds_blocked {
                    self.shop_errand()?;
                    self.gear_errand()?;
                }
                if !self.errands_must_wait() {
                    self.goals_round()?;
                    self.fireflies_round()?;
                }
                self.quest_errand()?;
                self.armour_errand()?;
            }
        }
        if self.start_current()? {
            (self.failures, self.skips, self.worked) = (0, 0, true);
            if self.supply.is_none() {
                self.rotation_due = false;
            }
            let key = step_key(self.current());
            if self.current().rest.get("every_hours").is_some() {
                self.rs.step_runs.insert(key.clone(), now());
                self.save_state();
            }
            self.last_skips.remove(&key);
            let doing = match self.target_name.as_str() {
                "" => self.current().skill.clone(),
                t => format!("{}: {t}", self.current().skill),
            };
            if doing != self.announced {
                self.announced = doing.clone();
                self.event("activity", &doing);
            }
            return Ok(());
        }
        // Every step and every supply may be skipped once before the bot waits a minute.
        let rotation = self.cfg.rotation.len() + supplies::supplies(&self.cfg).len();
        if !self.skip_reason.is_empty() && rotation > 1 {
            // Not a failure: this activity has nothing to do right now. Move on at once.
            let reason = self.skip_reason.clone();
            self.last_skips.insert(step_key(self.current()), (reason.clone(), now()));
            if !["switched off", "no longer needed", "reached"].iter().any(|w| reason.contains(w)) {
                let text = format!("{} ({reason})", self.current().skill);
                self.event("skip", &text);
            }
            self.skips += 1;
            if self.skips < rotation {
                return self.next_activity(&reason);
            }
            warn!("every activity was skipped (last reason: {reason}); trying again in a minute");
            self.event("warn", &format!("Every activity was skipped (last reason: {reason})"));
            self.skips = 0;
            self.quiet_until = now() + 60.0;
            return Ok(());
        }
        self.failures += 1;
        if self.failures >= 3 && rotation > 1 {
            return self.next_activity("could not start 3x");
        }
        Ok(())
    }

    pub fn tick(&mut self) -> Result<()> {
        // In a fight the tick runs every second and reads the window about fifteen times: one capture
        // (~85 ms) serves the reads that follow it closely. Input drops it; it is off again after the tick.
        if self.fighting() {
            self.g.win.reuse = Some(Duration::from_millis(500));
        }
        let result = self.tick_inner();
        self.g.win.reuse = None;
        self.g.win.drop_frame();
        result
    }

    fn tick_inner(&mut self) -> Result<()> {
        let t = now();
        if self.g.win.clear_topmost() {
            info!("game window was left 'always on top' - cleared");
        }
        if melvor_window::front_not_given_back() {
            warn!("real mouse: the game stayed in front, the window before it did not come back");
        }
        // The full pop-up check reads the middle of the window about twenty times. In a fight a quick look
        // decides, with the full check at least every 10 s.
        let full = !self.fighting() || t - self.popup_checked_at >= 10.0 || self.g.popup_hint()?;
        let popup = if full {
            self.popup_checked_at = t;
            self.g.dismiss_popup()?
        } else {
            None
        };
        match popup {
            Some(p) if p.starts_with("YOU DIED") => {
                warn!("the character died - pressed Respawn");
                self.event("warn", "The character died; the bot pressed Respawn");
            }
            Some(p) if p != "Item Opened" => {
                let text = format!("Closed a pop-up: {}", p.chars().take(120).collect::<String>());
                self.event("game", &text);
            }
            _ => {}
        }
        self.read_save(60.0);
        let mut st = self.g.status()?;
        let in_rotation = |s: &str| self.cfg.rotation.iter().any(|a| a.skill == s);
        if let Some(skill) = st.skill.as_deref()
            && PAGE_SKILLS.contains(&skill)
            && !in_rotation(skill)
        {
            // The status bar shows Farming while its page is open; look from the activity's own page.
            let own = self.current().skill.clone();
            self.g.open_skill(&own)?;
            st = self.g.status()?;
        }
        // The bank counter is not read on every frame ("321 / 745" gave nothing for an hour, and the bank guard then knew
        // nothing): the save counts the stacks, the size is the one read last.
        match (st.bank_max, self.bank_size) {
            (Some(max), _) => self.bank_size = Some(max),
            (None, Some(max)) => {
                st.bank_used = self.save.as_ref().and_then(|s| s.bank().ok()).map(|b| b.len() as u64);
                st.bank_max = st.bank_used.map(|_| max);
            }
            _ => {}
        }
        self.status = Some(st.clone());
        self.note_gp_sample();
        if !self.fighting() {
            self.g.win.reuse = None; // not a fight (any more): the next steps wait for the screen to change
        }
        if !self.picked_start {
            self.pick_start(&st);
        }
        if self.ctl.skip.swap(false, Ordering::SeqCst) && self.can_switch() {
            let text = format!("Skipped the rest of {} (your button)", self.current().skill);
            self.event("activity", &text);
            return self.next_activity("skipped by the user");
        }
        if t < self.quiet_until {
            return Ok(());
        }
        if self.hold_for_smelting()? {
            return Ok(());
        }
        if let (Some(skill), Some(level)) = (&st.skill, st.level) {
            // The save knows the level: a screen read never overrides it (the sidebar once read
            // the Runecrafting row as Crafting, twice).
            let saved = self.save.as_ref().is_some_and(|s| s.skill_levels().iter().any(|(k, _)| k == skill));
            if !saved {
                self.levels.insert(skill.clone(), level);
            }
        }
        if recipes::all_potions_step(self.current())
            && self.tend_potions(&self.current().clone())?
        {
            return Ok(());
        }
        if self.current().rest.contains_key("until")
            && self.can_switch()
            && let Some((have, goal)) = self.until_reached(&self.current().clone())
        {
            let item = until_item(self.current());
            return self.next_activity(&format!("{have} {item}, goal {goal} reached"));
        }
        // A bar step stops at the ore that other rows keep. With little to go the errands wait, for the bars and for the
        // ore mined for them: a nine-minute round would make 200 bars or 150 ore too many.
        let mut nearly_done = false;
        if let Some(ore) = self.sub.clone().or_else(|| self.supply.as_ref().map(|s| s.1.clone()).filter(|s| s.skill != "Herblore" && s.skill != "Smithing")) {
            self.read_save(5.0);
            let goal = ore.rest.get("until").and_then(Value::as_i64).unwrap_or(0);
            nearly_done = self.stock_count(&until_item(&ore)).is_some_and(|have| goal - have < 150);
        }
        if self.sub.is_none() && feeds::mines(self.current()) && st.skill.as_deref() == Some("Smithing") {
            self.read_save(5.0);
            if let Some((short, feeds)) = self.step_feeds(&self.current().clone()) {
                let bars = feeds::bars_now(short, &feeds);
                if bars == 0 {
                    return self.next_activity("ore down to the reserve");
                }
                nearly_done = bars < 300;
            }
        }
        if self.duration > 0.0 && t - self.started_at >= self.duration {
            return self.next_activity(&format!("{:.0} min done", self.duration / 60.0));
        }
        let ends = self.duration > 0.0 || self.sub.is_some() || self.supply.is_some() || self.current().rest.contains_key("until");
        if upkeep_due(ends, t - self.round_at, t - self.started_at, self.num("upkeep_minutes", 60.0) * 60.0) {
            return self.upkeep_round();
        }
        let skill = self.current().skill.clone();
        if self.cfg.rotation.len() > 1 && !self.current().is_enabled() {
            return self.next_activity("switched off");
        }
        if st.skill.as_deref() != Some(skill.as_str()) {
            // One bad read of the status bar is not the end of an activity: look once more. In a fight the next
            // monster takes a few seconds to spawn and the status bar is empty meanwhile: wait it out (the bot
            // "restarted" a running Slayer fight every minute, with a warning each time).
            let (looks, wait) = if skill == "Combat" { (4, 2.5) } else { (1, 1.0) };
            for _ in 0..looks {
                std::thread::sleep(Duration::from_secs_f64(wait));
                st = self.g.status()?;
                self.status = Some(st.clone());
                if st.skill.as_deref() == Some(skill.as_str()) {
                    break;
                }
            }
        }
        if st.skill.as_deref() != Some(skill.as_str()) {
            info!("not doing {skill} (now: {}) -> start", st.skill.as_deref().unwrap_or("nothing"));
            if skill == "Combat"
                && let Some(hp) = self.combat.last_hp.take()
            {
                // The bot did not stop this fight: the monster won, or the game ended it.
                let who = if self.target_name.is_empty() { "the monster".to_string() } else { self.target_name.clone() };
                self.event("warn", &format!("The fight with {who} ended on its own (last HP read: {hp})"));
            }
            self.verify = false;
            // Less than 3 minutes of the turn left: the next step instead. With 2 minutes left the Ranged step
            // started again, made arrows for 8 minutes, started a fight and ran from it 7 seconds later.
            if self.duration > 0.0 && self.cfg.rotation.len() > 1 && self.started_at + self.duration - t < 180.0 {
                return self.next_activity("under 3 min of the turn left");
            }
            return self.try_start();
        }
        if skill == "Thieving" && self.tend_thief()? {
            return Ok(());
        }
        if skill == "Combat" {
            // A fight is never left alone: a trip to the farm, the bank or the smithy takes longer than a strong
            // monster needs (a Scarecrow took HP from 125 to 58 of 170 during the start-up errands). The errands
            // wait until the fight is over, and a running fight is not re-checked for a better target. The farm is
            // the exception when the game's auto-eat covers the monster (`fight_may_wait`).
            self.tend_fight()?;
            // A Ranged fight that runs without an arrow check (resumed after a restart): the quiver may be
            // empty and the bow does no damage. Not every 30 min: the turn's start made enough for the turn, and
            // a second batch at 30 min spent the last ten minutes of the turn making arrows. Arrows are made outside a fight, so leave it and
            // start again through the step (which checks them).
            // A fight resumed on another loadout than the step's (the user picked the new, still empty Magic
            // loadout by hand during a Magic fight): leave it and start again through the step.
            if !self.combat.loadout_checked && self.fighting() {
                self.combat.loadout_checked = true;
                let style = self.cfg.rotation.get(self.idx).map(combat::step_style).unwrap_or_default();
                let want = if style == "Magic" && now() < self.combat.no_magic_loadout_until { "Ranged" } else { style };
                // A Magic loadout the bot never put a staff or wand on fights with fists.
                if let Some(on) = self.g.loadout()?
                    && !want.is_empty()
                    && ((similar(&on, &want) < 0.9 && (want != "Magic" || similar(&on, "Ranged") < 0.9))
                        || (want == "Magic" && !self.rs.magic_weapons.contains_key(on.trim())))
                {
                    info!("combat: the fight runs on the {on} loadout, the step fights with {want} - starting again");
                    self.run_from_fight()?;
                    return self.try_start();
                }
            }
            let ranged = self.cfg.rotation.get(self.idx).is_some_and(|s| s.skill == "Combat" && combat::step_style(s) == "Ranged");
            // A stack put on within the hour (kept in the state file) covers the turn a restart resumes.
            let fresh_stack = self.rs.ammo.on.values().any(|t| now() - t < 3600.0);
            if ranged && self.fighting() && self.ranged.ammo_at == 0.0 && !fresh_stack && self.fight_may_wait() {
                info!("combat: Ranged fight without an arrow check - leaving it to check the arrows");
                self.run_from_fight()?;
                return self.try_start();
            }
            if self.fighting() && !self.farm_errand()? {
                self.rounds_beside_fight()?;
            }
            return Ok(());
        }
        if nearly_done && !self.verify {
            if farm_near_the_goal(&skill) {
                self.farm_errand()?;
            }
            return Ok(());
        }
        // The errands come after the activity: smithy, farm and ranch, shop.
        if self.smelt_errand()? {
            return Ok(());
        }
        if self.farm_errand()? {
            return Ok(());
        }
        self.shop_errand()?;
        self.gear_errand()?;
        self.quest_errand()?;
        self.armour_errand()?;
        if skill == "Firemaking" && self.tend_fire()? {
            return Ok(());
        }
        if skill == "Fishing" {
            self.tend_bait()?;
        }
        let mine = st.level;
        let leveled = matches!((mine, self.level), (Some(m), Some(l)) if m > l);
        if let Some(m) = mine
            && self.level.is_none_or(|l| m > l)
        {
            self.level = Some(m);
        }
        // Watchdog: the card the step started must be what the game does. On 2026-12-03 the step said Teak Tree
        // while the game cut Oak Tree for 10 hours and every check reported "already running".
        let detail = st.detail.clone();
        // The user picked another target by hand (2026-12-06: Fisherman instead of Craftsman, whose unique drop
        // was already found). The next target check would undo it: keep it for the rest of this turn. Seen on two
        // looks 20 s apart: right after the bot starts a card the status bar can still show the old one.
        let doing = |name: &str| !name.is_empty() && (same_item(&detail, name, 0.85) || !card_mismatch(name, &detail));
        let on_skill = st.skill.as_deref() == Some(skill.as_str()) && !detail.is_empty();
        let other = ["Thieving", "Woodcutting", "Mining"].contains(&skill.as_str())
            && !self.target_name.is_empty()
            && on_skill
            && !doing(&self.target_name)
            && t - self.yielded_at < 600.0
            && self.user_pick.is_empty();
        if !other {
            self.pick_seen = (String::new(), 0.0);
        } else if self.pick_seen.0 != detail {
            self.pick_seen = (detail.clone(), t);
        } else if t - self.pick_seen.1 >= 20.0 {
            self.user_pick = detail.clone();
            info!("you picked {detail} instead of {} - kept for this turn", self.target_name);
            self.event("info", &format!("{skill}: you picked {detail}; the bot keeps it until the next activity"));
        }
        if !self.user_pick.is_empty() && on_skill && doing(&self.user_pick.clone()) {
            (self.verify, self.mismatch_since, self.last_reselect) = (false, None, t);
            return Ok(());
        }
        if (skill == "Woodcutting" || skill == "Mining") && card_mismatch(&self.target_name, &detail) {
            let since = *self.mismatch_since.get_or_insert(t);
            if t - since >= self.num("mismatch_minutes", 15.0) * 60.0 {
                let want = self.target_name.clone();
                warn!("watchdog: the step runs {want} but the game does {detail} - starting it again");
                self.event("warn", &format!("{skill}: the step wants {want}, the game does {detail}; started it again"));
                self.mismatch_since = Some(t);
                self.verify = true; // forces the target check below
            }
        } else {
            self.mismatch_since = None;
        }
        let reselect = self.num("reselect_minutes", 10.0) * 60.0;
        // Fishing has no periodic check: its survey is slow and it moves only for a new best spot.
        if self.verify || leveled || (skill != "Fishing" && t - self.last_reselect >= reselect) {
            let why = if self.verify {
                "start".to_string()
            } else if leveled {
                format!("level {}", mine.unwrap_or(0))
            } else {
                "periodic".into()
            };
            self.verify = false;
            info!("check {skill} target ({why})");
            if skill == "Fishing" {
                let step = self.current().clone();
                self.start_fishing(&step, true)?;
                self.last_reselect = now();
            } else {
                self.try_start()?;
            }
        }
        Ok(())
    }

    /// Refresh what the window shows.
    pub fn publish(&mut self) {
        let state = match self.state {
            _ if self.ctl.stop.load(Ordering::SeqCst) => "Stopped",
            RunState::Starting => "Starting",
            RunState::Running => "Running",
            RunState::Paused => "Paused",
            RunState::Yielding => "Yielding",
            RunState::Waiting => "Waiting",
        };
        let steps = self.cfg.rotation.clone();
        let notes = steps.iter().map(|s| self.step_note(s)).collect();
        // The current "until" step: the window's bar shows how far the bank is (Python `_update_overview`).
        let feeds = steps.iter().map(|s| self.feed_note(s)).collect();
        let until = Some(self.current().clone()).and_then(|s| {
            let s = &s;
            let goal = s.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0)?;
            let item = until_item(s);
            (!item.is_empty()).then(|| (item.clone(), self.bank_count(&item), goal))
        });
        let st = self.status.as_ref();
        let snap = Snapshot {
            state: state.into(),
            steps: self
                .cfg
                .rotation
                .iter()
                .map(|s| (s.skill.clone(), step_target(s), s.is_enabled()))
                .collect(),
            idx: self.idx,
            started_at: self.started_at,
            duration: self.duration,
            skill: st.and_then(|s| s.skill.clone()),
            detail: st.map(|s| s.detail.clone()).filter(|d| !d.is_empty()),
            bank: st.and_then(|s| s.bank_used.zip(s.bank_max)),
            gp_hour: st.and_then(|s| s.gp_hour),
            gold: self.save.as_ref().map(|s| s.header.gp),
            levels: self.levels.clone(),
            events: self.rs.events.iter().rev().take(300).rev().cloned().collect(),
            gp_rate: self.rs.gp_rate.clone(),
            skip_reason: self.skip_reason.clone(),
            dry_run: self.g.dry_run,
            notes,
            user_action: self.rs.user_action.clone(),
            seedless: self.g.farm.seedless_crops.iter().cloned().collect(),
            facts: self.facts(true),
            until,
            feeds,
            supply: self.supply_turn(),
            next_supply: self.next_supply.clone(),
            sub: self.sub.as_ref().map(|s| (s.skill.clone(), step_target(s))),
            supplies: self.supply_notes(),
        };
        if let Ok(mut v) = self.view.lock() {
            *v = snap;
        }
    }

    /// What the window shows about a step. Reads only what the bot already knows: no game input.
    pub fn step_note(&mut self, step: &Step) -> Option<StepNote> {
        let note = |text: String, done: bool| Some(StepNote { text, done, skipped_at: None });
        if let Some(goal) = step.rest.get("until").and_then(Value::as_i64).filter(|g| *g > 0) {
            let item = until_item(step);
            if !item.is_empty()
                && let Some(have) = self.bank_count(&item)
            {
                let (have_s, goal_s) = (shop::thousands(have), shop::thousands(goal));
                return if have >= goal {
                    note(format!("goal reached: {have_s} / {goal_s}"), true)
                } else {
                    note(format!("{have_s} / {goal_s}"), false)
                };
            }
        }
        if let Some(goal) = goal_level(step)
            && self.levels.get(&step.skill).is_some_and(|l| *l >= goal)
        {
            return note(format!("level {goal} reached"), true);
        }
        if let Some(cond) = step.rest.get("only_while_below").and_then(Value::as_array)
            && let (Some(other), Some(goal)) = (cond.first().and_then(Value::as_str), cond.get(1).and_then(Value::as_u64))
            && self.levels.get(other).is_some_and(|l| *l as u64 >= goal)
        {
            return note(format!("{other} level {goal} reached: no longer needed"), true);
        }
        if let Some(cond) = step.rest.get("only_while_stock_below").and_then(Value::as_array)
            && let (Some(item), Some(goal)) = (cond.first().and_then(Value::as_str), cond.get(1).and_then(Value::as_i64))
            && let Some(have) = self.bank_count(item)
            && have >= goal
        {
            return note(format!("{} {item}: enough for now", shop::thousands(have)), false);
        }
        let (reason, when) = self.last_skips.get(&step_key(step))?;
        let quiet = ["goal", "level", "no longer needed"].iter().any(|w| reason.contains(w));
        (now() - when < 3.0 * 3600.0 && !quiet).then(|| StepNote { text: reason.clone(), done: false, skipped_at: Some(*when) })
    }

    /// A new config from the window while running (Python `update_config`).
    pub fn update_config(&mut self, cfg: Config) {
        if cfg.rotation.is_empty() {
            warn!("config without a rotation ignored");
            return;
        }
        let changed = serde_json::to_value(&cfg.rotation).ok() != serde_json::to_value(&self.cfg.rotation).ok();
        self.cfg = cfg;
        if self.idx >= self.cfg.rotation.len() {
            self.idx = 0;
        }
        if changed {
            (self.sub, self.supply) = (None, None);
            self.fed.clear();
        }
        if changed && self.picked_start {
            self.begin_activity(); // new durations take effect now
        }
        self.supply_notes_at = 0.0;
        self.smithy.last_check = 0.0; // re-check smelting with the new rules
        info!("config updated");
    }

    /// The loop. `max_ticks` 0 = until stopped.
    pub fn run(&mut self, max_ticks: u64) {
        self.g.guard = Some(self.make_guard());
        self.g.real_ok = Some(self.make_real_ok());
        self.watch_front();
        self.thief.game.get(); // starts reading the game's data (Thieving uniques) in a thread
        let mut done = 0;
        while !self.ctl.stop.load(Ordering::SeqCst) && (max_ticks == 0 || done < max_ticks) {
            if let Some(cfg) = self.inbox.lock().ok().and_then(|mut i| i.take()) {
                self.update_config(cfg);
            }
            if self.ctl.paused.load(Ordering::SeqCst) {
                self.state = RunState::Paused;
                self.publish();
                self.ctl.wait(0.5);
                continue;
            }
            done += 1;
            let result = (|| -> Result<()> {
                if let Some(guard) = self.g.guard.as_mut() {
                    guard()?;
                }
                if self.state == RunState::Yielding {
                    info!("you left the game alone - carrying on");
                }
                self.state = RunState::Running;
                self.wait_for_start_screen()?;
                self.tick()
            })();
            if result.is_ok() {
                self.launch.capture_failed_since = 0.0;
            }
            let pause = match result {
                // During a fight look again almost at once: HP can drop a third between two slow looks.
                Ok(()) if self.fighting() => melvor_game::nav::uniform(0.2, 0.5),
                Ok(()) => self.tick_seconds() * (0.8 + 0.4 * fastrand::f64()),
                Err(e) if e.is::<UserActive>() => {
                    // Nothing is half-done that matters: every step starts from a fresh read.
                    if self.state != RunState::Yielding {
                        info!("you are using the game - standing back");
                    }
                    self.state = RunState::Yielding;
                    self.yielded_at = now();
                    self.emergency_eat();
                    self.emergency_eat_fight();
                    0.3
                }
                Err(e) => match e.downcast_ref::<WindowError>() {
                    Some(we) if we.kind == WindowErrorKind::Minimized => {
                        warn!("game window minimized - restoring it behind the other windows");
                        if let Err(e) = self.g.win.restore() {
                            warn!("could not restore the game window: {e:#}");
                        }
                        self.state = RunState::Waiting;
                        1.5
                    }
                    Some(we) => {
                        warn!("{we} - retry in 10 s");
                        self.state = RunState::Waiting;
                        match we.kind {
                            WindowErrorKind::NotFound => self.ensure_game(),
                            WindowErrorKind::CaptureFailed => self.restart_hung_game(),
                            WindowErrorKind::Minimized => {}
                        }
                        10.0
                    }
                    None => {
                        warn!("tick failed: {e:#}");
                        10.0
                    }
                },
            };
            self.publish();
            if self.ctl.wait(pause) {
                break;
            }
        }
        if let Some(skill) = self.status.as_ref().and_then(|s| s.skill.clone()).filter(|s| s == "Thieving" || s == "Combat") {
            warn!("bot stopped while {skill} runs: nobody watches the HP or eats now");
        }
        info!("bot stopped");
        self.publish();
    }
}

/// Journal lines for the levels that went up since the last save. A skill not seen before (the first save after a start)
/// gives none.
fn levels_gained<'a>(old: &BTreeMap<String, u32>, new: impl IntoIterator<Item = &'a (String, u32)>) -> Vec<String> {
    new.into_iter()
        .filter_map(|(skill, level)| {
            let was = *old.get(skill)?;
            let jump = if *level > was + 1 { format!(" (was {was})") } else { String::new() };
            (*level > was).then(|| format!("{skill} level {level}{jump}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_gained_is_a_journal_line() {
        let old = BTreeMap::from([("Magic".to_string(), 57), ("Attack".to_string(), 44), ("Mining".to_string(), 77)]);
        let new = [("Magic".to_string(), 58), ("Attack".to_string(), 46), ("Mining".to_string(), 77), ("Fishing".to_string(), 50)];
        assert_eq!(levels_gained(&old, &new), ["Magic level 58", "Attack level 46 (was 44)"]);
        assert!(levels_gained(&BTreeMap::new(), &new).is_empty());
    }

    fn step(json: &str) -> Step {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn after_a_supply_turn_a_step_that_runs_comes_first() {
        assert!(supply_may(false, 0, 18));
        assert!(!supply_may(true, 0, 18) && !supply_may(true, 2, 18));
        assert!(supply_may(true, 18, 18));
    }

    #[test]
    fn only_a_step_without_an_end_stops_for_upkeep() {
        let hour = 3600.0;
        assert!(upkeep_due(false, hour, hour, hour));
        assert!(!upkeep_due(true, 9.0 * hour, 9.0 * hour, hour), "a turn with an end has its own moment");
        assert!(!upkeep_due(false, hour - 1.0, 9.0 * hour, hour));
        // After a supply turn the step runs first; after a restart the round waits ten minutes.
        assert!(!upkeep_due(false, hour, 60.0, hour));
        assert!(!upkeep_due(false, ROUND_AFTER_START, 9.0 * hour, hour) && upkeep_due(false, ROUND_AFTER_START + 600.0, 9.0 * hour, hour));
        assert!(!upkeep_due(false, 9.0 * hour, 9.0 * hour, 0.0), "0 turns it off");
    }

    #[test]
    fn a_stock_gate_does_not_end_a_running_until_step() {
        let both = step(r#"{"skill": "Woodcutting", "target": "Normal Tree", "until": 1000, "only_while_stock_below": ["Normal Log", 800]}"#);
        assert!(!past_the_gate(&both, 0.1) && past_the_gate(&both, 600.0));
        let gate = step(r#"{"skill": "Crafting", "target": "String", "only_while_stock_below": ["String", 150]}"#);
        assert!(!past_the_gate(&gate, 600.0));
    }

    #[test]
    fn the_farm_does_not_wait_for_a_short_catch() {
        assert!(farm_near_the_goal("Fishing"));
        assert!(!farm_near_the_goal("Mining") && !farm_near_the_goal("Smithing"));
    }

    #[test]
    fn long_rounds_wait_for_a_running_fight_only() {
        assert!(!errands_wait("Combat", None, false) && !errands_wait("Combat", Some("Herblore"), false));
        assert!(errands_wait("Combat", Some("Combat"), false) && errands_wait("Mining", Some("Combat"), false));
        assert!(!errands_wait("Combat", Some("Combat"), true));
        assert!(errands_wait("Thieving", None, true) && errands_wait("Mining", Some("Thieving"), true));
        assert!(!errands_wait("Mining", Some("Mining"), false));
    }

    #[test]
    fn minutes_ranges() {
        assert_eq!(minutes_range(&step(r#"{"skill":"Mining","minutes":[30,20]}"#)), (20.0, 30.0));
        assert_eq!(minutes_range(&step(r#"{"skill":"Mining","minutes":15}"#)), (15.0, 15.0));
        assert_eq!(minutes_range(&step(r#"{"skill":"Mining"}"#)), (0.0, 0.0));
    }

    #[test]
    fn until_counts_logs_for_trees() {
        assert_eq!(until_item(&step(r#"{"skill":"Woodcutting","target":"Teak Tree","until":5000}"#)), "Teak Log");
        assert_eq!(until_item(&step(r#"{"skill":"Mining","target":"Iron Ore","until":3250}"#)), "Iron Ore");
        assert_eq!(until_item(&step(r#"{"skill":"Smithing","target":"x","item":"Iron Bar"}"#)), "Iron Bar");
    }

    #[test]
    fn bank_full_keeps_to_known_cards() {
        let known: Vec<String> = ["Normal Tree", "Oak Tree", "Flax Bush"].iter().map(|s| s.to_string()).collect();
        assert_eq!(known_card(&known, "best Tree").as_deref(), Some("Oak Tree"));
        assert_eq!(known_card(&known, "best").as_deref(), Some("Flax Bush"));
        assert_eq!(known_card(&known, "Oak Tree").as_deref(), Some("Oak Tree"));
        assert_eq!(known_card(&known, "Teak Tree"), None); // a card never done: its logs would have no place
        assert_eq!(known_card(&[], "best"), None);
    }

    #[test]
    fn watchdog_sees_another_card() {
        assert!(card_mismatch("Death Rune", "Earth Rune"));
        assert!(card_mismatch("Teak Tree", "Oak Tree"));
        assert!(!card_mismatch("Teak Tree", "Teak Tree"));
        assert!(!card_mismatch("Copper Ore", "Copper Ore Ill"));
        assert!(!card_mismatch("Normal Tree", "Norrnal Tree"));
        assert!(!card_mismatch("", "Oak Tree"));
        assert!(!card_mismatch("Oak Tree", ""));
    }
}
