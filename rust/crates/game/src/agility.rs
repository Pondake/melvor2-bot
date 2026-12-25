//! The Agility page, ported from `bot/game.py`: `agility_courses`, `start_agility`.
//!
//! Course cards ("Climb 1") show the success chance, the seconds per run, the damage on a failure and
//! "+3 Skill XP", with a "Start Course" button (posted clicks work). Courses are spread over locations
//! (Climbing Grounds, Jumping Grounds, Arenas, Unique Trails); the page shows only the one picked last,
//! and the location panel is the Thieving page's widget (`locations.rs`).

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
use crate::nav::PAGE_SETTLE;
use crate::text::similar;

static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]+\s*\d+$").unwrap());
static SUCCESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)\s*%").unwrap());
static SECONDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+[.,][\doO]+)\s*s\b").unwrap());
static SKILL_XP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\+\s*(\d+)\s*Skill\s*XP").unwrap());

/// One course card.
#[derive(Debug, Clone, PartialEq)]
pub struct Course {
    /// "Climb 1"; "?" when the title was not read.
    pub name: String,
    /// Success chance in %.
    pub success: Option<f64>,
    /// Seconds per run.
    pub seconds: Option<f64>,
    /// Skill xp for a completed run.
    pub xp: Option<i64>,
    /// Its "Start Course" button ("Stop Course" on the running one).
    pub start: Line,
    pub running: bool,
}

impl Course {
    /// Expected skill xp per second: xp only for a completed run. With a 100% floor only Climb 1 (+3 per
    /// 5 s) was ever run, while Climb 3 (84%, +10 per 9 s) gives half again as much.
    pub fn xp_per_second(&self) -> f64 {
        // Python's `x or default`: a 0 read counts as missing.
        let xp = self.xp.filter(|&x| x != 0).unwrap_or(1) as f64;
        let seconds = self.seconds.filter(|&s| s != 0.0).unwrap_or(5.0);
        xp * self.success.unwrap_or(0.0) / 100.0 / seconds
    }
}

impl<S: FrameSource> Game<S> {
    /// Agility page: every course card with success %, seconds per run, skill xp and its Start Course button.
    pub fn agility_courses(&mut self) -> Result<Vec<Course>> {
        // From 0.11: at UI scale 0.695 the titles sit at 0.15 of the height and every course was "?".
        let lines = self.read_union(0.25, 0.11, 0.97, 0.75)?;
        let (side, up) = (self.px(220.0)?, self.px(560.0)?);
        let mut out = Vec::new();
        for start in &lines {
            let button = start.text.trim();
            let running = similar(button, "Stop Course") >= 0.9;
            if !running && similar(button, "Start Course") < 0.85 {
                continue;
            }
            let card: Vec<&Line> = lines
                .iter()
                .filter(|ln| (ln.cx() - start.cx()).abs() < side && 0 < start.cy() - ln.cy() && start.cy() - ln.cy() < up)
                .collect();
            let mut by_y = card.clone();
            by_y.sort_by_key(|ln| ln.cy());
            let title = by_y.iter().find(|ln| TITLE.is_match(ln.text.trim()));
            let success = card.iter().find_map(|ln| SUCCESS.captures(&ln.text).and_then(|m| m[1].parse::<f64>().ok()));
            let seconds = card
                .iter()
                .find_map(|ln| {
                    // "20.00s" comes back as "@20.oos" on small print
                    let m = SECONDS.captures(&ln.text)?;
                    m[1].replace(',', ".").replace(['o', 'O'], "0").parse::<f64>().ok()
                });
            let xp = card
                .iter()
                .find_map(|ln| SKILL_XP.captures(&ln.text.replace('\u{a0}', " ")).and_then(|m| m[1].parse::<i64>().ok()));
            out.push(Course {
                name: title.map_or("?".into(), |t| t.text.trim().to_string()),
                success,
                seconds,
                xp,
                start: start.clone(),
                running,
            });
        }
        Ok(out)
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Start the course with the most skill xp per second among those with `min_success` % or more,
    /// looked for in every location. Returns the course started (its success as read in the survey).
    pub fn start_agility(&mut self, min_success: f64) -> Result<Option<Course>> {
        if !self.open_skill("Agility")? {
            return Ok(None);
        }
        // Left on Arenas, the bot once saw only Arena 1 (47%): look at every location.
        let mut here = self.thieving_location()?;
        let locations = self.thieving_locations()?; // opens the panel
        if let Some((name, btn)) = locations.first().cloned() {
            // The first one by its button (the panel is open), the rest through the panel again.
            self.click(&btn, &format!("Agility location {name}"), 1.2, false)?;
            here = name;
        }
        let names: Vec<String> =
            if locations.is_empty() { vec![here.clone()] } else { locations.into_iter().map(|(n, _)| n).collect() };
        let mut found: Vec<(String, Course)> = Vec::new();
        for (i, loc) in names.iter().enumerate() {
            if i > 0 && !self.go_thieving_location(loc)? {
                continue;
            }
            here = loc.clone();
            let mut courses = self.agility_courses()?;
            if courses.is_empty() {
                // The page can still be drawing after the switch.
                sleep(Duration::from_secs_f64(0.8));
                courses = self.agility_courses()?;
            }
            found.extend(courses.into_iter().map(|c| (loc.clone(), c)));
        }
        let seen: Vec<String> = found
            .iter()
            .map(|(loc, c)| {
                let opt = |v: Option<String>| v.unwrap_or_else(|| "None".into());
                format!(
                    "{loc}: {} {}% {}s +{}",
                    c.name,
                    opt(c.success.map(|v| v.to_string())),
                    opt(c.seconds.map(|v| v.to_string())),
                    opt(c.xp.map(|v| v.to_string()))
                )
            })
            .collect();
        info!("agility: {}", if seen.is_empty() { "no course read".into() } else { seen.join(", ") });
        let safe = found.into_iter().filter(|(_, c)| c.success.is_some_and(|s| s >= min_success));
        let Some((loc, mut best)) = first_max(safe, |(_, c)| c.xp_per_second()) else { return Ok(None) };
        if loc != here {
            if !self.go_thieving_location(&loc)? {
                return Ok(None);
            }
            // The xp too: with no title read every course is "?", and the first one (Climb 1) was started.
            let same = |c: &Course| similar(&c.name, &best.name) >= 0.9 && c.xp == best.xp;
            let Some(again) = self.agility_courses()?.into_iter().find(same) else {
                return Ok(None);
            };
            best = Course { success: best.success, ..again }; // the survey's success decided the choice
        }
        if best.running {
            info!("Agility: {} already running", best.name);
            return Ok(Some(best));
        }
        self.click(&best.start, &format!("Agility: start {} ({loc})", best.name), PAGE_SETTLE, true)?;
        Ok(Some(best))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn course(success: f64, seconds: f64, xp: i64) -> Course {
        let start = Line { text: "Start Course".into(), x: 0, y: 0, w: 10, h: 10 };
        Course { name: "Climb".into(), success: Some(success), seconds: Some(seconds), xp: Some(xp), start, running: false }
    }

    /// UI scale 0.695: no title and no seconds were read, and the slowest course ran (2026-12-25).
    #[test]
    fn courses_at_a_small_ui_scale() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/agility_small.png");
        let mut g = Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap();
        let mut read: Vec<(String, Option<f64>, Option<f64>, Option<i64>, bool)> =
            g.agility_courses().unwrap().into_iter().map(|c| (c.name, c.success, c.seconds, c.xp, c.running)).collect();
        read.sort_by(|a, b| a.0.cmp(&b.0));
        let want = [("Climb 1", 5.0, 3, true), ("Climb 2", 6.0, 3, false), ("Climb 3", 9.0, 10, false), ("Climb 4", 20.0, 55, false)];
        assert_eq!(read, want.map(|(n, s, x, r)| (n.to_string(), Some(100.0), Some(s), Some(x), r)));
    }

    #[test]
    fn climb_3_beats_climb_1() {
        // Climb 1: +3 per 5 s at 100%; Climb 3: +10 per 9 s at 84%.
        assert!(course(84.0, 9.0, 10).xp_per_second() > course(100.0, 5.0, 3).xp_per_second());
        assert!((course(100.0, 5.0, 3).xp_per_second() - 0.6).abs() < 1e-9);
    }

    #[test]
    fn missing_reads_fall_back_like_python() {
        let mut c = course(100.0, 0.0, 0);
        c.seconds = Some(0.0);
        assert!((c.xp_per_second() - 0.2).abs() < 1e-9); // xp 0 -> 1, seconds 0 -> 5
        c.success = None;
        assert_eq!(c.xp_per_second(), 0.0);
    }
}
