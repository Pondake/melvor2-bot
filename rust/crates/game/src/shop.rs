//! The Shop, ported from `bot/game.py`: gold in the top bar (`read_gold`), the category list
//! (`shop_category`), the upgrade cards with their cost chips (`survey_shop`, `cost_chips`,
//! `read_cost_chip`), buying one (`buy_upgrade`) and the card of an item for sale (`shop_item`).
//!
//! Costs are chips: an icon, a coloured "have" and a white "/ need". OCR splits the two numbers and
//! reads the slash as a 1, so each chip is found by its near-black box and each number is cut out by
//! its colour and read inside a rendered sentence (`small::sentence_amount`).
//!
//! The reads (`shop_cards`, `shop_item_card`, `read_gold`) need no input and run on saved frames.

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::{Line, Ocr};
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::nav::PAGE_SETTLE;
use crate::small::{Ink, parse_amount, sentence_amount, white_ink};
use crate::text::{find, similar};
use crate::Game;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(WORD3, r"[A-Za-z]{3,}");
re!(SKILL_LEVEL, r"([A-Z][a-z]+) Level\s*(\d+|IO|I)\b");
re!(COMPLETE, r"Complete\s+(.+?)\s+([\dOo]+)\s*/\s*([\dOo]+)");
re!(PAIR, r"([\dOo][\dOo.,]*K?)\s*/\s*(\d[\dOo.,]*(?:\s[\dOo]{3})*)");
re!(GOLD_TAIL, r"(\d[\d.,]*\s*[KkMm]?)\s*$");
re!(DOTTED, r"\d[.,]\d");
re!(CATEGORY_TAIL, r"\s*[^A-Za-z&\s]+\s*$");
re!(JUMP_TO, r"\bto:\s*$");
re!(SPACE, r"\s");

/// Where the cards start, as a part of the width. At UI scale 0.659 a read from 0.22 cut the first column ("mant Reel",
/// "hing Level 45"), so its card was read but never found again to buy it. Sidebar text lies too far from a card to count.
pub const CARDS_X: f64 = 0.15;

/// Where the card area ends, as a fraction of the frame height (the status bar starts below it).
const CARD_AREA_BOTTOM: f64 = 0.905;

/// The "Buy limit: 0 / 1" line on top of a card. OCR mangles it ("Buylirnit: 0/1", "O/ 1"), so it is
/// matched loosely.
fn is_buy_limit(text: &str) -> bool {
    text.to_lowercase().contains("buy limit") || similar(text, "Buy limit: 0/1") >= 0.7
}

/// The "Costs & Requirements" divider of a card ("Costs & Requirernents").
fn is_costs_head(text: &str) -> bool {
    text.to_lowercase().contains("costs") || similar(text, "Costs & Requirements") >= 0.8
}

/// A box (x0, y0, x1, y1) in the strip it was found in.
pub type Chip = (i32, i32, i32, i32);

/// One upgrade card of a Shop category (`survey_shop`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ShopEntry {
    pub category: String,
    pub name: String,
    /// The skill and level the card requires ("Woodcutting Level 25"); they also tell apart cards with
    /// the same name ("+25 Bank Slots").
    pub skill: Option<String>,
    pub level: Option<u32>,
    /// (have, need) per cost chip in the card's order; which one is gold is decided by the bot.
    pub costs: Vec<(i64, i64)>,
    /// Every chip's "/ need" was read.
    pub exact: bool,
    /// The cost chips seen on the card, also those whose numbers were not read.
    pub chips: usize,
    /// "Complete Hobgoblin Camp 0 / 10 times": a requirement no gold can buy, as (area, done, needed).
    pub task: Option<(String, i64, i64)>,
}

/// The card of an item for sale (`shop_item`): its costs for the Shop's Buy Quantity, the buy button,
/// and whether the button is green (it can be bought).
#[derive(Debug, Clone, PartialEq)]
pub struct ShopItem {
    pub costs: Vec<(i64, i64)>,
    pub buy: Line,
    pub enabled: bool,
}

/// A press-and-hold button: "Hold to Sell Items", or just "Sell Items" when the game's setting Disable
/// Press and Hold is on (then a click does it). The short form must match almost exactly: "Sell Item"
/// is the block header and "Watered" a plot label.
pub fn is_action_button(text: &str, label: &str) -> bool {
    let text = text.trim();
    if similar(text, &format!("Hold to {label}")) >= 0.8 {
        return true;
    }
    similar(text, label) >= 0.97 && text.chars().count() <= label.chars().count() + 1
}

/// The part (x0, y0)-(x1, y1) of an image, clipped to it (numpy slicing). May be empty.
pub fn crop(img: &RgbImage, x0: i32, y0: i32, x1: i32, y1: i32) -> RgbImage {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let (x0, x1, y0, y1) = (x0.clamp(0, w), x1.clamp(0, w), y0.clamp(0, h), y1.clamp(0, h));
    if x1 <= x0 || y1 <= y0 {
        return RgbImage::new(0, 0);
    }
    image::imageops::crop_imm(img, x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32).to_image()
}

/// Runs of `true` at least `least` long, as (start, end exclusive).
fn runs(flags: &[bool], least: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, on) in flags.iter().copied().chain([false]).enumerate() {
        match (on, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= least {
                    out.push((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Boxes of the near-black cost chips of a shop card, left to right (sorted like Python's tuples).
pub fn cost_chips(strip: &RgbImage, min_w: i32, min_h: i32, dark: u8) -> Vec<Chip> {
    chip_boxes(strip, min_w, min_h, dark, None)
}

/// Like `cost_chips`, for a strip cut off at the bottom by the edge of the visible card area: a chip
/// that runs into that edge is accepted from `cut_h` rows, and its missing bottom edge is not looked for.
pub fn cost_chips_cut(strip: &RgbImage, min_w: i32, min_h: i32, cut_h: i32, dark: u8) -> Vec<Chip> {
    chip_boxes(strip, min_w, min_h, dark, Some(cut_h))
}

/// How far (px) a gap in a chip row may be closed: the width of an icon.
const CLOSE: i32 = 16;

fn chip_boxes(strip: &RgbImage, min_w: i32, min_h: i32, dark: u8, cut_h: Option<i32>) -> Vec<Chip> {
    let (w, h) = (strip.width() as usize, strip.height() as usize);
    let black: Vec<bool> = strip.pixels().map(|p| p.0.iter().copied().max().unwrap_or(0) < dark).collect();
    let at = |x: usize, y: usize| black[y * w + x];
    // A row belongs to a chip when enough of it is dark. The icon and the text cover most of a chip's
    // middle rows (a 190 px chip kept 50 dark pixels there), so a pixel with dark within `CLOSE` on both
    // sides counts as dark too.
    let rows: Vec<bool> = (0..h)
        .map(|y| {
            let near = |x: usize, dx: i32| (1..=CLOSE).any(|d| x as i32 + dx * d >= 0 && (x as i32 + dx * d) < w as i32 && at((x as i32 + dx * d) as usize, y));
            (0..w).filter(|&x| at(x, y) || (near(x, -1) && near(x, 1))).count() as i32 > min_w
        })
        .collect();
    let mut boxes = Vec::new();
    for (y0, y1) in runs(&rows, 1) {
        let cut = y1 >= h && cut_h.is_some();
        let least = if cut { cut_h.unwrap_or(0) } else { min_h }.max(0) as usize;
        if y1 - y0 < least {
            continue;
        }
        // A chip column is dark just inside both edges; text and icon sit in the middle rows.
        let all = |a: usize, b: usize, x: usize| (a.min(h)..b.min(h)).all(|y| at(x, y));
        let edge: Vec<bool> = (0..w)
            .map(|x| all(y0 + 2, y0 + 4, x) && (cut || all(y1.saturating_sub(4), y1.saturating_sub(2), x)))
            .collect();
        for (x0, x1) in runs(&edge, min_w.max(0) as usize) {
            boxes.push((x0 as i32, y0 as i32, x1 as i32, y1 as i32));
        }
    }
    boxes.sort();
    boxes
}

/// (have, need) of a cost text: a coloured "have", then a white "/ need" ("2.76K / 40,000").
///
/// The two numbers differ in size and colour, so plain OCR splits them and loses the slash. Here each
/// is cut out by its colour, with its soft edges, and read on its own. The first white glyph after the
/// coloured part is the slash.
pub fn have_need(ocr: &Ocr, bx: &RgbImage) -> (Option<i64>, Option<i64>) {
    let (w, h) = (bx.width() as i32, bx.height() as i32);
    let lohi = |r: f32, g: f32, b: f32| (r.min(g).min(b), r.max(g).max(b));
    let coloured_px = |x: i32, y: i32| {
        let p = bx.get_pixel(x as u32, y as u32);
        let (lo, hi) = lohi(p[0] as f32, p[1] as f32, p[2] as f32);
        hi > 120.0 && hi - lo > 70.0
    };
    let cols: Vec<i32> = (0..w).filter(|&x| (0..h).any(|y| coloured_px(x, y))).collect();
    let (Some(&c0), Some(&c1)) = (cols.first(), cols.last()) else { return (None, None) };
    let coloured = Ink::from_crop(bx, c0, 0, c1 + 1 - c0, h, |r, g, b| {
        let (lo, hi) = lohi(r, g, b);
        if hi - lo > 45.0 { ((hi - 70.0) / 150.0).clamp(0.0, 1.0) } else { 0.0 }
    });
    let have = coloured.and_then(|ink| sentence_amount(ocr, &ink));
    let need = Ink::from_crop(bx, c1 + 1, 0, w - c1 - 1, h, white_ink).and_then(|white| {
        let used = white.used_columns(0.5);
        let gap = used.windows(2).find(|p| p[1] - p[0] > 1).map(|p| p[1])?;
        sentence_amount(ocr, &white.columns(gap, white.w))
    });
    (have, need)
}

/// Where the text of a cost chip starts: after the icon, which is the first run of lit columns and is
/// followed by a gap. None when the chip shows no such gap.
fn chip_text_start(chip: &RgbImage) -> Option<i32> {
    let (w, h) = (chip.width() as i32, chip.height() as i32);
    // Leave the chip's own edge rows out; its padding is dark.
    let lit = |x: i32| (3..h - 3).any(|y| chip.get_pixel(x as u32, y as u32).0.iter().copied().max().unwrap_or(0) >= 70);
    let cols: Vec<i32> = (0..w).filter(|&x| lit(x)).collect();
    let i = cols.windows(2).position(|p| p[1] - p[0] >= ICON_GAP)?;
    Some(cols[i + 1])
}

/// The gap (px) between a chip's icon and its text; the glyphs of a number are at most 3 apart.
const ICON_GAP: i32 = 5;

/// (have, need) of one cost chip of a shop card: icon, a coloured "have", then a white "/ need".
pub fn read_cost_chip(ocr: &Ocr, chip: &RgbImage) -> (Option<i64>, Option<i64>) {
    // The icon is about as wide as the chip is high, and a gold coin a bit wider: cut where the icon
    // ends when there is a gap, else at that width.
    let skip = chip_text_start(chip).map_or((chip.height() as f64 * 0.95) as i32, |x| x - 1);
    have_need(ocr, &crop(chip, skip, 0, chip.width() as i32, chip.height() as i32))
}

/// The chips of a strip, read: (have, need) each.
pub fn read_chips(ocr: &Ocr, strip: &RgbImage, boxes: &[Chip]) -> Vec<(Option<i64>, Option<i64>)> {
    boxes.iter().map(|&(a, b, c, d)| read_cost_chip(ocr, &crop(strip, a, b, c, d))).collect()
}

/// "IO" and "I" are how OCR reads 10 and 1 next to "Level".
fn level_number(text: &str) -> Option<u32> {
    text.replace("IO", "10").replace('I', "1").parse().ok()
}

fn zeros(text: &str) -> String {
    text.replace(['O', 'o'], "0")
}

/// A card's requirement line with the zeros OCR reads as "O" put back: `re.sub(r"(?<=[\dIO])O|O(?=\d)",
/// "0", text.replace("IO", "10"))`, written out (no lookaround in the regex crate).
fn level_digits(text: &str) -> String {
    let chars: Vec<char> = text.replace("IO", "10").chars().collect();
    let mut out = String::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        let after_digit = i > 0 && (chars[i - 1].is_ascii_digit() || chars[i - 1] == 'I' || chars[i - 1] == 'O');
        let before_digit = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
        out.push(if c == 'O' && (after_digit || before_digit) { '0' } else { c });
    }
    out
}

/// Does the card with these lines ask for another skill level than `skill` `level`? Bought bank slots leave the page and the
/// next card slides into their place with the same name and buy limit: only its requirement tells them apart. False when no
/// requirement was read.
fn other_card(card: &[&str], skill: &str, level: i64) -> bool {
    let asks: Vec<(String, i64)> = card
        .iter()
        .filter_map(|t| {
            let t = level_digits(t);
            let m = SKILL_LEVEL.captures(&t)?;
            Some((m[1].to_string(), m[2].parse().ok()?))
        })
        .collect();
    !asks.is_empty() && !asks.iter().any(|(s, l)| *l == level && similar(s, skill) >= 0.8)
}

/// A gold amount from the top bar. A comma in front of one or two digits and a K or M is a misread
/// decimal point: the game prints "20.2K", and Python's parse turned "20,2K" into 202,000.
fn gold_amount(raw: &str) -> Option<i64> {
    let raw = raw.replace(' ', "");
    let fixed = match raw.rfind(',') {
        Some(i) if raw.ends_with(['K', 'k', 'M', 'm']) && (2..=3).contains(&(raw.len() - i - 1)) => {
            format!("{}.{}", &raw[..i], &raw[i + 1..])
        }
        _ => raw,
    };
    parse_amount(&fixed)
}

/// The most common value, the first seen on a tie.
fn mode(values: &[i64]) -> Option<i64> {
    let mut best: Option<(i64, usize)> = None;
    for &v in values {
        let n = values.iter().filter(|&&o| o == v).count();
        if best.is_none_or(|(_, bn)| n > bn) {
            best = Some((v, n));
        }
    }
    best.map(|(v, _)| v)
}

/// Upgrade cards in the lines of an open Shop category (read from `CARDS_X` of the width, 0.10 to 0.97 of
/// the height). `scales` are the OCR scales of the fallback strip read.
pub fn parse_cards(
    ocr: &Ocr,
    img: &RgbImage,
    lines: &[Line],
    category: &str,
    px: &dyn Fn(f64) -> i32,
    scales: [f64; 2],
) -> Result<Vec<ShopEntry>> {
    let mut found = Vec::new();
    // The bottom of the card area: below it sit the status bar (also near-black) and the next cards.
    let area_bottom = (img.height() as f64 * CARD_AREA_BOTTOM) as i32;
    for limit in lines.iter().filter(|ln| is_buy_limit(&ln.text)) {
        let card: Vec<&Line> = lines
            .iter()
            .filter(|ln| (ln.cx() - limit.cx()).abs() < px(240.0) && 0 < ln.cy() - limit.cy() && ln.cy() - limit.cy() < px(380.0))
            .collect();
        let title = card
            .iter()
            .filter(|ln| ln.h >= px(15.0) && ln.cy() - limit.cy() < px(60.0) && WORD3.is_match(&ln.text))
            .min_by_key(|ln| ln.cy());
        let Some(title) = title else { continue };
        let mut entry = ShopEntry { category: category.into(), name: title.text.trim().into(), ..Default::default() };
        let mut sorted = card.clone();
        sorted.sort_by_key(|ln| (ln.cy(), ln.cx()));
        for ln in &sorted {
            if entry.skill.is_none()
                && let Some(c) = SKILL_LEVEL.captures(&ln.text)
                && let Some(level) = level_number(&c[2])
            {
                (entry.skill, entry.level) = (Some(c[1].to_string()), Some(level));
            }
            // "Complete Hobgoblin Camp 0 / 10 times": a requirement the bot cannot buy its way past.
            if let Some(c) = COMPLETE.captures(&ln.text)
                && let (Ok(done), Ok(need)) = (zeros(&c[2]).parse(), zeros(&c[3]).parse())
            {
                entry.task = Some((c[1].to_string(), done, need));
            }
        }
        // Prices: small "have / need" chips under "Costs & Requirements".
        if let Some(head) = card.iter().filter(|ln| is_costs_head(&ln.text)).min_by_key(|ln| ln.cy()) {
            let y0 = head.cy() + px(8.0);
            let x0 = (limit.cx() - px(235.0)).max(0);
            // Two-line requirements push the chips down, so look further than one line needs. A card cut
            // off by the bottom of the area shows only part of its chips, or none: never read past it.
            let tall = crop(img, x0, y0, limit.cx() + px(235.0), (y0 + px(165.0)).min(area_bottom));
            let boxes = cost_chips_cut(&tall, px(70.0), px(38.0), px(20.0), 40);
            let chips = read_chips(ocr, &tall, &boxes);
            entry.costs = chips.iter().filter_map(|&(have, need)| need.filter(|n| *n != 0).map(|n| (have.unwrap_or(0), n))).collect();
            entry.chips = chips.len();
            entry.exact = !chips.is_empty() && chips.iter().all(|c| c.1.is_some_and(|n| n != 0));
            // The enlarged-strip read is for chips that were found but not fully read; a card with no chip
            // in view gets no costs (the strip then holds requirement text or the next card).
            if !entry.exact && !chips.is_empty() && tall.width() > 0 {
                // In the page-wide read the slash often comes out as a 1 ("27.17K 125.000"): the strip
                // enlarged is the fallback.
                let strip = crop(&tall, 0, 0, tall.width() as i32, px(120.0));
                for scale in scales {
                    if strip.width() == 0 || strip.height() == 0 {
                        break;
                    }
                    let text = ocr.read(&strip, None, scale)?.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
                    let mut pairs = Vec::new();
                    // Zeros come back as "O" and the thousands as a space: "15,OOO", "15 000".
                    for c in PAIR.captures_iter(&text) {
                        let a = parse_amount(&zeros(&c[1]));
                        let b = parse_amount(zeros(&c[2]).replace(' ', "").trim_end_matches(['.', ',']));
                        if let (Some(a), Some(b)) = (a, b)
                            && b != 0
                        {
                            pairs.push((a, b));
                        }
                    }
                    if pairs.len() > entry.costs.len() {
                        entry.costs = pairs;
                    }
                }
            }
        }
        found.push(entry);
    }
    Ok(found)
}

/// The card of `name` among the lines of a Shop category, with its chips read from `img`. None when it
/// is not (wholly) on screen: no title with a "Costs" line under it, no buy button.
pub fn parse_item_card(ocr: &Ocr, img: &RgbImage, lines: &[Line], name: &str, px: &dyn Fn(f64) -> i32) -> Option<ShopItem> {
    // A section can carry the item's name too ("The Grain Mill" header above its card): the card title
    // is the one with a "Costs" line under it.
    let mut titles: Vec<&Line> = lines.iter().filter(|ln| similar(&ln.text, name) >= 0.85).collect();
    titles.sort_by_key(|ln| ln.cy());
    let has_costs = |t: &Line| {
        lines.iter().any(|ln| {
            ln.text.to_lowercase().contains("costs")
                && 0 < ln.cy() - t.cy()
                && ln.cy() - t.cy() < px(420.0)
                && (ln.cx() - t.cx()).abs() < px(260.0)
        })
    };
    let title = titles.into_iter().find(|t| has_costs(t))?;
    let card: Vec<&Line> = lines
        .iter()
        .filter(|ln| (ln.cx() - title.cx()).abs() < px(260.0) && 0 <= ln.cy() - title.cy() && ln.cy() - title.cy() < px(420.0))
        .collect();
    let buy = card.iter().find(|ln| is_action_button(&ln.text, "Buy"))?;
    let head = card.iter().find(|ln| ln.text.to_lowercase().contains("costs"))?;
    // Centre on "Costs & Requirements": titles are left-aligned and the chips sit in the middle.
    let x0 = (head.cx() - px(250.0)).max(0);
    let tall = crop(img, x0, head.cy() + px(8.0), head.cx() + px(250.0), buy.cy() - px(15.0));
    let mut boxes = cost_chips(&tall, px(70.0), px(38.0), 40);
    if boxes.is_empty() {
        boxes = cost_chips(&tall, px(60.0), px(26.0), 40);
    }
    let chips = read_chips(ocr, &tall, &boxes);
    // The white "/ 750" is not read on every chip (The Grain Mill: 3 chips, one need read): a chip whose
    // "have" was read borrows the need the others agree on.
    let needs: Vec<i64> = chips.iter().filter_map(|c| c.1.filter(|n| *n != 0)).collect();
    let common = mode(&needs);
    let costs = chips
        .iter()
        .filter_map(|&(have, need)| match need.filter(|n| *n != 0) {
            Some(n) => Some((have.unwrap_or(0), n)),
            None => have.and(common).map(|c| (have.unwrap_or(0), c)),
        })
        .collect();
    let enabled = img.get_pixel_checked(buy.cx().max(0) as u32, buy.cy().max(0) as u32).is_some_and(|p| {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        g > r + 40 && g > b + 40 // green when it can be bought, grey when not
    });
    Some(ShopItem { costs, buy: (*buy).clone(), enabled })
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds.max(0.0)));
}

impl<S: FrameSource> Game<S> {
    /// Gold from the top bar, under "Shop". Rounded by the game ("3.4K"), so only approximate.
    pub fn read_gold(&mut self) -> Result<Option<i64>> {
        self.ui()?; // measure the scale first: a change resizes the frames
        let (x_off, w, h, near) = (self.px(60.0)?, self.px(120.0)?, self.px(40.0)?, self.px(70.0)?);
        let scales = [self.ocr_scale(2.0)?, self.ocr_scale(3.0)?, self.ocr_scale(1.0)?];
        let lines = self.read_union(0.07, 0.0, 0.50, 0.08)?;
        let Some(shop) = find(&lines, "Shop", 0.85).cloned() else { return Ok(None) };
        // The small dot of "20.2K" gets lost ("202K", ten times too much) at some OCR scales, and the same
        // scale misses it every look. Read the spot under "Shop" at a few scales and prefer a reading with
        // the decimal point, then the most common one.
        let img = self.frame()?;
        let mut reads: Vec<(bool, i64)> = Vec::new();
        for s in scales {
            let text = self.ocr.read(&img, Some((shop.cx() - x_off, shop.cy(), w, h)), s)?;
            let text = text.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
            if let Some(c) = GOLD_TAIL.captures(&text)
                && let Some(v) = gold_amount(&c[1])
            {
                reads.push((DOTTED.is_match(&c[1]), v));
            }
        }
        if !reads.is_empty() {
            let dotted: Vec<i64> = reads.iter().filter(|r| r.0).map(|r| r.1).collect();
            let all: Vec<i64> = reads.iter().map(|r| r.1).collect();
            return Ok(mode(if dotted.is_empty() { &all } else { &dotted }));
        }
        let mut below: Vec<&Line> = lines.iter().collect();
        below.sort_by_key(|ln| (ln.cx() - shop.cx()).abs());
        for ln in below {
            if *ln == shop || ln.cy() <= shop.cy() || (ln.cx() - shop.cx()).abs() > near {
                continue;
            }
            // The coin icon can read as a letter in front.
            if let Some(c) = GOLD_TAIL.captures(&ln.text) {
                return Ok(gold_amount(&c[1]));
            }
        }
        Ok(None)
    }

    /// The upgrade cards of the open Shop category (first screen only). Reads only.
    pub fn shop_cards(&mut self, category: &str) -> Result<Vec<ShopEntry>> {
        let px = self.px_fn()?;
        let scales = [self.ocr_scale(2.5)?, self.ocr_scale(3.5)?];
        let lines = self.read_union(CARDS_X, 0.10, 1.0, 0.97)?;
        let img = self.frame()?;
        parse_cards(&self.ocr, &img, &lines, category, &px, scales)
    }

    /// The card of `name` in the open Shop category, when it is wholly on screen. Reads only.
    pub fn shop_item_card(&mut self, name: &str) -> Result<Option<ShopItem>> {
        let px = self.px_fn()?;
        let lines = self.read_union(CARDS_X, 0.06, 1.0, 0.97)?;
        let img = self.frame()?;
        Ok(parse_item_card(&self.ocr, &img, &lines, name, &px))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Open the Shop through its top-bar icon (a click on the word itself was lost after some pages).
    pub fn open_shop(&mut self) -> Result<bool> {
        let lines = self.read_union(0.07, 0.0, 0.50, 0.08)?;
        let Some(shop) = find(&lines, "Shop", 0.85).cloned() else {
            warn!("shop: button not found");
            return Ok(false);
        };
        let icon = self.top_icon(&shop)?;
        self.click(&icon, "open shop", PAGE_SETTLE, false)?;
        Ok(true)
    }

    /// The line of `category` in the Shop's category list, scrolling the list when needed. The list holds
    /// more categories than fit (Woodcutting is below the fold) and keeps its scroll position.
    pub fn shop_category(&mut self, category: &str) -> Result<Option<Line>> {
        for notches in [0, -10, 10] {
            if notches != 0 {
                let (w, h) = match &self.img {
                    Some(img) => (img.width(), img.height()),
                    None => self.win.size()?,
                };
                self.win.scroll((w as f64 * 0.16).trunc(), (h as f64 * 0.55).trunc(), notches)?;
                self.park_mouse()?;
                pause(0.5);
            }
            let names: Vec<Line> = self
                .read_union(0.08, 0.06, 0.24, 0.98)?
                .into_iter()
                .map(|ln| Line { text: CATEGORY_TAIL.replace(&ln.text, "").into_owned(), ..ln })
                .collect();
            if let Some(cat) = find(&names, category, 0.85) {
                return Ok(Some(cat.clone()));
            }
        }
        Ok(None)
    }

    /// Open the Shop and one of its categories. False when either is not found.
    pub fn open_shop_category(&mut self, category: &str, settle: f64) -> Result<bool> {
        if !self.open_shop()? {
            return Ok(false);
        }
        let Some(cat) = self.shop_category(category)? else { return Ok(false) };
        self.click(&cat, &format!("shop category {category}"), settle, false)?;
        Ok(true)
    }

    /// Upgrades on the first screen of each Shop category, with what they cost and what is there.
    /// Reads only (clicks only open pages). The first cost is usually gold, the rest materials (icons
    /// without a name here).
    pub fn survey_shop(&mut self, categories: &[String]) -> Result<Vec<ShopEntry>> {
        if !self.open_shop()? {
            return Ok(Vec::new());
        }
        let (mut found, mut missed) = (Vec::new(), Vec::new());
        for category in categories {
            let Some(cat) = self.shop_category(category)? else {
                missed.push(category.as_str());
                continue;
            };
            self.click(&cat, &format!("shop category {category}"), PAGE_SETTLE, false)?;
            found.extend(self.shop_cards(category)?);
        }
        let read: Vec<&str> = categories.iter().map(String::as_str).filter(|c| !missed.contains(c)).collect();
        let missing = if missed.is_empty() { String::new() } else { format!("; category not found: {}", missed.join(", ")) };
        info!("shop: {} upgrades read in {}{missing}", found.len(), read.join(", "));
        Ok(found)
    }

    /// Shop: hold "Hold to Buy" (or click "Buy") on the card of `entry` (as `survey_shop` read it).
    /// True when the purchase shows: the card left the page or its buy limit changed.
    pub fn buy_upgrade(&mut self, entry: &ShopEntry) -> Result<bool> {
        if !self.open_shop_category(&entry.category, PAGE_SETTLE)? {
            return Ok(false);
        }
        let px = self.px_fn()?;
        let mut lines = self.read_union(CARDS_X, 0.10, 1.0, 0.97)?;
        // A Buy button that can be pressed is bright green: page-wide OCR misses its text, as with "Plant".
        lines.extend(self.green_buttons(CARDS_X, 0.10, 1.0, 0.97)?);
        let mut seen: Vec<String> = Vec::new();
        for limit in lines.iter().filter(|ln| is_buy_limit(&ln.text)) {
            // The buy button is the last line of a card, about 417 reference px under "Buy limit"; the next
            // row starts at 493.
            let card: Vec<&Line> = lines
                .iter()
                .filter(|ln| (ln.cx() - limit.cx()).abs() < px(240.0) && 0 < ln.cy() - limit.cy() && ln.cy() - limit.cy() < px(455.0))
                .collect();
            let title = card
                .iter()
                .filter(|ln| ln.h >= px(15.0) && ln.cy() - limit.cy() < px(60.0) && WORD3.is_match(&ln.text))
                .min_by_key(|ln| ln.cy());
            seen.push(title.map_or("?".into(), |t| t.text.clone()));
            let Some(title) = title.filter(|t| similar(&t.text, &entry.name) >= 0.85) else { continue };
            // Several cards share a name ("+25 Bank Slots"): the level requirement tells them apart.
            if let (Some(skill), Some(level)) = (&entry.skill, entry.level) {
                let wanted = Regex::new(&format!(r"{} Level\s*{level}\b", regex::escape(skill)))?;
                if !card.iter().any(|ln| wanted.is_match(&level_digits(&ln.text))) {
                    continue;
                }
            }
            let Some(buy) = card.iter().find(|ln| is_action_button(&ln.text, "Buy")) else {
                warn!("shop: no Buy button read on the card of {}", entry.name);
                self.keep_picture("buy_failed.png");
                continue;
            };
            // 2.5 s was not always enough: Slayer Loadout was "bought" eight times and never got.
            self.hold(buy, &format!("buy {}", entry.name), 4.0, true)?;
            if self.dry_run {
                return Ok(true);
            }
            pause(1.2);
            // Bought: the card leaves the page (purchased ones are hidden) or its buy limit goes up.
            let after = self.read_union(CARDS_X, 0.10, 1.0, 0.97)?;
            let same = after.iter().find(|ln| {
                (ln.cy() - limit.cy()).abs() < px(20.0)
                    && (ln.cx() - limit.cx()).abs() < px(60.0)
                    && ln.text.to_lowercase().contains("buy limit")
            });
            let still = after.iter().any(|ln| {
                similar(&ln.text, &entry.name) >= 0.85
                    && (ln.cx() - title.cx()).abs() < px(80.0)
                    && (ln.cy() - title.cy()).abs() < px(30.0)
            });
            let at: Vec<&str> = after
                .iter()
                .filter(|ln| (ln.cx() - limit.cx()).abs() < px(240.0) && 0 < ln.cy() - limit.cy() && ln.cy() - limit.cy() < px(455.0))
                .map(|ln| ln.text.as_str())
                .collect();
            let next = entry.skill.as_deref().zip(entry.level).is_some_and(|(s, l)| other_card(&at, s, l as i64));
            if still && !next && same.is_some_and(|s| SPACE.replace_all(&s.text, "") == SPACE.replace_all(&limit.text, "")) {
                warn!("shop: {} did not get bought (button held, nothing changed; card: {})", entry.name, card.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" | "));
                self.keep_picture("buy_failed.png"); // why: a requirement the card read missed, a red button, ...
                return Ok(false);
            }
            return Ok(true);
        }
        info!("shop: card for {} not found (titles: {})", entry.name, seen.join(", "));
        Ok(false)
    }

    /// Shop: find the card of an item for sale (no buy limit, e.g. "Normal Scarecrow") with the "Jump to"
    /// icons of the category, else by scrolling through it. The amounts are for the Buy Quantity set at
    /// the top (the card says "x100"). Clicks only open and scroll; nothing is bought here.
    pub fn shop_item(&mut self, category: &str, name: &str) -> Result<Option<ShopItem>> {
        if !self.open_shop_category(category, 0.8)? {
            return Ok(None);
        }
        let (jump_dx, jump_step) = (self.px(22.0)?, self.px(46.0)?);
        let head = self.read_union(0.22, 0.08, 0.60, 0.16)?;
        // "Jump to:" reads as "p to:" at UI scale 0.81: a short line ending in "to:" will do.
        let jump = find(&head, "Jump to", 0.7)
            .or_else(|| head.iter().find(|ln| JUMP_TO.is_match(&ln.text) && ln.text.chars().count() <= 9))
            .cloned();
        let (w, h) = self.win.size()?;
        let (sx, sy) = ((w as f64 * 0.60).trunc(), (h as f64 * 0.60).trunc());
        for k in -1..18 {
            match &jump {
                Some(j) if (0..5).contains(&k) => {
                    let x = j.x + j.w + jump_dx + k * jump_step;
                    let icon = Line { text: format!("jump {}", k + 1), x: x - 4, y: j.cy() - 4, w: 8, h: 8 };
                    self.click(&icon, "shop: jump to a section", 0.9, false)?;
                }
                _ if k >= 0 => {
                    // No (more) jump icons: scroll through the category instead, in small steps.
                    if k == 5 {
                        self.win.scroll(sx, sy, 30)?; // from the top
                    }
                    self.win.scroll(sx, sy, -3)?; // 5 notches skipped The Grain Mill
                    self.park_mouse()?;
                    pause(0.6);
                }
                _ => {}
            }
            if let Some(item) = self.shop_item_card(name)? {
                return Ok(Some(item));
            }
        }
        info!("shop: no card for {name} in {category}");
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_buttons_long_and_short() {
        assert!(is_action_button("Hold to Sell Items", "Sell Items"));
        assert!(is_action_button("Sell Items", "Sell Items"));
        assert!(!is_action_button("Sell Item", "Sell Items")); // the block header
        assert!(is_action_button("Buy", "Buy"));
        assert!(is_action_button("Hold to Buy", "Buy"));
        assert!(!is_action_button("Watered", "Water"));
    }

    #[test]
    fn level_digits_puts_zeros_back() {
        assert_eq!(level_digits("Farming Level 1O"), "Farming Level 10");
        assert_eq!(level_digits("Woodcutting Level IO"), "Woodcutting Level 10");
        assert_eq!(level_digits("Level O5"), "Level 05");
        assert_eq!(level_digits("Oak Log"), "Oak Log");
    }

    #[test]
    fn a_card_that_slid_into_place_is_another_one() {
        let next = ["+30 Bank Slots", "Description", "Mining Level 85", "658.13K / 250,000", "Buy"];
        assert!(other_card(&next, "Thieving", 85));
        assert!(!other_card(&next, "Mining", 85));
        assert!(!other_card(&["+30 Bank Slots", "M1ning Level 85"], "Mining", 85)); // a misread letter
        assert!(!other_card(&["+30 Bank Slots", "Buy"], "Thieving", 85)); // nothing read: no proof
    }

    #[test]
    fn gold_with_a_comma_for_a_point() {
        assert_eq!(gold_amount("20.2K"), Some(20_200));
        assert_eq!(gold_amount("20,2K"), Some(20_200));
        assert_eq!(gold_amount("152K"), Some(152_000));
        assert_eq!(gold_amount("1,234"), Some(1234));
        assert_eq!(gold_amount("1,234K"), Some(1_234_000));
    }

    #[test]
    fn runs_and_modes() {
        assert_eq!(runs(&[true, true, false, true, true, true], 2), vec![(0, 2), (3, 6)]);
        assert_eq!(runs(&[true, false, true], 2), vec![]);
        assert_eq!(mode(&[750, 5, 750, 5]), Some(750));
        assert_eq!(mode(&[]), None);
    }

    /// Two dark chips on a lighter background are found left to right.
    #[test]
    fn chips_are_found() {
        let mut img = RgbImage::from_pixel(200, 60, image::Rgb([70, 60, 50]));
        for (x0, x1) in [(10, 90), (110, 190)] {
            for y in 10..50 {
                for x in x0..x1 {
                    img.put_pixel(x, y, image::Rgb([5, 5, 5]));
                }
            }
        }
        assert_eq!(cost_chips(&img, 60, 33, 40), vec![(10, 10, 90, 50), (110, 10, 190, 50)]);
    }

    /// A chip cut off by the bottom of the strip is found from `cut_h` rows, and not at all by `cost_chips`.
    #[test]
    fn cut_chip_is_found() {
        let mut img = RgbImage::from_pixel(120, 40, image::Rgb([70, 60, 50]));
        for y in 20..40 {
            for x in 10..110 {
                img.put_pixel(x, y, image::Rgb([5, 5, 5]));
            }
        }
        assert_eq!(cost_chips(&img, 60, 33, 40), vec![]);
        assert_eq!(cost_chips_cut(&img, 60, 33, 18, 40), vec![(10, 20, 110, 40)]);
    }

    /// Text and an icon inside a chip do not split it into two rows.
    #[test]
    fn chip_with_content_is_one_box() {
        let mut img = RgbImage::from_pixel(200, 50, image::Rgb([70, 60, 50]));
        for y in 5..45 {
            for x in 10..190 {
                img.put_pixel(x, y, image::Rgb([5, 5, 5]));
            }
        }
        // Light glyphs and an icon across the middle rows, leaving little dark in them.
        for y in 17..33 {
            for x in 18..48 {
                img.put_pixel(x, y, image::Rgb([220, 180, 20]));
            }
            for x in 56..182 {
                if x % 4 != 0 {
                    img.put_pixel(x, y, image::Rgb([240, 240, 240]));
                }
            }
        }
        assert_eq!(cost_chips(&img, 60, 33, 40), vec![(10, 5, 190, 45)]);
    }

    #[test]
    fn icon_ends_where_the_gap_starts() {
        let mut chip = RgbImage::from_pixel(120, 34, image::Rgb([5, 5, 5]));
        for y in 5..29 {
            for x in 10..37 {
                chip.put_pixel(x, y, image::Rgb([220, 180, 20])); // icon
            }
            for x in 44..60 {
                chip.put_pixel(x, y, image::Rgb([255, 70, 10])); // digits, no gap wider than 3
            }
        }
        assert_eq!(chip_text_start(&chip), Some(44));
    }

    #[test]
    fn buy_limit_and_costs_lines_are_matched_loosely() {
        for text in ["Buy limit: 0/1", "Buy limit: O/ 1", "Buylirnit: 0/1"] {
            assert!(is_buy_limit(text), "{text}");
        }
        for text in ["Buy", "Hold to Buy", "Buy Quantity: 530", "Provides"] {
            assert!(!is_buy_limit(text), "{text}");
        }
        assert!(is_costs_head("Costs & Requirements"));
        assert!(is_costs_head("Costs & Requirernents"));
        assert!(!is_costs_head("Purchase Mining -> Rune Pickaxe Head in the"));
    }

    /// The chips crop the Python bot saved of The Grain Mill (1 / 750, 0 / 750, 0 / 750). Python reads
    /// [(1, None), (0, None), (0, 750)] here; the borrow of the common need fills the rest.
    #[test]
    fn grain_mill_chips() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/grain_chips.png");
        let img = image::open(&path).unwrap();
        let img = img.to_rgb8();
        let boxes = cost_chips(&img, 61, 33, 40);
        assert_eq!(boxes, vec![(80, 33, 168, 69), (172, 33, 260, 69), (264, 33, 352, 69)]);
        let ocr = Ocr::new().unwrap();
        let chips = read_chips(&ocr, &img, &boxes);
        assert_eq!(chips.iter().map(|c| c.0).collect::<Vec<_>>(), vec![Some(1), Some(0), Some(0)]);
        assert!(chips.iter().any(|c| c.1 == Some(750)), "{chips:?}");
    }
}
