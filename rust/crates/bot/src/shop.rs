//! The Shop errand and selling, ported from `Bot.read_shop`, `learn_prices`, `shop_rank`,
//! `upgrade_missing`, `check_goals`, `supply_glass`, `supply_vials`, `goal_target`, `sell_candidates`, `sell_for`,
//! `sell_spare` and `sell_duplicates` in `bot/main.py`.
//!
//! Buying: bank slots first, then the cheapest upgrade in reach, never below `shop.keep_gold`; a purchase
//! that does not go through rests 4 h. Selling: only what the bot gathers and makes (logs, ores, bars,
//! cooked food), never loot, never the reserves in `sell.*`, never the best or equipped food, and only
//! when the surplus covers the whole gap.
//!
//! Where Python used its stock list (counts learned from item notices), the counts come from the game's
//! save (`melvor-save`); prices learned in the bank are kept in the state file.
//! Not ported here: Auto Eat upgrades (need the combat port), farm plots and Ranching land as upgrades
//! (need the farm and ranch ports), selling old gear (needs the armour check).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use melvor_game::bank::same_last_word;
use melvor_game::shop::ShopEntry;
use melvor_game::text::other_item;
use melvor_game::{same_item, similar};
use melvor_store::Step;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::info;

use crate::{Bot, now, until_item};

/// Categories looked at when `shop.categories` is not set.
pub const SHOP_CATEGORIES: &[&str] = &["Bank Slots", "Firemaking", "Mining", "Woodcutting", "Fishing"];

/// Votes on one upgrade's prices (Python `catalog` entries): need -> times read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PriceVotes {
    #[serde(default)]
    pub gold: BTreeMap<String, u32>,
    /// Material chips: "750" for the first chip needing 750, "750#2" for the second one (The Grain Mill
    /// asks 750 of three materials; Python keyed by the need alone and kept one of them).
    #[serde(default)]
    pub mats: BTreeMap<String, MatVote>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MatVote {
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub have: i64,
    /// Place of the chip on the card, to keep the card's order.
    #[serde(default)]
    pub at: usize,
}

/// What the Shop errand keeps in the state file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShopState {
    /// The last look at the Shop: a restart must not trigger another look (and another round of selling).
    #[serde(default)]
    pub read_at: f64,
    /// "category|name|skill|level" -> prices read so far.
    #[serde(default)]
    pub catalog: BTreeMap<String, PriceVotes>,
    /// The upgrades of the last look, prices voted: without them the Shop tab was empty for an hour after a restart.
    #[serde(default)]
    pub entries: Vec<ShopEntry>,
    /// Upgrade -> when buying it did not go through (rests 4 h). Python keeps this in memory only.
    #[serde(default)]
    pub failed: BTreeMap<String, f64>,
    /// Goal item -> when it was bought (or left the Shop).
    #[serde(default)]
    pub goals_done: BTreeMap<String, f64>,
    /// Goal item -> looks in a row without its Shop card. Kept over restarts: in memory a day of restarts
    /// never reaches three, and the bot keeps saving for an item the user bought by hand.
    #[serde(default)]
    pub goal_misses: BTreeMap<String, u32>,
    /// Item -> GP per piece, from the bank's Sell block (prices never change).
    #[serde(default)]
    pub prices: BTreeMap<String, f64>,
    /// Ranged items already noted in the journal.
    #[serde(default)]
    pub ranged_seen: Vec<String>,
}

/// The Shop errand's memory between ticks.
#[derive(Debug, Default)]
pub struct ShopRun {
    pub errand_at: f64,
    pub spare_at: f64,
    pub open_at: f64,
    pub goals_at: f64,
    /// Gold as the last look at the Shop agreed on.
    pub gold: Option<i64>,
    /// A priority upgrade is not affordable yet: nothing below it is bought.
    pub saving: bool,
    saving_logged: f64,
    /// Goal item -> material -> pieces still short.
    pub goal_needs: BTreeMap<String, BTreeMap<String, i64>>,
    /// Purchases since the start (every fourth one ends the buying round).
    bought: usize,
    /// GP the bot got from sales since the start.
    pub sold: i64,
}

/// What an upgrade still lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Level,
    Gold,
    /// A material, or Slayer Coins (thousands, but another "have" than the gold).
    Material,
    /// No price read: the card was not read completely.
    Price,
}

/// "1,234": Python's `f"{n:,}"`.
pub fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn within(have: i64, gold: i64, share: f64, least: f64) -> bool {
    (have - gold).abs() as f64 <= (gold as f64 * share).max(least)
}

/// Is a cost chip the gold cost? Gold is in the thousands and its "have" is the gold owned, the same on
/// every card; Slayer Coins are in the thousands too but have another "have".
pub fn is_gold(have: i64, need: i64, gold: Option<i64>) -> bool {
    need >= 5000 && gold.is_none_or(|g| within(have, g, 0.05, 200.0))
}

fn dedup<T: PartialEq + Clone>(items: &[T]) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for i in items {
        if !out.contains(i) {
            out.push(i.clone());
        }
    }
    out
}

/// What an upgrade still needs, as (kind, text for the journal).
pub fn upgrade_missing(e: &ShopEntry, levels: &BTreeMap<String, u32>, gold: Option<i64>, keep: i64) -> Vec<(Missing, String)> {
    let mut missing = Vec::new();
    if let (Some(skill), Some(level)) = (&e.skill, e.level) {
        match levels.get(skill) {
            None => missing.push((Missing::Level, format!("{skill} {level} (own level not read)"))),
            Some(&own) if own < level => missing.push((Missing::Level, format!("{skill} {own}/{level}"))),
            _ => {}
        }
    }
    if let Some((area, done, need)) = &e.task
        && done < need
    {
        missing.push((Missing::Level, format!("{area} {done}/{need}")));
    }
    let costs = dedup(&e.costs);
    for &(have, need) in &costs {
        let g = is_gold(have, need, gold);
        if have < need + if g { keep } else { 0 } {
            let kind = if g { "gold" } else if need >= 5000 { "coins" } else { "material" };
            let mut text = format!("{kind} {}/{}", thousands(have), thousands(need));
            if g && keep > 0 {
                text += &format!(" + {} reserve", thousands(keep));
            }
            missing.push((if g { Missing::Gold } else { Missing::Material }, text));
        }
    }
    if costs.is_empty() {
        // Every upgrade costs something: without a price the card was not read completely.
        missing.push((Missing::Price, "price not read".into()));
    } else if e.chips > e.costs.len() {
        // "0 / 30" read as nothing: the other two costs were covered and the bot tried to buy the upgrade.
        missing.push((Missing::Price, "a cost not read".into()));
    }
    missing
}

/// What tells one upgrade from another: several cards share a name ("+25 Bank Slots").
pub fn upgrade_key(e: &ShopEntry) -> String {
    let opt = |v: Option<String>| v.unwrap_or_else(|| "None".into());
    format!("{}|{}|{}|{}", e.category, e.name, opt(e.skill.clone()), opt(e.level.map(|l| l.to_string())))
}

/// What an upgrade is paid with, as (gold, other): the other is Slayer Coins, the only one in the thousands.
fn pays_with(e: &ShopEntry, gold: Option<i64>) -> (bool, bool) {
    let big = || e.costs.iter().filter(|c| c.1 >= 5000);
    (big().any(|c| is_gold(c.0, c.1, gold)), big().any(|c| !is_gold(c.0, c.1, gold)))
}

/// Does buying `other` take from what `saved` (ticked in the Shop tab, not affordable yet) is waiting for?
/// `short` is what `saved` still lacks. A level or an unread price is not something to save for.
pub fn spends_savings(saved: &ShopEntry, short: &[Missing], other: &ShopEntry, gold: Option<i64>) -> bool {
    if short.is_empty() || short.iter().any(|m| matches!(m, Missing::Level | Missing::Price)) {
        return false;
    }
    let (a, b) = (pays_with(saved, gold), pays_with(other, gold));
    (a.0 && b.0) || (a.1 && b.1)
}

/// Buying order: bank space, then Auto Eat while a monster out-hits the auto-eat, then the rest.
pub fn shop_rank(e: &ShopEntry, auto_eat_wanted: bool) -> u8 {
    if e.category == "Bank Slots" {
        0
    } else if e.name.starts_with("Auto Eat") && auto_eat_wanted {
        1
    } else {
        2
    }
}

/// Prices never change, single reads do ("15,000" came back as "15"): every read is a vote per upgrade
/// and the value seen most often is used. Only the amounts owned come from this read.
/// `coins`: the Slayer Coins the save holds. A chip whose "have" is the coins, or a big need with nothing in
/// hand, is not gold: Desert Plains (700,000 coins and 12,500 of an item) had both needs voted as gold, the lower
/// one won, the card looked affordable and the Shop was visited for it every day.
pub fn learn_prices(catalog: &mut BTreeMap<String, PriceVotes>, entries: &mut [ShopEntry], gold: i64, coins: Option<i64>) {
    for e in entries.iter_mut() {
        let known = catalog.entry(upgrade_key(e)).or_default();
        let mut now: BTreeSet<String> = BTreeSet::new();
        let mut nth: BTreeMap<i64, usize> = BTreeMap::new();
        for (at, &(have, need)) in e.costs.iter().enumerate() {
            let is_gold_have = have != 0 && within(have, gold, 0.05, 100.0);
            let is_coins = !is_gold_have && have != 0 && coins.is_some_and(|c| c > 0 && within(have, c, 0.05, 100.0));
            if is_gold_have || (need >= 5000 && have != 0 && !is_coins) {
                if need >= 1000 {
                    *known.gold.entry(need.to_string()).or_default() += 1; // the gold cost
                }
            } else {
                known.gold.remove(&need.to_string()); // an old vote that took it for gold
                let n = nth.entry(need).or_default();
                *n += 1;
                let k = if *n == 1 { need.to_string() } else { format!("{need}#{n}") };
                let slot = known.mats.entry(k.clone()).or_insert_with(|| MatVote { at, ..Default::default() });
                slot.count += 1;
                slot.have = have;
                now.insert(k);
            }
        }
        let mut costs = Vec::new();
        let mut best: Option<(&String, u32)> = None;
        for (need, &n) in &known.gold {
            if best.is_none_or(|(_, bn)| n > bn) {
                best = Some((need, n));
            }
        }
        if let Some((need, _)) = best
            && let Ok(need) = need.parse::<i64>()
        {
            costs.push((gold, need));
        }
        let mut mats: Vec<(&String, &MatVote)> =
            known.mats.iter().filter(|(k, slot)| slot.count >= 2 || now.contains(*k)).collect();
        mats.sort_by_key(|(_, slot)| slot.at);
        for (k, slot) in mats {
            if let Ok(need) = k.split('#').next().unwrap_or("").parse::<i64>() {
                costs.push((slot.have, need));
            }
        }
        e.costs = costs;
    }
}

/// Gold from the cards' gold chips and the top bar: every card shows the same gold, but single reads
/// lose a digit ("3.44K" -> "44K"). The top bar is rounded but never loses a digit: a card read close to
/// it is the exact value.
pub fn vote_gold(reads: &[i64], top: Option<i64>) -> Option<i64> {
    let mode = |v: &[i64]| {
        let mut best: Option<(i64, usize)> = None;
        for &x in v {
            let n = v.iter().filter(|&&o| o == x).count();
            if best.is_none_or(|(_, bn)| n > bn) {
                best = Some((x, n));
            }
        }
        best.map(|b| b.0)
    };
    if reads.is_empty() {
        return None;
    }
    let close: Vec<i64> = reads.iter().copied().filter(|&v| top.is_some_and(|t| within(v, t, 0.05, 100.0))).collect();
    if !close.is_empty() {
        return mode(&close);
    }
    top.or_else(|| mode(reads))
}

/// Where the candidates for a sale come from (`sell_candidates`).
#[derive(Debug, Clone, Default)]
pub struct SellSources {
    /// `sell.duplicates`: of these one piece stays.
    pub duplicates: Vec<String>,
    /// Cooked food: (name, pieces, heals). Empty when the equipped food is unknown.
    pub foods: Vec<(String, i64, i64)>,
    /// Food in the activity slots (never sold).
    pub equipped: Vec<String>,
    /// Woodcutting and Mining cards the bot saw (trees give logs).
    pub trees: Vec<String>,
    pub ores: Vec<String>,
    /// Bars of the Smelting tab.
    pub bars: Vec<String>,
    /// Item -> pieces that always stay (supply steps, until steps, goals, Coal, Normal Logs).
    pub goals: Vec<(String, i64)>,
    pub keep_best_foods: usize,
    pub keep_food: i64,
    pub keep_logs: i64,
    pub keep_ores: i64,
    pub keep_bars: i64,
}

fn is_equipped(equipped: &[String], name: &str) -> bool {
    equipped.iter().any(|e| same_item(e, name, 0.9))
}

/// Foods with stock, best healing first (Python sorts (heals, name, stock) in reverse).
fn foods_best_first(foods: &[(String, i64, i64)]) -> Vec<(String, i64, i64)> {
    let mut f: Vec<(String, i64, i64)> = foods.iter().filter(|f| f.1 != 0).cloned().collect();
    f.sort_by(|a, b| (b.2, &b.0, b.1).cmp(&(a.2, &a.0, a.1)));
    f
}

/// (item, pieces to keep) in the order to sell them: listed duplicates, cheap food, then logs, ores, bars.
/// Loot (nests, secondary drops, rares) is never in here: the bot only sells what it gathers and makes.
pub fn sell_candidates(s: &SellSources) -> Vec<(String, i64)> {
    let mut out: Vec<(String, i64)> = s.duplicates.iter().map(|n| (n.clone(), 1)).collect();
    // Food: the best ones stay to be eaten, and so does whatever is equipped right now.
    let foods = foods_best_first(&s.foods);
    let best: Vec<&String> = foods.iter().take(s.keep_best_foods).map(|f| &f.0).collect();
    for (name, _, _) in foods.iter().rev() {
        if !best.contains(&name) && !is_equipped(&s.equipped, name) {
            out.push((name.clone(), s.keep_food));
        }
    }
    for tree in &s.trees {
        if let Some(base) = tree.strip_suffix(" Tree") {
            out.push((format!("{base} Log"), s.keep_logs));
        }
    }
    for ore in &s.ores {
        if ore.ends_with(" Ore") || ore == "Coal" {
            out.push((ore.clone(), s.keep_ores));
        }
    }
    for bar in &s.bars {
        out.push((bar.clone(), s.keep_bars));
    }
    let out: Vec<(String, i64)> = out
        .into_iter()
        .map(|(name, keep)| {
            let goal = s.goals.iter().find(|(k, _)| same_item(k, &name, 0.9)).map_or(0, |g| g.1);
            (name, keep.max(goal))
        })
        .collect();
    dedup(&out)
}

/// Cooked food with no use any more: below the best `keep_best`, and only once `keep_pieces` pieces of
/// better food are kept (242 Mackerel were sold while Combat and Thieving waited for food). Equipped
/// food is never in it.
pub fn spare_foods(foods: &[(String, i64, i64)], equipped: &[String], keep_best: usize, keep_pieces: i64) -> Vec<String> {
    let foods = foods_best_first(foods);
    let mut best: Vec<&String> = foods.iter().take(keep_best).map(|f| &f.0).collect();
    let mut kept = 0;
    for (name, stock, _) in &foods {
        if kept >= keep_pieces {
            break;
        }
        best.push(name);
        kept += stock;
    }
    foods.iter().filter(|f| !best.contains(&&f.0) && !is_equipped(equipped, &f.0)).map(|f| f.0.clone()).collect()
}

/// Pieces of a surplus to sell: part of it (`share`), never the reserve; of a listed duplicate all but
/// the pieces kept.
pub fn spare_pieces(have: i64, keep: i64, duplicate: bool, share: f64) -> i64 {
    if duplicate { have - keep } else { ((have - keep) as f64 * share) as i64 }
}

/// What to sell of one item when `need` GP are still missing: its spare pieces, at most what covers it.
pub fn sell_amount(have: i64, price: f64, keep: i64, duplicate: bool, share: f64, need: i64) -> i64 {
    let left = spare_pieces(have, keep, duplicate, share);
    if left > 0 && price > 0.0 { left.min((need as f64 / price.max(0.01)).ceil() as i64) } else { 0 }
}

/// One line of a sale plan: (item, keep, spare pieces, GP each).
pub type PlanLine = (String, i64, i64, f64);

/// The goal of a Shop item: what a material still lacks, in the card's chip order. None when the chips
/// were not all read (a missed chip would pair the wrong material with a count).
pub fn goal_short(mats: &[String], costs: &[(i64, i64)]) -> Option<BTreeMap<String, i64>> {
    if mats.is_empty() {
        return Some(BTreeMap::new());
    }
    if costs.len() < mats.len() {
        return None;
    }
    let costs = &costs[costs.len() - mats.len()..];
    Some(
        mats.iter()
            .zip(costs)
            .filter(|(_, (have, need))| *need > 0 && have < need)
            .map(|(m, (have, need))| (m.clone(), need - have))
            .collect(),
    )
}

/// Python's truth of a JSON value: null, false, 0, "" and empty lists and maps are false.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn strings(v: Option<&Value>) -> Option<Vec<String>> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
}

/// Containers opened in the bank besides `open_items.names` (Hunting gives Small Survey Findings).
const ALWAYS_OPEN: [&str; 1] = ["Small Survey Findings"];

/// The whole name of a card whose title lost its first letters ("mant Reel"): the known card of the same category and
/// level that ends with it. The purchase of "mant Reel" failed, since the next look read another part of the title.
fn full_name<'a>(e: &ShopEntry, catalog: impl Iterator<Item = &'a String>) -> Option<String> {
    if !e.name.starts_with(char::is_lowercase) {
        return None;
    }
    let level = e.level.map_or(String::new(), |l| l.to_string());
    let mut hits = catalog.filter_map(|k| {
        let mut parts = k.split('|');
        let (cat, name, skill, lvl) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let same = cat == e.category && skill == e.skill.as_deref().unwrap_or("") && lvl == level;
        (same && name.starts_with(char::is_uppercase) && name.ends_with(&e.name)).then(|| name.to_string())
    });
    hits.next().filter(|_| hits.next().is_none())
}

impl<S: FrameSource + InputTarget> Bot<S> {
    pub(crate) fn sub_flag(&self, section: &str, key: &str, default: bool) -> bool {
        self.cfg.rest.get(section).and_then(|s| s.get(key)).and_then(Value::as_bool).unwrap_or(default)
    }

    pub(crate) fn sub_list(&self, section: &str, key: &str) -> Option<Vec<String>> {
        strings(self.cfg.rest.get(section).and_then(|s| s.get(key)))
    }

    /// Does an opponent out-hit the auto-eat line: a monster on `combat.wait_for_auto_eat`, or one met in the last week?
    fn auto_eat_wanted(&self) -> bool {
        (!self.auto_eat_list().is_empty() && !self.auto_eat_owned())
            || self.rs.auto_eat_short.as_ref().is_some_and(|a| now() - a.t < 7.0 * 86400.0)
    }

    /// With `bank.block_free` or fewer free slots a new kind of item is lost: no containers are opened.
    pub(crate) fn bank_full(&self) -> bool {
        let block = self.sub_num("bank", "block_free", 2.0) as u64;
        self.status.as_ref().is_some_and(|st| match (st.bank_used, st.bank_max) {
            (Some(used), Some(max)) => max.saturating_sub(used) <= block,
            _ => false,
        })
    }

    /// Open the containers of `open_items.names` plus `ALWAYS_OPEN` in the bank. Names the save shows
    /// none of are skipped (a bank lookup costs about 12 s). True when the bank was visited.
    fn open_containers(&mut self) -> Result<bool> {
        let mut names = self.sub_list("open_items", "names").unwrap_or_default();
        // Containers the bot learned (`item_catalog` kind "container") open without a config edit.
        for extra in ALWAYS_OPEN.iter().map(|s| s.to_string()).chain(self.learned_containers()) {
            if !names.contains(&extra) {
                names.push(extra);
            }
        }
        let mut visited = false;
        for name in names {
            if self.stock_count(&name) == Some(0) {
                continue;
            }
            visited = true;
            let (opened, got) = self.g.open_items(&name)?;
            if opened > 0 && !self.g.dry_run {
                let got: Vec<String> = got.iter().map(|(n, item)| format!("+{n} {item}")).collect();
                let tail = if got.is_empty() { String::new() } else { format!(": {}", got.join(", ")) };
                self.event("open", &format!("Opened {opened} {name}{tail}"));
            }
        }
        Ok(visited)
    }

    /// Gold that stays in the purse: nothing is bought that would leave less.
    pub fn keep_gold(&self) -> i64 {
        self.sub_num("shop", "keep_gold", 0.0).max(0.0) as i64
    }

    /// Every bank stack as (name, pieces), stacks of one item added up; None when the save is unreadable.
    pub fn bank_stacks(&mut self) -> Option<Vec<(String, i64)>> {
        self.read_save(30.0);
        let stacks = self.save.as_ref()?.bank().ok()?;
        let mut out: Vec<(String, i64)> = Vec::new();
        for s in stacks {
            let name = melvor_save::display_name(&s.item);
            match out.iter_mut().find(|(n, _)| *n == name) {
                Some(slot) => slot.1 += s.quantity as i64,
                None => out.push((name, s.quantity as i64)),
            }
        }
        Some(out)
    }

    /// Pieces of `name` in the bank, from the save: 0 when no stack is named like it; None when the save
    /// cannot be read. Selling goes by this, so an unknown name is never sold.
    pub fn stock_count(&mut self, name: &str) -> Option<i64> {
        let stacks = self.bank_stacks()?;
        let best = stacks
            .iter()
            .filter(|(n, _)| same_last_word(n, name) && !other_item(n, name))
            .map(|(n, q)| (similar(n, name), *q))
            .filter(|(r, _)| *r >= 0.9)
            .max_by(|a, b| a.0.total_cmp(&b.0));
        // With every Mithril Arrow in the quiver the 100 Mithril Arrowtips counted as arrows.
        Some(best.map_or(0, |b| b.1))
    }

    /// Food in the Combat, Thieving and Agility slots, by name; None when the save cannot be read.
    fn equipped_food(&mut self) -> Option<Vec<String>> {
        self.read_save(30.0);
        let save = self.save.as_ref()?;
        let mut out = Vec::new();
        for slot in ["Combat", "Thieving", "Agility"] {
            if let Some(id) = save.selected_food(slot).ok()? {
                out.push(melvor_save::display_name(&id));
            }
        }
        Some(out)
    }

    /// Cooked food as (name, pieces, heals): pieces from the save when it can be read, else the Cooking page.
    fn food_list(&mut self) -> Vec<(String, i64, i64)> {
        let food: Vec<(String, Option<i64>, Option<i64>)> =
            self.rs.food.iter().map(|(n, (stock, heals))| (n.clone(), *stock, *heals)).collect();
        let mut out = Vec::new();
        for (name, stock, heals) in food {
            let pieces = self.stock_count(&name).or(stock).unwrap_or(0);
            out.push((name, pieces, heals.unwrap_or(0)));
        }
        out
    }

    pub(crate) fn price_of(&self, name: &str) -> Option<f64> {
        self.rs.shop.prices.iter().find(|(k, _)| same_item(k, name, 0.9)).map(|(_, p)| *p)
    }

    pub(crate) fn note_price(&mut self, name: &str, price: f64) {
        if price > 0.0 {
            let key = self.rs.shop.prices.keys().find(|k| same_item(k, name, 0.9)).cloned().unwrap_or_else(|| name.into());
            self.rs.shop.prices.insert(key, price);
        }
    }

    /// The errand round's Shop part: duplicates and spare food sold hourly, goals saved for, and a look at
    /// the Shop every `shop.every_minutes`. Never during Thieving or a fight (`errands_wait`).
    pub(crate) fn shop_errand(&mut self) -> Result<()> {
        let skill = self.current().skill.clone();
        if self.errands_must_wait() {
            return Ok(());
        }
        let t = now();
        if t - self.shop.errand_at < self.num("errand_minutes", 10.0) * 60.0 {
            return Ok(());
        }
        self.shop.errand_at = t;
        let mut visited = false;
        let open_every = self.sub_num("open_items", "every_minutes", 60.0) * 60.0;
        if t - self.shop.open_at >= open_every && !self.bank_full() {
            self.shop.open_at = t;
            visited |= self.open_containers()?;
        }
        if !self.rs.learn_queue.is_empty() {
            visited |= self.learn_items()?;
        }
        visited |= self.look_up_prices()?; // sale prices for GP per minute
        if self.sub_flag("sell", "enabled", true) && t - self.shop.spare_at >= open_every {
            self.shop.spare_at = t;
            self.sell_duplicates()?;
            self.sell_spare()?;
            visited = true;
        }
        if !self.round_in_fight {
            visited |= self.goals_round()?;
        }
        if t - self.rs.shop.read_at >= self.sub_num("shop", "every_minutes", 120.0) * 60.0 {
            self.read_shop(true, true)?;
            visited = true;
        }
        if visited {
            self.g.open_skill(&skill)?; // back to the activity's own page
        }
        Ok(())
    }

    /// The goals when due. Never beside a fight: it can smelt glass, which would end the fight.
    pub(crate) fn goals_round(&mut self) -> Result<bool> {
        let goals = self.cfg.rest.get("goals").and_then(Value::as_object).is_some_and(|g| !g.is_empty());
        if !goals || now() - self.shop.goals_at < self.num("goals_minutes", 30.0) * 60.0 {
            return Ok(false);
        }
        self.shop.goals_at = now();
        self.check_goals()?;
        Ok(true)
    }

    /// Ticked in the Shop tab (config `shop.save_for`, by `upgrade_key`).
    pub(crate) fn saves_for(&self, e: &ShopEntry) -> bool {
        let key = upgrade_key(e);
        self.sub_list("shop", "save_for").is_some_and(|l| l.contains(&key))
    }

    /// Look at the Shop and buy what is in reach: bank space first (a full bank loses items), then the
    /// cheapest upgrade. When gold is the only thing short, sell surplus for it first (`sell`), at most
    /// one round per look: after a sale and the purchase it paid for, the next upgrade waits.
    pub(crate) fn read_shop(&mut self, buy: bool, sell: bool) -> Result<()> {
        let categories =
            self.sub_list("shop", "categories").unwrap_or_else(|| SHOP_CATEGORIES.iter().map(|s| s.to_string()).collect());
        let auto_eat = self.auto_eat_wanted();
        let mut look = categories.clone();
        if auto_eat && !look.iter().any(|c| c == "Combat Upgrades") {
            look.push("Combat Upgrades".into());
        }
        let mut entries = self.g.survey_shop(&look)?;
        for e in &mut entries {
            if let Some(full) = full_name(e, self.rs.shop.catalog.keys()) {
                e.name = full;
            }
        }
        let ranged = Regex::new(r"(?i)\b(bow|arrows?|quiver|ranged|archer)")?;
        for e in &entries {
            if ranged.is_match(&e.name) && !self.rs.shop.ranged_seen.contains(&e.name) {
                self.rs.shop.ranged_seen.push(e.name.clone());
                let text = format!("Shop ({}) has a ranged item: {}", e.category, e.name);
                self.event("game", &text);
            }
        }
        if !categories.iter().any(|c| c == "Combat Upgrades") {
            // Looked at only for Auto Eat: the other combat upgrades are not on the list.
            entries.retain(|e| e.category != "Combat Upgrades" || e.name.starts_with("Auto Eat"));
        }
        let reads: Vec<i64> = entries.iter().flat_map(|e| e.costs.iter()).filter(|c| c.1 >= 5000).map(|c| c.0).collect();
        let top = self.g.read_gold()?;
        // Python leaves the gold unknown without a gold chip; the save knows it (up to 10 s old).
        let gold = vote_gold(&reads, top).or_else(|| {
            self.read_save(30.0);
            self.save.as_ref().map(|s| s.header.gp)
        });
        if let Some(g) = gold {
            self.shop.gold = Some(g);
            let coins = self.save.as_ref().map(|s| s.header.slayer_coins);
            learn_prices(&mut self.rs.shop.catalog, &mut entries, g, coins);
        }
        self.rs.shop.read_at = now();
        let gold = self.shop.gold;
        let keep = self.keep_gold();
        let missing: Vec<Vec<(Missing, String)>> =
            entries.iter().map(|e| upgrade_missing(e, &self.levels, gold, keep)).collect();
        let ready: Vec<usize> = (0..entries.len()).filter(|&i| missing[i].is_empty()).collect();
        // Ticked in the Shop tab: bought before anything else, and nothing else spends what it waits for. Bank space
        // is the exception once the bank is full: then new items are lost.
        let pinned: Vec<bool> = entries.iter().map(|e| self.saves_for(e)).collect();
        let bank_full = self.bank_full();
        let rank = |i: usize| match pinned[i] {
            true => 0,
            false => 1 + shop_rank(&entries[i], auto_eat),
        };
        let held: Vec<bool> = (0..entries.len())
            .map(|i| {
                !pinned[i]
                    && !(bank_full && entries[i].category == "Bank Slots")
                    && (0..entries.len()).filter(|&p| pinned[p]).any(|p| {
                        let short: Vec<Missing> = missing[p].iter().map(|m| m.0).collect();
                        spends_savings(&entries[p], &short, &entries[i], gold)
                    })
            })
            .collect();
        if buy && sell && self.sub_flag("sell", "enabled", true) && ready.is_empty() && !self.g.dry_run {
            // Short of gold only? Then sell some surplus for it: bank space first, then the cheapest.
            let mut short: Vec<(u8, i64, usize)> = Vec::new();
            for (i, e) in entries.iter().enumerate() {
                let kinds: Vec<Missing> = missing[i].iter().map(|m| m.0).collect();
                let chips = dedup(&e.costs);
                let gold_chip = chips.iter().find(|c| c.1 >= 5000 && gold.is_none_or(|g| within(c.0, g, 0.05, 200.0)));
                if let Some(&(have, need)) = gold_chip
                    && kinds == [Missing::Gold]
                    && !held[i]
                {
                    short.push((rank(i), need + keep - have, i));
                }
            }
            if let Some(&(_, gap, i)) = short.iter().min_by_key(|s| (s.0, s.1)) {
                let name = entries[i].name.clone();
                if gap as f64 <= self.sub_num("sell", "max_gap", 20000.0) && self.sell_for(gap, &name)? >= gap {
                    self.rs.shop.entries = entries;
                    return self.read_shop(true, false); // the gold is there now: buy it
                }
            }
        }
        if !ready.is_empty() {
            let names: Vec<&str> = ready.iter().map(|&i| entries[i].name.as_str()).collect();
            info!("shop: in reach now: {}", names.join(", "));
        }
        self.save_state();
        let (buy_bank, buy_upgrades) = (self.sub_flag("shop", "buy_bank", true), self.sub_flag("shop", "buy_upgrades", true));
        let t = now();
        let mut wanted: Vec<usize> = ready
            .iter()
            .copied()
            .filter(|&i| pinned[i] || if entries[i].category == "Bank Slots" { buy_bank } else { buy_upgrades })
            .filter(|&i| !held[i])
            .filter(|&i| t - self.rs.shop.failed.get(&entries[i].name).copied().unwrap_or(0.0) > 4.0 * 3600.0)
            .collect();
        // Saving: while a priority item (rank 1) is not affordable yet, buy nothing below it except bank
        // space, or the gold never piles up for it.
        // Only for one that gold alone keeps away: Auto Eat 2 also wants the Venom Pit dungeon done twice, and no other
        // upgrade would ever be bought while that waits.
        let gold_only = |i: usize| !missing[i].is_empty() && missing[i].iter().all(|m| m.0 == Missing::Gold);
        let saving: Vec<usize> = (0..entries.len()).filter(|&i| (pinned[i] || rank(i) == 2) && gold_only(i)).collect();
        self.shop.saving = !saving.is_empty();
        if self.shop.saving {
            // For a ticked one `held` has already left out what would spend the gold.
            if saving.iter().any(|&i| !pinned[i]) {
                wanted.retain(|&i| rank(i) <= 2);
            }
            if t - self.shop.saving_logged > 3600.0 {
                self.shop.saving_logged = t;
                let names: Vec<&str> = saving.iter().map(|&i| entries[i].name.as_str()).collect();
                info!("shop: saving for {}", names.join(", "));
            }
        }
        self.rs.shop.entries = entries.clone();
        self.save_state();
        if wanted.is_empty() || !buy {
            return Ok(());
        }
        let max_need = |e: &ShopEntry| e.costs.iter().map(|c| c.1).max().unwrap_or(0);
        wanted.sort_by_key(|&i| (rank(i), max_need(&entries[i])));
        let pick = entries[wanted[0]].clone();
        info!("shop: buying {} ({})", pick.name, pick.category);
        let bought = self.g.buy_upgrade(&pick)?;
        if self.g.dry_run {
            return Ok(());
        }
        if !bought {
            // Leave it a few hours, not every look. A second failure within 12 h waits a day: Desert Plains - Area
            // Effect Removal (Slayer) failed every 4 h, each try a trip to the Shop.
            let t = now();
            let again = self.rs.shop.failed.get(&pick.name).is_some_and(|f| t - f < 12.0 * 3600.0);
            self.rs.shop.failed.insert(pick.name.clone(), if again { t + 20.0 * 3600.0 } else { t });
            self.save_state();
            return Ok(());
        }
        self.shop.bought += 1;
        if pick.name.starts_with("Auto Eat") {
            self.rs.auto_eat_short = None; // the next one only when a monster out-hits the new line
        }
        let gold_costs: Vec<i64> =
            pick.costs.iter().filter(|c| gold.is_some_and(|g| g != 0 && within(c.0, g, 0.05, 200.0))).map(|c| c.1).collect();
        let price = gold_costs.iter().copied().max().unwrap_or(0);
        let other = pick.costs.iter().map(|c| c.1).filter(|n| !gold_costs.contains(n)).max();
        let spent = match (price, other) {
            (p, _) if p > 0 => format!("{} GP", thousands(p)),
            (_, Some(o)) => format!("{} coins", thousands(o)),
            _ => "its materials".into(),
        };
        self.event("bought", &format!("{} ({}) for {spent}", pick.name, pick.category));
        // See what the gold allows next, a few in a row at most, without selling for it.
        let again = !self.shop.bought.is_multiple_of(4);
        self.read_shop(again, false)
    }

    /// Where a sale's candidates come from now: the save's food slots, the cards seen, the smithy,
    /// and every goal that keeps an item.
    fn sell_sources(&mut self) -> SellSources {
        let num = |b: &Self, k: &str, d: f64| b.sub_num("sell", k, d) as i64;
        let equipped = self.equipped_food();
        // Without the food slots no food is sold (Python read them from the Thieving and Combat pages).
        let foods = if equipped.is_some() { self.food_list() } else { Vec::new() };
        let cards = |b: &Self, skill: &str| -> Vec<String> {
            match b.g.last_cards.get(skill) {
                Some(c) if !c.is_empty() => c.iter().map(|(n, _)| n.clone()).collect(),
                _ => b.rs.known_targets.get(skill).cloned().unwrap_or_default(),
            }
        };
        // What a supply step gathers stays up to its goal: Normal Logs were cut to 800 (Fletching, a
        // scarecrow stack, Ranching repairs) and then sold back down to 250.
        let bar_steps: Vec<_> = self.cfg.rotation.iter().filter(|s| s.is_enabled()).chain(self.supply.iter().map(|s| &s.1)).filter(|s| crate::feeds::has_feeds(s)).cloned().collect();
        let ore_goals: Vec<(String, i64)> =
            bar_steps.iter().filter_map(|s| self.step_feeds(s)).flat_map(|(_, f)| f).map(|f| (f.item.clone(), f.goal())).collect();
        let mut goals: Vec<(String, i64)> = vec![
            ("Coal".into(), self.sub_num("mining", "coal_goal", 400.0) as i64), // Coal feeds Steel and better bars
            ("Normal Log".into(), self.sub_num("ranching", "normal_logs", 100.0) as i64), // ranch repairs
        ];
        let mut raise = |name: String, n: i64| match goals.iter_mut().find(|(k, _)| *k == name) {
            Some(slot) => slot.1 = slot.1.max(n),
            None => goals.push((name, n)),
        };
        for act in &self.cfg.rotation {
            if let Some(cond) = act.rest.get("only_while_stock_below").and_then(Value::as_array)
                && let (Some(item), Some(n)) = (cond.first().and_then(Value::as_str), cond.get(1).and_then(Value::as_f64))
            {
                raise(item.to_string(), n as i64);
            }
            if let Some(n) = act.rest.get("until").and_then(Value::as_f64) {
                let item = until_item(act);
                if !item.is_empty() {
                    raise(item, n as i64);
                }
            }
        }
        for s in crate::supplies::supplies(&self.cfg) {
            raise(s.item, s.goal);
        }
        for (item, n) in ore_goals {
            raise(item, n); // the ore a bar step mined
        }
        for (item, n) in self.kept_for_potions() {
            raise(item, n);
        }
        // Saving for a Shop item: never sell its materials.
        if let Some(gs) = self.cfg.rest.get("goals").and_then(Value::as_object) {
            for (name, goal) in gs {
                if !self.rs.shop.goals_done.contains_key(name) {
                    for m in strings(goal.get("materials")).unwrap_or_default() {
                        raise(m, 1_000_000_000);
                    }
                }
            }
        }
        SellSources {
            duplicates: self.sub_list("sell", "duplicates").unwrap_or_default(),
            foods,
            equipped: equipped.unwrap_or_default(),
            trees: cards(self, "Woodcutting"),
            ores: cards(self, "Mining"),
            bars: self.smithy.counts.keys().cloned().collect(),
            goals,
            keep_best_foods: num(self, "keep_best_foods", 2.0).max(0) as usize,
            keep_food: num(self, "keep_food", 100.0),
            keep_logs: num(self, "keep_logs", 200.0),
            keep_ores: num(self, "keep_ores", 200.0),
            keep_bars: num(self, "keep_bars", 100.0),
        }
    }

    /// Sell one item; journal and price memory follow. Returns the GP received.
    pub(crate) fn sell_one(&mut self, name: &str, why: &str, plan: &mut dyn FnMut(i64, f64, bool) -> i64) -> Result<i64> {
        let mut unit = 0.0;
        // The save's count is the truth: a stack of 15 Hard Leather Boots was read as 3, "3 for 1983 GP" was
        // "sold" and the journal said so while all 15 stayed. A stack read that disagrees sells nothing.
        let saved = self.bank_count(name);
        let sale = self.g.sell_item(name, &mut |have, price, worn| {
            unit = price;
            if let Some(n) = saved
                && n != have
            {
                tracing::warn!("sell: the bank panel reads {have} {name}, the save says {n} - not selling");
                return 0;
            }
            plan(have, price, worn)
        })?;
        self.note_price(name, unit);
        if sale.gp > 0 {
            let text = format!("{} {name} for {} GP{why}", thousands(sale.pieces), thousands(sale.gp));
            self.event("sold", &text);
            self.shop.sold += sale.gp;
        }
        Ok(sale.gp)
    }

    /// Sell surplus until about `gap` GP has come in. Nothing is sold unless the whole surplus covers the
    /// gap: selling a little without reaching the goal only shrinks the stock. Returns the GP received.
    pub(crate) fn sell_for(&mut self, gap: i64, what: &str) -> Result<i64> {
        let share = self.sub_num("sell", "share", 0.5);
        let dupes = self.sub_list("sell", "duplicates").unwrap_or_default();
        info!("sell: {gap} GP short for {what}");
        if self.rs.food.is_empty() {
            self.read_food()?;
        }
        let sources = self.sell_sources();
        let mut plan: Vec<PlanLine> = Vec::new();
        let mut value = 0.0;
        for (name, keep) in sell_candidates(&sources) {
            if value >= gap as f64 {
                break;
            }
            // The save gives the count and a price never changes: a known price saves a trip to the bank.
            let (have, unit) = match (self.stock_count(&name), self.price_of(&name)) {
                (Some(0), _) => continue,
                (Some(have), Some(price)) => (have, price),
                _ => match self.g.appraise_item(&name)? {
                    Some((have, price)) => {
                        self.note_price(&name, price);
                        (have, price)
                    }
                    None => continue,
                },
            };
            let spare = spare_pieces(have, keep, dupes.contains(&name), share);
            if spare > 0 && unit > 0.0 {
                value += spare as f64 * unit;
                plan.push((name, keep, spare, unit));
            }
        }
        let shown: Vec<String> = plan.iter().map(|(n, _, s, u)| format!("{n} {s} x {u:.0}")).collect();
        info!("sell: surplus worth {value:.0} GP: {}", if shown.is_empty() { "nothing to spare".into() } else { shown.join(", ") });
        if value < gap as f64 {
            info!("sell: not enough for {what} yet - selling nothing");
            return Ok(0);
        }
        let mut got = 0;
        for (name, keep, _, _) in plan {
            if got >= gap {
                break;
            }
            let need = gap - got;
            let dupe = dupes.contains(&name);
            got += self.sell_one(&name, "", &mut |have, price, _| sell_amount(have, price, keep, dupe, share, need))?;
        }
        self.save_state();
        Ok(got)
    }

    /// Sell what has no use any more, without waiting for a gold shortage: `sell.always` (Junk from
    /// Fishing) and cooked food below the best few (the best ones and the equipped ones stay).
    pub(crate) fn sell_spare(&mut self) -> Result<i64> {
        let mut names: Vec<(String, i64)> = self.sub_list("sell", "always").unwrap_or_default().into_iter().map(|n| (n, 0)).collect();
        if self.sub_flag("sell", "old_food", true) && !self.rs.food.is_empty() {
            // Without the food slots (save unreadable) no food is sold.
            if let Some(equipped) = self.equipped_food() {
                let foods = self.food_list();
                let keep_best = self.sub_num("sell", "keep_best_foods", 2.0).max(0.0) as usize;
                let keep_pieces = self.sub_num("sell", "keep_food_pieces", 500.0) as i64;
                // What a step, a supply or a potion still needs stays, also when it is poor food.
                let goals = self.sell_sources().goals;
                let kept = |name: &str| goals.iter().find(|(k, _)| same_item(k, name, 0.9)).map_or(0, |g| g.1);
                names.extend(spare_foods(&foods, &equipped, keep_best, keep_pieces).into_iter().map(|n| (n.clone(), kept(&n))));
            }
        }
        let mut got = 0;
        for (name, keep) in names {
            if self.stock_count(&name).is_some_and(|n| n <= keep) {
                continue;
            }
            got += self.sell_one(&name, " (no use any more)", &mut |have, _, _| (have - keep).max(0))?;
        }
        Ok(got)
    }

    /// Sell every spare piece of the items the user listed as "one is enough" (`sell.duplicates`); one
    /// always stays, and a worn one counts: then the whole bank stack is spare.
    pub(crate) fn sell_duplicates(&mut self) -> Result<i64> {
        let mut got = 0;
        for name in self.sub_list("sell", "duplicates").unwrap_or_default() {
            if self.stock_count(&name) == Some(0) {
                continue; // none in the bank
            }
            got += self.sell_one(&name, " (duplicates)", &mut |have, _, worn| have - if worn { 0 } else { 1 })?;
        }
        Ok(got)
    }

    /// Save up for a Shop item the user named (`goals`, e.g. The Grain Mill: Oak Log, Stone and Molten
    /// Glass in the card's chip order). What is short steers Woodcutting and Mining (`goal_target`), Molten
    /// Glass is smelted from bought sand, and the item is bought once every chip is covered.
    pub(crate) fn check_goals(&mut self) -> Result<()> {
        let goals: Vec<(String, Value)> = match self.cfg.rest.get("goals").and_then(Value::as_object) {
            Some(g) => g.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            None => return Ok(()),
        };
        let mut needs = BTreeMap::new();
        for (name, goal) in goals {
            if self.rs.shop.goals_done.contains_key(&name) {
                continue;
            }
            let category = goal.get("category").and_then(Value::as_str).unwrap_or("Farming").to_string();
            let Some(card) = self.g.shop_item(&category, &name)? else {
                info!("goals: no card for {name} in {category}");
                // The user may buy it themselves (The Grain Mill was): a card that stays away for three
                // looks in a row ends the saving, so its materials are no longer kept from sale.
                let misses = self.rs.shop.goal_misses.entry(name.clone()).or_default();
                *misses += 1;
                if *misses >= 3 && !self.g.dry_run {
                    self.rs.shop.goals_done.insert(name.clone(), now());
                    self.event("game", &format!("{name} is no longer in the Shop (bought?): stopped saving for it"));
                }
                continue;
            };
            self.rs.shop.goal_misses.remove(&name);
            let mats = strings(goal.get("materials")).unwrap_or_default();
            let Some(short) = goal_short(&mats, &card.costs) else {
                info!("goals: {name}: {} cost chips read for {} materials - not judged", card.costs.len(), mats.len());
                if let Some(old) = self.shop.goal_needs.get(&name).cloned() {
                    needs.insert(name, old);
                }
                continue;
            };
            if short.is_empty() && card.enabled {
                self.g.hold(&card.buy, &format!("buy {name}"), 4.0, true)?;
                if !self.g.dry_run {
                    self.rs.shop.goals_done.insert(name.clone(), now());
                    self.event("bought", &format!("{name} bought (saved up: {})", mats.join(", ")));
                }
                continue;
            }
            if self.shop.goal_needs.get(&name) != Some(&short) {
                let list: Vec<String> = short.iter().map(|(m, n)| format!("{} {m}", thousands(*n))).collect();
                self.event("game", &format!("Saving for {name}: still short {}", list.join(", ")));
            }
            needs.insert(name, short);
        }
        let glass = needs.values().filter_map(|s| s.get("Molten Glass").copied()).max().unwrap_or(0);
        self.shop.goal_needs = needs;
        self.save_state();
        if glass > 0 {
            let batch = self.num("goals_glass_batch", 200.0) as i64;
            self.supply_glass(glass.min(batch))?;
        }
        Ok(())
    }

    /// Smelt Molten Glass (1 Bucket of Sand each); sand comes from the Shop (as many as its Buy Quantity).
    fn supply_glass(&mut self, count: i64) -> Result<()> {
        let mut sand = self.stock_count("Bucket of Sand");
        let rounds = ((count + 99) / 100).clamp(1, 5);
        for _ in 0..rounds {
            if sand.is_some_and(|s| s >= count) {
                break;
            }
            let Some(card) = self.g.shop_item("Items & Materials", "Bucket of Sand")? else { break };
            let price = card.costs.iter().map(|c| c.1).max().unwrap_or(0);
            let gold = self.shop.gold.or_else(|| self.save.as_ref().map(|s| s.header.gp)).unwrap_or(0);
            if !card.enabled || gold - price < self.keep_gold() {
                break;
            }
            self.g.hold(&card.buy, "buy Bucket of Sand", 4.0, true)?;
            if self.g.dry_run {
                break;
            }
            sand = None; // how many came depends on the Shop's Buy Quantity
            self.shop.gold = Some(gold - price);
            let text = format!("Bucket of Sand for {} GP (Molten Glass for a goal; the Shop's Buy Quantity)", thousands(price));
            self.event("bought", &text);
        }
        let made = self.g.make_count("Smithing", "Smelting", "Molten Glass", count, 2.5)?;
        if made > 0 && !self.g.dry_run {
            self.event("activity", &format!("Smelted about {made} Molten Glass for a goal"));
        }
        Ok(())
    }

    /// Make Vials for Herblore: buy Bucket of Sand when short (100 for 500 GP, allowed by the user), smelt
    /// Molten Glass (two per pack), craft Pack of Vials (20 Vials each, `herblore.vial_packs`). True when
    /// packs were made.
    pub(crate) fn supply_vials(&mut self) -> Result<bool> {
        let packs = self.sub_num("herblore", "vial_packs", 10.0) as i64;
        let glass = 2 * packs;
        if self.stock_count("Bucket of Sand").is_none_or(|s| s < glass)
            && let Some(card) = self.g.shop_item("Items & Materials", "Bucket of Sand")?
            && card.enabled
        {
            let price = card.costs.iter().map(|c| c.1).max().unwrap_or(0);
            let gold = self.shop.gold.or_else(|| self.save.as_ref().map(|s| s.header.gp)).unwrap_or(0);
            if gold - price >= self.keep_gold() {
                self.g.hold(&card.buy, "buy Bucket of Sand", 4.0, true)?;
                if !self.g.dry_run {
                    self.shop.gold = Some(gold - price);
                    self.event("bought", &format!("Bucket of Sand x100 for {} GP (for vials)", thousands(price)));
                }
            }
        }
        self.g.make_count("Smithing", "Smelting", "Molten Glass", glass, 2.5)?;
        let made = self.g.make_count("Crafting", "Materials & Gems", "Pack of Vials", packs, 3.0)?;
        if made > 0 && !self.g.dry_run {
            self.event("activity", &format!("Made {made} Pack of Vials for Herblore"));
        }
        Ok(made > 0)
    }

    /// A card target for a Woodcutting or Mining step that brings in what a goal still needs, or Normal
    /// Logs for the ranch repairs. Not for steps with their own aim (`only`, `until`, a stock goal).
    pub(crate) fn goal_target(&mut self, step: &Step, target: &str) -> Option<String> {
        let skill = step.skill.as_str();
        if !matches!(skill, "Woodcutting" | "Mining")
            || ["only", "until", "only_while_stock_below"].iter().any(|k| step.rest.get(*k).is_some_and(truthy))
        {
            return None;
        }
        let pick = self.goal_card(skill, target)?;
        let why: Vec<&str> = self.shop.goal_needs.keys().map(String::as_str).collect();
        let why = if self.g.farm.seedless_crops.contains(&pick) {
            "seeds for its farm plot".to_string()
        } else if why.is_empty() {
            "the ranch repairs".to_string()
        } else {
            why.join(", ")
        };
        info!("{skill}: {pick} for {why}");
        Some(pick)
    }

    fn goal_card(&mut self, skill: &str, target: &str) -> Option<String> {
        if skill == "Woodcutting" && !target.contains("Bush") {
            // A tree plot without seeds: its seeds drop while cutting that tree (Oak Tree Seeds from Oak Trees).
            if let Some(tree) = self.g.farm.seedless_crops.iter().find(|c| c.ends_with(" Tree")) {
                return Some(tree.clone());
            }
            // Ranching maintenance ("Repair All Possible") takes Normal Logs: keep `ranching.normal_logs`.
            let goal = self.sub_num("ranching", "normal_logs", 100.0) as i64;
            if self.stock_count("Normal Log").is_some_and(|n| n < goal) {
                return Some("Normal Tree".into());
            }
        }
        for m in self.shop.goal_needs.values().flat_map(|s| s.keys()) {
            if skill == "Woodcutting"
                && let Some(base) = m.strip_suffix(" Log")
            {
                return Some(format!("{base} Tree")); // Oak Log -> Oak Tree
            }
            if skill == "Mining" && (m.ends_with(" Ore") || ["Stone", "Coal", "Rune Essence"].contains(&m.as_str())) {
                return Some(m.clone()); // cards are named after what they give
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(category: &str, name: &str, costs: &[(i64, i64)]) -> ShopEntry {
        ShopEntry { category: category.into(), name: name.into(), costs: costs.to_vec(), ..Default::default() }
    }

    #[test]
    fn thousands_like_python() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(-1234567), "-1,234,567");
    }

    #[test]
    fn missing_gold_level_and_material() {
        let mut levels = BTreeMap::new();
        levels.insert("Woodcutting".to_string(), 20);
        let mut e = entry("Woodcutting", "Axe", &[(30_000, 25_000), (3, 10)]);
        e.skill = Some("Woodcutting".into());
        e.level = Some(25);
        let m = upgrade_missing(&e, &levels, Some(30_000), 10_000);
        let kinds: Vec<Missing> = m.iter().map(|x| x.0).collect();
        assert_eq!(kinds, vec![Missing::Level, Missing::Gold, Missing::Material]);
        assert_eq!(m[1].1, "gold 30,000/25,000 + 10,000 reserve");
        // Slayer Coins: thousands, but another "have" than the gold.
        let coins = entry("Slayer", "Slayer Loadout", &[(1_200, 5_000)]);
        assert_eq!(upgrade_missing(&coins, &levels, Some(90_000), 0)[0].0, Missing::Material);
        assert_eq!(upgrade_missing(&entry("Mining", "x", &[]), &levels, None, 0)[0].0, Missing::Price);
        let mut unread = entry("Fishing", "x", &[(700_240, 500_000), (701, 600)]);
        unread.chips = 2;
        assert!(upgrade_missing(&unread, &levels, Some(700_240), 0).is_empty());
        unread.chips = 3;
        assert_eq!(upgrade_missing(&unread, &levels, Some(700_240), 0)[0].0, Missing::Price);
        let ok = entry("Bank Slots", "+25 Bank Slots", &[(90_000, 40_000)]);
        assert!(upgrade_missing(&ok, &levels, Some(90_000), 40_000).is_empty());
    }

    #[test]
    fn bank_slots_rank_first() {
        assert_eq!(shop_rank(&entry("Bank Slots", "+25 Bank Slots", &[]), false), 0);
        assert_eq!(shop_rank(&entry("Combat Upgrades", "Auto Eat 2", &[]), true), 1);
        assert_eq!(shop_rank(&entry("Combat Upgrades", "Auto Eat 2", &[]), false), 2);
        assert_eq!(shop_rank(&entry("Mining", "Pickaxe", &[]), false), 2);
    }

    #[test]
    fn the_last_look_survives_a_restart() {
        let state = ShopState { entries: vec![entry("Mining", "Big Pickaxe", &[(30_000, 90_000)])], ..Default::default() };
        let back: ShopState = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(back.entries, state.entries);
        assert!(serde_json::from_str::<ShopState>("{}").unwrap().entries.is_empty(), "an older state file");
    }

    #[test]
    fn a_ticked_upgrade_keeps_its_gold() {
        let gold = Some(30_000);
        let saved = entry("Mining", "Big Pickaxe", &[(30_000, 90_000)]);
        let cheap = entry("Fishing", "Rod", &[(30_000, 10_000)]);
        let coins = entry("Slayer", "Loadout", &[(8_000, 5_000)]);
        assert!(spends_savings(&saved, &[Missing::Gold], &cheap, gold));
        assert!(!spends_savings(&saved, &[Missing::Gold], &coins, gold), "coins are not what it waits for");
        // In reach, or out of reach for a level: nothing to save.
        assert!(!spends_savings(&saved, &[], &cheap, gold));
        assert!(!spends_savings(&saved, &[Missing::Gold, Missing::Level], &cheap, gold));
        assert_eq!(upgrade_key(&cheap), "Fishing|Rod|None|None");
    }

    #[test]
    fn prices_are_voted() {
        let mut catalog = BTreeMap::new();
        // Three reads: the gold need once lost its thousands, the material was read twice.
        for costs in [[(50_000, 15_000), (3, 750)], [(50_000, 15_000), (4, 750)], [(50_000, 15), (5, 750)]] {
            let mut e = vec![entry("Mining", "Pickaxe", &costs)];
            learn_prices(&mut catalog, &mut e, 50_000, None);
            assert_eq!(e[0].costs, vec![(50_000, 15_000), (costs[1].0, 750)]);
        }
        // Three materials of 750 each stay three (The Grain Mill), in the card's order.
        let mut e = vec![entry("Farming", "The Grain Mill", &[(50_000, 40_000), (1, 750), (0, 750), (2, 750)])];
        learn_prices(&mut catalog, &mut e, 50_000, None);
        assert_eq!(e[0].costs, vec![(50_000, 40_000), (1, 750), (0, 750), (2, 750)]);
    }

    #[test]
    fn coins_and_items_are_not_gold() {
        let mut catalog = BTreeMap::new();
        // Old votes took both needs for gold.
        let key = "Slayer|Desert Plains - Area Effect Removal|None|None".to_string();
        let votes = catalog.entry(key).or_insert_with(PriceVotes::default);
        votes.gold.insert("12500".into(), 17);
        votes.gold.insert("700000".into(), 17);
        let mut e = vec![entry("Slayer", "Desert Plains - Area Effect Removal", &[(13_120, 700_000), (0, 12_500)])];
        learn_prices(&mut catalog, &mut e, 59_000, Some(13_120));
        assert_eq!(e[0].costs, vec![(13_120, 700_000), (0, 12_500)]);
        assert!(!upgrade_missing(&e[0], &BTreeMap::new(), Some(59_000), 0).is_empty());
    }

    #[test]
    fn gold_vote_prefers_cards_close_to_the_top_bar() {
        assert_eq!(vote_gold(&[232_215, 32_215, 232_215], Some(232_200)), Some(232_215));
        assert_eq!(vote_gold(&[32_215], Some(232_200)), Some(232_200));
        assert_eq!(vote_gold(&[5, 7, 7], None), Some(7));
        assert_eq!(vote_gold(&[], Some(1)), None);
    }

    fn sources() -> SellSources {
        SellSources {
            duplicates: vec!["Balaclava".into()],
            foods: vec![
                ("Shrimp".into(), 300, 30),
                ("Lobster".into(), 200, 120),
                ("Trout".into(), 0, 60),
                ("Glowfin".into(), 500, 200),
                ("Sardine".into(), 80, 40),
            ],
            equipped: vec!["Sardine".into()],
            trees: vec!["Normal Tree".into(), "Oak Tree".into(), "Raspberry Bush".into()],
            ores: vec!["Copper Ore".into(), "Coal".into(), "Rune Essence".into()],
            bars: vec!["Iron Bar".into()],
            goals: vec![("Coal".into(), 400), ("Normal Log".into(), 800), ("Oak Log".into(), 1_000_000_000)],
            keep_best_foods: 2,
            keep_food: 100,
            keep_logs: 250,
            keep_ores: 100,
            keep_bars: 250,
        }
    }

    #[test]
    fn candidates_keep_reserves_and_never_sell_loot() {
        let c = sell_candidates(&sources());
        assert_eq!(
            c,
            vec![
                ("Balaclava".to_string(), 1),
                ("Shrimp".to_string(), 100), // cheapest food first; Sardine is equipped, Glowfin and Lobster best
                ("Normal Log".to_string(), 800),
                ("Oak Log".to_string(), 1_000_000_000),
                ("Copper Ore".to_string(), 100),
                ("Coal".to_string(), 400),
                ("Iron Bar".to_string(), 250),
            ]
        );
    }

    #[test]
    fn spare_food_keeps_the_best_pieces() {
        let s = sources();
        // Best two (Glowfin, Lobster) stay; 500 pieces kept is reached with Glowfin already.
        assert_eq!(spare_foods(&s.foods, &s.equipped, 2, 500), vec!["Shrimp".to_string()]);
        // A bigger reserve keeps Shrimp too; the equipped Sardine is never spare.
        assert!(spare_foods(&s.foods, &s.equipped, 2, 900).is_empty());
        assert_eq!(spare_foods(&s.foods, &[], 1, 0), vec!["Lobster".to_string(), "Sardine".into(), "Shrimp".into()]);
    }

    #[test]
    fn amounts_never_touch_the_reserve() {
        assert_eq!(spare_pieces(500, 250, false, 0.5), 125);
        assert!(spare_pieces(100, 250, false, 0.5) <= 0); // below the reserve: nothing to spare
        assert_eq!(spare_pieces(3, 1, true, 0.5), 2);
        // 1,000 GP short at 7 GP a piece: 143 pieces, within the 125 spare -> 125.
        assert_eq!(sell_amount(500, 7.0, 250, false, 0.5, 1000), 125);
        assert_eq!(sell_amount(500, 7.0, 250, false, 0.5, 70), 10);
        assert_eq!(sell_amount(200, 7.0, 250, false, 0.5, 70), 0);
        assert_eq!(sell_amount(500, 0.0, 250, false, 0.5, 70), 0);
    }

    #[test]
    fn a_cut_title_gets_its_whole_name() {
        let known: Vec<String> = ["Fishing|Adamant Reel|Fishing|45", "Fishing|Rune Reel|Fishing|55", "Fishing|mant Reel|Fishing|45"]
            .map(String::from)
            .to_vec();
        let cut = |name: &str, level| ShopEntry {
            category: "Fishing".into(),
            name: name.into(),
            skill: Some("Fishing".into()),
            level: Some(level),
            ..Default::default()
        };
        assert_eq!(full_name(&cut("mant Reel", 45), known.iter()).as_deref(), Some("Adamant Reel"));
        assert_eq!(full_name(&cut("mant Reel", 55), known.iter()), None);
        assert_eq!(full_name(&cut("Rune Reel", 55), known.iter()), None);
    }

    #[test]
    fn goal_short_needs_every_chip() {
        let mats: Vec<String> = ["Oak Log", "Stone", "Molten Glass"].map(String::from).to_vec();
        let short = goal_short(&mats, &[(50_000, 40_000), (1, 750), (750, 750), (10, 750)]).unwrap();
        assert_eq!(short.get("Oak Log"), Some(&749));
        assert_eq!(short.get("Stone"), None);
        assert_eq!(short.get("Molten Glass"), Some(&740));
        assert_eq!(goal_short(&mats, &[(1, 750), (0, 750)]), None);
        assert_eq!(goal_short(&[], &[(1, 2)]), Some(BTreeMap::new()));
    }
}
