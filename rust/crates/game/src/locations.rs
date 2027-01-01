//! The location panel of the Thieving page, which Agility uses too, ported from `bot/game.py`:
//! `thieving_location`, `thieving_locations`, `go_thieving_location`, `thieving_panel_open`,
//! `close_thieving_locations`.
//!
//! "Select Location" top left opens a panel of location cards, each with a "Select" button; both take
//! posted clicks. A second click on the header closes the panel, so `thieving_locations` looks first.

use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::info;

use crate::Game;
use crate::grid::first_max;
use crate::text::{find, norm, similar};

static LOCATION_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z' ]{4,}$").unwrap());
static ARROW_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s>»›]+$").unwrap());
/// Python: `^[A-Za-z]\s+(?=\w{3})`; the lookahead is written out as a second group.
static ICON_LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z]\s+)\w{3}").unwrap());

fn letters(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_alphabetic()).count()
}

/// The header's location text without the arrow after it; "Lovvtovvn" back to "Lowtown".
pub fn clean_location(text: &str) -> String {
    ARROW_TAIL.replace(text.trim(), "").replace("vv", "w").replace("VV", "W")
}

/// A location card's name without an icon read as a letter in front ("Z Arenas" -> "Arenas").
pub fn strip_icon_letter(name: &str) -> String {
    match ICON_LETTER.captures(name) {
        Some(c) => name[c.get(1).unwrap().end()..].to_string(),
        None => name.to_string(),
    }
}

impl<S: FrameSource> Game<S> {
    /// Name of the location open on the page ("Select Location   Lowtown District").
    pub fn thieving_location(&mut self) -> Result<String> {
        let lines = self.read_union(0.0, 0.05, 0.30, 0.15)?; // small grey text: one pass read "LOMO'.nm District"
        let Some(head) = find(&lines, "Select Location", 0.8).cloned() else { return Ok(String::new()) };
        let row = self.px(10.0)?;
        let right: Vec<&Line> = lines
            .iter()
            .filter(|ln| (ln.cy() - head.cy()).abs() < row && ln.x > head.x + head.w && letters(&ln.text) >= 4)
            .collect();
        let Some(near) = right.iter().map(|ln| ln.x).min() else { return Ok(String::new()) };
        // The nearest, widest reading: the first in the list was "Loc" of "Location Distractions" further
        // right, so every location switch looked failed and the Thieving survey read nothing at all.
        let close = self.px(20.0)?;
        let best = first_max(right.into_iter().filter(|ln| ln.x - near < close), |ln| ln.w);
        Ok(best.map(|ln| clean_location(&ln.text)).unwrap_or_default())
    }

    /// Is the location panel open (its cards with "NPCs" counts and Select buttons)?
    ///
    /// On the Agility page the cards may name something else than NPCs (not seen yet); then this says
    /// "closed", as in Python.
    pub fn thieving_panel_open(&mut self) -> Result<bool> {
        let lines = self.read(0.10, 0.12, 1.0, 0.80, 1.0)?;
        Ok(lines.iter().any(|ln| ln.text.trim() == "Select") && lines.iter().any(|ln| norm(&ln.text) == "npcs"))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Open the location panel: (name, its Select button) of every unlocked location.
    /// The panel stays open; select one or close it with `close_thieving_locations`.
    pub fn thieving_locations(&mut self) -> Result<Vec<(String, Line)>> {
        let mut lines = self.read_union(0.10, 0.12, 1.0, 0.95)?;
        if !lines.iter().any(|ln| ln.text.trim() == "Select") {
            // The panel is not open yet (a click on the header would close an open one).
            let header = |g: &mut Self| -> Result<Option<Line>> {
                Ok(find(&g.read(0.0, 0.05, 0.40, 0.15, 1.0)?, "Select Location", 0.8).cloned())
            };
            let mut head = header(self)?;
            if head.is_none() {
                // The tooltip of the Bank button can lie over it, and without a click the pointer stays there.
                self.park_mouse()?;
                sleep(Duration::from_millis(600));
                head = header(self)?;
            }
            let Some(head) = head else { return Ok(Vec::new()) };
            self.click(&head, "Thieving locations", 1.0, false)?;
            lines = self.read_union(0.10, 0.12, 1.0, 0.95)?;
        }
        let (min_h, up, side) = (self.px(16.0)?, self.px(320.0)?, self.px(220.0)?);
        let (same_x, same_y) = (self.px(30.0)?, self.px(20.0)?);
        let mut out: Vec<(String, Line)> = Vec::new();
        for btn in lines.iter().filter(|ln| ln.text.trim() == "Select") {
            let name = lines
                .iter()
                .filter(|ln| {
                    ln.h >= min_h
                        && 0 < btn.cy() - ln.cy()
                        && btn.cy() - ln.cy() < up
                        && (ln.cx() - btn.cx()).abs() < side
                        && LOCATION_NAME.is_match(ln.text.trim())
                })
                .min_by_key(|ln| ln.cy());
            let taken = out.iter().any(|(_, b)| (b.cx() - btn.cx()).abs() < same_x && (b.cy() - btn.cy()).abs() < same_y);
            if let Some(name) = name
                && !taken
            {
                out.push((strip_icon_letter(name.text.trim()), btn.clone()));
            }
        }
        Ok(out)
    }

    /// Switch the page to location `name` (panel closed or open).
    pub fn go_thieving_location(&mut self, name: &str) -> Result<bool> {
        if similar(&self.thieving_location()?, name) >= 0.85 {
            return Ok(true);
        }
        let matching = |all: Vec<(String, Line)>| -> Vec<(String, Line)> {
            all.into_iter().filter(|(n, _)| similar(n, name) >= 0.85).collect()
        };
        let mut found = matching(self.thieving_locations()?);
        for _ in 0..2 {
            if !found.is_empty() {
                break;
            }
            sleep(Duration::from_millis(800)); // one read of the panel can miss a card
            found = matching(self.thieving_locations()?);
        }
        if found.is_empty() {
            info!("thieving: location {name} not found");
            self.keep_picture("location_not_found.png");
            self.close_thieving_locations()?; // it covers the NPC column
            return Ok(false);
        }
        for _ in 0..2 {
            let btn = found[0].1.clone();
            self.click(&btn, &format!("Thieving location {name}"), 1.2, false)?;
            for _ in 0..2 {
                // The header can lag behind the switch.
                if similar(&self.thieving_location()?, name) >= 0.85 {
                    return Ok(true);
                }
                sleep(Duration::from_secs(1));
            }
            if !self.thieving_panel_open()? {
                break;
            }
            // The click was lost and the panel is still open: once more on a fresh read of the buttons.
            let again = matching(self.thieving_locations()?);
            if !again.is_empty() {
                found = again;
            }
        }
        let header = self.thieving_location()?;
        info!("thieving: switch to {name} not confirmed (header reads {header:?})");
        self.close_thieving_locations()?;
        Ok(false)
    }

    /// Close the location panel when it is open: it covers the NPC column, and a lost Select click left it
    /// open, so no NPC was read and Thieving was skipped with food in the bank.
    pub fn close_thieving_locations(&mut self) -> Result<()> {
        if self.thieving_panel_open()?
            && let Some(head) = find(&self.read(0.0, 0.05, 0.40, 0.15, 1.0)?, "Select Location", 0.8).cloned()
        {
            self.click(&head, "close Thieving locations", 0.8, false)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_names_are_cleaned() {
        assert_eq!(clean_location("Lovvtovvn District »"), "Lowtown District");
        assert_eq!(clean_location(" Farmers Market > "), "Farmers Market");
        assert_eq!(strip_icon_letter("Z Arenas"), "Arenas");
        assert_eq!(strip_icon_letter("Climbing Grounds"), "Climbing Grounds");
        assert_eq!(strip_icon_letter("A Ab"), "A Ab"); // fewer than three letters after it: a word, kept
    }
}
