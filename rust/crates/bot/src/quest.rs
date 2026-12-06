//! Following the quest in progress (`check_quest` in `bot/main.py`): note its step in the journal,
//! press Give once enough items are there, and otherwise make the item (and what goes into it) on the
//! recipe pages. Quest fights ("Slay 0 / 3 ... using Ranged Combat Style") wait for the Combat port.

use std::sync::LazyLock;

use anyhow::Result;
use melvor_window::{FrameSource, InputTarget};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tracing::info;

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
        if q.need.is_some() && !(same_step && old.item.is_some()) {
            if let Some(again) = self.g.read_quest(true)? {
                q = again;
            }
        }
        if q.claimed || q.started {
            let what = if q.claimed { "complete: rewards claimed" } else { "started" };
            self.event("game", &format!("Quest {} {what}", q.quest));
            self.rs.quest = Some(QuestMemory { quest: q.quest.clone(), step: q.step.clone(), ..Default::default() });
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
        self.save_state();
        if FIGHT.is_match(&q.text) {
            info!("quests: {} wants a fight ({}): not ported to Rust yet", q.quest, q.text);
            return Ok(());
        }
        let (Some(have), Some(need)) = (q.have, q.need) else { return Ok(()) }; // a step without items: the user's part
        if q.enough.unwrap_or(have >= need) {
            // the colour of "have" decides
            if self.g.give_quest_items(&q)? {
                self.event("game", &format!("Quest {}: gave {need} {}", q.quest, q.item.as_deref().unwrap_or("items")));
                self.quest_at = 0.0; // the next step on the next round
            }
            return Ok(());
        }
        let Some(item) = q.item.clone() else {
            info!("quests: {} needs {} more of an item whose name is not known yet (the real mouse reads it)", q.quest, need - have);
            return Ok(());
        };
        let made = self.make_item(&item, need - have, 0, &format!("for the quest {}", q.quest))?;
        info!("quests: {} {item} for {}", if made { "made" } else { "could not make" }, q.quest);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fight_steps() {
        let m = FIGHT.captures("Slay 0 / 3 Archery Target using Ranged Combat Style").unwrap();
        assert_eq!((&m[3], &m[4]), ("Archery Target", "Ranged"));
        assert!(!FIGHT.is_match("Gather 24 Stone Arrows"));
    }
}
