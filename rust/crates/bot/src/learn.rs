//! Learning new items (`learn_items` in `bot/main.py`). Python spots a new item in the item notice ("+1 X"
//! over "1 in Bank"); here the save's bank decides: an item id that no earlier save held is new (a used-up
//! item keeps a placeholder, so it stays known). The first save read only notes what is there. In the errand
//! round each new item's bank panel is read (`Game::item_info`): its kind (container, compost, bait, gear,
//! food, seed) and description go into `item_catalog` and the journal, and the routines that use that kind
//! pick it up (learned containers are opened with the nests).

use std::collections::BTreeSet;

use anyhow::Result;
use melvor_game::same_item;
use melvor_window::{FrameSource, InputTarget};
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::{Bot, now};

/// What the bot learned about an item from its bank panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogItem {
    pub kind: String,
    pub text: String,
    pub t: f64,
}

/// What the journal says the bot will do with an item of this kind.
pub(crate) fn kind_use(kind: &str) -> &'static str {
    match kind {
        "compost" => "the farm uses it as compost before planting",
        "bait" => "fishing uses it when it is the biggest bait stack",
        "food" => "it counts as food from the next food check",
        "gear" => "the next gear check looks at it",
        "seed" => "the crop choice can plant it",
        "container" => "it is opened with the nests from now on",
        _ => "nothing uses it yet",
    }
}

/// Ids in `bank` that are not in `seen`, in bank order; `seen` gets them all. An empty `seen` is the first
/// look: everything is noted and nothing counts as new.
pub(crate) fn new_items(seen: &mut BTreeSet<String>, bank: &[String]) -> Vec<String> {
    let first = seen.is_empty();
    let mut out = Vec::new();
    for id in bank {
        if seen.insert(id.clone()) && !first && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

impl<S: FrameSource + InputTarget> Bot<S> {
    pub(crate) fn known_item(&self, name: &str) -> bool {
        self.rs.item_catalog.keys().any(|k| same_item(k, name, 0.9))
    }

    /// After a save read: queue the items no earlier save held.
    pub(crate) fn note_new_items(&mut self) {
        let Some(save) = self.save.as_ref() else { return };
        let Ok(bank) = save.bank() else { return };
        let ids: Vec<String> = bank.into_iter().map(|s| s.item).collect();
        let before = self.rs.items_seen.len();
        let fresh = new_items(&mut self.rs.items_seen, &ids);
        let changed = self.rs.items_seen.len() != before;
        for id in fresh {
            let name = melvor_save::display_name(&id);
            if !self.known_item(&name) && !self.rs.learn_queue.contains(&name) {
                info!("new item: {name}");
                self.rs.learn_queue.push(name);
            }
        }
        if changed {
            self.save_state();
        }
    }

    /// Learned containers, opened with `open_items.names`.
    pub(crate) fn learned_containers(&self) -> Vec<String> {
        self.rs.item_catalog.iter().filter(|(_, v)| v.kind == "container").map(|(k, _)| k.clone()).collect()
    }

    /// Look up queued items in the bank, at most `learn.per_round` (3) per errand round (about 12 s each).
    /// True when the bank was visited.
    pub(crate) fn learn_items(&mut self) -> Result<bool> {
        let mut left = self.sub_num("learn", "per_round", 3.0) as usize;
        let mut visited = false;
        while left > 0 && !self.rs.learn_queue.is_empty() {
            let name = self.rs.learn_queue.remove(0);
            self.save_state();
            if self.known_item(&name) {
                continue;
            }
            left -= 1;
            visited = true;
            info!("learn: looking up the new item {name}");
            let Some(found) = self.g.item_info(&name)? else {
                info!("new item {name}: not found in the bank");
                continue;
            };
            if self.known_item(&found.name) {
                continue; // the notice name was cut, and the full name is known
            }
            let text = if found.text.is_empty() { "no description read" } else { found.text.as_str() };
            self.event("learn", &format!("New item {} ({}): {text} - {}", found.name, found.kind, kind_use(&found.kind)));
            match found.kind.as_str() {
                "food" => self.thief.food_read_at = 0.0,
                "gear" => self.gear.gear_at = 0.0,
                _ => {}
            }
            self.rs.item_catalog.insert(found.name, CatalogItem { kind: found.kind, text: found.text, t: now() });
            self.save_state();
        }
        Ok(visited)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_look_learns_nothing() {
        let mut seen = BTreeSet::new();
        let bank = vec!["melvorD:Oak_Logs".to_string(), "melvorD:Bird_Nest".to_string()];
        assert!(new_items(&mut seen, &bank).is_empty());
        assert_eq!(seen.len(), 2);
        let later = vec!["melvorD:Oak_Logs".to_string(), "melvorD:Eagle_Nest".to_string()];
        assert_eq!(new_items(&mut seen, &later), vec!["melvorD:Eagle_Nest".to_string()]);
        assert!(new_items(&mut seen, &later).is_empty());
    }

    #[test]
    fn uses_per_kind() {
        assert_eq!(kind_use("container"), "it is opened with the nests from now on");
        assert_eq!(kind_use("other"), "nothing uses it yet");
    }
}
