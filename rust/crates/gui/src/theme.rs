//! Colour tokens, the same as `THEMES` in `bot/gui.py` ("game": the game's own palette, the default;
//! "light": the original white). No colour literal outside this file.

use eframe::egui::{self, Color32, CornerRadius, CursorIcon, Stroke, Visuals};

/// The full token set of `THEMES`; a few (pressed states) wait for the controls that use them.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub green: Color32,
    pub green_hover: Color32,
    pub green_press: Color32,
    pub amber: Color32,
    pub red: Color32,
    pub grey: Color32,
    pub focus: Color32,
    pub hover: Color32,
    pub press: Color32,
    pub warn_text: Color32,
    pub track: Color32,
    pub bar: Color32,
    pub tab_line: Color32,
    pub edge_hover: Color32,
    pub on_green: Color32,
    pub danger_hover: Color32,
    pub danger_press: Color32,
    pub field: Color32,
    pub select: Color32,
    pub good_text: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const GAME: Theme = Theme {
    dark: true,
    bg: hex(0x17191a),
    surface: hex(0x1e2122),
    border: hex(0x353b3e),
    text: hex(0xeef0f1),
    muted: hex(0x9aa1a6),
    green: hex(0x1d6b21),
    green_hover: hex(0x237a28),
    green_press: hex(0x144217),
    amber: hex(0xd4a017),
    red: hex(0xe2584b),
    grey: hex(0x7d8387),
    focus: hex(0x3a8ee0),
    hover: hex(0x272b2d),
    press: hex(0x2f3437),
    warn_text: hex(0xe3b341),
    track: hex(0x2b3033),
    bar: hex(0x2f8ad6),
    tab_line: hex(0xc2a71a),
    edge_hover: hex(0x4a5256),
    on_green: hex(0xffffff),
    danger_hover: hex(0x3a2423),
    danger_press: hex(0x4a2927),
    field: hex(0x141617),
    select: hex(0x144217),
    good_text: hex(0x5cc062),
};

pub const LIGHT: Theme = Theme {
    dark: false,
    bg: hex(0xf4f4f1),
    surface: hex(0xffffff),
    border: hex(0xd3d3cc),
    text: hex(0x1d2125),
    muted: hex(0x61666e),
    green: hex(0x1e874b),
    green_hover: hex(0x197a43),
    green_press: hex(0x146437),
    amber: hex(0xc88a00),
    red: hex(0xbf3a2b),
    grey: hex(0x9a9fa6),
    focus: hex(0x2f6fde),
    hover: hex(0xecece6),
    press: hex(0xe0e0d8),
    warn_text: hex(0x8a5a00),
    track: hex(0xe6e6df),
    bar: hex(0x1e874b),
    tab_line: hex(0x1e874b),
    edge_hover: hex(0xb9b9b1),
    on_green: hex(0xffffff),
    danger_hover: hex(0xfbeae7),
    danger_press: hex(0xf6dcd8),
    field: hex(0xffffff),
    select: hex(0xcfe5d7),
    good_text: hex(0x1e874b),
};

/// The theme named in `config.json` > `gui` > `theme`; "game" when missing or unknown.
pub fn by_name(name: &str) -> Theme {
    if name == "light" { LIGHT } else { GAME }
}

/// egui's look from the tokens: outlined buttons on the surface (never ghost), a pointer on everything
/// clickable, and a visible focus ring in the focus colour.
pub fn apply(ctx: &egui::Context, t: &Theme) {
    // The title bar follows the theme (Python: a dark title bar with "game", set once at start; here at once).
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if t.dark {
        egui::SystemTheme::Dark
    } else {
        egui::SystemTheme::Light
    }));
    let mut v = if t.dark { Visuals::dark() } else { Visuals::light() };
    v.override_text_color = Some(t.text);
    v.weak_text_color = Some(t.muted);
    v.panel_fill = t.bg;
    v.window_fill = t.surface;
    v.window_stroke = Stroke::new(1.0, t.border);
    v.faint_bg_color = t.surface;
    v.extreme_bg_color = t.field;
    v.text_edit_bg_color = Some(t.field);
    v.warn_fg_color = t.warn_text;
    v.error_fg_color = t.red;
    v.hyperlink_color = t.focus;
    v.selection.bg_fill = t.select;
    v.selection.stroke = Stroke::new(2.0, t.focus);
    v.interact_cursor = Some(CursorIcon::PointingHand);
    let radius = CornerRadius::same(6);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.surface;
    w.noninteractive.weak_bg_fill = t.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    w.inactive.bg_fill = t.surface;
    w.inactive.weak_bg_fill = t.surface;
    w.inactive.bg_stroke = Stroke::new(1.0, t.border);
    w.inactive.fg_stroke = Stroke::new(1.0, t.text);
    w.hovered.bg_fill = t.hover;
    w.hovered.weak_bg_fill = t.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.edge_hover);
    w.hovered.fg_stroke = Stroke::new(1.0, t.text);
    w.active.bg_fill = t.press;
    w.active.weak_bg_fill = t.press;
    w.active.bg_stroke = Stroke::new(2.0, t.focus);
    w.active.fg_stroke = Stroke::new(1.0, t.text);
    w.open.bg_fill = t.press;
    w.open.weak_bg_fill = t.press;
    for wv in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        wv.corner_radius = radius;
    }
    ctx.set_visuals(v);
}
