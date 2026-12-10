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
    /// Stone look (the game's panels): chipped edges, a flagstone pattern behind, parchment for "selected".
    pub stone: bool,
    /// The flagstone joints drawn over `bg`.
    pub pattern: Color32,
    /// The dark outline round a stone panel or button, and its drop shadow.
    pub edge: Color32,
    pub shadow: Color32,
    /// Sunken rows and fields on a panel (the game's input/output rows).
    pub well: Color32,
    /// The selected tab: parchment with dark ink (the game's "Selected" label and dropdowns).
    pub parchment: Color32,
    pub ink: Color32,
    /// The red action button (the game's "Stop").
    pub danger: Color32,
    pub danger_edge: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const GAME: Theme = Theme {
    dark: true,
    bg: hex(0x1b1a17),
    surface: hex(0x3a3833),
    border: hex(0x55524a),
    text: hex(0xf1ede4),
    muted: hex(0xb5afa2),
    green: hex(0x2e6a2a),
    green_hover: hex(0x387d33),
    green_press: hex(0x234f20),
    amber: hex(0xd8a62a),
    red: hex(0xee6a5a),
    grey: hex(0x8a857b),
    focus: hex(0x5aa2e6),
    hover: hex(0x2c2e31),
    press: hex(0x34373a),
    warn_text: hex(0xf0c057),
    track: hex(0x1f2123),
    bar: hex(0x4c8cbf),
    tab_line: hex(0xd9c49c),
    edge_hover: hex(0x6f6a60),
    on_green: hex(0xffffff),
    danger_hover: hex(0x8a1212),
    danger_press: hex(0x520808),
    field: hex(0x1d1f21),
    select: hex(0x2e4a2c),
    good_text: hex(0x6fdc5c),
    stone: true,
    pattern: hex(0x25231f),
    edge: hex(0x111111),
    shadow: Color32::from_rgba_premultiplied(0, 0, 0, 110),
    well: hex(0x1d1f21),
    parchment: hex(0xd9c49c),
    ink: hex(0x1d1a15),
    danger: hex(0x6e0c0c),
    danger_edge: hex(0x2a0404),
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
    stone: false,
    pattern: hex(0xf4f4f1),
    edge: hex(0xd3d3cc),
    shadow: Color32::TRANSPARENT,
    well: hex(0xf4f4f1),
    parchment: hex(0x1e874b),
    ink: hex(0xffffff),
    danger: hex(0xbf3a2b),
    danger_edge: hex(0x8f2a1f),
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
    // Stone: square-ish wells for fields and plain buttons (the game's "Create"); light: rounded outlines.
    let radius = CornerRadius::same(if t.stone { 2 } else { 6 });
    let (plain, plain_edge) = if t.stone { (t.well, t.edge) } else { (t.surface, t.border) };
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.surface;
    w.noninteractive.weak_bg_fill = t.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    w.inactive.bg_fill = plain;
    w.inactive.weak_bg_fill = plain;
    w.inactive.bg_stroke = Stroke::new(1.0, plain_edge);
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
