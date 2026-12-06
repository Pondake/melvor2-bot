//! Ranching, ported from `bot/game.py`: `tend_ranch` (Repair all, Pet All, back to the land overview
//! with the real mouse), `ranch_lands` (the four bars per land), `ranch_stats` (the older stats bar) and
//! `ranch_land` (the next land for sale). Land and animals are never bought here: the user does that.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{info, warn};

use crate::Game;
use crate::small::parse_amount;
use crate::text::{find, similar};

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

re!(OVERVIEW, r"Repair all|Pet All|want");
re!(WANT_PETS, r"([\dOo]+)\s*Animals? want");
re!(LAND, r"^Land \d+$");
re!(ANIMALS, r"Animals:?\s*(\d+)\s*/\s*(\d+)");
re!(PERCENT, r"(\d{1,4})\s*%");
re!(PERCENT_SMALL, r"(\d{1,3})\s*%");
re!(STATS, r"(Happiness|Hunger|Comfort|Satisfaction)\W{0,3}(\d{1,3})\s*%");

/// The four bars of a land card, by x from the card centre (reference px): a number left of the edge
/// belongs to that bar.
pub const RANCH_SLOTS: &[(&str, f64)] = &[("happiness", -80.0), ("food", 10.0), ("maintenance", 90.0), ("health", 1e6)];
/// Centres of the bars for the cleaned read of a slot still empty.
const RANCH_CENTRES: &[(&str, i32)] = &[("happiness", -128), ("food", -35), ("maintenance", 50), ("health", 122)];

/// One land of the Ranching overview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RanchLand {
    /// "Land 1".
    pub land: String,
    /// The enclosure's name under it.
    pub name: String,
    /// (animals, room).
    pub animals: Option<(u32, u32)>,
    /// happiness, food, maintenance, health in percent.
    pub stats: BTreeMap<String, i64>,
}

/// The bar a number at `pos` (px from the card centre) belongs to.
pub fn ranch_slot(pos: f64) -> &'static str {
    RANCH_SLOTS.iter().find(|(_, edge)| pos < *edge).map_or("health", |(k, _)| k)
}

/// "Happiness 80%" and the like from the old stats bar.
pub fn parse_ranch_stats(text: &str) -> BTreeMap<String, i64> {
    STATS.captures_iter(text).filter_map(|c| Some((c[1].to_lowercase(), c[2].parse().ok()?))).collect()
}

impl<S: FrameSource> Game<S> {
    /// Ranching page open: (price, Purchase button) of the next land for sale, or None.
    pub fn ranch_land(&mut self) -> Result<Option<(i64, Line)>> {
        let lines = self.read_union(0.10, 0.06, 0.80, 0.60)?;
        let (p60, p120, p110, p80) = (self.px(60.0)?, self.px(120.0)?, self.px(110.0)?, self.px(80.0)?);
        let mut heads: Vec<&Line> = lines.iter().filter(|ln| similar(ln.text.trim(), "Purchase Land") >= 0.85).collect();
        heads.sort_by_key(|ln| ln.cx());
        for head in heads {
            let price_line = lines.iter().find(|ln| {
                0 < ln.cy() - head.cy() && ln.cy() - head.cy() < p60 && (ln.cx() - head.cx()).abs() < p120 && ln.text.contains('/')
            });
            let button = lines.iter().find(|ln| {
                similar(ln.text.trim(), "Purchase") >= 0.9
                    && 0 < ln.cy() - head.cy()
                    && ln.cy() - head.cy() < p110
                    && (ln.cx() - head.cx()).abs() < p80
            });
            if let (Some(price_line), Some(button)) = (price_line, button)
                && let Some(price) = parse_amount(price_line.text.rsplit('/').next().unwrap_or("").trim()).filter(|p| *p != 0)
            {
                return Ok(Some((price, button.clone())));
            }
        }
        Ok(None)
    }

    /// Ranching overview (page open): per land its name, animals and the four bars as percent.
    ///
    /// The bars are icons with a number (happiness, food, maintenance, health) and no words; the old
    /// reader looked for "Hunger" and kept a stale reading ("food 0%" while every land stood at 100%).
    /// Each number is placed by its x on the card, read at three scales; a slot still empty is read on
    /// its own with a cleaned crop.
    pub fn ranch_lands(&mut self) -> Result<Vec<RanchLand>> {
        let lines = self.read_union(0.18, 0.08, 0.80, 0.95)?;
        let img = self.frame()?;
        let (p90, p170, p50, p150, p40, p215, p430, p45, p1) = (
            self.px(90.0)?,
            self.px(170.0)?,
            self.px(50.0)?,
            self.px(150.0)?,
            self.px(40.0)?,
            self.px(215.0)?,
            self.px(430.0)?,
            self.px(45.0)?,
            self.px(1.0)?.max(1) as f64,
        );
        let manage: Vec<&Line> = lines.iter().filter(|ln| ln.text.contains("View") && ln.text.contains("Manage")).collect();
        let mut lands: Vec<&Line> = lines.iter().filter(|ln| LAND.is_match(ln.text.trim())).collect();
        lands.sort_by_key(|ln| (ln.cy(), ln.cx()));
        let mut out = Vec::new();
        for land in lands {
            let mut below: Vec<&Line> =
                lines.iter().filter(|ln| 0 < ln.cy() - land.cy() && ln.cy() - land.cy() < p90 && (ln.cx() - land.cx()).abs() < p170).collect();
            let animals = below.iter().find_map(|ln| {
                let m = ANIMALS.captures(&ln.text)?;
                Some((m[1].parse().ok()?, m[2].parse().ok()?))
            });
            below.sort_by_key(|ln| ln.cy());
            let name = below.iter().find(|ln| !ln.text.starts_with("Animals")).map_or(String::new(), |ln| ln.text.trim().to_string());
            let vm = manage
                .iter()
                .filter(|m| (m.cx() + p50 - land.cx()).abs() < p150)
                .min_by_key(|m| (m.cy() - land.cy()).abs());
            let mut stats: BTreeMap<String, i64> = BTreeMap::new();
            if let Some(vm) = vm {
                let (y, x0) = (vm.cy() + p40, land.cx() - p215);
                for scale in [2.0, 3.0, 1.5] {
                    let s = self.ocr_scale(scale)?;
                    for ln in self.ocr.read(&img, Some((x0, y, p430, p45)), s)? {
                        let chars = ln.text.chars().count().max(1) as f64;
                        for m in PERCENT.captures_iter(&ln.text) {
                            let g = m.get(1).unwrap();
                            let start = ln.text[..g.start()].chars().count() as f64;
                            let len = g.as_str().chars().count() as f64;
                            let pos = (ln.x as f64 + ln.w as f64 * (start + len / 2.0) / chars - land.cx() as f64) / p1;
                            let value: i64 = g.as_str().parse().unwrap_or(0);
                            stats.entry(ranch_slot(pos).to_string()).or_insert(value % 1000);
                        }
                    }
                }
                for (key, centre) in RANCH_CENTRES {
                    if stats.contains_key(*key) {
                        continue;
                    }
                    let x = land.cx() + self.px((centre - 45) as f64)?;
                    for text in self.white_text_reads(&img, x, y, p90, p45)? {
                        if let Some(v) = PERCENT_SMALL.captures(&text).and_then(|m| m[1].parse::<i64>().ok())
                            && v <= 100
                        {
                            stats.insert(key.to_string(), v);
                            break;
                        }
                    }
                }
            }
            out.push(RanchLand { land: land.text.trim().to_string(), name, animals, stats });
        }
        Ok(out)
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Ranching overview: press "Repair all" when the enclosures need maintenance (it costs a few Normal
    /// Logs and brings comfort back to 100%) and "Pet All" when animals want pets. Animals and land are
    /// never bought: that is the user's call. Returns what was done. `real_mouse`: the caller allows the
    /// real mouse now; a failure sets `farm.real_failed` (Python only logged it).
    pub fn tend_ranch(&mut self, real_mouse: bool) -> Result<Vec<String>> {
        if !self.open_skill("Ranching")? {
            return Ok(Vec::new());
        }
        let mut done = Vec::new();
        let mut lines = self.read_union(0.78, 0.08, 1.0, 0.80)?;
        if !lines.iter().any(|ln| OVERVIEW.is_match(&ln.text)) {
            // The page reopens where it was left: inside one enclosure the overview with its Repair all /
            // Pet All buttons is out of sight, and "Return to Land" ignores posted clicks.
            let back = find(&self.read_union(0.08, 0.05, 0.40, 0.14)?, "Return to Land", 0.8).cloned();
            if let Some(back) = back {
                if real_mouse && self.real_allowed() {
                    let tried = (|| -> Result<()> {
                        let mut m = self.win.real_mouse()?;
                        m.click(back.cx() as f64, back.cy() as f64, Duration::from_millis(1200))
                    })();
                    match tried {
                        Ok(()) => {
                            done.push("back to the land overview".to_string());
                            lines = self.read_union(0.78, 0.08, 1.0, 0.80)?;
                        }
                        Err(e) => {
                            // A failed real click only skips this round.
                            warn!("ranching: real mouse failed ({e:#})");
                            self.farm.real_failed = true;
                        }
                    }
                } else {
                    info!("ranching: inside an enclosure - the overview needs the real mouse (not now)");
                }
            }
        }
        if let Some(repair) = find(&lines, "Repair all", 0.8).cloned() {
            self.click(&repair, "ranching: repair all", 0.8, true)?;
            done.push("repaired the enclosures".to_string());
        }
        let pets: u32 = lines
            .iter()
            .find(|ln| ln.text.contains("want"))
            .and_then(|ln| WANT_PETS.captures(&ln.text))
            .and_then(|m| m[1].replace(['O', 'o'], "0").parse().ok())
            .unwrap_or(0);
        if let Some(pet) = find(&lines, "Pet All", 0.8).cloned()
            && pets > 0
        {
            self.click(&pet, "ranching: pet all", 0.8, true)?;
            done.push(format!("petted {pets} animal{}", if pets > 1 { "s" } else { "" }));
        }
        Ok(done)
    }

    /// Happiness, Hunger, Comfort and Satisfaction of the enclosure, in percent (the older stats bar).
    pub fn ranch_stats(&mut self) -> Result<BTreeMap<String, i64>> {
        if !self.open_skill("Ranching")? {
            return Ok(BTreeMap::new());
        }
        let text = self.read_union(0.30, 0.08, 0.80, 0.18)?.iter().map(|ln| ln.text.as_str()).collect::<Vec<_>>().join(" ");
        Ok(parse_ranch_stats(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_go_to_the_bar_by_position() {
        assert_eq!(ranch_slot(-130.0), "happiness");
        assert_eq!(ranch_slot(-35.0), "food");
        assert_eq!(ranch_slot(50.0), "maintenance");
        assert_eq!(ranch_slot(122.0), "health");
    }

    #[test]
    fn old_stats_bar() {
        let stats = parse_ranch_stats("Happiness: 80% Hunger 5 % Comfort 100% junk 7%");
        assert_eq!(stats, BTreeMap::from([("happiness".into(), 80), ("hunger".into(), 5), ("comfort".into(), 100)]));
    }
}
