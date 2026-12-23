//! The window (`App` in `bot/gui.py`): left the state, the controls and the status card; right the journal,
//! the settings (`settings_view`) and the technical log. The bot runs on a thread of its own and publishes a `Snapshot` after every tick;
//! the window only reads that and sets the `Controls` flags.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use chrono::{Local, TimeZone};
use eframe::egui::{
    self, Align, Color32, ComboBox, CornerRadius, FontData, FontFamily, FontId, Frame, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};
use eframe::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use melvor_bot::view::Tone;

use crate::stone::{self, Kind};
use melvor_bot::{Bot, Controls, Event, RustState, Snapshot, hotkeys, now};
use melvor_game::Game;
use melvor_window::{GameWindow, guard};
use tracing::{error, info};

use crate::settings_view::{Action, SettingsView};
use crate::theme::{self, Theme};
use crate::{Args, LogBuf};

const LEFT_W: f32 = 440.0; // the column with the controls and the status card
const OUTER_PAD: i8 = 16;
const COL_GAP: f32 = 16.0;

/// Journal: event kind -> label.
fn kind_label(kind: &str) -> &str {
    match kind {
        "activity" => "Activity",
        "sold" => "Sold",
        "bought" => "Bought",
        "loot" => "Received",
        "farm" => "Farming",
        "open" => "Opened",
        "level" => "Level",
        "smelt" => "Smelting",
        "gear" => "Gear",
        "skip" => "Skipped",
        "warn" => "Warning",
        "slayer" => "Slayer",
        "gold" => "Gold",
        "game" => "Game",
        "learn" => "Learned",
        "supply" => "Supplies",
        other => other,
    }
}

/// Journal filter: label and the kinds it shows (empty = all).
const FILTERS: [(&str, &[&str]); 5] = [
    ("All", &[]),
    ("Sold, bought and gold", &["sold", "bought", "gold"]),
    ("Received and opened", &["loot", "open", "farm", "learn"]),
    ("Activity and levels", &["activity", "supply", "level", "smelt", "gear", "slayer", "game"]),
    ("Skipped and warnings", &["skip", "warn"]),
];

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Journal,
    Shop,
    Ores,
    Settings,
    Log,
}

pub struct App {
    t: Theme,
    args: Args,
    log: LogBuf,
    ctl: Arc<Controls>,
    view: Arc<Mutex<Snapshot>>,
    worker: Option<JoinHandle<()>>,
    /// Why the last Start did not lead to a running bot.
    problem: Arc<Mutex<Option<String>>>,
    dry_run: bool,
    /// The journal of the state file, shown before the bot runs.
    saved_events: Vec<Event>,
    /// The "Action for you" of the last run, shown until the bot is started.
    saved_action: Option<String>,
    tab: Tab,
    filter: usize,
    /// `--screenshot`: frames drawn so far, and whether the picture was asked for.
    shot_frames: u32,
    shot_asked: bool,
    settings: SettingsView,
    /// A saved config for the running bot (`Bot::update_config`).
    inbox: Arc<Mutex<Option<melvor_store::Config>>>,
    /// The right panel folded away (the window narrows to the left column), kept in `config.json` > `rust_gui`
    /// (not Python's `gui`: with both windows open and docked they would fight over the same place).
    folded: bool,
    /// The magnet: docked left of the game, as tall as it (`melvor_window::dock`), kept like `folded`.
    docked: bool,
    /// The width to go back to when the panel unfolds.
    unfolded_w: f32,
    /// The window size limits and fold state still have to be sent (first frame, after a toggle).
    layout_due: bool,
    docker: melvor_window::dock::Docker,
    /// This window's handle (for the magnet), found once.
    me: Option<isize>,
    dock_at: f64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Args, log: LogBuf) -> Self {
        let cfg: Option<melvor_store::Config> = melvor_store::load(&args.config).ok();
        let name = cfg
            .as_ref()
            .and_then(|c| c.rest.get("gui"))
            .and_then(|g| g.get("theme"))
            .and_then(|v| v.as_str())
            .unwrap_or("game")
            .to_string();
        let gui_flag = |key: &str| {
            cfg.as_ref().and_then(|c| c.rest.get("rust_gui")).and_then(|g| g.get(key)).and_then(|v| v.as_bool()).unwrap_or(false)
        };
        let (folded, docked) = (gui_flag("folded"), gui_flag("docked"));
        let t = theme::by_name(&name);
        theme::apply(&cc.egui_ctx, &t);
        load_fonts(&cc.egui_ctx);
        let saved: Option<RustState> = melvor_store::load(&args.state).ok();
        let ctl = Arc::new(Controls::default());
        hotkeys(ctl.clone());
        // Target suggestions come from what either bot has seen.
        let python_state = args.state.with_file_name("state.json");
        let mut settings = SettingsView::new(args.config.clone(), vec![python_state, args.state.clone()]);
        let tab = match args.tab.as_deref() {
            Some("settings") => Tab::Settings,
            Some("log") => Tab::Log,
            Some("shop") => Tab::Shop,
            Some("ores") => Tab::Ores,
            _ => Tab::Journal,
        };
        if let Some(page) = &args.page {
            settings.select(page);
        }
        let mut app = App {
            t,
            dry_run: args.dry_run,
            args,
            log,
            ctl,
            view: Default::default(),
            worker: None,
            problem: Default::default(),
            saved_action: saved.as_ref().and_then(|s| s.user_action.clone()),
            saved_events: saved.map(|s| s.events).unwrap_or_default(),
            tab,
            filter: 0,
            shot_frames: 0,
            shot_asked: false,
            settings,
            inbox: Default::default(),
            folded,
            docked,
            unfolded_w: 1340.0,
            layout_due: folded || docked,
            docker: Default::default(),
            me: None,
            dock_at: 0.0,
        };
        if app.args.start && app.args.screenshot.is_none() {
            app.start();
        }
        app
    }

    fn running(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }

    fn start(&mut self) {
        if self.running() {
            return;
        }
        *self.problem.lock().unwrap() = None;
        if let Some(other) = guard::other_bot() {
            *self.problem.lock().unwrap() = Some(format!("Another bot is running ({other}). Stop it first."));
            return;
        }
        self.ctl.stop.store(false, Ordering::SeqCst);
        self.ctl.paused.store(false, Ordering::SeqCst);
        self.ctl.skip.store(false, Ordering::SeqCst);
        self.ctl.choose_crops.store(false, Ordering::SeqCst);
        let (ctl, view, problem, inbox) = (self.ctl.clone(), self.view.clone(), self.problem.clone(), self.inbox.clone());
        let (config, state, dry) = (self.args.config.clone(), self.args.state.clone(), self.dry_run);
        self.worker = Some(std::thread::spawn(move || {
            let run = || -> anyhow::Result<()> {
                let _one = guard::claim()?; // never two bots on the game
                let cfg: melvor_store::Config = melvor_store::load(&config)?;
                if cfg.rotation.is_empty() {
                    anyhow::bail!("{} has no rotation", config.display());
                }
                let mut g = Game::new(GameWindow::default())?;
                g.dry_run = dry;
                g.logs_dir = Some(melvor_store::data_dir().join("logs"));
                let mut bot = Bot::new(g, cfg, ctl, Some(state));
                bot.view = view;
                bot.inbox = inbox;
                info!("Rust bot started from the window{}", if dry { " (dry run)" } else { "" });
                bot.publish();
                bot.run(0);
                Ok(())
            };
            if let Err(e) = run() {
                error!("bot not started: {e:#}");
                *problem.lock().unwrap() = Some(format!("{e:#}"));
            }
        }));
    }

    fn stop(&mut self) {
        self.ctl.stop.store(true, Ordering::SeqCst);
    }

    /// State name and the one-line detail under it.
    fn state_text(&self, snap: &Snapshot) -> (&'static str, String, Color32) {
        let t = &self.t;
        if !self.running() {
            if let Some(p) = self.problem.lock().unwrap().clone() {
                return ("Not started", p, t.red);
            }
            if snap.skill.as_deref() == Some("Thieving") {
                let warn = "Warning: Thieving keeps running and the bot is not watching your HP. Start the bot or \
                            stop Thieving in the game.";
                return ("Stopped", warn.into(), t.amber);
            }
            let detail = if snap.state.is_empty() { "Press Start." } else { "Stopped. Press Start to continue." };
            return ("Stopped", detail.into(), t.grey);
        }
        if self.ctl.stop.load(Ordering::SeqCst) {
            return ("Stopping", "Finishing the current step.".into(), t.grey);
        }
        if self.ctl.paused.load(Ordering::SeqCst) {
            return ("Paused", "Click what you want in the game. Resume with the button or Ctrl+Alt+P.".into(), t.amber);
        }
        match snap.state.as_str() {
            "Yielding" => (
                "You are playing",
                "The bot stands back while you use the game and carries on once you leave it alone.".into(),
                t.focus,
            ),
            "Waiting" => ("Waiting", "The game window cannot be read right now; the bot tries again.".into(), t.amber),
            "" | "Starting" => ("Starting", "Reading the game.".into(), t.grey),
            _ => {
                let step = match &snap.supply {
                    Some(s) => format!("Filling supplies: {}", s.item),
                    None if snap.started_at <= 0.0 => "Looking where it was".to_string(),
                    None => format!("Rotation, step {} of {}", snap.idx + 1, snap.steps.len()),
                };
                let dry = if snap.dry_run { " (dry run)" } else { "" };
                ("Running", format!("{step}{dry}"), t.green_hover)
            }
        }
    }

    fn header(&mut self, ui: &mut Ui, snap: &Snapshot) {
        let (title, detail, light) = self.state_text(snap);
        ui.horizontal_top(|ui| {
            // The state's colour lives in this light; the card below stays quiet.
            let (rect, _) = ui.allocate_exact_size(Vec2::new(22.0, 30.0), Sense::hover());
            ui.painter().circle_filled(rect.center_top() + Vec2::new(0.0, 15.0), 9.0, light);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.set_width(LEFT_W - 26.0 - 2.0 * 40.0);
                ui.label(RichText::new(title).font(semibold(20.0)));
                ui.label(RichText::new(detail).color(self.t.muted));
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                let tip = if self.docked {
                    "Docked left of the game (click to release)"
                } else {
                    "Dock left of the game, as tall as the game"
                };
                if tool_button(ui, Tool::Magnet, self.docked, &self.t).on_hover_text(tip).clicked() {
                    self.docked = !self.docked;
                    self.docker.reset();
                    self.layout_due = true;
                    self.remember_window();
                }
                ui.add_space(6.0);
                let tip = if self.folded { "Show the panel" } else { "Hide the panel" };
                if tool_button(ui, Tool::Fold, self.folded, &self.t).on_hover_text(tip).clicked() {
                    if !self.folded {
                        self.unfolded_w = ui.ctx().input(|i| i.viewport().inner_rect).map_or(1340.0, |r| r.width()).max(1280.0);
                    }
                    self.folded = !self.folded;
                    self.docker.reset();
                    self.layout_due = true;
                    self.remember_window();
                }
            });
        });
        ui.add_space(14.0);
        let running = self.running();
        let paused = self.ctl.paused.load(Ordering::SeqCst);
        let t = self.t;
        ui.columns(3, |cols| {
            let size = Vec2::new(cols[0].available_width(), 38.0);
            if stone::button(&mut cols[0], "Start", Kind::Go, !running, size, &t).clicked() {
                self.start();
            }
            if stone::button(&mut cols[1], if paused { "Resume" } else { "Pause" }, Kind::Plain, running, size, &t).clicked() {
                self.ctl.toggle_pause();
            }
            if stone::button(&mut cols[2], "Stop", Kind::Danger, running, size, &t).clicked() {
                self.stop();
            }
        });
        ui.add_space(6.0);
        ui.add_enabled(!running, egui::Checkbox::new(&mut self.dry_run, "Dry run: look and navigate, start no actions"));
        ui.label(RichText::new("Hotkeys: Ctrl+Alt+P pause, Ctrl+Alt+Q stop").color(self.t.muted));
        ui.add_space(10.0);
    }

    /// A stone panel (the game's look) around `add`; a plain rounded card with the light theme.
    fn card<R>(&self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
        let seed = ui.next_auto_id().value();
        stone::card(ui, &self.t, seed, add)
    }

    fn status_card(&mut self, ui: &mut Ui, snap: &Snapshot) {
        let running = self.running();
        let t = self.t;
        let crops_asked = self.ctl.choose_crops.load(Ordering::SeqCst);
        let (skip, crops) = self.card(ui, |ui| {
            let (mut skip, mut crops) = (false, false);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Now doing").color(t.muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let small = Vec2::new(0.0, 30.0);
                    skip = stone::button(ui, "Next activity", Kind::Plain, running && snap.steps.len() > 1, small, &t).clicked();
                    // Only while plots wait for seeds: the crop picker needs the real mouse, so this lends it
                    // to the bot for one farm visit (about half a minute; hands off the mouse meanwhile).
                    if running && !snap.seedless.is_empty() {
                        let free = !crops_asked && !matches!(snap.state.as_str(), "Paused" | "Stopped" | "Stopping");
                        crops = stone::button(ui, "Choose crops", Kind::Plain, free, small, &t)
                            .on_hover_text(format!(
                                "Plots wait for seeds ({}). The bot borrows your mouse for about half a minute to pick                                  crops that do have seeds: do not touch the mouse meanwhile.",
                                snap.seedless.join(", ")
                            ))
                            .clicked();
                    }
                });
            });
            let now_doing = match (&snap.skill, &snap.detail) {
                (Some(skill), Some(detail)) => format!("{skill}: {detail}"),
                (Some(skill), None) => skill.clone(),
                _ if running => "Looking at the game".into(),
                _ => "Not started yet".into(),
            };
            ui.label(RichText::new(now_doing).font(semibold(20.0)));
            // Until its first look at the game the bot does not know where the rotation was.
            let known = running && !snap.steps.is_empty() && snap.started_at > 0.0;
            if known {
                ui.add_space(6.0);
                lane(ui, snap, &t);
            }
            ui.add_space(8.0);
            let elapsed = now() - snap.started_at;
            // With a count to reach the bar is the bank against the goal, also when the turn has a time limit too.
            let counts = snap.duration <= 0.0 || snap.sub.is_some() || snap.supply.is_some();
            let turn = snap.supply.as_ref().filter(|_| snap.sub.is_none()).map(|s| (s.item.clone(), s.have, s.goal));
            let goal = turn.or_else(|| snap.until.clone()).filter(|_| running && counts);
            let until = goal.as_ref();
            let share = if let Some((_, have, goal)) = until {
                // An "until" step: the bar is the bank against the goal.
                (have.unwrap_or(0) as f64 / (*goal).max(1) as f64).clamp(0.0, 1.0)
            } else if snap.duration > 0.0 && snap.started_at > 0.0 {
                (elapsed / snap.duration).clamp(0.0, 1.0)
            } else {
                0.0
            };
            bar(ui, share as f32, &t);
            let mut until_text: Option<String> = None;
            if known {
                let next = next_up(snap);
                let when = if snap.duration > 0.0 && until.is_some() {
                    format!(", in {} at the latest", fmt_secs((snap.started_at + snap.duration - now()).max(0.0)))
                } else if snap.duration > 0.0 {
                    format!(" in {}", fmt_secs((snap.started_at + snap.duration - now()).max(0.0)))
                } else if let Some((item, have, goal)) = until {
                    let have = have.map_or("?".to_string(), thousands);
                    until_text = Some(format!("{have} of {} {item} in the bank, then {next}", thousands(*goal)));
                    String::new()
                } else {
                    " once this step's goal is reached".into()
                };
                // As Python: a turn that is over, or a step the game has not taken up yet, says so.
                let cur = current_skill(snap);
                let smelting = snap.facts.smelting == "running";
                let left = snap.started_at + snap.duration - now();
                if snap.duration > 0.0 && left <= 0.0 {
                    until_text = Some(format!("{cur}'s turn is over: switching to {next}"));
                } else if let Some(game) = snap.skill.as_ref().filter(|g| **g != cur && !smelting && !cur.is_empty()) {
                    until_text = Some(format!("Starting {cur} (the game still shows {game}); then {next}"));
                }
                ui.add_space(8.0);
                match until_text.take() {
                    Some(text) => ui.label(text),
                    None => ui.label(format!("Next: {next}{when}")),
                };
            }
            let events = if running { &snap.events } else { &self.saved_events };
            if let Some(last) = events.last() {
                ui.label(RichText::new(format!("{}  {}", clock(last.t), last.text)).color(t.muted));
            }
            // A quest step the bot leaves to the user: an amber bar and its own heading, only while there is one.
            let action = if running { snap.user_action.clone() } else { self.saved_action.clone() };
            if let Some(action) = action.filter(|a| !a.trim().is_empty()) {
                ui.add_space(12.0);
                action_block(ui, &action, &t);
            }
            facts(ui, snap, running, &t);
            (skip, crops)
        });
        if skip {
            self.ctl.skip.store(true, Ordering::SeqCst);
        }
        if crops {
            tracing::info!("choose crops requested");
            self.ctl.choose_crops.store(true, Ordering::SeqCst);
        }
    }

    fn tabs(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (tab, name) in [(Tab::Journal, "Journal"), (Tab::Shop, "Shop"), (Tab::Ores, "Ores"), (Tab::Settings, "Settings"), (Tab::Log, "Technical log")] {
                let r = stone::tab(ui, name, self.tab == tab, &self.t);
                if r.clicked() {
                    self.tab = tab;
                }
                ui.add_space(14.0);
            }
        });
        ui.add_space(8.0);
    }

    fn journal(&mut self, ui: &mut Ui, snap: &Snapshot) {
        let events = if self.running() || !snap.events.is_empty() { snap.events.clone() } else { self.saved_events.clone() };
        let t = self.t;
        let row = Vec2::new(ui.available_width(), 32.0);
        ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
            ui.label(RichText::new("Show").color(t.muted));
            ComboBox::from_id_salt("journal-filter")
                .selected_text(FILTERS[self.filter].0)
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (i, (name, _)) in FILTERS.iter().enumerate() {
                        ui.selectable_value(&mut self.filter, i, *name);
                    }
                });
        });
        let sum = summary(&events);
        if !sum.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(sum).color(t.muted));
        }
        ui.add_space(8.0);
        let kinds = FILTERS[self.filter].1;
        self.card(ui, |ui| {
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let mut shown_day = String::new();
                let today = Local::now().format("%d-%m").to_string();
                let yesterday = (Local::now() - chrono::Duration::days(1)).format("%d-%m").to_string();
                for e in events.iter().rev().filter(|e| kinds.is_empty() || kinds.contains(&e.kind.as_str())) {
                    let Some(when) = Local.timestamp_opt(e.t as i64, 0).single() else { continue };
                    let day = when.format("%d-%m").to_string();
                    if day != shown_day {
                        let name = if day == today { "Today".into() } else if day == yesterday { "Yesterday".into() } else { day.clone() };
                        ui.add_space(if shown_day.is_empty() { 0.0 } else { 8.0 });
                        ui.label(RichText::new(name).font(semibold(14.0)).color(t.muted));
                        shown_day = day;
                    }
                    let colour = match e.kind.as_str() {
                        "sold" | "bought" | "loot" | "level" | "gold" => Some(t.good_text),
                        "warn" => Some(t.warn_text),
                        "skip" => Some(t.muted),
                        _ => None,
                    };
                    ui.horizontal_top(|ui| {
                        let time = RichText::new(when.format("%H:%M").to_string()).color(t.muted);
                        column(ui, 46.0, egui::Label::new(time));
                        let kind = RichText::new(kind_label(&e.kind)).color(colour.unwrap_or(t.text));
                        column(ui, 82.0, egui::Label::new(kind));
                        let text = RichText::new(&e.text).color(if e.kind == "skip" { t.muted } else { t.text });
                        ui.add(egui::Label::new(text).wrap());
                    });
                }
                if events.is_empty() {
                    ui.label(RichText::new("Nothing yet. Once the bot runs, what it does, sells, buys and receives shows up here.").color(t.muted));
                }
            });
        });
    }

    /// The upgrades of the last look at the Shop and what each still lacks (Python `_build_shop`).
    fn shop_tab(&mut self, ui: &mut Ui, snap: &Snapshot) {
        let t = self.t;
        ui.label(RichText::new("Upgrades in the Shop").font(semibold(16.0)));
        ui.label(RichText::new("Green is within reach. Tick an upgrade to save for it: the bot buys it first and spends no gold on others until then.").color(t.muted));
        ui.add_space(8.0);
        let ticked = self.settings.saves_for();
        let mut change: Option<(String, bool)> = None;
        let rows = &snap.facts.shop;
        self.card(ui, |ui| {
            ScrollArea::vertical().id_salt("shop").auto_shrink([false, false]).show(ui, |ui| {
                if rows.is_empty() {
                    ui.label(RichText::new("Nothing read yet: the bot looks at the Shop on its errand round.").color(t.muted));
                } else {
                    egui::Grid::new("shop_rows").num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
                        for head in ["Save for", "Category", "Upgrade", "Still missing (estimate)"] {
                            ui.label(RichText::new(head).color(t.muted).font(FontId::proportional(13.0)));
                        }
                        ui.end_row();
                        for r in rows {
                            let colour = tone_colour(if r.ready { Tone::Good } else { Tone::Plain }, &t);
                            let mut on = ticked.contains(&r.key);
                            let tick = ui.checkbox(&mut on, "").on_hover_text("Buy this one first; no gold goes to other upgrades until then");
                            if tick.changed() {
                                change = Some((r.key.clone(), on));
                            }
                            ui.label(RichText::new(&r.category).color(colour));
                            ui.label(RichText::new(&r.name).color(colour));
                            ui.add(egui::Label::new(RichText::new(&r.need).color(colour)).wrap());
                            ui.end_row();
                        }
                    });
                }
            });
        });
        if let Some((key, on)) = change
            && let Some(cfg) = self.settings.set_save_for(&key, on)
        {
            self.saved(ui.ctx(), cfg);
        }
    }

    /// Ore in the bank per bar against the smelting rules (Python `_build_overview`, "Ores").
    fn ores_tab(&mut self, ui: &mut Ui, snap: &Snapshot) {
        let t = self.t;
        ui.label(RichText::new("Ores for bars (last read)").font(semibold(16.0)));
        ui.add_space(8.0);
        let rows: Vec<Vec<(String, Tone)>> = snap
            .facts
            .ores
            .iter()
            .map(|r| {
                let tone = if r.ready { Tone::Good } else { Tone::Plain };
                vec![(r.bar.clone(), tone), (r.ore.clone(), tone), (r.rule.clone(), tone)]
            })
            .collect();
        self.card(ui, |ui| {
            ScrollArea::vertical().id_salt("ores").auto_shrink([false, false]).show(ui, |ui| {
                if rows.is_empty() {
                    ui.label(RichText::new("Nothing read yet: the bot reads the Smelting tab on its smelting check.").color(t.muted));
                } else {
                    table(ui, 1, &["Bar", "Ore in bank", "Smelt from"], &rows, &t);
                }
            });
        });
    }

    fn log_tab(&mut self, ui: &mut Ui) {
        let lines: Vec<String> = self.log.0.lock().map(|q| q.iter().cloned().collect()).unwrap_or_default();
        let t = self.t;
        let path = melvor_store::logfile::log_path(&melvor_store::data_dir());
        ui.horizontal(|ui| {
            let open = ui.add_enabled(path.exists(), egui::Button::new("Open log file")).on_hover_text(path.display().to_string());
            if open.clicked() {
                // The default editor for .log files, as Python's os.startfile.
                let _ = std::process::Command::new("explorer").arg(&path).spawn();
            }
            if ui.button("Clear window").on_hover_text("Empty this view; the log file keeps everything").clicked()
                && let Ok(mut q) = self.log.0.lock()
            {
                q.clear();
            }
        });
        ui.add_space(8.0);
        self.card(ui, |ui| {
            ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                for line in &lines {
                    let colour = if line.contains(" WARN ") || line.contains(" ERROR ") { t.warn_text } else { t.text };
                    ui.add(egui::Label::new(RichText::new(line).font(FontId::monospace(12.5)).color(colour)).wrap());
                }
                if lines.is_empty() {
                    ui.label(RichText::new("The bot's technical log appears here once it runs.").color(t.muted));
                }
            });
        });
    }

    /// After Save: a running bot takes the config over, a new colour theme applies at once.
    fn saved(&mut self, ctx: &egui::Context, cfg: serde_json::Value) {
        let name = cfg.get("gui").and_then(|g| g.get("theme")).and_then(|v| v.as_str()).unwrap_or("game");
        let t = theme::by_name(name);
        if t.dark != self.t.dark || t.bg != self.t.bg {
            self.t = t;
            theme::apply(ctx, &t);
        }
        if self.running() {
            match serde_json::from_value::<melvor_store::Config>(cfg) {
                Ok(c) => *self.inbox.lock().unwrap() = Some(c),
                Err(e) => error!("saved config not passed to the bot: {e}"),
            }
        }
    }

    /// Keep fold and dock in `config.json` > `rust_gui` (merged into the file as it is on disk).
    fn remember_window(&self) {
        let mut cfg: serde_json::Value = melvor_store::load(&self.args.config).unwrap_or_else(|_| serde_json::json!({}));
        if !cfg.is_object() {
            return;
        }
        let gui = cfg.as_object_mut().unwrap().entry("rust_gui").or_insert_with(|| serde_json::json!({}));
        if let Some(g) = gui.as_object_mut() {
            g.insert("folded".into(), self.folded.into());
            g.insert("docked".into(), self.docked.into());
        }
        if let Err(e) = melvor_store::save(&self.args.config, &cfg) {
            tracing::warn!("could not save the window settings: {e:#}");
        }
    }

    /// Size limits and width for the fold state; the magnet allows a lower window (the game's height).
    fn apply_layout(&mut self, ctx: &egui::Context) {
        if !std::mem::take(&mut self.layout_due) {
            return;
        }
        let narrow = LEFT_W + 2.0 * OUTER_PAD as f32;
        let min_h = if self.docked { 400.0 } else if self.folded { 600.0 } else { 780.0 };
        let h = ctx.input(|i| i.viewport().inner_rect).map_or(900.0, |r| r.height());
        let w = if self.folded { narrow } else { self.unfolded_w };
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(if self.folded { narrow } else { 1280.0 }, min_h)));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w, h.max(min_h))));
    }

    /// The magnet: four looks a second while docked.
    fn dock(&mut self, ctx: &egui::Context) {
        if !self.docked || self.args.screenshot.is_some() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        if now() - self.dock_at < 0.25 {
            return;
        }
        self.dock_at = now();
        if self.me.is_none() {
            self.me = melvor_window::dock::own_window(crate::TITLE);
        }
        if let Some(me) = self.me {
            self.docker.step(me, melvor_window::WINDOW_TITLE);
        }
    }

    /// Folded: the newest journal lines under the status card, down to the bottom.
    fn recent(&self, ui: &mut Ui, snap: &Snapshot) {
        let events = if self.running() || !snap.events.is_empty() { &snap.events } else { &self.saved_events };
        let t = self.t;
        ui.add_space(12.0);
        self.card(ui, |ui| {
            ui.label(RichText::new("Recently").font(semibold(15.0)));
            ui.add_space(6.0);
            ScrollArea::vertical().id_salt("recent").auto_shrink([false, false]).show(ui, |ui| {
                for e in events.iter().rev().take(60) {
                    let colour = match e.kind.as_str() {
                        "sold" | "bought" | "loot" | "level" | "gold" => t.good_text,
                        "warn" => t.warn_text,
                        "skip" => t.muted,
                        _ => t.text,
                    };
                    ui.horizontal_top(|ui| {
                        column(ui, 46.0, egui::Label::new(RichText::new(clock(e.t)).color(t.muted)));
                        ui.add(egui::Label::new(RichText::new(&e.text).color(colour)).wrap());
                    });
                }
                if events.is_empty() {
                    ui.label(RichText::new("Nothing yet.").color(t.muted));
                }
            });
        });
    }

    /// `--screenshot`: once the window has settled, save its picture and close.
    fn screenshot(&mut self, ui: &mut Ui) {
        let Some(path) = self.args.screenshot.clone() else { return };
        self.shot_frames += 1;
        ui.ctx().request_repaint();
        if self.shot_frames == 5 && !self.shot_asked {
            self.shot_asked = true;
            let ctx = ui.ctx().clone();
            ui.ctx().request_screenshot(move |img| {
                let [w, h] = img.resolution();
                let raw: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, raw) {
                    let _ = buf.save(&path);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint_after(Duration::from_millis(500)); // the countdown and new journal lines
        let snap = self.view.lock().map(|v| v.clone()).unwrap_or_default();
        // The game's flagstone backdrop behind everything (plain background with the light theme).
        stone::backdrop(ui, ui.max_rect(), &self.t);
        Frame::new().inner_margin(Margin::same(OUTER_PAD)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(LEFT_W);
                    self.header(ui, &snap);
                    // The status card grows with the facts (farm and ranch tables): below the header the column
                    // scrolls, or the Upkeep rows ran off the bottom of a short window. Folded, the recent lines
                    // below keep at least 40% of the height.
                    let max = if self.folded { ui.available_height() * 0.6 } else { f32::INFINITY };
                    ScrollArea::vertical().id_salt("left").max_height(max).auto_shrink([false, true]).show(ui, |ui| {
                        self.status_card(ui, &snap);
                    });
                    if self.folded {
                        self.recent(ui, &snap);
                    }
                });
                if self.folded {
                    return;
                }
                ui.add_space(COL_GAP);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width());
                    self.tabs(ui);
                    match self.tab {
                        Tab::Journal => self.journal(ui, &snap),
                        Tab::Shop => self.shop_tab(ui, &snap),
                        Tab::Ores => self.ores_tab(ui, &snap),
                        Tab::Settings => {
                            let running = self.running();
                            if let Some(Action::Saved(cfg)) = self.settings.ui(ui, &self.t, &snap, running) {
                                self.saved(ui.ctx(), cfg);
                            }
                        }
                        Tab::Log => self.log_tab(ui),
                    }
                });
            });
        });
        self.apply_layout(ui.ctx());
        self.dock(ui.ctx());
        self.screenshot(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop();
        if let Some(w) = self.worker.take() {
            let _ = w.join(); // the bot leaves a fight before it stops
        }
    }
}

/// Segoe UI (as the Python window), regular and semibold, when Windows has it.
fn load_fonts(ctx: &egui::Context) {
    let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
    for (file, family) in [("segoeui.ttf", FontFamily::Proportional), ("seguisb.ttf", FontFamily::Name("semibold".into()))] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            ctx.add_font(FontInsert {
                name: file.into(),
                data: FontData::from_owned(bytes),
                families: vec![InsertFontFamily { family, priority: FontPriority::Highest }],
            });
        }
    }
    ctx.all_styles_mut(|s| {
        for (style, size) in [
            (egui::TextStyle::Body, 15.0),
            (egui::TextStyle::Button, 15.0),
            (egui::TextStyle::Small, 13.0),
            (egui::TextStyle::Heading, 20.0),
        ] {
            if let Some(f) = s.text_styles.get_mut(&style) {
                f.size = size;
            }
        }
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
    });
}

/// A fixed-width, left-aligned cell in a journal row.
fn column(ui: &mut Ui, width: f32, label: egui::Label) {
    ui.allocate_ui_with_layout(Vec2::new(width, 18.0), Layout::left_to_right(Align::Min), |ui| {
        ui.set_width(width);
        ui.add(label);
    });
}

pub(crate) fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

#[derive(Clone, Copy)]
enum Tool {
    Fold,
    Magnet,
}

/// A small square icon button in the header (fold, magnet); `on` = folded / docked.
fn tool_button(ui: &mut Ui, tool: Tool, on: bool, t: &Theme) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    let name = match tool {
        Tool::Magnet => "Dock left of the game",
        Tool::Fold => "Fold the panel",
    };
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name));
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    let fill = if r.is_pointer_button_down_on() {
        t.press
    } else if r.hovered() {
        t.hover
    } else if on {
        t.select
    } else {
        t.surface
    };
    let edge = if on { t.tab_line } else if r.hovered() { t.edge_hover } else { t.border };
    p.rect(rect, CornerRadius::same(6), fill, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    if r.has_focus() {
        p.rect_stroke(rect.expand(2.0), CornerRadius::same(8), Stroke::new(2.0, t.focus), egui::StrokeKind::Outside);
    }
    let c = rect.center();
    let ink = Stroke::new(1.8, if on { t.tab_line } else { t.text });
    match tool {
        Tool::Fold => {
            // A window with its right panel; the chevron says which way the panel goes.
            let frame = egui::Rect::from_center_size(c, Vec2::new(20.0, 15.0));
            p.rect_stroke(frame, CornerRadius::same(2), ink, egui::StrokeKind::Middle);
            let x = frame.left() + 12.0;
            p.line_segment([egui::pos2(x, frame.top()), egui::pos2(x, frame.bottom())], ink);
            let (mx, my) = (frame.left() + 6.0, c.y);
            let d = if on { -2.0 } else { 2.0 }; // folded: the chevron points out (show), else in (hide)
            p.line_segment([egui::pos2(mx - d, my - 3.5), egui::pos2(mx + d, my)], ink);
            p.line_segment([egui::pos2(mx + d, my), egui::pos2(mx - d, my + 3.5)], ink);
        }
        Tool::Magnet => {
            // A horseshoe magnet, open side down, with its pole tips marked.
            let (r_out, top) = (7.0, c.y - 2.0);
            let pts: Vec<egui::Pos2> = (0..=16)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
                    egui::pos2(c.x + r_out * a.cos(), top + r_out * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(3.0, ink.color)));
            for x in [c.x - r_out, c.x + r_out] {
                p.line_segment([egui::pos2(x, top), egui::pos2(x, top + 6.0)], Stroke::new(3.0, ink.color));
                p.line_segment([egui::pos2(x, top + 6.0), egui::pos2(x, top + 9.0)], Stroke::new(3.0, t.red));
            }
        }
    }
    r
}

/// The turn's progress: a track with the bar in it.
fn bar(ui: &mut Ui, share: f32, t: &Theme) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), t.track);
    if share > 0.0 {
        let mut done = rect;
        done.set_width(rect.width() * share);
        p.rect_filled(done, CornerRadius::same(4), t.bar);
    }
}

/// The status card's facts in small groups; a row without a value is left out, and so is an empty group.
/// "Action for you": an amber bar left of a heading and the task.
fn action_block(ui: &mut Ui, text: &str, t: &Theme) {
    let r = ui.horizontal(|ui| {
        ui.add_space(13.0); // room for the bar
        ui.vertical(|ui| {
            ui.label(RichText::new("Action for you").font(semibold(15.0)).color(t.warn_text));
            ui.add(egui::Label::new(RichText::new(text).font(semibold(14.0)).color(t.text)).wrap());
        });
    });
    let rect = r.response.rect;
    let bar = egui::Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height()));
    ui.painter().rect_filled(bar, 0.0, t.amber);
}

/// Which list the bot works on now, what of it, and how far it is: a tag (Rotation or Supplies) and a line or two.
fn lane(ui: &mut Ui, snap: &Snapshot, t: &Theme) {
    let (tag, text) = lane_text(snap);
    let fill = if snap.supply.is_some() { t.focus } else { t.parchment };
    ui.horizontal_wrapped(|ui| {
        Frame::new().fill(fill).corner_radius(CornerRadius::same(4)).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
            ui.label(RichText::new(tag).font(semibold(14.0)).color(t.ink));
        });
        ui.label(RichText::new(text).font(semibold(15.0)));
    });
    if let (Some(_), Some((item, have, goal))) = (&snap.sub, &snap.until) {
        let have = have.map_or("?".to_string(), thousands);
        ui.label(format!("First its ore: {have} of {} {item}", thousands(*goal)));
    }
}

/// ("Supplies", "Adamantite Bar: 45 of 100") or ("Rotation", "Step 3 of 9: Combat (Ranged)").
fn lane_text(snap: &Snapshot) -> (&'static str, String) {
    if let Some(s) = &snap.supply {
        let have = s.have.map_or("?".to_string(), thousands);
        if s.item.eq_ignore_ascii_case("all potions") {
            return ("Supplies", format!("Potions: the scarcest {have} of {}", thousands(s.goal)));
        }
        return ("Supplies", format!("{}: {have} of {}", s.item, thousands(s.goal)));
    }
    let step = snap.steps.get(snap.idx).map_or(String::new(), |(s, tg, _)| named(s, tg));
    ("Rotation", format!("Step {} of {}: {step}", snap.idx + 1, snap.steps.len()))
}

fn named(skill: &str, target: &str) -> String {
    if target.is_empty() { skill.to_string() } else { format!("{skill} ({target})") }
}

/// The skill the bot wants the game to train now.
fn current_skill(snap: &Snapshot) -> String {
    let step = || snap.steps.get(snap.idx).map(|(s, _, _)| s.clone());
    snap.sub.as_ref().map(|s| s.0.clone()).or_else(|| snap.supply.as_ref().map(|s| s.skill.clone())).or_else(step).unwrap_or_default()
}

/// What comes after the current turn: the bars after their ore, the step a supply turn stood before, a short supply, or
/// the next step.
fn next_up(snap: &Snapshot) -> String {
    if snap.sub.is_some() {
        return match &snap.supply {
            Some(s) => format!("making {}", s.item),
            None => snap.steps.get(snap.idx).map_or("-".into(), |(s, tg, _)| named(s, tg)),
        };
    }
    if snap.supply.is_some() {
        let i = (0..snap.steps.len()).map(|i| (snap.idx + i) % snap.steps.len()).find(|i| snap.steps[*i].2).unwrap_or(snap.idx);
        return snap.steps.get(i).map_or("-".into(), |(s, tg, _)| format!("rotation step {}, {}", i + 1, named(s, tg)));
    }
    if let Some(item) = &snap.next_supply {
        return format!("supplies, {item}");
    }
    next_enabled(&snap.steps, snap.idx).map_or("-".into(), |(s, tg)| named(&s, &tg))
}

fn facts(ui: &mut Ui, snap: &Snapshot, running: bool, t: &Theme) {
    let f = &snap.facts;
    let some = |s: &String| (!s.is_empty()).then(|| s.clone());
    let rotation = snap.steps.get(snap.idx).filter(|_| running && snap.started_at > 0.0).map(|(skill, target, _)| {
        let waits = if snap.supply.is_some() { "waits at " } else { "" };
        format!("{waits}{} of {}: {}", snap.idx + 1, snap.steps.len(), named(skill, target))
    });
    let skipped = some(&snap.skip_reason);
    let gold = snap.gold.map(|g| format!("{} GP", thousands(g)));
    let gp_hour = snap.gp_hour.map(|g| format!("{} GP/hr (the game's figure)", thousands(g)));
    let key = snap.steps.get(snap.idx).map(|(s, tg, _)| format!("{s} {tg}").trim().to_string()).unwrap_or_default();
    let rate = snap.gp_rate.get(&key).map(|r| format!("{r:.0} GP/min on average"));
    let farm: Vec<Vec<(String, Tone)>> = f
        .farm
        .iter()
        .map(|r| vec![(r.tab.clone(), Tone::Plain), (format!("{}/{}", r.growing, r.plots), Tone::Plain), (r.note.clone(), r.tone)])
        .collect();
    let ranch: Vec<Vec<(String, Tone)>> = f
        .ranch
        .iter()
        .map(|ld| {
            let name = if ld.name.is_empty() { ld.land.clone() } else { ld.name.clone() };
            let animals = ld.animals.map_or("?".into(), |(a, b)| format!("{a}/{b}"));
            let mut row = vec![(name, Tone::Plain), (animals, Tone::Plain)];
            for k in ["happiness", "food", "maintenance", "health"] {
                row.push(match ld.stats.get(k) {
                    Some(v) => (format!("{v}%"), if *v < f.ranch_warn_below { Tone::Bad } else { Tone::Plain }),
                    None => ("?".into(), Tone::Muted),
                });
            }
            row
        })
        .collect();
    enum Fact {
        Text(&'static str, Option<String>, Tone),
        Table(&'static str, &'static [&'static str], Vec<Vec<(String, Tone)>>, String),
    }
    use Fact::{Table, Text};
    let warn = |on: bool| if on { Tone::Bad } else { Tone::Plain };
    let groups: Vec<(&str, Vec<Fact>)> = vec![
        (
            "Activity",
            vec![
                Text("Rotation", rotation, Tone::Plain),
                Text("Last skip", skipped, Tone::Muted),
                Text("HP", some(&f.hp), Tone::Plain),
                Text("Food equipped", some(&f.equipped), warn(f.equipped_out)),
                Text("Slayer task", some(&f.slayer), Tone::Plain),
                Text("Smelting", some(&f.smelting), Tone::Plain),
                Table("Farming", &["Tab", "Plots", ""], farm, f.farm_when.clone()),
            ],
        ),
        (
            "Stock",
            vec![
                Text("Gold", gold, Tone::Plain),
                Text("Bank", some(&f.bank), warn(f.bank_warn)),
                Text("Food", some(&f.food), Tone::Plain),
                Text("Cooking", some(&f.cooking), Tone::Plain),
                Text("Firemaking", some(&f.fire), Tone::Plain),
            ],
        ),
        (
            "Upkeep",
            vec![
                Table("Ranching", &["Land", "Animals", "Happy", "Food", "Upkeep", "Health"], ranch, String::new()),
                Text("Mill", some(&f.mill), warn(f.mill_warn)),
                Text("Gear", some(&f.gear), Tone::Plain),
            ],
        ),
        ("Earnings", vec![Text("Now", gp_hour, Tone::Plain), Text("This activity", rate, Tone::Plain)]),
    ];
    for (title, rows) in groups {
        let rows: Vec<Fact> = rows
            .into_iter()
            .filter(|r| match r {
                Text(_, v, _) => v.is_some(),
                Table(_, _, rows, _) => !rows.is_empty(),
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        ui.add_space(12.0);
        stone::section(ui, title, t);
        ui.add_space(2.0);
        let mut texts: Vec<(&str, String, Tone)> = Vec::new();
        let flush = |ui: &mut Ui, texts: &mut Vec<(&str, String, Tone)>, id: String| {
            if texts.is_empty() {
                return;
            }
            egui::Grid::new(id).num_columns(2).min_col_width(104.0).spacing([12.0, 2.0]).show(ui, |ui| {
                for (k, v, tone) in texts.drain(..) {
                    ui.label(RichText::new(k).color(t.muted));
                    ui.add(egui::Label::new(RichText::new(v).color(tone_colour(tone, t))).wrap());
                    ui.end_row();
                }
            });
        };
        for (n, r) in rows.into_iter().enumerate() {
            match r {
                Text(k, Some(v), tone) => texts.push((k, v, tone)),
                Text(..) => {}
                Table(name, head, rows, note) => {
                    flush(ui, &mut texts, format!("{title}-{n}"));
                    ui.label(RichText::new(name).color(t.muted));
                    table(ui, 0, head, &rows, t);
                    if !note.is_empty() {
                        ui.label(RichText::new(note).color(t.muted));
                    }
                    ui.add_space(4.0);
                }
            }
        }
        flush(ui, &mut texts, format!("{title}-end"));
    }
}

fn tone_colour(tone: Tone, t: &Theme) -> Color32 {
    match tone {
        Tone::Plain => t.text,
        Tone::Muted => t.muted,
        Tone::Warn => t.warn_text,
        Tone::Bad => t.red,
        Tone::Good => t.good_text,
    }
}

/// A small table: a muted header row, then the cells in their tone. Columns are laid out by hand: every
/// column but `wrap` is as wide as its widest text (numbers never break), and `wrap` takes the rest and
/// wraps. egui's Grid squeezed wrapping cells to a few letters ("growi / ng") and let a six-column ranch
/// table run off the card.
fn table(ui: &mut Ui, wrap: usize, head: &[&str], rows: &[Vec<(String, Tone)>], t: &Theme) {
    let cols = head.len();
    let gap = 14.0;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let head_font = FontId::proportional(13.0);
    let width = |text: &str, f: &FontId| ui.painter().layout_no_wrap(text.to_string(), f.clone(), t.text).size().x;
    let mut w = vec![0.0f32; cols];
    for (c, h) in head.iter().enumerate() {
        w[c] = width(h, &head_font);
    }
    for row in rows {
        for (c, (text, _)) in row.iter().enumerate().take(cols) {
            w[c] = w[c].max(width(text, &font));
        }
    }
    let wrap = wrap.min(cols.saturating_sub(1));
    let others: f32 = w.iter().enumerate().filter(|(c, _)| *c != wrap).map(|(_, v)| v).sum();
    let free = ui.available_width() - others - gap * (cols.saturating_sub(1)) as f32;
    w[wrap] = w[wrap].min(free).max(60.0);
    let line = |ui: &mut Ui, cells: Vec<RichText>| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (c, text) in cells.into_iter().enumerate() {
                ui.allocate_ui_with_layout(Vec2::new(w[c], 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(w[c]);
                    let label = egui::Label::new(text);
                    ui.add(if c == wrap { label.wrap() } else { label.extend() });
                });
            }
        });
    };
    line(ui, head.iter().map(|h| RichText::new(*h).color(t.muted).font(head_font.clone())).collect());
    for row in rows {
        line(ui, row.iter().take(cols).map(|(text, tone)| RichText::new(text).color(tone_colour(*tone, t))).collect());
    }
}

/// The next enabled step after `idx`, as (skill, target).
fn next_enabled(steps: &[(String, String, bool)], idx: usize) -> Option<(String, String)> {
    (1..=steps.len()).map(|i| &steps[(idx + i) % steps.len()]).find(|s| s.2).map(|s| (s.0.clone(), s.1.clone()))
}

/// "Last 24 hours: ..." over the journal.
fn summary(events: &[Event]) -> String {
    if events.is_empty() {
        return String::new();
    }
    let day = now() - 86400.0;
    let recent: Vec<&Event> = events.iter().filter(|e| e.t >= day).collect();
    let count = |k: &str| recent.iter().filter(|e| e.kind == k).count();
    format!(
        "Last 24 hours: {} sales, {} purchases, {} levels gained, {} lines",
        count("sold"),
        count("bought"),
        count("level"),
        recent.len()
    )
}

fn clock(t: f64) -> String {
    Local.timestamp_opt(t as i64, 0).single().map_or(String::new(), |w| w.format("%H:%M").to_string())
}

fn fmt_secs(sec: f64) -> String {
    let s = sec.round() as i64;
    if s >= 3600 {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} min", (s + 30) / 60)
    } else {
        format!("{s} s")
    }
}

fn thousands(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_names_the_list_the_item_and_how_far() {
        let mut snap = Snapshot {
            steps: vec![("Mining".into(), "Coal".into(), true), ("Combat".into(), "Ranged".into(), true)],
            idx: 1,
            ..Default::default()
        };
        assert_eq!(lane_text(&snap), ("Rotation", "Step 2 of 2: Combat (Ranged)".to_string()));
        assert_eq!(next_up(&snap), "Mining (Coal)");
        snap.next_supply = Some("Normal Log".into());
        assert_eq!(next_up(&snap), "supplies, Normal Log");
        snap.supply = Some(melvor_bot::SupplyTurn { item: "Iron Bar".into(), skill: "Smithing".into(), have: Some(45), goal: 1000 });
        assert_eq!(lane_text(&snap), ("Supplies", "Iron Bar: 45 of 1,000".to_string()));
        assert_eq!((next_up(&snap).as_str(), current_skill(&snap).as_str()), ("rotation step 2, Combat (Ranged)", "Smithing"));
        snap.sub = Some(("Mining".into(), "Iron Ore".into()));
        assert_eq!((next_up(&snap).as_str(), current_skill(&snap).as_str()), ("making Iron Bar", "Mining"));
    }

    #[test]
    fn small_helpers() {
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(-950), "-950");
        assert_eq!(fmt_secs(90.0), "2 min");
        assert_eq!(fmt_secs(3720.0), "1 h 2 min");
        let steps = vec![("A".into(), "".into(), true), ("B".into(), "x".into(), false), ("C".into(), "".into(), true)];
        assert_eq!(next_enabled(&steps, 0), Some(("C".into(), "".into())));
        assert_eq!(next_enabled(&steps, 2), Some(("A".into(), "".into())));
    }
}
