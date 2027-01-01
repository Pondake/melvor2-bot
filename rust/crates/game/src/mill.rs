//! The Mill (Farming > Farm Buildings): a building that turns crops stored inside it into Flour, Sugar or
//! Grain. Rust only; the Python bot never ran it.
//!
//! Page layout (live, UI scale 0.87): the Farming page's "Farm Buildings" panel (top right) lists "The Mill"
//! with its state right of it ("Stopped" in red). Clicking it opens the mill view: product cards on the left
//! (name, "0/20" = input in the mill / input per batch, the selected card has a green background), the inputs
//! on the right (name, "6,000 / 24,000" stored, an amount box with "Withdraw" and "Deposit" beside it, the
//! bank count under the icon), and "Toggle Grain Mill" at the bottom. All posted clicks.

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget, Key};
use regex::Regex;
use tracing::{info, warn};

use crate::Game;
use crate::small::parse_amount;
use crate::text::{find, similar};

/// Products in card order, with the crop each one takes.
pub const MILL_PRODUCTS: &[(&str, &str)] = &[
    ("Flour", "Wheat"),
    ("Sugar", "Sugarcane"),
    ("Basic Grain", "Wheat"),
    ("Quality Grain", "Wheat"),
];
/// Crops the mill stores.
pub const MILL_INPUTS: &[&str] = &["Wheat", "Sugarcane", "Corn", "Flax"];

static STORED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([\dOo,.]+[KkMm]?)\s*/\s*([\d,.]+[KkMm]?)$").unwrap());
static BOX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,6}$").unwrap());

/// The crop a product takes (None for a product this table does not know).
pub fn mill_input(product: &str) -> Option<&'static str> {
    MILL_PRODUCTS
        .iter()
        .find(|(p, _)| similar(p, product) >= 0.9)
        .map(|(_, i)| *i)
}

/// "6,000 / 24,000" (OCR reads 0 as o): (stored, capacity).
pub fn parse_stored(text: &str) -> Option<(i64, i64)> {
    let c = STORED.captures(text.trim())?;
    let a = c[1].replace(['O', 'o'], "0");
    Some((parse_amount(&a)?, parse_amount(&c[2])?))
}

/// Does the amount box show `amount`? The blinking text cursor after the digits reads as a 1 or a bar
/// ("10001" for 1000), and the box can merge with its buttons ("744 Withdraw Deposit").
pub fn box_shows(text: &str, amount: i64) -> bool {
    let want = amount.to_string();
    let Some(t) = text.split_whitespace().next() else { return false };
    // A last 0 with the cursor on it reads as a 4: "1004" for 1000, "744" for 740.
    let caret_on_zero = want.ends_with('0') && t.len() == want.len() && t.ends_with('4') && t[..t.len() - 1] == want[..want.len() - 1];
    if t == want || caret_on_zero || t.strip_suffix(['1', '|', 'l', 'I']).is_some_and(|rest| rest == want) {
        return true;
    }
    // The zeros can come back as letters, split from the first digit: "1 oocl" for 1000 and the cursor (two days
    // without a Wheat deposit).
    let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let digits: String = squeezed
        .chars()
        .map_while(|c| match c {
            '0'..='9' => Some(c),
            'o' | 'O' | 'c' | 'C' => Some('0'),
            'l' | 'I' | '|' => Some('1'),
            _ => None,
        })
        .collect();
    digits.len() == squeezed.len() && (digits == want || digits.strip_suffix('1') == Some(&want))
}

/// One product card.
#[derive(Debug, Clone)]
pub struct MillProduct {
    pub name: String,
    /// Input in the mill / input per batch, from "0/20".
    pub have: Option<i64>,
    pub need: Option<i64>,
    pub selected: bool,
    pub line: Line,
}

/// One crop the mill stores.
#[derive(Debug, Clone)]
pub struct MillInput {
    pub name: String,
    pub stored: Option<i64>,
    pub cap: Option<i64>,
    /// Pieces in the bank (the number under the icon, "26K").
    pub bank: Option<i64>,
    /// The amount box and the Deposit button.
    pub amount_box: Option<Line>,
    pub deposit: Option<(f64, f64)>,
}

/// The mill view as read.
#[derive(Debug, Clone, Default)]
pub struct MillView {
    /// From the Farm Buildings panel: Some(false) on "Stopped", Some(true) on another word, None unread.
    pub running: Option<bool>,
    pub products: Vec<MillProduct>,
    pub inputs: Vec<MillInput>,
    pub toggle: Option<Line>,
}

impl MillView {
    pub fn selected(&self) -> Option<&MillProduct> {
        self.products.iter().find(|p| p.selected)
    }

    pub fn input(&self, name: &str) -> Option<&MillInput> {
        self.inputs.iter().find(|i| i.name == name)
    }
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds));
}

/// A green card background (the selected product): (20, 66, 23) against (30, 33, 34).
fn greenish(img: &RgbImage, x: i32, y: i32) -> bool {
    if x < 0 || y < 0 || x as u32 >= img.width() || y as u32 >= img.height() {
        return false;
    }
    let p = img.get_pixel(x as u32, y as u32);
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    g > r + 25 && g > b + 25
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// The mill's state from the Farm Buildings panel (top right of the Farming page and the mill view).
    fn mill_state(&mut self, lines: &[Line]) -> Result<Option<bool>> {
        let w = self.frame()?.width() as i32;
        Ok(mill_state_in(lines, w))
    }
}

/// "The Mill", alone or with its state on the same OCR line ("The Mill Running: Grain").
fn is_mill_head(text: &str) -> bool {
    let t = text.trim();
    similar(t, "The Mill") >= 0.85 || t.starts_with("The Mill")
}

/// The "The Mill" part of a line read together with its state, so a click lands on the name.
fn mill_name_part(l: &Line) -> Line {
    let n = l.text.trim().chars().count().max(1) as i32;
    let keep = "The Mill".len() as i32;
    let mut out = l.clone();
    if n > keep {
        out.w = (l.w * keep / n).max(1);
        out.text = "The Mill".into();
    }
    out
}

/// Where the wheel is tried on the mill's panel, as shares of the window: the bare panel beside the lever, the lever, the
/// scroll bar. Over the progress bar in the middle (0.64, 0.70) the wheel does nothing.
const SCROLL_SPOTS: [(f64, f64); 3] = [(0.46, 0.82), (0.64, 0.86), (0.8835, 0.60)];

/// The button that starts and stops the mill.
fn toggle_line(lines: &[Line]) -> Option<&Line> {
    find(lines, "Toggle Grain Mill", 0.8)
}

/// A Mastery Guild notice covers the Farm Buildings panel.
fn covered_by_notice(lines: &[Line]) -> bool {
    lines.iter().any(|l| l.text.contains("Mastery Guild") || l.text.contains("Enemies using"))
}

/// The state word right of "The Mill" in the Farm Buildings panel (right 30% of a frame `w` wide).
fn mill_state_in(lines: &[Line], w: i32) -> Option<bool> {
    let head = lines.iter().filter(|l| l.x > w * 70 / 100 && is_mill_head(&l.text)).min_by_key(|l| l.y)?;
    let near = lines
        .iter()
        .find(|l| l.x > head.x + head.w / 2 && (l.cy() - head.cy()).abs() < 10 && !l.text.contains("Mill"));
    if let Some(word) = near {
        return Some(similar(word.text.trim(), "Stopped") < 0.75);
    }
    // "The Mill Stopped" / "The Mill Running: Grain" read as one line.
    let rest = head.text.to_lowercase();
    if rest.contains("stop") {
        return Some(false);
    }
    if rest.contains("running") {
        return Some(true);
    }
    None
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Open the mill view from the Farming page. False when it would not open.
    pub fn open_mill(&mut self) -> Result<bool> {
        if !self.open_skill("Farming")? {
            return Ok(false);
        }
        for attempt in 0..3 {
            let lines = self.read_union(0.70, 0.04, 1.0, 0.30)?;
            let w = self.frame()?.width() as i32;
            let Some(head) = lines
                .iter()
                .filter(|l| l.x > w * 70 / 100 && is_mill_head(&l.text))
                .min_by_key(|l| l.y)
                .map(mill_name_part)
            else {
                // The Farming page can still be drawing its panels right after it opened: look once more.
                let seen: Vec<&str> = lines.iter().map(|l| l.text.as_str()).take(8).collect();
                warn!("mill: no 'The Mill' in the Farm Buildings panel (read {seen:?})");
                if attempt == 0 && covered_by_notice(&lines) {
                    self.clear_notice()?;
                } else {
                    pause(1.5);
                }
                continue;
            };
            self.click(&head, "open The Mill", 1.2, false)?;
            let page = self.read_union(0.30, 0.20, 0.80, 0.98)?;
            if find(&page, "Toggle Grain Mill", 0.8).is_some()
                || page.iter().any(|l| l.text.contains("operate using Items"))
            {
                return Ok(true);
            }
        }
        warn!("mill: the mill view did not open");
        Ok(false)
    }

    /// A Mastery Guild notice ("Slay 540 / 600 Enemies using Magic Combat") lies over the Farm Buildings panel
    /// during Magic and Ranged turns; the mill was passed over for it three times in a day. It goes when the
    /// pointer moves: the virtual pointer first, the real mouse when the user is away.
    fn clear_notice(&mut self) -> Result<()> {
        self.park_mouse()?;
        pause(1.0);
        if covered_by_notice(&self.read_union(0.70, 0.04, 1.0, 0.30)?) && self.real_allowed() {
            let img = self.frame()?;
            let (w, h) = (img.width() as f64, img.height() as f64);
            let moved = (|| -> Result<()> {
                let mut m = self.win.real_mouse()?;
                m.hover(w * 0.12, h * 0.02, Duration::from_millis(300))?;
                m.hover(w * 0.50, h * 0.50, Duration::from_millis(300))?;
                m.hover(w * 0.12, h * 0.02, Duration::from_millis(500))?;
                Ok(())
            })();
            match moved {
                Ok(()) => info!("mill: moved the real mouse to clear the Mastery Guild notice"),
                Err(e) => warn!("mill: real mouse failed ({e})"),
            }
        }
        Ok(())
    }

    /// Read the open mill view.
    pub fn read_mill(&mut self) -> Result<MillView> {
        let lines = self.read_union(0.05, 0.05, 0.98, 0.98)?;
        let img = self.snap()?;
        let w = img.width() as i32;
        let (p12, p40, p90, p130, p220) = (
            self.px(12.0)?,
            self.px(40.0)?,
            self.px(90.0)?,
            self.px(130.0)?,
            self.px(220.0)?,
        );
        let mut view = MillView {
            running: self.mill_state(&lines)?,
            toggle: toggle_line(&lines).cloned(),
            ..Default::default()
        };
        let split = w * 40 / 100;
        for (name, _) in MILL_PRODUCTS {
            let Some(line) = lines.iter().filter(|l| l.x < split).max_by(|a, b| {
                similar(a.text.trim(), name).total_cmp(&similar(b.text.trim(), name))
            }) else {
                continue;
            };
            if similar(line.text.trim(), name) < 0.85 {
                continue;
            }
            // "0/20" under the name.
            let count = lines.iter().find(|l| {
                let dy = l.cy() - line.cy();
                dy > p12
                    && dy < p90
                    && (l.x - line.x).abs() < p40
                    && parse_stored(&l.text).is_some()
            });
            let (have, need) = match count.and_then(|c| parse_stored(&c.text)) {
                Some((h, n)) => (Some(h), Some(n)),
                None => (None, None),
            };
            let selected = (0..3).any(|k| greenish(&img, line.x + p130 + k * p12, line.cy()));
            view.products.push(MillProduct {
                name: name.to_string(),
                have,
                need,
                selected,
                line: line.clone(),
            });
        }
        for name in MILL_INPUTS {
            let Some(line) = lines
                .iter()
                .find(|l| l.x >= split && similar(l.text.trim(), name) >= 0.85)
            else {
                continue;
            };
            // The stored count is the nearest "n / 24,000" right of the name: the next column's crop sits
            // on the same row ("Wheat" picked up Sugarcane's 6,000 once).
            let (stored, cap) = match lines
                .iter()
                .filter(|l| (l.cy() - line.cy()).abs() < p12 && l.x > line.x && l.x < line.x + p220 * 2)
                .filter_map(|l| parse_stored(&l.text).map(|v| (l.x, v)))
                .min_by_key(|(x, _)| *x)
            {
                Some((_, (s, c))) => (Some(s), Some(c)),
                None => (None, None),
            };
            let below = |l: &&Line| {
                let dy = l.cy() - line.cy();
                dy > p40 && dy < p90 + p12
            };
            let amount_box = lines
                .iter()
                .filter(below)
                .find(|l| BOX.is_match(l.text.trim()) && l.x > line.x && l.x < line.x + p130)
                .cloned();
            let deposit = lines
                .iter()
                .filter(below)
                .filter(|l| l.x > line.x && l.x < line.x + p220 * 2)
                .find_map(|l| {
                    let t = l.text.trim();
                    if similar(t, "Deposit") >= 0.85 {
                        Some((l.cx() as f64, l.cy() as f64))
                    } else if t.contains("Deposit") && t.contains("Withdraw") {
                        // One OCR line for both: Deposit is the right part.
                        Some((l.x as f64 + l.w as f64 * 0.8, l.cy() as f64))
                    } else {
                        None
                    }
                });
            // The bank count under the icon, left of the name ("a 26K": the chest icon read as a letter).
            let bank = lines
                .iter()
                .filter(below)
                .filter(|l| l.x < line.x && l.x > line.x - p130)
                .find_map(|l| l.text.split_whitespace().last().and_then(parse_amount));
            view.inputs.push(MillInput {
                name: name.to_string(),
                stored,
                cap,
                bank,
                amount_box,
                deposit,
            });
        }
        Ok(view)
    }

    /// Put `amount` of an input into the mill: type it into the input's amount box, press Deposit, read
    /// again. Returns the stored count afterwards (None when it could not be read).
    pub fn mill_deposit(&mut self, input: &MillInput, amount: i64) -> Result<Option<i64>> {
        let (Some(field), Some((dx, dy))) = (input.amount_box.clone(), input.deposit) else {
            warn!("mill: no amount box or Deposit button for {}", input.name);
            return Ok(None);
        };
        if self.dry_run {
            info!(
                "DRY-RUN would deposit {amount} {} into the mill",
                input.name
            );
            return Ok(input.stored);
        }
        if let Some(guard) = self.guard.as_mut() {
            guard()?; // the user is playing: stand back before typing into their game
        }
        let mut near: Vec<String> = Vec::new();
        // Twice: with the displays off the game ran at 6 frames a second and the box stayed empty after the typing.
        'typing: for slow in [1.0, 4.0] {
            self.win.click(
                field.cx() as f64,
                field.cy() as f64,
                Duration::from_millis(100),
            )?;
            pause(0.3 * slow);
            for _ in 0..8 {
                self.win.key(Key::Backspace)?;
            }
            self.win.type_text(&amount.to_string())?;
            // Backspace clears only what is before the text cursor: an emptied box could keep a 1 behind it ("5201" for 520).
            for _ in 0..6 {
                self.win.key(Key::Delete)?;
            }
            pause(0.4 * slow);
            // The box must show the amount before Deposit is pressed (else the default 24,000 would go in).
            // The blinking text cursor behind the digits reads as an extra digit ("1004"): read again, a read
            // between blinks shows the amount alone.
            for attempt in 0..4 {
                if attempt > 0 {
                    pause(0.35);
                }
                let check = self.read_union(0.05, 0.05, 0.98, 0.98)?;
                near = check
                    .iter()
                    .filter(|l| (l.cy() - field.cy()).abs() < 12 && (l.x - field.x).abs() < 60)
                    .map(|l| l.text.clone())
                    .collect();
                if near.is_empty() {
                    // The page read missed the box: read just the box (an enlarged small crop).
                    let (w, h) = self.win.size()?;
                    let (w, h) = (w as f64, h as f64);
                    let p = self.px(14.0)? as f64;
                    let crop = self.read_union(
                        ((field.x as f64 - p) / w).max(0.0),
                        ((field.y as f64 - p) / h).max(0.0),
                        ((field.x + field.w) as f64 + 4.0 * p).min(w) / w,
                        ((field.y + field.h) as f64 + p).min(h) / h,
                    )?;
                    near = crop.iter().map(|l| l.text.clone()).collect();
                }
                if near.iter().any(|t| box_shows(t, amount)) {
                    break 'typing;
                }
            }
        }
        if !near.iter().any(|t| box_shows(t, amount)) {
            let shown = near.join(" | ");
            warn!(
                "mill: wanted {amount} in the {} box but it shows {shown:?} - not depositing",
                input.name
            );
            self.keep_picture("mill_box.png");
            return Ok(None);
        }
        info!(
            "click {:<28} (deposit {amount} {})",
            "\"Deposit\"", input.name
        );
        self.win.click(dx, dy, Duration::from_millis(90))?;
        pause(1.0);
        self.park_mouse()?;
        let after = self.read_mill()?;
        Ok(after.input(&input.name).and_then(|i| i.stored))
    }

    /// Select a product card. Only when the mill is stopped (the game wants it stopped and collected first).
    pub fn mill_select(&mut self, product: &MillProduct) -> Result<bool> {
        self.click(
            &product.line,
            &format!("mill product {}", product.name),
            0.8,
            true,
        )?;
        if self.dry_run {
            return Ok(true);
        }
        Ok(self
            .read_mill()?
            .selected()
            .is_some_and(|p| p.name == product.name))
    }

    /// Scroll the mill's own panel (right of the product cards) with the pointer at `at`, a share of the window.
    fn scroll_mill(&mut self, at: (f64, f64), notches: i32) -> Result<()> {
        let img = self.frame()?;
        let (w, h) = (img.width() as f64, img.height() as f64);
        self.win.scroll((w * at.0).trunc(), (h * at.1).trunc(), notches)?;
        pause(0.8);
        Ok(())
    }

    /// Press "Toggle Grain Mill" (`seen`: where the view showed it) and read the state again. At a larger UI scale the
    /// button is below the fold: then the panel is scrolled down for it, and back up afterwards. None when the button or
    /// the state was not read.
    pub fn mill_toggle(&mut self, seen: Option<&Line>) -> Result<Option<bool>> {
        if let Some(toggle) = seen {
            return self.press_toggle(toggle);
        }
        for at in SCROLL_SPOTS {
            self.scroll_mill(at, -10)?;
            let lines = self.read_union(0.38, 0.25, 0.92, 0.98)?;
            if let Some(toggle) = toggle_line(&lines).cloned() {
                info!("mill: the button came in sight by scrolling at {at:?}");
                let state = self.press_toggle(&toggle)?;
                self.scroll_mill(at, 10)?;
                return Ok(state);
            }
            let read: Vec<&str> = lines.iter().map(|l| l.text.as_str()).take(6).collect();
            info!("mill: no 'Toggle Grain Mill' after scrolling at {at:?} (read {read:?})");
        }
        warn!("mill: 'Toggle Grain Mill' not found");
        self.keep_picture("mill_toggle_not_found.png");
        Ok(None)
    }

    fn press_toggle(&mut self, toggle: &Line) -> Result<Option<bool>> {
        self.click(toggle, "toggle the mill", 1.0, true)?;
        // The state word can lag the click or be missed by one read: look up to three times.
        for _ in 0..3 {
            let lines = self.read_union(0.70, 0.04, 1.0, 0.30)?;
            if let Some(state) = self.mill_state(&lines)? {
                return Ok(Some(state));
            }
            let seen: Vec<&str> = lines.iter().map(|l| l.text.as_str()).take(10).collect();
            info!("mill: state not read after the toggle (read {seen:?})");
            pause(0.8);
        }
        Ok(None)
    }

    /// The "Collect" button the game shows before a product change, if any; pressed when found.
    pub fn mill_collect(&mut self) -> Result<bool> {
        let lines = self.read_union(0.30, 0.20, 0.80, 0.98)?;
        match lines
            .iter()
            .find(|l| similar(l.text.trim(), "Collect") >= 0.85)
            .cloned()
        {
            Some(c) => {
                self.click(&c, "collect from the mill", 0.8, true)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(t: &str, x: i32) -> Line {
        Line { text: t.into(), x, y: 300, w: 230, h: 20 }
    }

    #[test]
    fn the_mill_line_with_its_state_counts_as_the_head() {
        let lines = vec![l("Farm Buildings", 2000), l("The Mill Running: Grain", 2000)];
        assert_eq!(mill_state_in(&lines, 2400), Some(true));
        assert_eq!(mill_state_in(&[l("The Mill Stopped", 2000)], 2400), Some(false));
        assert!(is_mill_head("The Mill Running: Grain"));
        let name = mill_name_part(&l("The Mill Running: Grain", 2000));
        assert_eq!(name.w, 230 * 8 / 23);
    }

    #[test]
    fn the_toggle_is_none_while_it_is_below_the_fold() {
        // UI scale 0.988: the panel ends at the lever, the button comes in after scrolling.
        let mut page = vec![l("The Mill", 1258), l("50 x Grain", 1242), l("Items are deposited to your Bank automatically.", 1101)];
        assert!(toggle_line(&page).is_none());
        page.push(l("Toggle Grain Mill", 1200));
        assert_eq!(toggle_line(&page).map(|t| t.x), Some(1200));
    }

    #[test]
    fn stored_counts_read_through_ocr_noise() {
        assert_eq!(parse_stored("o / 24,000"), Some((0, 24000)));
        assert_eq!(parse_stored("6,000 / 24,000"), Some((6000, 24000)));
        assert_eq!(parse_stored("0/20"), Some((0, 20)));
        assert_eq!(parse_stored("6K / 10"), Some((6000, 10)));
        assert_eq!(parse_stored("Wheat"), None);
    }

    #[test]
    fn the_text_cursor_after_the_amount_is_ignored() {
        assert!(box_shows("1000", 1000));
        assert!(box_shows("10001", 1000));
        assert!(box_shows("1000|", 1000));
        assert!(box_shows("1004", 1000));
        assert!(box_shows("1 oocl", 1000));
        assert!(!box_shows("24 oool", 1000));
        assert!(!box_shows("II Withdraw Deposit", 1000));
        assert!(box_shows("744 Withdraw Deposit", 740));
        assert!(!box_shows("7400", 740));
        // "5201" really stood in the box, with the cursor before the 1: that read must stay refused.
        assert!(!box_shows("52011", 520));
        assert!(!box_shows("74", 740));
        assert!(!box_shows("", 740));
        assert!(!box_shows("24000", 1000));
        assert!(!box_shows("100", 1000));
    }

    #[test]
    fn products_take_their_crop() {
        assert_eq!(mill_input("Quality Grain"), Some("Wheat"));
        assert_eq!(mill_input("Sugar"), Some("Sugarcane"));
        assert_eq!(mill_input("Fine Grain"), None);
    }
}
