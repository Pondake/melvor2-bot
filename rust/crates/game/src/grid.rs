//! Card grids (Mining, Woodcutting, Astrology), ported from `bot/game.py`: `GridSpec`, `GRIDS`,
//! `_cards_on_screen`, `scan_cards`, `start_card`.

use std::collections::HashSet;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::{Rgb, RgbImage};
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{debug, info, warn};

use crate::nav::{PAGE_SETTLE, uniform};
use crate::text::{find, find_vs, is_button, norm, similar};
use crate::Game;

/// Wheel notches per page while scanning a grid; small enough that rows overlap.
pub const GRID_SCROLL: i32 = 3;
pub const GRID_UI_TEXTS: &[&str] = &["Filter by type", "Other options", "Show hidden"];

/// Layout of a skill page that is a grid of cards. Offsets in px at `REF_WIDTH`.
#[derive(Debug, Clone, Copy)]
pub struct GridSpec {
    /// Card button text when idle.
    pub start: &'static str,
    /// Card button text when running (None: the button never changes).
    pub stop: Option<&'static str>,
    /// title.cx - button.cx
    pub title_dx: (f64, f64),
    /// button.cy - title.cy
    pub title_dy: (f64, f64),
    pub title_min_h: f64,
    /// Side panel button that starts the selected card.
    pub panel_start: Option<&'static str>,
    /// Side panel button while running.
    pub panel_stop: Option<&'static str>,
    /// Label of a number on the card (e.g. "Current Knowledge").
    pub stat: Option<&'static str>,
    /// Button to press in the detail view the card opens (e.g. "Study").
    pub after: Option<&'static str>,
    /// Button in that detail view that returns to the cards.
    pub back: Option<&'static str>,
}

const BASE: GridSpec = GridSpec {
    start: "",
    stop: None,
    title_dx: (0.0, 0.0),
    title_dy: (0.0, 0.0),
    title_min_h: 18.0,
    panel_start: None,
    panel_stop: None,
    stat: None,
    after: None,
    back: None,
};

/// The grid of a skill, or None for skills with another layout.
pub fn grid(skill: &str) -> Option<GridSpec> {
    Some(match skill {
        // Title centred above the "Start Mining" button, which turns into "Stop" while running.
        "Mining" => GridSpec {
            start: "Start Mining",
            stop: Some("Stop"),
            title_dx: (-140.0, 140.0),
            title_dy: (250.0, 400.0),
            title_min_h: 13.0,
            ..BASE
        },
        // "Cut" under the tree picture, title up and to the right; the running tree shows in the side
        // panel with "Stop Cutting".
        "Woodcutting" => GridSpec {
            start: "Cut",
            title_dx: (60.0, 300.0),
            title_dy: (100.0, 200.0),
            title_min_h: 12.0,
            panel_start: Some("Start Cutting"),
            panel_stop: Some("Stop Cutting"),
            ..BASE
        },
        // Constellation cards, name centred above "Select". Select opens the constellation, where
        // "Study" starts it; the running one shows in the status bar.
        "Astrology" => GridSpec {
            start: "Select",
            title_dx: (-140.0, 140.0),
            title_dy: (150.0, 300.0),
            title_min_h: 12.0,
            stat: Some("Current Knowledge"),
            after: Some("Study"),
            back: Some("Change Constellation"),
            ..BASE
        },
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub name: String,
    /// "Start ..." / "Stop ..." button.
    pub button: Line,
    /// This card's action is running.
    pub active: bool,
    pub locked: bool,
    /// Type label above the title, e.g. "Tree" / "Bush" / "Ore Vein".
    pub kind: String,
    /// `GridSpec::stat` value read from the card.
    pub stat: Option<i64>,
}

fn letters(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_alphabetic()).count()
}

/// Python's `max(items, key=...)`: the first of equal maxima.
pub(crate) fn first_max<T, K: PartialOrd>(items: impl IntoIterator<Item = T>, key: impl Fn(&T) -> K) -> Option<T> {
    let mut best: Option<(K, T)> = None;
    for item in items {
        let k = key(&item);
        if best.as_ref().is_none_or(|(bk, _)| k > *bk) {
            best = Some((k, item));
        }
    }
    best.map(|(_, t)| t)
}

impl<S: FrameSource> Game<S> {
    /// Small type label just above the title ("Tree", "Bush", "Ore Vein @ 1.50s" -> "Ore Vein").
    fn card_kind(&mut self, lines: &[Line], title: &Line) -> Result<String> {
        static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{3,}").unwrap());
        let (up, side, down, across) = (self.px(45.0)?, self.px(120.0)?, self.px(55.0)?, self.px(140.0)?);
        let above = lines
            .iter()
            .filter(|l| 0 < title.cy() - l.cy() && title.cy() - l.cy() < up && (l.x - title.x).abs() < side && l.h < title.h)
            .min_by_key(|l| title.cy() - l.cy());
        let text = match above {
            Some(l) => l.text.clone(),
            None => {
                // Mining puts it under the title: "Ore Vein @ 1.50s"
                let below = lines
                    .iter()
                    .filter(|l| {
                        0 < l.cy() - title.cy()
                            && l.cy() - title.cy() < down
                            && (l.cx() - title.cx()).abs() < across
                            && l.h < title.h
                            && WORD.is_match(&l.text)
                    })
                    .min_by_key(|l| l.cy() - title.cy());
                match below {
                    Some(l) => l.text.clone(),
                    None => return Ok(String::new()),
                }
            }
        };
        let head = text.split('@').next().unwrap_or("");
        Ok(WORD.find_iter(head).map(|m| title_case(m.as_str())).collect::<Vec<_>>().join(" "))
    }

    /// Number on the same row as `label` inside the card above the button ("Current Knowledge: 2,696").
    fn card_stat(&mut self, lines: &[Line], btn: &Line, label: &str) -> Result<Option<i64>> {
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\d,.]+$").unwrap());
        let (side, up) = (self.px(220.0)?, self.px(250.0)?);
        let Some(lab) = lines
            .iter()
            .filter(|l| {
                similar(l.text.trim_end_matches(':'), label) >= 0.75
                    && (l.cx() - btn.cx()).abs() < side
                    && 0 < btn.cy() - l.cy()
                    && btn.cy() - l.cy() < up
            })
            .min_by_key(|l| btn.cy() - l.cy())
            .cloned()
        else {
            return Ok(None);
        };
        let (row, right) = (self.px(15.0)?, self.px(350.0)?);
        let val = lines
            .iter()
            .filter(|l| {
                (l.cy() - lab.cy()).abs() < row
                    && 0 < l.cx() - lab.cx()
                    && l.cx() - lab.cx() < right
                    && NUMBER.is_match(l.text.trim())
            })
            .min_by_key(|l| l.cx() - lab.cx());
        if let Some(v) = val {
            let digits: String = v.text.chars().filter(|c| c.is_ascii_digit()).collect();
            return Ok(Some(digits.parse().unwrap_or(0)));
        }
        // A lone "0" is never read by OCR: read the right end of the row on its own; nothing there means 0.
        let x0 = lab.x + lab.w + self.px(20.0)?;
        let (x, y, w, h) = (x0 + self.px(150.0)?, lab.cy() - self.px(12.0)?, self.px(140.0)?, self.px(24.0)?);
        let mut n = self.soft_number(x, y, w, h, 8.0)?;
        if n.is_none() {
            n = self.read_small_number(x, y, w, h, true, 7.0)?;
        }
        Ok(Some(n.unwrap_or(0)))
    }

    /// Card titles are white text on a coloured banner; a cleaned crop reads them better. Three reads;
    /// keep the one the others agree with most.
    pub(crate) fn clean_title(&mut self, title: &Line) -> Result<String> {
        static EDGES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^A-Za-z]+|[^A-Za-z)]+$").unwrap());
        let img = match &self.img {
            Some(i) => i.clone(),
            None => self.snap()?,
        };
        let (pad_y, pad_l, pad_r) = (self.px(8.0)?, self.px(18.0)?, self.px(48.0)?);
        let y0 = (title.y - pad_y).max(0) as u32;
        let y1 = ((title.y + title.h + pad_y) as u32).min(img.height());
        let x0 = (title.x - pad_l).max(0) as u32;
        let x1 = ((title.x + title.w + pad_r) as u32).min(img.width());
        let mut reads = vec![title.text.clone()];
        if x1 > x0 && y1 > y0 {
            let crop = image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image();
            // Dark-on-light (inverted max channel) at 3x reads the white-on-banner text reliably.
            let inv = RgbImage::from_fn(crop.width(), crop.height(), |x, y| {
                let p = crop.get_pixel(x, y);
                let v = 255 - p[0].max(p[1]).max(p[2]);
                Rgb([v, v, v])
            });
            let s3 = self.ocr_scale(3.0)?;
            for pic in [&inv, &crop] {
                let lines = self.ocr.read(pic, None, s3)?;
                reads.push(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "));
            }
        }
        // Strip symbols, and an icon read as a capital stuck to the name ("LTeak Tree").
        let cleaned: Vec<String> = reads
            .iter()
            .map(|r| {
                let r = EDGES.replace_all(r.trim(), "").into_owned();
                let c: Vec<char> = r.chars().collect();
                if c.len() >= 3 && c[0].is_ascii_uppercase() && c[1].is_ascii_uppercase() && c[2].is_ascii_lowercase() {
                    c[1..].iter().collect()
                } else {
                    r
                }
            })
            .filter(|r| letters(r) >= 3)
            .collect();
        let cleaned = if cleaned.is_empty() { vec![title.text.trim().to_string()] } else { cleaned };
        let best = first_max(cleaned.iter(), |r| {
            let agree: f64 = cleaned.iter().map(|o| similar(r, o)).sum();
            ((agree * 100.0).round_ties_even() as i64, r.chars().count())
        });
        Ok(best.cloned().unwrap_or_default())
    }

    /// Cards with a start button on screen. `running` = activity named in the status bar.
    pub fn cards_on_screen(&mut self, spec: &GridSpec, running: &str) -> Result<Vec<Card>> {
        static NOT_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@|\d[.,]\d+\s*s\b|ISOs").unwrap());
        static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z' ]{3,}$").unwrap());
        static NOT_CARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(All|Filter|Type)\b|Vein \w+ Vein").unwrap());
        let lines = self.read_union(0.10, 0.07, 1.0, 0.95)?;
        let w = self.img.as_ref().map_or(0, |i| i.width()) as f64;
        // Woodcutting and Mining have a side panel on the right; Astrology's five cards fill the width.
        let edge = if spec.stat.is_some() { 1.0 } else { 0.70 };
        let (grid, panel): (Vec<Line>, Vec<Line>) = lines.into_iter().partition(|l| (l.cx() as f64) < w * edge);
        let panel_running =
            spec.panel_stop.is_some_and(|stop| find_vs(&panel, stop, spec.panel_start.unwrap_or(""), 0.8).is_some());
        let (dx_lo, dx_hi) = (self.px(spec.title_dx.0)?, self.px(spec.title_dx.1)?);
        let (dy_lo, dy_hi) = (self.px(spec.title_dy.0)?, self.px(spec.title_dy.1)?);
        let min_h = self.px(spec.title_min_h)?;
        let (same_x, same_y) = (self.px(40.0)?, self.px(25.0)?);
        let mut cards: Vec<Card> = Vec::new();
        for btn in &grid {
            let is_start = is_button(&btn.text, spec.start);
            let is_stop = spec.stop.is_some_and(|stop| {
                is_button(&btn.text, stop) && similar(&btn.text, stop) > similar(&btn.text, spec.start)
            });
            if !(is_start || is_stop) {
                continue;
            }
            let cands: Vec<&Line> = grid
                .iter()
                .filter(|l| {
                    let (dx, dy) = (l.cx() - btn.cx(), btn.cy() - l.cy());
                    dx_lo < dx
                        && dx < dx_hi
                        && dy_lo < dy
                        && dy < dy_hi
                        && l.h >= min_h
                        && letters(&l.text) >= 3
                        && !NOT_TITLE.is_match(&l.text) // type label + clock "Ore Vein @ 1.50s"
                        && !GRID_UI_TEXTS.iter().any(|ui| similar(&l.text, ui) >= 0.7 || norm(&l.text).contains(&norm(ui)))
                })
                .collect();
            if cands.is_empty() {
                debug!("card without readable title at {},{}", btn.cx(), btn.cy());
                continue;
            }
            // The title is the big text; the small type label ("Tree") can sit above it. Among the
            // tall candidates take the farthest one.
            let tall = cands.iter().map(|l| l.h).max().unwrap_or(0) as f64;
            let title = (*first_max(cands.iter().filter(|l| l.h as f64 >= 0.8 * tall), |l| btn.cy() - l.cy()).unwrap()).clone();
            let name = self.clean_title(&title)?;
            // Not a card: a second read of a button already taken, a garbled title, or the filter bar.
            if cards.iter().any(|c| (c.button.cx() - btn.cx()).abs() < same_x && (c.button.cy() - btn.cy()).abs() < same_y)
                || !NAME.is_match(&name)
                || name.split_whitespace().count() > 3
                || NOT_CARD.is_match(&name)
            {
                continue;
            }
            let kind = self.card_kind(&grid, &title)?;
            let stat = match spec.stat {
                Some(label) => self.card_stat(&grid, btn, label)?,
                None => None,
            };
            cards.push(Card { name, button: btn.clone(), active: is_stop, locked: false, kind, stat });
        }

        // Grids whose card button never changes show the running action in the side panel or only in
        // the status bar. Mark the single best-matching card: "Oak Tree" and "Teak Tree" are 0.82 alike.
        let mark_running = |cards: &mut Vec<Card>, texts: &[&str], min_ratio: f64| {
            let mut best: Option<(f64, usize)> = None;
            for (i, c) in cards.iter().enumerate() {
                for t in texts {
                    let r = similar(t, &c.name);
                    if best.is_none_or(|(br, _)| r > br) {
                        best = Some((r, i));
                    }
                }
            }
            if let Some((r, i)) = best
                && r >= min_ratio
            {
                cards[i].active = true;
            }
        };
        if panel_running {
            let texts: Vec<&str> = panel.iter().map(|l| l.text.as_str()).collect();
            mark_running(&mut cards, &texts, 0.8);
        }
        if !running.is_empty() {
            mark_running(&mut cards, &[running], 0.75);
        }
        // Reading order (rows top to bottom, left to right) = the game's unlock order.
        cards.sort_by_key(|c| c.button.cy());
        let row_gap = self.px(40.0)?;
        let mut rows: Vec<Vec<Card>> = Vec::new();
        let mut row_y: Option<i32> = None;
        for c in cards {
            if row_y.is_none_or(|y| c.button.cy() - y > row_gap) {
                rows.push(Vec::new());
                row_y = Some(c.button.cy());
            }
            rows.last_mut().unwrap().push(c);
        }
        Ok(rows
            .into_iter()
            .flat_map(|mut row| {
                row.sort_by_key(|c| c.button.cx());
                row
            })
            .collect())
    }
}

/// A card's name without its spaces: one page reads "Magic Tree" and the next one "MagicTree".
pub fn card_key(name: &str) -> String {
    norm(name).replace(' ', "")
}

fn title_case(word: &str) -> String {
    let mut out = String::new();
    for (i, c) in word.chars().enumerate() {
        if i == 0 { out.extend(c.to_uppercase()) } else { out.extend(c.to_lowercase()) }
    }
    out
}

impl<S: FrameSource + InputTarget> Game<S> {
    fn scroll_grid(&mut self, notches: i32) -> Result<()> {
        let (w, h) = self.win.size()?;
        let (x, y) = ((w as f64 * uniform(0.35, 0.45)).trunc(), (h as f64 * uniform(0.45, 0.65)).trunc());
        self.win.scroll(x, y, notches)?;
        sleep(Duration::from_secs_f64(uniform(0.6, 0.9)));
        Ok(())
    }

    /// Scroll through a card grid top to bottom. Returns (page index, card) pairs in order.
    pub fn scan_cards(&mut self, spec: &GridSpec, max_pages: usize, running: &str) -> Result<Vec<(usize, Card)>> {
        self.scroll_grid(30)?;
        let mut seen = HashSet::new();
        let mut result: Vec<(usize, Card)> = Vec::new();
        let mut empty = 0;
        for page in 0..max_pages {
            let mut new = 0;
            for card in self.cards_on_screen(spec, running)? {
                // As two cards the running "Magic Tree" was passed over for a "MagicTree" that did not run: every target
                // check clicked it again, which stopped the cutting.
                if seen.insert(card_key(&card.name)) {
                    result.push((page, card));
                    new += 1;
                }
            }
            // Pages overlap, so one page without news is normal; two in a row is the bottom.
            empty = if new == 0 { empty + 1 } else { 0 };
            if empty >= 2 {
                break;
            }
            self.scroll_grid(-GRID_SCROLL)?;
        }
        // Each page marks its own best match: the running card is the best match over every page.
        if !running.is_empty() && result.iter().any(|(_, c)| c.active) {
            let best = first_max(0..result.len(), |&i| similar(running, &result[i].1.name));
            if let Some(b) = best
                && similar(running, &result[b].1.name) >= 0.75
            {
                for (i, (_, c)) in result.iter_mut().enumerate() {
                    if c.active {
                        c.active = i == b;
                    }
                }
            }
        }
        Ok(result)
    }

    /// Start the chosen card and return its name. target: "best" = highest unlocked card (the grid is
    /// in unlock order, locked cards have no button), "best Tree" = highest unlocked card of that type,
    /// "least" = lowest stat, "random", or a card name.
    pub fn start_card(&mut self, skill: &str, target: &str) -> Result<Option<String>> {
        static STOP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bStop\b").unwrap());
        let Some(spec) = grid(skill) else { anyhow::bail!("{skill} has no card grid") };
        let st = self.status()?;
        let mut running = if st.skill.as_deref() == Some(skill) { st.detail.clone() } else { String::new() };
        if !self.open_skill(skill)? {
            return Ok(None);
        }
        if let Some(back) = spec.back
            && let Some(btn) = find(&self.read(0.10, 0.07, 0.70, 0.70, 1.0)?, back, 0.8).cloned()
        {
            // The page may show one card's detail view; the cards are behind this button.
            self.click(&btn, &format!("{skill}: back to the overview"), PAGE_SETTLE, false)?;
        }
        let mut cards = self.scan_cards(&spec, 8, &running)?;
        if cards.is_empty() {
            warn!("{skill}: no startable cards found");
            return Ok(None);
        }
        let kinds: Vec<String> = cards.iter().filter(|(_, c)| !c.kind.is_empty()).map(|(_, c)| c.kind.clone()).collect();
        for (_, c) in cards.iter_mut() {
            // Unread type label: names like "Ambervine Bush" carry the type.
            if c.kind.is_empty() {
                c.kind = kinds.iter().find(|k| norm(&c.name).ends_with(&norm(k))).cloned().unwrap_or_default();
            }
        }
        debug!("{skill} cards: {:?}", cards.iter().map(|(_, c)| (&c.name, &c.kind, c.stat, c.active)).collect::<Vec<_>>());
        self.last_cards
            .insert(skill.to_string(), cards.iter().map(|(_, c)| (c.name.clone(), c.kind.clone())).collect());
        let words: Vec<&str> = target.splitn(2, char::is_whitespace).collect();
        let (page, mut card) = if target.eq_ignore_ascii_case("random") {
            // Already doing a random pick: keep it until the next activity.
            match cards.iter().find(|(_, c)| c.active) {
                Some(pc) => pc.clone(),
                None => cards[fastrand::usize(..cards.len())].clone(),
            }
        } else if target.eq_ignore_ascii_case("least") {
            // The card with the lowest stat; keep the running one while it is close to the lowest.
            let known: Vec<&(usize, Card)> =
                if cards.iter().any(|(_, c)| c.stat.is_some()) { cards.iter().filter(|(_, c)| c.stat.is_some()).collect() } else { cards.iter().collect() };
            let lowest = (*known.iter().min_by_key(|(_, c)| c.stat.unwrap_or(0)).unwrap()).clone();
            match known.iter().find(|(_, c)| c.active) {
                Some(active) if active.1.stat.unwrap_or(0) as f64 <= lowest.1.stat.unwrap_or(0) as f64 * 1.15 + 100.0 => (*active).clone(),
                _ => lowest,
            }
        } else if words.first().is_some_and(|w| w.eq_ignore_ascii_case("best")) {
            let kind = words.get(1).map_or("", |k| k.trim());
            // Type labels are small and often misread; the type's first word usually sits in the name too.
            let word = norm(kind).split_whitespace().next().unwrap_or("").to_string();
            let pool: Vec<&(usize, Card)> = cards
                .iter()
                .filter(|(_, c)| kind.is_empty() || similar(&c.kind, kind) >= 0.8 || norm(&c.name).split_whitespace().any(|w| w == word))
                .collect();
            match pool.last() {
                Some(pc) => (*pc).clone(),
                None => {
                    warn!("{skill}: no unlocked {kind:?} cards; using best of all");
                    cards.last().unwrap().clone()
                }
            }
        } else {
            let best = first_max(cards.iter().filter(|(_, c)| similar(&c.name, target) >= 0.8), |(_, c)| similar(&c.name, target));
            match best {
                Some(pc) => pc.clone(),
                None => {
                    warn!("{skill}: target {target:?} not unlocked/visible; using best");
                    cards.last().unwrap().clone()
                }
            }
        };
        // The status bar names this very card: a click on it would stop it.
        if !running.is_empty() && card_key(&running) == card_key(&card.name) {
            card.active = true;
        }
        if card.active && spec.back.is_some() && self.status()?.skill.as_deref() != Some(skill) {
            running.clear(); // leaving the detail view stopped it; start it again below
            card.active = false;
        }
        if card.active {
            info!("{skill}: {} already running", card.name);
            return Ok(Some(card.name));
        }
        // Return to the page the card was on and click it fresh (positions moved while scanning).
        self.scroll_grid(30)?;
        for _ in 0..page {
            self.scroll_grid(-GRID_SCROLL)?;
        }
        let on_screen = self.cards_on_screen(&spec, &running)?;
        // The best match only, never the first that is "close enough".
        if let Some(c) = first_max(on_screen.iter(), |c| similar(&c.name, &card.name))
            && similar(&c.name, &card.name) >= 0.8
        {
            // Only a Stop button proves it runs: the page's own mark is the best match on this page alone.
            if c.active && STOP.is_match(&c.button.text) {
                return Ok(Some(c.name.clone()));
            }
            let c = c.clone();
            self.click(&c.button, &format!("{skill}: {}", c.name), PAGE_SETTLE, true)?;
            if spec.panel_start.is_some() && !self.dry_run {
                self.confirm_in_panel(skill, &spec, &c.name)?;
            }
            if let Some(after) = spec.after
                && !self.dry_run
            {
                // The card opened a detail view with its own start button.
                match find(&self.read(0.10, 0.30, 0.95, 0.95, 1.0)?, after, 0.85).cloned() {
                    Some(go) => self.click(&go, &format!("{skill}: {after} {}", c.name), PAGE_SETTLE, true)?,
                    None => warn!("{skill}: {} selected, but no {after:?} button found", c.name),
                }
            }
            return Ok(Some(c.name));
        }
        warn!("{skill}: lost card {} after scrolling", card.name);
        Ok(None)
    }

    /// If the card click only selected it, press the side panel's start button.
    fn confirm_in_panel(&mut self, skill: &str, spec: &GridSpec, name: &str) -> Result<()> {
        let panel = self.read(0.70, 0.07, 1.0, 0.95, 1.0)?;
        let (start, stop) = (spec.panel_start.unwrap_or(""), spec.panel_stop.unwrap_or(""));
        if spec.panel_stop.is_some() && find_vs(&panel, stop, start, 0.8).is_some() && find(&panel, name, 0.9).is_some() {
            return Ok(());
        }
        match find_vs(&panel, start, stop, 0.8).cloned() {
            Some(btn) => self.click(&btn, &format!("{skill}: start {name} in side panel"), PAGE_SETTLE, true),
            None => {
                warn!("{skill}: {name} clicked, but no running/start state found in the side panel");
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_read_without_its_space_is_the_same_card() {
        assert_eq!(card_key("Magic Tree"), card_key("MagicTree"));
        assert_ne!(card_key("Oak Tree"), card_key("Teak Tree"));
    }
}
