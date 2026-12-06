//! The Hunting page, ported from `bot/game.py`: `hunting_animals`, `badge_tiles`, `hunting_locations`,
//! `go_hunting_location`, `hunting_animal_xp`, `hunting_trap_tiles`, `hunting_trap_type`, `start_hunting`.
//!
//! Locations in the left column ("Unlocked: N / M"), animal cards in the middle with a Select button,
//! the selected animal's panel on the right: "Select Trap" with a row of trap tiles and "Begin Hunting".
//! Every click here works posted. An animal needs a trap of its type, made in Crafting > Hunting Traps.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::info;

use crate::Game;
use crate::grid::first_max;
use crate::nav::PAGE_SETTLE;
use crate::text::{find, similar};

static ANIMAL_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z' ]{4,}$").unwrap());
static NOT_ANIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Trap|Tool|Select").unwrap());
static UNLOCKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Unlocked\W*([\dOo]+)\s*/").unwrap());
static LOCATION_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z' ]{3,}$").unwrap());
static XP_RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+\s*(\d+)\s*-\s*(\d+)").unwrap());
static TRAP_TYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Select Trap\W*(?:I\s+)?(.+?)\s*(?:[I|]\s*)?Created").unwrap());
static TRAILING_BARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+[I|l]{1,3}$").unwrap());

/// How `start_hunting` ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HuntStart {
    /// This animal is being hunted.
    Started(String),
    /// No trap of the animal's type in the bank; the trap type as the panel names it ("Snare"), may be "".
    NoTraps(String),
    /// Anything else (not found, Begin Hunting missing, a tool missing).
    Failed,
}

/// The trap type in "Select Trap | Small Bird Catcher | Created in Crafting" (one OCR line); "" if unread.
pub fn trap_type_of(text: &str) -> String {
    TRAP_TYPE
        .captures(text)
        .map(|m| m[1].trim_matches(|c| c == ' ' || c == 'I' || c == '|').to_string())
        .unwrap_or_default()
}

/// The muted blue count badge under an item tile.
fn is_badge(p: &image::Rgb<u8>) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    b - r > 40 && b > 95 && r < 95 && g > r
}

/// Badges in `crop`: (first column, last column, top row, bottom row). A column belongs to a badge with at
/// least `min_rows` badge pixels; columns closer than `gap` join; a badge is `min_w` to `max_w` px wide
/// (last minus first column).
pub fn badge_boxes(crop: &RgbImage, min_rows: i32, gap: i32, min_w: i32, max_w: i32) -> Vec<(u32, u32, u32, u32)> {
    let (w, h) = crop.dimensions();
    let cols: Vec<u32> = (0..w)
        .filter(|&x| (0..h).filter(|&y| is_badge(crop.get_pixel(x, y))).count() as i32 >= min_rows)
        .collect();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut start: Option<u32> = None;
    for (i, &c) in cols.iter().enumerate() {
        let first = *start.get_or_insert(c);
        if i + 1 == cols.len() || (cols[i + 1] - c) as i32 > gap {
            runs.push((first, c));
            start = None;
        }
    }
    let mut out = Vec::new();
    for (xa, xb) in runs {
        if !(min_w..=max_w).contains(&((xb - xa) as i32)) {
            continue;
        }
        let rows: Vec<u32> = (0..h).filter(|&y| (xa..=xb).any(|x| is_badge(crop.get_pixel(x, y)))).collect();
        if let (Some(&ya), Some(&yb)) = (rows.first(), rows.last()) {
            out.push((xa, xb, ya, yb));
        }
    }
    out
}

impl<S: FrameSource> Game<S> {
    /// (animal, its Select button) of every unlocked animal in the open location.
    pub fn hunting_animals(&mut self) -> Result<Vec<(String, Line)>> {
        let lines = self.read_union(0.28, 0.12, 0.52, 0.95)?;
        // At UI scale 0.90 names sat up to ~260 px (reference) left of their button; at 160 none was found.
        let (up, side, min_h) = (self.px(110.0)?, self.px(260.0)?, self.px(14.0)?);
        let mut out = Vec::new();
        for btn in lines.iter().filter(|ln| ln.text.trim() == "Select") {
            let name = lines
                .iter()
                .filter(|ln| {
                    0 < btn.cy() - ln.cy()
                        && btn.cy() - ln.cy() < up
                        && (ln.cx() - btn.cx()).abs() < side
                        && ln.h >= min_h
                        && ANIMAL_NAME.is_match(ln.text.trim())
                        && !NOT_ANIMAL.is_match(&ln.text)
                })
                .min_by_key(|ln| ln.cy());
            if let Some(name) = name {
                out.push((name.text.trim().to_string(), btn.clone()));
            }
        }
        Ok(out)
    }

    /// (x, y, count) of item tiles in a frame box, found by the muted blue count badge under each (bait
    /// list, trap tiles). Tiles are centred and their number varies, so positions are not fixed. y is
    /// `px(20)` above the badge's top, on the tile.
    pub fn badge_tiles(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) -> Result<Vec<(i32, i32, Option<i64>)>> {
        let (min_rows, gap, min_w, max_w, above) =
            (self.px(4.0)?, self.px(3.0)?, self.px(8.0)?, self.px(50.0)?, self.px(20.0)?);
        let img = self.snap()?;
        let (cx0, cy0) = (x0.max(0), y0.max(0));
        let (cx1, cy1) = (x1.min(img.width() as i32), y1.min(img.height() as i32));
        if cx1 <= cx0 || cy1 <= cy0 {
            return Ok(Vec::new());
        }
        let crop =
            image::imageops::crop_imm(&img, cx0 as u32, cy0 as u32, (cx1 - cx0) as u32, (cy1 - cy0) as u32).to_image();
        let mut out = Vec::new();
        for (xa, xb, ya, yb) in badge_boxes(&crop, min_rows, gap, min_w, max_w) {
            let (xa, xb, ya, yb) = (xa as i32, xb as i32, ya as i32, yb as i32);
            let n = self.soft_number(cx0 + xa, cy0 + ya, xb - xa + 1, yb - ya + 1, 6.0)?;
            out.push((cx0 + (xa + xb).div_euclid(2), cy0 + ya - above, n));
        }
        Ok(out)
    }

    /// Left column: (location, its name line) of every location with an animal unlocked.
    pub fn hunting_locations(&mut self) -> Result<Vec<(String, Line)>> {
        let lines = self.read_union(0.10, 0.12, 0.30, 0.90)?;
        let near = self.px(40.0)?;
        let mut out = Vec::new();
        for ln in &lines {
            let Some(m) = UNLOCKED.captures(&ln.text) else { continue };
            if m[1].replace(['O', 'o'], "0") == "0" {
                continue;
            }
            let names = lines.iter().filter(|n| {
                0 < ln.cy() - n.cy() && ln.cy() - n.cy() < near && (n.x - ln.x).abs() < near && LOCATION_NAME.is_match(n.text.trim())
            });
            if let Some(name) = first_max(names, |n| n.cy()) {
                out.push((name.text.trim().to_string(), name.clone()));
            }
        }
        Ok(out)
    }

    /// XP per catch of each animal card in the open location ("+54-162": the middle, 108).
    pub fn hunting_animal_xp(&mut self) -> Result<BTreeMap<String, f64>> {
        let lines = self.read_union(0.28, 0.12, 0.52, 0.95)?;
        let (offset, band, up) = (self.px(150.0)?, self.px(60.0)?, self.px(170.0)?);
        let mut out = BTreeMap::new();
        for (name, btn) in self.hunting_animals()? {
            let row = lines
                .iter()
                .find(|ln| (ln.cy() - (btn.cy() - offset)).abs() < band && XP_RANGE.is_match(&ln.text) && ln.cx() > btn.cx())
                .or_else(|| {
                    lines.iter().find(|ln| XP_RANGE.is_match(&ln.text) && 0 < btn.cy() - ln.cy() && btn.cy() - ln.cy() < up)
                });
            let xp = row
                .and_then(|r| XP_RANGE.captures(&r.text))
                .and_then(|m| Some((m[1].parse::<f64>().ok()? + m[2].parse::<f64>().ok()?) / 2.0))
                .unwrap_or(0.0);
            out.insert(name, xp);
        }
        Ok(out)
    }

    /// The "Select Trap | Snare | Created in Crafting" header of the right panel.
    fn trap_header(&mut self) -> Result<Option<Line>> {
        Ok(self.read_union(0.52, 0.30, 0.75, 0.50)?.into_iter().find(|ln| ln.text.starts_with("Select Trap")))
    }

    /// Right panel: (x, y, traps in the bank) of the trap tiles under "Select Trap".
    pub fn hunting_trap_tiles(&mut self) -> Result<Vec<(i32, i32, Option<i64>)>> {
        let Some(head) = self.trap_header()? else { return Ok(Vec::new()) };
        let (left, right, top, bottom) = (self.px(60.0)?, self.px(420.0)?, self.px(30.0)?, self.px(110.0)?);
        let tiles = self.badge_tiles(head.x - left, head.cy() + top, head.x + right, head.cy() + bottom)?;
        // A blue trap icon can pass for a badge: keep the row of the badges that carry a count.
        let rows: Vec<i32> = tiles.iter().filter(|t| t.2.is_some()).map(|t| t.1).collect();
        let Some(row) = first_max(rows.iter().copied(), |y| rows.iter().filter(|r| *r == y).count()) else {
            return Ok(Vec::new());
        };
        let near = self.px(8.0)?;
        Ok(tiles.into_iter().filter(|t| (t.1 - row).abs() <= near).collect())
    }

    /// Trap type of the selected animal ("Select Trap | Small Bird Catcher | Created in Crafting").
    pub fn hunting_trap_type(&mut self) -> Result<String> {
        Ok(self.trap_header()?.map(|h| trap_type_of(&h.text)).unwrap_or_default())
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    pub fn go_hunting_location(&mut self, name: &str) -> Result<bool> {
        for (loc, line) in self.hunting_locations()? {
            if similar(&loc, name) >= 0.85 {
                self.click(&line, &format!("Hunting location {loc}"), 0.8, false)?;
                return Ok(true);
            }
        }
        info!("hunting: location {name} not found");
        Ok(false)
    }

    /// Hunt `animal` ("best" = the last one with a Select button) in the open location.
    pub fn start_hunting(&mut self, animal: &str) -> Result<HuntStart> {
        if !self.open_skill("Hunting")? {
            return Ok(HuntStart::Failed);
        }
        let animals = self.hunting_animals()?;
        if animals.is_empty() {
            info!("hunting: no animal to select");
            return Ok(HuntStart::Failed);
        }
        let pick = if animal == "best" {
            animals.last().cloned()
        } else {
            animals.iter().find(|(n, _)| similar(n, animal) >= 0.8).cloned()
        };
        let Some((name, btn)) = pick else {
            info!("hunting: {animal} not found");
            return Ok(HuntStart::Failed);
        };
        self.click(&btn, &format!("Hunting: select {name}"), 0.8, false)?;
        let trap_type = self.hunting_trap_type()?;
        let mut lines = self.read_union(0.52, 0.30, 0.75, 0.99)?;
        // "No Trap selected!" or "Not enough Traps in Bank".
        if find(&lines, "Not enough Traps", 0.8).is_some() || find(&lines, "No Trap selected", 0.8).is_some() {
            let have: Vec<(i32, i32, Option<i64>)> =
                self.hunting_trap_tiles()?.into_iter().filter(|t| t.2.is_some_and(|n| n != 0)).collect();
            let Some(&(x, y, _)) = have.first() else {
                info!("hunting: no {} traps in the bank for {name}", if trap_type.is_empty() { "?" } else { &trap_type });
                return Ok(HuntStart::NoTraps(trap_type));
            };
            let (half, size) = (self.px(12.0)?, self.px(24.0)?);
            let tile = Line { text: "trap tile".into(), x: x - half, y: y - half, w: size, h: size };
            self.click(&tile, "Hunting: choose the trap", 0.6, false)?;
            lines = self.read_union(0.52, 0.30, 0.75, 0.99)?;
        }
        let Some(begin) = find(&lines, "Begin Hunting", 0.8).cloned() else {
            info!("hunting: Begin Hunting not found");
            return Ok(HuntStart::Failed);
        };
        self.click(&begin, &format!("Hunting: begin {name}"), PAGE_SETTLE, true)?;
        if self.dry_run {
            return Ok(HuntStart::Started(name));
        }
        for _ in 0..4 {
            // The status bar can lag a few seconds behind (Wild Boar ran, 1.5 s said no).
            sleep(Duration::from_secs_f64(1.2));
            let st = self.status()?;
            if st.skill.as_deref() == Some("Hunting") && similar(&TRAILING_BARS.replace(&st.detail, ""), &name) >= 0.7 {
                return Ok(HuntStart::Started(name));
            }
            // The Hunting panel on the right shows it running.
            if find(&self.read_union(0.75, 0.08, 1.0, 0.95)?, "Stop Hunting", 0.8).is_some()
                && find(&self.read_union(0.75, 0.08, 1.0, 0.20)?, &name, 0.75).is_some()
            {
                return Ok(HuntStart::Started(name));
            }
        }
        info!("hunting: {name} did not start (a tool missing?)");
        Ok(HuntStart::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn trap_types() {
        assert_eq!(trap_type_of("Select Trap | Snare | Created in Crafting"), "Snare");
        assert_eq!(trap_type_of("Select Trap I Small Bird Catcher I Created in Crafting"), "Small Bird Catcher");
        assert_eq!(trap_type_of("Select Trap Snare Created in Crafting"), "Snare");
        assert_eq!(trap_type_of("Select Trap"), "");
    }

    #[test]
    fn finds_badges_by_colour() {
        let mut img = RgbImage::from_pixel(200, 60, Rgb([30, 30, 40]));
        let mut paint = |x0: u32, y0: u32, w: u32, h: u32, c: Rgb<u8>| {
            for y in y0..y0 + h {
                for x in x0..x0 + w {
                    img.put_pixel(x, y, c);
                }
            }
        };
        let badge = Rgb([60, 90, 140]);
        paint(20, 40, 20, 12, badge); // a badge
        paint(80, 38, 24, 12, badge); // another
        paint(150, 40, 3, 12, badge); // too narrow
        paint(170, 5, 25, 3, badge); // too few rows per column
        paint(84, 44, 4, 3, Rgb([255, 255, 255])); // a digit inside keeps the box whole
        let boxes = badge_boxes(&img, 4, 3, 8, 50);
        assert_eq!(boxes, vec![(20, 39, 40, 51), (80, 103, 38, 49)]);
    }
}
