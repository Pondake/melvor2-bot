//! Following the quest in progress (`check_quest` in `bot/main.py`): note its step in the journal,
//! press Give once enough items are there, and otherwise make the item (and what goes into it) on the
//! recipe pages. A quest fight ("Slay 0 / 3 Archery Target using Ranged Combat Style") switches to
//! that loadout, fights in the popup's Quests tab for `quests.fight_minutes` and puts the loadout back.

use std::sync::LazyLock;

use anyhow::Result;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use melvor_game::similar;
use tracing::{info, warn};

use crate::{Bot, now};

/// The quest step seen last, kept in the state file: the item's name needs a real-mouse hover, so it
/// is read once per step and remembered.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestMemory {
    pub quest: String,
    pub step: Option<String>,
    pub item: Option<String>,
    pub have: Option<i64>,
    pub need: Option<i64>,
}

static SLAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^Slay\s+(?:([\dOo]+)\s*/\s*)?([\dOo]+)\s+(.+?)(?:\s+(?:in|with|using)\s+.*)?$").unwrap()
});

/// A quest step's text as a short task for the user: "Slay 0 / 1 Tainted Treant in Combat" -> "slay 1 Tainted
/// Treant"; any other step keeps its own words (cut to 90 characters).
pub fn quest_task(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(m) = SLAY.captures(&text) {
        let num = |s: &str| s.replace(['O', 'o'], "0").parse::<i64>().unwrap_or(0);
        let left = num(&m[2]) - m.get(1).map_or(0, |d| num(d.as_str()));
        return format!("slay {} {}", left.max(1), m[3].trim());
    }
    if text.is_empty() {
        return "open Quests in the game: this step needs you".into();
    }
    let mut chars = text.chars();
    let first: String = chars.next().into_iter().flat_map(char::to_lowercase).collect();
    let rest: String = chars.clone().take(89).collect();
    let more = if chars.count() > 89 { "…" } else { "" };
    format!("{first}{rest}{more}")
}

static FIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Slay\s+([\dOo]+)\s*/\s*([\dOo]+)\s+(.+?)\s+using\s+(\w+)\s+Combat").unwrap());

impl<S: FrameSource + InputTarget> Bot<S> {
    /// The quest part of the errand round: every `quests.every_minutes` (20), never during Thieving or
    /// Combat. True when the Quests page was visited.
    pub(crate) fn quest_errand(&mut self) -> Result<bool> {
        let skill = self.current().skill.clone();
        let fighting = self.status.as_ref().is_some_and(|s| matches!(s.skill.as_deref(), Some("Combat" | "Thieving")));
        if matches!(skill.as_str(), "Thieving" | "Combat") || fighting || !self.sub_flag("quests", "enabled", true) {
            return Ok(false);
        }
        let t = now();
        if t - self.quest_at < self.sub_num("quests", "every_minutes", 20.0) * 60.0 {
            return Ok(false);
        }
        self.quest_at = t;
        self.check_quest()?;
        self.g.open_skill(&skill)?; // back to the activity's own page
        Ok(true)
    }

    pub(crate) fn check_quest(&mut self) -> Result<()> {
        // The count is read without the mouse; the name needs a real-mouse hover, done once per step.
        let Some(mut q) = self.g.read_quest(false)? else { return Ok(()) };
        let old = self.rs.quest.clone().unwrap_or_default();
        let same_step = old.quest == q.quest && old.step == q.step;
        if q.need.is_some()
            && !(same_step && old.item.is_some())
            && let Some(again) = self.g.read_quest(true)?
        {
            q = again;
        }
        if q.claimed || q.started {
            let what = if q.claimed { "complete: rewards claimed" } else { "started" };
            self.event("game", &format!("Quest {} {what}", q.quest));
            self.rs.quest = Some(QuestMemory { quest: q.quest.clone(), step: q.step.clone(), ..Default::default() });
            self.set_user_action(None);
            self.save_state();
            self.quest_at = 0.0; // the next step (or quest) on the next round
            return Ok(());
        }
        let same_step = old.quest == q.quest && old.step == q.step;
        if q.item.is_none() && same_step {
            q.item = old.item.clone(); // keep the name read before
        }
        if !same_step || (q.item.is_some() && q.item != old.item) {
            let need = match (q.have, q.need) {
                (Some(have), Some(need)) => format!(": {have}/{need} {}", q.item.as_deref().unwrap_or("items")),
                _ => String::new(),
            };
            let text = if q.text.is_empty() { String::new() } else { format!(" ({})", q.text) };
            let step = q.step.clone().unwrap_or("?".into());
            self.event("game", &format!("Quest {}, step {step}{need}{text}", q.quest));
        }
        self.rs.quest = Some(QuestMemory { quest: q.quest.clone(), step: q.step.clone(), item: q.item.clone(), have: q.have, need: q.need });
        if !same_step {
            self.set_user_action(None); // a new step: whatever the old one asked of the user is over
        }
        self.save_state();
        let label = format!("Quest {} {}", q.quest, q.step.as_deref().unwrap_or("?"));
        if let Some(m) = FIGHT.captures(&q.text) {
            // A fight with a named style is the bot's part.
            self.set_user_action(None);
            let (monster, style) = (m[3].trim().to_string(), capitalize(&m[4]));
            return self.quest_fight(&q.quest, &monster, &style);
        }
        let (Some(have), Some(need)) = (q.have, q.need) else {
            // A step without items (talk, reach a level) or a fight without a style ("in Combat"): the user's part.
            self.set_user_action(Some(format!("{label}: {}", quest_task(&q.text))));
            return Ok(());
        };
        if q.enough.unwrap_or(have >= need) {
            // the colour of "have" decides
            if self.g.give_quest_items(&q)? {
                self.event("game", &format!("Quest {}: gave {need} {}", q.quest, q.item.as_deref().unwrap_or("items")));
                self.set_user_action(None);
                self.quest_at = 0.0; // the next step on the next round
            }
            return Ok(());
        }
        let short = need - have;
        let Some(item) = q.item.clone() else {
            info!("quests: {} needs {short} more of an item whose name is not known yet (the real mouse reads it)", q.quest);
            self.set_user_action(Some(format!("{label}: give {short} more of an item the bot cannot name yet")));
            return Ok(());
        };
        let made = self.make_item(&item, short, 0, &format!("for the quest {}", q.quest))?;
        info!("quests: {} {item} for {}", if made { "made" } else { "could not make" }, q.quest);
        self.set_user_action((!made).then(|| format!("{label}: get {short} more {item} (the bot cannot make it)")));
        Ok(())
    }

    /// A quest step the bot leaves to the user, shown in the window until the step changes or the bot handles
    /// it. Noted in the journal once: a re-read with a slightly different OCR text is the same.
    pub(crate) fn set_user_action(&mut self, text: Option<String>) {
        let old = self.rs.user_action.clone();
        if text == old {
            return;
        }
        if let Some(t) = &text
            && old.as_deref().is_none_or(|o| similar(o, t) < 0.9)
        {
            self.event("warn", &format!("Action for you: {t}"));
        }
        self.rs.user_action = text;
        self.save_state();
    }

    /// A step like "Slay 0 / 3 Archery Target using Ranged Combat Style": switch to that loadout, fight the
    /// monster in the popup's Quests tab (an area per quest), tend the fight for `quests.fight_minutes` (4),
    /// run, and put the loadout back. The quest is read again on the next round.
    pub(crate) fn quest_fight(&mut self, quest: &str, monster: &str, style: &str) -> Result<()> {
        if !self.g.open_combat()? {
            return Ok(());
        }
        let before = self.g.loadout()?;
        if !self.g.set_loadout(style)? {
            self.event("warn", &format!("Quest {quest}: no {style} loadout to fight {monster} with"));
            return Ok(());
        }
        if similar(style, "Ranged") >= 0.9 {
            let _ = self.ensure_ammo(true)?;
            self.g.open_combat()?;
        }
        let fought = self.quest_fight_run(quest, monster, style);
        // The loadout goes back also when the fight failed half way.
        if let Some(before) = before.filter(|b| similar(b, style) < 0.9)
            && self.g.open_combat()?
            && !self.g.set_loadout(&before)?
        {
            warn!("quests: could not put the {before} loadout back");
        }
        self.quest_at = 0.0; // look at the quest again on the next round
        fought
    }

    fn quest_fight_run(&mut self, quest: &str, monster: &str, style: &str) -> Result<()> {
        if !self.g.start_fight(quest, monster, "Quests")? {
            info!("quests: {monster} not found under Quests");
            return Ok(());
        }
        self.event("game", &format!("Quest {quest}: fighting {monster} with the {style} loadout"));
        // No food budget of an earlier fight: quest monsters are weak, and the backup eating covers them.
        self.combat.fight = None;
        let end = now() + self.sub_num("quests", "fight_minutes", 4.0) * 60.0;
        while now() < end {
            if self.ctl.wait(1.0) {
                break;
            }
            if self.tend_fight()? {
                return Ok(()); // the fight was left already
            }
        }
        self.run_from_fight()
    }
}

/// "RANGED" or "ranged" -> "Ranged", as the loadout is named.
fn capitalize(word: &str) -> String {
    let low = word.to_lowercase();
    let mut chars = low.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fight_steps() {
        let m = FIGHT.captures("Slay 0 / 3 Archery Target using Ranged Combat Style").unwrap();
        assert_eq!((&m[3], &m[4]), ("Archery Target", "Ranged"));
        assert!(!FIGHT.is_match("Gather 24 Stone Arrows"));
        assert_eq!(capitalize("RANGED"), "Ranged");
    }

    #[test]
    fn quest_tasks_for_the_user() {
        assert_eq!(quest_task("Slay 0 / 1 Tainted Treant in Combat"), "slay 1 Tainted Treant");
        assert_eq!(quest_task("Slay O / 3  Archery Target"), "slay 3 Archery Target");
        assert_eq!(quest_task("Talk to the Guard"), "talk to the Guard");
        assert_eq!(quest_task(""), "open Quests in the game: this step needs you");
        assert!(quest_task(&"x".repeat(120)).ends_with('…'));
    }
}
