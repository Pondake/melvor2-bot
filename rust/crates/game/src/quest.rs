//! The Quests page (`read_quest`, `give_quest_items` in `bot/game.py`): the quest in progress, its
//! current step, and the items that step wants.
//!
//! A step that wants items shows "Give", the item as an icon without a name, a coloured "have" (red: too
//! few, green: enough) and a white "/ need". The name is only in the icon's tooltip, which shows for the
//! real mouse only (a posted hover shows nothing, as with the crop picker).

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use image::RgbImage;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::Game;
use crate::shop::{crop, have_need};
use crate::text::find;

/// What the Quests page shows for the quest in progress.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Quest {
    pub quest: String,
    /// "3/7", or the step line as read.
    pub step: Option<String>,
    /// The step's description ("Slay 0 / 3 Archery Target using Ranged Combat Style").
    pub text: String,
    /// The item the step wants (from the tooltip; None without the real mouse).
    pub item: Option<String>,
    pub have: Option<i64>,
    pub need: Option<i64>,
    /// The colour of "have" says there are enough (the digits are only for the journal).
    pub enough: Option<bool>,
    /// The Give button of the current step.
    pub give: Option<Line>,
    /// A new quest was started this look.
    pub started: bool,
    /// The finished quest's rewards were claimed this look.
    pub claimed: bool,
}

static ACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*Act\s*\d").unwrap());
static WORD3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{3,}").unwrap());
static WORD4: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{4,}").unwrap());
static NOT_ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(Complete|Act\s*\d|Quest\b|Show)").unwrap());
static STEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*Step\s*\d+\s*/\s*\d+").unwrap());
static STEP_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s*/\s*(\d+)").unwrap());
static GIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bGive\s*$").unwrap());
static TIP_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\s+\S{1,2})?\s*[\d,]*\s*$").unwrap());
static TIP_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z' ]{2,}$").unwrap());

/// The quest's title: the tallest line above "Synopsis" that is not "Act 1 - ..." or the page header.
fn quest_title(lines: &[Line], syn: &Line, words: bool) -> String {
    lines
        .iter()
        .filter(|l| {
            l.cy() < syn.cy()
                && !ACT.is_match(&l.text)
                && !l.text.to_lowercase().contains("quest details")
                && (!words || WORD3.is_match(&l.text))
        })
        .max_by_key(|l| l.h)
        .map_or("?".to_string(), |l| l.text.trim().to_string())
}

/// Text of a pop-up over the Quests page, not of the quest: "Most recent Items found" stood in the window as what the user
/// had to do.
fn over_the_page(text: &str) -> bool {
    text.to_lowercase().contains("recent items found")
}

/// The current step and its Give: the last unlocked step (later ones say "Progress further in the
/// Quest to unlock this step"). A Give belongs to it only inside its block (a done step keeps its greyed
/// Give and "25 / 24"). Returns (step line, step label, description, Give line).
pub fn current_step(lines: &[Line], px: &dyn Fn(f64) -> i32) -> Option<(Line, String, String, Option<Line>)> {
    let mut steps: Vec<&Line> = lines.iter().filter(|l| STEP.is_match(&l.text)).collect();
    steps.sort_by_key(|l| l.cy());
    let locked: Vec<&Line> = lines.iter().filter(|l| l.text.to_lowercase().contains("progress further")).collect();
    let open: Vec<&&Line> = steps.iter().filter(|s| !locked.iter().any(|l| 0 < l.cy() - s.cy() && l.cy() - s.cy() < px(50.0))).collect();
    let step = open.last().map(|s| **s).or(steps.first().copied())?;
    let next_head = steps.iter().map(|s| s.cy()).filter(|&cy| cy > step.cy()).min().unwrap_or(i32::MAX);
    let mut gives: Vec<&Line> = lines.iter().filter(|l| GIVE.is_match(&l.text)).collect();
    gives.sort_by_key(|l| l.cy());
    let give = gives.into_iter().find(|g| step.cy() < g.cy() && g.cy() < next_head).cloned();
    let label = match STEP_NUM.captures(&step.text) {
        Some(m) => format!("{}/{}", &m[1], &m[2]),
        None => step.text.trim().to_string(),
    };
    let mut desc: Vec<&Line> = lines
        .iter()
        .filter(|l| step.cy() < l.cy() && l.cy() < next_head.min(step.cy() + px(90.0)) && l.h >= px(11.0) && l.text.chars().count() > 12)
        .collect();
    desc.sort_by_key(|l| l.cy());
    let text: String = desc.iter().map(|l| l.text.trim()).collect::<Vec<_>>().join(" ").chars().take(160).collect();
    Some((step.clone(), label, text, give))
}

/// The count right of Give: "/ need" is the rightmost white text (a sword blade in the icon is white too),
/// the coloured "have" ends ~7 px left of it, the icon ~10 px further. Icons differ in width (a fixed
/// skip read the sword's edge: "60 / 3" for 0 / 3). Returns (first column of "have", first column of the
/// slash), both in strip columns.
pub fn count_columns(strip: &RgbImage, px: &dyn Fn(f64) -> i32) -> Option<(i32, i32)> {
    let (w, h) = (strip.width(), strip.height());
    let mut white = vec![false; w as usize];
    let mut coloured = vec![false; w as usize];
    for x in 0..w {
        for y in 0..h {
            let p = strip.get_pixel(x, y).0;
            let (lo, hi) = (p.iter().min().copied().unwrap() as i32, p.iter().max().copied().unwrap() as i32);
            white[x as usize] |= lo > 150 && hi - lo < 60;
            coloured[x as usize] |= hi > 120 && hi - lo > 70;
        }
    }
    let cols: Vec<i32> = (0..w as i32).filter(|&x| white[x as usize]).collect();
    let mut slash = *cols.last()?;
    for &c in cols.iter().rev() {
        if slash - c > px(8.0) {
            break;
        }
        slash = c;
    }
    let (mut start, mut gap) = (slash, 0);
    let mut x = slash - 1;
    while x > px(10.0) && gap <= px(9.0) {
        if coloured[x as usize] {
            start = x;
            gap = 0;
        } else {
            gap += 1;
        }
        x -= 1;
    }
    Some((start, slash))
}

/// Red against green pixels of the "have" digits: green wins means enough.
fn have_is_green(part: &RgbImage) -> bool {
    let (mut red, mut green) = (0, 0);
    for p in part.pixels() {
        let [r, g, _] = p.0.map(i32::from);
        red += (r > 150 && r - g > 70) as i32;
        green += (g > 150 && g - r > 50) as i32;
    }
    green > red
}

/// A tooltip line as an item name: "Stone Arrows [coin] 3" -> "Stone Arrows".
pub fn tooltip_name(text: &str) -> Option<String> {
    let name = TIP_TAIL.replace(text.trim(), "").to_string();
    TIP_NAME.is_match(&name).then_some(name)
}

impl<S: FrameSource + InputTarget> Game<S> {
    fn quest_lines(&mut self) -> Result<Vec<Line>> {
        for _ in 0..2 {
            let lines = self.read_union(0.33, 0.06, 0.64, 0.97)?;
            if !lines.iter().any(|l| over_the_page(&l.text)) {
                return Ok(lines);
            }
            info!("quests: a pop-up lies over the page - looking again");
            self.park_mouse()?;
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(self.read_union(0.33, 0.06, 0.64, 0.97)?.into_iter().filter(|l| !over_the_page(&l.text)).collect())
    }

    /// Open the Quests page and read the quest in progress. A finished quest gets its rewards claimed
    /// and the next one in the list is started. `hover` reads the item's name with the real mouse (only
    /// when it may be used). None when the page did not open or shows no quest.
    pub fn read_quest(&mut self, hover: bool) -> Result<Option<Quest>> {
        let Some(label) = self.top_label("Quests")? else {
            warn!("quests: button not found");
            return Ok(None);
        };
        let icon = self.top_icon(&label)?;
        self.click(&icon, "open quests", 1.2, false)?;
        let mut lines = self.quest_lines()?;
        let (Some(_), Some(mut syn)) = (find(&lines, "Tasks", 0.9).cloned(), find(&lines, "Synopsis", 0.85).cloned()) else {
            info!("quests: no quest details (none started?)");
            return Ok(None);
        };
        // A finished quest stays on the page ("Rewards already claimed"): go to the next one in the list
        // (the top entry that is not a "Complete Act 1 - ..." requirement) and start it.
        if find(&lines, "Rewards already claimed", 0.85).is_some() {
            let px18 = self.px(18.0)?;
            let left = self.read_union(0.20, 0.08, 0.37, 0.95)?;
            let Some(entry) = left
                .iter()
                .filter(|l| l.h >= px18 && WORD4.is_match(&l.text) && !NOT_ENTRY.is_match(&l.text))
                .min_by_key(|l| l.cy())
                .cloned()
            else {
                info!("quests: no next quest in the list");
                return Ok(None);
            };
            self.click(&entry, &format!("select quest {}", entry.text.trim()), 1.0, false)?;
            lines = self.quest_lines()?;
            if let Some(s) = find(&lines, "Synopsis", 0.85) {
                syn = s.clone();
            }
        }
        if let Some(start) = find(&lines, "Start Quest", 0.85).cloned()
            && lines.iter().any(|l| l.text.to_lowercase().contains("not active"))
        {
            let quest = quest_title(&lines, &syn, false);
            self.click(&start, &format!("start quest {quest}"), 0.8, true)?;
            return Ok(Some(Quest { quest, step: Some("started".into()), started: true, ..Default::default() }));
        }
        if let Some(claim) = find(&lines, "Claim Rewards", 0.85).cloned()
            && find(&lines, "Quest Complete!", 0.8).is_some()
        {
            let quest = quest_title(&lines, &syn, false);
            self.click(&claim, &format!("claim the rewards of {quest}"), 0.8, true)?;
            return Ok(Some(Quest { quest, step: Some("done".into()), claimed: true, ..Default::default() }));
        }
        let mut out = Quest { quest: quest_title(&lines, &syn, true), ..Default::default() };
        let px = self.px_fn()?;
        let Some((_, label, text, give)) = current_step(&lines, &px) else { return Ok(Some(out)) };
        out.step = Some(label);
        out.text = text;
        let Some(anchor) = give else { return Ok(Some(out)) };
        let img = self.img.clone().unwrap_or_else(|| RgbImage::new(0, 0));
        let right = anchor.x + anchor.w;
        let (y0, y1) = (anchor.y - px(8.0), anchor.y + anchor.h + px(8.0));
        let strip = crop(&img, right, y0, right + px(190.0), y1);
        let columns = count_columns(&strip, &px);
        if let Some((start, slash)) = columns {
            let from = crop(&strip, (start - 2).max(0), 0, strip.width() as i32, strip.height() as i32);
            let (have, need) = have_need(&self.ocr, &from);
            if let Some(need) = need {
                out.have = Some(have.unwrap_or(0));
                out.need = Some(need);
                out.enough = Some(have_is_green(&crop(&strip, start, 0, slash, strip.height() as i32)));
            }
        }
        out.give = Some(Line { text: "Give".into(), x: right - px(40.0), y: anchor.y, w: px(36.0), h: anchor.h });
        // The icon lies halfway between Give and the count (a fixed offset missed the sword).
        let icon_x = right + columns.map_or(px(30.0), |(start, _)| start / 2);
        if hover && out.need.is_some() && self.real_allowed() {
            out.item = self.quest_item_name(&lines, icon_x, anchor.cy())?;
        }
        Ok(Some(out))
    }

    /// Real mouse: hover the item icon and read its name from the tooltip ("Hold Shift to show Item
    /// Stats", then the title with its price).
    fn quest_item_name(&mut self, before: &[Line], x: i32, y: i32) -> Result<Option<String>> {
        // The guard puts cursor and windows back when dropped: the tooltip is read before that.
        let mut m = match self.win.real_mouse() {
            Ok(m) => m,
            Err(e) => {
                warn!("quests: real mouse failed ({e:#})");
                return Ok(None);
            }
        };
        if let Err(e) = m.hover(x as f64, y as f64, Duration::from_secs_f64(1.2)) {
            warn!("quests: real mouse failed ({e:#})");
            return Ok(None);
        }
        let tip = self.read_union(0.33, 0.06, 0.80, 0.85)?;
        drop(m);
        let near = self.px(500.0)?;
        let mut new: Vec<&Line> = tip.iter().filter(|l| !before.iter().any(|b| b.text == l.text) && (l.cx() - x).abs() < near).collect();
        new.sort_by_key(|l| l.cy());
        let shift = new.iter().find(|l| l.text.to_lowercase().contains("hold shift")).map(|l| l.cy());
        Ok(new.iter().filter(|l| shift.is_none_or(|s| l.cy() > s)).find_map(|l| tooltip_name(&l.text)))
    }

    /// Press Give on the step `read_quest` found (the Quests page still open).
    pub fn give_quest_items(&mut self, q: &Quest) -> Result<bool> {
        let Some(give) = &q.give else { return Ok(false) };
        let what = q.item.clone().unwrap_or_else(|| "items".into());
        self.click(give, &format!("give {what} for {}", q.quest), 0.8, true)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(text: &str, y: i32) -> Line {
        Line { text: text.into(), x: 100, y, w: 200, h: 16 }
    }

    #[test]
    fn current_step_is_the_last_unlocked_one() {
        let lines = vec![
            l("Step 1 / 3", 100),
            l("Give", 140),
            l("Step 2 / 3", 200),
            l("Gather 24 Stone Arrows for Archie", 230),
            l("Give", 250),
            l("Step 3 / 3", 300),
            l("Progress further in the Quest to unlock this step", 320),
        ];
        let (_, label, text, give) = current_step(&lines, &|v| v as i32).unwrap();
        assert_eq!(label, "2/3");
        assert_eq!(text, "Gather 24 Stone Arrows for Archie");
        assert_eq!(give.unwrap().cy(), 258);
    }

    #[test]
    fn pop_up_text_is_no_quest_text() {
        assert!(over_the_page("Most recent Items found"));
        assert!(!over_the_page("Slay 0 / 1 Tainted Treant in Combat"));
    }

    #[test]
    fn tooltip_names() {
        assert_eq!(tooltip_name("Stone Arrows e 3").as_deref(), Some("Stone Arrows"));
        assert_eq!(tooltip_name("Iron Bar 1,200").as_deref(), Some("Iron Bar"));
        assert_eq!(tooltip_name("12"), None);
    }

    #[test]
    fn count_columns_finds_have_before_the_slash() {
        // icon (grey) 0-19, gap, red "0" at 30-35, gap, white "/ 3" at 42-55
        let mut strip = RgbImage::from_pixel(80, 20, image::Rgb([20, 20, 20]));
        for x in 0..20 {
            strip.put_pixel(x, 10, image::Rgb([100, 100, 100]));
        }
        for x in 30..36 {
            strip.put_pixel(x, 10, image::Rgb([220, 40, 40]));
        }
        for x in 42..56 {
            strip.put_pixel(x, 10, image::Rgb([230, 230, 230]));
        }
        assert_eq!(count_columns(&strip, &|v| v as i32), Some((30, 42)));
        assert!(!have_is_green(&crop(&strip, 30, 0, 42, 20)));
    }
}
