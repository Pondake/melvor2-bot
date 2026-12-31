//! Game reads built on screenshots and OCR, ported from `bot/game.py`.
//!
//! Only the read-only foundation so far: the UI scale (`Game::ui`, measured from the sidebar),
//! `read` / `read_union`, the status bar (`Game::status`), the GP rate in it and the sidebar levels.
//! Regions are fractions of the client size; pixel offsets are reference px through `Game::px`.

pub mod agility;
pub mod bank;
pub mod combat;
pub mod farming;
pub mod fishing;
pub mod gear;
pub mod grid;
pub mod hunting;
pub mod locations;
pub mod mill;
pub mod nav;
pub mod quest;
pub mod ranching;
pub mod recipe;
pub mod sell;
pub mod shop;
pub mod small;
pub mod smithing;
pub mod text;
pub mod thieving;
pub mod toolbelt;

use std::sync::LazyLock;
use std::time::Instant;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::{Line, Ocr, Region};
use melvor_window::{FrameSource, ScaledWindow, py_round};
use regex::Regex;

pub use bank::{BANK_PANEL_X, BankMemory, GearPanel, ItemInfo};
pub use farming::{FarmDone, FarmMemory};
pub use nav::UserActive;
pub use recipe::{Recipe, RecipeMemory};
pub use smithing::RecipeIo;
pub use thieving::{ThiefTarget, Vitals, thief_rate};
pub use text::{SKILLS, find, find_all, find_vs, is_button, norm, same_item, similar, split_merged_skill};

/// Sidebar skill rows are this many px apart at UI scale 1.0; their pitch gives the real UI scale.
pub const SIDEBAR_PITCH: f64 = 41.0;
pub const SIDEBAR_GROUPS: &[&[&str]] = &[
    &["Attack", "Strength", "Defence", "Hitpoints", "Ranged", "Magic", "Prayer", "Slayer"],
    &["Farming", "Ranching"],
    &[
        "Woodcutting", "Firemaking", "Fishing", "Cooking", "Mining", "Smithing", "Fletching", "Crafting",
        "Runecrafting", "Hunting", "Beastcrafting", "Astrology", "Herblore", "Thieving", "Agility",
    ],
];
/// Client width the first offsets were measured at (fallback scale when the sidebar is not readable).
pub const REF_WIDTH: f64 = 2426.0;
/// The UI scale every offset, text height and OCR setting was tuned and tested on.
pub const TUNED_SCALE: f64 = 0.866;

/// What the status bar at the bottom says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Skill of the running action; None when idle or unknown.
    pub skill: Option<String>,
    pub detail: String,
    pub bank_used: Option<u64>,
    pub bank_max: Option<u64>,
    /// Level of that skill, from the status bar.
    pub level: Option<u32>,
    /// The game's own GP per hour for the action, inputs already subtracted.
    pub gp_hour: Option<i64>,
}

impl Status {
    /// The same text as the Python dataclass repr, so probe outputs can be diffed.
    pub fn python_repr(&self) -> String {
        fn opt<T: std::fmt::Display>(v: &Option<T>) -> String {
            v.as_ref().map_or("None".into(), |v| v.to_string())
        }
        let skill = self.skill.as_ref().map_or("None".into(), |s| py_str(s));
        format!(
            "Status(skill={skill}, detail={}, bank_used={}, bank_max={}, level={}, gp_hour={})",
            py_str(&self.detail),
            opt(&self.bank_used),
            opt(&self.bank_max),
            opt(&self.level),
            opt(&self.gp_hour)
        )
    }
}

/// A string as Python's repr would show it (single quotes unless the text has one).
pub fn py_str(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(SIDEBAR_JUNK, r"^(?:\S{1,2}\s+)+|\s*\d+\s*[/|Il]?\s*\d+\s*$");
re!(ICON_GLYPHS, r"^(?:\S{1,2}\s+)+");
re!(TRAILING_LEVEL, r"[\d/\s]+$");
re!(LEVEL_AT_END, r"(\d{1,3})\s*/\s*\d{2,3}\s*$");
re!(LEVEL_ALONE, r"^(\d{1,3})\s*/\s*\d{2,3}$");
re!(WORD_SPLIT, r"[\s|]+");
re!(LEADING_NON_ALPHA, r"^[^A-Za-z]+");
re!(DIGIT, r"\d");
re!(BANK_PAIR, r"(\d+)\s*/\s*(\d+)");
re!(GOLD_TAIL, r"\s+[\d.,]+\s?[KMB]\b.*$");
re!(BANK_PAIR_LOOSE, r"^\D{0,3}(\d+)\s*/\s*(\d+)$");
re!(LEFT_TO, r"(?i)left\s*t[o0]\W*$");
re!(LEVEL_WORD, r"Leve[l1I]\s?(\d{1,3})");
re!(RATE, r"(?i)([+-])\s*(\d[\d ,]*)(?:[.,]\d\d)?\s*/\s*hr");
re!(RATE_DECIMALS, r"[.,]\d\d\s*/");

/// The skill a word reads as best. Python: max((similar(word, n), n) for n in SKILLS), so ties go to
/// the larger name.
fn best_skill(word: &str) -> (f64, &'static str) {
    SKILLS.iter().map(|n| (similar(word, n), *n)).max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1))).unwrap()
}

fn alnum_count(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).count()
}

/// The UI scale is measured again after this long. The user can change it at any time; at ten minutes the bot clicked with
/// the old scale all that time, and gear in the bank was "not found" and smithed again. One measurement takes about 0.1 s.
const SCALE_SECONDS: f64 = 60.0;

/// The level in the status bar's text, "Level 67 | 2h 1m left to | Level 68": the first one. With that one unread the level
/// after "left to" is the next one: Cooking counted as 67 at level 66.
fn bar_level(text: &str) -> Option<u32> {
    LEVEL_WORD.captures_iter(text).find_map(|c| {
        let n = c[1].parse::<u32>().ok()?;
        let next = LEFT_TO.is_match(&text[..c.get(0)?.start()]);
        Some(if next { n.checked_sub(1)? } else { n }).filter(|n| (1..=120).contains(n))
    })
}

/// "322 / 770" under Bank. At a larger UI scale the gold beside it is in the same line: "322 / 770 783.6K" was read as a
/// bank of 770783 slots.
fn bank_pair(text: &str) -> Option<(u64, u64)> {
    let squeezed = GOLD_TAIL.replace(text, "").replace(' ', "");
    let m = BANK_PAIR.captures(&squeezed)?;
    let (used, total) = (m[1].parse::<u64>().ok()?, m[2].parse::<u64>().ok()?);
    (used <= total && total < 10_000).then_some((used, total)) // "773 / 295" was a misread 223
}

pub struct Game<S: FrameSource> {
    pub win: ScaledWindow<S>,
    pub ocr: Ocr,
    /// The last frame read (scaled), as `Game.img` in Python.
    pub img: Option<RgbImage>,
    scale: f64,
    scale_size: (u32, u32),
    scale_at: Option<Instant>,
    scale_failed_at: Option<Instant>,
    /// The last successful measurement of the game's real UI scale.
    pub measured_scale: Option<f64>,
    /// Skip clicks that change what the character does (`click(.., action = true)`).
    pub dry_run: bool,
    /// Called before every click; returns `UserActive` when the bot has to stand back.
    pub guard: Option<Box<dyn FnMut() -> Result<()>>>,
    /// May the real mouse be used now? None: never.
    pub real_ok: Option<Box<dyn FnMut() -> bool>>,
    /// Skill pages in a row that would not open (a picture is kept at the third).
    pub stuck_count: u32,
    /// Where pictures of trouble go (`stuck.png`); None: not kept.
    pub logs_dir: Option<std::path::PathBuf>,
    /// skill -> (card name, type) of the last grid scan.
    pub last_cards: std::collections::HashMap<String, Vec<(String, String)>>,
    /// What the recipe pages learned (locked levels, burn interval, anvil choice).
    pub recipes: RecipeMemory,
    /// What the bank pages learned (search box, the last item not found).
    pub bank: BankMemory,
    /// Where the own HP bar runs per page ("combat", "thieving"), measured at full HP.
    pub bar_extent: thieving::BarExtents,
    /// What the Farming page taught the last visit (prices, timers, plots without seeds).
    pub farm: FarmMemory,
    /// What the Combat page taught (the max HP seen, a new max coming back).
    pub combat: combat::CombatMemory,
}

impl<S: FrameSource> Game<S> {
    pub fn new(source: S) -> Result<Self> {
        Ok(Self {
            win: ScaledWindow::new(source),
            ocr: Ocr::new()?,
            img: None,
            scale: 0.0,
            scale_size: (0, 0),
            scale_at: None,
            scale_failed_at: None,
            measured_scale: None,
            dry_run: false,
            guard: None,
            real_ok: None,
            stuck_count: 0,
            logs_dir: None,
            last_cards: Default::default(),
            recipes: RecipeMemory::default(),
            bank: BankMemory::default(),
            bar_extent: Default::default(),
            farm: FarmMemory::default(),
            combat: Default::default(),
        })
    }

    pub fn snap(&mut self) -> Result<RgbImage> {
        let img = self.win.capture()?;
        self.img = Some(img.clone());
        Ok(img)
    }

    /// UI scale of the frames the bot works on. The real scale is measured from the sidebar every
    /// 10 minutes; frames are then resized to `TUNED_SCALE`, so this is that constant once a
    /// measurement has worked. Before that: client width / `REF_WIDTH`.
    pub fn ui(&mut self) -> Result<f64> {
        let size = self.win.raw.size()?;
        let fresh = self.scale_at.is_some_and(|t| t.elapsed().as_secs_f64() < SCALE_SECONDS);
        if self.scale != 0.0 && self.scale_size == size && fresh {
            return Ok(self.scale);
        }
        // No sidebar (start screen, loading): do not measure on every read, two OCR passes each.
        if self.scale_failed_at.is_none_or(|t| t.elapsed().as_secs_f64() > 15.0) {
            if let Some(measured) = self.measure_scale()? {
                self.measured_scale = Some(measured);
                let factor = TUNED_SCALE / measured;
                if (factor - self.win.factor).abs() > 0.01 {
                    self.win.factor = factor;
                    self.img = None; // the frame in hand has the old size
                }
                self.scale = TUNED_SCALE;
                self.scale_size = size;
                self.scale_at = Some(Instant::now());
                return Ok(self.scale);
            }
            self.scale_failed_at = Some(Instant::now());
        }
        Ok(if self.scale != 0.0 && self.scale_size == size { self.scale } else { size.0 as f64 / REF_WIDTH })
    }

    /// The game's real UI scale: skill rows in the sidebar are `SIDEBAR_PITCH` px apart at 1.0.
    pub fn measure_scale(&mut self) -> Result<Option<f64>> {
        let img = self.win.raw.capture()?; // the untouched frame decides the resize
        let (w, h) = (img.width() as f64, img.height() as f64);
        let region: Region = (0, (h * 0.06) as i32, (w * 0.11) as i32, (h * 0.89) as i32);
        let mut rows: std::collections::HashMap<&str, Vec<i32>> = Default::default();
        for scale in [1.0, 1.5] {
            for ln in self.ocr.read(&img, Some(region), scale)? {
                let text = SIDEBAR_JUNK.replace_all(&ln.text, "");
                for group in SIDEBAR_GROUPS {
                    for name in group.iter() {
                        if similar(&text, name) >= 0.9 {
                            rows.entry(name).or_default().push(ln.cy());
                        }
                    }
                }
            }
        }
        let mut pitches = Vec::new();
        for group in SIDEBAR_GROUPS {
            let seen: Vec<(usize, f64)> = group
                .iter()
                .enumerate()
                .filter_map(|(i, name)| {
                    rows.get(name).map(|ys| (i, ys.iter().sum::<i32>() as f64 / ys.len() as f64))
                })
                .collect(); // already in row order
            for pair in seen.windows(2) {
                let ((i1, y1), (i2, y2)) = (pair[0], pair[1]);
                if i2 - i1 <= 4 {
                    pitches.push((y2 - y1) / (i2 - i1) as f64);
                }
            }
        }
        if pitches.len() < 4 {
            return Ok(None);
        }
        pitches.sort_by(f64::total_cmp);
        let median = pitches[pitches.len() / 2];
        Ok(Some((median / SIDEBAR_PITCH * 1000.0).round_ties_even() / 1000.0))
    }

    pub fn px(&mut self, value: f64) -> Result<i32> {
        Ok(py_round(value * self.ui()?) as i32)
    }

    /// Upscale OCR input on small windows so text stays readable.
    pub fn ocr_scale(&mut self, scale: f64) -> Result<f64> {
        Ok(scale * (1.0f64).max(1.0 / self.ui()?))
    }

    fn region(img: &RgbImage, rx0: f64, ry0: f64, rx1: f64, ry1: f64) -> Region {
        let (w, h) = (img.width() as f64, img.height() as f64);
        ((rx0 * w) as i32, (ry0 * h) as i32, ((rx1 - rx0) * w) as i32, ((ry1 - ry0) * h) as i32)
    }

    /// One OCR pass over a part of a fresh frame (fractions of the size).
    pub fn read(&mut self, rx0: f64, ry0: f64, rx1: f64, ry1: f64, scale: f64) -> Result<Vec<Line>> {
        let s = self.ocr_scale(scale)?; // may measure the UI scale: before the frame is taken
        let img = self.snap()?;
        let region = Self::region(&img, rx0, ry0, rx1, ry1);
        self.ocr.read(&img, Some(region), s)
    }

    /// Thorough read for pages where a missed line matters (card grids).
    ///
    /// A single OCR pass over a big page drops lines at random (a whole row of cards once).
    /// Different scales and bands miss different lines, so take the union of a few passes.
    pub fn read_union(&mut self, rx0: f64, ry0: f64, rx1: f64, ry1: f64) -> Result<Vec<Line>> {
        let (s1, s15, s2) = (self.ocr_scale(1.0)?, self.ocr_scale(1.5)?, self.ocr_scale(2.0)?);
        let (overlap, near_x, near_y) = (self.px(40.0)?, self.px(30.0)?, self.px(10.0)?);
        let img = self.snap()?;
        let h = img.height() as i32;
        let (x, y, rw, rh) = Self::region(&img, rx0, ry0, rx1, ry1);
        let mut found = Vec::new();
        for s in [s15, s2] {
            found.extend(self.ocr.read(&img, Some((x, y, rw, rh)), s)?);
        }
        let bands = 3;
        for i in 0..bands {
            let y0 = (y + (i * rh).div_euclid(bands) - overlap).max(0);
            let y1 = (y + ((i + 1) * rh).div_euclid(bands) + overlap).min(h);
            found.extend(self.ocr.read(&img, Some((x, y0, rw, y1 - y0)), s1)?);
        }
        let mut merged: Vec<Line> = Vec::new();
        for ln in found {
            match merged.iter().position(|m| (m.cx() - ln.cx()).abs() < near_x && (m.cy() - ln.cy()).abs() < near_y) {
                None => merged.push(ln),
                Some(at) => {
                    if alnum_count(&ln.text) > alnum_count(&merged[at].text) {
                        merged[at] = ln; // the fuller read of the same line
                    }
                }
            }
        }
        // The bands overlap past the region's edge: drop what lies outside.
        Ok(merged
            .into_iter()
            .filter(|ln| y <= ln.cy() && ln.cy() <= y + rh && x <= ln.cx() && ln.cx() <= x + rw)
            .collect())
    }

    /// The status bar: running skill, detail, its level, the bank counter and the GP rate.
    pub fn status(&mut self) -> Result<Status> {
        const COMBAT_PARTS: [&str; 8] = ["Attack", "Strength", "Defence", "Hitpoints", "Ranged", "Magic", "Prayer", "Slayer"];
        // Python measured the scale after taking the frame (`snap` before `px`), so the very first
        // status after a start read an unscaled frame. Measure first here.
        let bar_h = self.px(55.0)?;
        let (s1, s2, s_top) = (self.ocr_scale(1.0)?, self.ocr_scale(2.0)?, self.ocr_scale(2.0)?);
        let (top_y, top_h) = (self.px(50.0)?, self.px(30.0)?);
        let img = self.snap()?;
        let (w, h) = (img.width() as f64, img.height() as i32);

        // "Smithing" next to its anvil icon came back as "ngl" at the normal OCR scale, every time;
        // a second pass at double scale reads it.
        let mut bar = Vec::new();
        let mut words: Vec<String> = Vec::new();
        let (mut best_r, mut skill, mut at) = (0.0f64, None::<&str>, 0usize);
        let mut detail_from: Option<usize> = None;
        for s in [s1, s2] {
            bar = self.ocr.read(&img, Some((0, h - bar_h, (w * 0.40) as i32, bar_h)), s)?;
            // OCR often merges the whole bar into one noisy line, so split it into words and split
            // merged words ("SmithinglCIronBar") again.
            let joined = bar.iter().map(|ln| ln.text.as_str()).collect::<Vec<_>>().join(" ");
            tracing::debug!("status bar at x{s:.2}: {joined:?}");
            words.clear();
            for word in WORD_SPLIT.split(&joined).filter(|w| !w.is_empty()) {
                match split_merged_skill(word) {
                    Some(parts) => words.extend(parts),
                    None => words.push(word.to_string()),
                }
            }
            // The skill comes first and the detail after it ("Herblore | Fishing Potion P1-A"): take
            // the first word that reads as a skill, else the best match anywhere.
            (best_r, skill, at, detail_from) = (0.0, None, 0, None);
            for (i, word) in words.iter().enumerate() {
                if word.chars().count() < 4 {
                    continue;
                }
                let (mut r, mut name) = best_skill(word);
                let mut end = i;
                // A name split in two ("Rune crafting") would read as the shorter skill ("Crafting"):
                // the word with the next one joined on, when that is the better match.
                if let Some(next) = words.get(i + 1) {
                    let (r2, name2) = best_skill(&format!("{word}{next}"));
                    if r2 >= 0.8 && r2 > r {
                        (r, name, end) = (r2, name2, i + 1);
                    }
                }
                if r >= 0.8 {
                    (best_r, skill, at) = (r, Some(name), end);
                    // No activity shows a combat skill in the bar (a fight shows "Combat"): such a word first is
                    // a monster's name with "Combat" unread. "Magic Cow" read as Magic | Cow, and the fight was
                    // "over" and started again every 30 s.
                    if COMBAT_PARTS.contains(&name) {
                        (skill, detail_from) = (Some("Combat"), Some(i));
                    }
                    // A skill word right before "Potion" is the potion's name with "Herblore" unread: "Crafting
                    // Potion PI-A" stopped a Herblore step as "Create started Crafting - wrong page".
                    // In the same way "Crafting Stall" is a stall with "Thieving" unread.
                    if let Some(owner) = words.get(end + 1).and_then(|n| text::owner_of(name, n)) {
                        (skill, detail_from) = (Some(owner), Some(i));
                    }
                    break;
                }
                if r > best_r {
                    (best_r, skill, at) = (r, Some(name), end);
                }
            }
            if best_r >= 0.75 {
                break;
            }
        }
        if best_r < 0.75 {
            skill = None;
        }
        let mut detail_words: Vec<String> = Vec::new();
        if skill.is_some() {
            for word in &words[detail_from.unwrap_or(at + 1)..] {
                let word = LEADING_NON_ALPHA.replace(word, "").to_string();
                let n = norm(&word);
                if DIGIT.is_match(&word) || matches!(n.as_str(), "level" | "left" | "hr") {
                    break;
                }
                if n.chars().count() <= 1 {
                    // separator glyphs read as "I", "g", ...
                    if !detail_words.is_empty() {
                        break;
                    }
                    continue;
                }
                detail_words.push(word);
            }
        }
        let detail = detail_words.join(" ");

        let (mut used, mut total) = (None, None);
        for ln in self.ocr.read(&img, Some(((w * 0.20) as i32, top_y, (w * 0.10) as i32, top_h)), s_top)? {
            if let Some((a, b)) = bank_pair(&ln.text) {
                (used, total) = (Some(a), Some(b));
            }
        }
        if used.is_none() {
            // The small strip came back empty: read the whole stretch of the top bar.
            for ln in self.read_union(0.07, 0.0, 0.50, 0.08)? {
                if let Some(m) = BANK_PAIR_LOOSE.captures(ln.text.trim())
                    && let (Ok(a), Ok(b)) = (m[1].parse::<u64>(), m[2].parse::<u64>())
                        && b >= 50 && a <= b {
                            (used, total) = (Some(a), Some(b));
                        }
            }
            self.img = Some(img.clone());
        }
        let mut sorted: Vec<&Line> = bar.iter().collect();
        sorted.sort_by_key(|ln| ln.x);
        let text = sorted.iter().map(|ln| ln.text.as_str()).collect::<Vec<_>>().join(" ");
        let level = bar_level(&text);
        let gp_hour = if skill.is_some() { self.gp_per_hour(&img)? } else { None };
        Ok(Status { skill: skill.map(str::to_string), detail, bank_used: used, bank_max: total, level, gp_hour })
    }

    /// The status bar's GP per hour ("[chest + coins] +3,600.00/hr"): the rate with gold (or, on
    /// Runecrafting, light blue) coins just left of it. Item rates look the same without coins.
    pub fn gp_per_hour(&mut self, img: &RgbImage) -> Result<Option<i64>> {
        let bar_h = self.px(55.0)?;
        let coin_w = self.px(45.0)?;
        let s = self.ocr_scale(1.3)?;
        let (w, h) = (img.width() as f64, img.height() as i32);
        let top = h - bar_h;
        for ln in self.ocr.read(img, Some(((w * 0.34) as i32, top, (w * 0.30) as i32, bar_h)), s)? {
            let text = ln.text.replace(['O', 'o'], "0");
            let nchars = text.chars().count().max(1);
            for m in RATE.captures_iter(&text) {
                let whole = m.get(0).unwrap();
                let start_chars = text[..whole.start()].chars().count();
                let x = (ln.x as f64 + ln.w as f64 * start_chars as f64 / nchars as f64) as i32;
                let (y0, y1) = ((ln.y - 2).max(0), (ln.y + ln.h + 2).min(h));
                let (x0, x1) = ((x - coin_w).max(0), x.min(img.width() as i32));
                let mut coins = 0;
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let p = img.get_pixel(xx as u32, yy as u32);
                        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
                        let gold = r > 200 && g > 150 && b < 90 && r - b > 120;
                        let blue = b > 180 && g > 120 && r < 90 && b - r > 120;
                        coins += (gold || blue) as i32;
                    }
                }
                if coins >= 12 {
                    let digits: String = m[2].chars().filter(|c| c.is_ascii_digit()).collect();
                    let Ok(mut value) = digits.parse::<i64>() else { continue };
                    if value >= 100_000 && !RATE_DECIMALS.is_match(whole.as_str()) {
                        // The GP rate always has two decimals; a lost point made "+36,708.00" 3,670,800.
                        value /= 100;
                    }
                    return Ok(Some(if &m[1] == "-" { -value } else { value }));
                }
            }
        }
        Ok(None)
    }

    /// Levels of every skill the sidebar shows, from one thorough read ("Cooking  22/99"), in the
    /// order they were read. A name read twice keeps its first place and the last value.
    pub fn skill_levels(&mut self) -> Result<Vec<(String, u32)>> {
        let near = self.px(14.0)?;
        let side = self.read_union(0.0, 0.06, 0.10, 0.98)?;
        let mut out: Vec<(String, u32)> = Vec::new();
        for ln in &side {
            let words = ICON_GLYPHS.replace(&ln.text, "");
            let bare = TRAILING_LEVEL.replace(&words, "");
            let Some(name) = SKILLS.iter().find(|s| similar(&bare, s) >= 0.88) else { continue };
            let level = LEVEL_AT_END.captures(&ln.text).and_then(|c| c[1].parse::<u32>().ok()).or_else(|| {
                side.iter()
                    .filter(|o| (o.cy() - ln.cy()).abs() < near && o.cx() > ln.cx())
                    .find_map(|o| LEVEL_ALONE.captures(o.text.trim()).and_then(|c| c[1].parse::<u32>().ok()))
            });
            if let Some(level) = level {
                match out.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = level,
                    None => out.push((name.to_string(), level)),
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_level_is_not_the_current_one() {
        assert_eq!(bar_level("Cooking Beef Level 66 7h 42m left to Level 67 5,280"), Some(66));
        assert_eq!(bar_level("Cooking Beef 7h 42m left to Level 67 5,280"), Some(66));
        assert_eq!(bar_level("Cooking Beef"), None);
    }

    #[test]
    fn the_bank_counter_leaves_out_the_gold() {
        assert_eq!(bank_pair("322 / 770 783.6K"), Some((322, 770)));
        assert_eq!(bank_pair("322 / 770 1.2M"), Some((322, 770)));
        assert_eq!(bank_pair("3 22 / 7 70"), Some((322, 770)));
        assert_eq!((bank_pair("322 / 770783"), bank_pair("773 / 295"), bank_pair("Bank")), (None, None, None));
    }
}
