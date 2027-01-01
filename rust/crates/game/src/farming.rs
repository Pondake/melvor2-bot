//! Farming, ported from `bot/game.py`: the sidebar badges (`badges`, `farm_ready`), `tend_farm` with its
//! tabs (`FARM_TABS`, `farm_tabs`), `_tend_plots` (harvest, compost, plant, water), the product picker
//! (`_plot_headers`, `_crop_tooltip`, `choose_crop`; real mouse only), the compost picker
//! (`choose_compost`; posted clicks work there), `_note_timers`, `_plot_price` and `buy_plot`.
//!
//! The white "Plant" on its bright green button is missed by page-wide OCR, so every look at the plots
//! adds `green_buttons` (`farm_lines`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::{Line, Ocr};
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::Game;
use crate::small::{Ink, sentence_amount, white_ink};
use crate::text::{find, similar};

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(GROWING_HEAD, r"^\S*[A-Za-z]\S*\s*");
re!(GROWING, r"^(\d{1,2}?)\s*[/1|l\s]\s*(\d{1,2})$");
re!(PLOT_LABEL, r"^[A-Za-z' ]{3,}$");
re!(LABEL_TAIL, r"\s*(?:Fertiliser|Compost|Clear)\b.*$");
re!(FARMING_LEVEL, r"Farming Level\s*([\dIlO]+)");
re!(TIP_NUMBER, r"^[\d,.Oo]+$");
re!(NON_DIGIT, r"\D");
re!(SEED_WORD, r"\bSeeds?\b");
// The plot's own "Waiting..." and "No Compost applied." show beside the tooltip, often cut ("Wait", "No Con").
re!(NOT_TITLE, r"Input|Output|Qty|Have|Seed|options|^Wait|^No C|Compost");
re!(COMPOST_SHORT, r"(?i)no compost selected|not enough");
re!(NOT_ENOUGH_ANY, r"(?i)not enough|no product");
re!(NOT_ENOUGH_SEED, r"(?i)not enough\s+seed|no product");
re!(TIMER_MINUTES, r"(\d+)\s*m\b");
re!(TIMER_HOURS, r"(\d+)\s*[hb]");
// The h after one digit read as 11 or 1 before the minutes: "411 21m 42s" is 4h 21m.
re!(TIMER_H_AS_ONES, r"^(\D{0,3}\d)(?:11|1)\s+(\d{1,2}\s*m)");
// The hour digit lost altogether ("h 10m 35" for 1h 10m): at least one hour, not 10 minutes.
re!(TIMER_BARE_H, r"^\W{0,2}h\s*(\d{1,2}\s*m)");
// OCR reads the 1 of "1h" as a letter ("lh 9m 10"): that timer counted as 9 minutes.
re!(TIMER_ONE_HOUR, r"(^|[^\w])[lI|!]\s*h");
re!(TIMER_SECONDS, r"^\D{0,3}(\d{1,2})\s*s$");
re!(TIMER_FULL, r"(?:(\d{1,2})\s*h\s*)?(\d{1,2})\s*m\s*(\d{1,2})\s*s");

/// The tabs of the Farming page, in the order they are visited.
pub const FARM_TABS: &[&str] = &["Allotments", "Herbs", "Trees", "Flowers", "Orchard", "Mill Farm", "Compost Bins"];

/// Product picker of a plot (reference px): "Select" sits this far right of the "Product:" label's left
/// edge; the icon grid opens below it, 4 wide.
pub const PICKER_SELECT_DX: f64 = 150.0;
/// First icon dx, dy from Select; column and row step.
pub const PICKER_GRID: (f64, f64, f64, f64) = (-84.0, 84.0, 92.0, 92.0);
/// Without a "Compost:" picker beside it (Flowers, Compost Bins) the "Product:" label sits this much further right in the
/// header, while the grid stays where it is.
const PICKER_NO_COMPOST_DX: f64 = 112.0;
/// Compost picker: Select sits this far right of the plot's "Product:" label.
pub const COMPOST_SELECT_DX: f64 = 379.0;
/// First tile dx from "Product:", dy; column and row step.
pub const COMPOST_GRID: (f64, f64, f64, f64) = (51.0, 166.0, 102.0, 102.0);

/// What the Farming page taught the last visit (the Python fields on `Game`).
#[derive(Debug, Clone, Default)]
pub struct FarmMemory {
    /// Tab -> gold price of the next plot for sale ("Purchase to Unlock").
    pub plot_prices: BTreeMap<String, i64>,
    /// Seconds until the first growing plot is done.
    pub next_ready: Option<f64>,
    /// Tab -> when its growing plots are done (Unix seconds), from the last visit. A timer OCR misses on
    /// one visit stays from the one before: a Mill Farm plot one minute from ripe went unread and waited
    /// half an hour.
    pub tab_timers: BTreeMap<String, Vec<f64>>,
    /// Products of plots that stood empty for want of seeds ("Oak Tree"), from the last visit.
    pub seedless_crops: BTreeSet<String>,
    /// Tabs whose plots lacked seeds on the last visit.
    pub seedless_tabs: BTreeSet<String>,
    /// Tab -> (growing, plots), from the tab row ("Herbs / Growing: 3 / 3").
    pub farm_tabs: BTreeMap<String, (u32, u32)>,
    /// The real mouse failed during the last visit (SetCursorPos refused): the caller backs off.
    pub real_failed: bool,
    /// Plot (its crop label and place) -> until when its crop picker is left closed: the last look found
    /// nothing with enough seeds. A Trees plot without any tree seeds opened it with the real mouse on
    /// every visit all night, waking the displays each time.
    pub crop_rest: BTreeMap<String, std::time::Instant>,
    /// Picker grids as the longest scan of each gave them, in grid order (`fill_grid`).
    pub grids: Vec<Vec<CropTip>>,
    /// Crop, its seeds and its pieces in the bank, from the save; empty when that could not be read.
    pub known_crops: Vec<(String, i64, i64)>,
    /// The Farming level, as the caller knows it.
    pub level: Option<u32>,
    /// Tab -> what its picker offered when nothing of it could be planted.
    pub barren: BTreeMap<String, Barren>,
    /// The products of a picker that had nothing to plant, from the plots tended just now.
    barren_scan: Vec<(String, i64)>,
}

/// What a tab without anything to plant offered: (crop, seeds it needs), and the Farming level at that look.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Barren {
    pub offers: Vec<(String, i64)>,
    pub level: Option<u32>,
}

impl Barren {
    /// Can something be planted by now? Seeds came in for a crop the picker offers, or a level may have unlocked another.
    /// `known`: (crop, seeds, pieces) in the bank.
    pub fn changed(&self, known: &[(String, i64, i64)], level: Option<u32>) -> bool {
        level != self.level
            || self.offers.iter().any(|(crop, need)| known.iter().any(|(k, seeds, _)| seeds >= need && similar(k, crop) >= 0.9))
    }
}

/// How long a plot's crop picker stays closed after it offered nothing plantable.
pub const CROP_REST: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// What one visit did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FarmDone {
    pub harvested: u32,
    pub planted: u32,
    pub no_seeds: u32,
    pub watered: u32,
    pub composted: u32,
    /// Crops plots were switched to by the product picker.
    pub switched: Vec<String>,
}

/// What the hover tooltip of a crop in the product picker says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CropTip {
    /// Not unlocked yet: "Farming Level N".
    Locked(u32),
    Crop {
        name: String,
        seed: String,
        need: Option<i64>,
        have: Option<i64>,
        /// The crop in the bank.
        stock: Option<i64>,
    },
}

/// A press-and-hold button: "Hold to Water", or just "Water" when the game's setting Disable Press and
/// Hold is on (then a click does it). The short form must match almost exactly: "Watered" is a plot label.
pub(crate) fn is_action_button(text: &str, label: &str) -> bool {
    // The info icon right of a plot's Water button reads as a scrap ("Water '", "Water L"): drop trailing
    // one-character words, or the first plot of a tab was never watered.
    let mut words: Vec<&str> = text.split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| w.chars().count() <= 1) {
        words.pop();
    }
    let joined = words.join(" ");
    let text = joined.as_str();
    if similar(text, &format!("Hold to {label}")) >= 0.8 {
        return true;
    }
    similar(text, label) >= 0.97 && text.chars().count() <= label.chars().count() + 1
}

/// "Growing: 3 / 3" under a farm tab. OCR mangles it ("Grovirg: 313", "Growing: O O", "Growttv O 1"):
/// the numbers after the word, with the slash read as 1, | or a space.
pub fn parse_growing(text: &str) -> Option<(u32, u32)> {
    let text = text.replace(['O', 'o'], "0");
    let tail = GROWING_HEAD.replace(&text, "");
    let m = GROWING.captures(tail.trim())?;
    let (a, b) = (m[1].parse::<u32>().ok()?, m[2].parse::<u32>().ok()?);
    (a <= b).then_some((a, b))
}

/// Seconds until a plot is ready, from its timer ("1h 22m 22s"). OCR reads it loosely ("h0h 21m 5"):
/// minutes are the anchor, hours and seconds optional. The last minute shows seconds only ("42s"):
/// missing that left ripe potatoes for 30 minutes.
pub fn timer_seconds(text: &str) -> Option<f64> {
    if text.contains("Level") {
        return None;
    }
    let fixed = TIMER_ONE_HOUR.replace_all(text.trim(), "${1}1h");
    let fixed = TIMER_H_AS_ONES.replace(&fixed, "${1}h ${2}").into_owned();
    let fixed = TIMER_BARE_H.replace(&fixed, "1h ${1}").into_owned();
    let text = fixed.as_str();
    let secs = if let Some(m) = TIMER_MINUTES.captures(text) {
        let start = m.get(0).unwrap().start();
        let hours = TIMER_HOURS.captures(&text[..start]).and_then(|h| h[1].parse::<f64>().ok()).unwrap_or(0.0);
        hours * 3600.0 + m[1].parse::<f64>().ok()? * 60.0 + 30.0
    } else {
        TIMER_SECONDS.captures(text.trim())?[1].parse::<f64>().ok()? + 5.0
    };
    (0.0 < secs && secs < 48.0 * 3600.0).then_some(secs)
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// A timer read without its hours ("13m" for "10h 13m"): the time left by the timer of the last visit (`old`, Unix seconds)
/// that is whole hours longer. None when the read stands. Such a read called the bot to the farm for nothing twice an hour.
fn restore_hours(secs: f64, old: &[f64], now: f64) -> Option<f64> {
    const SLACK: f64 = 75.0; // reads without seconds, and the time between two looks
    let left: Vec<f64> = old.iter().map(|at| at - now).collect();
    if secs >= 3600.0 || left.iter().any(|l| (l - secs).abs() <= SLACK) {
        return None;
    }
    let off = |l: &f64| ((l - secs) / 3600.0 - ((l - secs) / 3600.0).round()).abs() * 3600.0;
    left.into_iter().filter(|l| l - secs > 1800.0 && off(l) <= SLACK).min_by(|a, b| off(a).total_cmp(&off(b)))
}

/// Did a plot of this tab get ripe while the bot looked at it? Its harvest pass came seconds too early and its timer is
/// gone: forgotten, with the sidebar badge muted, two herb plots waited for the next plot's timer.
fn ripened_meanwhile(before: &[f64], read_secs: &[f64], now: f64) -> bool {
    before.iter().any(|at| (at - now).abs() <= 20.0 && !read_secs.iter().any(|s| (now + s - at).abs() < 60.0))
}

/// (remembered ready times still ahead and not read again now, ready times read now), all in Unix seconds.
/// A remembered time counts as read again when a timer read now lands within 3 minutes of it; a time that has
/// passed is dropped (the plot was harvested, or this visit found it ripe). Only as many are kept as timers
/// went missing (fewer read than last time), the soonest first: a misread ("411 21m" for 4h 21m) is replaced by
/// the next good read instead of living on and calling the bot back for nothing.
pub fn keep_unread_timers(before: &[f64], read_secs: &[f64], now: f64) -> (Vec<f64>, Vec<f64>) {
    let read: Vec<f64> = read_secs.iter().map(|s| now + s).collect();
    let missing = before.iter().filter(|at| **at > now + 20.0).count().saturating_sub(read.len());
    let mut kept: Vec<f64> =
        before.iter().copied().filter(|at| *at > now + 20.0 && !read.iter().any(|r| (r - at).abs() < 180.0)).collect();
    kept.sort_by(f64::total_cmp);
    kept.truncate(missing);
    (kept, read)
}

/// The timer of a clean crop ("11h 54m 42s", "9m 3s"): the full form, most reads agreeing. Seconds until
/// ready, with a few seconds added (the game rounds down).
pub fn best_timer(reads: &[String]) -> Option<f64> {
    let mut votes: Vec<(f64, usize)> = Vec::new();
    for text in reads {
        let Some(m) = TIMER_FULL.captures(text) else { continue };
        let hours = m.get(1).map_or(0.0, |h| h.as_str().parse::<f64>().unwrap_or(0.0));
        let secs = hours * 3600.0 + m[2].parse::<f64>().ok()? * 60.0 + m[3].parse::<f64>().ok()? + 5.0;
        if !(0.0 < secs && secs < 48.0 * 3600.0) {
            continue;
        }
        match votes.iter_mut().find(|(v, _)| *v == secs) {
            Some(v) => v.1 += 1,
            None => votes.push((secs, 1)),
        }
    }
    votes.iter().max_by_key(|(_, n)| *n).map(|(v, _)| *v)
}

/// ("Product:" line, chosen product) for every plot on screen; product "" when none is chosen.
/// `p` is `px` of 30, 12, 20, 60 and 390.
fn plot_headers_at(lines: &[Line], p: [i32; 5]) -> Vec<(Line, String)> {
    let [p30, p12, p20, p60, p390] = p;
    let mut heads: Vec<&Line> = lines.iter().filter(|ln| ln.text.starts_with("Product")).collect();
    heads.sort_by_key(|ln| ln.x);
    let mut out: Vec<(Line, String)> = Vec::new();
    for head in heads {
        if out.iter().any(|(o, _)| (head.x - o.x).abs() < p30 && (head.cy() - o.cy()).abs() < p12) {
            continue; // the same label from another OCR pass
        }
        let label = lines
            .iter()
            .find(|ln| {
                let t = ln.text.trim();
                p20 < ln.cy() - head.cy()
                    && ln.cy() - head.cy() < p60
                    && head.x <= ln.cx()
                    && ln.cx() <= head.x + p390
                    && PLOT_LABEL.is_match(t)
                    && t != "Clear"
            })
            .map_or("", |ln| ln.text.trim());
        out.push((head.clone(), LABEL_TAIL.replace(label, "").trim().to_string()));
    }
    out
}

/// The product for a bin that cannot go on with `current`: its place in the picker and its name. The first two are Compost
/// and Super Compost; a plot's label loses the word Compost ("Super", or nothing).
fn other_bin_product(current: &str) -> (usize, &'static str) {
    if current.to_lowercase().starts_with("super") { (0, "Compost") } else { (1, "Super Compost") }
}

/// The white "/ need" of a cost text in the box; anything coloured in front (a coin, the amount owned)
/// is skipped. Python: `white_need` (`have_need(box)[1]`).
fn white_need(ocr: &Ocr, img: &RgbImage, x: i32, y: i32, w: i32, h: i32) -> Option<i64> {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let (x0, y0, x1, y1) = (x.max(0), y.max(0), (x + w).min(iw), (y + h).min(ih));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    // The last column with coloured pixels: the white text starts after it.
    let coloured = (x0..x1)
        .filter(|&xx| {
            (y0..y1).any(|yy| {
                let p = img.get_pixel(xx as u32, yy as u32);
                let (lo, hi) = (p[0].min(p[1]).min(p[2]) as i32, p[0].max(p[1]).max(p[2]) as i32);
                hi > 120 && hi - lo > 70
            })
        })
        .max()?;
    let white = Ink::from_crop(img, coloured + 1, y0, x1 - coloured - 1, y1 - y0, white_ink)?;
    let used = white.used_columns(0.5);
    // The first white glyph after the coloured part is the slash.
    let start = used.windows(2).find(|p| p[1] - p[0] > 1)?[1];
    sentence_amount(ocr, &white.columns(start, white.w))
}

/// A picker's tooltip with what the save knows: name, seeds and stock. A title read as "ant" or "No Compost applied" is
/// the one crop with that many seeds (Corn, 153): with its stock unread it counted as 0 and won every time. None: seeds
/// enough, but no such crop.
pub fn known_tip(tip: CropTip, known: &[(String, i64, i64)]) -> Option<CropTip> {
    let CropTip::Crop { name, seed, need, have, stock } = tip else { return Some(tip) };
    if known.is_empty() {
        return Some(CropTip::Crop { name, seed, need, have, stock });
    }
    let by_name = known
        .iter()
        .map(|k| (similar(&k.0, &name), k))
        .filter(|(score, _)| *score >= 0.85)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, k)| k);
    // "Garlic None/1963 seeds": the count can land in the first column. Small counts say too little.
    let count = have.or(need).filter(|n| *n > 5);
    let by_count = || {
        let mut hits = known.iter().filter(|k| Some(k.1) == count);
        hits.next().filter(|_| hits.next().is_none())
    };
    match by_name.or_else(by_count) {
        Some((crop, seeds, pieces)) => Some(CropTip::Crop {
            name: crop.clone(),
            seed,
            need: need.filter(|n| *n <= 5).or(Some(3)),
            have: Some(*seeds),
            stock: Some(*pieces),
        }),
        None if matches!((need, have), (Some(n), Some(h)) if h >= n) => None,
        None => Some(CropTip::Crop { name, seed, need, have, stock }),
    }
}

/// A crop scan by place in the grid, with the places it missed filled in from the longest scan seen of the same grid (the
/// same first crop): with a scan that stops early Potato (95,380 in the bank) was the only crop to choose from.
pub fn fill_grid(scan: Vec<(usize, CropTip)>, grids: &mut Vec<Vec<CropTip>>) -> Vec<(usize, CropTip)> {
    let name = |t: &CropTip| match t {
        CropTip::Crop { name, .. } => name.clone(),
        CropTip::Locked(_) => String::new(),
    };
    let Some(first) = scan.iter().find(|(i, _)| *i == 0).map(|(_, t)| name(t)) else { return scan };
    let known = grids.iter().position(|g| g.first().is_some_and(|t| similar(&name(t), &first) >= 0.9));
    let whole = scan.iter().enumerate().all(|(n, (i, _))| n == *i);
    if whole && known.is_none_or(|k| grids[k].len() <= scan.len()) {
        let grid: Vec<CropTip> = scan.iter().map(|(_, t)| t.clone()).collect();
        match known {
            Some(k) => grids[k] = grid,
            None => grids.push(grid),
        }
        return scan;
    }
    let mut out = scan;
    if let Some(k) = known {
        for (i, tip) in grids[k].iter().enumerate() {
            if !out.iter().any(|(at, _)| *at == i) {
                out.push((i, tip.clone()));
            }
        }
        out.sort_by_key(|(i, _)| *i);
    }
    out
}

/// The crop with the smallest stock among those with enough seeds, and where its icon sits. A crop not
/// in the bank (stock unread) counts as stock 0; of equal stocks the first wins (Python's `min`).
///
/// Crops with seeds for `LASTING_PLANTINGS` go first: changing a crop needs the real mouse, so a crop that runs out while
/// the PC is locked leaves its plots empty (Sourweed, 38 seeds over Penril's 85: four empty herb plots for a night).
pub fn pick_crop(crops: &[(CropTip, (f64, f64))]) -> Option<(String, (f64, f64))> {
    let mut best: Option<(&str, (bool, i64), (f64, f64))> = None;
    for (tip, at) in crops {
        let CropTip::Crop { name, need: Some(need), have: Some(have), stock, .. } = tip else { continue };
        if *need == 0 || have < need {
            continue;
        }
        let rank = (have / need < LASTING_PLANTINGS, stock.unwrap_or(0));
        if best.is_none_or(|(_, b, _)| rank < b) {
            best = Some((name, rank, *at));
        }
    }
    best.map(|(name, _, at)| (name.to_string(), at))
}

/// Plantings a crop's seeds should last: four plots for about a day.
const LASTING_PLANTINGS: i64 = 24;

impl<S: FrameSource> Game<S> {
    /// Which sidebar rows show the red dot (something wants attention)? None: row not visible.
    /// Reads the screen only, no clicks: cheap enough to look twice a minute.
    pub fn badges(&mut self, skills: &[&str]) -> Result<BTreeMap<String, Option<bool>>> {
        let s = self.ocr_scale(1.5)?;
        let (p22, p12) = (self.px(22.0)?, self.px(12.0)?);
        let img = self.snap()?;
        let (w, h) = (img.width() as f64, img.height() as f64);
        let region = (0, (h * 0.06) as i32, (w * 0.13) as i32, (h * 0.92) as i32);
        let lines = self.ocr.read(&img, Some(region), s)?;
        let mut out = BTreeMap::new();
        for skill in skills {
            let word = Regex::new(&format!(r"\b{}\b", regex::escape(skill)))?;
            let Some(row) = lines.iter().find(|ln| word.is_match(&ln.text)) else {
                out.insert(skill.to_string(), None);
                continue;
            };
            let (y0, y1) = ((row.cy() - p22).max(0), (row.cy() + p22).min(img.height() as i32));
            let (x0, x1) = ((row.x + row.w).max(0), ((w * 0.14) as i32).min(img.width() as i32));
            let mut red = 0;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = img.get_pixel(xx as u32, yy as u32);
                    red += (p[0] > 190 && p[1] < 110 && p[2] < 120) as i32;
                }
            }
            out.insert(skill.to_string(), Some(x0 < x1 && y0 < y1 && red >= p12));
        }
        Ok(out)
    }

    /// Does the sidebar show the red dot at Farming (something to harvest or plant)?
    pub fn farm_ready(&mut self) -> Result<Option<bool>> {
        Ok(self.badges(&["Farming"])?.remove("Farming").flatten())
    }

    /// The tab row: how many plots grow per tab ("Herbs / Growing: 3 / 3"), kept in `farm.farm_tabs`.
    pub fn read_farm_tabs(&mut self) -> Result<BTreeMap<String, (u32, u32)>> {
        let row = self.read_union(0.08, 0.04, 0.85, 0.24)?;
        let (p35, p80) = (self.px(35.0)?, self.px(80.0)?);
        let mut tabs = BTreeMap::new();
        for tab in FARM_TABS {
            let Some(head) = find(&row, tab, 0.85) else { continue };
            let below = row.iter().find(|ln| {
                0 < ln.cy() - head.cy() && ln.cy() - head.cy() < p35 && (ln.x - head.x).abs() < p80 && ln.text.starts_with("Gr")
            });
            if let Some(counts) = below.and_then(|ln| parse_growing(&ln.text)) {
                tabs.insert(tab.to_string(), counts);
            }
        }
        self.farm.farm_tabs = tabs.clone();
        Ok(tabs)
    }

    /// ("Product:" line, chosen product) for every plot on screen; product "" when none is chosen.
    pub fn plot_headers(&mut self, lines: &[Line]) -> Result<Vec<(Line, String)>> {
        let p = [self.px(30.0)?, self.px(12.0)?, self.px(20.0)?, self.px(60.0)?, self.px(390.0)?];
        Ok(plot_headers_at(lines, p))
    }

    /// The Farming page, read thoroughly, green buttons included (see `green_buttons`).
    pub fn farm_lines(&mut self) -> Result<Vec<Line>> {
        let mut lines = self.read_union(0.10, 0.10, 0.95, 0.95)?;
        lines.extend(self.green_buttons(0.10, 0.10, 0.95, 0.95)?);
        Ok(lines)
    }

    /// The time left of every growing plot, read from a crop above its "Automations" button.
    ///
    /// The timer sits over the artwork, inside a spinner: page-wide OCR reads it as "hlh54m4" (the hours
    /// lost, so it looked like 54 minutes instead of 11h 54m). A crop in light text only reads clean.
    /// Plots whose timer does not read are left out.
    pub fn plot_timers(&mut self, lines: &[Line]) -> Result<Vec<f64>> {
        let (p164, p92, p29, p30) = (self.px(164.0)?, self.px(92.0)?, self.px(29.0)?, self.px(30.0)?);
        let mut anchors: Vec<&Line> = lines.iter().filter(|ln| similar(ln.text.trim(), "Automations") >= 0.85).collect();
        anchors.sort_by_key(|ln| (ln.x, ln.y));
        let mut seen: Vec<(i32, i32)> = Vec::new();
        let img = self.frame()?;
        let mut out = Vec::new();
        for a in anchors {
            if seen.iter().any(|(x, y)| (a.x - x).abs() < p30 && (a.y - y).abs() < p30) {
                continue; // the same button from another OCR pass
            }
            seen.push((a.x, a.y));
            let cx = a.x + a.w / 2 + p164;
            let reads = self.white_text_reads(&img, cx - p92, a.y - p92, 2 * p92, p92 - p29)?;
            if let Some(secs) = best_timer(&reads) {
                out.push(secs);
            }
        }
        Ok(out)
    }

    /// Growing plots show their time left ("1h 22m 22s"): keep the shortest in `farm.next_ready`.
    /// Only with the farm tab row on screen: the Ranching page has maintenance timers too ("19m 41s").
    /// Returns what was read, for the log: "clean 1h 5m" per plot, or the loose lines it fell back on.
    pub fn note_timers(&mut self, tab: &str) -> Result<String> {
        if self.read_farm_tabs()?.is_empty() {
            return Ok(String::new());
        }
        let lines = self.read_union(0.10, 0.10, 0.95, 0.95)?;
        let mut found = self.plot_timers(&lines)?;
        let mut seen: Vec<String> = found.iter().map(|s| format!("{}m", (s / 60.0).floor())).collect();
        let clean = !found.is_empty();
        if found.is_empty() {
            // No clean read: the loose line reads (minutes are the anchor) are better than nothing.
            let width = self.frame()?.width().max(1) as f64;
            let loose: Vec<(&Line, f64)> = lines.iter().filter_map(|ln| timer_seconds(&ln.text).map(|s| (ln, s))).collect();
            for (ln, secs) in &loose {
                let x = ln.cx() as f64 / width;
                // "17s" at x 0.32 beside "4h 58m 17s" at x 0.31: the tail of a longer timer, read on its own. It
                // called the bot back within a minute for nothing.
                let fragment = !ln.text.contains('m')
                    && loose.iter().any(|(o, _)| o.text.contains('m') && (o.cx() as f64 / width - x).abs() < 0.04);
                if fragment {
                    continue;
                }
                found.push(*secs);
                seen.push(format!("{:?} at x {:.2}", ln.text.trim(), x));
            }
        }
        let now = unix_now();
        for secs in &mut found {
            if let Some(full) = restore_hours(*secs, self.farm.tab_timers.get(tab).map_or(&[][..], |v| v), now) {
                seen.push(format!("{}m is {}m without its hours", (*secs / 60.0).floor(), (full / 60.0).floor()));
                *secs = full;
            }
        }
        if ripened_meanwhile(self.farm.tab_timers.get(tab).map_or(&[][..], |v| v), &found, now) {
            seen.push("one got ripe just now".into());
            self.farm.next_ready = Some(0.0);
        }
        let (kept, read) = keep_unread_timers(self.farm.tab_timers.get(tab).map_or(&[][..], |v| v), &found, now);
        for at in &kept {
            seen.push(format!("kept {}m (not read now)", ((at - now) / 60.0).floor()));
        }
        self.farm.tab_timers.insert(tab.to_string(), read.iter().chain(kept.iter()).copied().collect());
        for secs in found.into_iter().chain(kept.iter().map(|at| at - now)) {
            if self.farm.next_ready.is_none_or(|n| secs < n) {
                self.farm.next_ready = Some(secs);
            }
        }
        if seen.is_empty() {
            return Ok(String::new());
        }
        Ok(format!("{} {}", if clean { "clean" } else { "loose" }, seen.join(", ")))
    }

    /// Farming page: gold price of the cheapest plot that can be bought ("Purchase to Unlock"), if any. Several can be for
    /// sale at once (Trees: 400,000, 1,500,000 and 6,500,000); the first line read gave another of them at every visit.
    pub fn plot_price(&mut self) -> Result<Option<i64>> {
        let lines = self.read_union(0.10, 0.10, 0.95, 0.95)?;
        // The price sits one line under it: coin, the gold owned in colour, then "/ 40,000" in white.
        let (p26, p60, p25, p45) = (self.px(26.0)?, self.px(60.0)?, self.px(25.0)?, self.px(45.0)?);
        let img = self.frame()?;
        let price = |buy: &Line| {
            let (x0, y0) = ((buy.x - p25).max(0), buy.cy() + p26);
            white_need(&self.ocr, &img, x0, y0, buy.x + buy.w + p45 - x0, p60 - p26).filter(|p| *p >= 1000)
        };
        Ok(lines.iter().filter(|ln| similar(ln.text.trim(), "Purchase to Unlock") >= 0.8).filter_map(price).min())
    }

    /// Read the tooltip of the picker icon under the real mouse at x, y (frame pixels).
    ///
    /// It opens right of and below the pointer. Where the window's right edge leaves no room it sits against that edge,
    /// above the pointer: the scan ended after one icon on the fifth plot of a row and after two on the fourth.
    pub fn crop_tooltip(&mut self, x: f64, y: f64) -> Result<Option<CropTip>> {
        let (w, h) = self.win.size()?;
        let (w, h) = (w as f64, h as f64);
        let (p50, p70, p600, p340) = (self.px(50.0)? as f64, self.px(70.0)? as f64, self.px(600.0)? as f64, self.px(340.0)? as f64);
        let lines = self.read_union((x - p50).max(0.0) / w, (y - p70).max(0.0) / h, (x + p600).min(w) / w, (y + p340).min(h) / h)?;
        let tip = self.tip_in(&lines)?;
        let (width, below) = (self.px(530.0)? as f64, self.px(30.0)? as f64);
        if tip.is_some() || x + width < w {
            return Ok(tip);
        }
        let lines = self.read_union((w - width).max(0.0) / w, (y - p340).max(0.0) / h, 1.0, (y + below).min(h) / h)?;
        self.tip_in(&lines)
    }

    /// The crop tooltip among these lines.
    fn tip_in(&mut self, lines: &[Line]) -> Result<Option<CropTip>> {
        let (p12, p110) = (self.px(12.0)?, self.px(110.0)?);
        if let Some(level) = lines.iter().find(|ln| ln.text.contains("Farming Level")).map(|ln| FARMING_LEVEL.captures(&ln.text)) {
            // Python: a "Farming Level" line without a readable number raised; here it counts as not read.
            let Some(level) = level.and_then(|m| m[1].replace(['I', 'l'], "1").replace('O', "0").parse().ok()) else {
                return Ok(None);
            };
            return Ok(Some(CropTip::Locked(level)));
        }
        let numbers = |row: &Line| -> Vec<i64> {
            let mut cells: Vec<&Line> = lines
                .iter()
                .filter(|ln| (ln.cy() - row.cy()).abs() < p12 && ln.x > row.x + row.w && TIP_NUMBER.is_match(ln.text.trim()))
                .collect();
            cells.sort_by_key(|ln| ln.x);
            cells.iter().map(|c| NON_DIGIT.replace_all(&c.text.replace(['O', 'o'], "0"), "").parse().unwrap_or(0)).collect()
        };
        let seed = lines.iter().find(|ln| SEED_WORD.is_match(&ln.text) && !ln.text.contains("Have"));
        let heads: Vec<&Line> =
            lines.iter().filter(|ln| PLOT_LABEL.is_match(ln.text.trim()) && !NOT_TITLE.is_match(&ln.text)).collect();
        let Some(seed) = seed else { return Ok(None) };
        // The title sits right above "Input"; the plot's own label ("Potato Fertiliser") is higher up.
        let Some(title) = heads.iter().filter(|ln| seed.cy() - p110 < ln.cy() && ln.cy() < seed.cy()).min_by_key(|ln| ln.cy())
        else {
            return Ok(None);
        };
        let name = title.text.trim().to_string();
        let out_row = heads.iter().find(|ln| ln.cy() > seed.cy() && similar(ln.text.trim(), &name) >= 0.85);
        let need_have = numbers(seed);
        let stock = out_row.map(|r| numbers(r)).unwrap_or_default();
        Ok(Some(CropTip::Crop {
            name,
            seed: seed.text.trim().to_string(),
            need: need_have.first().copied(),
            have: (need_have.len() > 1).then(|| need_have[need_have.len() - 1]),
            stock: (stock.len() > 1).then(|| stock[stock.len() - 1]),
        }))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Harvest, replant and water on every tab of the Farming page; plots without seeds are skipped.
    ///
    /// Each tab has its own plots and its own next plot for sale; the prices end up in
    /// `farm.plot_prices`. Plots keep their chosen product, so replanting is the plot's own "Plant"
    /// button. `real_mouse`: the caller allows the real mouse now (it backs off after a refusal);
    /// `real_allowed` decides on top of it.
    pub fn tend_farm(&mut self, real_mouse: bool) -> Result<FarmDone> {
        let mut done = FarmDone::default();
        self.farm.plot_prices.clear();
        self.farm.next_ready = None;
        self.farm.real_failed = false;
        if !self.open_skill("Farming")? {
            return Ok(done);
        }
        self.farm.seedless_crops.clear();
        self.read_farm_tabs()?;
        for (n, tab) in FARM_TABS.iter().enumerate() {
            // The tab row sits at 0.07-0.09 of the height at UI scale 0.68: a band from 0.08 found no tab
            // at all, so only the tab the page opened on was tended (ripe herbs waited for hours).
            let row = self.read_union(0.08, 0.04, 0.85, 0.24)?;
            match find(&row, tab, 0.85).cloned() {
                Some(head) => self.click(&head, &format!("farming tab {tab}"), 0.6, false)?,
                None if n > 0 => continue, // no such tab (yet); the first one is what the page opens on
                None => {}
            }
            let skipped_before = done.no_seeds;
            self.farm.barren_scan.clear();
            self.tend_plots(&mut done, real_mouse)?;
            let offers = std::mem::take(&mut self.farm.barren_scan);
            if !offers.is_empty() {
                self.farm.barren.insert(tab.to_string(), Barren { offers, level: self.farm.level });
            }
            if done.no_seeds > skipped_before {
                self.farm.seedless_tabs.insert(tab.to_string()); // plots here stood empty for want of seeds
            } else {
                self.farm.seedless_tabs.remove(*tab);
            }
            let timers = self.note_timers(tab)?;
            if !timers.is_empty() {
                info!("farming: timers on {tab}: {timers}");
            }
            if let Some(price) = self.plot_price()? {
                self.farm.plot_prices.insert(tab.to_string(), price);
            }
        }
        let prices: String =
            self.farm.plot_prices.iter().map(|(tab, price)| format!("; next plot in {tab} costs {price} GP")).collect();
        info!(
            "farming: {} harvested, {} planted, {} watered, {} skipped (no seeds){prices}",
            done.harvested, done.planted, done.watered, done.no_seeds
        );
        Ok(done)
    }

    fn plant_buttons(lines: &[Line]) -> Vec<Line> {
        lines
            .iter()
            .filter(|ln| similar(ln.text.trim(), "Plant") >= 0.85 || similar(ln.text.trim(), "Begin Compost") >= 0.85)
            .cloned()
            .collect()
    }

    /// One Farming tab: harvest, plant and water what is on screen, counting into `done`.
    pub fn tend_plots(&mut self, done: &mut FarmDone, real_mouse: bool) -> Result<()> {
        // One page-wide OCR pass drops lines at random (it missed the "Plant" button for hours), so
        // every look at the plots is a merged read.
        for _ in 0..8 {
            // one harvest per pass; positions change after each click
            let lines = self.farm_lines()?;
            let Some(btn) = find(&lines, "Harvest", 0.8).or_else(|| find(&lines, "Collect", 0.85)).cloned() else { break };
            self.click(&btn, "harvest plot", 0.9, true)?;
            done.harvested += 1;
            if self.dry_run {
                break;
            }
        }
        let (p110, p200, p390, p150, p120, p45) =
            (self.px(110.0)?, self.px(200.0)?, self.px(390.0)?, self.px(150.0)?, self.px(120.0)?, self.px(45.0)?);
        // "Not enough Seeds" sits in the same box as the button; "Not enough Compost" is about the optional
        // compost and does not stop planting. A compost bin needs its input ("Not enough ...") and a
        // product ("No Product selected.").
        let blocked = |btn: &Line, lines: &[Line]| -> bool {
            let pattern = if similar(btn.text.trim(), "Begin Compost") >= 0.85 { &*NOT_ENOUGH_ANY } else { &*NOT_ENOUGH_SEED };
            lines.iter().any(|ln| (ln.cy() - btn.cy()).abs() < p110 && (ln.cx() - btn.cx()).abs() < p200 && pattern.is_match(&ln.text))
        };
        let under = |hd: &Line, btn: &Line| hd.x <= btn.cx() && btn.cx() <= hd.x + p390 && hd.cy() < btn.cy();
        let mut skipped = 0;
        let mut picked: BTreeSet<(i32, i32)> = BTreeSet::new(); // plots whose crop was chosen this visit
        let mut composted: BTreeSet<(i32, i32)> = BTreeSet::new(); // Apply Compost buttons pressed
        let mut compost_tried: BTreeSet<(i32, i32)> = BTreeSet::new(); // plots where a compost was looked for
        for _ in 0..8 {
            // one plot per pass: planting redraws the plot
            let mut lines = self.farm_lines()?;
            let mut plants = Self::plant_buttons(&lines);
            if real_mouse && !self.farm.real_failed && self.real_allowed() {
                // Before planting an empty plot, let the stock decide its crop (real mouse only).
                for (head, current) in self.plot_headers(&lines)? {
                    if picked.contains(&(head.x, head.cy())) {
                        continue;
                    }
                    let rest_key = format!("{current}@{}", head.x);
                    if self.farm.crop_rest.get(&rest_key).is_some_and(|until| std::time::Instant::now() < *until) {
                        continue;
                    }
                    if let Some(btn) = plants.iter().find(|btn| under(&head, btn)) {
                        picked.insert((head.x, head.cy()));
                        let bin = similar(btn.text.trim(), "Begin Compost") >= 0.85;
                        if bin && !blocked(btn, &lines) {
                            continue; // the bin can start with the product it has
                        }
                        let chosen =
                            if bin { self.choose_bin_product(&head, &current, &lines) } else { self.choose_crop(&head, &current, &lines) };
                        match chosen {
                            Ok(Some(crop)) if crop != current => done.switched.push(crop),
                            Ok(Some(_)) => {}
                            Ok(None) => {
                                info!("crops: nothing to plant on the {current} plot - its picker stays closed for 6 h");
                                self.farm.crop_rest.insert(rest_key, std::time::Instant::now() + CROP_REST);
                            }
                            Err(e) if e.is::<crate::UserActive>() => return Err(e),
                            Err(e) => {
                                // The real mouse can fail (screen just locked): plant what the plot has.
                                warn!("crops: real mouse failed ({e:#}) - planting what the plot has");
                                self.farm.real_failed = true;
                                break; // the other plots would fail the same way
                            }
                        }
                        lines = self.farm_lines()?;
                        plants = Self::plant_buttons(&lines);
                    }
                }
            }
            let todo: Vec<Line> = plants.iter().filter(|btn| !blocked(btn, &lines)).cloned().collect();
            skipped = plants.len() - todo.len();
            let headers = self.plot_headers(&lines)?;
            for btn in plants.iter().filter(|btn| blocked(btn, &lines)) {
                // What those plots wait for: a tree plot's seeds come from cutting that tree.
                if let Some((_, label)) = headers.iter().find(|(hd, _)| under(hd, btn))
                    && !label.is_empty()
                {
                    self.farm.seedless_crops.insert(label.clone());
                }
            }
            let Some(btn) = todo.first().cloned() else { break };
            // Compost chosen for the plot (Fertiliser: +30% crop) is applied first; "Apply Compost" sits
            // above the Plant button. Without a compost chosen or in the bank it says so.
            let apply = lines
                .iter()
                .find(|ln| {
                    similar(ln.text.trim(), "Apply Compost") >= 0.85
                        && (ln.cx() - btn.cx()).abs() < p150
                        && 0 < btn.cy() - ln.cy()
                        && btn.cy() - ln.cy() < p120
                })
                .cloned();
            if let Some(apply) = apply {
                let key = (apply.cx(), apply.cy());
                let short = lines.iter().any(|ln| {
                    (ln.cy() - apply.cy()).abs() < p45 && (ln.cx() - apply.cx()).abs() < p200 && COMPOST_SHORT.is_match(&ln.text)
                });
                if !composted.contains(&key) && !compost_tried.contains(&key) && short {
                    // No compost chosen, or the chosen one ran out: pick one the bank has.
                    compost_tried.insert(key);
                    if let Some((head, _)) = headers.iter().find(|(hd, _)| under(hd, &btn))
                        && self.choose_compost(head)?.is_some()
                    {
                        continue;
                    }
                }
                if !composted.contains(&key) && !short {
                    composted.insert(key);
                    self.click(&apply, "apply compost", 0.9, true)?;
                    done.composted += 1;
                    sleep(Duration::from_millis(800));
                    continue; // the plot redraws: look again before planting
                }
            }
            self.click(&btn, "plant plot", 0.9, true)?;
            done.planted += 1;
            if self.dry_run {
                break;
            }
            sleep(Duration::from_secs(1));
        }
        done.no_seeds += skipped as u32;
        // A dry plot shows "pls water me" and a "Hold to Water" button: hold it until it is watered.
        for _ in 0..8 {
            let Some(btn) = self.farm_lines()?.into_iter().find(|ln| is_action_button(&ln.text, "Water")) else { break };
            self.hold(&btn, "water plot", 2.5, true)?;
            done.watered += 1;
            if self.dry_run {
                break;
            }
        }
        Ok(())
    }

    /// Where the first icon of the product picker sits under the plot header `head`, and the column and row step.
    ///
    /// Counted from the label alone, the scan of the Flowers tab began at the second icon: Sunflower (6 seeds) was never
    /// seen and the flower plot stood empty as "nothing to plant".
    /// A compost bin short of ingredients gets the other product. Its picker shows no seeds, so `choose_crop` never knew
    /// it: three bins stood on Super Compost for days with no Compost to make it from and 16,540 Onions for Compost.
    fn choose_bin_product(&mut self, head: &Line, current: &str, lines: &[Line]) -> Result<Option<String>> {
        let (place, name) = other_bin_product(current);
        let (x0, y0, step_x, _) = self.picker_grid(head, lines)?;
        let select = (head.x + self.px(PICKER_SELECT_DX)?) as f64;
        let mut m = self.win.real_mouse()?;
        m.click(select, head.cy() as f64, Duration::from_millis(800))?;
        m.click(x0 + place as f64 * step_x, y0, Duration::from_millis(800))?;
        drop(m);
        info!("compost bin: not enough ingredients for {current} - trying {name}");
        // At most one change per product in this time: with neither possible the bin would go back and forth.
        self.farm.crop_rest.insert(format!("{current}@{}", head.x), std::time::Instant::now() + CROP_REST);
        Ok(Some(name.to_string()))
    }

    fn picker_grid(&mut self, head: &Line, lines: &[Line]) -> Result<(f64, f64, f64, f64)> {
        let (p12, p330) = (self.px(12.0)?, self.px(330.0)?);
        let compost = lines.iter().any(|ln| {
            ln.text.contains("Compost") && (ln.cy() - head.cy()).abs() < p12 && head.x <= ln.x + ln.w && ln.x < head.x + p330
        });
        let shift = if compost { 0 } else { self.px(PICKER_NO_COMPOST_DX)? };
        let x = head.x + self.px(PICKER_SELECT_DX)? + self.px(PICKER_GRID.0)? - shift;
        let y = head.cy() + self.px(PICKER_GRID.1)?;
        Ok((x as f64, y as f64, self.px(PICKER_GRID.2)? as f64, self.px(PICKER_GRID.3)? as f64))
    }

    /// Real mouse: open the plot's product picker, read every unlocked crop and pick the one with the
    /// smallest stock among those with enough seeds. Returns the crop now chosen, or None.
    ///
    /// The product picker ignores background input (a posted click selects nothing, a posted hover shows
    /// no tooltip). The crops keep a stockpile each: the plot moves on to the next crop whenever that one
    /// can be planted, and stays on what it has when nothing else can.
    pub fn choose_crop(&mut self, head: &Line, current: &str, lines: &[Line]) -> Result<Option<String>> {
        let (sx, sy) = ((head.x + self.px(PICKER_SELECT_DX)?) as f64, head.cy() as f64);
        let (x0, y0, step_x, step_y) = self.picker_grid(head, lines)?;
        // (place in the grid, tooltip)
        let mut crops: Vec<(usize, CropTip)> = Vec::new();
        let mut m = self.win.real_mouse()?;
        // A lost click leaves the picker closed, and the hover then reads the plot's own "Plant" and "Not enough Seeds":
        // the plot was taken for one without any seeds and left alone for 6 hours.
        let mut open = false;
        for _ in 0..2 {
            m.click(sx, sy, Duration::from_millis(800))?;
            let (x, y) = (x0, y0);
            m.hover(x, y, Duration::from_millis(600))?;
            open = match self.crop_tooltip(x, y)? {
                Some(CropTip::Locked(_)) => true,
                Some(CropTip::Crop { need, have, .. }) => need.is_some() || have.is_some(),
                None => false,
            };
            if open {
                break;
            }
        }
        if !open {
            // Also what a tree plot without any seed looks like: every visit tried it again with the real mouse.
            info!("crops: the picker did not open or shows nothing to plant - tried again in an hour");
            self.keep_picture("picker_not_open.png"); // the pointer is on the first icon: its tooltip, if there is one
            self.farm.crop_rest.insert(format!("{current}@{}", head.x), std::time::Instant::now() + Duration::from_secs(3600));
            return Ok(Some(current.to_string()));
        }
        // One icon without a tooltip is a missed read, two in a row are the end of the grid.
        let mut missed = 0;
        'grid: for row in 0..3 {
            // three rows show without scrolling; crops unlock in this order
            for col in 0..4 {
                let (x, y) = (x0 + col as f64 * step_x, y0 + row as f64 * step_y);
                m.hover(x, y, Duration::from_millis(600))?;
                let mut tip = self.crop_tooltip(x, y)?;
                if tip.is_none() {
                    // One missed tooltip ended the scan: Onion (10,271 in the bank) was planted over Corn (3,950),
                    // which comes later in the grid. Hover the icon once more before taking it for the end.
                    m.hover(x + 4.0, y + 4.0, Duration::from_millis(900))?;
                    tip = self.crop_tooltip(x, y)?;
                }
                match tip {
                    Some(tip @ CropTip::Crop { .. }) => {
                        missed = 0;
                        crops.push((row * 4 + col, tip));
                    }
                    None if missed == 0 => {
                        missed = 1;
                        if crops.len() < 3 {
                            self.keep_picture("crop_tip_missed.png");
                        }
                    }
                    _ => break 'grid,
                }
            }
        }
        let o = |v: &Option<i64>| v.map_or("None".to_string(), |v| v.to_string());
        let listed: Vec<String> = crops
            .iter()
            .filter_map(|(_, tip)| match tip {
                CropTip::Crop { name, need, have, stock, .. } => {
                    Some(format!("{name} {}/{} seeds, {} in bank", o(have), o(need), o(stock)))
                }
                CropTip::Locked(_) => None,
            })
            .collect();
        info!("crops: {}", if listed.is_empty() { "none read".to_string() } else { listed.join(", ") });
        // A crop not in the bank (stock unread) counts as stock 0. Python's `min` keeps the first of equals.
        let read: Vec<_> = crops.into_iter().filter_map(|(i, tip)| Some((i, known_tip(tip, &self.farm.known_crops)?))).collect();
        let before = read.len();
        let all = fill_grid(read, &mut self.farm.grids);
        if all.len() > before {
            info!("crops: {} more from the last whole look at this list", all.len() - before);
        }
        let place = |i: usize| (x0 + (i % 4) as f64 * step_x, y0 + (i / 4) as f64 * step_y);
        let crops: Vec<_> = all.into_iter().filter_map(|(i, tip)| Some((known_tip(tip, &self.farm.known_crops)?, place(i)))).collect();
        let best = pick_crop(&crops);
        let Some((name, (x, y))) = best else {
            let offer = |(tip, _): &(CropTip, (f64, f64))| match tip {
                CropTip::Crop { name, need, .. } => Some((name.clone(), need.unwrap_or(1).max(1))),
                CropTip::Locked(_) => None,
            };
            self.farm.barren_scan = crops.iter().filter_map(offer).collect();
            m.click(sx, sy, Duration::from_millis(400))?; // close the picker, keep what the plot has
            return Ok(None);
        };
        if similar(&name, current) >= 0.85 {
            m.click(sx, sy, Duration::from_millis(400))?;
            return Ok(Some(current.to_string()));
        }
        m.click(x, y, Duration::from_millis(800))?;
        drop(m);
        info!("crops: plot now on {name} (was {})", if current.is_empty() { "nothing" } else { current });
        Ok(Some(name))
    }

    /// Pick a compost the bank has for the plot under `head` ("Product:" label), trying the tiles in order
    /// (Fertiliser first). Returns the tile index chosen, or None when none is in the bank. Unlike the
    /// product picker, this one takes posted clicks.
    pub fn choose_compost(&mut self, head: &Line) -> Result<Option<usize>> {
        let (sx, sy) = (head.x + self.px(COMPOST_SELECT_DX)?, head.cy());
        let (dx0, dy0, step_x, step_y) =
            (self.px(COMPOST_GRID.0)?, self.px(COMPOST_GRID.1)?, self.px(COMPOST_GRID.2)?, self.px(COMPOST_GRID.3)?);
        let (p5, p10, p15, p30, p390, p260) =
            (self.px(5.0)?, self.px(10.0)?, self.px(15.0)?, self.px(30.0)?, self.px(390.0)?, self.px(260.0)?);
        for k in 0..5i32 {
            // Python posted this click straight to the window; through `click` the user guard applies.
            let select = Line { text: "compost Select".into(), x: sx - p5, y: sy - p5, w: p10, h: p10 };
            self.click(&select, "open the compost picker", 0.7, false)?;
            let (x, y) = (head.x + dx0 + (k % 4) * step_x, head.cy() + dy0 + (k / 4) * step_y);
            let tile = Line { text: format!("compost tile {}", k + 1), x: x - p15, y: y - p15, w: p30, h: p30 };
            self.click(&tile, &format!("choose compost {}", k + 1), 0.8, false)?;
            let lines = self.farm_lines()?;
            let short = lines.iter().any(|ln| {
                head.x <= ln.cx()
                    && ln.cx() <= head.x + p390
                    && head.cy() < ln.cy()
                    && ln.cy() < head.cy() + p260
                    && COMPOST_SHORT.is_match(&ln.text)
            });
            if !short {
                info!("farming: compost tile {} chosen", k + 1);
                return Ok(Some(k as usize));
            }
        }
        info!("farming: no compost in the bank");
        Ok(None)
    }

    /// Farming page, tab `tab`: hold "Hold to Buy Plot" on the plot that is for sale.
    pub fn buy_plot(&mut self, tab: &str) -> Result<bool> {
        if !self.open_skill("Farming")? {
            return Ok(false);
        }
        if let Some(head) = find(&self.read_union(0.08, 0.04, 0.85, 0.24)?, tab, 0.85).cloned() {
            self.click(&head, &format!("farming tab {tab}"), 0.6, false)?;
        }
        let Some(btn) = self.read_union(0.10, 0.10, 0.95, 0.95)?.into_iter().find(|ln| is_action_button(&ln.text, "Buy Plot"))
        else {
            info!("farming: no plot for sale");
            return Ok(false);
        };
        self.hold(&btn, "buy the farming plot", 2.5, true)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: i32, y: i32, w: i32, h: i32) -> Line {
        Line { text: text.into(), x, y, w, h }
    }

    #[test]
    fn a_tab_without_seeds_waits_for_seeds_that_fit() {
        let barren = Barren { offers: vec![("Birch Tree".into(), 1), ("Cedar Tree".into(), 3)], level: Some(40) };
        let known = |crop: &str, seeds: i64| vec![(crop.to_string(), seeds, 0), ("Turnip".to_string(), 900, 0)];
        assert!(!barren.changed(&known("Palm Tree", 7), Some(40))); // seeds the picker does not offer
        assert!(!barren.changed(&known("Birch Tree", 0), Some(40)));
        assert!(!barren.changed(&known("Cedar Tree", 2), Some(40)));
        assert!(barren.changed(&known("Cedar Tree", 3), Some(40)));
        assert!(barren.changed(&known("Birch Tree", 1), Some(40)));
        assert!(barren.changed(&known("Palm Tree", 7), Some(41))); // a level can unlock a crop
    }

    #[test]
    fn a_blocked_bin_gets_the_other_product() {
        assert_eq!(other_bin_product("Super"), (0, "Compost"));
        assert_eq!(other_bin_product("Super Compost"), (0, "Compost"));
        assert_eq!(other_bin_product(""), (1, "Super Compost"));
        assert_eq!(other_bin_product("Compost"), (1, "Super Compost"));
    }

    #[test]
    fn a_short_crop_scan_is_filled_from_the_whole_one() {
        let tip = |name: &str| CropTip::Crop { name: name.into(), seed: String::new(), need: Some(3), have: Some(90), stock: Some(5) };
        let names = |v: &[(usize, CropTip)]| -> Vec<(usize, String)> {
            v.iter().map(|(i, t)| (*i, match t { CropTip::Crop { name, .. } => name.clone(), _ => String::new() })).collect()
        };
        let mut grids = Vec::new();
        let whole = vec![(0, tip("Potato")), (1, tip("Onion")), (2, tip("Lettuce"))];
        assert_eq!(fill_grid(whole.clone(), &mut grids), whole);
        assert_eq!(names(&fill_grid(vec![(0, tip("Potato"))], &mut grids)), names(&whole));
        assert_eq!(names(&fill_grid(vec![(0, tip("Potato")), (2, tip("Lettuce"))], &mut grids)), names(&whole));
        // Another tab's list stays its own.
        assert_eq!(fill_grid(vec![(0, tip("Penril Herb"))], &mut grids).len(), 1);
        assert_eq!(grids.len(), 2);
    }

    #[test]
    fn ripe_during_the_visit() {
        let now = 1000.0;
        assert!(ripened_meanwhile(&[now - 4.0, now + 900.0], &[900.0], now));
        assert!(!ripened_meanwhile(&[now - 90.0], &[], now)); // ripe before the visit: harvested
        assert!(!ripened_meanwhile(&[now + 15.0], &[12.0], now)); // still growing, and read
    }

    #[test]
    fn lost_hours_come_back() {
        let now = 1000.0;
        let old = [now + 613.0 * 60.0, now + 45.0 * 60.0];
        assert_eq!(restore_hours(13.0 * 60.0, &old, now), Some(613.0 * 60.0));
        let near = [now + 74.0 * 60.0, now + 553.0 * 60.0]; // the closest to whole hours wins
        assert_eq!(restore_hours(13.0 * 60.0, &near, now), Some(553.0 * 60.0));
        assert_eq!(restore_hours(45.0 * 60.0, &old, now), None); // known as it is
        assert_eq!(restore_hours(20.0 * 60.0, &old, now), None); // a new plot
        assert_eq!(restore_hours(613.0 * 60.0, &old, now), None);
    }

    #[test]
    fn misread_crops_by_their_seeds() {
        let known = vec![("Corn".to_string(), 153, 3133), ("Garlic".to_string(), 1963, 5024), ("Strawberry".to_string(), 863, 4903)];
        let tip = |name: &str, need, have| CropTip::Crop { name: name.into(), seed: "Seeds".into(), need, have, stock: None };
        let read = |t: CropTip| match known_tip(t, &known) {
            Some(CropTip::Crop { name, need, have, stock, .. }) => Some((name, need, have, stock)),
            _ => None,
        };
        let corn = Some(("Corn".to_string(), Some(3), Some(153), Some(3133)));
        assert_eq!(read(tip("ant", Some(3), Some(153))), corn);
        assert_eq!(read(tip("Corn", Some(3), None)), corn);
        assert_eq!(read(tip("Garlic", Some(1963), None)), Some(("Garlic".to_string(), Some(3), Some(1963), Some(5024))));
        assert_eq!(read(tip("No Con", Some(3), Some(777))), None);
        assert_eq!(read(tip("Oak Tree", Some(1), None)), Some(("Oak Tree".to_string(), Some(1), None, None)));
    }

    #[test]
    fn growing_counts_from_mangled_reads() {
        assert_eq!(parse_growing("Growing: 3 / 3"), Some((3, 3)));
        assert_eq!(parse_growing("Grovirg: 313"), Some((3, 3)));
        assert_eq!(parse_growing("Growing: O O"), Some((0, 0)));
        assert_eq!(parse_growing("Growttv O 1"), Some((0, 1)));
        assert_eq!(parse_growing("Growing: 2 | 4"), Some((2, 4)));
        assert_eq!(parse_growing("Growing: 4 / 2"), None);
        assert_eq!(parse_growing("Growing"), None);
    }

    #[test]
    fn timers_anchor_on_minutes() {
        assert_eq!(timer_seconds("1h 22m 22s"), Some(3600.0 + 22.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("h0h 21m 5"), Some(21.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("lh 9m 10"), Some(3600.0 + 9.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("Ih 9m"), Some(3600.0 + 9.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("57m Is"), Some(57.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("h 10m 35"), Some(3600.0 + 10.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("h0h 21m 5"), Some(21.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("411 21m 42s"), Some(4.0 * 3600.0 + 21.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("211 54m Is"), Some(2.0 * 3600.0 + 54.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("41 m 8s"), Some(41.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("4b 58m 5s"), Some(4.0 * 3600.0 + 58.0 * 60.0 + 30.0));
        assert_eq!(timer_seconds("42s"), Some(47.0));
        assert_eq!(timer_seconds(" 9 s"), Some(14.0));
        assert_eq!(timer_seconds("Farming Level 15m"), None);
        assert_eq!(timer_seconds("Potato"), None);
        assert_eq!(timer_seconds("60h 0m"), None); // two days or more: a misread
    }

    #[test]
    fn a_timer_missed_once_is_kept_from_the_last_visit() {
        let now = 10_000.0;
        // Last visit: plots ready at +90 s and +2 h; now only the 2 h one is read (a little later).
        let (kept, read) = keep_unread_timers(&[now + 90.0, now + 7200.0], &[7150.0], now);
        assert_eq!(kept, vec![now + 90.0]);
        assert_eq!(read, vec![now + 7150.0]);
        // As many timers read as before: a remembered one that matches none was a misread, not kept.
        let (kept, _) = keep_unread_timers(&[now + 1260.0, now + 7200.0], &[15_600.0, 7150.0], now);
        assert!(kept.is_empty());
        // A time that has passed is dropped.
        let (kept, _) = keep_unread_timers(&[now - 5.0], &[], now);
        assert!(kept.is_empty());
    }

    #[test]
    fn clean_timer_reads_vote() {
        let reads = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(best_timer(&reads(&["11h 54m 42s"])), Some(11.0 * 3600.0 + 54.0 * 60.0 + 47.0));
        assert_eq!(best_timer(&reads(&["junk", "9m 3s", "9m 3s", "9m 8s"])), Some(9.0 * 60.0 + 8.0));
        assert_eq!(best_timer(&reads(&["hlh54m4", "54m"])), None);
        assert_eq!(best_timer(&reads(&["60h 0m 0s"])), None);
    }

    /// Live frame of 2026-12-06 (Compost Bins tab): two growing plots, 11h 54m 42s and 21h 56m 20s.
    #[test]
    fn growing_plots_read_their_timers_over_the_artwork() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/farming_compost_bins.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let lines = g.read_union(0.10, 0.10, 0.95, 0.95).unwrap();
        let mut timers = g.plot_timers(&lines).unwrap();
        timers.sort_by(f64::total_cmp);
        assert_eq!(timers, vec![11.0 * 3600.0 + 54.0 * 60.0 + 47.0, 21.0 * 3600.0 + 56.0 * 60.0 + 25.0]);
        g.note_timers("Compost Bins").unwrap();
        assert_eq!(g.farm.next_ready, Some(11.0 * 3600.0 + 54.0 * 60.0 + 47.0));
        assert_eq!(g.plot_price().unwrap(), Some(300_000));
    }

    #[test]
    fn hold_buttons_in_both_forms() {
        assert!(is_action_button("Hold to Water", "Water"));
        assert!(is_action_button("Water", "Water"));
        assert!(!is_action_button("Watered", "Water"));
        assert!(is_action_button("Water '", "Water"));
        assert!(is_action_button("Water L", "Water"));
        assert!(!is_action_button("pls water me", "Water"));
        assert!(is_action_button("Hold to Buy Plot", "Buy Plot"));
    }

    /// Live frames of 2026-12-24 with the picker open: the first icon is at 472..476, 353 in both, 80 px apart, though
    /// the "Product:" label of the flower plot sits 97 px further right.
    #[test]
    fn the_picker_scan_starts_at_the_first_icon() {
        for name in ["picker_herbs", "picker_flowers"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("fixtures/{name}.png"));
            let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
            let lines = g.farm_lines().unwrap();
            let heads = g.plot_headers(&lines).unwrap();
            let (x, y, step_x, step_y) = g.picker_grid(&heads[0].0, &lines).unwrap();
            for (at, icon) in [(x, 474.0), (x + 3.0 * step_x, 713.0), (y, 353.0), (y + step_y, 433.0)] {
                assert!((at - icon).abs() < 15.0, "{name}: {at} for {icon}");
            }
        }
    }

    /// Live frame of 2026-12-25: the pointer on Onion in the fifth plot, its tooltip above it at the window's right edge.
    #[test]
    fn a_crop_tooltip_at_the_right_edge() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/picker_right_edge.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let tip = g.crop_tooltip(2095.0, 305.0).unwrap();
        let Some(CropTip::Crop { name, need, have, stock, .. }) = tip else { panic!("{tip:?}") };
        assert_eq!((name.as_str(), need, have, stock), ("Onion", Some(3), Some(3382), Some(16540)));
    }

    /// Live frame of 2026-12-24: three tree plots for sale at once.
    #[test]
    fn the_cheapest_plot_for_sale() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/farming_trees.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        assert_eq!(g.plot_price().unwrap(), Some(400_000));
    }

    #[test]
    fn text_behind_the_tooltip_is_no_crop() {
        for text in ["Wait", "Waiting", "No Coml", "No Compost applied", "Compost"] {
            assert!(NOT_TITLE.is_match(text), "{text}");
        }
        for crop in ["Penril Herb", "Corn", "Nomel Herb", "Watermelon", "Wheat", "Cabbage", "Nasturtium"] {
            assert!(!NOT_TITLE.is_match(crop), "{crop}");
        }
    }

    #[test]
    fn plot_headers_take_the_product_label() {
        let lines = vec![
            line("Product:", 100, 100, 80, 20),
            line("Potato Fertiliser", 110, 140, 150, 20),
            line("Product:", 600, 100, 80, 20),
            line("Product:", 605, 103, 80, 20), // the same label from another pass
            line("Clear", 610, 140, 50, 20),
            line("Onion", 650, 145, 60, 20),
            line("Product:", 1100, 100, 80, 20),
        ];
        let heads = plot_headers_at(&lines, [30, 12, 20, 60, 390]);
        let got: Vec<(i32, &str)> = heads.iter().map(|(l, s)| (l.x, s.as_str())).collect();
        assert_eq!(got, vec![(100, "Potato"), (600, "Onion"), (1100, "")]);
    }

    #[test]
    fn crop_with_the_smallest_stock_and_enough_seeds() {
        let crop = |name: &str, need, have, stock| CropTip::Crop { name: name.into(), seed: String::new(), need, have, stock };
        let crops = vec![
            (crop("Potato", Some(3), Some(116), Some(1669)), (1.0, 1.0)),
            (crop("Onion", Some(3), Some(99), Some(280)), (2.0, 1.0)),
            (crop("Cabbage", Some(3), Some(2), None), (3.0, 1.0)), // not enough seeds
            (crop("Tomato", Some(3), Some(9), Some(280)), (4.0, 1.0)), // a tie: the first stays
        ];
        assert_eq!(pick_crop(&crops), Some(("Onion".to_string(), (2.0, 1.0))));
        let unread = vec![(crop("Potato", Some(3), Some(5), Some(10)), (1.0, 1.0)), (crop("Garlic", Some(3), Some(5), None), (2.0, 2.0))];
        assert_eq!(pick_crop(&unread).unwrap().0, "Garlic");
        assert_eq!(pick_crop(&[(crop("Potato", None, Some(5), None), (0.0, 0.0))]), None);
        // Seeds that last a day go before the smallest stock.
        let herbs = vec![
            (crop("Penril Herb", Some(2), Some(85), Some(15037)), (1.0, 1.0)),
            (crop("Sourweed Herb", Some(2), Some(38), Some(12584)), (2.0, 1.0)),
        ];
        assert_eq!(pick_crop(&herbs).unwrap().0, "Penril Herb");
    }
}
