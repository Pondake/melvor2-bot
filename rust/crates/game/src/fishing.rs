//! Fishing, ported from `bot/game.py`: `FishSpot`, `start_fishing`, the location popup and its cards,
//! `survey_fishing` (spot xp from the hover tooltips), `waiting_fish`, `choose_spot`, the spot dropdown
//! (`_current_spot_line`, `_select_spot`), `read_spot_fish`, `survey_fish`, `start_fishing_at` and the
//! bait (`_bait_state`, `_bait_tiles`, `_pick_bait`, `_choose_bait`).
//!
//! The bait list ignores posted input (it closes on the press without selecting; hover works), so
//! switching stacks needs the real mouse, behind `Game::real_allowed` as in Python.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::{Rgb, RgbImage};
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::grid::first_max;
use crate::nav::{PAGE_SETTLE, uniform};
use crate::text::{find, find_vs, norm, similar};
use crate::Game;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(RARES, r"(\d+)\s*/\s*(\d+)");
re!(SPOT_TITLE, r"^[A-Za-z' ]{4,}$");
// "Raw Striped Mullet" (a fish in the tooltip) was once taken for a spot.
re!(NOT_SPOT_TITLE, r"(?i)locked|unlock|level|special|output|fishing|^\s*raw\b|\bqty\b|you have");
re!(XP_PLUS, r"\+(\d+)");
re!(SELECT_SPOT, r"(?i)^\s*select\s*spot\s*:?\s*");
// OCR can drop the space ("RawStriped Mullet") and read the fish icon in front as a letter ("B Raw ...").
re!(RAW_FISH, r"^(?:\S{1,2}\s+)?Raw\s*([A-Z][A-Za-z' ]{2,})$");
re!(AMOUNT, r"^[\d,.]+\s*[KkMm]?$");
re!(TRAILING_JUNK, r"[\d\W]+$");

/// Spot -> {fish without "Raw": pieces in the bank (None: not read)}.
pub type FishTable = BTreeMap<String, BTreeMap<String, Option<i64>>>;

/// One fishing spot of an unlocked location.
#[derive(Debug, Clone, PartialEq)]
pub struct FishSpot {
    pub location: String,
    pub name: String,
    /// xp per catch: higher = bigger fish (more xp, heals more when cooked).
    pub xp: i64,
    /// All special items of this location already found.
    pub rares_done: bool,
}

/// The `fishing` settings `choose_spot` weighs spots by (Python: the `fcfg` dict and its defaults).
#[derive(Debug, Clone, PartialEq)]
pub struct SpotRules {
    /// Spot with bait boxes, for when the bait ran out.
    pub bait_spot: String,
    pub rares_done_weight: f64,
    /// Pieces from which an uncookable fish counts as piled up.
    pub backlog_limit: i64,
    pub cookable_boost: f64,
    pub backlog_weight: f64,
    pub heal_scale: f64,
    /// Chance of a random pick among the next three spots.
    pub variety: f64,
}

impl Default for SpotRules {
    fn default() -> Self {
        Self {
            bait_spot: String::new(),
            rares_done_weight: 0.6,
            backlog_limit: 200,
            cookable_boost: 2.0,
            backlog_weight: 0.2,
            heal_scale: 150.0,
            variety: 0.25,
        }
    }
}

/// A bait stack tile in the open bait list: where to click, its count and whether it is selected.
#[derive(Debug, Clone, PartialEq)]
pub struct BaitTile {
    pub x: i32,
    pub y: i32,
    pub pieces: Option<i64>,
    pub selected: bool,
}

/// What the fishing panel's bait control shows.
#[derive(Debug, Clone, PartialEq)]
pub struct BaitState {
    pub label: Line,
    /// Selected bait ("None" when there is none).
    pub name: String,
    pub count: Option<i64>,
    pub dropdown: Line,
}

/// What `start_fishing_at` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FishingStart {
    pub started: bool,
    /// The bait ran out (count 0 and nothing to switch to).
    pub bait_needed: bool,
    /// The real mouse was refused (SetCursorPos while the screen is off): the caller backs off.
    pub real_failed: bool,
}

fn letters(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_alphabetic()).count()
}

/// Fish piled up in the bank that no unlocked recipe can cook yet: {name: pieces}.
pub fn waiting_fish(fish: &FishTable, cookable: &BTreeSet<String>, limit: i64) -> BTreeMap<String, i64> {
    let mut piles = BTreeMap::new();
    for spot_fish in fish.values() {
        for (name, have) in spot_fish {
            let have = have.unwrap_or(0);
            if have >= limit && !cookable.iter().any(|c| similar(name, c) >= 0.85) {
                piles.insert(name.clone(), have);
            }
        }
    }
    piles
}

/// Every spot with its score, best first (equal scores keep the survey's order).
///
/// Mostly the xp per catch; locations whose rares are all found count for less. With `fish` (per
/// spot) and `cookable` (unlocked recipes) it also looks at Cooking: a fish that is piled up but cannot
/// be cooked yet is not worth more fishing, and while such piles wait, spots with fish that can be
/// cooked count for more - cooking them is what raises the Cooking level that unlocks the rest. A mixed
/// spot counts the pile in part: Windy Bay (Mackerel and Cod) won on its Mackerel while it mostly added
/// to 537 Cod nobody could cook. With `heals` (food -> HP, given while good food runs low) spots whose
/// fish heals more win.
pub fn rank_spots<'a>(
    spots: &'a [FishSpot],
    rules: &SpotRules,
    fish: Option<&FishTable>,
    cookable: Option<&BTreeSet<String>>,
    heals: Option<&BTreeMap<String, i64>>,
) -> Vec<(f64, &'a FishSpot)> {
    let fish = fish.filter(|f| !f.is_empty());
    let heals = heals.filter(|h| !h.is_empty());
    let training = match (fish, cookable) {
        (Some(f), Some(c)) => !waiting_fish(f, c, rules.backlog_limit).is_empty(),
        _ => false,
    };
    let score = |s: &FishSpot| -> f64 {
        let mut value = s.xp as f64 * if s.rares_done { rules.rares_done_weight } else { 1.0 };
        let here = fish.and_then(|f| f.get(&s.name)).filter(|h| !h.is_empty());
        if let (Some(here), Some(cookable)) = (here, cookable) {
            let can: Vec<&String> = here.keys().filter(|n| cookable.iter().any(|c| similar(n, c) >= 0.85)).collect();
            let piled = here
                .iter()
                .filter(|(n, have)| !can.contains(n) && have.unwrap_or(0) >= rules.backlog_limit)
                .count();
            if !can.is_empty() && training {
                value *= rules.cookable_boost;
            }
            if piled > 0 {
                let n = here.len() as f64;
                value *= (n - piled as f64 + piled as f64 * rules.backlog_weight) / n;
            }
            if let Some(heals) = heals
                && !can.is_empty()
            {
                let best = can
                    .iter()
                    .flat_map(|n| heals.iter().filter(move |(f, _)| similar(n, f) >= 0.85).map(|(_, h)| *h))
                    .max()
                    .unwrap_or(0);
                value *= 1.0 + best as f64 / rules.heal_scale;
            }
        }
        value
    };
    let mut ranked: Vec<(f64, &FishSpot)> = spots.iter().map(|s| (score(s), s)).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0)); // stable, like Python's sort(reverse=True)
    ranked
}

/// The spot to fish at (see `rank_spots`). Out of bait, the spot with bait boxes (`bait_spot`).
pub fn choose_spot<'a>(
    spots: &'a [FishSpot],
    rules: &SpotRules,
    bait_needed: bool,
    fish: Option<&FishTable>,
    cookable: Option<&BTreeSet<String>>,
    heals: Option<&BTreeMap<String, i64>>,
) -> Option<&'a FishSpot> {
    if spots.is_empty() {
        return None;
    }
    if bait_needed
        && !rules.bait_spot.is_empty()
        && let Some(s) = spots.iter().find(|s| similar(&s.name, &rules.bait_spot) >= 0.8)
    {
        return Some(s);
    }
    let ranked = rank_spots(spots, rules, fish, cookable, heals);
    info!(
        "fishing scores: {}",
        ranked.iter().take(4).map(|(v, s)| format!("{} {v:.0}", s.name)).collect::<Vec<_>>().join(", ")
    );
    // No variety while food is needed: a random pick sent the bot to Windy Bay (Cod) instead of Lobster.
    let food_needed = heals.is_some_and(|h| !h.is_empty());
    if ranked.len() > 1 && !food_needed && fastrand::f64() < rules.variety {
        let others = &ranked[1..ranked.len().min(4)];
        return Some(others[fastrand::usize(..others.len())].1);
    }
    Some(ranked[0].1)
}

impl<S: FrameSource> Game<S> {
    /// Unlocked location cards in the open popup: (name line, all rares found), left to right.
    ///
    /// The selected card is drawn bright: its white text over the artwork was not read, so the location the character
    /// stood at (Glowing Depths) was "not found" and missing from the survey. `white_lines` reads that one; it only
    /// adds cards the page read missed.
    pub fn location_cards(&mut self, lines: &[Line]) -> Result<Vec<(Line, bool)>> {
        let (p70, p140) = (self.px(70.0)?, self.px(140.0)?);
        let mut cards = self.cards_in(lines)?;
        let rows: Vec<i32> = cards.iter().map(|(l, _)| l.cy()).collect();
        if let (Some(top), Some(bottom)) = (rows.iter().min(), rows.iter().max()) {
            let white = self.white_lines(top - p70, bottom + 2 * p70)?;
            for (card, done) in self.cards_in(&white)? {
                if !cards.iter().any(|(c, _)| (c.cx() - card.cx()).abs() < p140 && (c.cy() - card.cy()).abs() < p70) {
                    cards.push((card, done));
                }
            }
        }
        cards.sort_by_key(|(l, _)| (l.cy() / p70.max(1), l.cx()));
        Ok(cards)
    }

    /// The near-white text between two heights of the last frame (right of the sidebar), read as dark on white.
    fn white_lines(&mut self, y0: i32, y1: i32) -> Result<Vec<Line>> {
        let img = self.frame()?;
        let (w, h) = (img.width(), img.height());
        let (x, y0) = (w / 10, (y0.max(0) as u32).min(h));
        let y1 = (y1.max(0) as u32).min(h);
        if y1 <= y0 {
            return Ok(Vec::new());
        }
        let white = RgbImage::from_fn(w - x, y1 - y0, |a, b| {
            let p = img.get_pixel(x + a, y0 + b);
            let m = p[0].min(p[1]).min(p[2]);
            let v = if m > 150 { 255 - m } else { 255 };
            Rgb([v, v, v])
        });
        let scale = self.ocr_scale(2.0)?;
        let mut lines = self.ocr.read(&white, None, scale)?;
        for ln in &mut lines {
            (ln.x, ln.y) = (ln.x + x as i32, ln.y + y0 as i32);
        }
        Ok(lines)
    }

    /// The location cards in these lines, each found by its "Spots Unlocked: 2 / 3" line ("SPOLS Unlocked: 2/3").
    fn cards_in(&mut self, lines: &[Line]) -> Result<Vec<(Line, bool)>> {
        static UNLOCKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)spots unlocked|^\S{3,7} ?unlocked: *\d").unwrap());
        let (p70, p150, p14, p50, p140, p280) =
            (self.px(70.0)?, self.px(150.0)?, self.px(14.0)?, self.px(50.0)?, self.px(140.0)?, self.px(280.0)?);
        let mut locations = Vec::new();
        for spots_line in lines.iter().filter(|ln| UNLOCKED.is_match(ln.text.trim())) {
            let names: Vec<&Line> = lines
                .iter()
                .filter(|ln| {
                    0 < spots_line.cy() - ln.cy()
                        && spots_line.cy() - ln.cy() < p70
                        && (ln.cx() - spots_line.cx()).abs() < p150
                        && ln.h >= p14
                        && letters(&ln.text) >= 4
                        // `read_union` can give the "Spots Unlocked" line twice a few px apart: the upper
                        // copy was taken for the name ("Spots Unlocked: I" as a location).
                        && !ln.text.to_lowercase().contains("unlocked")
                        && !ln.text.to_lowercase().contains("located")
                })
                .collect();
            let rares: Vec<&Line> = lines
                .iter()
                .filter(|ln| {
                    0 < ln.cy() - spots_line.cy()
                        && ln.cy() - spots_line.cy() < p50
                        && (ln.cx() - spots_line.cx()).abs() < p150
                        && ln.text.to_lowercase().contains("items")
                })
                .collect();
            let Some(name) = names.iter().min_by_key(|ln| spots_line.cy() - ln.cy()) else { continue };
            // Names sit on artwork and OCR boxes can hold half a name ("Rive"): re-read a crop centred
            // on the card, as wide as the card.
            let mut bx = Line { text: name.text.clone(), x: spots_line.cx() - p140, y: name.y, w: p280, h: name.h };
            bx.text = self.clean_title(&bx)?;
            let done = rares.first().and_then(|r| RARES.captures(&r.text)).is_some_and(|m| m[1] == m[2]);
            locations.push((bx, done));
        }
        Ok(locations)
    }

    /// The spot dropdown (current spot name) in the right panel, right of "Select Spot:".
    ///
    /// Anchored on that label: the panel has two "Output" headers (fish and Special Items), and when
    /// OCR missed the first one the line above the second, "Special Items", was taken for the spot.
    pub fn current_spot_line(&mut self) -> Result<Option<Line>> {
        let (p12, p5, p15, p90) = (self.px(12.0)?, self.px(5.0)?, self.px(15.0)?, self.px(90.0)?);
        let lines = self.read_union(0.66, 0.15, 1.0, 0.60)?;
        if let Some(label) = lines.iter().filter(|ln| norm(&ln.text).starts_with("select spot")).min_by_key(|ln| ln.cy()) {
            let rest = SELECT_SPOT.replace(&label.text, "").trim().to_string();
            if letters(&rest) >= 4 {
                // Label and value read as one line.
                let (total, kept) = (label.text.chars().count(), rest.chars().count());
                let part = total.saturating_sub(kept);
                let x = label.x + (label.w as f64 * part as f64 / total.max(1) as f64) as i32;
                return Ok(Some(Line { text: rest, x, y: label.y, w: label.x + label.w - x, h: label.h }));
            }
            let right = lines
                .iter()
                .filter(|ln| (ln.cy() - label.cy()).abs() < p12 && ln.x > label.x + label.w - p5 && letters(&ln.text) >= 4)
                .min_by_key(|ln| ln.x);
            if let Some(r) = right {
                return Ok(Some(r.clone()));
            }
        }
        let Some(out) = lines.iter().filter(|ln| similar(&ln.text, "Output") >= 0.8).min_by_key(|ln| ln.cy()) else {
            return Ok(None);
        };
        let cands = lines.iter().filter(|ln| {
            p15 < out.cy() - ln.cy()
                && out.cy() - ln.cy() < p90
                && !ln.text.contains('%')
                && !ln.text.to_lowercase().contains("select spot")
                && letters(&ln.text) >= 4
        });
        Ok(first_max(cands, |ln| ln.cx()).cloned())
    }

    /// Fish of the spot shown in the panel: {name without "Raw": pieces in the bank}.
    pub fn read_spot_fish(&mut self) -> Result<BTreeMap<String, Option<i64>>> {
        let (p260, p12, p50, p40, p15, p80, p30) = (
            self.px(260.0)?,
            self.px(12.0)?,
            self.px(50.0)?,
            self.px(40.0)?,
            self.px(15.0)?,
            self.px(80.0)?,
            self.px(30.0)?,
        );
        // From 0.62: the fish names start at 0.66 of the width (UI 0.866); a read from 0.68 found none.
        let lines = self.read_union(0.62, 0.15, 0.95, 0.62)?;
        let mut fish = BTreeMap::new();
        // The Output table; "Special Items" below has its own header.
        let Some(hdr) = lines.iter().filter(|ln| similar(&ln.text, "You Have") >= 0.8).min_by_key(|ln| ln.cy()).cloned()
        else {
            return Ok(fish);
        };
        let bottom = match find(&lines, "Special Items", 0.8) {
            Some(special) if special.cy() > hdr.cy() => special.cy(),
            _ => hdr.cy() + p260,
        };
        for ln in &lines {
            let Some(m) = RAW_FISH.captures(ln.text.trim()) else { continue };
            if !(hdr.cy() < ln.cy() && ln.cy() < bottom) {
                continue;
            }
            let num = lines
                .iter()
                .find(|n| (n.cy() - ln.cy()).abs() < p12 && (n.cx() - hdr.cx()).abs() < p50 && AMOUNT.is_match(n.text.trim()));
            let pieces = match num {
                Some(n) => crate::small::parse_amount(&n.text),
                None => self.read_small_number(hdr.cx() - p40, ln.cy() - p15, p80, p30, true, 7.0)?,
            };
            fish.insert(m[1].trim().to_string(), pieces);
        }
        Ok(fish)
    }

    /// (label, selected bait name, its count, dropdown line) from the fishing panel.
    pub fn bait_state(&mut self) -> Result<Option<BaitState>> {
        let (p180, p14, p50, p360, p42, p17, p40, p25, p100, p26, p120, p20) = (
            self.px(180.0)?,
            self.px(14.0)?,
            self.px(50.0)?,
            self.px(360.0)?,
            self.px(42.0)?,
            self.px(17.0)?,
            self.px(40.0)?,
            self.px(25.0)?,
            self.px(100.0)?,
            self.px(26.0)?,
            self.px(120.0)?,
            self.px(20.0)?,
        );
        let s3 = self.ocr_scale(3.0)?;
        let lines = self.read(0.60, 0.40, 1.0, 0.95, 1.0)?;
        let Some(label) = find(&lines, "Select Bait", 0.75).cloned() else { return Ok(None) };
        // The dropdown under the label reads "None" or "<bait name> <count>"; re-read it enlarged, the
        // count is a small digit next to the arrow.
        let img = self.frame()?;
        let (x0, y0) = ((label.cx() - p180).max(0), label.cy() + p14);
        let text = self.ocr.read(&img, Some((x0, y0, p360, p50)), s3)?.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
        let name = TRAILING_JUNK.replace(text.trim(), "").trim().to_string();
        let count = self.read_small_number(label.cx() + p42, label.cy() + p17, p40, p25, false, 7.0)?;
        let dropdown = Line { text: "bait dropdown".into(), x: label.cx() - p100, y: label.cy() + p26, w: p120, h: p20 };
        Ok(Some(BaitState { label, name, count, dropdown }))
    }

    /// Bait list open: every stack tile above the dropdown.
    ///
    /// Each tile carries a muted blue badge with its count; the selected tile has a green background.
    /// Names only show in a tooltip, which needs the real mouse, so stacks go by count.
    pub fn bait_tiles(&mut self, dropdown: &Line) -> Result<Vec<BaitTile>> {
        let (p80, p150, p5, p300, p4, p3, p8, p45, p22, p18) = (
            self.px(80.0)?,
            self.px(150.0)?,
            self.px(5.0)?,
            self.px(300.0)?,
            self.px(4.0)?,
            self.px(3.0)?,
            self.px(8.0)?,
            self.px(45.0)?,
            self.px(22.0)?,
            self.px(18.0)?,
        );
        let img = self.snap()?;
        let (iw, ih) = (img.width() as i32, img.height() as i32);
        let (x0, y0) = ((dropdown.x - p80).max(0), (dropdown.cy() - p150).max(0));
        let (x1, y1) = ((dropdown.x + p300).clamp(x0, iw), (dropdown.cy() - p5).clamp(y0, ih));
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        if w == 0 || h == 0 {
            return Ok(Vec::new());
        }
        let badge = |x: usize, y: usize| {
            let p = img.get_pixel((x0 + x as i32) as u32, (y0 + y as i32) as u32);
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            b - r > 50 && b > 95 && r < 80 && g > r
        };
        let cols: Vec<usize> = (0..w).filter(|&x| (0..h).filter(|&y| badge(x, y)).count() as i32 >= p4).collect();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut start = None;
        for (i, &c) in cols.iter().enumerate() {
            let s = *start.get_or_insert(c);
            if i + 1 == cols.len() || cols[i + 1] as i32 - c as i32 > p3 {
                runs.push((s, c));
                start = None;
            }
        }
        let mut tiles = Vec::new();
        for (xa, xb) in runs {
            if !(p8..=p45).contains(&((xb - xa) as i32)) {
                continue;
            }
            let ys: Vec<usize> = (0..h).filter(|&y| (xa..=xb).any(|x| badge(x, y))).collect();
            let (ya, yb) = (ys[0], ys[ys.len() - 1]);
            let pieces = self.soft_number(x0 + xa as i32, y0 + ya as i32, (xb - xa + 1) as i32, (yb - ya + 1) as i32, 6.0)?;
            let (cx, top) = (x0 + ((xa + xb) / 2) as i32, y0 + ya as i32);
            // The tile corner, beside the icon.
            let bg = img.get_pixel((cx - p22).max(0) as u32, (top - p8).max(0) as u32);
            let (r, g, b) = (bg[0] as i32, bg[1] as i32, bg[2] as i32);
            tiles.push(BaitTile { x: cx, y: top - p18, pieces, selected: g > r + 25 && g > b + 25 });
        }
        Ok(tiles)
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Start fishing at the spot the page shows.
    pub fn start_fishing(&mut self) -> Result<bool> {
        if !self.open_skill("Fishing")? {
            return Ok(false);
        }
        let lines = self.read(0.60, 0.40, 1.0, 0.95, 1.0)?;
        if find_vs(&lines, "Stop Fishing", "Start Fishing", 0.8).is_some() {
            info!("Fishing already running");
            return Ok(true);
        }
        if let Some(btn) = find_vs(&lines, "Start Fishing", "Stop Fishing", 0.8).cloned() {
            self.click(&btn, "start fishing (current spot)", PAGE_SETTLE, true)?;
            return Ok(true);
        }
        warn!("Fishing: no Start button found (close the location popup?)");
        Ok(false)
    }

    /// Open or close the "Select Location" popup; returns the top-area lines afterwards.
    pub fn location_popup(&mut self, want_open: bool) -> Result<Vec<Line>> {
        let is_open = |lines: &[Line]| lines.iter().any(|ln| ln.text.to_lowercase().contains("items located")); // location cards only
        let mut lines = self.read(0.10, 0.05, 1.0, 0.45, 1.0)?;
        let mut open = is_open(&lines);
        if open && !want_open {
            // It may still be closing after a location click.
            sleep(Duration::from_secs_f64(0.8));
            lines = self.read(0.10, 0.05, 1.0, 0.45, 1.0)?;
            open = is_open(&lines);
        }
        if open != want_open {
            let Some(hdr) = find(&lines, "Select Location", 0.8).cloned() else { return Ok(lines) };
            let dropdown =
                Line { text: "location dropdown".into(), x: hdr.x + hdr.w + self.px(40.0)?, y: hdr.y, w: self.px(200.0)?, h: hdr.h };
            let why = if want_open { "open location popup" } else { "close location popup" };
            self.click(&dropdown, why, PAGE_SETTLE, false)?;
            lines = self.read(0.10, 0.05, 1.0, 0.45, 1.0)?;
        }
        Ok(lines)
    }

    /// All unlocked spots with xp per catch, from the hover tooltip of each location card.
    pub fn survey_fishing(&mut self) -> Result<Vec<FishSpot>> {
        if !self.open_skill("Fishing")? {
            return Ok(Vec::new());
        }
        self.location_popup(true)?;
        let cards = self.read_union(0.10, 0.05, 1.0, 0.45)?;
        let locations = self.location_cards(&cards)?;
        let (p120, p900, p300, p350, p13, p60) =
            (self.px(120.0)?, self.px(900.0)?, self.px(300.0)?, self.px(350.0)?, self.px(13.0)?, self.px(60.0)?);
        let hover_dy = [self.px(60.0)?, self.px(70.0)?, self.px(80.0)?];
        let mut spots: Vec<FishSpot> = Vec::new();
        for (name, rares_done) in &locations {
            let mut found: Vec<FishSpot> = Vec::new();
            for attempt in 0..2 {
                // The tooltip or its OCR sometimes comes up empty: try once more.
                for dy in hover_dy {
                    // A few moves so the game registers the hover.
                    let x = (name.cx() as f64 + uniform(-20.0, 20.0)).trunc();
                    self.win.move_to(x, (name.cy() + dy) as f64)?;
                    sleep(Duration::from_secs_f64(0.25));
                }
                sleep(Duration::from_secs_f64(1.2 + attempt as f64));
                let tip = if attempt > 0 { self.read_union(0.10, 0.05, 1.0, 0.90)? } else { self.read(0.10, 0.05, 1.0, 0.90, 1.0)? };
                let tip: Vec<&Line> = tip
                    .iter()
                    .filter(|ln| {
                        name.cy() + p120 < ln.cy()
                            && ln.cy() < name.cy() + p900
                            && -p300 < ln.cx() - name.cx()
                            && ln.cx() - name.cx() < p350
                    })
                    .collect();
                let titles: Vec<&&Line> = tip
                    .iter()
                    .filter(|ln| ln.h >= p13 && SPOT_TITLE.is_match(ln.text.trim()) && !NOT_SPOT_TITLE.is_match(&ln.text))
                    .collect();
                // Top to bottom: the panel on the right has a "+N" of its own, just below the tooltips of the last
                // cards. It gave Vibrant Shallows (+182) the xp of the spot in the panel (+115, +250).
                let mut xp_lines = tip.clone();
                xp_lines.sort_by_key(|ln| ln.cy());
                for xp_line in xp_lines {
                    let Some(m) = XP_PLUS.captures(&xp_line.text) else { continue };
                    let above = titles.iter().filter(|t| 0 < xp_line.cy() - t.cy() && xp_line.cy() - t.cy() < p60);
                    if let Some(spot) = first_max(above, |t| t.cy())
                        && !found.iter().any(|f| norm(&f.name) == norm(&spot.text))
                    {
                        found.push(FishSpot {
                            location: name.text.trim().to_string(),
                            name: spot.text.trim().to_string(),
                            xp: m[1].parse().unwrap_or(0),
                            rares_done: *rares_done,
                        });
                    }
                }
                self.park_mouse()?;
                sleep(Duration::from_secs_f64(0.4));
                if !found.is_empty() {
                    break;
                }
            }
            if found.is_empty() {
                warn!("fishing: no spots read for {}", name.text);
            }
            spots.extend(found);
        }
        // A spot can be read twice (two "+" lines); keep one per (location, spot): the last read in the
        // place of the first, as a Python dict does.
        let mut unique: Vec<FishSpot> = Vec::new();
        for s in spots {
            match unique.iter_mut().find(|u| u.location == s.location && norm(&u.name) == norm(&s.name)) {
                Some(u) => *u = s,
                None => unique.push(s),
            }
        }
        info!(
            "fishing spots: {}",
            unique
                .iter()
                .map(|s| format!("{} +{}{}", s.name, s.xp, if s.rares_done { " (rares done)" } else { "" }))
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok(unique)
    }

    /// Show a spot in the panel on the right (Fishing page open). Only changes the view.
    pub fn select_spot(&mut self, spot: &FishSpot) -> Result<bool> {
        let mut loc = None;
        for _ in 0..2 {
            self.location_popup(true)?;
            let lines = self.read_union(0.10, 0.05, 1.0, 0.45)?;
            let cards = self.location_cards(&lines)?;
            loc = first_max(cards.iter(), |c| similar(&c.0.text, &spot.location))
                .map(|c| c.0.clone())
                .filter(|l| similar(&l.text, &spot.location) >= 0.8);
            if loc.is_some() {
                break;
            }
            sleep(Duration::from_secs_f64(0.8)); // one read of the popup can miss a card
        }
        let Some(loc) = loc else {
            warn!("Fishing: location {} not found", spot.location);
            return Ok(false);
        };
        self.click(&loc, &format!("location {}", spot.location), PAGE_SETTLE, false)?;
        self.location_popup(false)?;
        if let Some(cur) = self.current_spot_line()?
            && similar(&cur.text, &spot.name) < 0.8
        {
            self.click(&cur, "open spot list", PAGE_SETTLE, false)?;
            let below = cur.cy() + self.px(20.0)?;
            // From 0.60: the list opens left of the dropdown; its names start at 0.65 of the width (UI 0.866),
            // and a read from 0.68 cut every one of them ("spot ... not in the list" for every spot).
            let items: Vec<Line> = self.read(0.60, 0.15, 1.0, 0.90, 1.0)?.into_iter().filter(|ln| ln.cy() > below).collect();
            let Some(target) = find(&items, &spot.name, 0.8).cloned() else {
                warn!("Fishing: spot {} not in the list", spot.name);
                self.click(&cur, "close spot list", PAGE_SETTLE, false)?;
                return Ok(false);
            };
            self.click(&target, &format!("spot {}", spot.name), PAGE_SETTLE, false)?;
        }
        Ok(true)
    }

    /// Which fish every spot gives and how many of each are in the bank. View changes only.
    pub fn survey_fish(&mut self, spots: &[FishSpot]) -> Result<FishTable> {
        let mut table = FishTable::new();
        if !self.open_skill("Fishing")? {
            return Ok(table);
        }
        for spot in spots {
            if self.select_spot(spot)? {
                let fish = self.read_spot_fish()?;
                table.insert(spot.name.clone(), fish);
            }
        }
        info!(
            "fish per spot: {}",
            table
                .iter()
                .map(|(name, fish)| {
                    let list = fish
                        .iter()
                        .map(|(f, n)| format!("{f} {}", n.map_or("?".to_string(), |n| n.to_string())))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{name}: {list}")
                })
                .collect::<Vec<_>>()
                .join("; ")
        );
        Ok(table)
    }

    /// Select location and spot, check the bait (with `use_bait`), then start. `real_mouse`: the caller
    /// allows the real mouse now (it backs off after a refusal); `real_allowed` decides on top of it.
    pub fn start_fishing_at(&mut self, spot: &FishSpot, use_bait: bool, real_mouse: bool) -> Result<FishingStart> {
        let mut out = FishingStart::default();
        if !self.open_skill("Fishing")? {
            return Ok(out);
        }
        if !self.select_spot(spot)? {
            // The spot list of game v0.11.8 does not read well yet (a fish, "Perch", was taken for a spot):
            // fish at the spot the page shows instead of skipping Fishing altogether.
            info!("fishing: {} could not be selected - fishing at the spot shown", spot.name);
            self.location_popup(false)?;
        }
        if use_bait {
            let (left, real_failed) = self.choose_bait(real_mouse)?;
            (out.bait_needed, out.real_failed) = (!left, real_failed);
        }
        let lines = self.read(0.60, 0.40, 1.0, 0.95, 1.0)?;
        if find_vs(&lines, "Stop Fishing", "Start Fishing", 0.8).is_some() {
            info!("Fishing: already fishing at {}", spot.name);
            out.started = true;
            return Ok(out);
        }
        let Some(btn) = find_vs(&lines, "Start Fishing", "Stop Fishing", 0.8).cloned() else {
            warn!("Fishing: no Start button found");
            return Ok(out);
        };
        let why = format!("start fishing at {} / {} (+{} xp)", spot.location, spot.name, spot.xp);
        self.click(&btn, &why, PAGE_SETTLE, true)?;
        out.started = true;
        Ok(out)
    }

    /// Real mouse: open the bait list and select the biggest stack. Using the biggest stack each time
    /// spreads the use over all baits. Returns what happened, for the log.
    pub fn pick_bait(&mut self, dropdown: &Line) -> Result<Option<String>> {
        let (dx, dy) = (dropdown.cx() as f64, dropdown.cy() as f64);
        let mut m = self.win.real_mouse()?;
        m.click(dx, dy, Duration::from_secs_f64(0.8))?;
        let tiles = self.bait_tiles(dropdown)?;
        let usable = tiles.iter().filter(|t| t.pieces.is_some_and(|p| p != 0));
        let Some(best) = first_max(usable, |t| t.pieces.unwrap_or(0)).cloned() else {
            m.click(dx, dy, Duration::from_secs_f64(0.4))?;
            return Ok((!tiles.is_empty()).then(|| format!("no stack with bait left ({} read)", tiles.len())));
        };
        if best.selected {
            m.click(dx, dy, Duration::from_secs_f64(0.4))?; // already the selected one: close the list
            return Ok(Some(format!("kept the biggest stack ({})", best.pieces.unwrap_or(0))));
        }
        m.click(best.x as f64, best.y as f64, Duration::from_secs_f64(0.8))?;
        drop(m);
        let counts = tiles.iter().map(|t| t.pieces.map_or("None".to_string(), |p| p.to_string())).collect::<Vec<_>>();
        Ok(Some(format!("switched to the stack of {} (counts {})", best.pieces.unwrap_or(0), counts.join(", "))))
    }

    /// Check the selected bait; with the real mouse allowed, switch to the biggest stack. Returns
    /// (bait left, real mouse failed); no bait left = count 0 and nothing to switch to.
    ///
    /// The bait list closes on a background click without selecting and ignores posted keys, so
    /// choosing a stack needs the real mouse (only while the user is away). Python's `avoid` argument
    /// was never used and is left out.
    pub fn choose_bait(&mut self, real_mouse: bool) -> Result<(bool, bool)> {
        let mut state = self.bait_state()?;
        if state.is_none() {
            // An open bait list covers the label: a click on the open water closes it (and nothing else
            // in the fishing scene reacts to it). Through `click`, so the user guard applies; Python
            // clicked the window directly.
            let (w, h) = self.win.size()?;
            let (p10, p20) = (self.px(10.0)?, self.px(20.0)?);
            let water = Line { text: "open water".into(), x: (w as f64 * 0.47) as i32 - p10, y: (h as f64 * 0.62) as i32 - p10, w: p20, h: p20 };
            self.click(&water, "close the bait list", 0.5, false)?;
            state = self.bait_state()?;
        }
        let Some(mut state) = state else { return Ok((true, false)) }; // no bait control on this spot
        let mut real_failed = false;
        if real_mouse && self.real_allowed() {
            let done = match self.pick_bait(&state.dropdown) {
                Ok(done) => done,
                Err(e) => {
                    // SetCursorPos refused (screen off): keep the bait as it is.
                    warn!("bait: real mouse failed ({e:#})");
                    real_failed = true;
                    None
                }
            };
            if let Some(done) = done {
                info!("bait: {done}");
                // Right after a switch the label still reads as nothing: every switch was followed by a false
                // "none selected" warning. Look again before believing it.
                let switched = done.starts_with("switched");
                let mut again = self.bait_state()?;
                for _ in 0..3 {
                    if again.as_ref().is_some_and(|b| !no_bait_name(&b.name)) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(700));
                    again = self.bait_state()?;
                }
                if switched && again.as_ref().is_none_or(|b| no_bait_name(&b.name)) {
                    info!("bait: the name does not read yet after the switch");
                    return Ok((true, real_failed));
                }
                match again {
                    Some(again) if again.count.is_some_and(|c| c != 0) => {
                        info!("bait: {} ({} left)", again.name, again.count.unwrap_or(0));
                        return Ok((true, real_failed));
                    }
                    Some(again) => state = again,
                    None => {
                        // The label is gone: nothing read (Python's tuple of None and "").
                        state.name.clear();
                        state.count = None;
                    }
                }
            }
        }
        if no_bait_name(&state.name) {
            warn!("bait: none selected - pick one in the game, or the bot does it while you are away");
            return Ok((true, real_failed));
        }
        if state.count == Some(0) {
            warn!("bait: {} has run out - the bot switches stacks only while you are away (real mouse)", state.name);
            return Ok((false, real_failed));
        }
        info!("bait: {} ({} left)", state.name, state.count.map_or("?".to_string(), |c| c.to_string()));
        Ok((true, real_failed))
    }
}

/// Does the bait label name no bait (nothing read, or "None")?
fn no_bait_name(name: &str) -> bool {
    name.is_empty() || similar(name, "None") >= 0.8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bait_label_without_a_bait() {
        assert!(no_bait_name("") && no_bait_name("None"));
        assert!(!no_bait_name("Mackerel Bait"));
    }

    fn spot(location: &str, name: &str, xp: i64, rares_done: bool) -> FishSpot {
        FishSpot { location: location.into(), name: name.into(), xp, rares_done }
    }

    fn no_variety() -> SpotRules {
        SpotRules { variety: 0.0, bait_spot: "Dock Waters".into(), ..SpotRules::default() }
    }

    type Rows<'a> = [(&'a str, &'a [(&'a str, Option<i64>)])];

    fn table(rows: &Rows) -> FishTable {
        rows.iter()
            .map(|(s, fish)| (s.to_string(), fish.iter().map(|(f, n)| (f.to_string(), *n)).collect()))
            .collect()
    }

    #[test]
    fn highest_xp_wins_and_rares_done_counts_less() {
        let spots = [spot("River", "Shallow Pools", 10, false), spot("Bay", "Rocky Shores", 15, true)];
        // 15 * 0.6 = 9 < 10
        assert_eq!(choose_spot(&spots, &no_variety(), false, None, None, None).unwrap().name, "Shallow Pools");
        let spots = [spot("River", "Shallow Pools", 10, false), spot("Bay", "Rocky Shores", 20, true)];
        assert_eq!(choose_spot(&spots, &no_variety(), false, None, None, None).unwrap().name, "Rocky Shores");
        assert!(choose_spot(&[], &no_variety(), false, None, None, None).is_none());
    }

    #[test]
    fn out_of_bait_goes_to_the_bait_spot() {
        let spots = [spot("River", "Dock Waters", 5, false), spot("Bay", "Rocky Shores", 40, false)];
        assert_eq!(choose_spot(&spots, &no_variety(), true, None, None, None).unwrap().name, "Dock Waters");
        assert_eq!(choose_spot(&spots, &no_variety(), false, None, None, None).unwrap().name, "Rocky Shores");
    }

    #[test]
    fn waiting_fish_are_piles_cooking_cannot_use() {
        let fish = table(&[("Windy Bay", &[("Mackerel", Some(40)), ("Cod", Some(537))]), ("Pond", &[("Shrimp", Some(900))])]);
        let cookable: BTreeSet<String> = ["Shrimp", "Mackerel"].iter().map(|s| s.to_string()).collect();
        let waiting = waiting_fish(&fish, &cookable, 200);
        assert_eq!(waiting, BTreeMap::from([("Cod".to_string(), 537)]));
    }

    #[test]
    fn a_spot_piling_uncookable_fish_loses_to_cookable_fish() {
        // Windy Bay: Mackerel + 537 Cod nobody can cook; Pond: Shrimp, cookable.
        let spots = [spot("Coast", "Windy Bay", 30, false), spot("Lake", "Pond", 20, false)];
        let fish = table(&[("Windy Bay", &[("Mackerel", Some(40)), ("Cod", Some(537))]), ("Pond", &[("Shrimp", Some(50))])]);
        let cookable: BTreeSet<String> = ["Shrimp", "Mackerel"].iter().map(|s| s.to_string()).collect();
        let ranked = rank_spots(&spots, &no_variety(), Some(&fish), Some(&cookable), None);
        // Windy Bay: 30 * 2 (cookable while training) * (1 + 0.2) / 2 = 36; Pond: 20 * 2 = 40.
        assert_eq!(ranked[0].1.name, "Pond");
        assert!((ranked[0].0 - 40.0).abs() < 1e-9);
        assert!((ranked[1].0 - 36.0).abs() < 1e-9);
    }

    #[test]
    fn low_food_prefers_fish_that_heals_more() {
        let spots = [spot("River", "Shallow Pools", 30, false), spot("Bay", "Rocky Shores", 20, false)];
        let fish = table(&[("Shallow Pools", &[("Shrimp", Some(10))]), ("Rocky Shores", &[("Lobster", Some(10))])]);
        let cookable: BTreeSet<String> = ["Shrimp", "Lobster"].iter().map(|s| s.to_string()).collect();
        let heals = BTreeMap::from([("Shrimp".to_string(), 30), ("Lobster".to_string(), 300)]);
        // Shallow Pools: 30 * (1 + 30/150) = 36; Rocky Shores: 20 * (1 + 300/150) = 60.
        let rules = SpotRules { variety: 1.0, ..no_variety() }; // no random pick while food is needed
        for _ in 0..20 {
            let best = choose_spot(&spots, &rules, false, Some(&fish), Some(&cookable), Some(&heals)).unwrap();
            assert_eq!(best.name, "Rocky Shores");
        }
        // Without the food need the xp decides.
        assert_eq!(choose_spot(&spots, &no_variety(), false, Some(&fish), Some(&cookable), None).unwrap().name, "Shallow Pools");
    }

    #[test]
    fn variety_picks_among_the_next_three() {
        let spots: Vec<FishSpot> = (0..6).map(|i| spot("L", &format!("Spot {i}"), 100 - i, false)).collect();
        let rules = SpotRules { variety: 1.0, ..no_variety() };
        for _ in 0..50 {
            let pick = choose_spot(&spots, &rules, false, None, None, None).unwrap();
            assert!(["Spot 1", "Spot 2", "Spot 3"].contains(&pick.name.as_str()), "{}", pick.name);
        }
    }

    #[test]
    fn equal_scores_keep_the_survey_order() {
        let spots = [spot("A", "First", 10, false), spot("B", "Second", 10, false)];
        assert_eq!(rank_spots(&spots, &no_variety(), None, None, None)[0].1.name, "First");
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    /// Frame of 2026-12-25 with Glowing Depths selected (drawn bright over its artwork).
    #[test]
    fn selected_location_card() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join("fishing_locations_selected.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let lines = g.read_union(0.10, 0.05, 1.0, 0.45).unwrap();
        let cards = g.location_cards(&lines).unwrap();
        let read: Vec<(&str, bool)> = cards.iter().map(|(l, done)| (l.text.as_str(), *done)).collect();
        let want = [
            ("Shallow Shores", true),
            ("Shrapnel River", true),
            ("Lemvor Pier", true),
            ("Windy Coastline", true),
            ("Glowing Depths", false),
            ("Coral Reef", false),
        ];
        assert_eq!(read, want);
    }

    #[test]
    fn fish_names_are_no_spot_titles() {
        assert!(NOT_SPOT_TITLE.is_match("Raw Striped Mullet"));
        assert_eq!(&RAW_FISH.captures("RawStriped Mullet").unwrap()[1], "Striped Mullet");
        assert!(RAW_FISH.captures("Rawhide").is_none());
        assert_eq!(&RAW_FISH.captures("B RawStriped Mullet").unwrap()[1], "Striped Mullet");
        assert!(!NOT_SPOT_TITLE.is_match("Windy Bay"));
        assert!(NOT_SPOT_TITLE.is_match("Qty You Have"));
        assert!(!NOT_SPOT_TITLE.is_match("Rawhide Rapids"));
    }
}
