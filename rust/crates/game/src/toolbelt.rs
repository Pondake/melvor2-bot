//! Toolbelt items in the bank: skill gear with a bonus, each skill with its own slots
//! (`toolbelt_items` in `bot/game.py`).
//!
//! Toolbelt items are equipped from the bank: the block "Equip to Toolbelt" lists "Equip To: <Skill>
//! Utility <n>" with below it "Will Replace: <item>" (slot taken), "Achieve <...>" (slot locked) or
//! nothing (slot free). A worn item keeps a placeholder with 0 pieces in the bank, so the stack is read
//! before anything is clicked.

use std::cmp::Ordering;
use std::sync::LazyLock;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::Game;
use crate::bank::potion_base;
use crate::recipe::potion_tier;
use crate::text::{find, similar};

/// Toolbelt slots are "<Skill> Utility" but also "<Skill> Helmet" (a Balaclava) and so on; the search
/// has no word for "Toolbelt" itself, so every slot word gets its own search. Potions sit in a slot too.
pub const TOOLBELT_WORDS: [&str; 8] = ["Utility", "Helmet", "Gloves", "Boots", "Cape", "Amulet", "Ring", "Potion"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    Free,
    Taken,
    Locked,
}

/// One "Equip To" line of a Toolbelt item: slot number, state, what it holds, and the line to click.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbeltSlot {
    pub n: u32,
    pub state: SlotState,
    pub item: String,
    pub line: Line,
}

/// A Toolbelt item as the bank panel shows it, and what `toolbelt_items` did with it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbeltEntry {
    pub name: String,
    pub skill: Option<String>,
    pub bonuses: Vec<String>,
    /// Pieces in the bank ("Sell 1 for 8,750 GP"); 0 for a placeholder.
    pub stack: i64,
    pub slots: Vec<ToolbeltSlot>,
    /// Put into a free slot this look.
    pub equipped: bool,
    /// Pieces added to the same potion in its slot this look.
    pub topped_up: i64,
}

static SLOT_SKILL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Slot\W+(?:\S{1,2}\s+)?([A-Z][a-z]+)\s+[A-Z][a-z]+").unwrap());
static EQUIP_SKILL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Equip To\W+(?:\S{1,3}\s+)?([A-Z][a-z]+)\s+[A-Z][a-z]+").unwrap());
static BONUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?\d").unwrap());
static OFFER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)sell\s+([\doil][\doil,.]*)\s+for").unwrap());
/// The pieces in the bank, under the item's picture.
static OWNED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\D{1,2}\s+)?(\d[\d,]*)$").unwrap());
static EQUIP_TO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Equip To\W").unwrap());
static REPLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)^.*\bW[il1|]{2,3}\s*Replace\W*").unwrap());
/// "(1)" or "(1,036)" after a worn item is its count; OCR reads the 1 as "I" or "l" and the comma as a dot or a space.
static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\([\dIl|][\dIl|,. ]*\)\s*$").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d)\s*$").unwrap());
static ALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bAll\s*$").unwrap());

/// The pieces in "Sell 1,067 for 8,750 GP". A 0 or 1 can read as a letter, and the coin sticks to "for" ("fora 1 GP").
fn offer_count(text: &str) -> Option<i64> {
    let digits: String = OFFER.captures(text)?[1]
        .chars()
        .filter_map(|c| match c.to_ascii_lowercase() {
            'o' => Some('0'),
            'i' | 'l' => Some('1'),
            c => c.is_ascii_digit().then_some(c),
        })
        .collect();
    digits.parse().ok()
}

/// Read a selected item's panel as a Toolbelt item; None when it has no "Equip to Toolbelt" block.
pub fn read_toolbelt(title: &str, panel: &[Line], px: &dyn Fn(f64) -> i32) -> Option<ToolbeltEntry> {
    let head = find(panel, "Equip to Toolbelt", 0.8)?;
    // The block header is the topmost "Sell Item" below the Equip block: the best match was the
    // "Sell Items" button further down, and the Sell block's text then read as what a slot holds
    // ("Craftman's Monocle (1) (5) Sell Item a 5,870 All but 1 All").
    let sell = panel
        .iter()
        .filter(|l| l.cy() > head.cy() && similar(l.text.trim(), "Sell Item") >= 0.7)
        .min_by_key(|l| l.cy())?;
    let first = |re: &Regex, above: bool| {
        panel
            .iter()
            .filter(|l| if above { l.cy() < head.cy() } else { l.cy() > head.cy() })
            .find_map(|l| re.captures(&l.text).map(|m| m[1].to_string()))
    };
    // Potions name no slot up top: "Equip To: Woodcutting Potion" does.
    let skill = first(&SLOT_SKILL, true).or_else(|| first(&EQUIP_SKILL, false));
    let mut top: Vec<&Line> = panel.iter().filter(|l| l.cy() < head.cy()).collect();
    top.sort_by_key(|l| l.cy());
    let start = top.iter().find(|l| l.text.to_lowercase().contains("bonuses")).map(|l| l.cy());
    let bonuses = top
        .iter()
        // A bonus has words: the sale price ("8,750") and a lone "+25" sit in the same column.
        .filter(|l| start.is_some_and(|s| l.cy() > s) && BONUS.is_match(l.text.trim()) && l.text.chars().any(char::is_alphabetic))
        .map(|l| l.text.trim().to_string())
        .collect();
    // "Sell 1 for 8,750 GP" with a piece in the bank, "Sell 0 for 0 GP" for a placeholder; no match also means none.
    // The offer follows the amount box, often 1 for a whole stack: the count under the picture is the real one.
    let offer = panel.iter().filter(|l| l.cy() > sell.cy()).find_map(|l| offer_count(&l.text)).unwrap_or(0);
    let value_y = find(panel, "Stack Value:", 0.75).map_or(head.cy(), |l| l.cy());
    let owned = panel
        .iter()
        .filter(|l| l.cy() < value_y && l.x + l.w < head.x + px(90.0))
        // "a 54": the chest icon in front of the count is read as a letter.
        .filter_map(|l| owned_count(l.text.trim(), l.x < head.x + px(12.0)))
        .max()
        .unwrap_or(0);
    let stack = offer.max(owned);
    let mut block: Vec<&Line> = panel.iter().filter(|l| head.cy() < l.cy() && l.cy() < sell.cy() - px(10.0)).collect();
    block.sort_by_key(|l| l.cy());
    // "Equip TO:" happens. Reads at several scales can leave one line twice a few px apart: the copy
    // looked like a free slot with nothing under it.
    let mut targets: Vec<&Line> = Vec::new();
    for l in block.iter().copied().filter(|l| EQUIP_TO.is_match(&l.text)) {
        if targets.last().is_none_or(|t| l.cy() - t.cy() > px(12.0)) {
            targets.push(l);
        }
    }
    let mut slots = Vec::new();
    for (k, ln) in targets.iter().enumerate() {
        let stop = targets.get(k + 1).map_or(sell.cy(), |t| t.cy());
        let below: Vec<&str> = block
            .iter()
            .filter(|b| ln.cy() + px(8.0) < b.cy() && b.cy() < stop - px(8.0))
            .map(|b| b.text.as_str())
            .collect();
        let text = below.join(" ");
        let worn = if text.to_lowercase().contains("replace") { REPLACE.replace(&text, "").trim().to_string() } else { String::new() };
        let state = if !worn.is_empty() {
            SlotState::Taken
        } else if text.to_lowercase().contains("achieve") || !below.is_empty() {
            SlotState::Locked
        } else {
            SlotState::Free
        };
        // "Fishing Utility 2"; a single slot has no number.
        let n = NUMBER.captures(&ln.text).and_then(|m| m[1].parse().ok()).unwrap_or(1);
        slots.push(ToolbeltSlot { n, state, item: COUNT.replace(&worn, "").to_string(), line: (*ln).clone() });
    }
    Some(ToolbeltEntry { name: title.to_string(), skill, bonuses, stack, slots, equipped: false, topped_up: 0 })
}

/// The count under the item's picture. `with_icon`: the line starts at the chest icon before it, so the first sign is that
/// icon, also when it reads as a digit ("81" for a single Straw Hat).
fn owned_count(text: &str, with_icon: bool) -> Option<i64> {
    let count = OWNED.captures(text)?.get(1)?;
    let digits = if with_icon && count.start() == 0 { &text[1..] } else { count.as_str() };
    digits.trim_start_matches(',').replace(',', "").parse().ok()
}

/// Is this the potion `base`, whatever its tier and the spaces OCR lost?
fn same_potion(title: &str, base: &str) -> bool {
    let key = |s: &str| potion_base(s).chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
    similar(&key(title), &key(base)) >= 0.9
}

/// Is the potion worn of another strength than the one in the bank: Greater when the bank's is the better one ("P2-A"
/// over "P1-B"). The other variant of the same level (P2-B for P2-A) is no better: Less. Equal when a tier was not read.
fn against_worn(title: &str, held: &str) -> Ordering {
    match (potion_tier(title), potion_tier(held)) {
        (Some(a), Some(b)) if a == b => Ordering::Equal,
        (Some(a), Some(b)) if a.chars().next() > b.chars().next() => Ordering::Greater,
        (Some(_), Some(_)) => Ordering::Less,
        _ => Ordering::Equal,
    }
}

/// A potion for the Combat slot. Every loadout has its own slot, so which one goes on depends on the style that fights
/// (`wear_potion`), not on which potion the search finds first.
fn is_combat_potion(entry: &ToolbeltEntry) -> bool {
    entry.skill.as_deref() == Some("Combat") && entry.name.to_lowercase().contains("potion")
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Bank: put every piece of the potion `base` ("Ranged Potion") in the Combat slot of the selected loadout, also
    /// over another potion (that one goes back to the bank). The pieces put on and what the slot held; None when the
    /// potion is not in the bank.
    pub fn wear_potion(&mut self, base: &str) -> Result<Option<(i64, String)>> {
        if !self.open_bank()? {
            return Ok(None);
        }
        let mut done = None;
        let out = self.bank_matches(base, |g, title, panel| {
            let px = g.px_fn()?;
            let Some(entry) = read_toolbelt(title, panel, &px) else { return Ok(true) };
            let held = entry.slots.iter().find(|s| s.state != SlotState::Locked).cloned();
            let (true, true, Some(slot)) = (is_combat_potion(&entry) && same_potion(title, base), entry.stack > 0, held) else {
                return Ok(true);
            };
            if g.equip_all(&entry, &slot, panel, &format!("equip {title} in Combat Potion"))? {
                done = Some((entry.stack, slot.item.clone()));
            }
            Ok(false)
        });
        self.clear_bank_search()?;
        out?;
        if let Some((_, held)) = &done {
            self.bank.moved.push(base.to_string());
            if !held.is_empty() {
                self.bank.moved.push(potion_base(held));
            }
        }
        Ok(done)
    }

    /// The panel's All, then the slot's "Equip To" line. False when the panel shows no All.
    fn equip_all(&mut self, entry: &ToolbeltEntry, slot: &ToolbeltSlot, panel: &[Line], what: &str) -> Result<bool> {
        let px = self.px_fn()?;
        let head_cy = find(panel, "Equip to Toolbelt", 0.8).map_or(0, |l| l.cy());
        let every = panel
            .iter()
            .filter(|b| head_cy < b.cy() && b.cy() < slot.line.cy() && ALL.is_match(&b.text))
            .min_by_key(|b| b.cy());
        let Some(ln) = every else {
            warn!("gear: no All button for {}", entry.name);
            return Ok(false);
        };
        // "All but 1 | All": the right end is All.
        let all = Line { text: "All".into(), x: ln.x + ln.w - px(26.0), y: ln.y, w: px(22.0), h: ln.h };
        self.click(&all, &format!("all {} {}", entry.stack, entry.name), 0.5, false)?;
        self.click(&slot.line, what, 0.8, true)?;
        self.bank.cell_left = !self.dry_run;
        Ok(true)
    }

    /// Bank: every Toolbelt item and its slots; with `equip`, a piece in the bank goes into a free slot
    /// of its skill, and a potion tops up the same potion in its slot. A taken slot with another item
    /// stays: which of two items is better is the user's call. Potions named in `no_equip` are left in the bank.
    pub fn toolbelt_items(&mut self, equip: bool, no_equip: &[String]) -> Result<Vec<ToolbeltEntry>> {
        if !self.open_bank()? {
            return Ok(Vec::new());
        }
        let out = self.toolbelt_scan(equip, no_equip);
        self.clear_bank_search()?;
        out
    }

    fn toolbelt_scan(&mut self, equip: bool, no_equip: &[String]) -> Result<Vec<ToolbeltEntry>> {
        let mut out: Vec<ToolbeltEntry> = Vec::new();
        for word in TOOLBELT_WORDS {
            self.bank_matches(word, |g, title, panel| {
                if out.iter().any(|e| e.name == title) {
                    return Ok(true);
                }
                let px = g.px_fn()?;
                let Some(mut entry) = read_toolbelt(title, panel, &px) else { return Ok(true) };
                if entry.stack == 0 && title.to_lowercase().contains("potion") {
                    // 20 Woodcutting Potions P2-A read as none and stayed in the bank: look once more.
                    let sell: Vec<&str> = panel.iter().map(|l| l.text.as_str()).filter(|t| t.to_lowercase().contains("sell")).collect();
                    let again = g.bank_panel()?;
                    entry.stack = read_toolbelt(title, &again, &px).map_or(0, |e| e.stack);
                    info!("gear: {title} read as none ({}), looked again: {}", sell.join(" / "), entry.stack);
                }
                let skill = entry.skill.clone().unwrap_or_else(|| "?".into());
                let slots: Vec<String> = entry
                    .slots
                    .iter()
                    .map(|s| format!("{} {:?}{}", s.n, s.state, if s.item.is_empty() { String::new() } else { format!(" {}", s.item) }))
                    .collect();
                let bonuses = if entry.bonuses.is_empty() { "no bonus read".to_string() } else { entry.bonuses.join(", ") };
                info!("gear: {title} ({skill}; {bonuses}) x{}, slots {}", entry.stack, slots.join(", "));
                let free = entry.slots.iter().find(|s| s.state == SlotState::Free).cloned();
                let wearing = entry.slots.iter().any(|s| similar(&s.item, title) >= 0.9);
                let potion = title.to_lowercase().contains("potion");
                // A potion is used up: the same potion in its slot ("Will Replace: Woodcutting Potion
                // P1-A (1)") is topped up with the whole stack.
                let refill = entry
                    .slots
                    .iter()
                    .find(|s| s.state == SlotState::Taken && potion && similar(&potion_base(&s.item), &potion_base(title)) >= 0.9)
                    .cloned();
                if is_combat_potion(&entry) {
                    // Each loadout's slot gets the potion of its style when a fight starts (`wear_potion`).
                } else if potion && no_equip.iter().any(|n| same_potion(title, n)) {
                    // switched off in Settings > Potions
                } else if equip && entry.stack >= 1 && !wearing && let Some(free) = free {
                    // A potion goes on with the whole stack: Equip To takes the amount the panel happens to show, and
                    // one Farming Potion went on while 51 stayed in the bank.
                    let all = potion && g.equip_all(&entry, &free, panel, &format!("equip {title} in {skill} Potion"))?;
                    if !all {
                        g.click(&free.line, &format!("equip {title} in {skill} Utility {}", free.n), 0.8, true)?;
                        g.bank.cell_left = !g.dry_run;
                    }
                    entry.equipped = !g.dry_run;
                } else if equip && entry.stack >= 1 && let Some(refill) = refill {
                    match against_worn(title, &refill.item) {
                        // 132 Mining Potions P1-A came off for 10 P2-A, and the next round would have put them back on.
                        Ordering::Less => info!("gear: {title} waits in the bank: {} is worn", refill.item),
                        Ordering::Equal => {
                            if g.equip_all(&entry, &refill, panel, &format!("top up {title} in {skill} Potion"))? {
                                entry.topped_up = if g.dry_run { 0 } else { entry.stack };
                            }
                        }
                        Ordering::Greater => {
                            if g.equip_all(&entry, &refill, panel, &format!("equip {title} in {skill} Potion"))? && !g.dry_run {
                                entry.equipped = true;
                                g.bank.moved.push(potion_base(&refill.item)); // the weaker stack is back in the bank
                            }
                        }
                    }
                }
                out.push(entry);
                Ok(true)
            })?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(text: &str, y: i32) -> Line {
        Line { text: text.into(), x: 100, y, w: 200, h: 20 }
    }

    #[test]
    fn reads_slots_states_and_stack() {
        let panel = vec![
            l("Fireflies in a Jar (Firemaking)", 10),
            l("Slot: Firemaking Utility", 40),
            l("Bonuses", 70),
            l("+5% Prayer Points", 100),
            l("8,750", 130),
            l("Equip to Toolbelt", 200),
            l("Equip To: Firemaking Utility 1", 240),
            l("Will Replace: Fireflies in a Jar (Firemaking) (1)", 270),
            l("Equip To: Firemaking Utility 2", 320),
            l("Equip To: Firemaking Utility 3", 400),
            l("Achieve Firemaking 50", 430),
            l("Sell Item", 500),
            l("Sell 2 for 1,500 GP", 540),
        ];
        let e = read_toolbelt("Fireflies in a Jar (Firemaking)", &panel, &|v| v as i32).unwrap();
        assert_eq!(e.skill.as_deref(), Some("Firemaking"));
        assert_eq!(e.bonuses, vec!["+5% Prayer Points".to_string()]);
        assert_eq!(e.stack, 2);
        let states: Vec<(u32, SlotState, &str)> = e.slots.iter().map(|s| (s.n, s.state, s.item.as_str())).collect();
        assert_eq!(
            states,
            vec![
                (1, SlotState::Taken, "Fireflies in a Jar (Firemaking)"),
                (2, SlotState::Free, ""),
                (3, SlotState::Locked, "")
            ]
        );
    }

    #[test]
    fn the_chest_icon_is_no_digit() {
        assert_eq!(owned_count("a 54", true), Some(54));
        assert_eq!(owned_count("81", true), Some(1));
        assert_eq!(owned_count("8 1,067", true), None); // left to the Sell block
        assert_eq!(owned_count("20", false), Some(20));
        assert_eq!(owned_count("1,067", false), Some(1067));
        assert_eq!(owned_count("8", true), None);
    }

    #[test]
    fn counts_of_a_thousand_and_letters_for_digits() {
        assert_eq!(offer_count("Sell 1,067 for 8,750 GP"), Some(1067));
        assert_eq!(offer_count("Sell 2O for"), Some(20));
        assert_eq!(offer_count("sell 1 fora 1 GP"), Some(1));
        assert_eq!(offer_count("Sell O for O GP"), Some(0));
        assert_eq!(offer_count("Sell Items"), None);
    }

    /// The offer says 1, the picture 20 (2026-12-28).
    #[test]
    fn the_whole_stack_is_counted() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bank_potion.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let (panel, px) = (g.bank_panel().unwrap(), g.px_fn().unwrap());
        let e = read_toolbelt("Woodcutting Potion P2-A", &panel, &px).unwrap();
        assert_eq!((e.stack, e.slots.len(), e.slots[0].item.as_str()), (20, 1, "Woodcutting Potion PI-A"));
    }

    /// UI scale 0.988 (2026-12-30): the panel starts further left, and "Equip To:" lost its first letters.
    #[test]
    fn slot_read_when_the_panel_starts_further_left() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bank_panel_left.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let (panel, px) = (g.bank_panel().unwrap(), g.px_fn().unwrap());
        let e = read_toolbelt("Farming Potion P1-A", &panel, &px).unwrap();
        assert_eq!((e.stack, e.skill.as_deref(), e.slots.len()), (54, Some("Farming"), 1));
        assert_eq!(e.slots[0].state, SlotState::Free);
    }

    #[test]
    fn sell_button_and_duplicate_lines_do_not_leak_into_slots() {
        let panel = vec![
            l("Craftman's Monocle", 10),
            l("Slot: Crafting Utility", 40),
            l("Equip to Toolbelt", 200),
            l("Equip To: Crafting Utility", 240),
            l("Equip To: Crafting Utility", 246),
            l("Will Replace: Craftman's Monocle (I)", 270),
            l("Sell Item", 320),
            l("Sell 1 for 5,870 GP", 350),
            l("All but 1 All", 380),
            l("Sell Items", 420),
        ];
        let e = read_toolbelt("Craftman's Monocle", &panel, &|v| v as i32).unwrap();
        let states: Vec<(SlotState, &str)> = e.slots.iter().map(|s| (s.state, s.item.as_str())).collect();
        assert_eq!(states, vec![(SlotState::Taken, "Craftman's Monocle")]);
        assert_eq!(e.stack, 1);
    }

    #[test]
    fn the_stronger_potion_stays_on() {
        assert_eq!(against_worn("Mining Potion P1-A", "Mining Potion P2-A"), Ordering::Less);
        assert_eq!(against_worn("Woodcutting Potion P2-A", "Woodcutting Potion PI-A"), Ordering::Greater);
        assert_eq!(against_worn("Mining Potion P1-A", "Mining Potion PI-A"), Ordering::Equal);
        assert_eq!(against_worn("Mining Potion P2-B", "Mining Potion P2-A"), Ordering::Less);
        assert_eq!(against_worn("Mining Potion", "Mining Potion P2-A"), Ordering::Equal);
    }

    #[test]
    fn a_count_of_a_thousand_hides_no_tier() {
        for count in ["(1,036)", "(1.036)", "(I, 036)", "(12)"] {
            let panel = vec![
                l("Mining Potion P1-A", 10),
                l("Equip to Toolbelt", 200),
                l("Equip To: O Mining Potion", 260),
                l(&format!("Will Replace: Mining Potion P2-A {count}"), 290),
                l("Sell Item", 500),
                l("Sell 2,898 for 100 GP", 540),
            ];
            let e = read_toolbelt("Mining Potion P1-A", &panel, &|v| v as i32).unwrap();
            assert_eq!(e.slots[0].item, "Mining Potion P2-A");
            assert_eq!(against_worn(&e.name, &e.slots[0].item), Ordering::Less);
        }
    }

    #[test]
    fn combat_potions_are_told_apart() {
        let panel = vec![
            l("Ranged Potion PI-A", 10),
            l("Equip to Toolbelt", 200),
            l("All but 1 All", 220),
            l("Equip To: C) Combat Potion", 260),
            l("Will Replace: Melee Potion PI-A (12)", 290),
            l("Sell Item", 500),
            l("Sell 160 for 1,600 GP", 540),
        ];
        let e = read_toolbelt("Ranged Potion PI-A", &panel, &|v| v as i32).unwrap();
        assert!(is_combat_potion(&e));
        // The slot's icon can read as three signs: then the skill was unknown and the gear check put the potion on.
        let mut misread = panel.clone();
        misread[3] = l("Equip To: e.) Combat Potion", 260);
        assert!(is_combat_potion(&read_toolbelt("Melee Potion PI-A", &misread, &|v| v as i32).unwrap()));
        assert_eq!((e.stack, e.slots[0].item.as_str()), (160, "Melee Potion PI-A"));
        assert!(same_potion("Ranged Potion PI-A", "Ranged Potion"));
        assert!(same_potion("RangedPotion P1-A", "Ranged Potion"));
        assert!(!same_potion("Melee Potion PI-A", "Ranged Potion"));
        assert!(!same_potion("Magic Potion PI-A", "Melee Potion"));
    }

    #[test]
    fn potion_skill_from_equip_line_and_placeholder() {
        let panel = vec![
            l("Woodcutting Potion P1-A", 10),
            l("Equip to Toolbelt", 200),
            l("Equip To: Woodcutting Potion", 240),
            l("Sell Item", 500),
            l("Sell O for O GP", 540),
        ];
        let e = read_toolbelt("Woodcutting Potion P1-A", &panel, &|v| v as i32).unwrap();
        assert_eq!(e.skill.as_deref(), Some("Woodcutting"));
        assert_eq!(e.stack, 0);
        assert_eq!(e.slots[0].state, SlotState::Free);
        assert!(read_toolbelt("Oak Log", &[l("Oak Log", 10), l("Sell Item", 500)], &|v| v as i32).is_none());
    }
}
