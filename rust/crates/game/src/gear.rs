//! Making and upgrading one piece of gear, ported from `bot/game.py`: `smith_one` and `upgrade_item`. The
//! armour check (`bot` crate, `armour.rs`) builds on these and on the bank's `gear_panel` / `equip_gear`.

use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use melvor_ocr::Line;
use melvor_window::{FrameSource, InputTarget};
use tracing::{info, warn};

use crate::bank::BANK_PANEL_X;
use crate::shop::is_action_button;
use crate::text::{find, similar};
use crate::Game;

/// Does the bank panel's Upgrade Item block show `target` ("1 x Mithril Boots (u)")?
pub fn shows_upgrade(lines: &[Line], target: &str) -> bool {
    let first = target.split_whitespace().next().unwrap_or("");
    lines.iter().any(|ln| {
        (ln.text.contains("Fireflies") || (!first.is_empty() && ln.text.contains(first)))
            && ln.text.split_once("x ").is_some_and(|(_, rest)| same_variant(rest, target))
    })
}

/// The same item, bracketed part included: "Fireflies in a Jar (Firemaking)" scores over 0.9 against
/// "... (Farming)", and the Farming jar was "upgraded" into a Firemaking one (2026-12-19). A bracket cut off
/// by the panel ("(Ranchin") still counts.
fn same_variant(text: &str, target: &str) -> bool {
    let bracket = |s: &str| s.split_once('(').map(|(_, b)| b.trim_end_matches(')').trim().to_string());
    if similar(text, target) < 0.9 {
        return false;
    }
    match (bracket(text), bracket(target)) {
        (Some(a), Some(b)) => {
            let n = a.chars().count().min(b.chars().count()).max(1);
            let cut = |s: &str| s.chars().take(n).collect::<String>();
            a.eq_ignore_ascii_case(&b) || (n >= 3 && similar(&cut(&a), &cut(&b)) >= 0.85)
        }
        (None, None) => true,
        _ => false,
    }
}

impl<S: FrameSource + InputTarget> Game<S> {
    /// Smithing: make exactly one `recipe_name` from `category`, then stop.
    ///
    /// Create keeps going until the bars run out, so Stop is pressed as soon as the first one is done (the
    /// recipe takes a few seconds). An unseen Stop once smithed Steel Boots from every Steel Bar for an hour
    /// (UI scale had changed to 0.81): look wide and check the status bar until Smithing has stopped.
    pub fn smith_one(&mut self, category: &str, recipe_name: &str) -> Result<bool> {
        self.recipes.anvil_want = false; // gear to wear: never destroyed on the anvil
        if !self.open_skill("Smithing")? {
            return Ok(false);
        }
        let Some(r) = self.category_recipes("Smithing", category)?.into_iter().find(|r| similar(&r.name, recipe_name) >= 0.9) else {
            info!("smithing: no recipe {recipe_name} in {category}");
            return Ok(false);
        };
        if r.raw < r.need {
            info!("smithing: {} needs {} bars, {} there", r.name, r.need, r.raw);
            return Ok(false);
        }
        if !self.create_recipe("Smithing", &r)? || self.dry_run {
            return Ok(self.dry_run);
        }
        sleep(Duration::from_secs(4));
        for _ in 0..3 {
            if let Some(stop) = find(&self.read_union(0.60, 0.25, 1.0, 0.99)?, "Stop", 0.85).cloned() {
                self.click(&stop, &format!("stop smithing after one {}", r.name), 0.4, true)?;
            }
            if self.status()?.skill.as_deref() != Some("Smithing") {
                info!("smithing: made {}", r.name);
                return Ok(true);
            }
            sleep(Duration::from_secs(1));
        }
        warn!("smithing: could not stop {} - it keeps using bars", r.name);
        Ok(true)
    }

    /// Bank: upgrade one `base` into `target` ("Mithril Boots" -> "Mithril Boots (u)"). The panel's
    /// "Upgrade Item" block shows one variant; "Select Upgrade (n)" lists them all.
    pub fn upgrade_item(&mut self, base: &str, target: &str) -> Result<bool> {
        if !self.open_bank()? {
            return Ok(false);
        }
        let done = self.upgrade_selected(base, target);
        self.clear_bank_search()?;
        done
    }

    fn upgrade_selected(&mut self, base: &str, target: &str) -> Result<bool> {
        if self.bank_select(base)?.is_none() {
            return Ok(false);
        }
        let mut lines = self.read_union(BANK_PANEL_X, 0.06, 1.0, 0.90)?;
        if !shows_upgrade(&lines, target) {
            if !lines.iter().any(|ln| ln.text.trim() == "Select") {
                let Some(pick) = find(&lines, "Select Upgrade", 0.7).cloned() else {
                    info!("bank: {base} has no upgrades");
                    return Ok(false);
                };
                self.click(&pick, "list the upgrades", 0.8, false)?;
                lines = self.read_union(BANK_PANEL_X, 0.06, 1.0, 0.90)?;
            }
            let (low, dy) = (self.px(250.0)?, self.px(17.0)?);
            let row = lines.iter().find(|ln| same_variant(ln.text.trim(), target) && ln.cy() > low);
            let btn = row.and_then(|row| {
                lines.iter().filter(|ln| ln.text.trim() == "Select").min_by_key(|b| (b.cy() - row.cy() - dy).abs())
            });
            let Some(btn) = btn.cloned() else {
                info!("bank: upgrade {target} not listed");
                return Ok(false);
            };
            self.click(&btn, &format!("choose {target}"), 0.8, false)?;
            lines = self.read_union(BANK_PANEL_X, 0.06, 1.0, 0.90)?;
            if !shows_upgrade(&lines, target) {
                info!("bank: could not choose {target}");
                return Ok(false);
            }
        }
        let Some(hold) = lines.iter().find(|ln| is_action_button(&ln.text, "Upgrade")).cloned() else { return Ok(false) };
        self.hold(&hold, &format!("upgrade {base} into {target}"), 2.5, true)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(text: &str) -> Line {
        Line { text: text.into(), x: 0, y: 0, w: 10, h: 10 }
    }

    #[test]
    fn upgrade_block_names_the_target() {
        assert!(shows_upgrade(&[l("1 x Mithril Boots (u)")], "Mithril Boots (u)"));
        assert!(!shows_upgrade(&[l("1 x Mithril Gloves (u)")], "Mithril Boots (u)"));
        assert!(!shows_upgrade(&[l("Mithril Boots (u)")], "Mithril Boots (u)"));
        assert!(shows_upgrade(&[l("1 x Fireflies in a Jar (Ranching)")], "Fireflies in a Jar (Ranching)"));
        assert!(!shows_upgrade(&[l("1 x Fireflies in a Jar (Firemaking)")], "Fireflies in a Jar (Farming)"));
        assert!(same_variant("Fireflies in aJar (Ranchin", "Fireflies in a Jar (Ranching)"));
        assert!(!same_variant("Fireflies in a Jar (Firemaking)", "Fireflies in a Jar (Farming)"));
    }
}
