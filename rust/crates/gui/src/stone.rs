//! The game's stone look, drawn with vectors so it scales with the window: panels and buttons with chipped
//! edges and a dark outline, a flagstone pattern behind everything, centred section titles between rules,
//! and parchment for what is selected. With the light theme (`Theme::stone` false) the same helpers draw
//! plain rounded shapes.

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, Mesh, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, Ui, Vec2,
    epaint::Vertex,
};

use crate::app::semibold;
use crate::theme::Theme;

/// A small, stable hash: the same chips every frame for the same panel.
fn hash(seed: u64, i: u64) -> u64 {
    let mut x = seed ^ i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x
}

fn unit(seed: u64, i: u64) -> f32 {
    (hash(seed, i) % 10_000) as f32 / 10_000.0
}

fn shade(c: Color32, by: f32) -> Color32 {
    let f = |v: u8| ((v as f32) * (1.0 + by)).clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// The outline of a chipped rectangle: points walk the edge clockwise, each pulled in by up to `amp`,
/// now and then a deeper chip, corners knocked off. Returns (outer point, matching point on the core).
fn outline(rect: Rect, amp: f32, seed: u64) -> Vec<(Pos2, Pos2)> {
    let core = rect.shrink(amp);
    let mut pts = Vec::new();
    let mut n = 0u64;
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let inner = [core.left_top(), core.right_top(), core.right_bottom(), core.left_bottom()];
    for side in 0..4 {
        let (a, b) = (corners[side], corners[(side + 1) % 4]);
        let (ia, ib) = (inner[side], inner[(side + 1) % 4]);
        let len = (b - a).length();
        let steps = ((len / 11.0).round() as usize).max(2);
        let normal = match side {
            0 => Vec2::new(0.0, 1.0),
            1 => Vec2::new(-1.0, 0.0),
            2 => Vec2::new(0.0, -1.0),
            _ => Vec2::new(1.0, 0.0),
        };
        for k in 0..steps {
            let s = k as f32 / steps as f32;
            n += 1;
            let r = unit(seed, n);
            // Mostly a hair's breadth, every few steps a chip; the corner itself is always knocked off.
            let depth = if k == 0 { amp * 0.95 } else if r > 0.86 { amp * (0.7 + 0.3 * unit(seed, n + 999)) } else { amp * 0.35 * r };
            let along = a + (b - a) * s;
            let corner_cut = if k == 0 { (b - a).normalized() * amp * 0.6 } else { Vec2::ZERO };
            pts.push((along + normal * depth + corner_cut, ia + (ib - ia) * s));
        }
    }
    pts
}

/// A chipped stone slab in `rect` with a soft top light, a drop shadow and a dark outline. Plain rounded
/// rectangle for the light theme.
pub fn slab(rect: Rect, fill: Color32, edge: Color32, seed: u64, t: &Theme) -> Shape {
    if !t.stone {
        return Shape::rect_filled(rect, CornerRadius::same(8), fill);
    }
    let amp = (rect.height().min(rect.width()) * 0.12).clamp(1.5, 3.2);
    let pts = outline(rect, amp, seed);
    let mut shapes = Vec::new();
    // Shadow: the same outline, a little lower.
    let shadow: Vec<Pos2> = pts.iter().map(|(o, _)| *o + Vec2::new(0.0, 2.0)).collect();
    shapes.push(fan(&shadow, t.shadow));
    // Body: the core rectangle plus a strip out to the chipped edge, lit from the top.
    let (top, bottom) = (rect.top(), rect.bottom());
    let tone = |p: Pos2| shade(fill, 0.06 - 0.12 * ((p.y - top) / (bottom - top).max(1.0)));
    let mut mesh = Mesh::default();
    let core = rect.shrink(amp);
    let base = mesh.vertices.len() as u32;
    for p in [core.left_top(), core.right_top(), core.right_bottom(), core.left_bottom()] {
        mesh.vertices.push(Vertex { pos: p, uv: egui::epaint::WHITE_UV, color: tone(p) });
    }
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
    let m = pts.len();
    let start = mesh.vertices.len() as u32;
    for (o, i) in &pts {
        mesh.vertices.push(Vertex { pos: *o, uv: egui::epaint::WHITE_UV, color: tone(*o) });
        mesh.vertices.push(Vertex { pos: *i, uv: egui::epaint::WHITE_UV, color: tone(*i) });
    }
    for k in 0..m as u32 {
        let next = (k + 1) % m as u32;
        let (o0, i0, o1, i1) = (start + 2 * k, start + 2 * k + 1, start + 2 * next, start + 2 * next + 1);
        mesh.add_triangle(o0, o1, i1);
        mesh.add_triangle(o0, i1, i0);
    }
    shapes.push(Shape::mesh(mesh));
    let line: Vec<Pos2> = pts.iter().map(|(o, _)| *o).collect();
    shapes.push(Shape::closed_line(line, Stroke::new(1.2, edge)));
    Shape::Vec(shapes)
}

/// The chipped outline is not convex; a fan from its centre fills it without gaps.
fn fan(pts: &[Pos2], colour: Color32) -> Shape {
    let mut mesh = Mesh::default();
    let c = pts.iter().fold(Vec2::ZERO, |acc, p| acc + p.to_vec2()) / pts.len().max(1) as f32;
    mesh.colored_vertex(c.to_pos2(), colour);
    for p in pts {
        mesh.colored_vertex(*p, colour);
    }
    let n = pts.len() as u32;
    for k in 0..n {
        mesh.add_triangle(0, 1 + k, 1 + (k + 1) % n);
    }
    Shape::mesh(mesh)
}

/// A plain rounded rectangle with an outline (the light theme).
fn framed(rect: Rect, radius: u8, fill: Color32, stroke: Stroke) -> Shape {
    Shape::Rect(egui::epaint::RectShape::new(rect, CornerRadius::same(radius), fill, stroke, egui::StrokeKind::Inside))
}

/// A stone panel around `add`, sized by its content (the painter slot is filled in afterwards).
pub fn card<R>(ui: &mut Ui, t: &Theme, seed: u64, add: impl FnOnce(&mut Ui) -> R) -> R {
    let slot = ui.painter().add(Shape::Noop);
    let margin = egui::Margin::symmetric(18, 14);
    let inner = egui::Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    let rect = inner.response.rect;
    if t.stone {
        ui.painter().set(slot, slab(rect, t.surface, t.edge, seed, t));
    } else {
        ui.painter().set(slot, framed(rect, 8, t.surface, Stroke::new(1.0, t.border)));
    }
    inner.inner
}

/// The flagstone pattern over the whole window background: courses of stones of uneven length.
pub fn backdrop(ui: &Ui, rect: Rect, t: &Theme) {
    let p = ui.painter();
    p.rect_filled(rect, 0.0, t.bg);
    if !t.stone {
        return;
    }
    let stroke = Stroke::new(1.0, t.pattern);
    let course = 54.0;
    let mut y = rect.top();
    let mut row = 0u64;
    while y < rect.bottom() {
        let y2 = (y + course).min(rect.bottom());
        p.hline(rect.x_range(), y2, stroke);
        let mut x = rect.left() - unit(7, row) * 80.0;
        let mut k = 0u64;
        while x < rect.right() {
            x += 70.0 + unit(row * 131 + 3, k) * 90.0;
            if x < rect.right() {
                p.vline(x, y..=y2, stroke);
                // A small crack now and then, for texture.
                if unit(row * 17 + 5, k) > 0.8 {
                    let cy = y + course * (0.3 + 0.4 * unit(row, k + 50));
                    p.line_segment([Pos2::new(x, cy), Pos2::new(x - 14.0, cy + 6.0)], stroke);
                }
            }
            k += 1;
        }
        y = y2;
        row += 1;
    }
}

/// A title centred between two thin rules (the game's "—— Input ——").
pub fn section(ui: &mut Ui, text: &str, t: &Theme) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), semibold(14.0), t.text);
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, galley.size().y + 4.0), Sense::hover());
    let tw = galley.size().x;
    let mid = rect.center().y;
    let gap = 12.0;
    let left = rect.center().x - tw / 2.0 - gap;
    let right = rect.center().x + tw / 2.0 + gap;
    let rule = Stroke::new(1.0, t.edge_hover);
    ui.painter().hline(rect.left() + w * 0.18..=left, mid, rule);
    ui.painter().hline(right..=rect.right() - w * 0.18, mid, rule);
    ui.painter().galley(Pos2::new(rect.center().x - tw / 2.0, rect.top() + 2.0), galley, t.text);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The bot's green (Start, Save).
    Go,
    /// The game's red (Stop).
    Danger,
    /// A dark stone button (the game's "Create").
    Plain,
}

/// A chipped stone button, smaller than the game's. Pointer on hover, not-allowed when disabled, a focus
/// ring for the keyboard.
pub fn button(ui: &mut Ui, text: &str, kind: Kind, enabled: bool, size: Vec2, t: &Theme) -> Response {
    let font = semibold(if size.y >= 38.0 { 15.0 } else { 14.0 });
    let galley = ui.painter().layout_no_wrap(text.to_string(), font.clone(), t.text);
    let size = Vec2::new(size.x.max(galley.size().x + 28.0), size.y);
    let (rect, r) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    // Drawn by hand, so tell screen readers (AccessKit) what it is.
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    let r = if enabled { r.on_hover_cursor(CursorIcon::PointingHand) } else { r.on_hover_cursor(CursorIcon::NotAllowed) };
    let down = enabled && r.is_pointer_button_down_on();
    let hot = enabled && r.hovered();
    let (fill, edge, ink) = match (kind, enabled) {
        (_, false) => (t.well, t.edge, t.grey),
        (Kind::Go, _) => (if down { t.green_press } else if hot { t.green_hover } else { t.green }, t.edge, t.on_green),
        (Kind::Danger, _) => (if down { t.danger_press } else if hot { t.danger_hover } else { t.danger }, t.danger_edge, t.on_green),
        (Kind::Plain, _) => (if down { t.press } else if hot { t.hover } else { t.well }, if hot { t.edge_hover } else { t.edge }, t.text),
    };
    let seed = r.id.value();
    let body = if t.stone {
        slab(rect, fill, edge, seed, t)
    } else {
        framed(rect, 6, fill, Stroke::new(1.0, edge))
    };
    ui.painter().add(body);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, ink);
    let at = rect.center() - galley.size() / 2.0 + Vec2::new(0.0, if down { 1.0 } else { 0.0 });
    ui.painter().galley(at, galley, ink);
    if r.has_focus() {
        ui.painter().rect_stroke(rect.expand(3.0), CornerRadius::same(4), Stroke::new(2.0, t.focus), egui::StrokeKind::Outside);
    }
    r
}

/// The selected tab as a parchment label with dark ink (the game's "Selected"); others plain text.
pub fn tab(ui: &mut Ui, text: &str, on: bool, t: &Theme) -> Response {
    let font = semibold(15.0);
    let colour = if on { t.ink } else { t.muted };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font.clone(), colour);
    let size = Vec2::new(galley.size().x + 26.0, 34.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, text));
    let r = r.on_hover_cursor(CursorIcon::PointingHand);
    if on && t.stone {
        ui.painter().add(slab(rect, t.parchment, t.edge, r.id.value(), t));
    } else if on {
        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(3.0, t.tab_line));
    } else if r.hovered() {
        let fill = if t.stone { t.well } else { t.hover };
        ui.painter().rect_filled(rect, CornerRadius::same(2), fill);
    }
    let ink = if (on && !t.stone) || (r.hovered() && !on) { t.text } else { colour };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, ink);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    if r.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), CornerRadius::same(4), Stroke::new(2.0, t.focus), egui::StrokeKind::Outside);
    }
    r
}

/// Muted helper text, for places that want the same tone as the cards.
#[allow(dead_code)]
pub fn note(text: &str, t: &Theme) -> RichText {
    RichText::new(text).color(t.muted)
}
