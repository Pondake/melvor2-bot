//! Clicking and moving between pages, ported from `bot/game.py`: `click`, `hold`, `park_mouse`,
//! `on_page`, `open_skill`, `open_combat`, the top bar, the start screen and the info pop-ups.

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::text::{SKILLS, find, find_where, norm, similar};
use crate::{Game, SIDEBAR_GROUPS};

/// Seconds to wait after a click that changes the page.
pub const PAGE_SETTLE: f64 = 0.9;

/// Where the pointer rests in the top bar, in reference px from the left: right of the logo (its edge is at 83). The
/// buttons are centred, so "Bank" comes closer on a narrow window or a large UI scale: at 0.988 it starts at 278, inside
/// the strip of 0.10 to 0.14 of the width used before, and its tooltip covered "Select Location".
const PARK_X: (f64, f64) = (95.0, 130.0);

/// Info dialogs with only a Confirm button. They dim the page and swallow every click until closed.
pub const POPUP_TITLES: &[&str] = &[
    "New Unlock",
    "Level Up",
    "Congratulations",
    "Achievement",
    "Mastery",
    "Unlocked",
    "You can now access",
    "New Pet Located",
];
/// Dialogs that spend or sell (shop, bank) are never closed by the bot.
pub const POPUP_NEVER: &[&str] = &["Buy", "Purchase", "Sell", "Cost", "Delete", "Are you sure"];

/// The bot has to stand back: the user is playing. Drops the current tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserActive;

impl std::fmt::Display for UserActive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the user is playing")
    }
}

impl std::error::Error for UserActive {}

/// What the start screen shows (`Game::start_screen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartScreen {
    Loading,
    /// Load was pressed on Character Selection.
    Loaded,
    /// Several characters: the user picks.
    Choose,
    /// The game itself, or its Welcome Back dialog.
    Game,
}

/// Python's `random.triangular(low, high)`: mode in the middle.
pub fn triangular(low: f64, high: f64) -> f64 {
    let u = fastrand::f64();
    let (mut lo, mut hi, mut c, mut u2) = (low, high, 0.5, u);
    if u2 > c {
        u2 = 1.0 - u2;
        c = 1.0 - c;
        std::mem::swap(&mut lo, &mut hi);
    }
    lo + (hi - lo) * (u2 * c).sqrt()
}

pub fn uniform(low: f64, high: f64) -> f64 {
    low + (high - low) * fastrand::f64()
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds.max(0.0)));
}

/// Sidebar lines come with icon glyphs and levels ("'Z Cooking", "Fishing 51/99"): the bare name.
fn sidebar_name(line: &Line) -> Line {
    static STRIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:\S{1,2}\s+)+|\s*\d+\s*[/|Il]?\s*\d+\s*$").unwrap());
    Line { text: STRIP.replace_all(&line.text, "").into_owned(), ..line.clone() }
}

fn is_load(line: &Line) -> bool {
    let t = line.text.trim();
    similar(t, "Load") >= 0.9 && t.chars().count() <= 5
}

/// Is this title text `name` rather than another skill (a skill name it resembles more)?
pub fn title_is(text: &str, name: &str) -> bool {
    let mine = similar(text, name);
    SKILLS.iter().all(|s| *s == name || similar(text, s) < mine)
}

impl<S: FrameSource + InputTarget> Game<S> {
    fn stand_back(&mut self) -> Result<()> {
        match self.guard.as_mut() {
            Some(guard) => guard(),
            None => Ok(()),
        }
    }

    /// Click a line. `action` marks clicks that change what the character does (skipped in dry-run).
    pub fn click(&mut self, line: &Line, why: &str, settle: f64, action: bool) -> Result<()> {
        self.stand_back()?; // raises when the bot has to stand back (the user is playing)
        if action && self.dry_run {
            info!("DRY-RUN would click {:?} ({why})", line.text);
            return Ok(());
        }
        // A different spot on the button every time: triangular around the centre, inside the text box.
        let (x, y, w, h) = (line.x as f64, line.y as f64, line.w as f64, line.h as f64);
        let cx = triangular(x + w * 0.12, x + w * 0.88);
        let cy = triangular(y + h * 0.2, y + h * 0.8);
        info!("click {:<28} ({why})", format!("{:?}", line.text).chars().take(28).collect::<String>());
        self.win.click(cx, cy, Duration::from_secs_f64(uniform(0.04, 0.11)))?;
        pause(uniform(0.05, 0.25));
        self.park_mouse()?;
        pause(settle * uniform(1.0, 1.5));
        Ok(())
    }

    /// Press and hold on a line ("Hold to Water", "Hold to Open").
    pub fn hold(&mut self, line: &Line, why: &str, seconds: f64, action: bool) -> Result<()> {
        self.stand_back()?;
        if action && self.dry_run {
            info!("DRY-RUN would hold {:?} ({why})", line.text);
            return Ok(());
        }
        let (x, y, w, h) = (line.x as f64, line.y as f64, line.w as f64, line.h as f64);
        let cx = triangular(x + w * 0.2, x + w * 0.8);
        let cy = triangular(y + h * 0.25, y + h * 0.75);
        info!("hold  {:<28} ({why})", format!("{:?}", line.text).chars().take(28).collect::<String>());
        self.win.hold(cx, cy, seconds * uniform(1.0, 1.2))?;
        pause(uniform(0.2, 0.4));
        self.park_mouse()?;
        pause(PAGE_SETTLE);
        Ok(())
    }

    /// Move the virtual pointer to an empty spot so no tooltip covers the page: the strip of the top bar right of the
    /// logo (`PARK_X`).
    pub fn park_mouse(&mut self) -> Result<()> {
        let (w, h) = self.win.size()?;
        let x = (uniform(PARK_X.0, PARK_X.1) * self.ui()?).min(w as f64 * 0.14).trunc();
        let y = (h as f64 * uniform(0.012, 0.028)).trunc();
        self.win.move_to(x, y)
    }

    pub fn page_title(&mut self) -> Result<String> {
        let lines = self.read(0.38, 0.0, 0.46, 0.07, 1.0)?;
        Ok(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "))
    }

    /// Is this page open? Looks for its title in the top bar (from 0.30: at UI scale 1.10 "Fishing"
    /// starts at 0.367 of the width).
    /// A title that looks more like another skill does not count: "Crafting" scores exactly 0.8 against
    /// "Runecrafting", and the bot stayed on Crafting and made one Crafting recipe after another.
    pub fn on_page(&mut self, name: &str) -> Result<bool> {
        if find_where(&self.read(0.30, 0.0, 0.56, 0.07, 1.0)?, name, 0.8, |ln| title_is(&ln.text, name)).is_some() {
            return Ok(true);
        }
        Ok(find_where(&self.read_union(0.30, 0.0, 0.56, 0.07)?, name, 0.8, |ln| title_is(&ln.text, name)).is_some())
    }

    fn scroll_sidebar(&mut self, ry: f64, notches: i32) -> Result<()> {
        let (w, h) = self.win.size()?;
        self.win.scroll((w as f64 * 0.05).trunc(), (h as f64 * ry).trunc(), notches)?;
        self.park_mouse()?; // a pointer left on the sidebar opens tooltips over it
        pause(0.4);
        Ok(())
    }

    pub fn open_skill(&mut self, skill: &str) -> Result<bool> {
        if skill == "Combat" {
            return self.open_combat(); // not a row in the sidebar: every combat skill leads to its page
        }
        if self.on_page(skill)? {
            self.stuck_count = 0;
            return Ok(true);
        }
        for attempt in 0..3 {
            let names: Vec<Line> = self.read_union(0.0, 0.06, 0.10, 0.95)?.iter().map(sidebar_name).collect();
            let mut line = find(&names, skill, 0.85).cloned();
            if line.is_none() {
                // The icon can run into the name ("Y!ining" for Mining at UI scale 0.68): the sidebar
                // order is fixed, so the row halfway between both neighbours is the one.
                if let Some(group) = SIDEBAR_GROUPS.iter().find(|g| g.contains(&skill)) {
                    let i = group.iter().position(|s| *s == skill).unwrap();
                    if i > 0 && i < group.len() - 1 {
                        let limit = self.px(140.0)?;
                        if let (Some(a), Some(b)) = (find(&names, group[i - 1], 0.85), find(&names, group[i + 1], 0.85))
                            && b.cy() - a.cy() > 0
                            && b.cy() - a.cy() < limit
                        {
                            line = Some(Line { text: skill.into(), x: a.x, y: (a.y + b.y) / 2, w: a.w, h: a.h });
                        }
                    }
                }
            }
            if let Some(line) = line {
                self.click(&line, &format!("open {skill}"), PAGE_SETTLE, false)?;
                if self.on_page(skill)? {
                    self.stuck_count = 0;
                    return Ok(true);
                }
            }
            if self.dismiss_popup()?.is_some() {
                continue; // a dialog over the page swallowed the click
            }
            // Not visible: combat skills sit above, scroll the sidebar toward them first.
            self.scroll_sidebar(0.5, if attempt == 0 { 10 } else { -10 })?;
        }
        warn!("could not open skill page {skill}");
        self.stuck_count += 1;
        if self.stuck_count == 3 {
            self.keep_picture("stuck.png");
        }
        // No Escape here: on most pages it opens the game menu (with "Save and Quit to Desktop").
        Ok(false)
    }

    /// Save the last frame in the logs folder (one picture of what blocks the page).
    pub fn keep_picture(&self, name: &str) {
        if let (Some(dir), Some(img)) = (&self.logs_dir, &self.img)
            && let Err(e) = img.save(dir.join(name))
        {
            warn!("could not save {name}: {e}");
        }
    }

    /// The Combat page; every combat skill in the sidebar leads to it. The page title is not always
    /// read during a fight; the button row at the bottom is the surer sign.
    pub fn open_combat(&mut self) -> Result<bool> {
        if self.on_combat()? {
            return Ok(true);
        }
        for _ in 0..3 {
            let names: Vec<Line> = self.read_union(0.0, 0.06, 0.10, 0.60)?.iter().map(sidebar_name).collect();
            if let Some(line) = find(&names, "Attack", 0.85).cloned() {
                self.click(&line, "open Combat", PAGE_SETTLE, false)?;
                return self.on_combat();
            }
            // On a larger UI scale the sidebar does not fit and may be scrolled down: "Attack" is at its top.
            self.scroll_sidebar(0.4, 10)?;
        }
        self.on_combat()
    }

    fn on_combat(&mut self) -> Result<bool> {
        // One quick pass at the title and at the button first: during a fight this runs every second, and
        // the thorough reads cost five OCR passes each.
        let title = |ln: &Line| title_is(&ln.text, "Combat");
        if find_where(&self.read(0.30, 0.0, 0.56, 0.07, 1.0)?, "Combat", 0.8, title).is_some()
            || find(&self.read(0.60, 0.84, 1.0, 0.99, 1.0)?, "Run from Combat", 0.8).is_some()
        {
            return Ok(true);
        }
        if self.on_page("Combat")? {
            return Ok(true);
        }
        Ok(find(&self.read_union(0.60, 0.84, 1.0, 0.99)?, "Run from Combat", 0.8).is_some())
    }

    /// The icon above a top-bar label ("Bank", "Shop"). A click on the label itself was lost after the
    /// Cooking page had been read; the icon always took it.
    pub fn top_icon(&mut self, label: &Line) -> Result<Line> {
        Ok(Line { y: label.y - self.px(26.0)?, h: self.px(18.0)?, ..label.clone() })
    }

    /// A top-bar label. "Quests" is often read only inside "Bank Shop Quests Completion": then it is
    /// placed between its neighbours, or cut out of that line by the position of its letters.
    pub fn top_label(&mut self, name: &str) -> Result<Option<Line>> {
        let lines = self.read_union(0.07, 0.0, 0.50, 0.08)?;
        if let Some(hit) = find(&lines, name, 0.85) {
            return Ok(Some(hit.clone()));
        }
        if name == "Quests" {
            let short = |l: &Line| l.text.chars().count() < 14;
            if let (Some(a), Some(b)) =
                (find_where(&lines, "Shop", 0.85, short), find_where(&lines, "Completion", 0.85, short))
            {
                let cx = (a.cx() + b.cx()).div_euclid(2);
                return Ok(Some(Line { text: name.into(), x: cx - a.w.div_euclid(2), y: a.y, w: a.w, h: a.h }));
            }
        }
        for ln in &lines {
            let chars: Vec<char> = ln.text.chars().collect();
            let target: Vec<char> = name.chars().collect();
            if chars.len() <= target.len() {
                continue;
            }
            if let Some(i) = chars.windows(target.len()).position(|w| w == target.as_slice()) {
                let per = ln.w as f64 / chars.len() as f64;
                return Ok(Some(Line {
                    text: name.into(),
                    x: (ln.x as f64 + i as f64 * per) as i32,
                    y: ln.y,
                    w: (target.len() as f64 * per) as i32,
                    h: ln.h,
                }));
            }
        }
        Ok(None)
    }

    /// While the game starts. One quick OCR pass of the middle, so it can be asked every few seconds.
    pub fn start_screen(&mut self) -> Result<StartScreen> {
        let img = self.win.capture()?;
        let (w, h) = (img.width() as f64, img.height() as f64);
        let region = ((w * 0.15) as i32, (h * 0.05) as i32, (w * 0.70) as i32, (h * 0.80) as i32);
        let lines = self.ocr.read(&img, Some(region), 1.0)?;
        if find(&lines, "Welcome Back!", 0.85).is_some() || lines.iter().any(|l| norm(&l.text).contains("you were away"))
        {
            return Ok(StartScreen::Game);
        }
        if find(&lines, "Character Selection", 0.8).is_some() || find(&lines, "Import Save", 0.8).is_some() {
            // The white "Load" on its green button was not read at this scale: the bot sat at Character Selection for
            // three minutes. Larger scales read it. Every character has a "Total Level", so a missed second Load
            // still counts as a second character.
            let mut loads: Vec<Line> = Vec::new();
            let mut characters = 0;
            for scale in [None, Some(1.5), Some(2.0)] {
                let read = match scale {
                    None => lines.clone(),
                    Some(s) => self.ocr.read(&img, Some(region), s)?,
                };
                loads = read.iter().filter(|l| is_load(l)).cloned().collect();
                let levels = read.iter().filter(|l| norm(&l.text).contains("total level")).count();
                characters = characters.max(levels).max(loads.len());
                if !loads.is_empty() {
                    break;
                }
            }
            if characters > 1 {
                return Ok(StartScreen::Choose);
            }
            let Some(load) = loads.pop() else { return Ok(StartScreen::Loading) };
            self.img = Some(img);
            self.click(&load, "load the character (Character Selection)", 1.0, false)?;
            return Ok(StartScreen::Loaded);
        }
        Ok(if self.measure_scale()?.is_some() { StartScreen::Game } else { StartScreen::Loading })
    }

    /// May the real mouse be used now (`real_ok`, never in a dry run)?
    pub fn real_allowed(&mut self) -> bool {
        !self.dry_run && self.real_ok.as_mut().is_some_and(|ok| ok())
    }

    /// The Steam overlay (Shift+Tab) swallows every posted click. Only the real mouse closes it ("Back to
    /// Game" with its X, top right). Returns "closed", "open" (left open: the real mouse may not be
    /// used now) or None when no overlay is seen.
    pub fn steam_overlay(&mut self) -> Result<Option<&'static str>> {
        let lines = self.read_union(0.70, 0.0, 1.0, 0.09)?;
        let Some(back) = find(&lines, "Back to Game", 0.8).cloned() else { return Ok(None) };
        if !self.real_allowed() {
            return Ok(Some("open"));
        }
        let tried = (|| -> Result<()> {
            let mut m = self.win.real_mouse()?;
            m.click(back.cx() as f64, back.cy() as f64, Duration::from_secs(1))?;
            if find(&self.read_union(0.70, 0.0, 1.0, 0.09)?, "Back to Game", 0.8).is_some() {
                // The X sits right of the label, about two text heights away.
                m.click((back.x + back.w + back.h * 2) as f64, back.cy() as f64, Duration::from_secs(1))?;
            }
            Ok(())
        })();
        if let Err(e) = tried {
            warn!("steam overlay: real mouse failed ({e})");
            return Ok(Some("open"));
        }
        let still = find(&self.read_union(0.70, 0.0, 1.0, 0.09)?, "Back to Game", 0.8).is_some();
        Ok(Some(if still { "open" } else { "closed" }))
    }

    /// Close an info pop-up ("New Unlock! Quests") when one covers the page. Returns the dialog's text
    /// for the journal, or None when there was none.
    /// A quick look (one OCR pass) for anything `dismiss_popup` would act on: during a fight the full check,
    /// about twenty OCR passes, made every look take over a second longer. A miss is caught a look later.
    pub fn popup_hint(&mut self) -> Result<bool> {
        const WORDS: [&str; 8] =
            ["Confirm", "Resume", "Respawn", "Load", "Item Opened", "Welcome Back!", "YOU DIED", "Character Selection"];
        let lines = self.read(0.28, 0.10, 0.78, 0.97, 1.0)?;
        Ok(WORDS.iter().any(|w| find(&lines, w, 0.8).is_some())
            || lines.iter().any(|l| norm(&l.text).contains("you were away")))
    }

    pub fn dismiss_popup(&mut self) -> Result<Option<String>> {
        if self.confirm_item_opened()?.is_some() {
            return Ok(Some("Item Opened".into()));
        }
        // The game menu (Escape): close it with Resume and nothing else; it also holds "Save and Quit".
        let menu = self.read_union(0.38, 0.10, 0.62, 0.80)?;
        // Character Selection, after the game restarted: load the one character. Never with more
        // than one: which one to play is the user's choice.
        let loads: Vec<Line> = menu.iter().filter(|l| is_load(l)).cloned().collect();
        if !loads.is_empty()
            && (find(&menu, "Import Save", 0.8).is_some() || find(&menu, "Character Selection", 0.8).is_some())
        {
            if loads.len() == 1 {
                self.click(&loads[0], "load the character (Character Selection)", 6.0, false)?;
                return Ok(Some("Character Selection: loaded the character".into()));
            }
            warn!("character selection: {} characters - leaving the choice to the user", loads.len());
            return Ok(None);
        }
        // Right after Load: "Welcome Back! You were away for ..." blocks every click until Confirm.
        let away = menu.iter().find(|l| norm(&l.text).contains("you were away")).cloned();
        if away.is_some() || find(&menu, "Welcome Back!", 0.85).is_some() {
            let lower = self.read_union(0.28, 0.55, 0.72, 0.97)?;
            if let Some(confirm) = find(&lower, "Confirm", 0.85).cloned() {
                self.click(&confirm, "close Welcome Back (offline gains)", 1.5, false)?;
                return Ok(Some(match away {
                    Some(a) => format!("Welcome Back: {}", a.text.trim()),
                    None => "Welcome Back".into(),
                }));
            }
        }
        // Death: "YOU DIED" with a Respawn button over the page. Nothing else works until it is pressed.
        let mut respawn = find(&menu, "Respawn", 0.85).cloned();
        if respawn.is_none() {
            respawn = find(&self.read_union(0.28, 0.55, 0.72, 0.97)?, "Respawn", 0.85).cloned();
        }
        if let Some(respawn) = respawn {
            self.click(&respawn, "respawn after death", 2.0, false)?;
            return Ok(Some("YOU DIED - respawned".into()));
        }
        if let Some(resume) = find(&menu, "Resume", 0.85).cloned()
            && find(&menu, "Save and Quit to Desktop", 0.8).is_some()
        {
            self.click(&resume, "close the game menu (Resume)", 0.8, false)?;
            return Ok(Some("Game menu".into()));
        }
        let lines = self.read_union(0.28, 0.55, 0.72, 0.97)?;
        let Some(confirm) = find(&lines, "Confirm", 0.85).cloned() else { return Ok(None) };
        let mut ordered: Vec<&Line> = lines.iter().filter(|l| **l != confirm).collect();
        ordered.sort_by_key(|l| l.cy());
        let text = ordered.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
        if !POPUP_TITLES.iter().any(|t| norm(&text).contains(&norm(t))) {
            return Ok(None);
        }
        if POPUP_NEVER.iter().any(|w| Regex::new(&format!(r"(?i)\b{}\b", regex::escape(w))).unwrap().is_match(&text)) {
            info!("pop-up left open (it spends or sells): {}", text.chars().take(80).collect::<String>());
            return Ok(None);
        }
        self.click(&confirm, "close the pop-up", 0.8, false)?;
        Ok(Some(text.trim().to_string()))
    }

    /// Close the "Item Opened" dialog and return what it lists as (pieces, item); None = no dialog.
    /// The dialog stays until "Confirm" is pressed and dims the page behind it.
    pub fn confirm_item_opened(&mut self) -> Result<Option<Vec<(u64, String)>>> {
        static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z' -]{2,}$").unwrap());
        static COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\dOo,]+$").unwrap());
        let mut lines = self.read_union(0.30, 0.22, 0.78, 0.92)?;
        if find(&lines, "Item Opened", 0.8).is_none() {
            return Ok(None);
        }
        let mut confirm = find(&lines, "Confirm", 0.85).cloned();
        if confirm.is_none() {
            // The items fade in one by one and Confirm comes last: after five or more kinds it is not there yet. Left
            // open, the dialog swallows every click in the bank: the items after it were "not found". The page
            // header behind it still reads, so nothing else noticed.
            self.keep_picture("item_opened.png");
            for _ in 0..4 {
                sleep(Duration::from_millis(1200));
                let again = self.read_union(0.30, 0.22, 0.78, 0.92)?;
                confirm = find(&again, "Confirm", 0.85).cloned();
                if confirm.is_some() {
                    lines = again;
                    break;
                }
                if find(&again, "Item Opened", 0.8).is_none() {
                    break; // closed by itself
                }
            }
            if confirm.is_none() {
                warn!("the \"Item Opened\" dialog has no readable Confirm (item_opened.png)");
            }
        }
        let (near_y, near_x) = (self.px(30.0)?, self.px(40.0)?);
        let mut items = Vec::new();
        for ln in &lines {
            let text = ln.text.trim();
            if !NAME.is_match(text) || similar(text, "Item Opened") >= 0.8 || confirm.as_ref() == Some(ln) {
                continue;
            }
            // The amount stands right above the name, at the same left edge.
            let above = lines
                .iter()
                .filter(|o| {
                    let dy = ln.cy() - o.cy();
                    0 < dy && dy < near_y && (o.x - ln.x).abs() < near_x && COUNT.is_match(o.text.trim())
                })
                .max_by_key(|o| o.cy());
            if let Some(o) = above {
                let digits: String =
                    o.text.replace(['O', 'o'], "0").chars().filter(|c| c.is_ascii_digit()).collect();
                items.push((digits.parse().unwrap_or(1), text.to_string()));
            }
        }
        if let Some(confirm) = confirm {
            self.click(&confirm, "confirm the opened items", 0.6, false)?;
        }
        Ok(Some(items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_rests_between_the_logo_and_the_bank_button() {
        // Left edge of "Bank" in reference px: it sits 742 left of the middle of the window.
        for frame_width in [1768.0, 1791.0, 1861.0, 2239.0, 2651.0] {
            let bank = frame_width / 2.0 / crate::TUNED_SCALE - 742.0;
            assert!(PARK_X.0 > 83.0 && PARK_X.1 < bank - 20.0, "{frame_width}: {bank}");
        }
    }

    #[test]
    fn crafting_is_not_the_runecrafting_page() {
        assert!(!title_is("Crafting", "Runecrafting"));
        assert!(title_is("Runecrafting", "Runecrafting"));
        assert!(title_is("Crafting", "Crafting"));
        assert!(title_is("Bank", "Bank"));
    }

    /// The green "Load" is only read at a larger scale (2026-12-27).
    #[test]
    fn load_is_pressed_on_character_selection() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/character_selection.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        assert_eq!(g.start_screen().unwrap(), StartScreen::Loaded);
    }

    #[test]
    fn triangular_stays_inside() {
        for _ in 0..1000 {
            let v = triangular(10.0, 20.0);
            assert!((10.0..=20.0).contains(&v));
        }
    }

    #[test]
    fn sidebar_names_lose_icons_and_levels() {
        let l = |t: &str| Line { text: t.into(), x: 0, y: 0, w: 10, h: 10 };
        assert_eq!(sidebar_name(&l("'Z Cooking")).text, "Cooking");
        assert_eq!(sidebar_name(&l("Fishing 51/99")).text, "Fishing");
    }
}
