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

re!(OVERVIEW, r"(?i)Repair all|Pet All|want");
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

/// A "%" next to small digits is often read as "0/0" ("98%" -> "980/0").
pub fn norm_percent(text: &str) -> String {
    text.replace("0/0", "%")
}

/// The percentage most of these reads of one number agree on; None when none is one.
pub fn voted_percent(reads: &[String]) -> Option<i64> {
    let mut votes: Vec<(i64, usize)> = Vec::new();
    let digits = reads.iter().filter_map(|t| Some(PERCENT_SMALL.captures(&norm_percent(t))?[1].to_string()));
    // "000/0" is a 100% without its 1, never a real reading.
    for v in digits.filter(|d| !d.starts_with("00")).filter_map(|d| d.parse::<i64>().ok()).filter(|v| *v <= 150) {
        match votes.iter_mut().find(|(n, _)| *n == v) {
            Some(slot) => slot.1 += 1,
            None => votes.push((v, 1)),
        }
    }
    // The first of equal ones: the reads come best first.
    votes.into_iter().rev().max_by_key(|(_, n)| *n).map(|(v, _)| v)
}

/// An enclosure's tier is a roman numeral; OCR reads the I as 1, l or | ("Pig Pen 11"). Only the last word of
/// a name of two words or more, and only when it is made of such glyphs.
pub fn fix_roman(name: &str) -> String {
    let mut words: Vec<String> = name.split_whitespace().map(str::to_string).collect();
    if words.len() >= 2
        && let Some(last) = words.last_mut()
        && last.chars().all(|c| "IVXl1|".contains(c))
        && last.chars().any(|c| "1l|".contains(c))
    {
        *last = last.chars().map(|c| if "1l|".contains(c) { 'I' } else { c }).collect();
    }
    words.join(" ")
}

/// The land with the lowest maintenance bar in this reading: (land, percent).
pub fn lowest_maintenance(lands: &[RanchLand]) -> Option<(String, i64)> {
    let bars = lands.iter().filter_map(|l| Some((l.land.clone(), *l.stats.get("maintenance")?)));
    bars.min_by_key(|(_, n)| *n)
}

impl<S: FrameSource> Game<S> {
    /// Ranching page open: (price, Purchase button) of the next land for sale, or None.
    pub fn ranch_land(&mut self) -> Result<Option<(i64, Line)>> {
        // Down to 0.95: the Purchase button of the second row sits at 0.61 of the height.
        let lines = self.read_union(0.10, 0.06, 0.80, 0.95)?;
        let (p60, p120, p110, p80) = (self.px(60.0)?, self.px(120.0)?, self.px(110.0)?, self.px(80.0)?);
        let mut best: Option<(i64, Line)> = None;
        for head in lines.iter().filter(|ln| similar(ln.text.trim(), "Purchase Land") >= 0.85) {
            // The price can come as two lines ("249.76K /" and "/ 400,000"): the first that parses.
            let price = lines
                .iter()
                .filter(|ln| {
                    0 < ln.cy() - head.cy() && ln.cy() - head.cy() < p60 && (ln.cx() - head.cx()).abs() < p120 && ln.text.contains('/')
                })
                .find_map(|ln| parse_amount(ln.text.rsplit('/').next().unwrap_or("").trim()).filter(|p| *p != 0));
            let button = lines.iter().find(|ln| {
                similar(ln.text.trim(), "Purchase") >= 0.9
                    && 0 < ln.cy() - head.cy()
                    && ln.cy() - head.cy() < p110
                    && (ln.cx() - head.cx()).abs() < p80
            });
            if let (Some(price), Some(button)) = (price, button)
                && best.as_ref().is_none_or(|(p, _)| price < *p)
            {
                best = Some((price, button.clone()));
            }
        }
        Ok(best)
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
        let (p90, p170, p50, p150, p40, p215, p430, p45, p1, p300) = (
            self.px(90.0)?,
            self.px(170.0)?,
            self.px(50.0)?,
            self.px(150.0)?,
            self.px(40.0)?,
            self.px(215.0)?,
            self.px(430.0)?,
            self.px(45.0)?,
            self.px(1.0)?.max(1) as f64,
            self.px(300.0)?,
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
            let name = below.iter().find(|ln| !ln.text.starts_with("Animals")).map_or(String::new(), |ln| fix_roman(ln.text.trim()));
            // The button under this land's own header: one above it belongs to the land over it.
            let vm = manage
                .iter()
                .filter(|m| (m.cx() + p50 - land.cx()).abs() < p150 && 0 < m.cy() - land.cy() && m.cy() - land.cy() < p300)
                .min_by_key(|m| (m.cy() - land.cy()).abs());
            let mut stats: BTreeMap<String, i64> = BTreeMap::new();
            if let Some(vm) = vm {
                let (y, x0) = (vm.cy() + p40, land.cx() - p215);
                // Each number on its own first: read as one line the icons become digits ("100%" after the meat gave
                // "food 0%" for days) and a lost number let the next one take its place (health 98 for maintenance 76).
                for (key, centre) in RANCH_CENTRES {
                    let x = land.cx() + self.px((centre - 45) as f64)?;
                    let reads = self.white_text_reads(&img, x, y, p90, p45)?;
                    if let Some(v) = voted_percent(&reads) {
                        stats.insert(key.to_string(), v);
                    }
                }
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
        // v0.11.8 calls the button "Repair All Possible" (it repairs what the materials allow); the old "Repair all"
        // was never matched again and the fences went unrepaired with the Ranching badge lit.
        let repair = find(&lines, "Repair All Possible", 0.8).or_else(|| find(&lines, "Repair all", 0.8)).cloned();
        if let Some(repair) = repair {
            // The click says nothing about the repair: the caller compares the bars (`lowest_maintenance`).
            self.click(&repair, "ranching: repair all", 0.8, true)?;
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
    fn the_worst_fence_decides() {
        let land = |name: &str, pct: i64| RanchLand {
            land: name.into(),
            name: String::new(),
            animals: None,
            stats: [("maintenance".to_string(), pct), ("food".to_string(), 1)].into(),
        };
        assert_eq!(lowest_maintenance(&[land("Land 1", 100), land("Land 2", 95)]), Some(("Land 2".into(), 95)));
        assert_eq!(lowest_maintenance(&[]), None);
    }

    /// Reads of the frame of 2026-12-23 where the pigs stood at "food 0%" and the pasture at 98 instead of 76.
    #[test]
    fn the_reads_of_one_bar_vote() {
        let vote = |r: &[&str]| voted_percent(&r.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(vote(&["'3-D •l OCIC:6", "000/0", "100%", "100%", "100%"]), Some(100));
        assert_eq!(vote(&["•47606", "X 76%"]), Some(76));
        assert_eq!(vote(&["000/0"]), None);
        assert_eq!(vote(&["99%", "98%"]), Some(99));
        assert_eq!(vote(&["0%", "0%"]), Some(0));
    }

    #[test]
    fn numbers_go_to_the_bar_by_position() {
        assert_eq!(ranch_slot(-130.0), "happiness");
        assert_eq!(ranch_slot(-35.0), "food");
        assert_eq!(ranch_slot(50.0), "maintenance");
        assert_eq!(ranch_slot(122.0), "health");
    }

    fn ranching_game() -> Game<melvor_window::ImageSource> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/ranching_overview.png");
        Game::new(melvor_window::ImageSource::open(&path).unwrap()).unwrap()
    }

    /// Live frame of 2026-12-06: Land 4 (second row, bars lower on the page) used to get Land 1's numbers.
    #[test]
    fn overview_lands_read_their_own_bars() {
        let lands = ranching_game().ranch_lands().unwrap();
        let by = |n: &str| lands.iter().find(|l| l.land == n).unwrap_or_else(|| panic!("{n} missing: {lands:?}"));
        let stats = |l: &RanchLand| ["happiness", "food", "maintenance", "health"].map(|k| l.stats.get(k).copied());
        assert_eq!(by("Land 1").name, "Pig Pen II");
        assert_eq!(stats(by("Land 1")), [Some(103), Some(100), Some(99), Some(108)]);
        assert_eq!(stats(by("Land 2")), [Some(98), Some(100), Some(99), Some(94)]);
        assert_eq!(stats(by("Land 3")), [Some(100); 4]);
        assert_eq!(by("Land 4").name, "Bee Box I");
        assert_eq!(stats(by("Land 4")), [Some(100); 4]);
    }

    /// The cheapest land for sale is 400,000; its Purchase button sits at 0.61 of the height.
    #[test]
    fn cheapest_land_for_sale() {
        let (price, button) = ranching_game().ranch_land().unwrap().expect("a land for sale");
        assert_eq!(price, 400_000);
        assert!(button.text.contains("Purchase"));
    }

    /// The maintenance timers of the right-hand panel ("19m 41s") are not farm timers.
    #[test]
    fn ranching_timers_are_not_farm_timers() {
        let mut g = ranching_game();
        g.note_timers("Allotments").unwrap();
        assert_eq!(g.farm.next_ready, None);
    }

    #[test]
    fn roman_tiers_survive_ocr() {
        assert_eq!(fix_roman("Pig Pen 11"), "Pig Pen II");
        assert_eq!(fix_roman("Bee Box l"), "Bee Box I");
        assert_eq!(fix_roman("Cows & Sheep Pasture VI"), "Cows & Sheep Pasture VI");
        assert_eq!(fix_roman("Chicken Coop V"), "Chicken Coop V");
        assert_eq!(fix_roman("Pen"), "Pen");
    }

    #[test]
    fn percent_sign_read_as_zero_slash_zero() {
        assert_eq!(norm_percent("980/0"), "98%");
        assert_eq!(norm_percent("X 99%"), "X 99%");
        assert_eq!(norm_percent("1000/0"), "100%");
    }

    #[test]
    fn old_stats_bar() {
        let stats = parse_ranch_stats("Happiness: 80% Hunger 5 % Comfort 100% junk 7%");
        assert_eq!(stats, BTreeMap::from([("happiness".into(), 80), ("hunger".into(), 5), ("comfort".into(), 100)]));
    }
}
