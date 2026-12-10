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
use melvor_bot::{Snapshot, StepNote, now};
use serde_json::{Value, json};

use crate::app::semibold;
use crate::settings::{
    self, FIXED_AUTO, Form, Group, Item, KNOWN_BARS, OWN_RULES, PAGES, RotRow, Rule, SKILLS, Val, auto_target,
    filter_options, target_help, target_options,
};
use crate::theme::Theme;

const LABEL_W: f32 = 400.0;
/// Number fields in the rotation and rule rows: one width, so the rows line up.
const NUM: [f32; 2] = [54.0, 28.0];
const ROTATION_HELP: &str = "Untick to skip a step. Target: 'best' = highest unlocked, 'best Tree' or 'best Bush' per kind, \
    'least' = least explored, 'random', 'smeltable' (Mining: the ore for a bar Smithing can make, least in stock first), a \
    name, or 'level 5' (Fletching etc.: train until that level); type to search what the bot has seen. 'for' runs a random \
    time between the two numbers (0 = stay); 'until' runs until the bank holds that many of the target.";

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
    template: String,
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
        let form = Form::from_config(&cfg);
        let template = cfg.get("rotation_template").and_then(Value::as_str).unwrap_or("").to_string();
        Self {
            config,
            states,
            clean: form.clone(),
            form,
            cfg,
            page: 0,
            template,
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
        let titles: Vec<&str> = std::iter::once("Rotation").chain(PAGES.iter().map(|p| p.title)).collect();
        if let Some(i) = titles.iter().position(|t| t.eq_ignore_ascii_case(title)) {
            self.page = i;
        }
    }

    fn reset(&mut self) {
        self.cfg = read_json(&self.config);
        self.form = Form::from_config(&self.cfg);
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
            } else {
                let page = &PAGES[self.page - 1];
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
            let save = egui::Button::new(RichText::new("Save").color(t.on_green).font(semibold(14.0)))
                .fill(if changed { t.green } else { t.green_press })
                .min_size(Vec2::new(96.0, 34.0));
            if ui.add(save).clicked()
                && let Some(a) = self.save(running)
            {
                action = Some(a);
            }
            if ui.add(egui::Button::new("Reset").min_size(Vec2::new(80.0, 34.0))).on_hover_text("Back to the saved settings").clicked() {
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
                let on = self.page == i;
                let text = RichText::new(title).color(if on { t.text } else { t.muted });
                let b = egui::Button::new(text)
                    .fill(if on { t.surface } else { t.bg })
                    .stroke(Stroke::new(1.0, if on { t.tab_line } else { t.border }))
                    .min_size(Vec2::new(0.0, 30.0));
                if ui.add(b).clicked() {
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
                suggest_box(ui, Id::unique(("rule-bar", i)), &mut r.bar, &bars, 160.0, true);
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

    // --- the rotation

    fn rotation_page(&mut self, ui: &mut Ui, t: &Theme, snap: &Snapshot, running: bool) -> Option<Action> {
        let mut action = None;
        ui.label(RichText::new("Rotation").font(semibold(16.0)));
        ui.add(egui::Label::new(RichText::new(ROTATION_HELP).color(t.muted)).wrap());
        ui.add_space(8.0);
        // Templates.
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 32.0), Layout::left_to_right(Align::Center), |ui| {
            ui.label("Template");
            let names = settings::template_names(&self.cfg);
            let r = suggest_box(ui, Id::unique("template"), &mut self.template, &names, 220.0, true);
            r.on_hover_text("Pick a saved rotation, or type a new name and press Save as template");
            if ui.button("Load").clicked() {
                let name = self.template.trim().to_string();
                if let Some(rotation) = settings::template(&self.cfg, &name) {
                    self.form.set_rotation(&rotation);
                    // The loaded rotation takes over at once, also in a running bot.
                    if let Some(cfg) = self.write(true, |c| c["rotation_template"] = json!(name)) {
                        self.flash(&format!("Template {name} loaded"));
                        action = Some(Action::Saved(cfg));
                    }
                } else {
                    self.error = Some(format!("No template called {name:?}."));
                }
            }
            if ui.button("Save as template").clicked() {
                let name = self.template.trim().to_string();
                if name.is_empty() {
                    self.error = Some("Type a name for the template first.".into());
                } else {
                    match self.form.rotation() {
                        Ok(rotation) => {
                            if self
                                .write(false, |c| {
                                    settings::put_template(c, &name, rotation);
                                    c["rotation_template"] = json!(name);
                                })
                                .is_some()
                            {
                                self.flash(&format!("Template {name} saved"));
                            }
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            }
            if ui.button("Duplicate").clicked() {
                let name = match self.template.trim() {
                    "" => "Rotation".to_string(),
                    n => n.to_string(),
                };
                let rotation = settings::template(&self.cfg, &name).map(Ok).unwrap_or_else(|| self.form.rotation());
                match rotation {
                    Ok(rotation) => {
                        let copy = settings::copy_name(&self.cfg, &name);
                        if self.write(false, |c| settings::put_template(c, &copy, rotation)).is_some() {
                            self.flash(&format!("Template {copy} made; change it and press Save as template"));
                            self.template = copy;
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            let known = settings::template(&self.cfg, self.template.trim()).is_some();
            if ui.add_enabled(known, egui::Button::new("Delete")).clicked() {
                self.confirm_delete = true;
            }
        });
        if self.confirm_delete {
            let name = self.template.trim().to_string();
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Delete the template {name:?}? The rotation itself stays.")).color(t.warn_text));
                let yes = egui::Button::new(RichText::new("Delete").color(t.red)).stroke(Stroke::new(1.0, t.red));
                if ui.add(yes).clicked() {
                    if self.write(false, |c| settings::drop_template(c, &name)).is_some() {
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
                    let target = if own {
                        // These choose by their own rules: say so, an empty grey box looked broken.
                        row.target.clear();
                        let mut shown = auto_target(skill).to_string();
                        ui.add_enabled(false, TextEdit::singleline(&mut shown).desired_width(220.0))
                            .on_disabled_hover_text(format!("The bot picks this itself: {}", auto_target(skill)))
                    } else {
                        if OWN_RULES.contains(&skill) && row.target.trim().is_empty() {
                            row.target = "auto".into();
                        }
                        let r = suggest_box(ui, Id::unique(("target", row.uid)), &mut row.target, &options, 220.0, true);
                        let help = target_help(skill);
                        if help.is_empty() { r } else { r.on_hover_text(help) }
                    };
                    let own_rules = OWN_RULES.contains(&skill);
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

/// The bot's note for a row: the step of the bot's rotation with the same skill and target.
fn find_note(snap: &Snapshot, row: &RotRow) -> Option<StepNote> {
    let target = row.target.trim();
    let j = snap.steps.iter().position(|(s, tg, _)| *s == row.skill && (tg == target || (tg.is_empty() && target.starts_with("auto"))))?;
    snap.notes.get(j).cloned().flatten()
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

fn clock(t: f64) -> String {
    Local.timestamp_opt(t as i64, 0).single().map_or(String::new(), |w| w.format("%H:%M").to_string())
}

/// A text box that suggests options under it while it has focus: type to narrow the list, click to pick.
fn suggest_box(ui: &mut Ui, id: Id, text: &mut String, options: &[String], width: f32, enabled: bool) -> egui::Response {
    let resp = ui.add_enabled(enabled, TextEdit::singleline(text).id(id).desired_width(width));
    let popup_id = Popup::default_response_id(&resp);
    if resp.gained_focus() || resp.changed() {
        Popup::open_id(ui.ctx(), popup_id);
    }
    if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        Popup::close_id(ui.ctx(), popup_id);
    }
    let shown = filter_options(options, text);
    if shown.is_empty() || (shown.len() == 1 && *shown[0] == *text) {
        Popup::close_id(ui.ctx(), popup_id);
        return resp;
    }
    let mut picked = None;
    Popup::from_response(&resp)
        .open_memory(None)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(width)
        .show(|ui| {
            ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for o in shown {
                    if ui.add(egui::Button::selectable(o == text, o.as_str())).clicked() {
                        picked = Some(o.clone());
                    }
                }
            });
        });
    if let Some(p) = picked {
        *text = p;
        Popup::close_id(ui.ctx(), popup_id);
    }
    resp
}

fn card(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(t.surface)
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(18, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
}

fn read_json(path: &Path) -> Value {
    melvor_store::load(path).unwrap_or_else(|_| Value::Object(Default::default()))
}
