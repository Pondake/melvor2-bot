//! The Bank page, ported from `bot/game.py`: opening it, the search box, the tabs (placed by
//! position, the orange ones first), selecting one item and reading its panel on the right
//! (title, Equip blocks, Sell block, description), and equipping food and gear from it.
//!
//! Selling, buying, opening containers and upgrades are not here yet; the panel reads they need
//! (`sell_block`, `gear_panel`, `worn_in_panel`) are.
//!
//! The parsing of panel lines is kept in free functions that take a `px` mapping, so it can be
//! tested without a frame.

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget, Key, py_round};
use regex::Regex;
use tracing::{info, warn};

use crate::nav::PAGE_SETTLE;
use crate::small::parse_amount;
use crate::text::{find, norm, same_item, similar};
use crate::Game;

/// Left edge of the bank's item panel (Selected Item), as a share of the width. At 2140 px wide the
/// panel starts at 0.69: from 0.72 its headers ("Combat" under Equip Food) were cut and no food went on.
pub const BANK_PANEL_X: f64 = 0.685;
/// The panel is this wide in reference px, whatever the UI scale: on a scaled frame of 1768 px it starts at 0.66.
const BANK_PANEL_W: f64 = 690.0;

/// At most this many tabs: more means the spacing guess went wrong.
pub const MAX_TABS: usize = 16;

/// (kind, pattern in the item's description); the first match wins.
pub const ITEM_KINDS: &[(&str, &str)] = &[
    ("container", r"\bContains\b|Open Item"),
    ("compost", r"used as Compost"),
    ("bait", r"used as Bait"),
    ("gear", r"Primary Slot|Equipment|Equip Item|Toolbelt"),
    ("food", r"Heals|\+\s*\d+\s*HP|Consumable: Yes"),
    ("seed", r"\bSeeds?\b"),
];

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(TAB_LABEL, r"^Tab\s*(\d+)$");
re!(ICON_SCRAPS, r"^(?:\S{1,2}\s+)+");
re!(NAME_WORD, r"^(?:[A-Za-z']+|2H|\([A-Za-z]+\))$");
re!(UPGRADED, r"(?i)\(\s*u\s*\)?\s*$");
re!(POTION_COUNT, r"\s*\([\d,.]+[KkMm]?\)\s*$");
re!(POTION_TIER, r"\s+P\s*[\dIl]+\s*-?\s*[A-Z]?\s*$|\s+P\s*$");
re!(TITLE_TIER, r"\bP\s?([\dIl]+)\s*-\s*([A-Z])\b");
re!(BRACKETS, r"\s*\(.*?\)");
re!(POTION_WORD, r"\bPotion\b");
re!(LEVEL_NEED, r"(Defence|Attack|Strength|Ranged|Magic) Level\s*(\d+)");
re!(EQUIP_TO, r"(?i)Equip To\W");
re!(LOCKED_SLOT, r"Purchase|Achieve|Requires|Unlock");
re!(SELL_N, r"(?i)sell\s+(\d+)\s+for");
// "WII Replace" is how OCR reads it at small UI scales.
re!(WILL_REPLACE, r"(?i)^.*\bW[il1|]{2,3}\s*Replace\W*");
re!(COUNT_SUFFIX, r"\s*\(\d+\)\s*$");
re!(UPGRADE_WORDS, r"Upgrades into|Upgrade Item|Select Upgrade");
re!(DESC_STOP, r"Found in|Stack Value|Sell Item");
re!(PANEL_TABS, r"\S*lected ?Item|Bank ?Settings"); // the space is often lost: "BankSettings"
re!(SPACES, r"\s+");
re!(STACK_TAIL, r"\s\S{1,2}\s[\d,]+$");
re!(SEEDS_NAME, r"\bSeeds?$");
re!(SELL_HEAD, r"(?i)Sell Item"); // "(9 sell Item" at UI scale 0.659
re!(SELL_BUTTON_END, r"(?i)Sell Items\s*$");
re!(SELL_OFFER, r"(?i)sell\s+([\d,.]+)\s+for\D{0,3}([\d,.]+)\s*GP");
re!(HEAD_WORD, r"^[A-Za-z']{3,}");
re!(PANEL_TAB_WORDS, r"(?i)selected ?item|bank ?settings");

static KIND_PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    ITEM_KINDS.iter().map(|(kind, pat)| (*kind, Regex::new(&format!("(?i){pat}")).unwrap())).collect()
});

/// The Sell block's lines and its "Sell N for X GP" as (N, X).
pub type SellBlock = (Vec<Line>, Option<(i64, i64)>);

/// What the bank pages learned (the Python fields on `Game`).
#[derive(Debug, Clone, Default)]
pub struct BankMemory {
    /// Where the top bar showed "Bank", and the width of the window then.
    pub button: Option<(u32, Line)>,
    /// Where the lone "x" that clears the search was last read (OCR does not always read it).
    pub clear: Option<Line>,
    /// The search box as last found.
    pub search_box: Option<Line>,
    /// Middle of the lowest row of tabs, as `bank_tabs` last read it: the item cells hang under that row.
    pub tab_bottom: i32,
    /// Titles of the results the last `bank_select` clicked, for the log when the item was not found.
    pub seen: Vec<String>,
    /// The last name the search did not find (not a bank that failed to open). `equip_food` resets it.
    pub missing: Option<String>,
    /// The last `equip_food` found the food already in that slot.
    pub food_already_equipped: bool,
    /// When (Unix seconds) an Equip click last put food into a slot. The game's save is written every so
    /// often: until it is newer than this, its slot counts are from before the change.
    pub food_changed_at: f64,
    /// Items the bot itself put on, took off (what a slot held before) or made since the last take: they move
    /// between bank and loadout and are no loot. Ranged's switch to Adamant Arrows put 382 Mithril Arrows back in
    /// the bank, and the turn's loot line counted them.
    pub moved: Vec<String>,
    /// A stack was just put on and may have left its cell, with the cells after it moved up one (see `bank_matches`).
    pub cell_left: bool,
}

/// A piece of gear as its bank panel shows it (`Game::gear_panel`).
#[derive(Debug, Clone, PartialEq)]
pub struct GearPanel {
    /// The Sell block's "Sell N for": 0 for a placeholder (a worn piece leaves one with 0 pieces).
    pub stack: i64,
    /// The selected item is also worn ("Will Replace: <itself>").
    pub worn: bool,
    /// (skill, level) the piece needs, when the panel names it.
    pub need: Option<(String, u32)>,
    /// An open "Equip To" line under the Equip block (not locked behind a purchase or achievement).
    pub equip_line: Option<Line>,
    /// What that slot holds now ("Mithril Boots (u)"); empty when nothing is read.
    pub replaces: String,
    /// The panel offers an upgrade of the item.
    pub upgradable: bool,
}

impl GearPanel {
    pub fn can_equip(&self) -> bool {
        self.equip_line.is_some()
    }
}

/// What an item is, from its bank panel (`Game::item_info`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemInfo {
    pub name: String,
    /// One of `ITEM_KINDS`, or "other".
    pub kind: String,
    /// The panel's description, at most 220 characters.
    pub text: String,
}

/// What the Equip Food block of a selected item says for one slot (`food_slot`).
#[derive(Debug, Clone, PartialEq)]
pub enum FoodSlot {
    /// The panel has no "Food" line: not food, or nothing selected.
    NotFood,
    /// No header for that slot ("Combat", "Thieving", "Agility") above the Sell block.
    NoSlot,
    AlreadyEquipped,
    /// The slot header is there, but no Equip button under it.
    NoButton,
    Equip(Line),
}

/// Background colour of a tab label during a search (`tab_tint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabTint {
    /// Orange: the tab holds a search result.
    Hit,
    /// Green: the open tab, whatever it holds.
    Open,
}

/// Item name from a bank panel title: icon scraps in front ("o Trout") and the price after it go.
/// "Copper 2H Sword" keeps its "2H"; "Fireflies in a Jar (Firemaking)" keeps the skill in brackets.
pub fn item_title(text: &str) -> String {
    let text = ICON_SCRAPS.replace(text.trim(), "");
    let words = text.split_whitespace().map(|w| if w == "ZH" || w == "2h" { "2H" } else { w });
    let mut name: Vec<&str> = words.take_while(|w| NAME_WORD.is_match(w)).collect();
    // The coin icon of the price can read as one letter ("Sardine e", "Pike a"): that cost the match,
    // so Sardine 334 and Pike were "not found" though they sat in the bank.
    while name.len() > 1 && name.last().is_some_and(|w| w.chars().count() == 1) {
        name.pop();
    }
    name.join(" ")
}

/// The title of a potion with its tier, written one way: "Mining Potion PI-A e" gives "Mining Potion P1-A"; any other
/// item as `item_title`. Two tiers of a potion are two stacks in the bank.
pub fn tiered_title(text: &str) -> String {
    let title = item_title(text);
    if !title.to_lowercase().contains("potion") {
        return title;
    }
    match TITLE_TIER.captures(text) {
        Some(c) => format!("{} P{}-{}", potion_base(&title), c[1].replace(['I', 'l'], "1"), &c[2]),
        None => title,
    }
}

/// Is this the upgraded version of an item ("Mithril Boots (u)")? OCR can drop the closing bracket.
pub fn upgraded(name: &str) -> bool {
    UPGRADED.is_match(name.trim())
}

/// Same piece of gear, and both upgraded or both not: "Mithril Boots" and "Mithril Boots (u)" score
/// 0.93 as text, and the bot would put the normal pair on over the upgraded one. Python's default
/// `cut` is 0.85. The first word must fit too: a worn Fire Battlestaff counted as the Air Battlestaff.
pub fn same_gear(a: &str, b: &str, cut: f64) -> bool {
    upgraded(a) == upgraded(b) && same_item(a, b, cut)
}

/// Is a search result with this title the item `name`? Close text is not enough: "Mithril Arrowtips" scores 0.9
/// against "Mithril Arrows", so the arrows were never put on and Ranged fought without any (`same_last_word`).
/// A potion counts by its name without the tier code. A title read without its space is the item all the same: at
/// "BaitBox" the last word is longer than "Box", and 72 Bait Boxes stayed shut while the bait ran out.
pub fn is_result(title: &str, name: &str) -> bool {
    let bare = |s: &str| if POTION_WORD.is_match(s) { potion_base(s) } else { s.trim().to_string() };
    let (title, name) = (bare(title), bare(name));
    let joined = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    joined(&title) == joined(&name) || same_gear(&title, &name, 0.9) && same_last_word(&title, &name)
}

/// False when the last words differ by more than one letter in length ("Arrows", "Arrowtips"). Short last words
/// (the "U" of an upgraded piece, icon scraps) say nothing.
pub fn same_last_word(a: &str, b: &str) -> bool {
    let last = |s: &str| BRACKETS.replace_all(s, "").split_whitespace().last().map_or(0, |w| w.chars().count());
    let (a, b) = (last(a), last(b));
    a.min(b) < 3 || a.abs_diff(b) <= 1
}

/// "Woodcutting Potion P1-A (1)" -> "Woodcutting Potion": the tier code and count differ by read.
pub fn potion_base(name: &str) -> String {
    let name = POTION_COUNT.replace(name.trim(), ""); // "(1)", "(1,201)"
    POTION_TIER.replace(&name, "").trim().to_string()
}

/// What to type in the search box for `name`. A posted "(" never arrives ("Fireflies in a Jar
/// Firemaking)" found nothing): the bracketed part goes, the result is picked by its title. A potion's
/// tier code is often misread ("PI-A"): it is searched without.
pub fn search_query(name: &str) -> String {
    let query = BRACKETS.replace_all(name, "").trim().to_string();
    if POTION_WORD.is_match(&query) { potion_base(&query) } else { query }
}

/// The tint of a tab label's background (mean colour of a strip above the label). Orange (about 68,
/// 59, 20 against the plain 34, 33, 30) holds a search result; green (23, 66, 20) is the open tab.
pub fn tab_tint(r: f64, g: f64, b: f64) -> Option<TabTint> {
    if r - b > 25.0 && g - b > 20.0 && r >= g - 5.0 {
        Some(TabTint::Hit)
    } else if g - r > 20.0 && g - b > 20.0 {
        Some(TabTint::Open)
    } else {
        None
    }
}

/// Bank tabs left to right from the labels OCR read ("Tab 3" ...), tabs it missed filled in from
/// the even spacing of the others. `min_gap`: gaps under it are two reads of one tab (px(50));
/// `left`: no guessed tab left of this x (the sidebar, px(320)).
///
/// By position, not by number: the user can reorder the tabs ("Tab 1, Tab 3, Tab 2") and placing
/// them by number put "Tab 1" in the sidebar (a click opened Combat).
pub fn tab_row(lines: &[Line], min_gap: i32, left: i32) -> Vec<Line> {
    // One line per number, the last read wins (Python's dict).
    let mut seen: Vec<(u32, Line)> = Vec::new();
    for ln in lines {
        let Some(n) = TAB_LABEL.captures(ln.text.trim()).and_then(|c| c[1].parse::<u32>().ok()) else { continue };
        match seen.iter_mut().find(|(k, _)| *k == n) {
            Some(slot) => slot.1 = ln.clone(),
            None => seen.push((n, ln.clone())),
        }
    }
    let mut found: Vec<Line> = seen.into_iter().map(|(_, ln)| ln).collect();
    found.sort_by_key(|ln| ln.cx());
    if found.len() < 2 {
        return found;
    }
    // The smallest real gap is one tab. Two readings of one tab sit a few px apart: taken as the step,
    // that filled the row with ~300 "Tab ?" guesses and one food lookup clicked them for 12 minutes.
    let Some(step) = found.windows(2).map(|p| p[1].cx() - p[0].cx()).filter(|g| *g >= min_gap).min() else {
        return found;
    };
    if step <= 0 {
        return found;
    }
    let guess = |from: &Line, dx: i32| Line { text: "Tab ?".into(), x: from.x + dx, y: from.y, w: from.w, h: from.h };
    let mut out = vec![found[0].clone()];
    while out[0].cx() - step >= left {
        // the leftmost tab(s) OCR missed ("Tab 1")
        let first = guess(&out[0], -step);
        out.insert(0, first);
        if out.len() > MAX_TABS {
            break;
        }
    }
    for ln in &found[1..] {
        let last = out.last().unwrap();
        let missing = ((ln.cx() - last.cx()) as f64 / step as f64).round_ties_even() as i64 - 1;
        for _ in 0..missing.max(0) {
            // a tab OCR missed between two read ones
            let next = guess(out.last().unwrap(), step);
            out.push(next);
        }
        out.push(ln.clone());
    }
    out.truncate(MAX_TABS);
    out
}

/// The tab labels of the top row, and those of the rows under it: at a large UI scale the tabs wrap (Tab 9 under Tab 1).
pub fn split_tab_rows(lines: &[Line], row_gap: i32) -> (Vec<Line>, Vec<Line>) {
    let tabs: Vec<Line> = lines.iter().filter(|ln| TAB_LABEL.is_match(ln.text.trim())).cloned().collect();
    let top = tabs.iter().map(Line::cy).min().unwrap_or(0);
    let (first, below): (Vec<Line>, Vec<Line>) = tabs.into_iter().partition(|ln| ln.cy() - top < row_gap);
    let mut wrapped: Vec<Line> = Vec::new();
    for ln in below {
        if !wrapped.iter().any(|w| (w.cx() - ln.cx()).abs() < row_gap && (w.cy() - ln.cy()).abs() < row_gap) {
            wrapped.push(ln); // one line per tab: the union reads some of them twice
        }
    }
    (first, wrapped)
}

/// Does the search box show the typed word? The start of it got lost when the game was slow ("ulet" for "Silver Topaz
/// Amulet"), and the results were those of another word. A long word runs on under the item panel: its end may be missing.
pub fn box_shows(shown: &str, typed: &str) -> bool {
    let (shown, typed) = (norm(shown), norm(typed));
    let n = shown.chars().count();
    if n == 0 || (n < typed.chars().count() && n < 12) {
        return similar(&shown, &typed) >= 0.85;
    }
    similar(&shown, &typed.chars().take(n).collect::<String>()) >= 0.85
}

/// Titles of the selected item's panel (the item name and its price on one line, near the top).
/// The sale price per piece in the panel's title row ("o Trout 66", "!lected Item Bird Nest a 28": icons,
/// name, the coin read as a letter or a quote, the price). It shows also for an empty stack, where the
/// Sell block says "Sell 0 for 0 GP".
pub fn title_price(panel: &[Line], name: &str, px: &dyn Fn(f64) -> i32) -> Option<f64> {
    let re = Regex::new(&format!(r"(?i){}\s+(?:\S{{1,2}}\s+)?\W?([\d,]+)\s*$", regex::escape(name))).ok()?;
    panel
        .iter()
        .filter(|ln| ln.cy() < px(200.0))
        .find_map(|ln| re.captures(&ln.text))
        .and_then(|m| m[1].replace(',', "").parse::<f64>().ok())
}

/// A panel line that can be an item's name: not the panel's own tabs ("Selected Item", "Bank Settings") or a lone "x".
fn is_item_title(t: &str) -> bool {
    let t = t.trim();
    t.chars().filter(|c| c.is_alphabetic()).count() >= 3 && !PANEL_TAB_WORDS.is_match(t)
}

pub fn panel_titles(panel: &[Line], px: &dyn Fn(f64) -> i32) -> Vec<String> {
    panel.iter().filter(|ln| ln.cy() < px(200.0) && ln.h >= px(15.0)).map(|ln| item_title(&ln.text)).collect()
}

/// Is the selected bank item also worn? Its Equip block then says "Will Replace: <itself>". A worn
/// piece is not in the bank stack, so the stack alone undercounts what the user owns.
/// The Equip Item block of an ammo panel: the "All" end of "All but 1 | All" above the Equip To line (None when
/// the block has no such row), and the Equip To line. Never anything at or below the Sell block. "Sell 1 for
/// 12 GP" is the chosen sell amount, not the stack.
pub fn ammo_controls(panel: &[Line], px: &dyn Fn(f64) -> i32) -> Option<(Option<Line>, Line)> {
    re!(ALL_END, r"\bAll\s*$");
    let head = find(panel, "Equip Item", 0.8)?;
    // The topmost "Sell Item"-like line under the head is the Sell block (the button "Sell Items" sits lower).
    let sell = panel
        .iter()
        .filter(|ln| ln.cy() > head.cy() && similar(ln.text.trim(), "Sell Item") >= 0.7)
        .min_by_key(|ln| ln.cy());
    let block: Vec<&Line> =
        panel.iter().filter(|ln| head.cy() < ln.cy() && sell.is_none_or(|s| ln.cy() < s.cy() - px(10.0))).collect();
    let equip = block.iter().find(|ln| EQUIP_TO.is_match(&ln.text))?;
    let all = block
        .iter()
        .filter(|ln| ln.cy() < equip.cy() && ALL_END.is_match(&ln.text))
        .min_by_key(|ln| ln.cy())
        .map(|ln| Line { text: "All".into(), x: ln.x + ln.w - px(26.0), y: ln.y, w: px(22.0), h: ln.h });
    Some((all, (*equip).clone()))
}

pub fn worn_in_panel(panel: &[Line], name: &str, px: &dyn Fn(f64) -> i32) -> bool {
    for ln in panel {
        if !WILL_REPLACE.is_match(&ln.text) {
            continue;
        }
        let near = std::iter::once(ln).chain(
            panel.iter().filter(|o| 0 < o.cy() - ln.cy() && o.cy() - ln.cy() < px(45.0) && (o.x - ln.x).abs() < px(120.0)),
        );
        for o in near {
            let text = COUNT_SUFFIX.replace(&WILL_REPLACE.replace(&o.text, ""), "").trim().to_string();
            if !text.is_empty() && same_gear(&text, name, 0.85) {
                return true;
            }
        }
    }
    false
}

/// The Equip Food block of a selected item, for the slot of `slot` ("Combat", "Thieving", "Agility").
/// Only an "Equip" line under that slot's header and above "Sell Item" counts: the same panel holds
/// the Sell controls.
pub fn food_slot(panel: &[Line], slot: &str, px: &dyn Fn(f64) -> i32) -> FoodSlot {
    if !panel.iter().any(|ln| similar(&ln.text, "Food") >= 0.8) {
        return FoodSlot::NotFood;
    }
    let sell = sell_head(panel);
    let above_sell = |ln: &Line, margin: i32| sell.is_none_or(|s| ln.cy() < s.cy() - margin);
    let want = norm(slot);
    let Some(head) = panel
        .iter()
        .filter(|ln| norm(&ln.text).split_whitespace().last() == Some(want.as_str()) && above_sell(ln, 0))
        .min_by_key(|ln| ln.cy())
    else {
        return FoodSlot::NoSlot;
    };
    let below: Vec<&Line> = panel
        .iter()
        .filter(|ln| 0 < ln.cy() - head.cy() && ln.cy() - head.cy() < px(120.0) && above_sell(ln, px(20.0)))
        .collect();
    if below.iter().any(|ln| similar(&ln.text, "Already Equipped") >= 0.8) {
        return FoodSlot::AlreadyEquipped;
    }
    match below.into_iter().filter(|ln| norm(&ln.text) == "equip").min_by_key(|ln| ln.cy()) {
        Some(equip) => FoodSlot::Equip(equip.clone()),
        None => FoodSlot::NoButton,
    }
}

/// A gear item's panel: stack, worn, level needed, the open "Equip To" line, what the slot holds now
/// and whether an upgrade exists. When the level is too low the Equip block shows the requirement
/// instead of "Equip To".
pub fn read_gear_panel(panel: &[Line], name: &str, px: &dyn Fn(f64) -> i32) -> GearPanel {
    let sell = sell_head(panel);
    // Toolbelt items say "Equip to Toolbelt" instead.
    let head = find(panel, "Equip Item", 0.8).or_else(|| find(panel, "Equip to Toolbelt", 0.8));
    let need = panel
        .iter()
        .filter(|ln| head.is_none_or(|h| ln.cy() < h.cy()))
        .find_map(|ln| {
            let text = ln.text.replace("IO", "10");
            let c = LEVEL_NEED.captures(&text)?;
            Some((c[1].to_string(), c[2].parse::<u32>().ok()?))
        });
    let block: Vec<&Line> = panel
        .iter()
        .filter(|ln| head.is_some_and(|h| h.cy() < ln.cy()) && sell.is_none_or(|s| ln.cy() < s.cy() - px(10.0)))
        .collect();
    // A Toolbelt slot can be locked: "Purchase Slayer -> Combat Toolbelt" or "Achieve ..." under it.
    let equip_line = block
        .iter()
        .find(|ln| {
            EQUIP_TO.is_match(&ln.text)
                && !block.iter().any(|o| 0 < o.cy() - ln.cy() && o.cy() - ln.cy() < px(45.0) && LOCKED_SLOT.is_match(&o.text))
        })
        .map(|ln| (*ln).clone());
    let stack = panel
        .iter()
        .filter(|ln| sell.is_some_and(|s| ln.cy() > s.cy()))
        .find_map(|ln| SELL_N.captures(&ln.text).and_then(|c| c[1].parse::<i64>().ok()))
        .unwrap_or(0);
    // What is in that slot now ("Will Replace: Mithril Boots (u)").
    let replace_line = block.iter().find(|ln| WILL_REPLACE.is_match(&ln.text));
    let mut replaces = replace_line
        .map(|ln| COUNT_SUFFIX.replace(&WILL_REPLACE.replace(&ln.text, ""), "").trim().to_string())
        .unwrap_or_default();
    if replaces.is_empty()
        && let Some(line) = replace_line
        && let Some(under) = block
            .iter()
            .find(|o| 0 < o.cy() - line.cy() && o.cy() - line.cy() < px(45.0) && (o.x - line.x).abs() < px(120.0))
    {
        replaces = item_title(&under.text);
    }
    GearPanel {
        stack,
        worn: worn_in_panel(panel, name, px),
        need,
        equip_line,
        replaces,
        upgradable: panel.iter().any(|ln| UPGRADE_WORDS.is_match(&ln.text)),
    }
}

/// What an item is, from its panel lines: the description down to "Found in" / "Stack Value",
/// without the title, price and stack, and a kind from `ITEM_KINDS`. `cut_y`: lines from there down
/// are ignored (0.62 of the frame height).
pub fn item_description(panel: &[Line], name: &str, cut_y: f64) -> ItemInfo {
    let mut lines: Vec<&Line> = panel.iter().filter(|ln| (ln.cy() as f64) < cut_y).collect();
    lines.sort_by_key(|ln| (ln.cy().div_euclid(8), ln.x));
    let stop = lines.iter().find(|ln| DESC_STOP.is_match(&ln.text)).map(|ln| ln.cy());
    let body: Vec<&str> = lines.iter().filter(|ln| stop.is_none_or(|s| ln.cy() < s)).map(|ln| ln.text.trim()).collect();
    let title_at = body.iter().position(|t| similar(t, name) >= 0.8);
    let title = title_at.map_or(name, |i| body[i]);
    // Only what follows the title, and no lines of mostly dashes and dots: the panel's header row
    // ("Bank settings") and the tab strip's scraps above the title made "ja......—.,—:—" descriptions.
    let text = body
        .iter()
        .skip(title_at.unwrap_or(0))
        .filter(|t| **t != title)
        .filter(|t| t.chars().filter(|c| c.is_alphanumeric()).count() * 2 >= t.chars().filter(|c| !c.is_whitespace()).count())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let text = PANEL_TABS.replace_all(&text, " "); // the panel's tabs
    let text = SPACES.replace_all(&text, " ");
    let text = STACK_TAIL.replace(text.trim(), "").to_string(); // "[chest] 170": the stack
    // "o o Trout 66", "Bird Nest a 28", "Trout '66": icons, title, an icon scrap, price.
    let front = Regex::new(&format!(r"(?i)^.{{0,8}}?{}\s+(?:\S{{1,2}}\s+)?\W?[\d,]+\s*", regex::escape(name))).unwrap();
    let text = front.replace(&text, "").trim().to_string();
    let mut kind = KIND_PATTERNS.iter().find(|(_, re)| re.is_match(&text)).map(|(k, _)| *k);
    if kind.is_none() && SEEDS_NAME.is_match(name) {
        kind = Some("seed");
    }
    if POTION_WORD.is_match(name) {
        // "Consumable: Yes" made potions food; they go in a Toolbelt slot.
        kind = Some("gear");
    }
    ItemInfo { name: name.into(), kind: kind.unwrap_or("other").into(), text: text.chars().take(220).collect() }
}

/// The Sell block of the selected item: its lines and "Sell N for X GP" as (N, X). `lines` are read
/// from `BANK_PANEL_X` to 0.95 of the height.
/// The "Open 12 Bird Nests" count in the Open Item block; OCR reads a zero as "O". None when unread.
pub fn open_count(rows: &[Line]) -> Option<u64> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Open\s+([\dOo,]+)\s").unwrap());
    let mut count = None;
    for l in rows {
        if let Some(m) = RE.captures(&l.text) {
            let digits = m[1].replace(['O', 'o'], "0").replace(',', "");
            if let Ok(n) = digits.parse() {
                count = Some(n);
            }
        }
    }
    count
}

/// The Sell block's header, not its button: with Disable Press and Hold the button reads "Sell Items", which beat a
/// header read with its icon ("(9 Sell Item"). The header is the upper one.
fn sell_head(lines: &[Line]) -> Option<&Line> {
    lines
        .iter()
        .filter(|ln| SELL_HEAD.is_match(&ln.text) && !SELL_BUTTON_END.is_match(ln.text.trim()))
        .min_by_key(|ln| ln.cy())
        .or_else(|| find(lines, "Sell Item", 0.7))
}

pub fn sell_block(lines: &[Line], px: &dyn Fn(f64) -> i32) -> SellBlock {
    let Some(head) = sell_head(lines) else { return (Vec::new(), None) };
    let rows: Vec<Line> = lines
        .iter()
        .filter(|ln| head.cy() + px(10.0) < ln.cy() && ln.cy() < head.cy() + px(150.0))
        .cloned()
        .collect();
    let mut offer = None;
    for ln in &rows {
        if let Some(c) = SELL_OFFER.captures(&ln.text) {
            offer = Some((parse_amount(&c[1]).unwrap_or(0), parse_amount(&c[2]).unwrap_or(0)));
        }
    }
    (rows, offer)
}

/// Population standard deviation of every channel value in a crop (numpy's `img[...].std()`);
/// None when the crop is empty.
fn crop_std(img: &RgbImage, x0: i32, y0: i32, x1: i32, y1: i32) -> Option<f64> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let (x0, x1, y0, y1) = (x0.clamp(0, w), x1.clamp(0, w), y0.clamp(0, h), y1.clamp(0, h));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (mut n, mut sum, mut sq) = (0f64, 0f64, 0f64);
    for y in y0..y1 {
        for x in x0..x1 {
            for v in img.get_pixel(x as u32, y as u32).0 {
                let v = v as f64;
                n += 1.0;
                sum += v;
                sq += v * v;
            }
        }
    }
    let mean = sum / n;
    Some((sq / n - mean * mean).max(0.0).sqrt())
}

/// Mean colour of a crop; None when it is empty.
fn crop_mean(img: &RgbImage, x0: i32, y0: i32, x1: i32, y1: i32) -> Option<(f64, f64, f64)> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let (x0, x1, y0, y1) = (x0.clamp(0, w), x1.clamp(0, w), y0.clamp(0, h), y1.clamp(0, h));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut s = [0f64; 3];
    for y in y0..y1 {
        for x in x0..x1 {
            for (sum, v) in s.iter_mut().zip(img.get_pixel(x as u32, y as u32).0) {
                *sum += v as f64;
            }
        }
    }
    let n = ((x1 - x0) * (y1 - y0)) as f64;
    Some((s[0] / n, s[1] / n, s[2] / n))
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds.max(0.0)));
}

/// An item cell is flat dark when empty (the search hides the rest); a picture in it is not.
const EMPTY_CELL_STD: f64 = 12.0;

impl<S: FrameSource> Game<S> {
    /// `px` as a plain function, for the panel parsers.
    pub fn px_fn(&mut self) -> Result<impl Fn(f64) -> i32 + use<S>> {
        let s = self.ui()?;
        Ok(move |v: f64| py_round(v * s) as i32)
    }

    /// Does the Bank's header show? In a narrower window the sidebar covers "Bank Space" ("k Space"):
    /// its neighbours count too.
    pub fn bank_header_shown(&mut self) -> Result<bool> {
        let head = self.read_union(0.05, 0.03, 0.55, 0.13)?;
        Ok(["Bank Space", "Bank Value", "Sort Items", "Tab Value"].iter().any(|w| find(&head, w, 0.8).is_some()))
    }

    /// The lines of the selected item's panel.
    /// Where the item panel starts, as a part of the width. At UI scale 0.988 a fixed `BANK_PANEL_X` cut "Equip To:" to
    /// "luip To:", so no Toolbelt item had a slot and nothing was put on.
    pub(crate) fn bank_panel_x(&mut self) -> Result<f64> {
        let (w, panel) = (f64::from(self.win.size()?.0), f64::from(self.px(BANK_PANEL_W)?));
        Ok(BANK_PANEL_X.min((w - panel) / w))
    }

    pub fn bank_panel(&mut self) -> Result<Vec<Line>> {
        let x0 = self.bank_panel_x()?;
        self.read_union(x0, 0.06, 1.0, 0.90)
    }

    /// All bank tab labels left to right; tabs OCR missed are filled in from the spacing (`tab_row`).
    /// The band is wide: at UI scale 0.68 the tabs sit at y 0.12.
    pub fn bank_tabs(&mut self) -> Result<Vec<Line>> {
        let (min_gap, left, row_gap) = (self.px(50.0)?, self.px(320.0)?, self.px(30.0)?);
        let lines = self.read_union(0.05, 0.08, 0.60, 0.26)?;
        let (first, wrapped) = split_tab_rows(&lines, row_gap);
        let mut tabs = tab_row(&first, min_gap, left);
        self.bank.tab_bottom = tabs.iter().chain(&wrapped).map(Line::cy).max().unwrap_or(0);
        tabs.extend(wrapped);
        Ok(tabs)
    }

    /// Bank tabs worth a look during a search, best first: the orange ones (a result in them), then
    /// the open (green) one. Plain tabs hold nothing and are skipped; when no colour is recognised at
    /// all, every tab is tried.
    pub fn result_tabs(&mut self, tabs: &[Line]) -> Result<Vec<Line>> {
        let (above, below) = (self.px(12.0)?, self.px(4.0)?);
        let img = self.snap()?;
        let (mut hits, mut opened) = (Vec::new(), Vec::new());
        for tab in tabs {
            let (y0, y1) = ((tab.y - above).max(0), (tab.y - below).max(1));
            let Some((r, g, b)) = crop_mean(&img, tab.x, y0, tab.x + tab.w, y1) else { continue };
            match tab_tint(r, g, b) {
                Some(TabTint::Hit) => hits.push(tab.clone()),
                Some(TabTint::Open) => opened.push(tab.clone()),
                None => {}
            }
        }
        hits.extend(opened);
        Ok(if hits.is_empty() { tabs.to_vec() } else { hits })
    }

    /// Is the selected item worn (see `worn_in_panel`)?
    pub fn worn_in_panel(&mut self, panel: &[Line], name: &str) -> Result<bool> {
        let px = self.px_fn()?;
        Ok(worn_in_panel(panel, name, &px))
    }

    /// The Sell block of the selected item, read fresh (see `sell_block`). Reads only.
    pub fn sell_rows(&mut self) -> Result<SellBlock> {
        let px = self.px_fn()?;
        let x0 = self.bank_panel_x()?;
        let lines = self.read_union(x0, 0.06, 1.0, 0.95)?;
        Ok(sell_block(&lines, &px))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    fn clear_field(&mut self, presses: usize) -> Result<()> {
        for _ in 0..presses {
            self.win.key(Key::Backspace)?;
        }
        Ok(())
    }

    fn search_box(&mut self) -> Result<Option<Line>> {
        Ok(find(&self.read_union(0.40, 0.03, 0.85, 0.15)?, "Search for item...", 0.6).cloned())
    }

    /// Bank open: click into an empty search box. False when it is nowhere to be found.
    fn focus_search(&mut self) -> Result<bool> {
        let mut found = self.search_box()?;
        if found.is_none() {
            // an old search is still in the box
            self.clear_bank_search()?;
            found = self.search_box()?;
        }
        let mut leftover = false;
        if found.is_none() && self.bank.search_box.is_some() {
            // An old word the clear did not remove hides the placeholder, or the placeholder was not read: use the box
            // where it was and empty it with Backspace. Giving up here called an item in the bank "not found".
            found = self.bank.search_box.clone();
            leftover = true;
        }
        let Some(search) = found else {
            warn!("bank: search box not found");
            return Ok(false);
        };
        self.bank.search_box = Some(search.clone());
        self.click(&search, "bank search box", 0.4, false)?;
        if leftover {
            self.clear_field(40)?;
        }
        Ok(true)
    }

    /// "Bank" in the top bar. One missed read cost a whole upkeep round its Shop and gear look, and the gear check waits
    /// two hours for the next one: look a few times, then take the place it had before in a window of the same size.
    fn bank_button(&mut self) -> Result<Option<Line>> {
        let w = self.win.size()?.0;
        for again in 0..4 {
            if again > 0 {
                pause(0.8);
            }
            if let Some(bank) = find(&self.read_union(0.07, 0.0, 0.50, 0.08)?, "Bank", 0.85).cloned() {
                self.bank.button = Some((w, bank.clone()));
                return Ok(Some(bank));
            }
        }
        let known = self.bank.button.clone().filter(|(width, _)| *width == w).map(|(_, bank)| bank);
        if known.is_some() {
            info!("bank: button not read - using the place it had before");
        }
        Ok(known)
    }

    /// Open the Bank through its top-bar icon (a click on the word was lost after the Cooking page).
    pub fn open_bank(&mut self) -> Result<bool> {
        let Some(bank) = self.bank_button()? else {
            warn!("bank: button not found");
            self.keep_picture("bank_button_not_found.png");
            return Ok(false);
        };
        let icon = self.top_icon(&bank)?;
        self.click(&icon, "open bank", PAGE_SETTLE, false)?;
        // Right after containers were opened the header was not readable three times in a row (the
        // notices of what came out were still on screen): give it a few seconds. A click can also be
        // lost (the Cooking page stayed up once, nothing in the way): then click again.
        for attempt in 0..5 {
            if self.bank_header_shown()? {
                return Ok(true);
            }
            if self.confirm_item_opened()?.is_none() && self.dismiss_popup()?.is_none() {
                if (attempt == 1 || attempt == 3) && !self.on_page("Bank")? {
                    let icon = self.top_icon(&bank)?;
                    self.click(&icon, "open bank (again)", PAGE_SETTLE, false)?;
                }
                pause(1.5);
            }
        }
        warn!("bank: page did not open");
        self.keep_picture("bank_not_open.png"); // what was in the way
        Ok(false)
    }

    /// Type a word in the search box (`focus_search` clicked it) and check that the box shows it.
    fn type_search(&mut self, word: &str) -> Result<()> {
        for again in [true, false] {
            self.win.type_text(word)?;
            pause(0.9);
            let Some(shown) = self.search_shows()? else { return Ok(()) };
            if box_shows(&shown, word) || !again {
                return Ok(());
            }
            info!("bank: the search box shows \"{shown}\" for \"{word}\" - typing it again");
            if let Some(b) = self.bank.search_box.clone() {
                self.click(&b, "bank search box", 0.6, false)?;
            }
            self.clear_field(40)?;
            pause(0.8);
        }
        Ok(())
    }

    /// The text in the search box; None when nothing was read there.
    fn search_shows(&mut self) -> Result<Option<String>> {
        let Some(at) = self.bank.search_box.clone() else { return Ok(None) };
        let (near, w) = (self.px(18.0)?, self.win.size()?.0 as f64);
        let left = at.x - self.px(30.0)?;
        let x1 = self.bank_panel_x()?;
        let lines = self.read_union(0.40, 0.03, x1, 0.15)?;
        let shown = lines.into_iter().filter(|ln| (ln.cy() - at.cy()).abs() < near && ln.x >= left && (ln.x as f64) < w * x1);
        Ok(shown.max_by_key(|ln| ln.text.len()).map(|ln| ln.text.trim().to_string()))
    }

    /// Empty the search box. The lone "x" is read in the same box as the search field (a narrower one
    /// missed it every time); when OCR does not read it, its remembered spot, then Backspace.
    pub fn clear_bank_search(&mut self) -> Result<()> {
        let head = self.read_union(0.40, 0.03, 0.85, 0.15)?;
        if let Some(x) = head.iter().find(|ln| ln.text.trim().to_lowercase() == "x").cloned() {
            self.bank.clear = Some(x.clone());
            return self.click(&x, "clear bank search", 0.4, false);
        }
        // With "Coal" in the box the "x" was missed six times in a row, which blocked every bank
        // action after it.
        if find(&head, "Search for item...", 0.6).is_some() {
            return Ok(()); // the box is empty already
        }
        if let Some(x) = self.bank.clear.clone() {
            self.click(&x, "clear bank search (remembered spot)", 0.4, false)?;
            if self.search_box()?.is_some() {
                return Ok(());
            }
        }
        if let Some(b) = self.bank.search_box.clone() {
            self.click(&b, "bank search box", 0.3, false)?;
            self.clear_field(40)?;
            pause(0.4);
        }
        Ok(())
    }

    /// Bank open: search `name`, select that exact item and return the lines of its panel. Tried
    /// twice: a Balaclava lying in tab 1 was missed on one look and found on the next. Not found:
    /// `bank.missing` is set and `bank.seen` holds the titles of the results that were clicked.
    pub fn bank_select(&mut self, name: &str) -> Result<Option<Vec<Line>>> {
        self.bank.seen.clear();
        let mut panel = self.bank_select_once(name)?;
        if panel.is_none() {
            self.clear_bank_search()?;
            panel = self.bank_select_once(name)?;
        }
        if panel.is_none() {
            // Mackerel x371 on the Cooking page was "not found" in three results: log what they were.
            let mut seen: Vec<&str> = Vec::new();
            for s in &self.bank.seen {
                if !seen.contains(&s.as_str()) {
                    seen.push(s);
                }
            }
            let seen = if seen.is_empty() { "none".to_string() } else { seen.join("; ") };
            info!("bank: {name} not found (results: {seen})");
            self.bank.missing = Some(name.to_string());
        }
        Ok(panel)
    }

    fn bank_select_once(&mut self, name: &str) -> Result<Option<Vec<Line>>> {
        if !self.focus_search()? {
            return Ok(None);
        }
        self.type_search(&search_query(name))?;
        let w = match &self.img {
            Some(img) => img.width(),
            None => self.win.size()?.0,
        };
        let (px, panel_x) = (self.px_fn()?, self.bank_panel_x()?);
        let tabs = self.bank_tabs()?;
        let order: Vec<Option<Line>> =
            if tabs.is_empty() { vec![None] } else { self.result_tabs(&tabs)?.into_iter().map(Some).collect() };
        for tab in order {
            if let Some(tab) = &tab {
                self.click(tab, &format!("bank {}", tab.text), 0.5, false)?;
            }
            // Item cells hang under the tab labels: first cell just left of "Tab 1", 95 px apart.
            let row_y = tab.as_ref().map_or(px(205.0), |t| t.cy().max(self.bank.tab_bottom)) + px(116.0);
            let start = tabs.first().map_or((w as f64 * 0.125) as i32, |t| t.cx() - px(20.0));
            let img = self.snap()?;
            // A query matches more than names: "Copper Arrows" listed every kind of arrow and bow, and the
            // fifth cell and on were never looked at. Two rows, up to the item panel (`BANK_PANEL_X`).
            let cells: Vec<(i32, i32)> = (0..2)
                .flat_map(|r| (0..10).map(move |c| (r, c)))
                .map(|(r, c)| (start + c * px(95.0), row_y + r * px(95.0)))
                .filter(|(cx, _)| (*cx as f64) < w as f64 * (panel_x - 0.03))
                .collect();
            let mut empty_run = 0;
            for (i, (cx, cy)) in cells.into_iter().enumerate() {
                let std = crop_std(&img, cx - px(20.0), cy - px(20.0), cx + px(20.0), cy + px(20.0));
                // A dark, thin icon can look empty: 452 Copper Arrows were "not found" twice behind one. A cell
                // that looks empty is still tried; two in a row end the row.
                if std.is_none_or(|s| s < EMPTY_CELL_STD) {
                    empty_run += 1;
                    if std.is_none() || empty_run >= 2 {
                        break;
                    }
                } else {
                    empty_run = 0;
                }
                let cell = Line { text: format!("bank item {}", i + 1), x: cx - px(12.0), y: cy - px(12.0), w: px(24.0), h: px(24.0) };
                self.click(&cell, "select bank item", 0.6, false)?;
                let mut panel = self.bank_panel()?;
                // The title line also holds the price ("Sardine [coin] 22") and can start with the icon
                // read as letters ("o Trout 66"): compare the bare name.
                let mut titles = panel_titles(&panel, &px);
                if !titles.iter().any(|t| is_item_title(t)) {
                    // With the displays off the game draws about 6 frames a second: the panel was still empty and
                    // the Adamant spares were "not found" in every result, so they were never upgraded.
                    pause(1.5);
                    panel = self.bank_panel()?;
                    titles = panel_titles(&panel, &px);
                }
                if titles.iter().any(|t| is_result(t, name)) {
                    return Ok(Some(panel));
                }
                let joined = titles.iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" / ");
                let joined: String = joined.chars().take(60).collect();
                self.bank.seen.push(if joined.is_empty() { "?".into() } else { joined });
            }
        }
        Ok(None)
    }

    /// Bank open: type `word` in the search box and call `each(game, title, panel)` for every item
    /// shown, with that item selected; `each` returns false to stop. The search also matches the type
    /// and description lines of an item, not only its name: "Utility" lists every Toolbelt item.
    pub fn bank_matches<F>(&mut self, word: &str, mut each: F) -> Result<()>
    where
        F: FnMut(&mut Self, &str, &[Line]) -> Result<bool>,
    {
        if !self.focus_search()? {
            return Ok(());
        }
        self.type_search(word)?;
        let px = self.px_fn()?;
        let tabs = self.bank_tabs()?;
        let Some(first) = tabs.first().cloned() else { return Ok(()) };
        let mut seen: Vec<String> = Vec::new();
        for tab in self.result_tabs(&tabs)? {
            self.click(&tab, &format!("bank {}", tab.text), 0.5, false)?;
            let row_y = tab.cy().max(self.bank.tab_bottom) + px(116.0);
            let mut img = self.snap()?;
            self.bank.cell_left = false;
            let mut i = 0;
            while i < 8 || self.bank.cell_left {
                if std::mem::take(&mut self.bank.cell_left) {
                    // The next item sits in this same cell now: every other potion was passed over (Farming, Herblore
                    // and Agility, each right after one that went on). An item still here is in `seen`.
                    i -= 1;
                    img = self.snap()?;
                }
                let cx = first.cx() - px(20.0) + i * px(95.0);
                let std = crop_std(&img, cx - px(20.0), row_y - px(20.0), cx + px(20.0), row_y + px(20.0));
                if std.is_none_or(|s| s < EMPTY_CELL_STD) {
                    break;
                }
                let cell = Line { text: format!("bank item {}", i + 1), x: cx - px(12.0), y: row_y - px(12.0), w: px(24.0), h: px(24.0) };
                self.click(&cell, "select bank item", 0.6, false)?;
                i += 1;
                let x0 = self.bank_panel_x()?;
                let panel = self.read_union(x0, 0.06, 1.0, 0.97)?;
                // The panel's own tabs ("Selected Item", "Bank Settings") sit just above the item title.
                let head = panel
                    .iter()
                    .filter(|ln| {
                        ln.cy() < px(200.0)
                            && ln.h >= px(15.0)
                            && HEAD_WORD.is_match(ln.text.trim())
                            && !PANEL_TAB_WORDS.is_match(&ln.text)
                    })
                    .min_by_key(|ln| ln.cy());
                let Some(head) = head else { continue };
                let title = tiered_title(&head.text);
                if !title.is_empty() && !seen.contains(&title) {
                    seen.push(title.clone());
                    if !each(self, &title, &panel)? {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    /// Bank: equip the food `name` in the food slot of `slot` (e.g. "Thieving"). True when it was
    /// equipped or already was (`bank.food_already_equipped` then says so).
    pub fn equip_food(&mut self, name: &str, slot: &str) -> Result<bool> {
        self.bank.food_already_equipped = false;
        self.bank.missing = None;
        if !self.open_bank()? {
            return Ok(false);
        }
        let done = self.equip_food_selected(name, slot);
        self.clear_bank_search()?;
        done
    }

    /// Bank: open every `name` (Bird Nest, Bait Box ...). Returns how many were opened and what the
    /// "Item Opened" dialog listed as (pieces, item).
    pub fn open_items(&mut self, name: &str) -> Result<(u64, Vec<(u64, String)>)> {
        if !self.open_bank()? {
            return Ok((0, Vec::new()));
        }
        let done = self.open_items_selected(name);
        self.clear_bank_search()?;
        done
    }

    fn open_items_selected(&mut self, name: &str) -> Result<(u64, Vec<(u64, String)>)> {
        let none = Ok((0, Vec::new()));
        let Some(panel) = self.bank_select(name)? else { return none };
        let (Some(head), Some(sell)) = (find(&panel, "Open Item", 0.8).cloned(), sell_head(&panel).cloned())
        else {
            info!("bank: {name} has no Open control (none in the bank?)");
            return none;
        };
        if head.cy() >= sell.cy() {
            info!("bank: {name} has no Open control (none in the bank?)");
            return none;
        }
        // Only the Open Item block, never Sell.
        let (top, bottom) = (head.cy() + self.px(10.0)?, sell.cy() - self.px(20.0)?);
        let block = |lines: Vec<Line>| -> Vec<Line> { lines.into_iter().filter(|l| top < l.cy() && l.cy() < bottom).collect() };
        static ALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bAll\s*$").unwrap());
        // "All but 1 | All": the right end is All.
        let Some(every) = block(panel).into_iter().filter(|l| ALL.is_match(&l.text)).min_by_key(|l| l.cy()) else {
            warn!("bank: no All button in the Open block of {name}");
            return none;
        };
        let all = Line { text: "All".into(), x: every.x + every.w - self.px(26.0)?, y: every.y, w: self.px(22.0)?, h: every.h };
        self.click(&all, &format!("open all {name}"), 0.5, false)?;
        let rows = block(self.bank_panel()?);
        let hold = rows.iter().find(|l| l.text.to_lowercase().contains("hold to open")).cloned();
        let button = rows.iter().find(|l| crate::shop::is_action_button(&l.text, "Open")).cloned(); // the click-only form
        let count = open_count(&rows);
        if (hold.is_none() && button.is_none()) || count == Some(0) {
            info!("bank: no {name} to open");
            return none;
        }
        match (hold, button) {
            (None, Some(button)) => self.hold(&button, &format!("open {name}"), 0.3, true)?,
            (Some(ln), _) => {
                // "Open 12 Bird Nests | Hold to Open": the right end is the button.
                let at = Line { text: "Hold to Open".into(), x: ln.x + ln.w - self.px(95.0)?, y: ln.y, w: self.px(80.0)?, h: ln.h };
                self.hold(&at, &format!("open {name}"), 2.5, true)?;
            }
            (None, None) => unreachable!(),
        }
        info!("bank: opened {} {name}", count.map_or("all".to_string(), |n| n.to_string()));
        if self.dry_run {
            return Ok((count.unwrap_or(1), Vec::new()));
        }
        // The dialog lists exactly what came out.
        sleep(Duration::from_secs(1));
        let shown = self.confirm_item_opened()?.unwrap_or_default();
        let got: Vec<String> = shown.iter().map(|(n, item)| format!("+{n} {item}")).collect();
        info!("bank: {name} gave {}", if got.is_empty() { "nothing read".to_string() } else { got.join(", ") });
        Ok((count.unwrap_or(1), shown))
    }

    fn equip_food_selected(&mut self, name: &str, slot: &str) -> Result<bool> {
        let Some(panel) = self.bank_select(name)? else { return Ok(false) };
        let px = self.px_fn()?;
        match food_slot(&panel, slot, &px) {
            FoodSlot::NotFood => Ok(false),
            FoodSlot::NoSlot => {
                warn!("bank: no {slot} food slot shown for {name}");
                Ok(false)
            }
            FoodSlot::AlreadyEquipped => {
                info!("bank: {name} already equipped for {slot}");
                self.bank.food_already_equipped = true;
                Ok(true)
            }
            FoodSlot::NoButton => {
                warn!("bank: no Equip button under {slot} for {name}");
                Ok(false)
            }
            FoodSlot::Equip(line) => {
                self.click(&line, &format!("equip {name} for {slot}"), PAGE_SETTLE, true)?;
                self.bank.food_changed_at =
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                Ok(true)
            }
        }
    }

    /// Bank: put the whole stack of `name` (arrows) on the selected loadout: All, then Equip To. True when
    /// Equip To was pressed (false: none in the bank, or no Equip line).
    pub fn equip_ammo(&mut self, name: &str) -> Result<bool> {
        if !self.open_bank()? {
            return Ok(false);
        }
        let done = self.equip_ammo_selected(name);
        self.clear_bank_search()?;
        done
    }

    fn equip_ammo_selected(&mut self, name: &str) -> Result<bool> {
        let Some(panel) = self.bank_select(name)? else { return Ok(false) };
        let px = self.px_fn()?;
        let Some((all, equip)) = ammo_controls(&panel, &px) else {
            info!("bank: {name} has no Equip To line");
            return Ok(false);
        };
        if let Some(all) = all {
            self.click(&all, &format!("all {name}"), 0.5, false)?;
        }
        self.click(&equip, &format!("equip {name} ({})", equip.text.trim()), PAGE_SETTLE, true)?;
        self.bank.moved.push(name.to_string());
        Ok(true)
    }

    /// Bank open: look up a piece of equipment. None when it is not in the bank (no panel at all).
    /// Leaves the search in the box; the caller clears it.
    pub fn gear_panel(&mut self, name: &str) -> Result<Option<GearPanel>> {
        let Some(panel) = self.bank_select(name)? else { return Ok(None) };
        let px = self.px_fn()?;
        Ok(Some(read_gear_panel(&panel, name, &px)))
    }

    /// Bank: put on `name` (the loadout selected on the Combat page) when it is in the bank and the
    /// level allows it. `keep(worn)` true: what the slot holds now is better, so nothing is put on.
    pub fn equip_gear(&mut self, name: &str, keep: Option<&dyn Fn(&str) -> bool>) -> Result<bool> {
        if !self.open_bank()? {
            return Ok(false);
        }
        let done = self.equip_gear_selected(name, keep);
        self.clear_bank_search()?;
        done
    }

    fn equip_gear_selected(&mut self, name: &str, keep: Option<&dyn Fn(&str) -> bool>) -> Result<bool> {
        let Some(info) = self.gear_panel(name)? else { return Ok(false) };
        if info.worn {
            return Ok(true);
        }
        let Some(equip) = info.equip_line.clone().filter(|_| info.stack > 0) else { return Ok(false) };
        if let Some(keep) = keep
            && !info.replaces.is_empty()
            && keep(&info.replaces)
        {
            info!("bank: {name} not put on - {} is better", info.replaces);
            return Ok(false);
        }
        self.click(&equip, &format!("equip {name}"), PAGE_SETTLE, true)?;
        self.bank.moved.push(name.to_string());
        if !info.replaces.is_empty() {
            self.bank.moved.push(info.replaces.clone());
        }
        pause(0.8);
        let again = self.bank_panel()?;
        if self.dry_run || self.worn_in_panel(&again, name)? {
            return Ok(true);
        }
        // A Toolbelt item without a placeholder leaves the bank when its last piece goes on: the panel
        // then shows something else (or nothing), and that is success too.
        let px = self.px_fn()?;
        let still = again
            .iter()
            .any(|ln| ln.cy() < px(200.0) && ln.h >= px(15.0) && similar(&item_title(&ln.text), name) >= 0.9);
        Ok(!still)
    }

    /// Bank: what an item is, from its panel. None when it is not found. A cut name from the item
    /// notice ("Death" for Death Rune) is taken as the one result whose title starts with it.
    pub fn item_info(&mut self, name: &str) -> Result<Option<ItemInfo>> {
        if !self.open_bank()? {
            return Ok(None);
        }
        let info = self.item_info_selected(name);
        self.clear_bank_search()?;
        info
    }

    fn item_info_selected(&mut self, name: &str) -> Result<Option<ItemInfo>> {
        let mut name = name.to_string();
        let mut panel = self.bank_select(&name)?;
        if panel.is_none() {
            // Exactly one longer title that starts with the name; two ("Penril" -> Herb, Herb Seed)
            // stay unknown.
            let mut titles: Vec<String> = Vec::new();
            for t in &self.bank.seen {
                let last = t.rsplit(" / ").next().unwrap_or("").trim().to_string();
                if !titles.contains(&last) {
                    titles.push(last);
                }
            }
            let short = norm(&name);
            let longer: Vec<&String> = titles
                .iter()
                .filter(|t| t.chars().count() > name.chars().count() && norm(t).starts_with(&short))
                .collect();
            if longer.len() != 1 {
                return Ok(None);
            }
            info!("bank: {name} is {} (the notice was cut)", longer[0]);
            name = longer[0].clone();
            self.clear_bank_search()?;
            panel = self.bank_select(&name)?;
        }
        let Some(panel) = panel else { return Ok(None) };
        let height = match &self.img {
            Some(img) => img.height(),
            None => self.win.size()?.1,
        };
        Ok(Some(item_description(&panel, &name, height as f64 * 0.62)))
    }

    /// The name the last bank search did not find, if any (Python's `bank_missing`).
    pub fn bank_missing(&self) -> Option<&str> {
        self.bank.missing.as_deref()
    }
}

#[cfg(test)]
mod tests {
    /// UI scale 0.988: Tab 9 wrapped to a second row, and every click landed above the items (2026-12-30).
    #[test]
    fn tabs_in_two_rows_and_the_word_in_the_box() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bank_two_tab_rows.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let tabs = g.bank_tabs().unwrap();
        assert_eq!(tabs.len(), 9, "{tabs:?}");
        let row = tabs[0].cy().max(g.bank.tab_bottom) + g.px(116.0).unwrap();
        let (top, bottom) = (330.0 * 0.8765, 400.0 * 0.8765); // the first cell runs from 322 to 411 in the picture
        assert!((top..bottom).contains(&(row as f64)), "row at {row}, cells from {top} to {bottom}");
        let at = |x: i32| Line { text: "Search for item...".into(), x, y: 104, w: 120, h: 18 };
        g.bank.search_box = Some(at(912));
        let shown = g.search_shows().unwrap().unwrap();
        assert!(box_shows(&shown, "Silver Topaz Amulet"), "{shown}");
    }

    #[test]
    fn a_word_that_lost_its_start_is_seen() {
        assert!(!box_shows("ulet", "Silver Topaz Amulet") && !box_shows("vel", "Mithril Javelin"));
        assert!(!box_shows("Search for item...", "Coal") && !box_shows("Coal", "Mithril Javelin"));
        assert!(box_shows("Coal", "Coal") && box_shows("Mithril Javelin|", "Mithril Javelin"));
        assert!(box_shows("Studded Elk Leather Vam", "Studded Elk Leather Vambraces"));
        assert!(!box_shows("thril Javelin", "Mithril Javelin"));
    }

    #[test]
    fn panel_tabs_are_no_item_title() {
        assert!(!super::is_item_title("x"));
        assert!(!super::is_item_title("Selected Item Bank Settings"));
        assert!(!super::is_item_title("BankSettings"));
        assert!(super::is_item_title("Adamant Platelegs"));
    }


    #[test]
    fn open_count_reads_o_as_zero() {
        let l = |t: &str| Line { text: t.into(), x: 0, y: 0, w: 10, h: 10 };
        assert_eq!(open_count(&[l("Open 1O Bird Nests"), l("Hold to Open")]), Some(10));
        assert_eq!(open_count(&[l("Open O Bait Boxes")]), Some(0));
        assert_eq!(open_count(&[l("Hold to Open")]), None);
    }

    use super::*;

    fn l(text: &str, x: i32, y: i32, w: i32, h: i32) -> Line {
        Line { text: text.into(), x, y, w, h }
    }

    fn id(v: f64) -> i32 {
        py_round(v) as i32
    }

    #[test]
    fn descriptions_start_at_the_title_and_drop_dash_scraps() {
        let panel = vec![
            l("Bank settings", 1500, 100, 200, 20),
            l("ja......—.,—:—....—", 1500, 140, 200, 20),
            l("Mango Tree Seed", 1500, 200, 200, 20),
            l("Plant in a Tree plot", 1500, 240, 200, 20),
        ];
        let info = item_description(&panel, "Mango Tree Seed", 1000.0);
        assert_eq!(info.text, "Plant in a Tree plot");
        assert_eq!(info.kind, "seed");
    }

    #[test]
    fn titles_lose_icons_prices_and_coin_letters() {
        assert_eq!(item_title("o Trout 66"), "Trout");
        assert_eq!(item_title("Sardine e"), "Sardine");
        assert_eq!(item_title("Pike a 12"), "Pike");
        assert_eq!(item_title("Copper ZH Sword 40"), "Copper 2H Sword");
        assert_eq!(item_title("Copper 2h Sword"), "Copper 2H Sword");
        assert_eq!(item_title("Fireflies in a Jar (Firemaking) 120"), "Fireflies in a Jar (Firemaking)");
        assert_eq!(item_title("  Empty Eagle Nest 537"), "Empty Eagle Nest");
        assert_eq!(item_title("Stone Mallet e"), "Stone Mallet");
        assert_eq!(item_title("A"), "A");
        assert_eq!(item_title("123"), "");
    }

    #[test]
    fn upgraded_gear_stays_apart() {
        assert!(upgraded("Mithril Boots (u)"));
        assert!(upgraded("Mithril Boots (u"));
        assert!(!upgraded("Mithril Boots"));
        assert!(!same_gear("Mithril Boots", "Mithril Boots (u)", 0.85));
        assert!(!same_gear("Fire Battlestaff", "Air Battlestaff", 0.85));
        assert!(same_gear("Fireflies in aJar (Combat)", "Fireflies in a Jar (Combat)", 0.85));
        assert!(same_gear("Mithril Boots (u)", "Mithril Boots (u)", 0.85));
    }

    #[test]
    fn arrowtips_are_no_arrows() {
        assert!(!is_result("Mithril Arrowtips", "Mithril Arrows"));
        assert!(!is_result("Mithril Arrows", "Mithril Arrowtips"));
        assert!(is_result("Mithril Arrows", "Mithril Arrows"));
        assert!(is_result("Mithril Arrow", "Mithril Arrows"));
        assert!(is_result("BaitBox", "Bait Box"));
        assert!(!is_result("MithrilArrowtips", "Mithril Arrows"));
        assert!(!is_result("MithrilBoots", "Mithril Boots (u)"));
        assert!(same_last_word("Mithril Boots U", "Mithril Boots (u)"));
        assert!(!same_last_word("Mithril Arrowtips", "Mithril Arrows"));
        assert!(is_result("Fireflies in a Jar (Firemaking)", "Fireflies in aJar (Firemaking)"));
        assert!(is_result("Mithril Boots (u)", "Mithril Boots (u)"));
        assert!(!is_result("Mithril Boots", "Mithril Boots (u)"));
        // The save's spelling of the tier code against the title in the bank.
        assert!(is_result("Cooking Potion", "Cooking Potion P 1A"));
        assert!(!is_result("Cooking Potion", "Crafting Potion P 1A"));
    }

    #[test]
    fn search_queries_drop_brackets_and_potion_tiers() {
        assert_eq!(search_query("Fireflies in a Jar (Firemaking)"), "Fireflies in a Jar");
        assert_eq!(search_query("Woodcutting Potion P1-A (1)"), "Woodcutting Potion");
        assert_eq!(search_query("Fishing Potion PI-A"), "Fishing Potion");
        assert_eq!(search_query("Cooking Potion P 1A"), "Cooking Potion");
        assert_eq!(search_query("Trout"), "Trout");
        assert_eq!(potion_base("Woodcutting Potion P1-A (1,201)"), "Woodcutting Potion");
        assert_eq!(tiered_title("Mining Potion PI-A e"), "Mining Potion P1-A");
        assert_eq!(tiered_title("Woodcutting Potion P2-A 1"), "Woodcutting Potion P2-A");
        assert_eq!(tiered_title("Magic Potion"), "Magic Potion");
        assert_eq!(tiered_title("Oak Log e"), "Oak Log");
    }

    #[test]
    fn tab_tints() {
        assert_eq!(tab_tint(68.0, 59.0, 20.0), Some(TabTint::Hit));
        assert_eq!(tab_tint(23.0, 66.0, 20.0), Some(TabTint::Open));
        assert_eq!(tab_tint(34.0, 33.0, 30.0), None);
    }

    fn tab(n: &str, x: i32) -> Line {
        l(n, x, 140, 60, 20)
    }

    #[test]
    fn tabs_by_position_not_number() {
        // The user reordered the tabs: "Tab 1, Tab 3, Tab 2".
        let row = tab_row(&[tab("Tab 2", 600), tab("Tab 1", 400), tab("Tab 3", 500)], 50, 400);
        let names: Vec<&str> = row.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(names, ["Tab 1", "Tab 3", "Tab 2"]);
    }

    #[test]
    fn missed_tabs_are_filled_in_from_the_spacing() {
        // Tab 1 (left) and Tab 3 (middle) were not read; no guess left of x 420 (the sidebar).
        let row = tab_row(&[tab("Tab 2", 480), tab("Tab 4", 640), tab("Tab 5", 720)], 50, 420);
        let xs: Vec<(&str, i32)> = row.iter().map(|t| (t.text.as_str(), t.x)).collect();
        assert_eq!(xs, [("Tab ?", 400), ("Tab 2", 480), ("Tab ?", 560), ("Tab 4", 640), ("Tab 5", 720)]);
    }

    #[test]
    fn two_reads_of_one_tab_are_not_the_step() {
        // A second "Tab 3" read 4 px off would have made a step of 4 and ~300 guesses.
        let lines = [tab("Tab 1", 400), tab("Tab 2", 480), tab("Tab 3", 560), tab("Tab 9", 564)];
        let row = tab_row(&lines, 50, 400);
        assert!(row.len() <= MAX_TABS);
        assert_eq!(row.iter().filter(|t| t.text == "Tab ?").count(), 0);
        assert_eq!(row.len(), 4);
        // Without a gap of 50 or more: the read tabs as they are.
        assert_eq!(tab_row(&[tab("Tab 1", 400), tab("Tab 2", 410)], 50, 320).len(), 2);
    }

    #[test]
    fn at_most_sixteen_tabs() {
        let row = tab_row(&[tab("Tab 1", 400), tab("Tab 2", 460), tab("Tab 3", 3000)], 50, 320);
        assert_eq!(row.len(), MAX_TABS);
        assert!(tab_row(&[tab("Tab 1", 400), tab("Junk", 460)], 50, 320).len() == 1);
    }

    #[test]
    fn food_slot_reads_the_equip_food_block() {
        let panel = [
            l("Trout 66", 2100, 110, 120, 24),
            l("Food", 2100, 200, 60, 18),
            l("Equip Food", 2100, 300, 120, 20),
            l("Combat", 2100, 340, 80, 18),
            l("Equip", 2100, 380, 60, 18),
            l("Thieving", 2100, 480, 80, 18),
            l("Already Equipped", 2100, 520, 140, 18),
            l("Sell Item", 2100, 700, 100, 20),
            l("Equip", 2300, 740, 60, 18),
        ];
        assert_eq!(food_slot(&panel, "Combat", &id), FoodSlot::Equip(panel[4].clone()));
        assert_eq!(food_slot(&panel, "Thieving", &id), FoodSlot::AlreadyEquipped);
        assert_eq!(food_slot(&panel, "Agility", &id), FoodSlot::NoSlot);
        assert_eq!(food_slot(&panel[..1], "Combat", &id), FoodSlot::NotFood);
    }

    /// Live frame at UI scale 0.744 (2026-12-24): the header reads "(S) Sell Item", and "Sell 1 for" stands above the
    /// button "Sell Items".
    #[test]
    fn a_staff_in_the_bank_has_a_stack() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bank_staff.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let (px, panel) = (g.px_fn().unwrap(), g.bank_panel().unwrap());
        let info = read_gear_panel(&panel, "Water Staff", &px);
        assert_eq!((info.stack, info.worn, info.replaces.as_str()), (1, false, "Fire Staff"));
        assert!(info.can_equip());
    }

    #[test]
    fn gear_panel_reads_need_slot_and_worn() {
        let panel = [
            l("Iron Platebody 120", 2100, 110, 200, 24),
            l("Requires: Defence Level IO", 2100, 220, 220, 18),
            l("Upgrades into Iron Platebody (u)", 2100, 250, 260, 18),
            l("Equip Item", 2100, 300, 120, 20),
            l("Equip To: Platebody", 2100, 340, 200, 18),
            l("Will Replace: Iron Platebody", 2100, 370, 240, 18),
            l("Sell Item", 2100, 500, 100, 20),
            l("Sell 0 for 0 GP", 2100, 560, 140, 18),
        ];
        let g = read_gear_panel(&panel, "Iron Platebody", &id);
        assert_eq!(g.need, Some(("Defence".into(), 10)));
        assert_eq!(g.stack, 0);
        assert!(g.worn);
        assert!(g.can_equip());
        assert_eq!(g.replaces, "Iron Platebody");
        assert!(g.upgradable);
        let mut small = panel.clone();
        small[5].text = "WII Replace: Iron Platebody (1)".into(); // UI scale 0.659
        let g = read_gear_panel(&small, "Iron Platebody", &id);
        assert!(g.worn);
        assert_eq!(g.replaces, "Iron Platebody");
        // A locked Toolbelt slot is no place to equip.
        let locked = [
            l("Equip to Toolbelt", 2100, 300, 160, 20),
            l("Equip To: Combat Utility 1", 2100, 340, 220, 18),
            l("Purchase Slayer -> Combat Toolbelt", 2100, 370, 260, 18),
            l("Sell Item", 2100, 500, 100, 20),
            l("Sell 1 for 8,750 GP", 2100, 560, 160, 18),
        ];
        let g = read_gear_panel(&locked, "Fireflies in a Jar (Combat)", &id);
        assert!(!g.can_equip());
        assert_eq!(g.stack, 1);
        assert!(!g.worn);
        // The name under "Will Replace:" on its own line.
        let under = [
            l("Equip Item", 2100, 300, 120, 20),
            l("Equip To: Weapon", 2100, 340, 160, 18),
            l("Will Replace:", 2100, 370, 120, 18),
            l("o Normal Bow", 2110, 395, 120, 18),
        ];
        assert_eq!(read_gear_panel(&under, "Oak Bow", &id).replaces, "Normal Bow");
    }

    #[test]
    fn descriptions_and_kinds() {
        let panel = [
            l("Selected Item", 2100, 70, 120, 18),
            l("o Trout 66", 2160, 110, 120, 24),
            l("Heals for +53 HP", 2160, 150, 200, 18),
            l("Consumable: Yes", 2160, 180, 200, 18),
            l("Stack Value: 4,000", 2100, 220, 200, 18),
        ];
        let info = item_description(&panel, "Trout", 1000.0);
        assert_eq!(info.kind, "food");
        assert!(info.text.starts_with("Heals for"), "{}", info.text);
        let seeds = [l("Potato Seeds 3", 2160, 110, 120, 24), l("Plant these in Farming", 2160, 150, 200, 18)];
        assert_eq!(item_description(&seeds, "Potato Seeds", 1000.0).kind, "seed");
        let potion = [l("Fishing Potion P1-A", 2160, 110, 160, 24), l("Consumable: Yes", 2160, 150, 200, 18)];
        assert_eq!(item_description(&potion, "Fishing Potion P1-A", 1000.0).kind, "gear");
        // Live 2026-12-06: the tab "Selected Item" read as "!lected Item" on the title's row.
        let nest = [l("!lected Item Bird Nest a 28", 2100, 110, 300, 24), l("Contains low level Seeds for Farming.", 2160, 150, 300, 18)];
        let info = item_description(&nest, "Bird Nest", 1000.0);
        assert_eq!((info.kind.as_str(), info.text.as_str()), ("container", "Contains low level Seeds for Farming."));
        let trout = [l("!lected Item Trout '66", 2100, 110, 300, 24), l("Food Heals for. +152", 2160, 150, 300, 18)];
        assert_eq!(item_description(&trout, "Trout", 1000.0).text, "Food Heals for. +152");
        // The price per piece sits in the title row, also for an empty stack.
        let id = |v: f64| v as i32;
        assert_eq!(title_price(&nest, "Bird Nest", &id), Some(28.0));
        assert_eq!(title_price(&trout, "Trout", &id), Some(66.0));
        assert_eq!(title_price(&[l("o Oak Log 6", 2160, 110, 120, 24)], "Oak Log", &id), Some(6.0));
        assert_eq!(title_price(&[l("Contains 3 Seeds", 2160, 150, 120, 18)], "Bird Nest", &id), None);
    }

    #[test]
    fn sell_block_with_a_small_s() {
        let l = |text: &str, x: i32, y: i32| Line { text: text.into(), x, y, w: 80, h: 13 };
        let lines = [l("(9 sell Item", 2070, 516), l("All butl All", 2508, 560), l("Sell Items", 2485, 606), l("sell 1 fore 226 GP", 2179, 602)];
        let (rows, offer) = sell_block(&lines, &|v| v as i32);
        assert_eq!(offer, Some((1, 226)));
        assert!(rows.iter().any(|r| r.text == "All butl All"));
    }

    #[test]
    fn sell_block_reads_the_offer() {
        let lines = [
            l("(9 Sell Item", 2100, 260, 120, 20),
            l("1 All but 1 All", 2300, 300, 200, 18),
            l("Sell 1 for 537 GP", 2180, 340, 160, 18),
            l("Sell Items", 2400, 340, 100, 18),
        ];
        let (rows, offer) = sell_block(&lines, &id);
        assert_eq!(offer, Some((1, 537)));
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn ammo_block_stays_above_sell() {
        let at = |text: &str, y: i32| Line { text: text.into(), x: 100, y, w: 120, h: 14 };
        let px = |v: f64| v as i32;
        let panel = vec![
            at("Stone Arrows", 20),
            at("Equip Item", 100),
            at("All but 1 | All", 130),
            at("Equip To: Ammo", 160),
            at("Sell Item", 220),
            at("All but 1 | All", 250),
            at("Sell Items", 300),
        ];
        let (all, equip) = ammo_controls(&panel, &px).unwrap();
        assert_eq!(equip.y, 160);
        assert_eq!(all.unwrap().y, 130);
        assert!(ammo_controls(&[at("Equip Item", 100), at("Sell Item", 140), at("Equip To: Ammo", 160)], &px).is_none());
    }
}
