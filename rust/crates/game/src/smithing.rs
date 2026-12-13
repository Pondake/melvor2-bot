//! Smithing's Smelting tab and the recipe panel details, ported from `bot/game.py`: `read_smelting`,
//! `creating_stop`, `smelt`, `recipe_io`, `recipe_requirement`, `find_recipe_card`.

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use tracing::{debug, warn};

use crate::nav::PAGE_SETTLE;
use crate::recipe::Recipe;
use crate::small::parse_amount;
use crate::text::{find, norm, same_item, similar};
use crate::Game;

static ENDS_IN_BAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bbar$").unwrap());
static SECONDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+[.,]\d+)\s*s\b").unwrap());
static INPUT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z' ]{2,}$").unwrap());
static LEADING_AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d[\d,.]*\s*[KkM]?)").unwrap());
static WEAR_LEVEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(Defence|Attack|Strength|Ranged|Magic) Level\s*([\dIlO]+)").unwrap());

/// What the selected recipe takes and gives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecipeIo {
    /// Input item -> (pieces per make, pieces in the bank).
    pub inputs: BTreeMap<String, (i64, i64)>,
    /// Pieces one make gives.
    pub output: i64,
    /// Seconds per make, when read.
    pub seconds: Option<f64>,
}

/// "4,344 e": the coin icon after a number reads as a letter.
fn leading_amount(text: &str) -> Option<i64> {
    LEADING_AMOUNT.captures(text).and_then(|m| parse_amount(&m[1]))
}

fn pause(seconds: f64) {
    sleep(Duration::from_secs_f64(seconds));
}

impl<S: FrameSource> Game<S> {
    /// Selected recipe panel: inputs with qty and have, the output per make and the seconds per make.
    /// A lone "0" in "You Have" is never read by OCR: a row with only its Qty counts as none in the bank.
    pub fn recipe_io(&mut self) -> Result<RecipeIo> {
        let lines = self.read_union(0.545, 0.08, 0.80, 0.55)?;
        let mut tables: Vec<&Line> = lines.iter().filter(|l| similar(l.text.trim(), "Qty") >= 0.9).collect();
        tables.sort_by_key(|l| l.cy());
        let p20 = self.px(20.0)?;
        let p12 = self.px(12.0)?;
        let first_table = tables.first().map(|t| t.cy());
        let out_head = lines
            .iter()
            .find(|l| similar(l.text.trim(), "Output") >= 0.9 && first_table.is_some_and(|t| l.cy() > t + p20))
            .map(|l| l.cy());
        let mut result = RecipeIo { output: 1, ..Default::default() };
        result.seconds = lines.iter().find_map(|l| SECONDS.captures(&l.text)).and_then(|m| m[1].replace(',', ".").parse().ok());
        let Some(table_cy) = first_table else { return Ok(result) };
        for ln in &lines {
            let name = ln.text.trim();
            if !INPUT_NAME.is_match(name) || ln.cy() <= table_cy || ["Input", "Qty", "You Have", "Output"].contains(&name) {
                continue;
            }
            let mut nums: Vec<&Line> = lines
                .iter()
                .filter(|o| (o.cy() - ln.cy()).abs() < p12 && o.x > ln.x + ln.w && leading_amount(&o.text).is_some())
                .collect();
            nums.sort_by_key(|o| o.x);
            let Some(first) = nums.first() else { continue };
            let qty = leading_amount(&first.text);
            let have = nums.get(1).and_then(|n| leading_amount(&n.text)).unwrap_or(0);
            if out_head.is_some_and(|h| ln.cy() > h) {
                result.output = qty.unwrap_or(1).max(1);
            } else {
                result.inputs.insert(name.to_string(), (qty.unwrap_or(1).max(1), have));
            }
        }
        Ok(result)
    }

    /// Selected recipe panel: the level its item needs to wear ("Requirements: Defence Level 20").
    pub fn recipe_requirement(&mut self) -> Result<Option<(String, u32)>> {
        for ln in self.read_union(0.545, 0.08, 0.80, 0.55)? {
            if let Some(m) = WEAR_LEVEL.captures(&ln.text) {
                let digits = m[2].replace(['I', 'l'], "1").replace('O', "0");
                if let Ok(n) = digits.parse() {
                    return Ok(Some((m[1].to_string(), n)));
                }
            }
        }
        Ok(None)
    }

    /// Does the open recipe page show the "Creating" panel's "Stop" button (an action runs)? Seen on the
    /// page itself, so a misread status bar cannot hide a running smelt.
    pub fn creating_stop(&mut self) -> Result<bool> {
        Ok(self.read_union(0.55, 0.25, 0.97, 0.85)?.iter().any(|l| norm(&l.text) == "stop"))
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    fn scroll_list(&mut self, notches: i32, settle: f64) -> Result<()> {
        let (w, h) = self.win.size()?;
        self.win.scroll((w as f64 * 0.40).trunc(), (h as f64 * 0.60).trunc(), notches)?;
        self.park_mouse()?;
        pause(settle);
        Ok(())
    }

    /// Open Smithing > Smelting: {bar name: (have, need)} for the unlocked bars.
    pub fn read_smelting(&mut self) -> Result<BTreeMap<String, (i64, i64)>> {
        let mut out = BTreeMap::new();
        if !self.open_skill("Smithing")? {
            return Ok(out);
        }
        // The category column reaches 0.33 of the width at small UI scales (Smelting at 0.27 at 0.68).
        if let Some(cat) = find(&self.read_union(0.08, 0.08, 0.34, 0.95)?, "Smelting", 0.85).cloned() {
            self.click(&cat, "smelting category", PAGE_SETTLE, false)?;
        }
        // Two looks: the top, and scrolled down to the "Star Forge" section below the bars, which holds
        // Ironsteel Bar (3 Iron Ore + 1 Coal). Unread, the smithy never knew Ironsteel and made Iron Bars.
        for look in 0..2 {
            // From 0.13: the left bar column starts at 0.14 at UI scale 1.10.
            let lines = self.read_union(0.13, 0.15, 0.62, 0.95)?;
            for name in &lines {
                let text = name.text.trim();
                if !ENDS_IN_BAR.is_match(text) || out.contains_key(text) {
                    continue;
                }
                match self.count_below(&lines, name)? {
                    Some(count) => {
                        out.insert(text.to_string(), count);
                    }
                    None => debug!("smelting: no count for {text}"),
                }
            }
            self.scroll_list(if look == 0 { -15 } else { 20 }, 0.6)?;
        }
        Ok(out)
    }

    /// Select a bar recipe on the (already open) Smelting tab and press Create.
    pub fn smelt(&mut self, bar: &str) -> Result<bool> {
        // Only names ending in "Bar": from 0.13 the category column is in the read too, and "Ironsteel
        // Gear" was clicked for Ironsteel Bar (then Create on a gear recipe).
        fn bar_cards(lines: Vec<Line>) -> Vec<Line> {
            lines.into_iter().filter(|l| ENDS_IN_BAR.is_match(l.text.trim())).collect()
        }
        let (w, h) = self.win.size()?;
        self.win.scroll((w as f64 * 0.40).trunc(), (h as f64 * 0.60).trunc(), 12)?; // the tab keeps its scroll
        pause(0.5);
        let mut card = find(&bar_cards(self.read_union(0.13, 0.15, 0.57, 0.95)?), bar, 0.85).cloned();
        if card.is_none() {
            // Star Forge bars (Ironsteel) sit below the fold.
            self.scroll_list(-15, 0.6)?;
            card = find(&bar_cards(self.read_union(0.13, 0.15, 0.57, 0.95)?), bar, 0.85).cloned();
        }
        let Some(card) = card else {
            warn!("smelt: recipe {bar} not found");
            return Ok(false);
        };
        self.click(&card, &format!("select {bar}"), PAGE_SETTLE, false)?;
        if self.set_anvil(false)? == Some(false) {
            warn!("smelt: Sacrificial Anvil may be on - {bar} not smelted");
            return Ok(false);
        }
        // Create sits at 0.76 of the width at UI scale 1.10: a strip ending there read only "Cr".
        let Some(create) = find(&self.read(0.57, 0.70, 0.88, 0.98, 1.0)?, "Create", 0.8).cloned() else {
            warn!("smelt: Create button not found");
            return Ok(false);
        };
        self.click(&create, &format!("create {bar}"), PAGE_SETTLE, true)?;
        Ok(true)
    }

    /// Open a skill's category and select the card of `name`; None when it is not there.
    pub fn find_recipe_card(&mut self, skill: &str, category: &str, name: &str) -> Result<Option<Recipe>> {
        if !self.open_skill(skill)? {
            return Ok(None);
        }
        // The best match, and the last word must agree too: "Studded Leather Boots" scores 0.86 against "Studded
        // Leather Body", and the first match above the cut made Boots for the Body slot.
        let last = |s: &str| s.split_whitespace().last().unwrap_or("").to_lowercase();
        let Some(recipe) = self
            .category_recipes(skill, category)?
            .into_iter()
            .filter(|r| same_item(&r.name, name, 0.85) && similar(&last(&r.name), &last(name)) >= 0.75)
            .max_by(|a, b| similar(&a.name, name).total_cmp(&similar(&b.name, name)))
        else {
            return Ok(None);
        };
        let mut card = self.find_named_card(&recipe.name)?;
        if card.is_none() {
            self.scroll_list(-6, 0.5)?; // below the fold
            card = self.find_named_card(&recipe.name)?;
        }
        let Some(card) = card else { return Ok(None) };
        self.click(&card, &format!("select {}", recipe.name), PAGE_SETTLE, false)?;
        Ok(Some(recipe))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_before_an_icon_letter() {
        assert_eq!(leading_amount("4,344 e"), Some(4344));
        assert_eq!(leading_amount("1.2K"), Some(1200));
        assert_eq!(leading_amount("e 12"), None);
    }

    #[test]
    fn bar_names() {
        assert!(ENDS_IN_BAR.is_match("Ironsteel Bar"));
        assert!(!ENDS_IN_BAR.is_match("Ironsteel Gear"));
        assert!(!ENDS_IN_BAR.is_match("Crowbar"));
    }
}
