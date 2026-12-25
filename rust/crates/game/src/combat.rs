//! The Combat page, ported from `bot/game.py`: `combat_vitals`, `combat_eat`, the stance buttons
//! (`stance_buttons`, `stance_trains_real`, `current_stance`, `set_stance`), the loadout header
//! (`loadout`, `set_loadout`), `start_fight`, the Slayer task block (`slayer_task`, `jump_to_enemy`),
//! `_close_popup` and `run_from_combat`. `open_combat` is in `nav`, the HP bar markers in `thieving`.
//!
//! Combat is an activity like Thieving: the own HP bar sits top left ("336 / 340" in white over the red
//! fill), the food of the Combat slot and its Eat button at the bottom, the area and monster are picked
//! in a popup, and the status bar reads "Combat <monster>" while a fight runs.
//!
//! Not ported: `stance_trains` (the posted-hover tooltip read; the tooltip no longer shows for a posted
//! hover, `stance_trains_real` replaced it).

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{debug, info, warn};

use crate::small::{Ink, sentence_read};
use crate::text::{find, find_where, norm, similar};
use crate::thieving::Vitals;
use crate::Game;

/// Every stance a weapon can have (melee, ranged, magic).
pub const STANCES: &[&str] = &["Stab", "Slash", "Block", "Crush", "Accurate", "Powerful", "Long-Range", "Empowered", "Focused"];
/// The melee skills a stance trains.
pub const MELEE: &[&str] = &["Attack", "Strength", "Defence"];

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(HP_ONLY, r"^(\d+)\s*/\s*(\d+)$");
re!(TASK_PROGRESS, r"^\s*(\d+)\s*/\s*(\d+)\s*$");

/// One Slayer master's card in the Slayer Masters popup.
#[derive(Debug, Clone)]
pub struct MasterTask {
    pub master: String,
    pub monster: String,
    pub area: String,
    pub done: Option<i64>,
    pub total: Option<i64>,
    /// Fight Now is green: the fight can start.
    pub enabled: bool,
    pub button: Line,
}
re!(HP_ANY, r"(\d+)\s*/\s*(\d+)");
re!(FOOD_LINE, r"\+\s*(\d+)\s*HP");
re!(FOOD_HEAL, r"\+\s*(\d+)");
re!(COUNT_ONLY, r"^[\d,]{1,7}$");
re!(STANCE_HEAD, r"Attack Stance\s+(\w+)");
re!(LOADOUT_NAME, r"^[A-Za-z ]{3,}$");
re!(QUEST_AREA, r"Act\s*\d|Quest");
re!(PROGRESS, r"^\s*([\dOo,]+)\s*/\s*([\dOo,]+)\s*$");
re!(PROGRESS_MERGED, r"^\s*[\dOo,]{3,7}\s*$");
re!(PROGRESS_LOOSE, r"^\s*([\dOo,]+)\s*[/|\\Il]\s*([\dOo,]+)\s*$");
re!(MONSTER_NAME, r"^[A-Za-z][A-Za-z' -]{3,}$");

/// What the Combat page taught (Python: attributes on `Game`).
#[derive(Debug, Clone, Default)]
pub struct CombatMemory {
    /// The max HP read before: another one is a misread until it comes back three times.
    pub hp_max_seen: Option<i64>,
    /// (new max, reads in a row) while a different max keeps coming back.
    pub hp_max_new: (Option<i64>, u32),
    /// Max HP by the Hitpoints level in the save (10 per level); None without a save.
    pub hp_max_level: Option<i64>,
    /// The last HP read that the bar's fill contradicted (logged once per value).
    pub hp_misread: i64,
}

impl CombatMemory {
    /// Is this max HP believable? A max that differs from the one seen before is a misread ("3/90" in a
    /// fight at 390 max HP), unless the same new max comes back three times (Hitpoints went up).
    /// With the Hitpoints level known, a max far from it is never right, however often it comes back: "25/50" at 530
    /// was read three times, the bot ate at half HP and noted an auto-eat line of 12.
    pub fn accept_max(&mut self, hp_max: i64) -> bool {
        if self.hp_max_level.is_some_and(|known| known > 0 && (hp_max * 3 < known * 2 || hp_max * 2 > known * 3)) {
            return false;
        }
        match self.hp_max_seen {
            Some(seen) if seen != hp_max => {
                let streak = if self.hp_max_new.0 == Some(hp_max) { self.hp_max_new.1 + 1 } else { 1 };
                self.hp_max_new = (Some(hp_max), streak);
                if streak >= 3 {
                    self.hp_max_seen = Some(hp_max);
                    return true;
                }
                false
            }
            _ => {
                (self.hp_max_seen, self.hp_max_new) = (Some(hp_max), (None, 0));
                true
            }
        }
    }
}

/// The number on the "Max Hit" row of a stats panel, in the label's own line or right of it.
pub fn panel_max_hit(lines: &[Line], px: &dyn Fn(f64) -> i32) -> Option<i64> {
    let number = |s: &str| s.trim().replace([',', '.'], "").parse::<i64>().ok().filter(|n| *n > 0);
    let is_label = |s: &str| similar(s.trim(), "Max Hit") >= 0.85;
    lines.iter().find_map(|ln| {
        if is_label(&ln.text) {
            return lines
                .iter()
                .filter(|o| o.x > ln.x + ln.w && (o.cy() - ln.cy()).abs() < px(8.0))
                .min_by_key(|o| o.x)
                .and_then(|o| number(&o.text));
        }
        let (label, value) = ln.text.trim().rsplit_once(' ')?;
        if is_label(label) { number(value) } else { None }
    })
}

/// "336 / 340" as (HP, max). Not a level: the sidebar's "15/99" looks just like an HP reading, so a max of
/// 99 never counts, and HP above its max is a misread.
pub fn parse_hp(text: &str, whole: bool) -> Option<(i64, i64)> {
    let c = if whole { HP_ONLY.captures(text.trim())? } else { HP_ANY.captures(text)? };
    let (hp, mut max): (i64, i64) = (c[1].parse().ok()?, c[2].parse().ok()?);
    // Max HP is 10 per Hitpoints level, so 990 at most: a fourth digit is the bar's edge read as a number. "303/5207"
    // for 520 put the max-hit marker ten times too high (442 for 44), and the bot ate at full HP and fled.
    if (1000..10000).contains(&max) {
        max /= 10;
    }
    (hp <= max && max != 99).then_some((hp, max))
}

/// The food count under the "+82 HP" line: "[chest] 177". OCR reads the chest icon as a digit or letter
/// ("8176", "S 177"), so a line that starts right of the chest (`clean_x`) is the number itself; one that
/// starts earlier has the chest in it, and then only the word after a space counts ("a 148").
pub fn food_count_under(under: &[&Line], clean_x: i32) -> Option<i64> {
    let parse = |t: &str| t.replace(',', "").parse::<i64>().ok();
    if let Some(clean) = under.iter().find(|ln| ln.x >= clean_x && COUNT_ONLY.is_match(ln.text.trim())) {
        return parse(clean.text.trim());
    }
    let top = under.iter().min_by_key(|ln| ln.cy())?;
    let words: Vec<&str> = top.text.split_whitespace().collect();
    match words.last() {
        Some(last) if words.len() > 1 && COUNT_ONLY.is_match(last) => parse(last),
        _ => None,
    }
}

/// What a stance trains, from its tooltip text. Since v0.11.7 the tooltip also shows the XP split
/// ("Attack 50%"); 0% trains nothing.
pub fn stance_trains_from(words: &str) -> Vec<String> {
    MELEE
        .iter()
        .filter(|s| {
            let named = Regex::new(&format!(r"(?i){s}\s*(?:XP|Experience)")).unwrap();
            let share = Regex::new(&format!(r"(?i){s}\W{{0,3}}(\d+)\s*%")).unwrap();
            named.is_match(words) || share.captures_iter(words).any(|c| c[1].parse::<u32>().is_ok_and(|p| p > 0))
        })
        .map(|s| s.to_string())
        .collect()
}

/// The stance named in Offensive Stats ("Attack Stance  Block"), from that one line.
pub fn stance_in_line(text: &str) -> Option<String> {
    STANCE_HEAD.captures(text).map(|c| c[1].to_string())
}

/// The loadout header: the plain word line right above "Equipment". Without that line, the topmost plain word
/// line that is not "Equipment". The header sits a fixed distance under the top edge (the UI scales with the
/// width): a band from 0.17 to 0.24 of the height missed "Melee" at y 242 of a 1004 px frame.
pub fn loadout_head<'a>(lines: &'a [Line], px: &dyn Fn(f64) -> i32) -> Option<&'a Line> {
    let named = |ln: &&Line| LOADOUT_NAME.is_match(ln.text.trim()) && !ln.text.to_lowercase().contains("equipment");
    if let Some(eq) = lines.iter().find(|ln| similar(ln.text.trim(), "Equipment") >= 0.85) {
        return lines
            .iter()
            .filter(named)
            .filter(|ln| ln.cy() < eq.cy() && eq.cy() - ln.cy() < px(70.0) && (ln.cx() - eq.cx()).abs() < px(140.0))
            .max_by_key(|ln| ln.cy());
    }
    lines.iter().filter(named).min_by_key(|ln| ln.cy())
}

/// The stats tab (first of the row right of the loadout header), reference px from the header's centre.
const STATS_TAB_DX: f64 = 252.0;

/// "Combat Style  Ranged": the style the weapon on the selected loadout fights with.
pub fn style_from_lines(lines: &[Line], px: &dyn Fn(f64) -> i32) -> Option<String> {
    let label = lines.iter().find(|l| similar(l.text.trim(), "Combat Style") >= 0.85)?;
    lines
        .iter()
        .filter(|l| (l.cy() - label.cy()).abs() < px(10.0) && l.x > label.x + label.w)
        .find_map(|l| {
            let word = l.text.split_whitespace().next().unwrap_or("");
            ["Melee", "Ranged", "Magic"].iter().find(|s| similar(word, s) >= 0.8).map(|s| s.to_string())
        })
}

/// The Magic Spells tab sits right of the loadout header, at its height (reference px, measured at UI 0.866).
const MAGIC_TAB_DX: f64 = 450.0;
/// The spell grid (4 wide, in the book's order) from the centre of the "Standard Spells" button.
const SPELL_GRID_DX: f64 = -120.0;
const SPELL_GRID_DY: f64 = 122.0;
const SPELL_PITCH: f64 = 71.6;

/// Centre of spell cell `index` (book order, 4 per row) given the "Standard Spells" button.
/// The part of an OCR line from `word` on. The icon in front of "Standard Spells" was read as "'S" and widened the line
/// to the left: the spell grid, placed from its centre, moved with it, every click missed and two whole Magic turns
/// went by trying every staff in the bank.
pub fn words_only(line: &Line, word: &str) -> Line {
    let text = line.text.trim_start();
    let total = text.chars().count().max(1) as i32;
    let Some(at) = text.find(word).map(|b| text[..b].chars().count() as i32).filter(|&n| n > 0) else {
        return line.clone();
    };
    let cut = line.w * at / total;
    Line { text: text[text.find(word).unwrap()..].to_string(), x: line.x + cut, y: line.y, w: line.w - cut, h: line.h }
}

pub fn spell_cell(std: &Line, index: usize, px: &dyn Fn(f64) -> i32) -> (i32, i32) {
    let (col, row) = ((index % 4) as f64, (index / 4) as f64);
    (std.cx() + px(SPELL_GRID_DX + col * SPELL_PITCH), std.cy() + px(SPELL_GRID_DY + row * SPELL_PITCH))
}

/// The selected spell's cell has a green background; the others are near black (23,66,20 against 24,23,21).
/// Two patches in opposite corners of the cell, clear of the icon.
pub fn spell_cell_green(img: &image::RgbImage, cx: i32, cy: i32, px: &dyn Fn(f64) -> i32) -> bool {
    let d = px(22.0);
    let patch = |x0: i32, y0: i32| -> Option<(f64, f64, f64)> {
        let (mut r, mut g, mut b, mut n) = (0.0, 0.0, 0.0, 0.0);
        for y in y0 - 2..=y0 + 2 {
            for x in x0 - 2..=x0 + 2 {
                if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
                    continue;
                }
                let p = img.get_pixel(x as u32, y as u32);
                (r, g, b, n) = (r + p[0] as f64, g + p[1] as f64, b + p[2] as f64, n + 1.0);
            }
        }
        (n > 0.0).then(|| (r / n, g / n, b / n))
    };
    [patch(cx - d, cy - d), patch(cx + d, cy + d)]
        .into_iter()
        .all(|p| p.is_some_and(|(r, g, b)| g > r + 25.0 && g > b + 25.0))
}

fn progress_number(group: &str) -> i64 {
    let digits: String = group.replace(['O', 'o'], "0").chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

/// Slayer progress "12 / 27" as (done, needed). OCR reads a zero as "O".
pub fn parse_progress(text: &str) -> Option<(i64, i64)> {
    PROGRESS.captures(text).map(|c| (progress_number(&c[1]), progress_number(&c[2])))
}

/// A progress whose slash OCR read as a digit ("23127" for "23 / 27", "23 171" for "23 / 71"): that spot is
/// read again.
pub fn progress_merged(text: &str) -> bool {
    let joined: String = text.split_whitespace().collect();
    PROGRESS.captures(text).is_none() && PROGRESS_MERGED.is_match(&joined)
}

/// The second read of a merged progress, where the slash can still come back as "|", "I" or "l".
pub fn parse_progress_loose(text: &str) -> Option<(i64, i64)> {
    PROGRESS_LOOSE.captures(text).map(|c| (progress_number(&c[1]), progress_number(&c[2])))
}

/// The Slayer task as (monster, kills done, kills needed), from the lines under the "Slayer Task" head.
/// `reread` reads a merged progress line again (`progress_merged`). The monster's picture left of the
/// name reads as a few stray letters ("STL"): the longest word line right above the progress is the name.
pub fn slayer_from_lines(
    lines: &[Line],
    px: &dyn Fn(f64) -> i32,
    reread: &mut dyn FnMut(&Line) -> Option<String>,
) -> Option<(String, i64, i64)> {
    let head = find(lines, "Slayer Task", 0.8)?;
    let below: Vec<&Line> = lines.iter().filter(|ln| 0 < ln.cy() - head.cy() && ln.cy() - head.cy() < px(140.0)).collect();
    for ln in &below {
        let mut progress = parse_progress(&ln.text);
        if progress.is_none() && progress_merged(&ln.text) {
            progress = reread(ln).and_then(|raw| parse_progress_loose(&raw));
        }
        let Some((done, total)) = progress else { continue };
        let name = below
            .iter()
            .filter(|n| 0 < ln.cy() - n.cy() && ln.cy() - n.cy() < px(45.0) && MONSTER_NAME.is_match(n.text.trim()))
            .max_by_key(|n| n.text.trim().chars().count());
        if let Some(name) = name
            && total > 0
        {
            return Some((name.text.trim().to_string(), done, total));
        }
    }
    None
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds.max(0.0)));
}

fn is_eat(ln: &Line) -> bool {
    ln.text.trim().chars().count() <= 4
}

impl<S: FrameSource> Game<S> {
    /// Own HP (bar top left) and the food in the Combat slot (left of the Eat button). Combat page open.
    pub fn combat_vitals(&mut self) -> Result<Vitals> {
        let mut v = Vitals::default();
        // Left of 0.11 w is the sidebar, whose skill levels ("15/99") look just like an HP reading. The HP
        // bar hangs a fixed distance under the top edge (the UI scales with the width, not the height), so
        // its band is in px, not a fraction of the height.
        let (y0, y1) = (self.px(100.0)?, self.px(180.0)?);
        let h = self.frame()?.height() as f64;
        let (mut hp, mut hp_max) = (None, None);
        for ln in self.read_union(0.11, y0 as f64 / h, 0.45, y1 as f64 / h)? {
            if let Some((a, b)) = parse_hp(&ln.text, true) {
                (hp, hp_max) = (Some(a), Some(b));
            }
        }
        if hp.is_none() {
            // White digits on the red bar, crossed by marker lines: read the cleaned bar.
            let img = self.frame()?;
            let w = img.width() as f64;
            for text in self.white_text_reads(&img, (w * 0.11) as i32, y0, (w * 0.31) as i32, y1 - y0)? {
                if let Some((a, b)) = parse_hp(&text, false) {
                    (hp, hp_max) = (Some(a), Some(b));
                    break;
                }
            }
        }
        if let Some(m) = hp_max
            && !self.combat.accept_max(m)
        {
            (hp, hp_max) = (None, None);
            // The bar is there, its text is cut: its fill and the Hitpoints level still give HP.
            if let (Some(known), Some(fill)) = (self.combat.hp_max_level, self.hp_fill("combat")?) {
                (hp, hp_max) = (Some((fill * known as f64).round_ties_even() as i64), Some(known));
            }
        }
        let fill = self.hp_fill("combat")?;
        if let (Some(a), Some(b), Some(fill)) = (hp, hp_max, fill)
            && b > 0
            && (a as f64 / b as f64) < fill - 0.25
        {
            // At UI scale 0.68 "336 / 340" came back as "3/340", "1/340", "37/340" while the bar was full: the
            // bot ate seven times for nothing. The red fill of the bar decides then.
            if self.combat.hp_misread != a {
                self.combat.hp_misread = a; // once per value: the same misread comes back every second
                info!("combat: HP read {a}/{b} but the bar is {:.0}% full - taking the bar", fill * 100.0);
            }
            hp = Some((fill * b as f64).round_ties_even() as i64);
        }
        (v.hp, v.hp_max) = (hp, hp_max);
        let low = self.read_union(0.22, 0.84, 0.52, 0.99)?;
        if let Some(food) = low.iter().find(|ln| FOOD_LINE.is_match(&ln.text)) {
            v.food_heal = FOOD_HEAL.captures(&food.text).and_then(|c| c[1].parse().ok());
            // The chest starts under the "+" of "+82 HP" and the number about 30 px further. Cutting 24 px off
            // a clean "381" left "3" or "1".
            let (near_y, near_x, clean) = (self.px(40.0)?, self.px(60.0)?, self.px(22.0)?);
            let under: Vec<&Line> = low
                .iter()
                .filter(|ln| 0 < ln.cy() - food.cy() && ln.cy() - food.cy() < near_y && (ln.cx() - food.cx()).abs() < near_x)
                .collect();
            v.food_count = food_count_under(&under, food.x + clean);
            if v.food_count.is_none() {
                let (dx, dy, w, h) = (self.px(31.0)?, self.px(6.0)?, self.px(64.0)?, self.px(36.0)?);
                v.food_count = self.soft_number(food.x + dx, food.y + food.h + dy, w, h, 12.0)?;
            }
        }
        Ok(v)
    }

    /// Is the Combat page on screen now? The title, or the "Run from Combat" button (the title is not
    /// always read during a fight). Reads only.
    pub fn combat_here(&mut self) -> Result<bool> {
        if find(&self.read(0.30, 0.0, 0.56, 0.07, 1.0)?, "Combat", 0.8).is_some() {
            return Ok(true);
        }
        Ok(find(&self.read_union(0.60, 0.84, 1.0, 0.99)?, "Run from Combat", 0.8).is_some())
    }

    /// The stance named in Offensive Stats ("Attack Stance  Block"); the name can be a line of its own
    /// right of the label.
    pub fn current_stance(&mut self) -> Result<Option<String>> {
        let lines = self.read_union(0.25, 0.15, 0.50, 0.70)?;
        let Some(head) = lines.iter().find(|ln| ln.text.contains("Attack Stance")) else { return Ok(None) };
        if let Some(name) = stance_in_line(&head.text) {
            return Ok(Some(name));
        }
        let near = self.px(10.0)?;
        Ok(lines
            .iter()
            .find(|ln| (ln.cy() - head.cy()).abs() < near && ln.x > head.x + head.w)
            .map(|ln| ln.text.trim().to_string()))
    }

    /// Combat page: name of the selected loadout ("Melee", "Ranged"), the header above Equipment.
    pub fn loadout(&mut self) -> Result<Option<String>> {
        let lines = self.read_union(0.10, 0.10, 0.26, 0.40)?;
        let px = self.px_fn()?;
        Ok(loadout_head(&lines, &px).map(|ln| ln.text.trim().to_string()))
    }

    /// Combat page: the Slayer task as (monster, kills done, kills needed); None when no task block shows.
    pub fn slayer_task(&mut self) -> Result<Option<(String, i64, i64)>> {
        let lines = self.read_union(0.20, 0.64, 0.50, 0.92)?;
        let img = self.frame()?;
        let px = self.px_fn()?;
        let ocr = &self.ocr;
        // The slash often comes back as a 1 ("23127"): read that spot again with its soft edges. The OCR box
        // of a merged read can sit half a line too high: take a generous band.
        let mut reread = |ln: &Line| -> Option<String> {
            let (x, y) = (ln.x - px(6.0), ln.cy() - px(18.0));
            let (w, h) = (ln.w + px(6.0) + px(10.0), px(18.0) + px(22.0));
            let ink = Ink::from_crop(&img, x, y, w, h, |r, g, b| {
                let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
                if hi - lo < 60.0 { ((lo - 70.0) / 150.0).clamp(0.0, 1.0) } else { 0.0 }
            })?;
            sentence_read(ocr, &ink)
        };
        Ok(slayer_from_lines(&lines, &px, &mut reread))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Press Eat at the bottom of the Combat page.
    pub fn combat_eat(&mut self) -> Result<bool> {
        let lines = self.read_union(0.30, 0.84, 0.60, 0.99)?;
        let Some(btn) = find_where(&lines, "Eat", 0.8, is_eat).cloned() else {
            warn!("combat: Eat button not found");
            return Ok(false);
        };
        self.click(&btn, "eat", 0.5, true)?;
        Ok(true)
    }

    /// The safety eat while the user plays: past the guard that stands back for them, Combat page only.
    pub fn combat_eat_unguarded(&mut self) -> Result<bool> {
        let lines = self.read_union(0.30, 0.84, 0.60, 0.99)?;
        let Some(btn) = find_where(&lines, "Eat", 0.8, is_eat).cloned() else { return Ok(false) };
        if !self.dry_run {
            self.win.click(btn.cx() as f64, btn.cy() as f64, Duration::from_millis(60))?;
        }
        pause(0.5);
        Ok(true)
    }

    /// Stance buttons of the equipped weapon. They sit under "Stance" at the bottom of the equipment
    /// panel, below the fold: scroll that panel down first.
    pub fn stance_buttons(&mut self) -> Result<Vec<Line>> {
        let read = |g: &mut Self| -> Result<Vec<Line>> {
            let found: Vec<Line> = g
                .read_union(0.10, 0.30, 0.30, 0.95)?
                .into_iter()
                .filter(|ln| STANCES.iter().any(|s| similar(ln.text.trim(), s) >= 0.9))
                .collect();
            // The stats panel beside it lists "Evasion ratings" under the same names (Stab, Slash, Crush, Block,
            // Accurate, ...) in one column: the Block click went there for a day. A column of four or more is it.
            let near = g.px(12.0)?;
            Ok(found.iter().filter(|ln| found.iter().filter(|o| (o.x - ln.x).abs() < near).count() < 4).cloned().collect())
        };
        let mut found = read(self)?;
        if found.is_empty() {
            let (w, h) = self.win.size()?;
            self.win.scroll((w as f64 * 0.20).trunc(), (h as f64 * 0.62).trunc(), -5)?;
            self.park_mouse()?;
            pause(0.6);
            found = read(self)?;
        }
        Ok(found)
    }

    /// What every stance of the equipped weapon trains, from its tooltip. The tooltip ignores a posted
    /// hover, so this takes the real mouse: only when the caller checked that it may be used (the user is
    /// away). Combat page open.
    pub fn stance_trains_real(&mut self) -> Result<Vec<(String, Vec<String>)>> {
        let buttons = self.stance_buttons()?;
        let mut out = Vec::new();
        if buttons.is_empty() {
            return Ok(out);
        }
        let s2 = self.ocr_scale(2.0)?;
        let mut m = self.win.real_mouse()?;
        for btn in &buttons {
            m.hover(btn.cx() as f64, btn.cy() as f64, Duration::from_secs_f64(1.4))?;
            // The tooltip can show near the button or top right: read both.
            let mut words: Vec<String> = self.read_union(0.10, 0.30, 0.60, 0.95)?.into_iter().map(|ln| ln.text).collect();
            let img = self.frame()?;
            let (w, h) = (img.width() as f64, img.height() as f64);
            let region = ((w * 0.60) as i32, 0, (w * 0.28) as i32, (h * 0.10) as i32);
            words.extend(self.ocr.read(&img, Some(region), s2)?.into_iter().map(|ln| ln.text));
            out.push((btn.text.trim().to_string(), stance_trains_from(&words.join(" "))));
        }
        drop(m);
        let text: Vec<String> = out.iter().map(|(k, v)| format!("{k} trains {}", if v.is_empty() { "?".into() } else { v.join(", ") })).collect();
        info!("stances: {}", text.join("; "));
        Ok(out)
    }

    pub fn set_stance(&mut self, name: &str) -> Result<bool> {
        let buttons = self.stance_buttons()?;
        let Some(btn) = find(&buttons, name, 0.9).cloned() else {
            warn!("combat: stance {name} not available with this weapon");
            return Ok(false);
        };
        self.click(&btn, &format!("stance {name}"), 0.4, true)?;
        if self.dry_run || self.current_stance()?.is_some_and(|s| similar(&s, name) >= 0.9) {
            return Ok(true);
        }
        // Block was clicked every Melee turn for a day and the stance stayed Slash (Defence stuck at 40): the
        // posted click does not always take. The real mouse, when the user is away.
        if self.real_allowed() {
            let mut m = self.win.real_mouse()?;
            m.click(btn.cx() as f64, btn.cy() as f64, std::time::Duration::from_secs_f64(0.4))?;
            drop(m);
            if self.current_stance()?.is_some_and(|s| similar(&s, name) >= 0.9) {
                info!("combat: stance {name} set with the real mouse");
                return Ok(true);
            }
        }
        warn!("combat: stance {name} did not take - still {}", self.current_stance()?.unwrap_or_else(|| "?".into()));
        Ok(false)
    }

    /// Combat page: the names in the loadout list (opened and closed again with posted clicks).
    pub fn loadout_options(&mut self) -> Result<Vec<String>> {
        let lines = self.read_union(0.10, 0.10, 0.26, 0.40)?;
        let px = self.px_fn()?;
        let Some(head) = loadout_head(&lines, &px).cloned() else { return Ok(Vec::new()) };
        self.click(&head, "open the loadout list", 0.6, false)?;
        let below = self.px(15.0)?;
        let across = self.px(140.0)?;
        let names: Vec<String> = self
            .read_union(0.10, 0.10, 0.30, 0.60)?
            .into_iter()
            .filter(|ln| ln.cy() > head.cy() + below && (ln.cx() - head.cx()).abs() < across && LOADOUT_NAME.is_match(ln.text.trim()))
            .map(|ln| ln.text.trim().to_string())
            .collect();
        self.click(&head, "close the loadout list", 0.4, false)?;
        Ok(names)
    }

    /// Combat page: choose a loadout from the header's list (posted clicks work). Verified after.
    pub fn set_loadout(&mut self, name: &str) -> Result<bool> {
        let lines = self.read_union(0.10, 0.10, 0.26, 0.40)?;
        let px = self.px_fn()?;
        let Some(head) = loadout_head(&lines, &px).cloned() else {
            warn!("combat: loadout header not found");
            return Ok(false);
        };
        if similar(head.text.trim(), name) >= 0.9 {
            return Ok(true);
        }
        self.click(&head, "open the loadout list", 0.6, false)?;
        let below = self.px(15.0)?;
        let opts: Vec<Line> = self
            .read_union(0.10, 0.10, 0.30, 0.60)?
            .into_iter()
            .filter(|ln| ln.cy() > head.cy() + below && similar(ln.text.trim(), name) >= 0.9)
            .collect();
        let Some(opt) = opts.first() else {
            warn!("combat: no loadout {name} in the list");
            self.click(&head, "close the loadout list", 0.4, false)?;
            return Ok(false);
        };
        self.click(opt, &format!("loadout {name}"), 0.8, false)?;
        let ok = similar(&self.loadout()?.unwrap_or_default(), name) >= 0.9;
        info!("combat: loadout {name} {}", if ok { "selected" } else { "did not stick" });
        Ok(ok)
    }

    /// Combat page: the style the selected loadout fights with ("Combat Style" in the stats tab, which is
    /// opened when another tab shows). None when it is not read.
    pub fn combat_style(&mut self) -> Result<Option<String>> {
        let px = self.px_fn()?;
        if let Some(style) = style_from_lines(&self.read_union(0.24, 0.18, 0.50, 0.32)?, &px) {
            return Ok(Some(style));
        }
        let lines = self.read_union(0.10, 0.10, 0.26, 0.40)?;
        let Some(head) = loadout_head(&lines, &px).cloned() else { return Ok(None) };
        let tab = Line { text: "stats tab".into(), x: head.cx() + px(STATS_TAB_DX - 8.0), y: head.cy() - px(8.0), w: px(16.0), h: px(16.0) };
        self.click(&tab, "combat stats tab", 0.8, false)?;
        Ok(style_from_lines(&self.read_union(0.24, 0.18, 0.50, 0.32)?, &px))
    }

    /// The monster's "Max Hit" in its stats panel on the right. None while the next one spawns ("-").
    pub fn enemy_max_hit(&mut self) -> Result<Option<i64>> {
        let px = self.px_fn()?;
        Ok(panel_max_hit(&self.read_union(0.72, 0.15, 1.0, 0.42)?, &px))
    }

    /// The "Standard Spells" button of the Magic Spells tab, when that tab shows.
    fn standard_spells(&mut self) -> Result<Option<Line>> {
        let lines = self.read_union(0.22, 0.16, 0.50, 0.34)?;
        Ok(lines.into_iter().find(|ln| similar(ln.text.trim(), "Standard Spells") >= 0.8).map(|ln| words_only(&ln, "Standard")))
    }

    /// Combat page, the loadout selected: make spell `index` of the standard book (its place in the grid) the
    /// spell. Opens the Magic Spells tab right of the loadout header when it does not show. A spell can only be
    /// picked with a staff or wand on (with another weapon the grid stays grey). True when its cell is green.
    pub fn select_spell(&mut self, index: usize, name: &str) -> Result<bool> {
        let px = self.px_fn()?;
        let mut std = self.standard_spells()?;
        if std.is_none() {
            let lines = self.read_union(0.10, 0.10, 0.26, 0.40)?;
            let Some(head) = loadout_head(&lines, &px).cloned() else {
                warn!("combat: loadout header not found - no spell tab");
                return Ok(false);
            };
            let tab = Line { text: "Magic Spells tab".into(), x: head.cx() + px(MAGIC_TAB_DX - 8.0), y: head.cy() - px(8.0), w: px(16.0), h: px(16.0) };
            self.click(&tab, "Magic Spells tab", 0.8, false)?;
            std = self.standard_spells()?;
        }
        let Some(std) = std else {
            warn!("combat: no Standard Spells button after opening the Magic Spells tab");
            return Ok(false);
        };
        self.click(&std, "Standard Spells", 0.6, false)?;
        let (cx, cy) = spell_cell(&std, index, &px);
        let img = self.snap()?;
        if spell_cell_green(&img, cx, cy, &px) {
            info!("combat: {name} is the spell already");
            return Ok(true);
        }
        let cell = Line { text: name.into(), x: cx - px(12.0), y: cy - px(12.0), w: px(24.0), h: px(24.0) };
        self.click(&cell, &format!("spell {name}"), 0.8, false)?;
        // With the displays off the game draws about 6 frames a second: the cell turned green after the look, and a
        // whole Magic turn went by trying every staff and wand in the bank ("did not stick"). Look for up to 3 s.
        let mut ok = false;
        for _ in 0..6 {
            let img = self.snap()?;
            ok = spell_cell_green(&img, cx, cy, &px);
            if ok {
                break;
            }
            pause(0.5);
        }
        info!("combat: spell {name} {}", if ok { "selected" } else { "did not stick (no staff or wand on?)" });
        if !ok {
            // Water and Earth Strike never stuck at Magic 8 to 17 while Air Strike does: keep the grid to see why.
            self.keep_picture("spell_not_selected.png");
        }
        Ok(ok)
    }

    /// Close a popup with the lone "x" top right.
    pub fn close_popup(&mut self) -> Result<()> {
        if let Some(x) = self.read_union(0.85, 0.08, 1.0, 0.22)?.into_iter().find(|ln| ln.text.trim().to_lowercase() == "x") {
            self.click(&x, "close popup", 0.5, false)?;
        }
        Ok(())
    }

    /// Pick an area and a monster and press Fight (Combat page open). `category` is the popup's tab:
    /// "Combat Areas", or "Quests" (an area per quest, "Act 1 - Pointy Preparation").
    pub fn start_fight(&mut self, area: &str, monster: &str, category: &str) -> Result<bool> {
        let low = self.read_union(0.45, 0.84, 0.80, 0.99)?;
        let opener = find(&low, "No Area Selected", 0.7)
            .or_else(|| find(&low, area, 0.8))
            .or_else(|| find(&low, "Combat Areas", 0.8))
            .or_else(|| low.iter().find(|ln| QUEST_AREA.is_match(&ln.text)))
            .cloned();
        let Some(opener) = opener else {
            warn!("combat: area button not found");
            return Ok(false);
        };
        self.click(&opener, "open the area list", 0.9, false)?;
        // The popup opens on the tab it was left on (or "No Category selected"): pick the tab first. Since
        // quests came, it opened on Quests and "Corrupted Farmlands" was not in the list.
        let top = self.read_union(0.05, 0.08, 0.97, 0.96)?;
        let h = self.frame()?.height() as f64;
        let tabs: Vec<Line> = top.iter().filter(|ln| (ln.cy() as f64) < h * 0.25).cloned().collect();
        if let Some(tab) = find(&tabs, category, 0.85).cloned() {
            self.click(&tab, &format!("category {category}"), 0.6, false)?;
        } else if find(&top, "No Category selected.", 0.7).is_some() {
            warn!("combat: no {category} category in the popup");
        }
        // The list keeps its scroll position: after a Slayer area further down, the first area was out of
        // view ("Corrupted Farmlands not in the list" three times in a row). Scroll both ways.
        let (w, hh) = self.win.size()?;
        let mut place = None;
        let mut seen: Vec<Line> = Vec::new();
        for notches in [0, 10, -10] {
            if notches != 0 {
                self.win.scroll((w as f64 * 0.22).trunc(), (hh as f64 * 0.60).trunc(), notches)?;
                self.park_mouse()?;
                pause(0.5);
            }
            seen = self.read_union(0.10, 0.22, 0.34, 0.96)?;
            place = find(&seen, area, 0.85).cloned();
            if place.is_none() && category == "Quests" {
                // "Act 1 - Pointy" / "Preparation": wrapped over two lines.
                let key = norm(area).split_whitespace().next().unwrap_or("").to_string();
                place = seen.iter().find(|ln| !key.is_empty() && norm(&ln.text).contains(&key)).cloned();
            }
            if place.is_some() {
                break;
            }
        }
        let Some(place) = place else {
            let saw: Vec<&str> = seen.iter().take(8).map(|ln| ln.text.as_str()).collect();
            warn!("combat: area {area} not in the list (saw: {})", if saw.is_empty() { "nothing".into() } else { saw.join(", ") });
            self.close_popup()?;
            return Ok(false);
        };
        self.click(&place, &format!("area {area}"), 0.9, false)?;
        let lines = self.read_union(0.32, 0.18, 0.97, 0.96)?;
        let words = monster.split_whitespace().count();
        let name = lines.iter().find(|ln| {
            let head: Vec<&str> = ln.text.split_whitespace().take(words).collect();
            similar(&head.join(" "), monster) >= 0.85
        });
        let fight = name.and_then(|n| {
            lines.iter().filter(|ln| similar(&ln.text, "Fight") >= 0.9).min_by_key(|f| (f.cy() - n.cy()).abs())
        });
        let Some(fight) = fight.cloned() else {
            warn!("combat: {monster} not found in {area}");
            self.close_popup()?;
            return Ok(false);
        };
        self.click(&fight, &format!("fight {monster}"), 0.9, true)?;
        if self.dry_run {
            self.close_popup()?;
        }
        Ok(true)
    }

    /// Combat page: "Jump To Enemy" in the Slayer Task block starts the fight with the task's monster.
    pub fn jump_to_enemy(&mut self) -> Result<bool> {
        let Some(btn) = find(&self.read_union(0.20, 0.64, 0.50, 0.95)?, "Jump To Enemy", 0.8).cloned() else {
            warn!("combat: Jump To Enemy not found");
            return Ok(false);
        };
        self.click(&btn, "jump to the Slayer task enemy", 0.9, true)?;
        Ok(true)
    }

    /// The Slayer Masters popup (button "Slayer Masters" in the Slayer Task block): one card per master with the
    /// master, the task's monster and area, "33 / 102" and a Fight Now button (green when it can start; locked
    /// masters have none). The popup stays open: `fight_master` or `close_popup` next.
    pub fn slayer_masters(&mut self) -> Result<Vec<MasterTask>> {
        let opener = find(&self.read_union(0.20, 0.60, 0.50, 0.95)?, "Slayer Masters", 0.8).cloned();
        let Some(opener) = opener else {
            warn!("combat: Slayer Masters button not found");
            return Ok(Vec::new());
        };
        self.click(&opener, "open Slayer Masters", 0.9, false)?;
        self.read_masters()
    }

    /// The cards of the open Slayer Masters popup.
    pub fn read_masters(&mut self) -> Result<Vec<MasterTask>> {
        let lines = self.read_union(0.03, 0.08, 0.97, 0.96)?;
        let img = self.frame()?;
        // With a master selected the panel on the right has its own Fight Now, above "Base Reward: 26 per kill": no card.
        let panel_x = (img.width() as f64 * 0.76) as i32;
        let fights: Vec<Line> =
            lines.iter().filter(|ln| ln.cx() < panel_x && similar(&ln.text, "Fight Now") >= 0.8).cloned().collect();
        if fights.is_empty() {
            self.keep_picture("slayer_masters.png");
            warn!("combat: no Fight Now in the Slayer Masters popup");
            return Ok(Vec::new());
        }
        // Cards stand side by side: half the smallest gap between two buttons is a column's reach.
        let mut xs: Vec<i32> = fights.iter().map(|f| f.cx()).collect();
        xs.sort();
        let gap = xs.windows(2).map(|w| w[1] - w[0]).filter(|g| *g > self.px(60.0).unwrap_or(50)).min().unwrap_or(self.px(260.0)?);
        let (reach, tall) = (gap / 2, self.px(330.0)?);
        let mut out = Vec::new();
        for f in &fights {
            let mut col: Vec<&Line> = lines
                .iter()
                .filter(|ln| (ln.cx() - f.cx()).abs() < reach && ln.cy() < f.cy() && f.cy() - ln.cy() < tall)
                .collect();
            col.sort_by_key(|ln| ln.cy());
            let line = col.iter().find_map(|ln| TASK_PROGRESS.captures(&ln.text)).map(|c| (c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0)));
            let progress = self.master_count(&img, f)?.or(line);
            let words: Vec<String> = col
                .iter()
                .map(|ln| ln.text.trim().to_string())
                .filter(|t| {
                    let n = norm(t);
                    n.chars().filter(|c| c.is_alphabetic()).count() >= 3
                        && !TASK_PROGRESS.is_match(t)
                        && similar(t, "Enable Auto Slayer") < 0.7
                        && !n.contains("slayer masters")
                        && !n.contains("tasks")
                })
                .collect();
            let [master, monster, area] = [0, 1, 2].map(|i| words.get(i).cloned().unwrap_or_default());
            // A green button can start the fight; a dark one cannot (Fells: Carrion Crow, 0 / 95).
            let (mut g, mut n) = ([0f64; 3], 0f64);
            for y in f.y..f.y + f.h {
                for x in f.x - self.px(20.0)?..f.x {
                    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
                        let p = img.get_pixel(x as u32, y as u32);
                        (g[0], g[1], g[2], n) = (g[0] + p[0] as f64, g[1] + p[1] as f64, g[2] + p[2] as f64, n + 1.0);
                    }
                }
            }
            let enabled = n > 0.0 && g[1] / n > g[0] / n + 30.0 && g[1] / n > g[2] / n + 20.0;
            out.push(MasterTask { master, monster, area, done: progress.map(|p| p.0), total: progress.map(|p| p.1), enabled, button: f.clone() });
        }
        out.sort_by_key(|t| (t.button.cy() / self.px(100.0).unwrap_or(80), t.button.cx()));
        let shown: Vec<String> = out
            .iter()
            .map(|t| format!("{}: {} {}/{}{}", t.master, t.monster, t.done.unwrap_or(-1), t.total.unwrap_or(-1), if t.enabled { "" } else { " (off)" }))
            .collect();
        info!("combat: Slayer masters: {}", shown.join(", "));
        Ok(out)
    }

    /// The "106 / 164" of a master's card, by its place above Fight Now. It lies over the monster's picture: in the page read
    /// "106 / 164" came back as "10/164" and "148 / 158" not at all, so only the near-white glyphs are read.
    fn master_count(&mut self, img: &image::RgbImage, fight: &Line) -> Result<Option<(i64, i64)>> {
        let (x, y) = (fight.cx() - self.px(80.0)?, fight.cy() - self.px(112.0)?);
        let (w, h) = (self.px(160.0)?, self.px(42.0)?);
        let ink = Ink::from_crop(img, x, y, w, h, |r, g, b| {
            let (lo, hi) = (r.min(g).min(b), r.max(g).max(b));
            if hi - lo < 40.0 { ((lo - 130.0) / 100.0).clamp(0.0, 1.0) } else { 0.0 }
        });
        let Some(ink) = ink else { return Ok(None) };
        let raw = sentence_read(&self.ocr, &ink);
        debug!("combat: master count {raw:?}");
        Ok(raw.and_then(|t| parse_progress_loose(&t)).filter(|(done, total)| *total > 0 && done <= total))
    }

    /// Close the Slayer Masters popup: its close button is a red block with a white "X" at the top right, above
    /// the band `close_popup` reads. True when no Fight Now is left on screen.
    pub fn close_masters(&mut self) -> Result<bool> {
        let lines = self.read_union(0.85, 0.02, 1.0, 0.16)?;
        let btn = match lines.iter().find(|ln| ln.text.trim().eq_ignore_ascii_case("x")).cloned() {
            Some(x) => Some(x),
            None => {
                // OCR may miss the lone letter: the red block is found by colour.
                let img = self.frame()?;
                let (w, h) = (img.width() as i32, img.height() as i32);
                let (mut sx, mut sy, mut n) = (0i64, 0i64, 0i64);
                for y in (h as f64 * 0.02) as i32..(h as f64 * 0.16) as i32 {
                    for x in (w as f64 * 0.85) as i32..w {
                        let p = img.get_pixel(x as u32, y as u32);
                        // Bright red under the pointer, dark red (99, 1, 1) otherwise: the dark one was missed and
                        // the open popup took every later click (three Combat steps skipped).
                        if p[0] > 70 && p[1] < 40 && p[2] < 40 && p[0] as u32 > 3 * (p[1] as u32 + p[2] as u32) {
                            (sx, sy, n) = (sx + x as i64, sy + y as i64, n + 1);
                        }
                    }
                }
                (n > self.px(200.0)? as i64).then(|| {
                    let (cx, cy) = ((sx / n) as i32, (sy / n) as i32);
                    Line { text: "X".into(), x: cx - 4, y: cy - 4, w: 8, h: 8 }
                })
            }
        };
        let Some(btn) = btn else {
            warn!("combat: the Slayer Masters close button not found");
            self.keep_picture("slayer_masters_open.png");
            return Ok(false);
        };
        self.click(&btn, "close Slayer Masters", 0.8, false)?;
        let left = self.read_union(0.03, 0.30, 0.97, 0.60)?.iter().any(|ln| similar(&ln.text, "Fight Now") >= 0.8);
        if left {
            self.keep_picture("slayer_masters_open.png");
            warn!("combat: the Slayer Masters popup is still open");
        }
        Ok(!left)
    }

    /// Press Fight Now on a card read by `slayer_masters` (popup still open).
    pub fn fight_master(&mut self, task: &MasterTask) -> Result<bool> {
        self.click(&task.button, &format!("fight {} ({})", task.monster, task.master), 1.5, true)?;
        Ok(true)
    }

    /// Leave the running fight ("Run from Combat"). Never Escape: on most pages it opens the game menu.
    pub fn run_from_combat(&mut self) -> Result<bool> {
        if !self.open_combat()? {
            return Ok(false);
        }
        let Some(btn) = find(&self.read_union(0.60, 0.84, 1.0, 0.99)?, "Run from Combat", 0.8).cloned() else {
            return Ok(false);
        };
        self.click(&btn, "run from combat", 0.9, true)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_icon_in_front_of_a_button_is_cut_off() {
        let l = melvor_ocr::Line { text: "'S Standard Spells".into(), x: 100, y: 10, w: 180, h: 20 };
        let s = super::words_only(&l, "Standard");
        assert_eq!((s.text.as_str(), s.x, s.w), ("Standard Spells", 130, 150));
        let clean = melvor_ocr::Line { text: "Standard Spells".into(), x: 100, y: 10, w: 150, h: 20 };
        assert_eq!(super::words_only(&clean, "Standard").x, 100);
    }

    use super::*;

    fn l(text: &str, x: i32, y: i32) -> Line {
        Line { text: text.into(), x, y, w: 60, h: 16 }
    }

    #[test]
    fn hp_text() {
        assert_eq!(parse_hp("336 / 340", true), Some((336, 340)));
        assert_eq!(parse_hp(" 171/390 ", true), Some((171, 390)));
        assert_eq!(parse_hp("15/99", true), None); // a sidebar level
        assert_eq!(parse_hp("400 / 340", true), None);
        assert_eq!(parse_hp("HP 12 / 40 x", true), None);
        assert_eq!(parse_hp("303/5207", true), Some((303, 520))); // the bar's edge read as a digit
        assert_eq!(parse_hp("3035/5207", true), None);
        assert_eq!(parse_hp("HP 12 / 40 x", false), Some((12, 40)));
    }

    #[test]
    fn a_new_max_needs_three_reads() {
        let mut m = CombatMemory::default();
        let row = |t: &str, x| Line { text: t.into(), x, y: 365, w: 40, h: 12 };
        let px = |v: f64| v as i32;
        assert_eq!(panel_max_hit(&[row("Min Hit", 1744), row("Max Hit", 1744), row("11", 1950)], &px), Some(11));
        assert_eq!(panel_max_hit(&[row("Max Hit 1,137", 1744)], &px), Some(1137));
        assert_eq!(panel_max_hit(&[row("Max Hit", 1744), row("-", 1950)], &px), None); // the next one spawns
        assert!(m.accept_max(390));
        assert!(!m.accept_max(90)); // "3/90" in a fight at 390
        assert!(m.accept_max(390));
        assert!(!m.accept_max(400));
        assert!(!m.accept_max(400));
        assert!(m.accept_max(400)); // Hitpoints went up
        let mut k = CombatMemory { hp_max_level: Some(530), ..Default::default() };
        assert!((0..5).all(|_| !k.accept_max(50))); // "25/50" at 530, three looks in a row
        assert!((0..5).all(|_| !k.accept_max(5207)));
        assert!(k.accept_max(530));
        assert!(m.accept_max(400));
        assert!(!m.accept_max(390));
    }

    #[test]
    fn food_count_beside_the_chest() {
        let a = l("177", 130, 40);
        assert_eq!(food_count_under(&[&a], 122), Some(177));
        let b = l("8176", 100, 40); // the chest read as "8"
        assert_eq!(food_count_under(&[&b], 122), None);
        let c = l("a 148", 100, 40);
        assert_eq!(food_count_under(&[&c], 122), Some(148));
        let d = l("1,203", 125, 40);
        assert_eq!(food_count_under(&[&d], 122), Some(1203));
    }

    #[test]
    fn slayer_progress_as_read() {
        assert_eq!(parse_progress("12 / 27"), Some((12, 27)));
        assert_eq!(parse_progress("2O / 27"), Some((20, 27)));
        assert_eq!(parse_progress("23127"), None);
        assert!(progress_merged("23127"));
        assert!(progress_merged("23 171")); // 2026-12-25, UI scale 0.780: "23 / 71"
        assert!(!progress_merged("12 / 27"));
        assert!(!progress_merged("Scarecrow"));
        assert_eq!(parse_progress_loose("23/27"), Some((23, 27)));
        assert_eq!(parse_progress_loose("23 | 27"), Some((23, 27)));
        assert_eq!(parse_progress_loose("23 l 27"), Some((23, 27)));
        assert_eq!(parse_progress_loose("23127"), None);
    }

    /// UI scale 0.780: the count reads as "23 171", so the block counted as not read (2026-12-25).
    #[test]
    fn slayer_task_with_a_spaced_count() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slayer_task_merged.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        assert_eq!(g.slayer_task().unwrap(), Some(("Mangrove Mantis".into(), 23, 71)));
    }

    /// UI scale 0.695: the counts lie over the monsters' pictures ("10/164" for "106 / 164", 2026-12-25).
    #[test]
    fn every_master_has_its_count() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/slayer_masters.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let cards: Vec<_> = g.read_masters().unwrap().into_iter().map(|c| (c.monster, c.done, c.total, c.enabled)).collect();
        let want = [("Magic Cow", 148, 158, true), ("Blue Slime", 106, 164, true), ("Creeper Vines", 6, 92, true), ("Carrion Crow", 0, 95, false)];
        assert_eq!(cards, want.map(|(m, d, t, e)| (m.to_string(), Some(d), Some(t), e)));
    }

    #[test]
    fn slayer_block_with_a_merged_progress() {
        let px = |v: f64| v as i32;
        let lines = vec![
            l("Slayer Task", 100, 100),
            l("Master Bob", 100, 130),
            l("STL", 40, 170),
            l("Scarecrow", 100, 170),
            l("23127", 100, 200),
        ];
        let mut asked = 0;
        let mut reread = |_: &Line| {
            asked += 1;
            Some("23/27".to_string())
        };
        assert_eq!(slayer_from_lines(&lines, &px, &mut reread), Some(("Scarecrow".into(), 23, 27)));
        assert_eq!(asked, 1);
        let mut none = |_: &Line| None;
        assert_eq!(slayer_from_lines(&lines, &px, &mut none), None);
        assert_eq!(slayer_from_lines(&lines[1..], &px, &mut none), None); // no head
    }

    #[test]
    fn stance_tooltips() {
        assert_eq!(stance_trains_from("Slash Attack 50% Strength 50% Defence 0%"), vec!["Attack", "Strength"]);
        assert_eq!(stance_trains_from("Block: gives Defence XP"), vec!["Defence"]);
        assert!(stance_trains_from("Crush").is_empty());
        assert_eq!(stance_in_line("Attack Stance  Block"), Some("Block".into()));
        assert_eq!(stance_in_line("Attack Stance"), None);
    }

    #[test]
    fn loadout_header() {
        let px = |v: f64| v as i32;
        let lines = vec![l("Equipment", 10, 60), l("Melee", 10, 40), l("12", 10, 20)];
        assert_eq!(loadout_head(&lines, &px).map(|ln| ln.text.as_str()), Some("Melee"));
        // Live at 1815 x 1004: a name higher up on the page is not the header.
        let lines = vec![l("Combat Style", 10, 30), l("Melee", 10, 242), l("Equipment", 10, 284)];
        assert_eq!(loadout_head(&lines, &px).map(|ln| ln.text.as_str()), Some("Melee"));
        assert_eq!(loadout_head(&[l("Melee", 10, 40)], &px).map(|ln| ln.text.as_str()), Some("Melee"));
    }
}
