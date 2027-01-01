//! The Thieving page, ported from `bot/game.py`: `_eat_header`, `read_vitals`, `eat`,
//! `read_vitals_here`, `thieving_targets`, `start_thieving_npc`, `start_thieving` and the HP bar
//! markers (`hp_markers`) that Combat shares.
//!
//! Thieving costs HP: the page header holds the HP ("349 / 400" left of Eat), the Eat button and the
//! equipped food ("+281 HP [chest] 65" right of it). NPCs and stalls are cards with a Start button;
//! the button stays "Start" while it runs (an "Active" label appears), so the running target comes
//! from the status bar.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{debug, info, warn};

use crate::Game;
use crate::grid::first_max;
use crate::text::{find_where, norm, similar};

/// HP and the equipped food, as the page header shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Vitals {
    pub hp: Option<i64>,
    pub hp_max: Option<i64>,
    /// HP per piece of the equipped food.
    pub food_heal: Option<i64>,
    /// Pieces of it left.
    pub food_count: Option<i64>,
}

/// An NPC or stall card on the Thieving page.
#[derive(Debug, Clone)]
pub struct ThiefTarget {
    pub name: String,
    /// Success chance in percent.
    pub success: Option<f64>,
    pub button: Line,
    pub active: bool,
    /// Skill xp per success ("+13" under the portrait).
    pub xp: Option<i64>,
    /// Time per attempt ("3.00s").
    pub seconds: Option<f64>,
}

/// Expected xp per second: xp only on success, and a failure costs a stun on top of the attempt.
/// Without the stun every riskier NPC looked better; with a 90% floor only Thug (100%) was left.
pub fn thief_rate(success: f64, xp: Option<i64>, seconds: Option<f64>, stun: f64) -> f64 {
    let p = success / 100.0;
    xp.unwrap_or(0) as f64 * p / (seconds.unwrap_or(3.0) + (1.0 - p) * stun)
}

impl ThiefTarget {
    /// Unknown values count as poor.
    pub fn rate(&self, stun: f64) -> f64 {
        thief_rate(self.success.unwrap_or(0.0), self.xp, self.seconds, stun)
    }
}

/// Where the own HP bar runs, measured at full HP: (left, right, frame width, row y).
pub type BarExtent = (i32, i32, u32, i32);

/// The slash also comes back as "f", "l", "I" or "|" ("537 f 630" on every look at UI scale 0.695).
static HP_PAIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s*(?:/|\s[f|Il\\]\s)\s*(\d+)").unwrap());
static HP_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\s*/\s*\d+$").unwrap());
static HEAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+\s*(\d+)\s*H\s*[Pp]").unwrap());
static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d\s*H\s*[Pp]\s*\W?\s*[a-zA-Z@]?\s*(\d+)\s*$").unwrap());
static FOOD_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+\s*(\d+)\s*HP").unwrap());
static NPC_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z' ]{3,}$").unwrap());
static NOT_NPC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(chest|heist)").unwrap());
static PERCENT_ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d\s*%").unwrap());
static PERCENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+(?:[., ]\d+)?)\s*%").unwrap());
static XP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+\s*(\d+)").unwrap());

/// xp per success under the portrait ("+25"). The xp icon after the number reads as "II" or "11", and
/// glued on it made "+2511" (Bandit) and "+4711" (Blacksmith) on 2026-12-06; Python saw "Citizen 7111".
/// No target gives more than a few hundred, so a long number ending in "11" loses those two digits.
pub fn parse_xp(text: &str) -> Option<i64> {
    let digits = &XP.captures(text.trim())?[1];
    let value: i64 = digits.parse().ok()?;
    if value > 400 && digits.len() >= 3 && digits.ends_with("11") {
        return digits[..digits.len() - 2].parse().ok();
    }
    Some(value)
}
static SECONDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+[.,]\d+)\s*s\b").unwrap());
static SECONDS_NO_DOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\D)(\d)(\d{2})\s*s\b").unwrap());

/// Seconds per attempt: "3.00s", or "@ 285s" with the dot lost after the clock icon (2026-12-06).
pub fn parse_seconds(text: &str) -> Option<f64> {
    if let Some(c) = SECONDS.captures(text) {
        return c[1].replace(',', ".").parse().ok();
    }
    SECONDS_NO_DOT.captures(text).and_then(|c| format!("{}.{}", &c[1], &c[2]).parse().ok())
}

/// The value read most often; a tie goes to the one read first.
fn vote(values: &[i64]) -> Option<i64> {
    let mut best: Option<(usize, i64)> = None;
    for &v in values {
        let n = values.iter().filter(|&&o| o == v).count();
        if best.is_none_or(|(bn, _)| n > bn) {
            best = Some((n, v));
        }
    }
    best.map(|(_, v)| v)
}

/// "cooking stall" -> "Cooking Stall" (one read came back all lower case).
fn title_case(name: &str) -> String {
    if name.chars().any(|c| c.is_uppercase()) {
        return name.to_string();
    }
    let mut out = String::with_capacity(name.len());
    let mut start = true;
    for c in name.chars() {
        out.extend(if start { c.to_uppercase().collect::<Vec<_>>() } else { vec![c] });
        start = !c.is_alphabetic();
    }
    out
}

/// A success chance as read: "63.64", "60 91" (dot unread) or "3664" (dot lost, divided by 100).
/// The success chance in a line of text. OCR splits the digits ("100.0 0%"): the pattern then matched only
/// "0 0%" and read 0%, so Bandit and Thug (100%) lost to a 56% target. Spaces inside a number go first.
pub fn chance_in(text: &str) -> Option<f64> {
    static GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\d.,])\s+(\d)").unwrap());
    let mut t = text.to_string();
    loop {
        let next = GAP.replace_all(&t, "$1$2").into_owned();
        if next == t {
            break;
        }
        t = next;
    }
    let chance = parse_chance(&PERCENT.captures(&t)?[1])?;
    (chance > 0.0).then_some(chance) // no target has 0%: a misread, not a chance
}

pub fn parse_chance(raw: &str) -> Option<f64> {
    let chance: f64 = raw.replace([',', ' '], ".").parse().ok()?;
    if chance > 100.0 {
        return (chance <= 10000.0).then_some(chance / 100.0);
    }
    Some(chance)
}

/// A crop of `img`, clipped to the frame; None when nothing is left.
fn crop(img: &RgbImage, x: i32, y: i32, w: i32, h: i32) -> Option<RgbImage> {
    let (x0, y0) = (x.max(0), y.max(0));
    let (x1, y1) = ((x + w).min(img.width() as i32), (y + h).min(img.height() as i32));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(image::imageops::crop_imm(img, x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32).to_image())
}

/// Black text on white where `keep` holds for a pixel.
fn mask(img: &RgbImage, keep: impl Fn(&image::Rgb<u8>) -> bool) -> RgbImage {
    RgbImage::from_fn(img.width(), img.height(), |x, y| {
        if keep(img.get_pixel(x, y)) { image::Rgb([0, 0, 0]) } else { image::Rgb([255, 255, 255]) }
    })
}

fn is_eat(ln: &Line) -> bool {
    ln.text.trim().chars().count() <= 4
}

impl<S: FrameSource> Game<S> {
    fn joined(&self, img: &RgbImage, scale: f64) -> Result<String> {
        Ok(self.ocr.read(img, None, scale)?.iter().map(|ln| ln.text.as_str()).collect::<Vec<_>>().join(" "))
    }

    /// OCR small white text drawn over artwork (last frame): keep near-white pixels, upscale, retry scales.
    pub fn read_white_text(&mut self, x: i32, y: i32, w: i32, h: i32) -> Result<String> {
        let img = self.frame()?;
        let Some(part) = crop(&img, x, y, w, h) else { return Ok(String::new()) };
        let clean = mask(&part, |p| p[0].min(p[1]).min(p[2]) > 170);
        for scale in [2.0, 4.0, 3.0] {
            let s = self.ocr_scale(scale)?;
            let text = self.joined(&clean, s)?;
            if !text.is_empty() {
                return Ok(text);
            }
        }
        Ok(String::new())
    }

    /// The Thieving header's lines and its Eat button (from the "ENTER" hint under it when the word
    /// itself is not read; one OCR pass at UI scale 0.68 often missed it).
    pub fn eat_header(&mut self) -> Result<(Vec<Line>, Option<Line>)> {
        let lines = self.read_union(0.25, 0.04, 0.80, 0.13)?;
        let mut eat = find_where(&lines, "Eat", 0.8, is_eat).cloned();
        if eat.is_none()
            && let Some(enter) = find_where(&lines, "ENTER", 0.8, |ln| ln.text.trim().chars().count() <= 6)
        {
            let up = self.px(28.0)?;
            eat = Some(Line { text: "Eat".into(), x: enter.x, y: enter.y - up, w: enter.w, h: enter.h });
        }
        Ok((lines, eat))
    }

    /// HP and the equipped food from the header of the Thieving page (page already open).
    ///
    /// At UI scale 0.68 the HP text sits left of 0.40 of the width and one OCR pass missed "+281 HP 349"
    /// (green on dark) every time, so everything is placed from the Eat button (or the "ENTER" hint
    /// under it), and the food line is read at a few scales with a vote.
    pub fn read_vitals(&mut self) -> Result<Vitals> {
        let (mut lines, mut eat) = self.eat_header()?;
        if eat.is_none() {
            sleep(Duration::from_millis(800)); // page still drawing after a switch
            (lines, eat) = self.eat_header()?;
        }
        let img = self.frame()?;
        let mut v = Vitals::default();
        if let Some(eat) = &eat {
            let x0 = (eat.cx() - self.px(800.0)?).max(0);
            let (up, left, tall) = (self.px(22.0)?, self.px(20.0)?, self.px(44.0)?);
            let text = self.read_white_text(x0, eat.cy() - up, eat.x - left - x0, tall)?;
            if let Some(c) = HP_PAIR.captures(&text) {
                let (a, b): (i64, i64) = (c[1].parse()?, c[2].parse()?);
                if a <= b {
                    (v.hp, v.hp_max) = (Some(a), Some(b));
                }
            }
            // "+281 HP [chest] 349" right of the button: vote over raw and cleaned reads at three scales
            // (the chest reads as "@", "a", "8" or "9", so a lone wrong count is outvoted).
            let (x1, y1) = (eat.cx() + self.px(130.0)?, eat.cy() - self.px(20.0)?);
            let (cw, ch) = (self.px(210.0)?, self.px(40.0)?);
            let (mut heals, mut counts) = (Vec::new(), Vec::new());
            if let Some(part) = crop(&img, x1, y1, cw, ch) {
                let clean = mask(&part, |p| p[0].max(p[1]).max(p[2]) > 150);
                for src in [&part, &clean] {
                    for scale in [3.0, 4.0, 2.0] {
                        let s = self.ocr_scale(scale)?;
                        let t = self.joined(src, s)?;
                        if let Some(mh) = HEAL.captures(&t) {
                            heals.push(mh[1].parse()?);
                            if let Some(mc) = COUNT.captures(&t) {
                                counts.push(mc[1].parse()?);
                            }
                        }
                    }
                }
            }
            v.food_heal = vote(&heals);
            v.food_count = vote(&counts);
        }
        if v.food_heal.is_none() {
            // The old way: the food line anywhere in the header.
            v.food_heal = lines.iter().find_map(|ln| FOOD_LINE.captures(&ln.text)).and_then(|c| c[1].parse().ok());
        }
        if v.food_heal.is_some()
            && v.food_count.is_none()
            && let Some(eat) = &eat
        {
            let (x, y, w, h) = (eat.cx() + self.px(250.0)?, eat.cy() - self.px(18.0)?, self.px(90.0)?, self.px(36.0)?);
            v.food_count = self.soft_number(x, y, w, h, 9.0)?;
        }
        Ok(v)
    }

    /// HP and food when the Thieving header is on screen now; None otherwise. No clicks.
    pub fn read_vitals_here(&mut self) -> Result<Option<Vitals>> {
        let top = self.read(0.40, 0.05, 1.0, 0.15, 1.0)?;
        if find_where(&top, "Eat", 0.8, is_eat).is_none() && self.eat_header()?.1.is_none() {
            return Ok(None);
        }
        self.read_vitals().map(Some)
    }

    /// NPCs and stalls in the current location, NPCs first, top first, with their success chance.
    /// Stalls have their own column right of the NPCs with the same card layout; Locked Chests and
    /// Heists further right are left out. `running`: the status bar's detail, marks that card active.
    pub fn thieving_targets(&mut self, running: &str) -> Result<Vec<ThiefTarget>> {
        let lines = self.read_union(0.10, 0.12, 0.61, 0.96)?;
        let p = |g: &mut Self, v: f64| g.px(v);
        let (n_l, n_r, n_up0, n_up1, n_h) = (p(self, 320.0)?, p(self, 100.0)?, p(self, 150.0)?, p(self, 230.0)?, p(self, 18.0)?);
        let (row_y, row_x) = (p(self, 40.0)?, p(self, 340.0)?);
        let (xp_l, xp_r, xp_up0, xp_up1) = (p(self, 380.0)?, p(self, 180.0)?, p(self, 55.0)?, p(self, 120.0)?);
        let (s_x, s_up0, s_up1) = (p(self, 160.0)?, p(self, 15.0)?, p(self, 70.0)?);
        let mut targets = Vec::new();
        for btn in &lines {
            let word = norm(&btn.text);
            if word != "start" && word != "stop" {
                continue;
            }
            // The NPC name is the big line up and to the left of its Start button.
            let names: Vec<&Line> = lines
                .iter()
                .filter(|ln| {
                    let (dx, dy) = (ln.cx() - btn.cx(), btn.cy() - ln.cy());
                    -n_l < dx && dx < -n_r && n_up0 < dy && dy < n_up1 && ln.h >= n_h && NPC_NAME.is_match(ln.text.trim())
                })
                .collect();
            let Some(name_line) = first_max(names.iter().copied(), |ln| ln.h) else { continue };
            if NOT_NPC.is_match(&name_line.text) {
                continue;
            }
            // "Success Chance: 100.00%" is one OCR line, but "Success Chance:" and "63.64%" can come back
            // as two. Any percentage in the row left of the button counts ("60 91%": dot unread). At UI scale
            // 0.780 the middle of the whole line is 270 (reference px) from the button's.
            let success = lines
                .iter()
                .filter(|ln| {
                    let dx = btn.cx() - ln.cx();
                    (ln.cy() - btn.cy()).abs() < row_y && 0 < dx && dx < row_x && PERCENT_ANY.is_match(&ln.text)
                })
                .find_map(|ln| chance_in(&ln.text));
            // "+13" sits under the portrait, left of "Your Stats"; "3.00s" right of "Waiting".
            let xp = lines
                .iter()
                .filter(|ln| {
                    let (dx, dy) = (ln.cx() - btn.cx(), btn.cy() - ln.cy());
                    -xp_l < dx && dx < -xp_r && xp_up0 < dy && dy < xp_up1
                })
                .find_map(|ln| parse_xp(&ln.text));
            let seconds = lines
                .iter()
                .filter(|ln| {
                    let dy = btn.cy() - ln.cy();
                    (ln.cx() - btn.cx()).abs() < s_x && s_up0 < dy && dy < s_up1
                })
                .find_map(|ln| parse_seconds(&ln.text));
            targets.push(ThiefTarget {
                name: title_case(name_line.text.trim()),
                success,
                button: btn.clone(),
                active: word == "stop",
                xp,
                seconds,
            });
        }
        let w = self.frame()?.width() as f64;
        targets.sort_by_key(|t| (t.button.cx() as f64 > w * 0.35, t.button.cy())); // NPCs, then stalls
        if !running.is_empty()
            && let Some(best) = first_max(targets.iter_mut(), |t| similar(&t.name, running))
            && similar(&best.name, running) >= 0.75
        {
            best.active = true;
        }
        Ok(targets)
    }

    /// Share of the own HP bar that is red (0..1), from the bar ends measured at full HP; None when
    /// they are not known for this window size.
    pub fn hp_fill(&mut self, page: &str) -> Result<Option<f64>> {
        let Some(&(left, right, w, y)) = self.bar_extent.get(page) else { return Ok(None) };
        let img = self.frame()?;
        if !same_bar(w, img.width()) || !(0..img.height() as i32).contains(&y) {
            return Ok(None);
        }
        let d = self.px(4.0)?;
        let (y0, y1) = ((y - d).max(0), (y + d).min(img.height() as i32));
        let cols: Vec<bool> = (left..=right.min(img.width() as i32 - 1))
            .map(|x| {
                (y0..y1).any(|yy| {
                    let p = img.get_pixel(x as u32, yy as u32);
                    p[0] > 120 && p[1] < 60 && p[2] < 60
                })
            })
            .collect();
        Ok((!cols.is_empty()).then(|| cols.iter().filter(|&&r| r).count() as f64 / cols.len() as f64))
    }

    /// (auto-eat HP, max hit HP) from the two marker lines on the own HP bar (Combat, Thieving).
    ///
    /// The game draws a white line where its auto-eat kicks in (shrimp icon above it) and an orange one
    /// at the opponent's max hit (sword icon), over the full height of the bar. The bar's ends are
    /// measured at full HP, when the red fill spans all of it, and remembered per page (an empty bar
    /// part is dark navy and its edges are not reliable to find otherwise).
    pub fn hp_markers(&mut self, hp: Option<i64>, hp_max: i64) -> Result<(Option<i64>, Option<i64>)> {
        if hp_max <= 0 {
            return Ok((None, None));
        }
        let above = self.px(80.0)?;
        let mut text = self
            .read(0.11, 0.04, 0.60, 0.20, 1.0)?
            .into_iter()
            .find(|ln| HP_ONLY.is_match(ln.text.trim()) && ln.cy() > above); // not the bank count "145/270" in the top bar
        let mut eat = None;
        if text.is_none() {
            // Thieving: OCR rarely reads "180 / 180" there as one line; the bar ends left of Eat.
            eat = find_where(&self.read(0.40, 0.05, 1.0, 0.15, 1.0)?, "Eat", 0.8, is_eat).cloned();
            if eat.is_none() {
                eat = self.eat_header()?.1;
            }
        }
        if text.is_none() && eat.is_none() {
            // One pass loses digits at a small UI scale ("298 / 530" as "98 / 53").
            text = self
                .read_union(0.11, 0.04, 0.60, 0.20)?
                .into_iter()
                .find(|ln| HP_ONLY.is_match(ln.text.trim()) && ln.cy() > above);
            if text.is_none() {
                return Ok((None, None));
            }
        }
        let img = self.frame()?;
        let w = img.width();
        let anchor = text.as_ref().or(eat.as_ref()).unwrap();
        let page = if text.is_some() { "combat" } else { "thieving" };
        let y = anchor.cy();
        if hp.is_some_and(|hp| hp >= hp_max) && (0..img.height() as i32).contains(&y) {
            let reach = self.px(900.0)?;
            let lo = (anchor.x - reach).max(0);
            let hi = match &text {
                Some(t) => (t.x + t.w + reach).min(w as i32),
                None => anchor.x,
            };
            let xs: Vec<i32> = (lo..hi)
                .filter(|&x| {
                    let p = img.get_pixel(x as u32, y as u32);
                    p[0] > 120 && p[1] < 50 && p[2] < 50
                })
                .collect();
            if xs.len() as i32 > self.px(100.0)? {
                // The run that holds the anchor: stop at the first gap wider than the text or a marker.
                let target = match &text {
                    Some(t) => t.cx(),
                    None => *xs.last().unwrap(),
                };
                let near = *xs.iter().min_by_key(|&&x| (x - target).abs()).unwrap();
                let gap = self.px(70.0)?;
                let (mut left, mut right) = (near, near);
                for &x in xs.iter().rev().filter(|&&x| x < near) {
                    if left - x > gap {
                        break;
                    }
                    left = x;
                }
                for &x in xs.iter().filter(|&&x| x > near) {
                    if x - right > gap {
                        break;
                    }
                    right = x;
                }
                if right - left > self.px(100.0)? {
                    self.bar_extent.insert(page.to_string(), (left, right, w, y));
                }
            }
        }
        let Some(&(left, right, ew, ey)) = self.bar_extent.get(page) else { return Ok((None, None)) };
        if !same_bar(ew, w) || (ey - y).abs() > self.px(6.0)? {
            return Ok((None, None));
        }
        let right = right + 1;
        // A marker runs the full height of the bar; the HP digits do not. Look above and below them.
        let (a0, a1, b0, b1) = (y - self.px(8.0)?, y - self.px(6.0)?, y + self.px(9.0)?, y + self.px(13.0)?);
        let rows: Vec<i32> = (a0..a1).chain(b0..b1).filter(|&r| (0..img.height() as i32).contains(&r)).collect();
        if rows.is_empty() {
            return Ok((None, None));
        }
        let span = (right - left) as f64;
        let at = |keep: &dyn Fn(&image::Rgb<u8>) -> bool| -> Option<i64> {
            let xs: Vec<f64> = (left..right.min(w as i32))
                .filter(|&x| rows.iter().all(|&r| keep(img.get_pixel(x as u32, r as u32))))
                .map(|x| (x - left) as f64)
                .filter(|&dx| dx > span * 0.02) // a marker parked at the left end means "none"
                .collect();
            (!xs.is_empty()).then(|| (xs.iter().sum::<f64>() / xs.len() as f64 / span * hp_max as f64).round() as i64)
        };
        let white = at(&|p| p[0].min(p[1]).min(p[2]) > 225);
        let orange = at(&|p| p[0] > 190 && p[1] > 80 && p[1] < 200 && p[2] < 110);
        Ok((white, orange))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Press Eat. `guarded` false: the safety eat while the user plays, past the guard that stands
    /// back for them.
    pub fn eat(&mut self, guarded: bool) -> Result<bool> {
        let top = self.read(0.40, 0.05, 1.0, 0.15, 1.0)?;
        let btn = match find_where(&top, "Eat", 0.8, is_eat).cloned() {
            Some(b) => Some(b),
            None => self.eat_header()?.1,
        };
        let Some(btn) = btn else {
            warn!("thieving: Eat button not found");
            return Ok(false);
        };
        if guarded {
            self.click(&btn, "eat", 0.5, true)?;
        } else {
            if !self.dry_run {
                self.win.click(btn.cx() as f64, btn.cy() as f64, Duration::from_millis(60))?;
            }
            sleep(Duration::from_millis(500));
        }
        Ok(true)
    }

    /// Steal from one named NPC or stall (location already open) when its success chance is high enough.
    pub fn start_thieving_npc(&mut self, npc: &str, min_success: f64) -> Result<Option<String>> {
        self.close_thieving_locations()?;
        let mut targets = self.thieving_targets("")?;
        // A page that is still being drawn can lack cards: look again when this one is missing, too.
        for _ in 0..2 {
            if targets.iter().any(|t| similar(&t.name, npc) >= 0.85) {
                break;
            }
            sleep(Duration::from_millis(900));
            targets = self.thieving_targets("")?;
        }
        let pick = targets.into_iter().find(|t| similar(&t.name, npc) >= 0.85);
        let Some(pick) = pick.filter(|t| t.success.is_some_and(|s| s >= min_success)) else {
            info!("thieving: {npc} not there or below {min_success:.0}%");
            return Ok(None);
        };
        if !pick.active {
            let why = format!("Thieving: {} ({:.0}%)", pick.name, pick.success.unwrap_or(0.0));
            self.click(&pick.button, &why, 0.0, true)?;
        }
        Ok(Some(pick.name))
    }

    /// Steal from the target with the most xp per second whose success chance is still at least
    /// `min_success`; without any xp read, the last safe card (the hardest). `avoid`: targets that hit too hard.
    pub fn start_thieving(&mut self, min_success: f64, stun: f64, avoid: &[String]) -> Result<Option<String>> {
        let st = self.status()?;
        let running = if st.skill.as_deref() == Some("Thieving") { st.detail.clone() } else { String::new() };
        if !self.open_skill("Thieving")? {
            return Ok(None);
        }
        self.close_thieving_locations()?;
        let safe_of = |ts: &[ThiefTarget]| -> Vec<ThiefTarget> {
            ts.iter()
                .filter(|t| t.success.is_some_and(|s| s >= min_success) && !avoid.iter().any(|a| similar(a, &t.name) >= 0.9))
                .cloned()
                .collect()
        };
        let mut targets = self.thieving_targets(&running)?;
        let mut safe = safe_of(&targets);
        for _ in 0..2 {
            // Right after a location switch the page can still be drawing.
            if !safe.is_empty() {
                break;
            }
            sleep(Duration::from_millis(900));
            targets = self.thieving_targets(&running)?;
            safe = safe_of(&targets);
        }
        debug!(
            "thieving targets: {:?}",
            targets.iter().map(|t| (&t.name, t.success, t.active)).collect::<Vec<_>>()
        );
        let pick = if safe.iter().any(|t| t.xp.unwrap_or(0) != 0) {
            first_max(safe, |t| (t.rate(stun), t.button.cy()))
        } else {
            safe.pop()
        };
        let Some(pick) = pick else {
            warn!("thieving: no target with a success chance of {min_success:.0}% or more");
            return Ok(None);
        };
        if pick.active {
            info!("Thieving: {} already running", pick.name);
        } else {
            let why = format!("Thieving: {} ({:.0}%)", pick.name, pick.success.unwrap_or(0.0));
            self.click(&pick.button, &why, 0.0, true)?;
        }
        Ok(Some(pick.name))
    }
}

/// Do a bar's remembered ends still hold in a frame this wide? The frame is scaled to one UI scale, so another UI
/// scale in the game changes its width and leaves the bar where it was, within 1%. Asking for the same width threw the
/// ends away: three-digit HP read as "25/530" went unnoticed and the markers were not read for a night.
fn same_bar(then: u32, now: u32) -> bool {
    then.abs_diff(now) as f64 <= then as f64 * 0.25
}

/// Bar ends per page, as kept in the state file.
pub type BarExtents = HashMap<String, BarExtent>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_ends_survive_another_ui_scale() {
        assert!(same_bar(2386, 2386) && same_bar(2386, 2650));
        assert!(!same_bar(2386, 1400));
    }

    /// UI scale 0.695: the HP read as "537 f 630", so the bot ate every look "to be safe" (2026-12-25).
    #[test]
    fn hp_with_a_misread_slash() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/thieving_hp.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let v = g.read_vitals().unwrap();
        assert_eq!((v.hp, v.hp_max, v.food_heal, v.food_count), (Some(537), Some(630), Some(85), Some(179)));
        assert!(HP_PAIR.captures("5371630").is_none());
    }

    /// UI scale 0.780: the chance sat too far left of its button, and three of these four had none (2026-12-25).
    #[test]
    fn every_card_has_its_chance() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/thieving_npcs.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let read: Vec<(String, Option<f64>, bool)> =
            g.thieving_targets("").unwrap().into_iter().map(|t| (t.name, t.success, t.active)).collect();
        let want = [
            ("Bandit", 91.55, false),
            ("Bandit Fletcher", 69.93, false),
            ("Bandit Woodcutter", 56.68, false),
            ("Bandit Leader", 55.58, true),
        ];
        assert_eq!(read, want.map(|(n, s, a)| (n.to_string(), Some(s), a)));
    }

    #[test]
    fn chances_as_read() {
        assert_eq!(parse_chance("63.64"), Some(63.64));
        assert_eq!(parse_chance("60 91"), Some(60.91));
        assert_eq!(parse_chance("3664"), Some(36.64));
        assert_eq!(parse_chance("100,00"), Some(100.0));
        assert_eq!(parse_chance("123456"), None);
        assert_eq!(chance_in("Success Chance: 100.0 0%"), Some(100.0));
        assert_eq!(chance_in("100.00%"), Some(100.0));
        assert_eq!(chance_in("60 91%"), Some(60.91));
        assert_eq!(chance_in("Success Chance: 56.25 %"), Some(56.25));
        assert_eq!(chance_in("0%"), None);
    }

    #[test]
    fn xp_without_the_icon() {
        assert_eq!(parse_xp("+15"), Some(15));
        assert_eq!(parse_xp("+2511"), Some(25));
        assert_eq!(parse_xp("+4711"), Some(47));
        assert_eq!(parse_xp("+43 II,"), Some(43));
        assert_eq!(parse_xp("+311"), Some(311));
        assert_eq!(parse_xp("Your Stats"), None);
    }

    #[test]
    fn seconds_with_and_without_the_dot() {
        assert_eq!(parse_seconds("3.00s"), Some(3.0));
        assert_eq!(parse_seconds("@ 285s"), Some(2.85));
        assert_eq!(parse_seconds("6,00 s"), Some(6.0));
        assert_eq!(parse_seconds("Waiting"), None);
        assert_eq!(parse_seconds("23m 58s"), None);
    }

    #[test]
    fn votes_and_names() {
        assert_eq!(vote(&[65, 85, 65, 9]), Some(65));
        assert_eq!(vote(&[7, 8]), Some(7));
        assert_eq!(vote(&[]), None);
        assert_eq!(title_case("cooking stall"), "Cooking Stall");
        assert_eq!(title_case("Thug"), "Thug");
    }

    #[test]
    fn food_line_patterns() {
        let t = "+281 HP @ 349";
        assert_eq!(&HEAL.captures(t).unwrap()[1], "281");
        assert_eq!(&COUNT.captures(t).unwrap()[1], "349");
        assert_eq!(&COUNT.captures("+53 HP a 65").unwrap()[1], "65");
    }

    #[test]
    fn rate_counts_the_stun() {
        // Craftsman-like: 80% for +20 every 3 s, stun 3 s.
        let r = thief_rate(80.0, Some(20), Some(3.0), 3.0);
        assert!((r - 16.0 / 3.6).abs() < 1e-9);
        assert_eq!(thief_rate(100.0, None, None, 3.0), 0.0);
    }
}
