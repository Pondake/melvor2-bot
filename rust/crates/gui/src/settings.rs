//! The Settings form as data (Python `_build_settings`, `_load_settings`, `save_settings`): every field is a
//! spec with its path in `config.json`, so loading, saving and drawing walk one list. Saving merges into the
//! config as it is on disk: keys without a field (game_launch, update_check, ...) and the siblings of every
//! field stay as they are.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// One field or line of text on a settings page.
pub enum Item {
    /// A whole number in [lo, hi].
    Int { path: &'static str, label: &'static str, lo: i64, hi: i64, step: i64, default: i64 },
    /// A percentage shown as 0-100, kept as a fraction (0.25).
    Pct { path: &'static str, label: &'static str, lo: i64, hi: i64, step: i64, default: i64 },
    Bool { path: &'static str, label: &'static str, default: bool },
    Text { path: &'static str, label: &'static str, default: &'static str },
    /// Names, comma separated in the field, a list in the config.
    List { path: &'static str, label: &'static str },
    /// A pick list of (kept in the config, shown) pairs; the first is the default.
    Choice { path: &'static str, label: &'static str, options: &'static [(&'static str, &'static str)] },
    /// A muted line under the field above it.
    Note(&'static str),
}

pub struct Group {
    pub title: &'static str,
    pub note: &'static str,
    pub items: &'static [Item],
}

pub struct Page {
    pub title: &'static str,
    pub groups: &'static [Group],
}

use Item::*;

/// Not a config key: the Startup shortcut (`autostart`), read and written by the window itself.
pub const AUTOSTART: &str = "@autostart";

pub const THEMES: &[(&str, &str)] = &[("game", "Game (dark, the game's colours)"), ("light", "Light")];

/// The supplies list, under the rotation on its page (`SettingsView::supplies`).
pub const SUPPLIES: &str = "Supplies";

/// The pages after Rotation, in the order of the Python window.
pub const PAGES: &[Page] = &[
    Page {
        title: "General",
        groups: &[Group {
            title: "General",
            note: "",
            items: &[
                Int { path: "tick_seconds", label: "Look every (seconds)", lo: 2, hi: 60, step: 1, default: 5 },
                Int { path: "reselect_minutes", label: "Look for new unlocks every (min)", lo: 1, hi: 240, step: 1, default: 10 },
                Bool {
                    path: "start_with_current",
                    label: "On a first start, begin with what the game is already doing if it is in the rotation",
                    default: true,
                },
                Note("After a restart the bot carries on at the step it was at, with the time that was left."),
                Bool { path: "restore_window", label: "Put a minimized game window back, behind your other windows", default: true },
                Note("A minimized window cannot be read. During a fight the bot always puts it back."),
                Bool {
                    path: "yield_to_user",
                    label: "Stand back while I use the game myself (during a fight the bot keeps eating)",
                    default: true,
                },
                Int {
                    path: "yield_seconds",
                    label: "In the game: carry on after this many seconds without a click or key",
                    lo: 3,
                    hi: 600,
                    step: 1,
                    default: 20,
                },
                Int {
                    path: "yield_after_leaving",
                    label: "After I switch to another window: carry on after (seconds)",
                    lo: 0,
                    hi: 120,
                    step: 1,
                    default: 3,
                },
                Bool { path: "level_scaling", label: "Spend a bit more time on low skills and a bit less on high ones", default: true },
                Note(
                    "Turns of a low skill last up to 1.6 times as long, those of a high skill down to 0.6 times, compared \
                     with the middle level of the rotation.",
                ),
                Int { path: "min_turn_minutes", label: "Shortest turn (min)", lo: 1, hi: 60, step: 1, default: 8 },
                Bool { path: "real_mouse.enabled", label: "Use the real mouse while I am away", default: true },
                Note(
                    "Only when the PC has had no input for a while, the screen is not locked and nothing is playing \
                     sound. Needed for menus that ignore the bot's normal clicks (crop choice).",
                ),
                Int { path: "real_mouse.idle_minutes", label: "Away for at least (min)", lo: 1, hi: 120, step: 1, default: 10 },
                Choice {
                    path: "real_mouse.when",
                    label: "Real mouse",
                    options: &[
                        ("screens_on", "Only while the screens are on"),
                        ("always", "Also with the screens off (they wake, then go off again)"),
                        ("never", "Never on its own (only Choose crops)"),
                    ],
                },
                Note("Real input wakes the screens and counts as activity for idle and lock rules."),
                Bool { path: AUTOSTART, label: "Start the bot when I sign in to Windows", default: false },
                Note("A shortcut in your Startup folder that opens this window and presses Start. Only one bot can start this way."),
                Bool { path: "self_update.enabled", label: "Update automatically from GitHub releases", default: true },
                Note("For the Python bot (MelvorBot.exe); the Rust build does not update itself yet."),
                Choice { path: "gui.theme", label: "Colours", options: THEMES },
            ],
        }],
    },
    Page {
        title: "Fishing and cooking",
        groups: &[
            Group {
                title: "Fishing",
                note: "",
                items: &[
                    Bool { path: "fishing.auto_spot", label: "Choose the spot automatically", default: true },
                    Note("Mostly the highest xp, less often where all rares are already collected."),
                    Bool { path: "fishing.use_bait", label: "Watch the bait", default: false },
                    Note("If the chosen bait runs out, first fish bait boxes at the spot below."),
                    Text { path: "fishing.bait_spot", label: "Fish bait boxes at spot", default: "Dock Waters" },
                    Pct { path: "fishing.variety", label: "Variety: chance of another spot (%)", lo: 0, hi: 100, step: 5, default: 25 },
                    Int {
                        path: "fishing.backlog_limit",
                        label: "Fish Cooking cannot cook yet: enough from (pieces)",
                        lo: 0,
                        hi: 100_000,
                        step: 50,
                        default: 200,
                    },
                ],
            },
            Group {
                title: "Cooking and Firemaking",
                note: "",
                items: &[
                    Int { path: "cooking.min_raw", label: "Cooking: cook a recipe from this much raw", lo: 1, hi: 1000, step: 1, default: 10 },
                    Int {
                        path: "firemaking.keep",
                        label: "Firemaking: keep of each log type (pieces)",
                        lo: 0,
                        hi: 100_000,
                        step: 50,
                        default: 200,
                    },
                ],
            },
        ],
    },
    Page {
        title: "Combat and thieving",
        groups: &[
            Group {
                title: "Combat",
                note: "Slayer task: fight the monster of the current task and move on when a new task comes. Fixed \
                       monster: always the area and monster below, which are also the fallback when no task can be read.",
                items: &[
                    Text { path: "combat.area", label: "Area", default: "Corrupted Farmlands" },
                    Text { path: "combat.monster", label: "Monster", default: "Evil Plant" },
                    Choice {
                        path: "combat.stance",
                        label: "Stance (balance = train the lowest of Attack, Strength, Defence; keep = leave it)",
                        options: &[
                            ("keep", "keep"),
                            ("balance", "balance"),
                            ("Stab", "Stab"),
                            ("Slash", "Slash"),
                            ("Block", "Block"),
                            ("Crush", "Crush"),
                        ],
                    },
                    Int { path: "combat.min_food", label: "Only with at least this much food equipped", lo: 1, hi: 1000, step: 1, default: 20 },
                    Int { path: "combat.eat_below", label: "Eat when HP below (%)", lo: 10, hi: 95, step: 1, default: 50 },
                    Choice { path: "combat.mode", label: "What to fight", options: &[("slayer", "Slayer task"), ("fixed", "Fixed monster")] },
                    Note(
                        "During a fight the bot stays on the Combat page: farm, bank and smelting checks wait. It eats \
                         earlier against a monster that hits hard and runs when HP stays under a quarter after eating.",
                    ),
                    Bool { path: "armour.enabled", label: "Keep the best normal armour set on", default: true },
                    Note(
                        "When Defence reaches a new tier, and every 6 hours: put on the best normal set (Stone, Copper, \
                         Iron ...), smith a missing piece once, and sell older normal sets. Armour with bonuses from \
                         other sources is never sold.",
                    ),
                ],
            },
            Group {
                title: "Thieving",
                note: "",
                items: &[
                    Int { path: "thieving.min_food", label: "Only with at least this much food equipped", lo: 1, hi: 1000, step: 1, default: 20 },
                    Int { path: "thieving.eat_below", label: "Eat when HP below (%)", lo: 10, hi: 95, step: 1, default: 60 },
                    Int {
                        path: "thieving.min_success",
                        label: "Pick a target with success chance from (%)",
                        lo: 30,
                        hi: 100,
                        step: 1,
                        default: 50,
                    },
                    Pct { path: "thieving.stall_share", label: "Time on stalls, for their loot (%)", lo: 0, hi: 100, step: 5, default: 30 },
                    Int { path: "thieving.stall_minutes", label: "Minutes per stall turn", lo: 5, hi: 120, step: 5, default: 15 },
                    Int {
                        path: "thieving.stall_min_success",
                        label: "Stalls with success chance from (%)",
                        lo: 10,
                        hi: 100,
                        step: 5,
                        default: 40,
                    },
                    Note(
                        "Stalls give less xp than the best NPC but have loot of their own. The bot takes turns on them, \
                         the stall visited longest ago first. 0% leaves stalls alone.",
                    ),
                ],
            },
        ],
    },
    Page {
        title: "Bank and buying",
        groups: &[
            Group {
                title: "Bank",
                note: "",
                items: &[
                    Int { path: "bank_warn_free", label: "Warn at this many free bank slots or fewer", lo: 0, hi: 50, step: 1, default: 2 },
                    Int {
                        path: "bank.block_free",
                        label: "Fetch nothing new at this many free slots or fewer",
                        lo: 0,
                        hi: 50,
                        step: 1,
                        default: 2,
                    },
                    List { path: "open_items.names", label: "Open in the bank (names, comma separated)" },
                    Int { path: "open_items.every_minutes", label: "Open every (min)", lo: 5, hi: 1440, step: 15, default: 60 },
                    Bool { path: "gear.equip", label: "Equip skill gear with a boost automatically", default: true },
                    Note("Only Toolbelt items from the bank, and only in an empty slot of that skill."),
                ],
            },
            Group {
                title: "Buying in the Shop",
                note: "",
                items: &[
                    Bool { path: "shop.buy_bank", label: "Buy bank space automatically once level and gold allow", default: true },
                    Bool {
                        path: "shop.buy_upgrades",
                        label: "Buy other upgrades automatically (after bank space, cheapest first)",
                        default: true,
                    },
                    Int { path: "shop.keep_gold", label: "Always keep at least this much gold", lo: 0, hi: 10_000_000, step: 1000, default: 0 },
                ],
            },
        ],
    },
    Page {
        title: "Selling",
        groups: &[Group {
            title: "Selling",
            note: "",
            items: &[
                Bool { path: "sell.enabled", label: "Sell surplus when only gold is missing for an upgrade", default: true },
                Note(
                    "Only your own logs, ores, bars and cheap food. The best food, what you carry and loot stay put. At \
                     most one selling round per Shop check.",
                ),
                Int { path: "sell.keep_logs", label: "Keep of each log type", lo: 0, hi: 1_000_000, step: 50, default: 200 },
                Int { path: "sell.keep_ores", label: "Keep of each ore", lo: 0, hi: 1_000_000, step: 50, default: 200 },
                Int { path: "sell.keep_bars", label: "Keep of each bar", lo: 0, hi: 1_000_000, step: 50, default: 100 },
                Int { path: "sell.keep_food", label: "Keep of each food", lo: 0, hi: 1_000_000, step: 50, default: 100 },
                Int { path: "sell.max_gap", label: "Sell only for a shortfall of up to (gold)", lo: 0, hi: 1_000_000, step: 1000, default: 20000 },
                List { path: "sell.duplicates", label: "Duplicate loot where 1 is enough (names, comma separated)" },
                Note(
                    "One piece stays: the one you wear, or else one in the bank. The rest is sold about once an hour. \
                     Exact item names.",
                ),
            ],
        }],
    },
    Page {
        title: "Smelting and farming",
        groups: &[
            Group {
                title: "Smelting",
                note: "Smelt a bar as soon as there is this much ore.",
                items: &[Int { path: "smelting.check_minutes", label: "Check smelting every (min)", lo: 1, hi: 240, step: 1, default: 10 }],
            },
            Group {
                title: "Farming",
                note: "",
                items: &[
                    Bool { path: "farming.enabled", label: "Harvest, replant and water; skip plots without seeds", default: true },
                    Int {
                        path: "farming.check_minutes",
                        label: "Also look every (min), for watering and plot prices",
                        lo: 1,
                        hi: 480,
                        step: 1,
                        default: 60,
                    },
                    Note("Harvesting starts as soon as the red ! shows at Farming in the sidebar."),
                ],
            },
            Group {
                title: "The Mill",
                note: "Farm Buildings > The Mill. Grain also keeps some ranch animals fed.",
                items: &[
                    Bool { path: "mill.enabled", label: "Keep the mill stocked and running", default: true },
                    Choice {
                        path: "mill.product",
                        label: "Make",
                        options: &[
                            ("Quality Grain", "Quality Grain (Wheat)"),
                            ("Basic Grain", "Basic Grain (Wheat)"),
                            ("Flour", "Flour (Wheat)"),
                            ("Sugar", "Sugar (Sugarcane)"),
                        ],
                    },
                    Int { path: "mill.keep", label: "Keep this much of the crop inside", lo: 10, hi: 24_000, step: 100, default: 1000 },
                    Note("Topped up from the bank when under half. The mill holds at most 24,000 per crop."),
                    Int { path: "mill.check_minutes", label: "Look every (min)", lo: 5, hi: 480, step: 5, default: 30 },
                ],
            },
        ],
    },
    // Drawn by `SettingsView::potions`: one row per potion the bot knows.
    Page { title: POTIONS, groups: &[] },
];

/// The Potions page: per potion whether the bot keeps it in stock and puts it on (`potions` in the config).
pub const POTIONS: &str = "Potions";

/// One potion on the Potions page.
#[derive(Debug, Clone, PartialEq)]
pub struct PotionRow {
    /// Without its tier: "Melee Potion".
    pub name: String,
    /// The Herblore category ("Combat Potions"), "Other" when unknown.
    pub group: String,
    /// Kept in stock by an "all potions" step or supply.
    pub make: bool,
    /// Put on a Toolbelt or loadout slot.
    pub equip: bool,
}

/// Lower-case letters up to "potion": the bot counts potions under the same key.
pub fn potion_key(name: &str) -> String {
    let s: String = name.chars().filter(char::is_ascii_alphabetic).collect::<String>().to_lowercase();
    match s.rfind("potion") {
        Some(i) => s[..i + "potion".len()].to_string(),
        None => s,
    }
}

const POTION_GROUPS: &[&str] = &["Combat Potions", "Skilling Potions", "Miscellaneous Potions"];

/// The potions the bot has seen on the Herblore pages, with their category, and the three combat style potions.
pub fn potion_options(states: &[Value]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> =
        ["Melee Potion", "Ranged Potion", "Magic Potion"].iter().map(|n| (n.to_string(), "Combat Potions".to_string())).collect();
    for st in states {
        let Some(items) = get(st, "recipe_index.items").and_then(Value::as_object) else { continue };
        for (name, loc) in items {
            if loc.get(0).and_then(Value::as_str) != Some("Herblore") || !name.contains("Potion") {
                continue;
            }
            let base = melvor_game::bank::potion_base(name);
            if !out.iter().any(|(n, _)| potion_key(n) == potion_key(&base)) {
                out.push((base, loc.get(1).and_then(Value::as_str).unwrap_or("Other").to_string()));
            }
        }
    }
    out
}

/// Skills a rotation step can name (Python `SUPPORTED_SKILLS`).
pub const SKILLS: &[&str] = &[
    "Mining",
    "Woodcutting",
    "Astrology",
    "Agility",
    "Hunting",
    "Fishing",
    "Cooking",
    "Firemaking",
    "Thieving",
    "Combat",
    "Fletching",
    "Runecrafting",
    "Crafting",
    "Herblore",
    "Smithing",
];
/// Skills whose step needs no target.
pub const NO_TARGET: &[&str] = &[
    "Fishing",
    "Cooking",
    "Firemaking",
    "Thieving",
    "Combat",
    "Fletching",
    "Runecrafting",
    "Crafting",
    "Herblore",
    "Hunting",
    "Smithing",
];
/// These pick their own target (and have no "until").
pub const OWN_RULES: &[&str] = &["Fishing", "Cooking", "Firemaking", "Thieving", "Combat"];
/// Can a row of this skill run "until" a bank count? Not for the skills with their own rules, except a Fishing
/// row that names a fish ("Raw Shrimp"), which counts that raw fish, and a Cooking row that names a food
/// ("Apple Pie"), which counts that food.
pub fn until_allowed(skill: &str, target: &str) -> bool {
    let t = target.trim();
    !OWN_RULES.contains(&skill)
        || (skill == "Fishing" && t.starts_with("Raw "))
        || (skill == "Cooking" && !t.is_empty() && !["auto", "best", "food"].contains(&t.to_lowercase().as_str()))
}

/// Of those, the ones without target options in the window.
pub const FIXED_AUTO: &[&str] = &["Firemaking", "Combat"];
pub const KNOWN_BARS: &[&str] = &["Copper Bar", "Bronze Bar", "Iron Bar", "Silver Bar", "Steel Bar", "Gold Bar"];

/// What a row of a skill that chooses itself shows in its (disabled) target box.
pub fn auto_target(skill: &str) -> &'static str {
    match skill {
        "Fishing" => "auto: best spot",
        "Cooking" => "auto: best food",
        "Firemaking" => "auto: best logs",
        "Thieving" => "auto: best NPC",
        "Combat" => "auto: Slayer task",
        _ => "auto",
    }
}

pub fn target_help(skill: &str) -> &'static str {
    match skill {
        "Fishing" => "auto: most xp, food fish while good food runs low. food: always the fish that heals most. xp: most xp only. Or pick a spot by name, or a fish (Raw Lobster): the spot that gives it; with until, the bank count of that raw fish.",
        "Thieving" => "auto: most xp at your minimum success chance. uniques: the NPC whose unique item you do not have yet (most xp first), then auto. safest: the highest chance. min 70%: your own minimum for this step. Or pick an NPC by name (Herbalist).",
        "Cooking" => "auto: the best-healing food there is fish for. Or pick a recipe by name (Lobster, Apple Pie); with until, the bank count of that food.",
        "Herblore" => "all potions: keeps every potion in stock, the shortest first, at its highest tier with ingredients; until is the pieces per potion (50 when empty), bank and Toolbelt together. New potions go on every skill's Potion slot at the next gear check. Skipped when no short potion has its ingredients. Or pick a potion by name.",
        _ => "",
    }
}

/// Target words per skill, offered above the names the bot has seen.
pub fn keywords(skill: &str) -> &'static [&'static str] {
    match skill {
        "Mining" => &["smeltable", "best", "best Ore Vein", "least", "random"],
        "Woodcutting" => &["best", "best Tree", "best Bush", "random"],
        "Astrology" => &["least", "best", "random"],
        "Agility" | "Hunting" => &["best"],
        "Fishing" => &["auto", "food", "xp"],
        "Thieving" => &["auto", "uniques", "safest", "min 70%", "min 90%"],
        "Cooking" => &["auto"],
        "Herblore" => &["all potions"],
        _ => &[],
    }
}

/// A field's value in the form.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Int(i64),
    Bool(bool),
    Text(String),
}

/// One rotation row (Python `_row_from`).
#[derive(Debug, Clone, PartialEq)]
pub struct RotRow {
    pub skill: String,
    pub target: String,
    pub lo: i64,
    pub hi: i64,
    /// "until" mode: run until the bank holds `until` of the target.
    pub until_mode: bool,
    pub until: i64,
    pub anvil: bool,
    /// A bar row with "until": mine the ore its bars need first.
    pub mine: bool,
    pub on: bool,
    /// Keys the form has no field for (only_while_below, categories, item ...) ride along.
    pub extra: Map<String, Value>,
    /// Stays with the row while it moves, so the window can keep its widget ids apart.
    pub uid: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub bar: String,
    pub min_ore: i64,
    pub until: i64,
}

/// One row of the supplies list (`supplies` in the config).
#[derive(Debug, Clone, PartialEq)]
pub struct SupplyRow {
    pub item: String,
    pub min: i64,
    pub goal: i64,
    /// Keeps the widget ids apart while the rows are sorted.
    pub uid: u64,
}

/// Everything the Settings tab edits.
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub values: BTreeMap<&'static str, Val>,
    pub rows: Vec<RotRow>,
    pub rules: Vec<Rule>,
    pub supplies: Vec<SupplyRow>,
    pub potions: Vec<PotionRow>,
    next_uid: u64,
}

fn get<'a>(cfg: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(cfg, |v, k| v.get(k))
}

/// Set `path` in `cfg`, making objects on the way and keeping every sibling.
fn set(cfg: &mut Value, path: &str, value: Value) {
    let mut keys = path.split('.').peekable();
    let mut at = cfg;
    while let Some(k) = keys.next() {
        if !at.is_object() {
            *at = Value::Object(Map::new());
        }
        let map = at.as_object_mut().expect("object");
        if keys.peek().is_none() {
            map.insert(k.to_string(), value);
            return;
        }
        at = map.entry(k.to_string()).or_insert_with(|| Value::Object(Map::new()));
    }
}

fn all_items() -> impl Iterator<Item = &'static Item> {
    PAGES.iter().flat_map(|p| p.groups.iter()).flat_map(|g| g.items.iter())
}

fn as_int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64))
}

impl RotRow {
    pub fn from_step(step: &Value, uid: u64) -> Self {
        let skill = step.get("skill").and_then(Value::as_str).unwrap_or("Mining").to_string();
        let until = step.get("until").and_then(as_int).filter(|n| *n > 0);
        let (lo, hi) = match step.get("minutes") {
            Some(Value::Array(a)) if !a.is_empty() => {
                let (a0, a1) = (as_int(&a[0]).unwrap_or(0), as_int(&a[a.len() - 1]).unwrap_or(0));
                (a0.min(a1), a0.max(a1))
            }
            Some(v) => as_int(v).map_or((0, 0), |m| (m, m)),
            None => (0, 0),
        };
        let default_target = if NO_TARGET.contains(&skill.as_str()) { "" } else { "best" };
        let mut target = step.get("target").and_then(Value::as_str).unwrap_or(default_target).to_string();
        // As the window shows them: the skills that choose themselves say "auto" (none for the fixed ones).
        if FIXED_AUTO.contains(&skill.as_str()) {
            target.clear();
        } else if OWN_RULES.contains(&skill.as_str()) && target.trim().is_empty() {
            target = "auto".into();
        }
        let known = ["skill", "target", "minutes", "enabled", "until", "anvil", "mine"];
        Self {
            target,
            lo: if until.is_some() { 20 } else { lo },
            hi: if until.is_some() { 40 } else { hi },
            until_mode: until.is_some(),
            until: until.unwrap_or(1000),
            anvil: step.get("anvil").and_then(Value::as_bool).unwrap_or(false),
            mine: step.get("mine").and_then(Value::as_bool).unwrap_or(false),
            on: step.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            extra: step
                .as_object()
                .map(|o| o.iter().filter(|(k, _)| !known.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default(),
            skill,
            uid,
        }
    }

    /// Smithing a bar until a count: the row can mine its ore too.
    pub fn can_mine(&self) -> bool {
        self.skill == "Smithing" && self.until_mode && self.target.trim().ends_with(" Bar")
    }

    /// The step as `config.json` keeps it (Python `_rows_to_rotation`); `i` counts from 1 for the messages.
    pub fn to_step(&self, i: usize) -> Result<Value, String> {
        let mut act = self.extra.clone();
        act.insert("skill".into(), json!(self.skill));
        let target = self.target.trim();
        let skill = self.skill.as_str();
        if !NO_TARGET.contains(&skill) {
            act.insert("target".into(), json!(if target.is_empty() { "best" } else { target }));
        } else if !target.is_empty() && !["best", "auto"].contains(&target.to_lowercase().as_str()) && !target.to_lowercase().starts_with("auto:") {
            act.insert("target".into(), json!(target)); // "level 5" for a recipe skill, "food" for Fishing, "Herbalist"
        }
        if self.until_mode && until_allowed(skill, target) {
            let first = act.get("target").and_then(Value::as_str).and_then(|t| t.split_whitespace().next()).map(str::to_lowercase);
            if first.as_deref().is_none_or(|w| ["best", "least", "random", "smeltable"].contains(&w)) {
                return Err(format!("Rotation {i}: 'until' needs an item as target (e.g. Coal, Ironsteel Bar)."));
            }
            if self.until < 1 {
                return Err(format!("Rotation {i}, until: minimum 1."));
            }
            act.insert("until".into(), json!(self.until));
        } else {
            if self.hi < self.lo {
                return Err(format!("Rotation {i}: 'to' must be at least 'from'."));
            }
            if self.hi > 0 {
                act.insert("minutes".into(), if self.lo == self.hi { json!(self.lo) } else { json!([self.lo, self.hi]) });
            }
        }
        if skill == "Smithing" && self.anvil && !act.contains_key("until") {
            act.insert("anvil".into(), json!(true)); // pure xp: outputs destroyed for their sale value
        }
        if self.mine && self.can_mine() {
            act.insert("mine".into(), json!(true));
        }
        if !self.on {
            act.insert("enabled".into(), json!(false));
        }
        // The key order of the Python window: skill, target, minutes/until first.
        let mut out = Map::new();
        for k in ["skill", "target", "minutes", "until"] {
            if let Some(v) = act.remove(k) {
                out.insert(k.into(), v);
            }
        }
        out.extend(act);
        Ok(Value::Object(out))
    }
}

impl Form {
    pub fn from_config(cfg: &Value) -> Self {
        let mut values = BTreeMap::new();
        for item in all_items() {
            let (path, val) = match item {
                Int { path, default, .. } => (*path, Val::Int(get(cfg, path).and_then(as_int).unwrap_or(*default))),
                Pct { path, default, .. } => {
                    (*path, Val::Int(get(cfg, path).and_then(Value::as_f64).map_or(*default, |f| (f * 100.0).round() as i64)))
                }
                Bool { path, .. } if *path == AUTOSTART => (*path, Val::Bool(crate::autostart::enabled())),
                Bool { path, default, .. } => (*path, Val::Bool(get(cfg, path).and_then(Value::as_bool).unwrap_or(*default))),
                Text { path, default, .. } => {
                    (*path, Val::Text(get(cfg, path).and_then(Value::as_str).unwrap_or(default).to_string()))
                }
                List { path, .. } => {
                    let names: Vec<&str> =
                        get(cfg, path).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                    (*path, Val::Text(names.join(", ")))
                }
                Choice { path, options, .. } => {
                    let mut v = get(cfg, path).and_then(Value::as_str).unwrap_or(options[0].0);
                    if *path == "combat.stance" && v == "auto" {
                        v = "keep";
                    }
                    let v = options.iter().find(|o| o.0 == v).map_or(options[0].0, |o| o.0);
                    (*path, Val::Text(v.to_string()))
                }
                Note(_) => continue,
            };
            values.insert(path, val);
        }
        let rows: Vec<RotRow> = get(cfg, "rotation")
            .and_then(Value::as_array)
            .map(|a| a.iter().enumerate().map(|(i, s)| RotRow::from_step(s, i as u64)).collect())
            .unwrap_or_default();
        let rules = get(cfg, "smelting.rules")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|r| Rule {
                        bar: r.get("bar").and_then(Value::as_str).unwrap_or("").to_string(),
                        min_ore: r.get("min_ore").and_then(as_int).unwrap_or(100),
                        until: r.get("until").and_then(as_int).unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let supplies = get(cfg, "supplies")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let min = s.get("min").and_then(as_int).unwrap_or(1);
                        SupplyRow {
                            item: s.get("item").and_then(Value::as_str).unwrap_or("").to_string(),
                            min,
                            goal: s.get("goal").and_then(as_int).unwrap_or(min),
                            uid: i as u64,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let potions = get(cfg, "potions")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(name, v)| PotionRow {
                        name: name.clone(),
                        group: "Other".into(),
                        make: v.get("make").and_then(Value::as_bool).unwrap_or(true),
                        equip: v.get("equip").and_then(Value::as_bool).unwrap_or(true),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let next_uid = rows.len() as u64;
        Self { values, rows, rules, supplies, potions, next_uid }
    }

    /// Rows for the potions the bot knows (switched on), categories for the ones in the config, sorted by category.
    pub fn add_known_potions(&mut self, known: &[(String, String)]) {
        for (name, group) in known {
            match self.potions.iter_mut().find(|p| potion_key(&p.name) == potion_key(name)) {
                Some(p) => p.group = group.clone(),
                None => self.potions.push(PotionRow { name: name.clone(), group: group.clone(), make: true, equip: true }),
            }
        }
        let rank = |g: &str| POTION_GROUPS.iter().position(|x| *x == g).unwrap_or(POTION_GROUPS.len());
        self.potions.sort_by(|a, b| (rank(&a.group), &a.name).cmp(&(rank(&b.group), &b.name)));
    }

    /// The potions switched off, as the config keeps them; None when the page changes nothing.
    fn potions(&self, base: &Value) -> Option<Value> {
        let mut map = Map::new();
        for p in self.potions.iter().filter(|p| !p.make || !p.equip) {
            map.insert(p.name.clone(), json!({"make": p.make, "equip": p.equip}));
        }
        (!map.is_empty() || base.get("potions").is_some()).then_some(Value::Object(map))
    }

    pub fn uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }

    pub fn add_row(&mut self) {
        let uid = self.uid();
        self.rows.push(RotRow::from_step(&json!({"skill": "Mining", "target": "best", "minutes": [20, 40]}), uid));
    }

    pub fn add_supply(&mut self) {
        let uid = self.supplies.iter().map(|s| s.uid + 1).max().unwrap_or(0);
        self.supplies.push(SupplyRow { item: String::new(), min: 50, goal: 200, uid });
    }

    /// The supplies list as the config keeps it.
    fn supplies(&self) -> Result<Vec<Value>, String> {
        let mut out: Vec<Value> = Vec::new();
        for s in &self.supplies {
            let item = s.item.trim();
            if item.is_empty() {
                return Err("Supplies: a row has no item. Pick one or remove the row.".into());
            }
            if out.iter().any(|o| o["item"].as_str().is_some_and(|i| i.eq_ignore_ascii_case(item))) {
                return Err(format!("Supplies: {item} is in the list twice."));
            }
            if s.goal < s.min {
                return Err(format!("Supplies: the goal of {item} must be at least its minimum."));
            }
            out.push(json!({"item": item, "min": s.min.max(1), "goal": s.goal}));
        }
        Ok(out)
    }

    /// The rows from a template (or any rotation list).
    pub fn set_rotation(&mut self, rotation: &[Value]) {
        let rows = rotation.iter().map(|s| RotRow::from_step(s, 0)).collect::<Vec<_>>();
        self.rows = rows.into_iter().map(|mut r| (r.uid = self.uid(), r).1).collect();
    }

    pub fn rotation(&self) -> Result<Vec<Value>, String> {
        if self.rows.is_empty() {
            return Err("Rotation: at least one activity.".into());
        }
        self.rows.iter().enumerate().map(|(i, r)| r.to_step(i + 1)).collect()
    }

    /// `base` (the config as it is on disk) with the form's values in it.
    pub fn apply(&self, mut base: Value) -> Result<Value, String> {
        let rotation = self.rotation()?;
        let supplies = self.supplies()?;
        let mut rules = Vec::new();
        for (i, r) in self.rules.iter().enumerate() {
            let bar = r.bar.trim();
            if bar.is_empty() {
                return Err(format!("Smelt rule {}: pick a bar.", i + 1));
            }
            let mut rule = json!({"bar": bar, "min_ore": r.min_ore.max(1)});
            if r.until > 0 {
                rule["until"] = json!(r.until);
            }
            rules.push(rule);
        }
        if !base.is_object() {
            base = Value::Object(Map::new());
        }
        for item in all_items() {
            let (path, value) = match (item, self.values.get(item_path(item))) {
                (Int { path, lo, hi, .. }, Some(Val::Int(n))) => (*path, json!((*n).clamp(*lo, *hi))),
                (Pct { path, lo, hi, .. }, Some(Val::Int(n))) => (*path, json!((*n).clamp(*lo, *hi) as f64 / 100.0)),
                (Bool { path, .. }, Some(Val::Bool(b))) => (*path, json!(b)),
                (Text { path, .. } | Choice { path, .. }, Some(Val::Text(t))) => (*path, json!(t.trim())),
                (List { path, .. }, Some(Val::Text(t))) => {
                    let names: Vec<&str> = t.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
                    (*path, json!(names))
                }
                _ => continue,
            };
            if path.starts_with('@') {
                continue; // not in the config
            }
            set(&mut base, path, value);
        }
        set(&mut base, "rotation", Value::Array(rotation));
        set(&mut base, "smelting.rules", Value::Array(rules));
        if let Some(potions) = self.potions(&base) {
            set(&mut base, "potions", potions);
        }
        if !supplies.is_empty() || base.get("supplies").is_some() {
            set(&mut base, "supplies", Value::Array(supplies));
        }
        Ok(base)
    }
}

fn item_path(item: &Item) -> &'static str {
    match item {
        Int { path, .. } | Pct { path, .. } | Bool { path, .. } | Text { path, .. } | List { path, .. } | Choice { path, .. } => path,
        Note(_) => "",
    }
}

// --- rotation templates (config > rotation_templates, rotation_template)

pub fn template_names(cfg: &Value) -> Vec<String> {
    let mut names: Vec<String> = get(cfg, "rotation_templates").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default();
    names.sort();
    names
}

pub fn template(cfg: &Value, name: &str) -> Option<Vec<Value>> {
    get(cfg, "rotation_templates").and_then(|t| t.get(name)).and_then(Value::as_array).filter(|a| !a.is_empty()).cloned()
}

pub fn put_template(cfg: &mut Value, name: &str, rotation: Vec<Value>) {
    if !cfg.get("rotation_templates").is_some_and(Value::is_object) {
        set(cfg, "rotation_templates", json!({}));
    }
    cfg["rotation_templates"][name] = Value::Array(rotation);
}

/// A free name for a copy: "Mining copy", "Mining copy 2", ...
pub fn copy_name(cfg: &Value, name: &str) -> String {
    let taken = template_names(cfg);
    let mut copy = format!("{name} copy");
    let mut n = 2;
    while taken.contains(&copy) {
        copy = format!("{name} copy {n}");
        n += 1;
    }
    copy
}

pub fn drop_template(cfg: &mut Value, name: &str) {
    if let Some(t) = cfg.get_mut("rotation_templates").and_then(Value::as_object_mut) {
        t.shift_remove(name);
    }
    if cfg.get("rotation_template").and_then(Value::as_str) == Some(name) {
        cfg["rotation_template"] = json!("");
    }
}

// --- what the bot has seen, for the target boxes (Python `_target_options`)

/// Items for the supplies list: "all potions", then every item the bank ever held. Potions go without their tier.
pub fn supply_options(states: &[Value]) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for id in states.iter().filter_map(|s| s.get("items_seen")?.as_array()).flatten().filter_map(Value::as_str) {
        names.insert(melvor_bot::item_name(id));
    }
    std::iter::once("all potions".to_string()).chain(names).collect()
}

/// Target options for a skill from the bot's state files (Python and Rust): keywords first, then the cards
/// and recipes it has seen (recipes in page order), spots, NPCs or foods.
pub fn target_options(skill: &str, states: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let strings = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default()
    };
    for st in states {
        names.extend(strings(st.get("cards").and_then(|c| c.get(skill))));
        names.extend(strings(st.get("known_targets").and_then(|c| c.get(skill))));
        if let Some(items) = get(st, "recipe_index.items").and_then(Value::as_object) {
            for (name, loc) in items {
                if loc.get(0).and_then(Value::as_str) == Some(skill) {
                    names.push(name.clone());
                }
            }
        }
        match skill {
            "Fishing" => {
                let mut spots = strings(st.get("known_spots"));
                spots.extend(st.get("fish_table").and_then(Value::as_object).map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default());
                spots.sort();
                names.extend(spots);
                // The fish those spots give, as the raw item an until row counts ("Raw Lobster").
                let mut fish: Vec<String> = st
                    .get("fish_table")
                    .and_then(Value::as_object)
                    .map(|m| m.values().filter_map(Value::as_object).flat_map(|c| c.keys().map(|f| format!("Raw {f}"))).collect())
                    .unwrap_or_default();
                fish.sort();
                names.extend(fish);
            }
            "Thieving" => {
                if let Some(spots) = get(st, "thief_survey.spots").and_then(Value::as_object) {
                    for npcs in spots.values().filter_map(Value::as_array) {
                        names.extend(npcs.iter().filter_map(|n| n.get(0).and_then(Value::as_str).or(n.get("name").and_then(Value::as_str))).map(String::from));
                    }
                }
            }
            "Cooking" => {
                // Food recipes first, best healing first.
                if let Some(food) = st.get("food").and_then(Value::as_object) {
                    let mut f: Vec<(&String, f64)> =
                        food.iter().map(|(k, v)| (k, v.get(1).and_then(Value::as_f64).unwrap_or(0.0))).collect();
                    f.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let mut first: Vec<String> = f.into_iter().map(|(k, _)| k.clone()).collect();
                    first.append(&mut names);
                    names = first;
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<String> = keywords(skill).iter().map(|s| s.to_string()).collect();
    // One entry per name: OCR merges words now and then ("MapleTree" next to "Maple Tree"), so names
    // that differ only in spaces and case count as one, and the spelling with the most spaces stays.
    let key = |n: &str| n.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    for n in names {
        let n = n.trim().to_string();
        if n.len() < 3 || !n.starts_with(|c: char| c.is_ascii_uppercase()) {
            continue;
        }
        match out.iter().position(|o| key(o) == key(&n)) {
            Some(i) if n.matches(' ').count() > out[i].matches(' ').count() => out[i] = n,
            Some(_) => {}
            None => out.push(n),
        }
    }
    out
}

/// Options that contain what was typed (all of them for an empty box).
pub fn filter_options<'a>(options: &'a [String], typed: &str) -> Vec<&'a String> {
    let typed = typed.trim().to_lowercase();
    options.iter().filter(|o| typed.is_empty() || o.to_lowercase().contains(&typed)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Value {
        json!({
            "tick_seconds": 8,
            "game_launch": {"retry_minutes": 5},
            "fishing": {"variety": 0.25, "bait_minutes": 15},
            "combat": {"stance": "auto", "mode": "fixed", "area": "A"},
            "sell": {"duplicates": ["Ring", "Amulet"], "keep_food_pieces": 500},
            "rotation": [
                {"skill": "Mining", "target": "smeltable", "minutes": [20, 40]},
                {"skill": "Woodcutting", "target": "Teak Tree", "until": 5000, "only_while_below": ["Fletching", 5]},
                {"skill": "Smithing", "target": "Iron Bar", "minutes": 30, "anvil": true, "enabled": false},
                {"skill": "Fishing", "target": "food"}
            ],
            "smelting": {"check_minutes": 10, "rules": [{"bar": "Iron Bar", "min_ore": 100, "until": 500}], "fallback": false},
            "rotation_templates": {"Night": [{"skill": "Thieving"}]}
        })
    }

    #[test]
    fn target_options_merge_names_ocr_ran_together() {
        let st = json!({"cards": {"Woodcutting": ["MapleTree", "Maple Tree", "Oak Tree"]}});
        let opts = target_options("Woodcutting", &[st]);
        assert_eq!(opts.iter().filter(|o| o.to_lowercase().starts_with("maple")).collect::<Vec<_>>(), vec!["Maple Tree"]);
    }

    #[test]
    fn potions_switched_off_are_saved() {
        let c = json!({"rotation": [{"skill": "Mining", "target": "best", "minutes": 20}]});
        let mut form = Form::from_config(&c);
        let st = json!({"recipe_index": {"items": {"Slow Potion PI-A": ["Herblore", "Combat Potions"], "Fishing Potion P2-B": ["Herblore", "Skilling Potions"], "Oak Log": ["Woodcutting", "x"]}}});
        form.add_known_potions(&potion_options(&[st]));
        let names: Vec<&str> = form.potions.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Magic Potion", "Melee Potion", "Ranged Potion", "Slow Potion", "Fishing Potion"]);
        assert!(form.apply(c.clone()).unwrap().get("potions").is_none(), "all on and no key: none written");
        form.potions[1].make = false;
        form.potions[1].equip = false;
        let out = form.apply(c.clone()).unwrap();
        assert_eq!(out["potions"], json!({"Melee Potion": {"make": false, "equip": false}}));
        let mut back = Form::from_config(&out);
        back.add_known_potions(&potion_options(&[]));
        assert!(back.potions.iter().any(|p| p.name == "Melee Potion" && !p.make && !p.equip && p.group == "Combat Potions"));
        back.potions.iter_mut().for_each(|p| (p.make, p.equip) = (true, true));
        assert_eq!(back.apply(out).unwrap()["potions"], json!({}), "switched on again: the entry goes");
    }

    #[test]
    fn a_load_and_save_keeps_the_config() {
        let c = cfg();
        let form = Form::from_config(&c);
        assert_eq!(form.values["fishing.variety"], Val::Int(25));
        assert_eq!(form.values["combat.stance"], Val::Text("keep".into()));
        assert_eq!(form.values["combat.mode"], Val::Text("fixed".into()));
        assert_eq!(form.values["sell.duplicates"], Val::Text("Ring, Amulet".into()));
        let out = form.apply(c.clone()).unwrap();
        // Keys without a field stay, siblings of fields stay.
        assert_eq!(out["game_launch"], c["game_launch"]);
        assert_eq!(out["fishing"]["bait_minutes"], 15);
        assert_eq!(out["sell"]["keep_food_pieces"], 500);
        assert_eq!(out["smelting"]["fallback"], false);
        assert_eq!(out["rotation_templates"], c["rotation_templates"]);
        assert_eq!(out["rotation"], c["rotation"], "rows go back unchanged");
        assert_eq!(out["smelting"]["rules"], c["smelting"]["rules"]);
        assert_eq!(out["fishing"]["variety"], 0.25);
        assert_eq!(out["combat"]["stance"], "keep");
        // Missing fields get their defaults.
        assert_eq!(out["thieving"]["min_success"], 50);
        assert_eq!(out["gui"]["theme"], "game");
    }

    #[test]
    fn rotation_rows() {
        let mut form = Form::from_config(&cfg());
        assert_eq!(RotRow::from_step(&json!({"skill": "Cooking"}), 0).target, "auto");
        assert_eq!(RotRow::from_step(&json!({"skill": "Combat", "target": "x"}), 0).target, "");
        let wood = &form.rows[1];
        assert!(wood.until_mode);
        assert_eq!((wood.until, wood.lo, wood.hi), (5000, 20, 40));
        assert_eq!(wood.extra["only_while_below"], json!(["Fletching", 5]));
        // "until" needs an item.
        form.rows[0].until_mode = true;
        assert!(form.rotation().unwrap_err().contains("Rotation 1"));
        form.rows[0].until_mode = false;
        form.rows[0].lo = 50;
        assert!(form.rotation().unwrap_err().contains("'to' must be at least"));
        form.rows[0].hi = 50;
        assert_eq!(form.rotation().unwrap()[0]["minutes"], 50);
        // A skill that chooses itself drops "auto" targets.
        form.rows[3].target = "auto: best spot".into();
        assert!(form.rotation().unwrap()[3].get("target").is_none());
        // Mining for the bars only for a bar with a goal.
        let bar = RotRow::from_step(&json!({"skill": "Smithing", "target": "Iron Bar", "until": 50, "mine": true}), 0);
        assert!(bar.mine && bar.extra.is_empty());
        assert_eq!(bar.to_step(1).unwrap()["mine"], json!(true));
        assert!(RotRow { target: "Iron Helmet".into(), ..bar }.to_step(1).unwrap().get("mine").is_none());
        // Anvil only without until.
        form.add_row();
        assert_eq!(form.rows.len(), 5);
        form.rows.clear();
        assert!(form.rotation().is_err());
    }

    #[test]
    fn supplies_rows() {
        let mut c = cfg();
        assert!(Form::from_config(&c).apply(c.clone()).unwrap().get("supplies").is_none(), "no list, no key");
        c["supplies"] = json!([{"item": "Air Rune", "min": 200, "goal": 1000}]);
        let mut form = Form::from_config(&c);
        assert_eq!(form.apply(c.clone()).unwrap()["supplies"], c["supplies"]);
        form.add_supply();
        assert_ne!(form.supplies[0].uid, form.supplies[1].uid);
        assert!(form.apply(c.clone()).unwrap_err().contains("no item"));
        form.supplies[1].item = "air rune".into();
        assert!(form.apply(c.clone()).unwrap_err().contains("twice"));
        form.supplies[1].item = "Fire Rune".into();
        form.supplies[1].goal = 10;
        assert!(form.apply(c.clone()).unwrap_err().contains("goal of Fire Rune"));
        form.supplies.clear();
        assert_eq!(form.apply(c.clone()).unwrap()["supplies"], json!([]), "an emptied list stays empty");
        let st = json!({"items_seen": ["MelvorBase:AirRune", "MelvorBase:FishingPotionP1A", "MelvorBase:FishingPotionP2A"]});
        assert_eq!(supply_options(&[st]), ["all potions", "Air Rune", "Fishing Potion"]);
    }

    #[test]
    fn templates() {
        let mut c = cfg();
        assert_eq!(template_names(&c), vec!["Night"]);
        assert_eq!(copy_name(&c, "Night"), "Night copy");
        put_template(&mut c, "Night copy", vec![json!({"skill": "Mining"})]);
        assert_eq!(copy_name(&c, "Night"), "Night copy 2");
        c["rotation_template"] = json!("Night");
        drop_template(&mut c, "Night");
        assert_eq!(template_names(&c), vec!["Night copy"]);
        assert_eq!(c["rotation_template"], "");
        assert!(template(&c, "Night").is_none());
    }

    #[test]
    fn options_from_the_state() {
        let st = json!({
            "known_targets": {"Mining": ["Coal", "Iron Ore", "x"]},
            "recipe_index": {"t": 1, "items": {"Oak Bow": ["Fletching", "Bow"], "Iron Bar": ["Smithing", "Bars"]}},
            "thief_survey": {"spots": {"Lowtown": [["Thug", 100, 9], ["Craftsman", 95, 13]]}},
            "food": {"Shrimp": [10, 30], "Lobster": [5, 120]}
        });
        assert_eq!(target_options("Mining", std::slice::from_ref(&st))[..7], ["smeltable", "best", "best Ore Vein", "least", "random", "Coal", "Iron Ore"]);
        assert_eq!(target_options("Fletching", std::slice::from_ref(&st)), ["Oak Bow"]);
        assert!(target_options("Thieving", std::slice::from_ref(&st)).ends_with(&["Thug".to_string(), "Craftsman".to_string()]));
        assert_eq!(target_options("Cooking", std::slice::from_ref(&st))[1..3], ["Lobster", "Shrimp"]);
        let opts = target_options("Mining", &[st]);
        assert_eq!(filter_options(&opts, "ore").len(), 2); // "best Ore Vein", "Iron Ore"
    }
}
