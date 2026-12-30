//! Recipe pages, ported from `bot/game.py`: the shared frame of Cooking, Fletching, Runecrafting,
//! Crafting, Herblore and Smithing (categories left, cards in the middle, the selected recipe's panel
//! right with Create), the Sacrificial Anvil tick, and Firemaking's log list.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::{Rgb, RgbImage};
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget, py_round};
use regex::Regex;
use tracing::{debug, info, warn};

use crate::grid::first_max;
use crate::nav::PAGE_SETTLE;
use crate::small::{Ink, parse_amount, sentence_read, white_ink};
use crate::text::{find, find_vs, find_where, norm, same_item, similar};
use crate::Game;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(ICON_SCRAPS, r"^(?:\S{1,2}\s+)+");
re!(ICON_BEFORE_CAPITAL, r"^((?:\S{1,2}\s+)+)[A-Z]");
// OCR gives "unlocked: 3/7" too, and "Unlocked: 316" for "3 / 6". Asking for the capital and the slash left out whole
// categories, a different one on every look (Fletching without its Bows).
re!(UNLOCKED, r"(?i)unlocked\W*([\dO])");
re!(THREE_LETTERS, r"[A-Za-z]{3,}");
re!(SECTION_HEAD, r"^(?:\S{1,2}\s+)?[A-Z][A-Za-z' &]{3,}$");
re!(SECTION_WORD, r"Runes|Gear|Bars|Materials|Items|Arrows|Bows");
re!(TWO_H, r"\b[2Z]H\b");
re!(POTION_TIER, r"\s+P\s?[\dIl]+\s*-\s*[A-Z]$");
re!(PHASE_SECONDS, r"([\dOo]{1,3})[.,]([\dOo]{2})");
re!(NAME_CHARS, r"^[A-Za-z' ]{3,}$");
re!(CAMEL, r"[a-z][A-Z]");
re!(NOT_A_RECIPE, r"(?i)level|choose|recipe|unlock");
re!(XP_BADGE, r"\+\s*(\d+)\s*$");
re!(COUNT, r"([\d,.]+[KkM]?)\s*/\s*(\d+)");
re!(COUNT_FULL, r"^([\d,.]+[KkM]?)\s*/\s*(\d+)$");
// "1K/l": after the slash a lone l or I is a 1.
re!(COUNT_SOFT, r"([\d,.]+[KkM]?)\s*[/|]\s*(\d+|[lI]\b)");
re!(COUNT_PLAIN, r"^([\d,.]+[KkM]?)\s*/\s*(\d+)$");
re!(COUNT_LOOSE, r"^\s*([\d,]+)\s*[/|\\]?\s*[iIl1|/!]{1,3}\s*$");
re!(INPUT_NAME, r"^[A-Za-z][A-Za-z' ]{2,}$");
re!(COOKING_LEVEL, r"(?i)Cooking Level\s*(\d+)");
re!(NOT_FOOD, r"(?i)cooking|level|choose|recipe|food|proteins|unlock");
re!(HEALS_LABEL, r"(?i)^heals\s*for\s*[:.;,]?$");
re!(HEALS_VALUE, r"^\+\s*(\d+)$");
re!(HEALS, r"(?i)heals\s*for\s*[:.;,]?\s*\+?\s*(\d+)");
re!(AMOUNT_ONLY, r"^[\d,.]+\s*[KkMm]?$");
re!(FIREMAKING_LEVEL, r"(?i)Firemaking Level\s*(\d+)");
re!(NOT_A_LOG, r"(?i)choose|recipe|firemaking|level|^logs$|lanterns");
re!(INTERVAL, r"(\d+)[.,](\d{2})\s*s\b");

/// The recipe named `name`: the best match, with the same first and last word. "Studded Leather Boots" scores
/// 0.86 against "Studded Leather Body": the first match above the cut made Boots for the Body slot, twice.
pub fn best_recipe(recipes: Vec<Recipe>, name: &str) -> Option<Recipe> {
    let last = |s: &str| s.split_whitespace().last().unwrap_or("").to_lowercase();
    recipes
        .into_iter()
        .filter(|r| crate::text::same_item(&r.name, name, 0.85) && crate::text::similar(&last(&r.name), &last(name)) >= 0.75)
        .max_by(|a, b| crate::text::similar(&a.name, name).total_cmp(&crate::text::similar(&b.name, name)))
}

/// One recipe card.
#[derive(Debug, Clone)]
pub struct Recipe {
    pub name: String,
    pub category: String,
    pub line: Line,
    /// Ingredient pieces in the bank ("have" of have / need; only the first ingredient is read).
    pub raw: i64,
    /// HP per piece; None = not food.
    pub heals: Option<i64>,
    /// Cooked pieces in the bank.
    pub stock: Option<i64>,
    /// Ingredient pieces one make takes ("need" of have / need).
    pub need: i64,
    /// The card only shows after scrolling the recipe list down.
    pub below: bool,
    /// Skill xp per make ("+3" top right of the card).
    pub xp: Option<i64>,
}

impl Recipe {
    pub fn new(name: &str, category: &str, line: Line, raw: i64) -> Self {
        Self { name: name.into(), category: category.into(), line, raw, heals: None, stock: None, need: 1, below: false, xp: None }
    }
}

/// What the recipe pages learned (the Python fields on `Game`).
#[derive(Debug, Clone)]
pub struct RecipeMemory {
    /// Levels of locked Cooking recipes seen on the last survey (the lowest is the next unlock).
    pub cooking_locked: BTreeSet<u32>,
    pub firemaking_locked: BTreeSet<u32>,
    /// Seconds per log, read from the Firemaking page.
    pub burn_interval: f64,
    /// May the next Smithing create run with the Sacrificial Anvil on?
    pub anvil_want: bool,
    /// Inputs of the last `make_count`: item -> pieces in the bank.
    pub last_inputs: BTreeMap<String, i64>,
}

impl Default for RecipeMemory {
    fn default() -> Self {
        Self {
            cooking_locked: BTreeSet::new(),
            firemaking_locked: BTreeSet::new(),
            burn_interval: 4.0,
            anvil_want: false,
            last_inputs: BTreeMap::new(),
        }
    }
}

/// Left edge of the names in the two card columns, left of the right end of a section's bar (reference px). As shares of
/// the frame's width they held at one UI scale only: at 0.915 "Slayer Potion" was read as "iyer Potion".
const POTION_COLUMNS: [f64; 2] = [687.0, 294.0];

/// Lines with the icon scraps in front taken off ("0 Trout" -> "Trout"), same place.

/// The tier code of a potion the way OCR may read it: "Magic Potion PI-A" gives "1A"; None without one.
pub fn potion_tier(name: &str) -> Option<String> {
    let m = POTION_TIER.find(name.trim())?;
    let code: String = m.as_str().chars().filter(char::is_ascii_alphanumeric).skip(1).collect();
    Some(code.replace(['I', 'l'], "1"))
}

/// May this line be the card of `name`? Tiers of one potion differ by a letter ("Mining Potion P2-B" was clicked for
/// P1-A), and a line without a tier is no card of a tier: the click on "Magic Potion" selected nothing and Create
/// went on with the potion made before.
fn same_tier(line: &str, name: &str) -> bool {
    potion_tier(name).is_none_or(|t| potion_tier(line).as_ref() == Some(&t))
}

/// Leave out a potion read without its tier when the same potion was read with one.
fn drop_untiered(recipes: &mut Vec<Recipe>) {
    let bare = |n: &str| norm(&POTION_TIER.replace(n, ""));
    let tiered: Vec<String> = recipes.iter().filter(|r| potion_tier(&r.name).is_some()).map(|r| bare(&r.name)).collect();
    recipes.retain(|r| potion_tier(&r.name).is_some() || !tiered.contains(&norm(&r.name)));
}

fn named(lines: &[Line]) -> Vec<Line> {
    lines.iter().map(|ln| Line { text: ICON_SCRAPS.replace(&ln.text, "").into_owned(), ..ln.clone() }).collect()
}

/// Python's `str.isupper`: at least one cased letter and no lower case one.
fn is_upper(s: &str) -> bool {
    s.chars().any(|c| c.is_alphabetic() && c.is_uppercase()) && !s.chars().any(|c| c.is_lowercase())
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds));
}

/// Bright green pixels of a button (Create, Plant): green well above red and blue.
fn is_green(p: &Rgb<u8>) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    g > 80 && g > r + 50 && g > b + 50
}

/// Connected areas (8-connected) of `mask` inside `(x0, y0, w, h)`: (x, y, w, h, area) relative to the
/// region, as OpenCV's `connectedComponentsWithStats` gives them.
fn components(img: &RgbImage, x0: u32, y0: u32, w: u32, h: u32, mask: impl Fn(&Rgb<u8>) -> bool) -> Vec<(i32, i32, i32, i32, i32)> {
    let (w, h) = (w as usize, h as usize);
    let mut on = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            on[y * w + x] = mask(img.get_pixel(x0 + x as u32, y0 + y as u32));
        }
    }
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !on[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut minx, mut miny, mut maxx, mut maxy, mut area) = (usize::MAX, usize::MAX, 0, 0, 0i32);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            (minx, miny, maxx, maxy) = (minx.min(x), miny.min(y), maxx.max(x), maxy.max(y));
            area += 1;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if on[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        out.push((minx as i32, miny as i32, (maxx - minx + 1) as i32, (maxy - miny + 1) as i32, area));
    }
    out
}

/// Pixel region of fractions of the image: (x0, y0, x1, y1), as Python's `int(rx * w)`.
fn pixels(img: &RgbImage, rx0: f64, ry0: f64, rx1: f64, ry1: f64) -> (u32, u32, u32, u32) {
    let (w, h) = (img.width() as f64, img.height() as f64);
    ((rx0 * w) as u32, (ry0 * h) as u32, ((rx1 * w) as u32).min(img.width()), ((ry1 * h) as u32).min(img.height()))
}

/// "Heals for: +275" in the recipe panel. OCR can split it in two, label and number (UI scale 0.988): Sea Bream then
/// counted as no food at all and was not cooked with a hundred raw ones in the bank.
fn panel_heals(lines: &[Line]) -> Option<i64> {
    if let Some(n) = lines.iter().rev().find_map(|l| HEALS.captures(&l.text)).and_then(|m| m[1].parse().ok()) {
        return Some(n);
    }
    let label = lines.iter().find(|l| HEALS_LABEL.is_match(l.text.trim()))?;
    lines
        .iter()
        .filter(|l| (l.cy() - label.cy()).abs() <= label.h && l.x >= label.x + label.w / 2 && l.x - (label.x + label.w) < label.w)
        .find_map(|l| HEALS_VALUE.captures(l.text.trim()).and_then(|m| m[1].parse().ok()))
}

impl<S: FrameSource> Game<S> {
    /// The "have / need" on a recipe card's item icon, just below the recipe name.
    pub fn count_below(&mut self, lines: &[Line], name: &Line) -> Result<Option<(i64, i64)>> {
        let img = self.frame()?;
        let (p40, p84, p14) = (self.px(40.0)?, self.px(84.0)?, self.px(14.0)?);
        // First the soft read (see `sentence_read`): hard-mask reads turned "93 / 1" into "9331", and the
        // bot then smelted at 93 ore against a rule of 200.
        let (y0, x0) = ((name.y + p40).max(0), (name.x - p14).max(0));
        if let Some(ink) = Ink::from_crop(&img, x0, y0, name.x + p84 - x0, name.y + p84 - y0, white_ink) {
            let soft = sentence_read(&self.ocr, &ink).unwrap_or_default().replace(['O', 'o'], "0");
            if let Some(hit) = COUNT_SOFT.captures(&soft)
                && let Some(have) = parse_amount(&hit[1])
            {
                return Ok(Some((have, hit[2].parse().unwrap_or(1))));
            }
        }
        // A cleaned crop of that spot reads small white digits best; one read is not enough ("509 / 1"
        // came back as "509M" at one scale and right at the next): the first read that parses.
        let (p10, p48, p90, p30) = (self.px(10.0)?, self.px(48.0)?, self.px(90.0)?, self.px(30.0)?);
        let reads = self.white_text_reads(&img, name.x - p10, name.y + p48, p90, p30)?;
        if let Some(m) = reads.iter().find_map(|t| COUNT.captures(t)) {
            return Ok(Some((parse_amount(&m[1]).unwrap_or(0), m[2].parse().unwrap_or(1))));
        }
        // As it is on screen, at a few spots and scales: the first count read twice. At UI scale 0.73 the cleaned
        // reads gave nothing for "1K / 1" under Mind Rune, and the step was skipped with 1,399 essence in the bank.
        let mut plain: Vec<(i64, i64)> = Vec::new();
        let frame: &RgbImage = &img;
        'plain: for (dx, dy) in [(0.0, 48.0), (4.0, 48.0), (10.0, 52.0)] {
            let (x, y) = ((name.x - self.px(dx)?).max(0) as u32, (name.y + self.px(dy)?).max(0) as u32);
            let (cw, ch) = (self.px(70.0)? as u32, p30 as u32);
            if x + cw > frame.width() || y + ch > frame.height() {
                continue;
            }
            let crop = image::imageops::crop_imm(frame, x, y, cw, ch).to_image();
            for scale in [2.0, 3.0, 4.0] {
                let text = self.ocr.read(&crop, None, scale)?.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
                let Some(c) = COUNT_PLAIN.captures(text.trim()) else { continue };
                let (Some(have), Ok(need)) = (parse_amount(&c[1]), c[2].parse::<i64>()) else { continue };
                if plain.contains(&(have, need)) {
                    plain = vec![(have, need)];
                    break 'plain;
                }
                plain.push((have, need));
            }
        }
        if let [hit] = plain.as_slice() {
            return Ok(Some(*hit));
        }
        // "35/1" is often read as "35 il" or "35 l1": digits, then junk that stands for "/1".
        for text in &reads {
            if let Some(loose) = COUNT_LOOSE.captures(text) {
                return Ok(loose[1].replace(',', "").parse().ok().map(|n| (n, 1)));
            }
        }
        let (p150, p120) = (self.px(150.0)?, self.px(120.0)?);
        let near = lines
            .iter()
            .filter(|c| {
                COUNT_FULL.is_match(c.text.trim())
                    && (c.cx() - name.cx()).abs() < p150
                    && 0 < c.cy() - name.cy()
                    && c.cy() - name.cy() < p120
            })
            .min_by_key(|c| c.cy() - name.cy());
        Ok(near.and_then(|c| COUNT_FULL.captures(c.text.trim())).map(|m| (parse_amount(&m[1]).unwrap_or(0), m[2].parse().unwrap_or(1))))
    }

    /// Every reading of a small light text: cleaned at two thresholds and three scales, then plain.
    pub(crate) fn white_text_reads(&mut self, img: &RgbImage, x: i32, y: i32, w: i32, h: i32) -> Result<Vec<String>> {
        let (x0, y0) = (x.max(0) as u32, y.max(0) as u32);
        let (x1, y1) = (((x + w).max(0) as u32).min(img.width()), ((y + h).max(0) as u32).min(img.height()));
        if x1 <= x0 || y1 <= y0 {
            return Ok(Vec::new());
        }
        let crop = image::imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0).to_image();
        let mut out = Vec::new();
        for threshold in [170u8, 150] {
            let clean = RgbImage::from_fn(crop.width(), crop.height(), |cx, cy| {
                let p = crop.get_pixel(cx, cy);
                if p[0].min(p[1]).min(p[2]) > threshold { Rgb([0, 0, 0]) } else { Rgb([255, 255, 255]) }
            });
            for scale in [2.0, 4.0, 3.0] {
                let s = self.ocr_scale(scale)?;
                let text = self.ocr.read(&clean, None, s)?.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
                if !text.is_empty() {
                    out.push(text);
                }
            }
        }
        let s = self.ocr_scale(3.0)?;
        let text = self.ocr.read(&crop, None, s)?.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            out.push(text);
        }
        Ok(out)
    }

    /// Text of every bright green button in the region, each read on its own. White bold text on a
    /// bright green button is missed by page-wide OCR at every scale; cut out on its own it reads fine.
    pub fn green_buttons(&mut self, rx0: f64, ry0: f64, rx1: f64, ry1: f64) -> Result<Vec<Line>> {
        let img = self.frame()?;
        let (x0, y0, x1, y1) = pixels(&img, rx0, ry0, rx1, ry1);
        let (p60, p18, p70) = (self.px(60.0)?, self.px(18.0)?, self.px(70.0)?);
        let mut out = Vec::new();
        for (bx, by, bw, bh, area) in components(&img, x0, y0, x1 - x0, y1 - y0, is_green) {
            if bw < p60 || bh < p18 || bh > p70 || (area as f64) < (bw * bh) as f64 * 0.4 {
                continue;
            }
            for scale in [1.0, 1.5] {
                let found = self.ocr.read(&img, Some((x0 as i32 + bx, y0 as i32 + by, bw, bh)), scale)?;
                if !found.is_empty() {
                    let text = found.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ").trim().to_string();
                    out.push(Line { text, x: x0 as i32 + bx, y: y0 as i32 + by, w: bw, h: bh });
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Is this category the one open? Its name sits as a label above the recipe cards.
    pub fn category_shown(&mut self, category: &str) -> Result<bool> {
        Ok(find(&self.read_union(0.20, 0.03, 0.60, 0.14)?, category, 0.85).is_some())
    }

    /// The recipe panel's Create button. White on bright green is often missed by page OCR.
    pub fn create_button(&mut self) -> Result<Option<Line>> {
        if let Some(create) = find(&self.read(0.57, 0.70, 0.80, 0.98, 1.0)?, "Create", 0.8) {
            return Ok(Some(create.clone()));
        }
        if let Some(create) = find(&self.green_buttons(0.50, 0.70, 0.90, 0.99)?, "Create", 0.8) {
            return Ok(Some(create.clone()));
        }
        // Not even read cut out on its own: the one wide bright green button at the bottom is Create.
        let img = self.frame()?;
        let (x0, y0, x1, y1) = pixels(&img, 0.50, 0.70, 0.90, 0.99);
        let (p150, p18, p70) = (self.px(150.0)?, self.px(18.0)?, self.px(70.0)?);
        let wide: Vec<_> = components(&img, x0, y0, x1 - x0, y1 - y0, is_green)
            .into_iter()
            .filter(|&(_, _, bw, bh, area)| bw >= p150 && p18 <= bh && bh <= p70 && area as f64 >= (bw * bh) as f64 * 0.4)
            .collect();
        Ok(match wide.as_slice() {
            [(bx, by, bw, bh, _)] => Some(Line { text: "Create".into(), x: x0 as i32 + bx, y: y0 as i32 + by, w: *bw, h: *bh }),
            _ => None,
        })
    }

    /// The lines of the category column, without what the icons read as ("e/' Javelins").
    fn category_lines(&mut self) -> Result<Vec<Line>> {
        let mut lines = self.read_union(0.10, 0.08, 0.335, 0.96)?;
        for ln in &mut lines {
            ln.text = bare_category(&ln.text);
        }
        Ok(lines)
    }

    /// A category in the left column.
    fn find_category(&mut self, category: &str) -> Result<Option<Line>> {
        Ok(find(&self.category_lines()?, &bare_category(category), 0.85).cloned())
    }

    /// Categories in the left column that have something unlocked ("Arrows / Unlocked: 3 / 11").
    pub fn recipe_categories(&mut self) -> Result<Vec<String>> {
        let mut lines = self.category_lines()?;
        lines.sort_by_key(|l| l.cy());
        let (p110, p11, p45, p27) = (self.px(110.0)?, self.px(11.0)?, self.px(45.0)?, self.px(27.0)?);
        let mut out: Vec<String> = Vec::new();
        for ln in &lines {
            let Some(m) = UNLOCKED.captures(&ln.text) else { continue };
            if matches!(&m[1], "0" | "O" | "o") {
                continue;
            }
            // The name stands right above, in the same column. At a small UI scale the recipe cards reach into this read:
            // "Mitt" (Mithril Bolts) was clicked for the category Bolts.
            let names = lines.iter().filter(|n| {
                0 < ln.cy() - n.cy()
                    && ln.cy() - n.cy() < p110
                    && n.x < ln.x + ln.w
                    && n.x + n.w > ln.x
                    && n.h >= p11
                    && !n.text.to_lowercase().contains("unlocked")
                    && THREE_LETTERS.is_match(&n.text)
            });
            // A long name wraps over two lines ("Intermediate Wizard" / "Gear"): the first is enough to click.
            if let Some(best) = first_max(names, |n| (n.cy() > ln.cy() - p45, -(ln.cy() - n.cy() - p27).abs())) {
                let name = best.text.trim().to_string();
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        Ok(out)
    }

    /// The black bar of a section ("Magic Potion"): its right end, and whether it is collapsed (the arrow there is "<"
    /// instead of "v"). None = this line is no section bar.
    fn section_bar(&mut self, img: &RgbImage, line: &Line) -> Result<Option<(i32, bool)>> {
        let (w, h) = (img.width() as i32, img.height() as i32);
        let (p12, half, p18) = (self.px(14.0)?, self.px(12.0)?, self.px(21.0)?);
        let (cy, start) = (line.cy(), line.x + line.w + half);
        if cy - p18 < 0 || cy + p18 >= h {
            return Ok(None);
        }
        let min = |x: i32, y: i32| *img.get_pixel(x as u32, y as u32).0.iter().min().unwrap();
        let max = |x: i32, y: i32| *img.get_pixel(x as u32, y as u32).0.iter().max().unwrap();
        // The bar is pure black, a card is dark grey. Follow it to its end, over the white arrow.
        let (mut end, mut lit) = (start, Vec::new());
        for x in start..w {
            let black = (cy - half..cy + half).filter(|&y| max(x, y) <= 10).count() as i32;
            let white: Vec<(i32, i32)> = (cy - p18..cy + p18).filter(|&y| min(x, y) > 200).map(|y| (x, y)).collect();
            if black * 10 >= 2 * half * 7 || !white.is_empty() {
                end = x;
                lit.extend(white);
            } else if x - end > p12 {
                break;
            }
        }
        lit.retain(|p| p.0 > end - self.px(35.0).unwrap_or(30));
        if end - start < self.px(120.0)? {
            return Ok(None);
        }
        let span = |v: Vec<i32>| v.iter().max().zip(v.iter().min()).map_or(0, |(a, b)| a - b + 1);
        let (sw, sh) = (span(lit.iter().map(|p| p.0).collect()), span(lit.iter().map(|p| p.1).collect()));
        Ok((lit.len() >= 15 && sw.max(sh) <= self.px(30.0)?).then_some((end, sh > sw)))
    }

    /// The potion cards under the open sections that the page read missed, each name read on its own: the read of the
    /// whole list left out a full row ("Mining Potion P1-A" and "P2-A") at every scale. Also the left edges of the names in
    /// the two columns, when a section's bar shows.
    fn missed_potions(&mut self, lines: &[Line]) -> Result<(Vec<Line>, Option<[i32; 2]>)> {
        let img = self.frame()?;
        let mut ends: Vec<i32> = Vec::new();
        let mut heads: Vec<Line> = Vec::new();
        for ln in named(lines).into_iter().filter(|l| l.text.trim_end().ends_with("Potion")) {
            if let Some((end, collapsed)) = self.section_bar(&img, &ln)? {
                ends.push(end);
                heads.push(ln.clone());
                if collapsed {
                    heads.last_mut().unwrap().text.clear(); // only marks where the section above ends
                }
            }
        }
        heads.sort_by_key(Line::cy);
        ends.sort_unstable();
        let Some(&end) = ends.get(ends.len() / 2) else { return Ok((Vec::new(), None)) };
        let columns = [end - self.px(POTION_COLUMNS[0])?, end - self.px(POTION_COLUMNS[1])?];
        let card = self.px(271.0)?;
        let (first, pitch, p14, p24, p8) = (self.px(56.0)?, self.px(114.0)?, self.px(16.0)?, self.px(28.0)?, self.px(8.0)?);
        let mut out = Vec::new();
        for (i, head) in heads.iter().enumerate().filter(|(_, h)| !h.text.is_empty()) {
            let end = heads.get(i + 1).map_or(img.height() as i32 - pitch, Line::cy);
            for row in 0..3 {
                let cy = head.cy() + first + row * pitch;
                if cy + p24 > end {
                    break;
                }
                for x in columns {
                    if lines.iter().any(|l| (l.cy() - cy).abs() < p14 && (l.x - x).abs() < p24) {
                        continue; // read, or a locked card
                    }
                    let (cw, ch) = (card, 2 * p14);
                    for scale in [2.0, 3.0, 4.0] {
                        let s = self.ocr_scale(scale)?;
                        let read = self.ocr.read(&img, Some((x - p8, cy - p14, cw, ch)), s)?;
                        let hit = read.into_iter().find(|l| {
                            potion_tier(&l.text).is_some() && similar(&POTION_TIER.replace(l.text.trim(), ""), head.text.trim()) >= 0.85
                        });
                        if let Some(hit) = hit {
                            // The section names the potion, the card only its tier.
                            let tier = POTION_TIER.find(hit.text.trim()).map_or(String::new(), |m| m.as_str().trim().to_string());
                            out.push(Line { text: format!("{} {tier}", head.text.trim()), ..hit });
                            break;
                        }
                    }
                }
            }
        }
        Ok((out, Some(columns)))
    }

    fn recipes_on_screen(&mut self, category: &str) -> Result<Vec<Recipe>> {
        let mut lines = self.read_union(0.24, 0.12, 0.57, 0.95)?;
        let (missed, columns) = self.missed_potions(&lines)?;
        lines.extend(missed);
        let p12 = self.px(14.0)?;
        let (p40, p11, p14, p300) = (self.px(40.0)?, self.px(11.0)?, self.px(14.0)?, self.px(300.0)?);
        let mut order: Vec<&Line> = lines.iter().collect();
        order.sort_by_key(|l| (py_round(l.cy() as f64 / p40 as f64), l.cx()));
        let mut recipes = Vec::new();
        for name in order {
            // "2H" is the one digit a recipe name holds ("Copper 2H Sword"); OCR may read it "ZH".
            let text = TWO_H.replace_all(name.text.trim(), "2H").into_owned();
            let plain = POTION_TIER.replace(&text.replace("2H", "TwoH"), "").into_owned(); // "Mining Potion P1-A"
            let first = text.split_whitespace().next().unwrap_or("");
            if name.h < p11
                || !NAME_CHARS.is_match(&plain)
                || first.chars().count() < 2 // a section header read with its icon: "O Secondary Runes"
                || (is_upper(&text) && text.chars().count() > 3)
                || CAMEL.is_match(&text) // icon scraps: "LIKLIJ", "klKLIJ"
                || NOT_A_RECIPE.is_match(&text)
            {
                continue;
            }
            // Locked cards and section headers have no count.
            let (have, need) = match self.count_below(&lines, name)? {
                Some(count) => count,
                // A card with its tier in a card's own place is unlocked, also when its count does not read ("3K / 1"
                // on the green card of Melee Potion): the save knows what is there.
                None if potion_tier(&text).is_some() && columns.iter().flatten().any(|c| (name.x - c).abs() <= p12) => (1, 1),
                None => continue,
            };
            // "111 +3": the bar icon reads as "111"; the nearest badge to the right is this card's.
            let badge = lines
                .iter()
                .filter(|l| (l.cy() - name.cy()).abs() < p14 && 0 < l.cx() - name.cx() && l.cx() - name.cx() < p300 && XP_BADGE.is_match(&l.text))
                .min_by_key(|l| l.cx() - name.cx());
            let mut r = Recipe::new(&text, category, Line { text: text.clone(), ..name.clone() }, have);
            r.need = need;
            r.xp = badge.and_then(|b| XP_BADGE.captures(&b.text)).and_then(|m| m[1].parse().ok());
            recipes.push(r);
        }
        Ok(recipes)
    }

    /// A card by its exact name on the cards' part of the page (icon scraps taken off).
    pub(crate) fn find_named_card(&mut self, name: &str) -> Result<Option<Line>> {
        Ok(find(&named(&self.read_union(0.24, 0.12, 0.57, 0.95)?), name, 0.85).cloned())
    }

    /// A recipe card by name. At small UI scales a long name wraps ("Headless" / "Arrows") and is read
    /// whole one time and cut the next: a card whose name starts with the other counts too.
    fn find_card(&mut self, name: &str) -> Result<Option<Line>> {
        let mut lines = self.read_union(0.24, 0.12, 0.62, 0.95)?;
        if potion_tier(name).is_some() {
            let (missed, _) = self.missed_potions(&lines)?;
            lines.extend(missed);
        }
        let mut lines = named(&lines);
        lines.retain(|ln| same_tier(&ln.text, name));
        if let Some(hit) = find_where(&lines, name, 0.85, |ln| same_item(&ln.text, name, 0.85)) {
            return Ok(Some(hit.clone()));
        }
        let key = norm(name);
        Ok(lines
            .iter()
            .find(|ln| {
                let t = norm(&ln.text);
                t.chars().count() >= 5 && key.chars().count() >= 5 && (t.starts_with(&key) || key.starts_with(&t))
            })
            .cloned())
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    fn scroll_recipes(&mut self, notches: i32, settle: f64) -> Result<()> {
        let (w, h) = self.win.size()?;
        self.win.scroll((w as f64 * 0.40).trunc(), (h as f64 * 0.60).trunc(), notches)?;
        self.park_mouse()?;
        pause(settle);
        Ok(())
    }

    /// Open every collapsed section on screen; the game remembers them. A click on the name of a section closes it: the
    /// Magic, Resilience and Cooking Potion were out of sight for days after the bot took their bars for cards.
    fn open_sections(&mut self, skill: &str) -> Result<()> {
        let lines = named(&self.read_union(0.24, 0.12, 0.57, 0.95)?);
        let img = self.frame()?;
        let mut closed = Vec::new();
        for ln in lines {
            if self.section_bar(&img, &ln)?.is_some_and(|(_, shut)| shut) && !closed.iter().any(|c: &Line| (c.cy() - ln.cy()).abs() < ln.h) {
                closed.push(ln);
            }
        }
        closed.sort_by_key(|l| std::cmp::Reverse(l.cy())); // bottom first: the positions above stay
        for head in &closed {
            self.click(head, &format!("{skill}: open section {}", head.text.trim()), 0.6, false)?;
        }
        Ok(())
    }

    /// Unlocked recipes of one category (page open) with the first ingredient's have / need.
    pub fn category_recipes(&mut self, skill: &str, category: &str) -> Result<Vec<Recipe>> {
        if let Some(cat) = self.find_category(category)? {
            self.click(&cat, &format!("{skill} category {category}"), PAGE_SETTLE, false)?;
        } else if !self.category_shown(category)? {
            debug!("{skill}: category {category} not found");
            return Ok(Vec::new());
        }
        self.open_sections(skill)?;
        let mut recipes = self.recipes_on_screen(category)?;
        if recipes.is_empty() {
            // Collapsible sections ("Elemental Runes" under Standard Runes) show no card when collapsed.
            let p18 = self.px(18.0)?;
            let mut heads: Vec<Line> = self
                .read_union(0.24, 0.12, 0.57, 0.60)?
                .into_iter()
                .filter(|ln| {
                    ln.h >= p18 && similar(&ln.text, category) < 0.8 && SECTION_HEAD.is_match(ln.text.trim()) && SECTION_WORD.is_match(&ln.text)
                })
                .collect();
            heads.sort_by_key(|l| std::cmp::Reverse(l.cy())); // bottom first: the positions above stay
            for head in heads.iter().take(4) {
                self.click(head, &format!("{skill}: open section {}", head.text.trim()), 0.6, false)?;
            }
            if !heads.is_empty() {
                recipes = self.recipes_on_screen(category)?;
                info!("{skill}: opened {} collapsed sections in {category}, {} recipes", heads.len(), recipes.len());
            }
        }
        // Long categories go on below the fold: scroll once and add what shows up, then scroll back so the
        // first cards are where `create_recipe` looks.
        let mut down = 0;
        for _ in 0..4 {
            self.scroll_recipes(-6, 0.5)?;
            down += 6;
            self.open_sections(skill)?;
            let more: Vec<Recipe> = self.recipes_on_screen(category)?;
            let seen: BTreeSet<String> = recipes.iter().map(|r| r.name.clone()).collect();
            let before = recipes.len();
            recipes.extend(more.into_iter().filter(|r| !seen.contains(&r.name)).map(|mut r| {
                r.below = true;
                r
            }));
            if recipes.len() == before {
                break;
            }
        }
        self.scroll_recipes(down, 0.4)?;
        drop_untiered(&mut recipes);
        Ok(recipes)
    }

    /// The recipes of all categories (page open), in the order of the page. One look at the list can miss a category, so
    /// it is read again at the end, with another category open, and what was missed is visited then.
    pub fn every_category(&mut self, skill: &str) -> Result<Vec<Recipe>> {
        let mut names = self.recipe_categories()?;
        if names.is_empty() {
            names = self.recipe_categories()?; // a second look if the first was empty
        }
        let mut found = Vec::new();
        for category in &names {
            found.extend(self.category_recipes(skill, category)?);
        }
        let missed = missed_categories(&names, &self.recipe_categories()?);
        for (_, category) in &missed {
            let seen: BTreeSet<String> = found.iter().map(|r: &Recipe| r.name.clone()).collect();
            let more = self.category_recipes(skill, category)?;
            info!("{skill}: category {category} was missing from the first read");
            found.extend(more.into_iter().filter(|r| !seen.contains(&r.name)));
        }
        for (at, category) in missed {
            names.insert(at.min(names.len()), category);
        }
        found.sort_by_key(|r| names.iter().position(|n| *n == r.category));
        Ok(found)
    }

    /// Every unlocked recipe of a skill, category by category, in reading order.
    pub fn survey_recipes(&mut self, skill: &str, categories: Option<&[String]>) -> Result<Vec<Recipe>> {
        if !self.open_skill(skill)? {
            return Ok(Vec::new());
        }
        let found = match categories {
            Some(names) if !names.is_empty() => {
                let mut found = Vec::new();
                for category in names {
                    found.extend(self.category_recipes(skill, category)?);
                }
                found
            }
            _ => self.every_category(skill)?,
        };
        let list: Vec<String> = found.iter().map(|r| format!("{} {}/{}", r.name, r.raw, r.need)).collect();
        info!("{skill} recipes: {}", if list.is_empty() { "none read".into() } else { list.join(", ") });
        Ok(found)
    }

    /// Select a recipe (its page open) and press Create.
    pub fn create_recipe(&mut self, skill: &str, recipe: &Recipe) -> Result<bool> {
        if let Some(cat) = self.find_category(&recipe.category)? {
            self.click(&cat, &format!("{skill} category {}", recipe.category), PAGE_SETTLE, false)?;
        }
        // Not on screen: the list keeps the scroll of the last recipe, so go to the top first and then down in the
        // survey's steps. Down first and then back to the top in one go skipped the part right above ("Hunting Potion").
        let mut card = self.find_card(&recipe.name)?;
        for notches in [36, -6, -6, -6, -6] {
            if card.is_some() {
                break;
            }
            self.scroll_recipes(notches, 0.5)?;
            card = self.find_card(&recipe.name)?;
        }
        let Some(card) = card else {
            warn!("{skill}: recipe {} not found", recipe.name);
            return Ok(false);
        };
        self.click(&card, &format!("select {}", recipe.name), PAGE_SETTLE, false)?;
        if skill == "Smithing" {
            let want = self.recipes.anvil_want;
            if self.set_anvil(want)? == Some(false) && !want {
                warn!("smithing: Sacrificial Anvil may be on - {} not made", recipe.name);
                return Ok(false); // never make bars or gear with the anvil on: they would be destroyed
            }
        }
        let Some(create) = self.create_button()? else {
            warn!("{skill}: Create button not found");
            return Ok(false);
        };
        self.click(&create, &format!("{skill}: make {}", recipe.name), PAGE_SETTLE, true)?;
        Ok(true)
    }
}

/// A category name without the scraps its icon reads as: "J) Smelting", "e/' Javelins", "A Rings".
fn bare_category(text: &str) -> String {
    let letters = |w: &str| w.chars().filter(|c| c.is_alphabetic()).count();
    let words: Vec<&str> = text.split_whitespace().skip_while(|w| letters(w) < 3).collect();
    if words.is_empty() { text.trim().to_string() } else { words.join(" ") }
}

/// The categories in `again` that `first` does not have, with their place in the list.
fn missed_categories(first: &[String], again: &[String]) -> Vec<(usize, String)> {
    let new = |(_, n): &(usize, &String)| !first.iter().any(|f| similar(f, n) >= 0.85);
    again.iter().enumerate().filter(new).map(|(i, n)| (i, n.clone())).collect()
}

/// Seconds of a potion phase as OCR gives them ("22.27s", "67.505"): two decimals, whatever stands for the "s" after it.
fn phase_seconds(text: &str) -> Option<f64> {
    let m = PHASE_SECONDS.captures(text)?;
    format!("{}.{}", &m[1], &m[2]).replace(['O', 'o'], "0").parse().ok() // "54.oos" at UI scale 0.78
}

impl<S: FrameSource> Game<S> {
    /// Seconds one batch of the selected potion takes (Preparing + Heating + Stirring + bottling), from the recipe
    /// panel. None when one of the phases does not read.
    pub fn potion_batch_seconds(&mut self) -> Result<Option<f64>> {
        let lines = self.read_union(0.59, 0.10, 0.765, 0.45)?;
        let mut total = 5.0; // bottling: ten times half a second
        for phase in ["Preparing", "Heating", "Stirring"] {
            let Some(label) = lines.iter().find(|l| l.text.split([':', ' ']).any(|w| similar(w, phase) >= 0.8)) else {
                return Ok(None);
            };
            let row = lines.iter().filter(|l| (l.cy() - label.cy()).abs() < label.h.max(8));
            let Some(s) = row.filter_map(|l| phase_seconds(&l.text)).next() else { return Ok(None) };
            total += s;
        }
        Ok((10.0..=600.0).contains(&total).then_some(total))
    }

    /// (the checkbox, ticked) of "Use Sacrificial Anvil" in the recipe panel; None when not shown.
    pub fn anvil_box(&mut self) -> Result<Option<(Line, bool)>> {
        let lines = self.read_union(0.545, 0.70, 0.82, 0.98)?;
        let Some(label) = find(&lines, "Use Sacrificial Anvil", 0.8).cloned() else { return Ok(None) };
        let img = self.frame()?;
        let (p14, p10, p340, p32) = (self.px(14.0)?, self.px(10.0)?, self.px(340.0)?, self.px(32.0)?);
        let (y0, y1) = (label.cy() - p14, label.cy() + p14);
        let x0 = label.x + label.w + p10;
        let x1 = (x0 + p340).min(img.width() as i32);
        let (by0, by1) = (y0.max(0), y1.min(img.height() as i32));
        if x1 <= x0 || by1 <= by0 {
            return Ok(None);
        }
        let (bw, bh) = ((x1 - x0) as usize, (by1 - by0) as usize);
        let band: Vec<i32> = (0..bh)
            .flat_map(|y| (0..bw).map(move |x| (x, y)))
            .map(|(x, y)| {
                let p = img.get_pixel((x0 + x as i32) as u32, (by0 + y as i32) as u32);
                p[0].max(p[1]).max(p[2]) as i32
            })
            .collect();
        let at = |x: usize, y: usize| band[y * bw + x];
        let mut sorted = band.clone();
        sorted.sort_unstable();
        let n = sorted.len();
        let median = if n % 2 == 1 { sorted[n / 2] as f64 } else { (sorted[n / 2 - 1] + sorted[n / 2]) as f64 / 2.0 };
        let bg = median as i32;
        let cols: Vec<usize> = (0..bw)
            .filter(|&x| {
                let edge = (0..bh).filter(|&y| at(x, y) > bg + 15 && at(x, y) < 170).count() as f64 / bh as f64;
                (0.35..=0.9).contains(&edge)
            })
            .collect();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for x in cols {
            match groups.last_mut() {
                Some(g) if x - *g.last().unwrap() <= 2 => g.push(x),
                _ => groups.push(vec![x]),
            }
        }
        let centres: Vec<f64> = groups.iter().map(|g| g.iter().sum::<usize>() as f64 / g.len() as f64).collect();
        let pair = centres.windows(2).rev().find(|p| p10 as f64 <= p[1] - p[0] && p[1] - p[0] <= p32 as f64).map(|p| (p[0], p[1]));
        let Some((pa, pb)) = pair else { return Ok(None) };
        let (a, b) = ((pa as usize + 3).min(bw), (pb as usize).saturating_sub(2).min(bw));
        let used_rows: Vec<usize> = (0..bh).filter(|&y| (0..bw).any(|x| at(x, y) > bg + 15)).collect();
        let rows: Vec<usize> = if used_rows.len() > 6 {
            used_rows[2.min(used_rows.len())..used_rows.len().saturating_sub(2)].to_vec()
        } else {
            (0..bh).collect()
        };
        let inner: Vec<i32> = rows.iter().flat_map(|&y| (a..b.max(a)).map(move |x| (x, y))).map(|(x, y)| at(x, y)).collect();
        let ticked = !inner.is_empty() && inner.iter().filter(|&&v| v > 140).count() as f64 / inner.len() as f64 > 0.06;
        let bx = Line { text: "anvil".into(), x: x0 + pa as i32, y: y0, w: (pb - pa) as i32, h: y1 - y0 };
        Ok(Some((bx, ticked)))
    }

    /// Selected recipe panel: {input item: pieces in the bank} from the Input table.
    pub fn recipe_inputs(&mut self) -> Result<BTreeMap<String, i64>> {
        let lines = self.read_union(0.57, 0.15, 0.80, 0.50)?;
        let head_cy = find(&lines, "Output", 0.9).map(|h| h.cy());
        let p12 = self.px(12.0)?;
        let mut out = BTreeMap::new();
        for ln in &lines {
            let name = ln.text.trim();
            if !INPUT_NAME.is_match(name) || ["Input", "Qty", "You Have", "Output"].contains(&name) {
                continue;
            }
            if head_cy.is_some_and(|cy| ln.cy() >= cy) {
                continue;
            }
            let mut nums: Vec<&Line> = lines
                .iter()
                .filter(|o| (o.cy() - ln.cy()).abs() < p12 && o.x > ln.x + ln.w && parse_amount(o.text.trim()).is_some())
                .collect();
            nums.sort_by_key(|o| o.x);
            if nums.len() >= 2 {
                out.insert(name.to_string(), parse_amount(nums[nums.len() - 1].text.trim()).unwrap_or(0));
            }
        }
        Ok(out)
    }

    /// (heals, cooked pieces in the bank) of the selected Cooking recipe, from the panel on the right.
    /// From 0.545: at UI scale 0.68 the panel starts at 0.56 and "Heals for" was cut off at 0.57.
    pub fn recipe_panel(&mut self) -> Result<(Option<i64>, Option<i64>)> {
        let lines = self.read_union(0.545, 0.08, 0.80, 0.62)?;
        let heals = panel_heals(&lines);
        let mut haves: Vec<&Line> = lines.iter().filter(|l| similar(&l.text, "You Have") >= 0.8).collect();
        haves.sort_by_key(|l| l.cy());
        let mut stock = None;
        if haves.len() >= 2 {
            // Input (ingredients) on top, Output (the food) below.
            let hdr = haves[haves.len() - 1].clone();
            let (p70, p60) = (self.px(70.0)?, self.px(60.0)?);
            let num = lines
                .iter()
                .filter(|l| 0 < l.cy() - hdr.cy() && l.cy() - hdr.cy() < p70 && (l.cx() - hdr.cx()).abs() < p60 && AMOUNT_ONLY.is_match(l.text.trim()))
                .min_by_key(|l| l.cy());
            stock = match num {
                Some(n) => parse_amount(&n.text),
                None => {
                    // A lone "0" or "5": OCR skips single digits.
                    let (p35, p22, p32) = (self.px(35.0)?, self.px(22.0)?, self.px(32.0)?);
                    self.read_small_number(hdr.cx() - p35, hdr.cy() + p22, p70, p32, true, 7.0)?
                }
            };
        }
        Ok((heals, stock))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Put the Sacrificial Anvil tick to `on`. Some(true) when it is so now, Some(false) when it would
    /// not change (locked), None when the box is not on screen.
    pub fn set_anvil(&mut self, on: bool) -> Result<Option<bool>> {
        let Some((bx, ticked)) = self.anvil_box()? else { return Ok(None) };
        if ticked == on {
            return Ok(Some(true));
        }
        let what = if on { "on" } else { "off" };
        self.click(&bx, &format!("sacrificial anvil {what}"), 0.4, true)?;
        let ok = self.anvil_box()?.is_some_and(|(_, t)| t == on);
        if !ok {
            // If the click did toggle it, a box the bot cannot read as "on" would stay on and destroy the
            // next bars: click once more, back to how it was.
            warn!("smithing: the Sacrificial Anvil did not turn {what} - clicked back");
            self.click(&bx, "sacrificial anvil back", 0.4, true)?;
        }
        Ok(Some(ok))
    }

    /// Make about `count` of a recipe, then press Stop (Create keeps going until the input runs out).
    /// Returns how many were started for (0 when it did not start).
    pub fn make_count(&mut self, skill: &str, category: &str, recipe_name: &str, count: i64, seconds_each: f64) -> Result<i64> {
        self.recipes.anvil_want = false; // made to be used: never destroyed on the anvil
        if !self.open_skill(skill)? {
            return Ok(0);
        }
        let Some(r) = best_recipe(self.category_recipes(skill, category)?, recipe_name) else {
            info!("{skill}: no recipe {recipe_name} in {category}");
            return Ok(0);
        };
        let count = count.min(r.raw / r.need.max(1));
        if count <= 0 || !self.create_recipe(skill, &r)? {
            return Ok(0);
        }
        self.recipes.last_inputs = self.recipe_inputs()?;
        if self.dry_run {
            return Ok(count);
        }
        // Wait while it runs, not blindly: a Create that ended early (input gone, never started) left the bot asleep
        // for hours with the arrows for one Ranged turn (02:39 to 04:20).
        let wait = count as f64 * seconds_each + 0.5;
        info!("{skill}: making {count} {}, about {wait:.0} s", r.name);
        let until = std::time::Instant::now() + std::time::Duration::from_secs_f64(wait);
        let mut idle = 0;
        while std::time::Instant::now() < until {
            pause((until - std::time::Instant::now()).as_secs_f64().min(10.0));
            if std::time::Instant::now() >= until {
                break;
            }
            idle = if self.status()?.skill.as_deref() == Some(skill) { 0 } else { idle + 1 };
            if idle >= 2 {
                info!("{skill}: {} no longer runs - not waiting longer", r.name);
                break;
            }
        }
        // Stop must really be pressed (Create runs until the input is gone): look wide, check the status. The smaller
        // the UI scale, the higher the Creating panel ends: at 0.659 Stop sits at 0.52 of the height.
        let mut stopped = false;
        for _ in 0..3 {
            if let Some(stop) = find(&self.read_union(0.57, 0.25, 1.0, 0.99)?, "Stop", 0.85).cloned() {
                self.click(&stop, &format!("stop {skill} after {count} {}", r.name), PAGE_SETTLE, true)?;
            }
            if self.status()?.skill.as_deref() != Some(skill) {
                stopped = true;
                break;
            }
            pause(1.0);
        }
        if !stopped {
            warn!("{skill}: could not stop {} - it keeps using its input", r.name);
        }
        pause(0.5);
        let left = self.recipe_inputs()?;
        if !left.is_empty() {
            self.recipes.last_inputs = left; // what is left after making them
        }
        info!("{skill}: made about {count} {}", r.name);
        Ok(count)
    }

    // --- Cooking -----------------------------------------------------------------------------

    /// Unlocked recipes of one Cooking category (page already open), with ingredients in the bank.
    pub fn cooking_recipes(&mut self, category: &str) -> Result<Vec<Recipe>> {
        // One read missed "Basic Food" between the others three turns in a row (UI scale 0.659): nothing was cooked.
        if let Some(cat) = find(&self.read_union(0.10, 0.08, 0.335, 0.70)?, category, 0.85).cloned() {
            self.click(&cat, &format!("cooking category {category}"), PAGE_SETTLE, false)?;
        } else if !self.category_shown(category)? {
            info!("cooking: category {category} not found");
            return Ok(Vec::new());
        }
        let lines = self.read_union(0.24, 0.12, 0.57, 0.95)?;
        // Locked cards only say "Cooking Level 23": remember them, the lowest is the next unlock.
        for l in &lines {
            if let Some(n) = COOKING_LEVEL.captures(&l.text).and_then(|m| m[1].parse().ok()) {
                self.recipes.cooking_locked.insert(n);
            }
        }
        let p11 = self.px(11.0)?;
        let mut recipes = Vec::new();
        for name in &lines {
            let raw = name.text.trim();
            // "o Trout": the icon read as a letter in front.
            let text = match ICON_BEFORE_CAPITAL.captures(raw) {
                Some(m) => raw[m.get(1).unwrap().end()..].to_string(),
                None => raw.to_string(),
            };
            if name.h < p11 || !NAME_CHARS.is_match(&text) || NOT_FOOD.is_match(&text) {
                continue;
            }
            if let Some((have, _)) = self.count_below(&lines, name)? {
                recipes.push(Recipe::new(&text, category, name.clone(), have));
            }
        }
        Ok(recipes)
    }

    /// Every unlocked food recipe with its ingredient count, healing and cooked stock.
    pub fn survey_cooking(&mut self, categories: &[String]) -> Result<Vec<Recipe>> {
        if !self.open_skill("Cooking")? {
            return Ok(Vec::new());
        }
        self.recipes.cooking_locked.clear();
        let mut found = Vec::new();
        for category in categories {
            let mut recipes = self.cooking_recipes(category)?;
            if recipes.is_empty() {
                // Right after the page opened the category list was not drawn yet, and the Cooking step was skipped.
                pause(2.0);
                recipes = self.cooking_recipes(category)?;
            }
            for mut r in recipes {
                self.click(&r.line, &format!("look at recipe {}", r.name), 0.6, false)?;
                (r.heals, r.stock) = self.recipe_panel()?;
                if r.heals.is_none() {
                    // Panel not drawn yet, or a missed line: look once more.
                    pause(0.6);
                    (r.heals, r.stock) = self.recipe_panel()?;
                }
                if r.heals.is_some() {
                    found.push(r); // no healing = not food (bait and the like)
                }
            }
        }
        let list: Vec<String> = found
            .iter()
            .map(|r| {
                let stock = r.stock.map_or("?".into(), |s| s.to_string());
                format!("{} x{stock} (+{} HP, raw {})", r.name, r.heals.unwrap_or(0), r.raw)
            })
            .collect();
        info!("food: {}", if list.is_empty() { "no food recipes read".into() } else { list.join(", ") });
        Ok(found)
    }

    /// Select a recipe (Cooking page open) and press Create.
    pub fn cook(&mut self, recipe: &Recipe) -> Result<bool> {
        if let Some(cat) = find(&self.read(0.10, 0.08, 0.335, 0.70, 1.0)?, &recipe.category, 0.85).cloned() {
            self.click(&cat, &format!("cooking category {}", recipe.category), PAGE_SETTLE, false)?;
        }
        let Some(card) = self.find_card(&recipe.name)? else {
            warn!("cooking: recipe {} not found", recipe.name);
            return Ok(false);
        };
        self.click(&card, &format!("select {}", recipe.name), PAGE_SETTLE, false)?;
        let Some(create) = self.create_button()? else {
            warn!("cooking: Create button not found");
            return Ok(false);
        };
        self.click(&create, &format!("cook {}", recipe.name), PAGE_SETTLE, true)?;
        Ok(true)
    }

    // --- Firemaking --------------------------------------------------------------------------

    /// Unlocked log recipes in list order (= unlock order) with the logs in the bank.
    pub fn survey_firemaking(&mut self) -> Result<Vec<Recipe>> {
        if !self.open_skill("Firemaking")? {
            return Ok(Vec::new());
        }
        // The list's place follows the UI scale: find the label anywhere and read the list around it.
        let head = self.read_union(0.08, 0.04, 0.62, 0.16)?;
        let label = find(&head, "Choose Recipe", 0.8).cloned();
        if find_where(&head, "Logs", 0.85, |ln| ln.text.trim().chars().count() <= 6).is_none() {
            // The categories are icons without text, stacked left of the list; logs is the first.
            let Some(label) = &label else {
                warn!("firemaking: recipe list not found");
                return Ok(Vec::new());
            };
            let (p237, p10, p69, p20) = (self.px(237.0)?, self.px(10.0)?, self.px(69.0)?, self.px(20.0)?);
            let logs = Line { text: "logs category".into(), x: label.cx() - p237 - p10, y: label.cy() + p69 - p10, w: p20, h: p20 };
            self.click(&logs, "firemaking: logs category", PAGE_SETTLE, false)?;
        }
        let w = self.frame()?.width() as f64;
        let (x0, x1) = match &label {
            Some(l) => {
                let p280 = self.px(280.0)? as f64;
                ((l.cx() as f64 - p280) / w, (l.cx() as f64 + p280) / w)
            }
            None => (0.12, 0.32),
        };
        let mut lines = self.read_union(x0.max(0.06), 0.07, x1.min(0.95), 0.96)?;
        self.recipes.firemaking_locked =
            lines.iter().filter_map(|l| FIREMAKING_LEVEL.captures(&l.text).and_then(|m| m[1].parse().ok())).collect();
        lines.sort_by_key(|l| l.cy());
        let p11 = self.px(11.0)?;
        let mut logs = Vec::new();
        for name in &lines {
            let text = name.text.trim();
            if name.h < p11 || !NAME_CHARS.is_match(text) || NOT_A_LOG.is_match(text) {
                continue;
            }
            if let Some((have, _)) = self.count_below(&lines, name)? {
                logs.push(Recipe::new(text, "Logs", name.clone(), have));
            }
        }
        let list: Vec<String> = logs.iter().map(|r| format!("{} {}", r.name, r.raw)).collect();
        let next = self.recipes.firemaking_locked.first().map(|n| format!("; next recipe at level {n}")).unwrap_or_default();
        info!("firemaking: {}{next}", if list.is_empty() { "no log recipes read".into() } else { list.join(", ") });
        Ok(logs)
    }

    /// Select a log recipe (Firemaking page open, logs category shown) and start burning.
    pub fn burn(&mut self, recipe: &Recipe) -> Result<bool> {
        let Some(card) = find(&self.read_union(0.12, 0.07, 0.32, 0.96)?, &recipe.name, 0.85).cloned() else {
            warn!("firemaking: recipe {} not found", recipe.name);
            return Ok(false);
        };
        self.click(&card, &format!("select {}", recipe.name), PAGE_SETTLE, false)?;
        let lines = self.read(0.40, 0.70, 0.85, 0.97, 1.0)?;
        for l in &lines {
            // "Oak Log [clock] 4.00s" under the button.
            if let Some(m) = INTERVAL.captures(&l.text) {
                let v: f64 = format!("{}.{}", &m[1], &m[2]).parse().unwrap_or(0.0);
                if (0.5..=60.0).contains(&v) {
                    self.recipes.burn_interval = v;
                }
            }
        }
        if find_vs(&lines, "Stop Burning", "Start Burning", 0.8).is_some() {
            info!("Firemaking: {} already burning", recipe.name);
            return Ok(true);
        }
        let Some(start) = find_vs(&lines, "Start Burning", "Stop Burning", 0.8).cloned() else {
            warn!("firemaking: Start Burning button not found");
            return Ok(false);
        };
        self.click(&start, &format!("burn {}", recipe.name), PAGE_SETTLE, true)?;
        Ok(true)
    }

    /// A recipe page with a running Create: press its Stop (looked for wide, a few tries). True when `skill`
    /// no longer runs.
    pub fn stop_creating(&mut self, skill: &str) -> Result<bool> {
        if !self.open_skill(skill)? {
            return Ok(false);
        }
        for _ in 0..3 {
            if let Some(stop) = find(&self.read_union(0.57, 0.25, 1.0, 0.99)?, "Stop", 0.85).cloned() {
                self.click(&stop, &format!("stop {skill}"), PAGE_SETTLE, true)?;
            }
            if self.status()?.skill.as_deref() != Some(skill) {
                return Ok(true);
            }
            pause(1.0);
        }
        Ok(false)
    }

    /// Firemaking page open: press Stop Burning.
    pub fn stop_burning(&mut self) -> Result<bool> {
        let Some(stop) = find_vs(&self.read(0.40, 0.25, 1.0, 0.97, 1.0)?, "Stop Burning", "Start Burning", 0.8).cloned() else {
            return Ok(false);
        };
        self.click(&stop, "stop burning", PAGE_SETTLE, true)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames of 2026-12-24: Magic, Resilience and Cooking Potion collapsed, the count of Melee and the row of Mining
    /// not read by the page read.
    #[test]
    fn healing_split_from_its_label() {
        let at = |text: &str, x: i32, y: i32, w: i32| Line { text: text.into(), x, y, w, h: 12 };
        let (label, value) = (at("Heals for:", 1078, 213, 67), at("+275", 1151, 214, 34));
        let badge = at("l, +11", 963, 211, 35); // the xp badge of a recipe card, left of the panel
        assert_eq!(panel_heals(&[value.clone(), badge.clone(), label.clone()]), Some(275));
        assert_eq!(panel_heals(&[badge.clone(), label.clone()]), None);
        assert_eq!(panel_heals(&[value, badge]), None);
        assert_eq!(panel_heals(&[at("Heals for. +281", 1078, 213, 110)]), Some(281));
    }

    #[test]
    fn potion_sections_and_missed_cards() {
        let open = |f: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(f);
            Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap()
        };
        let closed = |g: &mut Game<melvor_window::ImageSource>| -> Vec<String> {
            let lines = named(&g.read_union(0.24, 0.12, 0.57, 0.95).unwrap());
            let img = g.frame().unwrap();
            lines.iter().filter(|l| g.section_bar(&img, l).unwrap().is_some_and(|(_, shut)| shut)).map(|l| l.text.trim().to_string()).collect()
        };
        let names = |g: &mut Game<melvor_window::ImageSource>| -> Vec<String> {
            let tidy = |r: &Recipe| format!("{} {}", POTION_TIER.replace(&r.name, ""), potion_tier(&r.name).unwrap_or_default());
            let mut v: Vec<String> = g.recipes_on_screen("Potions").unwrap().iter().map(tidy).collect();
            v.sort();
            v
        };
        let mut g = open("potions_combat.png");
        let shut = closed(&mut g);
        assert!(shut.len() == 2 && shut[0].ends_with("Magic Potion") && shut[1].ends_with("Resilience Potion"), "{shut:?}");
        assert_eq!(names(&mut g), ["Melee Potion 1A", "Ranged Potion 1A", "Slayer Potion 1A", "Slow Potion 1A"]);
        // The same page at a larger UI scale: the cards sit elsewhere as a share of the width.
        let mut g = open("potions_combat_866.png");
        assert!(closed(&mut g).is_empty());
        let lines = g.read_union(0.24, 0.12, 0.57, 0.95).unwrap();
        let columns = g.missed_potions(&lines).unwrap().1.unwrap();
        assert!((columns[0] - 598).abs() <= 5 && (columns[1] - 937).abs() <= 5, "{columns:?}");
        let read = names(&mut g);
        for n in ["Melee Potion 1A", "Ranged Potion 1A", "Magic Potion 1A", "Slow Potion 1A"] {
            assert!(read.iter().any(|r| r == n), "{n} not in {read:?}");
        }
        let mut g = open("potions_skilling.png");
        assert_eq!(closed(&mut g), ["Cooking Potion"]);
        let read = names(&mut g);
        for n in ["Mining Potion 1A", "Mining Potion 2A", "Mining Potion 2B", "Woodcutting Potion 2A", "Fishing Potion 1A"] {
            assert!(read.iter().any(|r| r == n), "{n} not in {read:?}");
        }
    }

    /// Farming Potion: 22.27 + 67.50 + 47.50 s before the first bottle.
    #[test]
    fn the_time_of_a_potion_batch() {
        assert_eq!(phase_seconds("67.505"), Some(67.5));
        assert_eq!(phase_seconds("Heating: @ 54.oos"), Some(54.0));
        assert_eq!(phase_seconds("2227s"), None);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/potion_panel.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let read = g.potion_batch_seconds().unwrap();
        assert!(read.is_some_and(|s| (s - 142.27).abs() < 0.02), "{read:?}");
        // A smaller window (2017 px, UI scale 0.78): Hunting Potion, 17.82 + 54.00 + 37.00 s.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/potion_panel_small.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        g.ui().unwrap();
        let read = g.potion_batch_seconds().unwrap();
        assert!(read.is_some_and(|s| (s - 113.82).abs() < 0.02), "{read:?} {:?}", g.read_union(0.59, 0.10, 0.765, 0.45).unwrap());
    }

    #[test]
    fn categories_beside_the_recipe_cards() {
        // UI scale 0.695: the cards reach into the read of the category column ("Mitt" was clicked for Bolts), and
        // "Unlocked: 3 / 6" reads as "Unlocked: 316".
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/fletching_categories.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        g.ui().unwrap();
        assert_eq!(g.recipe_categories().unwrap(), ["Bows", "Arrows", "Boomerangs", "Javelins", "Crossbows", "Bolts", "Spears"]);
    }

    #[test]
    fn a_category_missed_by_the_first_read() {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let first = list(&["Arrows", "Crossbows", "Spears"]);
        assert_eq!(missed_categories(&first, &list(&["Bows", "Arrows", "Crossbows", "Spears"])), [(0, "Bows".to_string())]);
        assert_eq!(missed_categories(&list(&["Wizard Gear"]), &list(&["Wizard Gear", "Gear"])), [(1, "Gear".to_string())]);
        for (read, name) in [("e/' Javelins", "Javelins"), ("J) Smelting", "Smelting"), ("< Basic Food", "Basic Food"), ("— Gear", "Gear"), ("Bows", "Bows")] {
            assert_eq!(bare_category(read), name);
        }
        let unlocked = |t: &str| UNLOCKED.captures(t).map(|m| !matches!(&m[1], "0" | "O" | "o"));
        assert_eq!(unlocked("unlocked: 3/7"), Some(true));
        assert_eq!(unlocked("Unlocked: 316"), Some(true));
        assert_eq!(unlocked("Unlocked: O / 4"), Some(false));
    }

    #[test]
    fn a_potion_card_has_the_same_tier() {
        assert_eq!(potion_tier("Magic Potion PI-A").as_deref(), Some("1A"));
        assert_eq!(potion_tier("Mining Potion P2-B").as_deref(), Some("2B"));
        assert_eq!(potion_tier("Magic Potion"), None);
        assert!(same_tier("Mining Potion P1-A", "Mining Potion PI-A"));
        assert!(!same_tier("Mining Potion P2-B", "Mining Potion PI-A"));
        assert!(!same_tier("Magic Potion", "Magic Potion PI-A"));
        assert!(same_tier("Copper 2H Sword", "Copper 2H Sword"));
        assert!(!same_item("Crafting Potion PI-A", "Runecrafting Potion PI-A", 0.85));
        assert!(!same_item("Runecrafting Potion PI-A", "Beastcrafting Potion PI-A", 0.85));
        assert!(same_item("Runecraftlng Potion PI-A", "Runecrafting Potion PI-A", 0.85));
    }

    #[test]
    fn counts_with_a_one_read_as_a_letter() {
        let soft = |t: &str| COUNT_SOFT.captures(t).map(|c| (parse_amount(&c[1]), c[2].parse().unwrap_or(1)));
        assert_eq!(soft("1K/l"), Some((Some(1000), 1)));
        assert_eq!(soft("93 / 1"), Some((Some(93), 1)));
        assert_eq!(soft("12/15"), Some((Some(12), 15)));
        assert_eq!(soft("Fl"), None);
        assert!(COUNT_PLAIN.is_match("1K/ 1") && !COUNT_PLAIN.is_match("1K/1_") && !COUNT_PLAIN.is_match("I 1K/ 1"));
    }

    #[test]
    fn body_is_not_boots() {
        let line = Line { text: String::new(), x: 0, y: 0, w: 1, h: 1 };
        let cards = |names: &[&str]| names.iter().map(|n| Recipe::new(n, "Leather Armour", line.clone(), 1)).collect::<Vec<_>>();
        let pick = best_recipe(cards(&["Studded Leather Boots", "Studded Leather Body"]), "Studded Leather Body");
        assert_eq!(pick.map(|r| r.name), Some("Studded Leather Body".to_string()));
        // Body not read: no Boots instead.
        assert!(best_recipe(cards(&["Studded Leather Boots"]), "Studded Leather Body").is_none());
    }

    #[test]
    fn components_like_opencv() {
        let mut img = RgbImage::from_pixel(20, 10, Rgb([0, 0, 0]));
        for x in 2..8 {
            for y in 1..4 {
                img.put_pixel(x, y, Rgb([10, 200, 10]));
            }
        }
        img.put_pixel(8, 4, Rgb([10, 200, 10])); // diagonal neighbour: same component
        img.put_pixel(15, 8, Rgb([10, 200, 10]));
        let mut c = components(&img, 0, 0, 20, 10, is_green);
        c.sort();
        assert_eq!(c, vec![(2, 1, 7, 4, 19), (15, 8, 1, 1, 1)]);
    }

    #[test]
    fn upper_like_python() {
        assert!(is_upper("LIKLIJ"));
        assert!(!is_upper("Oak"));
        assert!(!is_upper("123"));
    }

    #[test]
    fn icon_before_capital() {
        let m = ICON_BEFORE_CAPITAL.captures("o Trout").unwrap();
        assert_eq!(&"o Trout"[m.get(1).unwrap().end()..], "Trout");
        assert!(ICON_BEFORE_CAPITAL.captures("Trout").is_none());
    }
}
