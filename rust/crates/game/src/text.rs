//! Fuzzy text matching, ported 1:1 from `bot/game.py` (`norm`, `similar`, `find`, ...).
//!
//! `similar` must give the same numbers as Python's `difflib.SequenceMatcher.ratio()`: every
//! threshold in the bot (0.8, 0.85, 0.9) was tuned on those numbers, and some pitfalls sit right
//! on them ("Start Fishing" / "Stop Fishing" is exactly 0.8).

use std::collections::HashMap;

use melvor_ocr::Line;

/// Lower case, "|" read as "l", only a-z 0-9 "/" and spaces, trimmed.
pub fn norm(text: &str) -> String {
    let lowered = text.to_lowercase().replace('|', "l");
    let kept: String = lowered
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '/' || *c == ' ')
        .collect();
    kept.trim().to_string()
}

/// `difflib.SequenceMatcher(None, norm(a), norm(b)).ratio()`.
pub fn similar(a: &str, b: &str) -> f64 {
    let a: Vec<char> = norm(a).chars().collect();
    let b: Vec<char> = norm(b).chars().collect();
    sequence_ratio(&a, &b)
}

/// Python's `SequenceMatcher.ratio()` with no junk function and the default autojunk.
pub fn sequence_ratio(a: &[char], b: &[char]) -> f64 {
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let matches: usize = SequenceMatcher::new(a, b).matching_blocks().iter().map(|m| m.2).sum();
    2.0 * matches as f64 / total as f64
}

struct SequenceMatcher<'a> {
    a: &'a [char],
    b: &'a [char],
    b2j: HashMap<char, Vec<usize>>,
}

impl<'a> SequenceMatcher<'a> {
    fn new(a: &'a [char], b: &'a [char]) -> Self {
        let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
        for (i, c) in b.iter().enumerate() {
            b2j.entry(*c).or_default().push(i);
        }
        // autojunk: in sequences of 200+ items, items that make up more than 1% are "popular".
        let mut popular = std::collections::HashSet::new();
        let n = b.len();
        if n >= 200 {
            let ntest = n / 100 + 1;
            for (c, idxs) in &b2j {
                if idxs.len() > ntest {
                    popular.insert(*c);
                }
            }
            for c in &popular {
                b2j.remove(c);
            }
        }
        Self { a, b, b2j }
    }

    /// `find_longest_match(alo, ahi, blo, bhi)`; there is no junk, only popular items.
    #[allow(clippy::needless_range_loop)] // kept index-based to mirror difflib line by line
    fn find_longest_match(&self, alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
        let (a, b) = (self.a, self.b);
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = self.b2j.get(&a[i]) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j.checked_sub(1).and_then(|p| j2len.get(&p)).copied().unwrap_or(0) + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        // difflib then extends the match over equal neighbours that are not "junk". Junk comes only
        // from an isjunk function (none here), never from the popular set, so every equal
        // neighbour counts, popular ones included.
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi && bestj + bestsize < bhi && a[besti + bestsize] == b[bestj + bestsize] {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    fn matching_blocks(&self) -> Vec<(usize, usize, usize)> {
        let (la, lb) = (self.a.len(), self.b.len());
        let mut queue = vec![(0, la, 0, lb)];
        let mut blocks = Vec::new();
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.find_longest_match(alo, ahi, blo, bhi);
            if k > 0 {
                blocks.push((i, j, k));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        blocks.sort();
        blocks
    }
}

/// Best line matching `text` (fuzzy, OCR tolerant), at least `min_ratio`.
pub fn find<'l>(lines: &'l [Line], text: &str, min_ratio: f64) -> Option<&'l Line> {
    find_where(lines, text, min_ratio, |_| true)
}

pub fn find_where<'l>(lines: &'l [Line], text: &str, min_ratio: f64, keep: impl Fn(&Line) -> bool) -> Option<&'l Line> {
    let (mut best, mut best_r) = (None, min_ratio);
    for line in lines {
        if !keep(line) {
            continue;
        }
        let r = similar(&line.text, text);
        if r >= best_r {
            best = Some(line);
            best_r = r;
        }
    }
    best
}

/// Like `find`, but the line must look more like `label` than like `rival`
/// ("Start Fishing" vs "Stop Fishing" scores exactly 0.8).
pub fn find_vs<'l>(lines: &'l [Line], label: &str, rival: &str, min_ratio: f64) -> Option<&'l Line> {
    find_where(lines, label, min_ratio, |ln| similar(&ln.text, label) > similar(&ln.text, rival))
}

/// Skills as the status bar and the sidebar name them.
/// Every line matching `text` at `min_ratio` or better.
pub fn find_all<'l>(lines: &'l [Line], text: &str, min_ratio: f64) -> Vec<&'l Line> {
    lines.iter().filter(|ln| similar(&ln.text, text) >= min_ratio).collect()
}

/// Fuzzy button match; short labels ("Cut") also match with a stray icon glyph in front.
pub fn is_button(text: &str, label: &str) -> bool {
    if similar(text, label) >= 0.8 {
        return true;
    }
    let (t, lab) = (norm(text), norm(label));
    lab.chars().count() <= 4
        && t.split_whitespace().last() == Some(lab.as_str())
        && t.chars().count() <= lab.chars().count() + 4
        && !t.contains("full")
}

/// Do two item names name the same item? A close match is not enough when the first word is the
/// tier: "Rune Platebody" and "Iron Platebody" score above 0.85.
pub fn same_item(a: &str, b: &str, cut: f64) -> bool {
    if similar(a, b) < cut {
        return false;
    }
    let (na, nb) = (norm(a), norm(b));
    let (wa, wb): (Vec<&str>, Vec<&str>) = (na.split_whitespace().collect(), nb.split_whitespace().collect());
    wa.len() < 2 || wb.len() < 2 || similar(wa[0], wb[0]) >= 0.75 && !other_word(wa[0], wb[0])
}

/// Short words more than one edit apart are two words, not a misread: "Death" and "Earth" score 0.8. So are a word and
/// its longer form: for the Runecrafting Potion the bot clicked the Crafting Potion and made 132 of those.
fn other_word(a: &str, b: &str) -> bool {
    if a.len().abs_diff(b.len()) >= 3 && (a.ends_with(b) || b.ends_with(a)) {
        return true;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().max(b.len()) > 6 {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut left = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = (row[j] + usize::from(x != y)).min(row[j + 1] + 1).min(left + 1);
            row[j] = left;
            left = cost;
        }
        row[b.len()] = left;
    }
    row[b.len()] > 1
}

/// Two full names that read alike but start with another word ("Death Rune", "Earth Rune"). An extra word (an icon
/// read as a letter) says nothing.
pub fn other_item(a: &str, b: &str) -> bool {
    let words = |s: &str| norm(s).split_whitespace().count();
    words(a) == words(b) && similar(a, b) >= 0.8 && !same_item(a, b, 0.8)
}

pub const SKILLS: &[&str] = &[
    "Combat", // what the status bar shows during a fight
    "Attack", "Strength", "Defence", "Hitpoints", "Ranged", "Magic", "Prayer", "Slayer", "Farming", "Ranching",
    "Woodcutting", "Firemaking", "Fishing", "Cooking", "Mining", "Smithing", "Fletching", "Crafting", "Runecrafting",
    "Hunting", "Beastcrafting", "Astrology", "Herblore", "Thieving", "Agility",
];

/// OCR can merge the status bar into one word: "SmithinglCIronBar" (skill, separator, icon,
/// detail). Split it into ["Smithing", "Iron", "Bar"]; None when the word is not such a merge.
pub fn split_merged_skill(word: &str) -> Option<Vec<String>> {
    let mut names: Vec<&str> = SKILLS.to_vec();
    names.sort_by_key(|n| std::cmp::Reverse(n.chars().count())); // stable, like Python's sort
    let chars: Vec<char> = word.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    for name in names {
        let pat: Vec<char> = name.to_lowercase().chars().collect();
        let Some(at) = lower.windows(pat.len()).position(|w| w == pat.as_slice()) else { continue };
        // The longest name in the word decides: "Runecrafting" on its own is no merge of "Crafting"
        // (Python split it into ["Crafting"], and a running Runecrafting read as Crafting).
        if chars.len() <= pat.len() + 1 {
            return None;
        }
        // The icon in front can stick to it too ("zSmithinglCIronBar", "10minutesvzSmithing").
        {
                let mut rest: Vec<char> = chars[at + pat.len()..].to_vec();
                // The "|" separator.
                let skip = rest.iter().take_while(|c| matches!(c, 'l' | 'I' | '|' | '!' | '1')).count();
                rest.drain(..skip);
                // The detail's icon read as a capital: "^[A-Z](?=[A-Z])".
                if rest.len() >= 2 && rest[0].is_ascii_uppercase() && rest[1].is_ascii_uppercase() {
                    rest.remove(0);
                }
                // "(?<=[a-z])(?=[A-Z])" -> a space.
                let mut spaced = String::new();
                for (i, c) in rest.iter().enumerate() {
                    if i > 0 && rest[i - 1].is_ascii_lowercase() && c.is_ascii_uppercase() {
                        spaced.push(' ');
                    }
                    spaced.push(*c);
                }
                let mut out = vec![name.to_string()];
                out.extend(spaced.split_whitespace().map(str::to_string));
                return Some(out);
            }
    }
    None
}

/// The skill whose item or target starts with another skill's name: "Crafting Potion" is made in Herblore, "Crafting Stall" is
/// robbed in Thieving. `next` is the word after the skill's name in the status bar.
pub fn owner_of(name: &str, next: &str) -> Option<&'static str> {
    let next = norm(next);
    if name != "Herblore" && next.starts_with("potion") {
        return Some("Herblore");
    }
    (name != "Thieving" && next.starts_with("stall")).then_some("Thieving")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-12
    }

    #[test]
    fn similar_matches_python_difflib() {
        // Values printed by Python's difflib on the same inputs.
        assert!(close(similar("Oak Tree", "Teak Tree"), 0.8235294117647058));
        assert!(close(similar("Start Fishing", "Stop Fishing"), 0.8));
        assert!(close(similar("Mloodcutting", "Woodcutting"), 0.8695652173913043));
        assert!(close(similar("Smithing", "ngl"), 0.36363636363636365));
        assert!(close(similar("Herblore", "Fishing"), 0.13333333333333333));
        let long_a = "abcabcabc".repeat(30);
        let long_b = "abcabcabd".repeat(30);
        assert!(close(similar(&long_a, &long_b), 0.02962962962962963), "autojunk");
    }

    #[test]
    fn death_is_not_earth() {
        assert!(!same_item("Death Rune", "Earth Rune", 0.9));
        assert!(other_item("Death Rune", "Earth Rune") && other_item("Fire Rune", "Air Rune"));
        assert!(same_item("lron Bar", "Iron Bar", 0.8) && same_item("Deat Rune", "Death Rune", 0.9));
        assert!(same_item("Mthril Arrowtips", "Mithril Arrowtips", 0.9));
        assert!(!other_item("I Death Rune", "Death Rune") && !other_item("Norrnal Tree", "Normal Tree"));
    }

    #[test]
    fn norm_like_python() {
        assert_eq!(norm(" Leve|  27! "), "level  27");
        assert_eq!(norm("NorrnalTree"), "norrnaltree");
    }

    #[test]
    fn a_skill_word_in_a_name_belongs_to_another_skill() {
        assert_eq!(owner_of("Crafting", "Stall"), Some("Thieving"));
        assert_eq!(owner_of("Cooking", "stall"), Some("Thieving"));
        assert_eq!(owner_of("Crafting", "Potion"), Some("Herblore"));
        assert_eq!(owner_of("Herblore", "Potion"), None);
        assert_eq!(owner_of("Crafting", "Leather"), None);
    }

    #[test]
    fn splits_merged_status_words() {
        assert_eq!(split_merged_skill("SmithinglCIronBar").unwrap(), ["Smithing", "Iron", "Bar"]);
        assert_eq!(split_merged_skill("zSmithinglCIronBar").unwrap(), ["Smithing", "Iron", "Bar"]);
        assert_eq!(split_merged_skill("Smithing"), None);
        assert_eq!(split_merged_skill("Fishing"), None);
        assert_eq!(split_merged_skill("Runecrafting"), None);
        assert_eq!(split_merged_skill("Beastcrafting"), None);
        assert_eq!(split_merged_skill("RunecraftingOBody").unwrap(), ["Runecrafting", "Body"]);
    }
}
