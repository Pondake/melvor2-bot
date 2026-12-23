//! The Settings tab (Python `_build_settings` and the rotation editor): sub-tabs per subject, the rotation
//! with drag handles, for/until, target boxes that suggest what the bot has seen, templates, and Save /
//! Reset. The form itself is `settings::Form`; this file only draws it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{Local, TimeZone};
use eframe::egui::{
    self, Align, ComboBox, CornerRadius, CursorIcon, DragValue, Frame, Id, Key, Layout, Margin, Popup, PopupCloseBehavior,
    Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
};
use melvor_bot::{Snapshot, StepNote, SupplyNote, now};
use serde_json::{Value, json};

use crate::app::semibold;
use crate::settings::{
    self, FIXED_AUTO, Form, Group, Item, KNOWN_BARS, OWN_RULES, PAGES, RotRow, Rule, SKILLS, Val, auto_target,
    filter_options, target_help, target_options,
};
use crate::stone::{self, Kind};
use crate::theme::Theme;

const LABEL_W: f32 = 400.0;
/// Number fields in the rotation and rule rows: one width, so the rows line up.
const NUM: [f32; 2] = [54.0, 28.0];
const ROTATION_HELP: &str = "Untick to skip a step. Target: 'best' = highest unlocked, 'best Tree' or 'best Bush' per kind, \
    'least' = least explored, 'random', 'smeltable' (Mining: the ore for a bar Smithing can make, least in stock first), a \
    name, or 'level 5' (Fletching etc.: train until that level); type to search what the bot has seen. 'for' runs a random \
    time between the two numbers (0 = stay); 'until' runs until the bank holds that many of the target.";

const POTIONS_HELP: &str = "Keep in stock: an 'all potions' step or supply makes this potion when it runs low. Put on: the \
    bot puts it in its Potion slot (a combat style's potion on that style's loadout when a fight starts). Untick both to \
    leave a potion alone; what is already worn stays on until it is used up.";

const SUPPLIES_HELP: &str = "Items the bank should never run out of. Minimum: under this the item is short. Goal: how many there \
    should be after it is made again. The bot does this by itself, also without a step in the rotation: a short item gets a \
    turn of at most 20 minutes between two steps, until its goal is in. Bars mine their own ore first.";

/// What the window has to do after a frame of the Settings tab.
pub enum Action {
    /// The config was written; a running bot takes it over.
    Saved(Value),
}

pub struct SettingsView {
    config: PathBuf,
    /// The bot's state files (Python and Rust), for the target suggestions.
    states: Vec<PathBuf>,
    pub form: Form,
    /// The form as last loaded or saved, to show unsaved changes.
    clean: Form,
    /// The config as last read from disk (templates, the chosen template).
    cfg: Value,
    pub page: usize,
    /// The template picked in the dropdown (loaded only on Load).
    template: String,
    /// The name being typed for Save as new, while that field is open.
    new_name: Option<String>,
    confirm_delete: bool,
    /// A line after Save, shown until the time given.
    note: (String, f64),
    error: Option<String>,
    /// The row being dragged, and where it would land.
    drag: Option<(usize, usize)>,
    options: BTreeMap<String, Vec<String>>,
    options_at: f64,
}

impl SettingsView {
    pub fn new(config: PathBuf, states: Vec<PathBuf>) -> Self {
        let cfg = read_json(&config);
        let form = load_form(&cfg, &states);
        let template = cfg.get("rotation_template").and_then(Value::as_str).unwrap_or("").to_string();
        Self {
            config,
            states,
            clean: form.clone(),
            form,
            cfg,
            page: 0,
            template,
            new_name: None,
            confirm_delete: false,
            note: (String::new(), 0.0),
            error: None,
            drag: None,
            options: BTreeMap::new(),
            options_at: 0.0,
        }
    }

    /// The sub-tab by its title ("Rotation", "General", ...), for `--page`.
    pub fn select(&mut self, title: &str) {
        let title = if title.eq_ignore_ascii_case(settings::SUPPLIES) { "Rotation" } else { title };
        let titles: Vec<&str> = std::iter::once("Rotation").chain(PAGES.iter().map(|p| p.title)).collect();
        if let Some(i) = titles.iter().position(|t| t.eq_ignore_ascii_case(title)) {
            self.page = i;
        }
    }

    fn reset(&mut self) {
        self.cfg = read_json(&self.config);
        self.form = load_form(&self.cfg, &self.states);
        self.clean = self.form.clone();
        self.error = None;
        self.flash("Reset to the saved settings");
    }

    fn flash(&mut self, text: &str) {
        self.note = (text.to_string(), now() + 4.0);
    }

    /// Write the config: the file as it is on disk now, with the form in it (and `change` applied).
    fn write(&mut self, with_form: bool, change: impl FnOnce(&mut Value)) -> Option<Value> {
        let base = read_json(&self.config);
        let mut cfg = if with_form {
            match self.form.apply(base) {
                Ok(c) => c,
                Err(e) => {
                    self.error = Some(e);
                    return None;
                }
            }
        } else {
            base
        };
        change(&mut cfg);
        // The copy before each save stays as config.prev.json (as in Python): a lost template can be found there.
        if self.config.exists() {
            let _ = std::fs::copy(&self.config, self.config.with_file_name("config.prev.json"));
        }
        if let Err(e) = melvor_store::save(&self.config, &cfg) {
            self.error = Some(format!("Not saved: {e:#}"));
            return None;
        }
        self.error = None;
        self.cfg = cfg.clone();
        if with_form {
            self.clean = self.form.clone();
        }
        Some(cfg)
    }

    /// Upgrades ticked in the Shop tab (`shop.save_for`).
    pub fn saves_for(&self) -> Vec<String> {
        let list = self.cfg.get("shop").and_then(|s| s.get("save_for")).and_then(Value::as_array);
        list.map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
    }

    /// Tick or untick an upgrade: written at once, without unsaved changes in the form.
    pub fn set_save_for(&mut self, key: &str, on: bool) -> Option<Value> {
        let mut list = self.saves_for();
        list.retain(|k| k != key);
        if on {
            list.push(key.to_string());
        }
        self.write(false, |cfg| {
            if let Some(cfg) = cfg.as_object_mut() {
                let shop = cfg.entry("shop").or_insert_with(|| serde_json::json!({}));
                if let Some(shop) = shop.as_object_mut() {
                    shop.insert("save_for".into(), list.into());
                }
            }
        })
    }

    fn save(&mut self, running: bool) -> Option<Action> {
        let want = matches!(self.form.values.get(crate::settings::AUTOSTART), Some(Val::Bool(true)));
        if want != crate::autostart::enabled() {
            if want && crate::autostart::python_enabled() {
                self.error = Some("The Python bot already starts with Windows (its Settings > General): untick it there first.".into());
                return None;
            }
            if let Err(e) = crate::autostart::set_enabled(want) {
                self.error = Some(format!("Could not change the Startup shortcut: {e:#}"));
                return None;
            }
            tracing::info!("autostart {}", if want { "on" } else { "off" });
        }
        let cfg = self.write(true, |_| {})?;
        self.flash(if running { "Saved and applied" } else { "Saved" });
        Some(Action::Saved(cfg))
    }

    fn options(&mut self, skill: &str) -> Vec<String> {
        if now() - self.options_at > 60.0 {
            self.options.clear();
            self.options_at = now();
        }
        if !self.options.contains_key(skill) {
            let states: Vec<Value> = self.states.iter().map(|p| read_json(p.as_path())).collect();
            self.options.insert(skill.to_string(), target_options(skill, &states));
        }
        self.options[skill].clone()
    }

    pub fn ui(&mut self, ui: &mut Ui, t: &Theme, snap: &Snapshot, running: bool) -> Option<Action> {
        let mut action = None;
        self.sub_tabs(ui, t);
        ui.add_space(8.0);
        // The page scrolls; the footer with Save stays in view under it.
        let body_h = (ui.available_height() - 52.0).max(80.0);
        ScrollArea::vertical().id_salt("settings-page").max_height(body_h).auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            if self.page == 0 {
                if let Some(a) = self.rotation_page(ui, t, snap, running) {
                    action = Some(a);
                }
                ui.add_space(22.0);
                self.supplies(ui, t, snap, running);
                ui.add_space(14.0);
            } else {
                let page = &PAGES[self.page - 1];
                if page.title == settings::POTIONS {
                    self.potions(ui, t);
                }
                for group in page.groups {
                    self.group(ui, t, group);
                    if group.title == "Smelting" {
                        self.rules(ui, t);
                    }
                    ui.add_space(14.0);
                }
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let changed = self.form != self.clean;
            if stone::button(ui, "Save", Kind::Go, changed, Vec2::new(96.0, 34.0), t).clicked()
                && let Some(a) = self.save(running)
            {
                action = Some(a);
            }
            if stone::button(ui, "Reset", Kind::Plain, changed, Vec2::new(80.0, 34.0), t).on_hover_text("Back to the saved settings").clicked() {
                self.reset();
            }
            if let Some(e) = &self.error {
                ui.label(RichText::new(e).color(t.red));
            } else if self.note.1 > now() {
                ui.label(RichText::new(&self.note.0).color(t.good_text));
            } else if changed {
                ui.label(RichText::new("Unsaved changes").color(t.warn_text));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("Shared with the Python bot: config.json").color(t.muted))
                    .on_hover_text(self.config.display().to_string());
            });
        });
        action
    }

    fn sub_tabs(&mut self, ui: &mut Ui, t: &Theme) {
        ui.horizontal_wrapped(|ui| {
            let titles = std::iter::once("Rotation").chain(PAGES.iter().map(|p| p.title));
            for (i, title) in titles.enumerate() {
                if stone::tab(ui, title, self.page == i, t).clicked() {
                    self.page = i;
                }
            }
        });
    }

    fn group(&mut self, ui: &mut Ui, t: &Theme, group: &Group) {
        ui.label(RichText::new(group.title).font(semibold(16.0)));
        if !group.note.is_empty() {
            ui.add(egui::Label::new(RichText::new(group.note).color(t.muted)).wrap());
        }
        ui.add_space(4.0);
        card(ui, t, |ui| {
            for item in group.items {
                self.item(ui, t, item);
            }
        });
    }

    fn item(&mut self, ui: &mut Ui, t: &Theme, item: &Item) {
        let row = |ui: &mut Ui, label: &str, add: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(Vec2::new(LABEL_W, 28.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(LABEL_W);
                    ui.add(egui::Label::new(label).wrap());
                });
                ui.add_space(12.0);
                add(ui);
            });
        };
        let values = &mut self.form.values;
        match item {
            Item::Int { path, label, lo, hi, step, .. } | Item::Pct { path, label, lo, hi, step, .. } => {
                if let Some(Val::Int(n)) = values.get_mut(path) {
                    row(ui, label, &mut |ui| {
                        let speed = (*step as f64 * 0.25).max(0.2);
                        ui.add(DragValue::new(n).range(*lo..=*hi).speed(speed).min_decimals(0).max_decimals(0));
                    });
                }
            }
            Item::Bool { path, label, .. } => {
                if let Some(Val::Bool(b)) = values.get_mut(path) {
                    ui.add_space(2.0);
                    ui.checkbox(b, *label);
                    ui.add_space(2.0);
                }
            }
            Item::Text { path, label, .. } | Item::List { path, label } => {
                if let Some(Val::Text(s)) = values.get_mut(path) {
                    let width = if matches!(item, Item::List { .. }) { 300.0 } else { 220.0 };
                    row(ui, label, &mut |ui| {
                        ui.add(TextEdit::singleline(s).desired_width(width));
                    });
                }
            }
            Item::Choice { path, label, options } => {
                if let Some(Val::Text(s)) = values.get_mut(path) {
                    row(ui, label, &mut |ui| {
                        let shown = options.iter().find(|o| o.0 == s).map_or(s.as_str(), |o| o.1).to_string();
                        ComboBox::from_id_salt(*path).selected_text(shown).width(220.0).show_ui(ui, |ui| {
                            for (key, name) in options.iter() {
                                if ui.selectable_label(s == key, *name).clicked() {
                                    *s = key.to_string();
                                }
                            }
                        });
                    });
                }
            }
            Item::Note(text) => {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.add(egui::Label::new(RichText::new(*text).color(t.muted).size(13.0)).wrap());
                });
                ui.add_space(4.0);
            }
        }
    }

    fn rules(&mut self, ui: &mut Ui, t: &Theme) {
        ui.add_space(8.0);
        let mut bars: Vec<String> = KNOWN_BARS.iter().map(|s| s.to_string()).collect();
        for r in &self.form.rules {
            if !bars.contains(&r.bar) && !r.bar.is_empty() {
                bars.push(r.bar.clone());
            }
        }
        let mut remove = None;
        for (i, r) in self.form.rules.iter_mut().enumerate() {
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 32.0), Layout::left_to_right(Align::Center), |ui| {
                suggest_box(ui, Id::unique(("rule-bar", i)), &mut r.bar, &bars, &[], 160.0, true);
                ui.label("from");
                ui.add_sized(NUM, DragValue::new(&mut r.min_ore).range(1..=100_000).speed(10.0));
                ui.label("ore, until");
                ui.add_sized(NUM, DragValue::new(&mut r.until).range(0..=10_000_000).speed(20.0));
                ui.label(RichText::new("bars (0 = no limit)").color(t.muted));
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.form.rules.remove(i);
        }
        ui.add_space(4.0);
        if ui.button("+ Rule").clicked() {
            self.form.rules.push(Rule { bar: "Copper Bar".into(), min_ore: 100, until: 0 });
        }
    }

    /// One row per potion: keep it in stock, put it on. Per category All on / All off.
    fn potions(&mut self, ui: &mut Ui, t: &Theme) {
        ui.label(RichText::new("Potions").font(semibold(16.0)));
        ui.add(egui::Label::new(RichText::new(POTIONS_HELP).color(t.muted)).wrap());
        ui.add_space(8.0);
        let mut groups: Vec<String> = Vec::new();
        for p in &self.form.potions {
            if !groups.contains(&p.group) {
                groups.push(p.group.clone());
            }
        }
        const NAME_W: f32 = 220.0;
        const COL_W: f32 = 120.0;
        let cell = |ui: &mut Ui, w: f32, add: &mut dyn FnMut(&mut Ui)| {
            ui.allocate_ui_with_layout(Vec2::new(w, 28.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(w);
                add(ui);
            });
        };
        for group in groups {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&group).font(semibold(14.0)));
                ui.add_space(12.0);
                for (label, on) in [("All on", true), ("All off", false)] {
                    if ui.button(label).clicked() {
                        for p in self.form.potions.iter_mut().filter(|p| p.group == group) {
                            (p.make, p.equip) = (on, on);
                        }
                    }
                }
            });
            ui.add_space(4.0);
            let rows = &mut self.form.potions;
            card(ui, t, |ui| {
                ui.horizontal(|ui| {
                    for (w, head) in [(NAME_W, "Potion"), (COL_W, "Keep in stock"), (COL_W, "Put on")] {
                        cell(ui, w, &mut |ui| {
                            ui.label(RichText::new(head).color(t.muted).size(13.0));
                        });
                    }
                });
                for p in rows.iter_mut().filter(|p| p.group == group) {
                    ui.horizontal(|ui| {
                        cell(ui, NAME_W, &mut |ui| {
                            ui.label(&p.name);
                        });
                        cell(ui, COL_W, &mut |ui| {
                            ui.checkbox(&mut p.make, "");
                        });
                        cell(ui, COL_W, &mut |ui| {
                            ui.checkbox(&mut p.equip, "");
                        });
                    });
                }
            });
            ui.add_space(12.0);
        }
    }

    /// The supplies list: what is short on top, each row with its stock and what the bot saw of it.
    fn supplies(&mut self, ui: &mut Ui, t: &Theme, snap: &Snapshot, running: bool) {
        ui.label(RichText::new("Supplies").font(semibold(16.0)));
        ui.add(egui::Label::new(RichText::new(SUPPLIES_HELP).color(t.muted)).wrap());
        ui.add_space(8.0);
        let options = self.supply_options();
        let note = |item: &str| snap.supplies.iter().find(|n| n.item.eq_ignore_ascii_case(item.trim())).filter(|_| running);
        let mut order: Vec<usize> = (0..self.form.supplies.len()).collect();
        order.sort_by_key(|i| !note(&self.form.supplies[*i].item).is_some_and(SupplyNote::low));
        const ITEM_W: f32 = 190.0;
        const COL_W: f32 = 84.0;
        let cell = |ui: &mut Ui, w: f32, add: &mut dyn FnMut(&mut Ui)| {
            ui.allocate_ui_with_layout(Vec2::new(w, 30.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(w);
                add(ui);
            });
        };
        if order.is_empty() {
            ui.label(RichText::new("Nothing here yet. Add an item the rotation uses up, such as runes or potions.").color(t.muted));
        } else {
            ui.horizontal(|ui| {
                for (w, head) in [(ITEM_W, "Item"), (COL_W, "Minimum"), (COL_W, "Goal"), (COL_W, "In stock"), (COL_W, "Last gain")] {
                    cell(ui, w, &mut |ui| {
                        ui.label(RichText::new(head).color(t.muted).size(13.0));
                    });
                }
            });
        }
        let mut remove = None;
        for i in order {
            let row = &mut self.form.supplies[i];
            let n = note(&row.item).cloned();
            ui.horizontal(|ui| {
                cell(ui, ITEM_W, &mut |ui| {
                    suggest_box(ui, Id::unique(("supply", row.uid)), &mut row.item, &options, &[], ITEM_W - 8.0, true);
                });
                cell(ui, COL_W, &mut |ui| {
                    ui.add_sized([70.0, 28.0], DragValue::new(&mut row.min).range(1..=10_000_000).speed(5.0));
                });
                cell(ui, COL_W, &mut |ui| {
                    ui.add_sized([70.0, 28.0], DragValue::new(&mut row.goal).range(1..=10_000_000).speed(20.0));
                });
                let (stock, colour, gain) = match &n {
                    Some(n) => (
                        n.have.map_or("?".to_string(), |h| h.to_string()),
                        if n.low() { t.red } else { t.text },
                        if n.rose_at > 0.0 { format!("+{} {}", n.rose_by, when(n.rose_at)) } else { "none yet".into() },
                    ),
                    None => ("-".to_string(), t.muted, "-".to_string()),
                };
                cell(ui, COL_W, &mut |ui| {
                    let label = ui.label(RichText::new(&stock).color(colour));
                    if let Some(source) = n.as_ref().and_then(|n| n.source.as_ref()) {
                        label.on_hover_text(format!("The bot makes it with {source}"));
                    }
                });
                cell(ui, COL_W + 30.0, &mut |ui| {
                    ui.label(RichText::new(&gain).color(t.muted));
                });
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
            });
            // What needs attention, under its row.
            let turn = n.as_ref().and_then(|n| supply_turn_text(n, snap));
            if let Some((text, now)) = turn {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(RichText::new(text).color(if now { t.good_text } else { t.muted }).size(13.0));
                });
            }
            if let Some(text) = n.as_ref().and_then(supply_remark) {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(RichText::new(text).color(t.warn_text).size(13.0)).wrap());
                });
                ui.add_space(4.0);
            }
        }
        if let Some(i) = remove {
            self.form.supplies.remove(i);
        }
        ui.add_space(6.0);
        if ui.button("+ Item").clicked() {
            self.form.add_supply();
        }
        if !running && !self.form.supplies.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Stock shows while the bot runs.").color(t.muted));
        }
    }

    fn supply_options(&mut self) -> Vec<String> {
        // Kept with the target options, which empty every minute.
        if now() - self.options_at > 60.0 {
            self.options.clear();
            self.options_at = now();
        }
        if !self.options.contains_key(settings::SUPPLIES) {
            let states: Vec<Value> = self.states.iter().map(|p| read_json(p.as_path())).collect();
            self.options.insert(settings::SUPPLIES.to_string(), settings::supply_options(&states));
        }
        self.options[settings::SUPPLIES].clone()
    }

    // --- the rotation

    fn rotation_page(&mut self, ui: &mut Ui, t: &Theme, snap: &Snapshot, running: bool) -> Option<Action> {
        let mut action = None;
        ui.label(RichText::new("Rotation").font(semibold(16.0)));
        ui.add(egui::Label::new(RichText::new(ROTATION_HELP).color(t.muted)).wrap());
        ui.add_space(8.0);
        // Templates. A dropdown picks one and nothing happens until Load: in Python the pick loaded at once,
        // and the typed-name box hid every other template as soon as one name was in it.
        let names = settings::template_names(&self.cfg);
        if !self.template.is_empty() && !names.contains(&self.template) {
            self.template.clear();
        }
        let in_use = self.cfg.get("rotation_template").and_then(Value::as_str).unwrap_or("").to_string();
        let current = self.form.rotation().ok();
        let same = |name: &str| settings::template(&self.cfg, name).is_some_and(|r| current.as_ref() == Some(&r));
        let picked = self.template.clone();
        let (picked_same, in_use_same) = (same(&picked), same(&in_use));
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 32.0), Layout::left_to_right(Align::Center), |ui| {
            ui.label("Template");
            let shown = if picked.is_empty() { "Choose a template" } else { picked.as_str() };
            ComboBox::from_id_salt("template-pick").selected_text(shown).width(220.0).show_ui(ui, |ui| {
                if names.is_empty() {
                    ui.label(RichText::new("No templates yet: save the rotation below as one").color(t.muted));
                }
                for n in &names {
                    let label = if *n == in_use { format!("{n}  (in use)") } else { n.clone() };
                    ui.selectable_value(&mut self.template, n.clone(), label);
                }
            });
            let can_load = !picked.is_empty() && !picked_same;
            let load = ui
                .add_enabled(can_load, egui::Button::new("Load"))
                .on_hover_text(format!("Replace the rotation below with {shown}"))
                .on_disabled_hover_text(if picked.is_empty() { "Choose a template first" } else { "The rotation below is already this template" });
            if load.clicked()
                && let Some(rotation) = settings::template(&self.cfg, &picked)
            {
                self.form.set_rotation(&rotation);
                // The loaded rotation takes over at once, also in a running bot.
                if let Some(cfg) = self.write(true, |c| c["rotation_template"] = json!(picked)) {
                    self.flash(&format!("Template {picked} loaded"));
                    action = Some(Action::Saved(cfg));
                }
            }
            let can_save = !picked.is_empty() && current.is_some() && !picked_same;
            let save = ui
                .add_enabled(can_save, egui::Button::new("Save"))
                .on_hover_text(format!("Store the rotation below in {shown}"))
                .on_disabled_hover_text(if picked.is_empty() { "Choose a template first, or use Save as new" } else { "Nothing changed" });
            if save.clicked()
                && let Some(rotation) = current.clone()
                && self
                    .write(false, |c| {
                        settings::put_template(c, &picked, rotation);
                        c["rotation_template"] = json!(picked);
                    })
                    .is_some()
            {
                self.flash(&format!("Template {picked} saved"));
            }
            if ui.button("Save as new").on_hover_text("Store the rotation below under a new name").clicked() {
                self.new_name = Some(String::new());
                self.confirm_delete = false;
            }
            if ui.add_enabled(!picked.is_empty(), egui::Button::new("Duplicate")).clicked()
                && let Some(rotation) = settings::template(&self.cfg, &picked)
            {
                let copy = settings::copy_name(&self.cfg, &picked);
                if self.write(false, |c| settings::put_template(c, &copy, rotation)).is_some() {
                    self.flash(&format!("Template {copy} made"));
                    self.template = copy;
                }
            }
            if ui.add_enabled(!picked.is_empty(), egui::Button::new("Delete")).clicked() {
                self.confirm_delete = true;
                self.new_name = None;
            }
        });
        // What the rotation below is: a template as saved, a changed one, or none.
        let state = match (in_use.is_empty(), in_use_same) {
            (true, _) => "The rotation below is not saved as a template.".to_string(),
            (false, true) => format!("The rotation below is the template {in_use}."),
            (false, false) => format!("The rotation below started from {in_use} and has changed since."),
        };
        ui.label(RichText::new(state).color(t.muted));
        if let Some(mut name) = self.new_name.take() {
            let mut keep = true;
            ui.horizontal(|ui| {
                ui.label("New template name");
                let r = ui.add(TextEdit::singleline(&mut name).desired_width(220.0).hint_text("e.g. Mining + smith"));
                if !r.has_focus() && name.is_empty() {
                    r.request_focus();
                }
                let trimmed = name.trim().to_string();
                let taken = names.contains(&trimmed);
                let ok = !trimmed.is_empty() && !taken && current.is_some();
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let save = ui.add_enabled(ok, egui::Button::new("Save")).on_disabled_hover_text(if taken {
                    "A template has this name: pick it in the list and press Save to overwrite it"
                } else {
                    "Type a name first"
                });
                if (save.clicked() || (enter && ok))
                    && let Some(rotation) = current.clone()
                    && self
                        .write(false, |c| {
                            settings::put_template(c, &trimmed, rotation);
                            c["rotation_template"] = json!(trimmed);
                        })
                        .is_some()
                {
                    self.flash(&format!("Template {trimmed} saved"));
                    self.template = trimmed.clone();
                    keep = false;
                }
                if taken {
                    ui.label(RichText::new("That name is taken").color(t.warn_text));
                }
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
            });
            if keep {
                self.new_name = Some(name);
            }
        }
        if self.confirm_delete {
            let name = picked.clone();
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Delete the template {name:?}? The rotation itself stays.")).color(t.warn_text));
                let yes = egui::Button::new(RichText::new("Delete").color(t.red)).stroke(Stroke::new(1.0, t.red));
                if ui.add(yes).clicked() {
                    if self
                        .write(false, |c| {
                            settings::drop_template(c, &name);
                            if c.get("rotation_template").and_then(Value::as_str) == Some(name.as_str()) {
                                c["rotation_template"] = json!("");
                            }
                        })
                        .is_some()
                    {
                        self.flash(&format!("Template {name} deleted"));
                        self.template.clear();
                    }
                    self.confirm_delete = false;
                }
                if ui.button("Keep it").clicked() {
                    self.confirm_delete = false;
                }
            });
        }
        ui.add_space(10.0);
        self.rows(ui, t, snap, running);
        ui.add_space(6.0);
        if ui.button("+ Activity").clicked() {
            self.form.add_row();
        }
        action
    }

    fn rows(&mut self, ui: &mut Ui, t: &Theme, snap: &Snapshot, running: bool) {
        let n = self.form.rows.len();
        let mut rects: Vec<Rect> = Vec::with_capacity(n);
        let mut remove = None;
        let mut moved: Option<(usize, usize)> = None;
        let mut drag_started = None;
        let mut drag_stopped = false;
        for i in 0..n {
            let skill = self.form.rows[i].skill.clone();
            let options = if FIXED_AUTO.contains(&skill.as_str()) { Vec::new() } else { self.options(&skill) };
            let note = if running { find_note(snap, &self.form.rows[i]) } else { None };
            let row = &mut self.form.rows[i];
            let dragged = self.drag.is_some_and(|d| d.0 == i);
            let fill = if dragged { t.hover } else { t.bg };
            let inner = Frame::new().fill(fill).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(4, 2)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Drag handle: drag the row to where it should go; Up/Down keys on the focused handle move it.
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 30.0), Sense::hover());
                    let grip = ui.interact(rect, Id::unique(("grip", row.uid)), Sense::click_and_drag());
                    let grip = grip.on_hover_cursor(CursorIcon::Grab).on_hover_text("Drag to move this step (or focus it and use the arrow keys)");
                    if grip.clicked() || grip.drag_started() {
                        grip.request_focus();
                    }
                    if grip.drag_started() {
                        drag_started = Some(i);
                    }
                    if grip.dragged() {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    }
                    if grip.drag_stopped() {
                        drag_stopped = true;
                    }
                    if grip.has_focus() {
                        if ui.input(|inp| inp.key_pressed(Key::ArrowUp)) && i > 0 {
                            moved = Some((i, i - 1));
                        }
                        if ui.input(|inp| inp.key_pressed(Key::ArrowDown)) && i + 1 < n {
                            moved = Some((i, i + 1));
                        }
                        ui.painter().rect_stroke(rect, 3.0, Stroke::new(2.0, t.focus), egui::StrokeKind::Inside);
                    }
                    let dot = if grip.hovered() || dragged { t.text } else { t.muted };
                    for dx in [-3.0, 3.0] {
                        for dy in [-6.0, 0.0, 6.0] {
                            ui.painter().circle_filled(rect.center() + Vec2::new(dx, dy), 1.6, dot);
                        }
                    }
                    let check = ui.checkbox(&mut row.on, format!("{}.", i + 1)).on_hover_text("Untick to skip this step");
                    ComboBox::from_id_salt(("skill", row.uid)).selected_text(&row.skill).width(130.0).show_ui(ui, |ui| {
                        for s in SKILLS {
                            if ui.selectable_label(row.skill == *s, *s).clicked() && row.skill != *s {
                                row.skill = s.to_string();
                                row.target = if settings::NO_TARGET.contains(s) { String::new() } else { "best".into() };
                            }
                        }
                    });
                    let skill = row.skill.as_str();
                    let own = FIXED_AUTO.contains(&skill);
                    let target = if skill == "Combat" {
                        // The style decides the loadout, the weapon and (Magic) the spell.
                        row.target.clear();
                        let style = row.extra.get("loadout").and_then(Value::as_str).unwrap_or("Melee").to_string();
                        let mut pick = style.clone();
                        let r = ComboBox::from_id_salt(("style", row.uid))
                            .selected_text(combat_style_label(&style))
                            .width(220.0)
                            .show_ui(ui, |ui| {
                                for s in ["Melee", "Ranged", "Magic"] {
                                    ui.selectable_value(&mut pick, s.to_string(), combat_style_label(s));
                                }
                            })
                            .response
                            .on_hover_text(
                                "Combat style: Melee follows the Slayer task; Ranged and Magic fight the fixed monster                                  (Settings > Combat). Magic picks the best spell it has runes for and puts on a staff or wand.",
                            );
                        if pick != style {
                            if pick == "Melee" {
                                row.extra.remove("loadout");
                            } else {
                                row.extra.insert("loadout".into(), json!(pick));
                            }
                        }
                        r
                    } else if own {
                        // These choose by their own rules: say so, an empty grey box looked broken.
                        row.target.clear();
                        let mut shown = auto_target(skill).to_string();
                        ui.add_enabled(false, TextEdit::singleline(&mut shown).desired_width(220.0))
                            .on_disabled_hover_text(format!("The bot picks this itself: {}", auto_target(skill)))
                    } else {
                        if OWN_RULES.contains(&skill) && row.target.trim().is_empty() {
                            row.target = "auto".into();
                        }
                        let r = suggest_box(ui, Id::unique(("target", row.uid)), &mut row.target, &options, settings::keywords(skill), 220.0, true);
                        let help = target_help(skill);
                        if help.is_empty() { r } else { r.on_hover_text(help) }
                    };
                    let own_rules = !settings::until_allowed(skill, &row.target);
                    let mode_text = if row.until_mode && !own_rules { "until" } else { "for" };
                    let mode = ui
                        .add_enabled(!own_rules, egui::Button::new(mode_text).min_size(Vec2::new(56.0, 0.0)))
                        .on_hover_text(if row.until_mode {
                            "Runs until the bank holds this many of the target (click for a time)"
                        } else {
                            "Runs for a random time between the two numbers (click to run until a count)"
                        });
                    if mode.clicked() {
                        row.until_mode = !row.until_mode;
                        row.mine = row.can_mine(); // the usual wish for a stock of bars; the line under the row unticks it
                    }
                    // The amount fields take one width in both modes, so the next controls line up.
                    let x0 = ui.cursor().left();
                    {
                        if row.until_mode && !own_rules {
                            ui.add_sized(NUM, DragValue::new(&mut row.until).range(1..=10_000_000).speed(25.0));
                            ui.label("in the bank");
                        } else {
                            ui.add_sized(NUM, DragValue::new(&mut row.lo).range(0..=600).speed(0.5));
                            ui.label("to");
                            ui.add_sized(NUM, DragValue::new(&mut row.hi).range(0..=600).speed(0.5));
                            ui.label("min");
                        }
                    }
                    ui.add_space((x0 + 200.0 - ui.cursor().left()).max(0.0));
                    if row.skill == "Smithing" {
                        ui.add_enabled(!row.until_mode, egui::Checkbox::new(&mut row.anvil, "Anvil")).on_hover_text(
                            "Sacrificial Anvil: what is made is destroyed for its sale value, with a chance of 1.1x xp or \
                             1.1x value. Only for pure xp; never with 'until' (those items are wanted).",
                        );
                    }
                    if ui.add_enabled(n > 1, egui::Button::new("Remove")).clicked() {
                        remove = Some(i);
                    }
                    // What the bot knows about this step: progress, or why it was skipped.
                    if let Some(note) = note {
                        let (short, colour) = note_text(&note);
                        let full = match note.skipped_at {
                            Some(at) => format!("skipped {}: {}", clock(at), note.text),
                            None => note.text.clone(),
                        };
                        ui.add_space(6.0);
                        ui.label(RichText::new(short).color(if note.done { t.good_text } else { colour.unwrap_or(t.muted) })).on_hover_text(full);
                        if note.done {
                            // A step done for good: a thin line through number, skill and target; the controls stay usable.
                            let (x0, x1) = (check.rect.left(), target.rect.right());
                            let y = check.rect.center().y;
                            ui.painter().hline(x0..=x1, y, Stroke::new(2.0, t.muted));
                        }
                    }
                });
                // The ore of a bar row, as a line of its own under it: it moves and goes with the row.
                if row.can_mine() {
                    let feed = find_step(snap, row).filter(|_| running).and_then(|j| snap.feeds.get(j).cloned().flatten());
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(44.0, 30.0), Sense::hover());
                        let line = Stroke::new(2.0, t.muted);
                        let (x, y) = (rect.left() + 32.0, rect.center().y);
                        ui.painter().vline(x, rect.top()..=y, line);
                        ui.painter().hline(x..=rect.right(), y, line);
                        ui.checkbox(&mut row.mine, "Mine the ore for these bars first").on_hover_text(
                            "Mines what the bars still short need, right before smelting them. An ore row of its own comes on \
                             top: 50 bars and a row with 100 ore make 150 ore, and the 100 stay. Armour and repairs may use \
                             these bars; the next round makes them again.",
                        );
                        if row.mine && let Some(text) = feed {
                            ui.label(RichText::new(text).color(t.muted));
                        }
                    });
                }
            });
            rects.push(inner.response.rect);
        }
        if let Some(i) = drag_started {
            self.drag = Some((i, i));
        }
        // Where a dragged row lands: before the first row whose middle is below the pointer.
        if let Some((from, _)) = self.drag
            && let Some(pos) = ui.ctx().pointer_interact_pos()
        {
            let to = rects.iter().position(|r| pos.y < r.center().y).unwrap_or(rects.len());
            self.drag = Some((from, to));
            if let (Some(first), Some(last)) = (rects.first(), rects.last()) {
                let y = if to < rects.len() { rects[to].top() - 1.0 } else { last.bottom() + 1.0 };
                ui.painter().hline(first.left()..=first.right().max(last.right()), y, Stroke::new(3.0, t.tab_line));
            }
        }
        if drag_stopped && let Some((from, mut to)) = self.drag.take() {
            if to > from {
                to -= 1; // the row leaves its old place first
            }
            if to != from {
                moved = Some((from, to));
            }
        }
        if let Some((from, to)) = moved {
            let row = self.form.rows.remove(from);
            let uid = row.uid;
            self.form.rows.insert(to, row);
            ui.memory_mut(|m| m.request_focus(Id::unique(("grip", uid))));
        }
        if let Some(i) = remove {
            self.form.rows.remove(i);
        }
    }
}

/// The bot's note for a row.
fn find_note(snap: &Snapshot, row: &RotRow) -> Option<StepNote> {
    snap.notes.get(find_step(snap, row)?).cloned().flatten()
}

/// The step of the bot's rotation with the same skill and target as a row.
fn find_step(snap: &Snapshot, row: &RotRow) -> Option<usize> {
    let style = row.extra.get("loadout").and_then(Value::as_str).filter(|s| row.skill == "Combat" && *s != "Melee");
    let target = style.unwrap_or(row.target.trim());
    snap.steps.iter().position(|(s, tg, _)| *s == row.skill && (tg == target || (tg.is_empty() && target.starts_with("auto"))))
}

/// Short text for the row (the full text is the tooltip): the rows are already wide.
fn note_text(note: &StepNote) -> (String, Option<egui::Color32>) {
    if note.done {
        let rest = note.text.split_once(':').map_or(note.text.as_str(), |(_, r)| r.trim());
        let text = if note.text.contains(':') { format!("done {rest}") } else { format!("done: {}", note.text) };
        return (text, None);
    }
    match note.skipped_at {
        Some(at) => (format!("skipped {}", clock(at)), None),
        None => (note.text.clone(), None),
    }
}

/// What the bot does about a supply, and whether that is now.
fn supply_turn_text(n: &SupplyNote, snap: &Snapshot) -> Option<(String, bool)> {
    if snap.supply.as_ref().is_some_and(|s| s.item == n.item) {
        return Some(("Being made now.".into(), true));
    }
    if !n.filling || n.source.is_none() {
        return None;
    }
    let text = if !n.lacks.is_empty() {
        format!("Waits for {}.", n.lacks.join(" and "))
    } else if n.rest_until > now() {
        format!("Its last turn brought nothing in. Again after {}.", when(n.rest_until))
    } else if snap.next_supply.as_ref() == Some(&n.item) {
        "Gets its turn after the current step.".into()
    } else {
        "Waits for its turn.".into()
    };
    Some((text, false))
}

/// What needs attention about a supply, for the line under its row.
fn supply_remark(n: &SupplyNote) -> Option<String> {
    let mut parts = Vec::new();
    if !n.low_kinds.is_empty() {
        parts.push(format!("Short: {}.", n.low_kinds.join(", ")));
    }
    if n.source.is_none() {
        parts.push("The bot does not know how to make this.".into());
    }
    if n.fails > 0 {
        let turns = if n.fails == 1 { "The last turn".to_string() } else { format!("The last {} turns", n.fails) };
        parts.push(format!("{turns} of {} brought nothing in.", n.source.as_deref().unwrap_or("its step")));
    }
    if n.starved > 0 {
        parts.push(format!("A step was skipped for want of it {}x.", n.starved));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// "17:42" today, "14 Dec" before.
fn when(t: f64) -> String {
    let Some(w) = Local.timestamp_opt(t as i64, 0).single() else { return String::new() };
    let today = w.date_naive() == Local::now().date_naive();
    w.format(if today { "%H:%M" } else { "%e %b" }).to_string()
}

fn clock(t: f64) -> String {
    Local.timestamp_opt(t as i64, 0).single().map_or(String::new(), |w| w.format("%H:%M").to_string())
}

/// A text box that suggests options under it while it has focus: type to narrow the list, click to pick.
/// A text box with a list of options under it. `rules` are the options that let the bot choose ("best",
/// "random"): with any, the list has two groups, those and the fixed names.
fn suggest_box(ui: &mut Ui, id: Id, text: &mut String, options: &[String], rules: &[&str], width: f32, enabled: bool) -> egui::Response {
    let resp = ui.add_enabled(enabled, TextEdit::singleline(text).id(id).desired_width(width));
    let popup_id = Popup::default_response_id(&resp);
    // Opening the box shows every option (the current one marked); only typing filters. A filter on the
    // text already in the box left "best" with just "best", "best Tree" and "best Bush".
    let typed_id = id.with("typed");
    let just_opened = resp.gained_focus();
    if just_opened {
        ui.data_mut(|d| d.insert_temp(typed_id, false));
        Popup::open_id(ui.ctx(), popup_id);
    }
    if resp.changed() {
        ui.data_mut(|d| d.insert_temp(typed_id, true));
        Popup::open_id(ui.ctx(), popup_id);
    }
    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        Popup::close_id(ui.ctx(), popup_id);
    }
    let typed = ui.data(|d| d.get_temp::<bool>(typed_id)).unwrap_or(false);
    let shown = if typed { filter_options(options, text) } else { options.iter().collect() };
    if shown.is_empty() {
        Popup::close_id(ui.ctx(), popup_id);
        return resp;
    }
    let mut picked = None;
    Popup::from_response(&resp)
        .open_memory(None)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.set_min_width(width - 16.0);
            ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                let is_rule = |o: &str| rules.contains(&o);
                let (choose, rest): (Vec<&String>, Vec<&String>) = shown.into_iter().partition(|o| is_rule(o));
                // Fish (Fishing: "Raw Shrimp") under a heading of their own, below the spots.
                let (fish, fixed): (Vec<&String>, Vec<&String>) = rest.into_iter().partition(|o| o.starts_with("Raw "));
                let grouped = !rules.is_empty();
                let head = |ui: &mut Ui, text: &str| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(text).size(12.5).color(ui.visuals().weak_text_color()));
                };
                for (n, o) in choose.iter().chain(fixed.iter()).chain(fish.iter()).enumerate() {
                    if grouped && n == 0 && !choose.is_empty() {
                        head(ui, "The bot chooses");
                    }
                    if grouped && n == choose.len() && !fixed.is_empty() {
                        if n > 0 {
                            ui.separator();
                        }
                        head(ui, "A fixed target");
                    }
                    if grouped && !fish.is_empty() && n == choose.len() + fixed.len() {
                        if n > 0 {
                            ui.separator();
                        }
                        head(ui, "A fish (until counts the raw fish)");
                    }
                    let o: &String = o;
                    let item = ui.add(egui::Button::selectable(o == text, o.as_str()).min_size(Vec2::new(width - 28.0, 0.0)));
                    if o == text && just_opened {
                        item.scroll_to_me(None); // once, or the list could not be scrolled
                    }
                    if item.clicked() {
                        picked = Some(o.clone());
                    }
                }
            });
        });
    if let Some(p) = picked {
        *text = p;
        ui.data_mut(|d| d.insert_temp(typed_id, false));
        Popup::close_id(ui.ctx(), popup_id);
    }
    resp
}

fn card(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui)) {
    let seed = ui.next_auto_id().value();
    stone::card(ui, t, seed, add);
}

/// The form for `cfg`, with a row for every potion the bot has seen.
fn load_form(cfg: &Value, states: &[PathBuf]) -> Form {
    let mut form = Form::from_config(cfg);
    let states: Vec<Value> = states.iter().map(|p| read_json(p)).collect();
    form.add_known_potions(&settings::potion_options(&states));
    form
}

fn read_json(path: &Path) -> Value {
    melvor_store::load(path).unwrap_or_else(|_| Value::Object(Default::default()))
}

/// What a Combat row's style box shows.
fn combat_style_label(style: &str) -> &'static str {
    match style {
        "Ranged" => "Ranged: fixed monster",
        "Magic" => "Magic: best spell, fixed monster",
        _ => "Melee: Slayer task",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tick_in_the_shop_tab_is_kept() {
        let dir = std::env::temp_dir().join(format!("melvor-save-for-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"shop": {"keep_gold": 5000}, "rotation": [{"skill": "Mining", "minutes": 10}], "other": 1}"#).unwrap();
        let mut v = SettingsView::new(path.clone(), Vec::new());
        assert!(v.saves_for().is_empty());
        let cfg = v.set_save_for("Mining|Big Pickaxe|None|None", true).unwrap();
        assert_eq!(cfg["shop"], serde_json::json!({"keep_gold": 5000, "save_for": ["Mining|Big Pickaxe|None|None"]}));
        assert_eq!(cfg["other"], 1);
        // Saving the settings afterwards does not lose the tick.
        assert!(v.write(true, |_| {}).is_some(), "{:?}", v.error);
        assert_eq!(read_json(&path)["shop"]["save_for"], cfg["shop"]["save_for"]);
        v.set_save_for("Mining|Big Pickaxe|None|None", false).unwrap();
        assert!(SettingsView::new(path, Vec::new()).saves_for().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
