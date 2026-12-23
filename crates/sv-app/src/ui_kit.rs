//! T021: the shared parts of the Apple-style look (drawing only; no decisions, no texts).
//!
//! Grouped list rows, capsule and circle buttons, the iOS-style switch, the glass tab
//! selector and call bar, the background colour wash and the line icons (drawn with egui's
//! `Painter`: no emoji, no icon font). Every size and colour comes from [`look`]. Nothing
//! here logs, reads a file or asks for a repaint.

use std::f32::consts::PI;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Margin, Mesh, Pos2, Rect, Response, Sense, Shadow,
    Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::ui_theme::{color, palette_of, regular, strong};
use crate::vm::look::{self, Palette, WashSpot};
use crate::vm::sas::TalkPointer;

/// The palette of the style this `ui` draws with.
pub fn pal(ui: &Ui) -> &'static Palette {
    palette_of(ui.visuals().dark_mode)
}

fn radius(r: f32) -> CornerRadius {
    CornerRadius::same(r.round().clamp(0.0, 255.0) as u8)
}

/// Dimmed look of a disabled control.
fn dim(c: Color32, enabled: bool) -> Color32 {
    if enabled { c } else { c.gamma_multiply(0.4) }
}

// ---------------------------------------------------------------------------
// Icons (24 x 24 design grid, after the SVG paths of the design source)
// ---------------------------------------------------------------------------

/// A line icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Handset.
    Phone,
    /// Handset down (reject / end).
    PhoneDown,
    /// Paper plane (send an invite).
    Send,
    /// Inbox (received an invite).
    Inbox,
    /// Padlock.
    Lock,
    /// House.
    Home,
    /// Globe.
    Globe,
    /// Microphone.
    Mic,
    /// Microphone, crossed out.
    MicOff,
    /// Headphones.
    Headphones,
    /// Headphones, crossed out.
    HeadphonesOff,
    /// Left chevron.
    Back,
    /// Right chevron.
    Chevron,
    /// Down chevron (a closed disclosure row).
    ChevronDown,
    /// Up chevron (an open disclosure row).
    ChevronUp,
    /// Up/down chevrons (a value that opens a list).
    UpDown,
    /// Check mark.
    Check,
    /// Keyboard.
    Keyboard,
    /// Person.
    Person,
    /// Exclamation mark (warning).
    Exclaim,
    /// Cross (error).
    Cross,
}

/// Maps the 24-unit design grid onto `rect`.
struct Grid {
    o: Pos2,
    s: f32,
}

impl Grid {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.o.x + x * self.s, self.o.y + y * self.s)
    }

    /// Points of an elliptic arc (degrees, y down: 90° is straight down).
    fn arc(&self, c: [f32; 2], r: [f32; 2], from: f32, to: f32, out: &mut Vec<Pos2>) {
        const STEPS: u16 = 12;
        for i in 0..=STEPS {
            let a = (from + (to - from) * f32::from(i) / f32::from(STEPS)) * PI / 180.0;
            out.push(self.p(c[0] + r[0] * a.cos(), c[1] + r[1] * a.sin()));
        }
    }

    fn line(&self, painter: &egui::Painter, pts: &[[f32; 2]], stroke: Stroke) {
        let v: Vec<Pos2> = pts.iter().map(|q| self.p(q[0], q[1])).collect();
        painter.add(Shape::line(v, stroke));
    }

    fn closed(&self, painter: &egui::Painter, pts: Vec<Pos2>, stroke: Stroke) {
        painter.add(Shape::closed_line(pts, stroke));
    }

    /// Rounded rectangle `[x0, y0, x1, y1]` on the grid.
    fn rrect(&self, painter: &egui::Painter, b: [f32; 4], r: f32, stroke: Stroke) {
        let rect = Rect::from_min_max(self.p(b[0], b[1]), self.p(b[2], b[3]));
        painter.rect_stroke(rect, radius(r * self.s), stroke, StrokeKind::Middle);
    }
}

/// Paints `icon` into the square `rect` with line colour `c`; `w` is the line width on the
/// 24-unit grid (≈ the SVG `stroke-width`).
pub fn paint_icon(painter: &egui::Painter, icon: Icon, rect: Rect, c: Color32, w: f32) {
    let side = rect.width().min(rect.height());
    let g = Grid {
        o: rect.center() - vec2(side, side) / 2.0,
        s: side / 24.0,
    };
    let st = Stroke::new((w * g.s).max(1.0), c);
    match icon {
        Icon::Phone => {
            let mut v = vec![g.p(5.0, 4.0), g.p(9.0, 4.0), g.p(11.0, 9.0), g.p(8.5, 10.5)];
            g.arc([18.37, 5.63], [11.0, 11.0], 167.0, 103.0, &mut v);
            v.extend([g.p(15.0, 13.0), g.p(20.0, 15.0), g.p(20.0, 19.0)]);
            g.arc([18.0, 19.0], [2.0, 2.0], 0.0, 90.0, &mut v);
            g.arc([18.97, 5.03], [16.0, 16.0], 93.5, 176.5, &mut v);
            g.arc([5.0, 6.0], [2.0, 2.0], 180.0, 270.0, &mut v);
            g.closed(painter, v, st);
        }
        Icon::PhoneDown => {
            let mut v = Vec::new();
            // Upper curve: a flat arc over the handset.
            g.arc([12.0, 22.0], [9.0, 10.0], 216.0, 324.0, &mut v);
            v.extend([g.p(19.0, 17.0), g.p(15.0, 15.5), g.p(15.0, 12.5)]);
            g.arc([12.0, 22.04], [9.54, 9.54], 288.0, 252.0, &mut v);
            v.extend([g.p(9.0, 15.5), g.p(5.0, 17.0)]);
            g.closed(painter, v, st);
        }
        Icon::Send => {
            g.line(painter, &[[21.0, 3.0], [10.0, 14.0]], st);
            let v = vec![
                g.p(21.0, 3.0),
                g.p(14.0, 21.0),
                g.p(10.0, 14.0),
                g.p(3.0, 10.0),
            ];
            g.closed(painter, v, st);
        }
        Icon::Inbox => {
            g.line(
                painter,
                &[
                    [3.0, 13.0],
                    [8.0, 13.0],
                    [9.5, 16.0],
                    [14.5, 16.0],
                    [16.0, 13.0],
                    [21.0, 13.0],
                ],
                st,
            );
            let v = vec![
                g.p(5.0, 5.0),
                g.p(19.0, 5.0),
                g.p(21.0, 13.0),
                g.p(21.0, 19.0),
                g.p(3.0, 19.0),
                g.p(3.0, 13.0),
            ];
            g.closed(painter, v, st);
        }
        Icon::Lock => {
            g.rrect(painter, [5.0, 11.0, 19.0, 20.0], 2.0, st);
            let mut v = vec![g.p(8.0, 11.0)];
            g.arc([12.0, 8.0], [4.0, 4.0], 180.0, 360.0, &mut v);
            v.push(g.p(16.0, 11.0));
            painter.add(Shape::line(v, st));
        }
        Icon::Home => {
            g.line(painter, &[[4.0, 11.0], [12.0, 4.0], [20.0, 11.0]], st);
            g.line(
                painter,
                &[[6.0, 10.0], [6.0, 19.0], [18.0, 19.0], [18.0, 10.0]],
                st,
            );
        }
        Icon::Globe => {
            painter.circle_stroke(g.p(12.0, 12.0), 9.0 * g.s, st);
            g.line(painter, &[[3.0, 12.0], [21.0, 12.0]], st);
            let mut v = Vec::new();
            g.arc([12.0, 12.0], [4.5, 9.0], 0.0, 360.0, &mut v);
            painter.add(Shape::line(v, st));
        }
        Icon::Mic | Icon::MicOff => {
            g.rrect(painter, [9.0, 3.0, 15.0, 14.0], 3.0, st);
            let mut v = Vec::new();
            g.arc([12.0, 11.0], [7.0, 7.0], 180.0, 0.0, &mut v);
            painter.add(Shape::line(v, st));
            g.line(painter, &[[12.0, 18.0], [12.0, 21.0]], st);
            if icon == Icon::MicOff {
                g.line(painter, &[[4.0, 3.0], [20.0, 21.0]], st);
            }
        }
        Icon::Headphones | Icon::HeadphonesOff => {
            let mut v = vec![g.p(4.0, 14.0), g.p(4.0, 12.0)];
            g.arc([12.0, 12.0], [8.0, 8.0], 180.0, 360.0, &mut v);
            v.extend([g.p(20.0, 12.0), g.p(20.0, 14.0)]);
            painter.add(Shape::line(v, st));
            g.rrect(painter, [3.0, 14.0, 7.0, 20.0], 1.5, st);
            g.rrect(painter, [17.0, 14.0, 21.0, 20.0], 1.5, st);
            if icon == Icon::HeadphonesOff {
                g.line(painter, &[[3.0, 3.0], [21.0, 21.0]], st);
            }
        }
        Icon::Back => g.line(painter, &[[15.0, 5.0], [8.0, 12.0], [15.0, 19.0]], st),
        Icon::Chevron => g.line(painter, &[[9.0, 5.0], [16.0, 12.0], [9.0, 19.0]], st),
        Icon::ChevronDown => g.line(painter, &[[5.0, 9.0], [12.0, 16.0], [19.0, 9.0]], st),
        Icon::ChevronUp => g.line(painter, &[[5.0, 15.0], [12.0, 8.0], [19.0, 15.0]], st),
        Icon::UpDown => {
            g.line(painter, &[[8.0, 9.0], [12.0, 5.0], [16.0, 9.0]], st);
            g.line(painter, &[[8.0, 15.0], [12.0, 19.0], [16.0, 15.0]], st);
        }
        Icon::Check => g.line(painter, &[[5.0, 12.5], [9.5, 17.0], [19.0, 7.5]], st),
        Icon::Keyboard => {
            g.rrect(painter, [3.0, 6.0, 21.0, 18.0], 2.0, st);
            for x in [7.0, 11.0, 15.0] {
                painter.circle_filled(g.p(x, 10.0), 0.9 * w * g.s, c);
            }
            g.line(painter, &[[8.0, 14.0], [16.0, 14.0]], st);
        }
        Icon::Person => {
            painter.circle_stroke(g.p(12.0, 8.5), 4.0 * g.s, st);
            let mut v = Vec::new();
            g.arc([12.0, 21.0], [8.0, 8.0], 180.0, 360.0, &mut v);
            painter.add(Shape::line(v, st));
        }
        Icon::Exclaim => {
            g.line(painter, &[[12.0, 5.0], [12.0, 14.0]], st);
            painter.circle_filled(g.p(12.0, 19.0), 1.1 * w * g.s, c);
        }
        Icon::Cross => {
            g.line(painter, &[[6.0, 6.0], [18.0, 18.0]], st);
            g.line(painter, &[[18.0, 6.0], [6.0, 18.0]], st);
        }
    }
}

// ---------------------------------------------------------------------------
// Background wash and glass
// ---------------------------------------------------------------------------

/// The wash mesh of one window size and appearance (built once, shared afterwards).
#[derive(Clone)]
struct WashCache {
    key: [u32; 6],
    mesh: Arc<Mesh>,
}

/// egui memory id of [`WashCache`].
const WASH_ID: u64 = 0x5356_5741_5348_0001;

fn add_spot(mesh: &mut Mesh, rect: Rect, s: &WashSpot) {
    let (rings, segs) = (look::WASH_RINGS, look::WASH_SEGMENTS);
    let c = pos2(
        rect.left() + s.at[0] * rect.width(),
        rect.top() + s.at[1] * rect.height(),
    );
    let tint = |ring: u32| {
        let al = f32::from(s.color[3]) * look::wash_falloff(ring, rings);
        Color32::from_rgba_unmultiplied(s.color[0], s.color[1], s.color[2], al.round() as u8)
    };
    let base = u32::try_from(mesh.vertices.len()).unwrap_or(0);
    mesh.colored_vertex(c, tint(0));
    for ring in 1..=rings {
        let f = ring as f32 / rings as f32;
        for k in 0..segs {
            let a = 2.0 * PI * k as f32 / segs as f32;
            let p = c + vec2(s.radius[0] * f * a.cos(), s.radius[1] * f * a.sin());
            mesh.colored_vertex(p, tint(ring));
        }
    }
    let v = |ring: u32, k: u32| base + 1 + (ring - 1) * segs + (k % segs);
    for k in 0..segs {
        mesh.add_triangle(base, v(1, k), v(1, k + 1));
    }
    for ring in 1..rings {
        for k in 0..segs {
            mesh.add_triangle(v(ring, k), v(ring + 1, k), v(ring + 1, k + 1));
            mesh.add_triangle(v(ring, k), v(ring + 1, k + 1), v(ring, k + 1));
        }
    }
}

/// The very subtle blue/green colour wash at the top corners (and the bottom on the call
/// screen). The mesh is built only when the window size or appearance changes; every other
/// frame shares it (no allocation for it per frame).
pub fn wash(ui: &Ui, rect: Rect, bottom: bool) {
    let p = pal(ui);
    let key = [
        rect.left().to_bits(),
        rect.top().to_bits(),
        rect.width().to_bits(),
        rect.height().to_bits(),
        u32::from(ui.visuals().dark_mode),
        u32::from(bottom),
    ];
    let id = Id::unique(WASH_ID);
    let cached = ui
        .ctx()
        .data(|d| d.get_temp::<WashCache>(id))
        .filter(|c| c.key == key);
    let mesh = match cached {
        Some(c) => c.mesh,
        None => {
            let mut m = Mesh::default();
            for s in &p.wash_top {
                add_spot(&mut m, rect, s);
            }
            if bottom {
                add_spot(&mut m, rect, &p.wash_bottom);
            }
            let m = Arc::new(m);
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    id,
                    WashCache {
                        key,
                        mesh: Arc::clone(&m),
                    },
                );
            });
            m
        }
    };
    ui.painter().with_clip_rect(rect).add(Shape::Mesh(mesh));
}

/// "Glass": translucent fill, a thin light border and a soft shadow (no real blur).
pub fn glass(painter: &egui::Painter, rect: Rect, r: f32, p: &Palette) {
    let shadow = Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: color(p.glass_shadow),
    };
    painter.add(shadow.as_shape(rect, radius(r)));
    painter.rect(
        rect,
        radius(r),
        color(p.glass),
        Stroke::new(1.0, color(p.glass_border)),
        StrokeKind::Inside,
    );
}

/// The centred glass tab selector of the top bar; returns the tab clicked.
pub fn tab_selector(
    ui: &mut Ui,
    window: Rect,
    labels: [&str; 2],
    selected: usize,
) -> Option<usize> {
    let p = pal(ui);
    let at = |b: look::Box4| {
        Rect::from_min_max(window.min + vec2(b[0], b[1]), window.min + vec2(b[2], b[3]))
    };
    let capsule = at(look::selector_capsule(window.width()));
    glass(ui.painter(), capsule, capsule.height() / 2.0, p);
    let mut clicked = None;
    for (i, (tab, label)) in look::selector_tabs(window.width())
        .into_iter()
        .zip(labels)
        .enumerate()
    {
        let rect = at(tab);
        let resp = ui.interact(rect, Id::unique((WASH_ID, 7_u8, i)), Sense::click());
        let on = i == selected;
        if on {
            let sh = Shadow {
                offset: [0, 1],
                blur: 4,
                spread: 0,
                color: Color32::from_black_alpha(36),
            };
            ui.painter()
                .add(sh.as_shape(rect, radius(rect.height() / 2.0)));
            ui.painter()
                .rect_filled(rect, radius(rect.height() / 2.0), color(p.selected_tab));
        }
        let (font, c) = if on {
            (strong(look::SEG_TEXT), color(p.text))
        } else if resp.hovered() {
            (regular(look::SEG_TEXT), color(p.text))
        } else {
            (regular(look::SEG_TEXT), color(p.muted))
        };
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, label, font, c);
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// The bottom privacy line: lock icon + text, centred in `rect`.
pub fn footer(ui: &Ui, rect: Rect, text: &str) {
    let p = pal(ui);
    let c = color(p.muted);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), regular(look::FOOTER), c);
    let icon_side = 14.0;
    let gap = 7.0;
    let total = icon_side + gap + galley.size().x;
    let left = rect.center().x - total / 2.0;
    let icon_rect = Rect::from_center_size(
        pos2(left + icon_side / 2.0, rect.center().y),
        vec2(icon_side, icon_side),
    );
    paint_icon(ui.painter(), Icon::Lock, icon_rect, c, 1.8);
    let pos = pos2(
        left + icon_side + gap,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(pos, galley, c);
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

/// Large page title.
pub fn title(ui: &mut Ui, text: &str) {
    let c = color(pal(ui).text);
    ui.label(
        egui::RichText::new(text)
            .font(strong(look::LARGE_TITLE))
            .color(c),
    );
}

/// Body text.
pub fn body(ui: &mut Ui, text: &str) {
    let c = color(pal(ui).text);
    ui.label(egui::RichText::new(text).font(regular(look::BODY)).color(c));
}

/// Secondary-coloured text at body size (the line under a page title).
pub fn lead(ui: &mut Ui, text: &str) {
    let c = color(pal(ui).muted);
    ui.label(egui::RichText::new(text).font(regular(look::BODY)).color(c));
}

/// A centred line: an optional coloured dot or icon in front of secondary text.
pub fn status_line(ui: &mut Ui, mark: Option<Color32>, ic: Option<Icon>, text: &str) {
    let p = pal(ui);
    let c = color(p.muted);
    let width = ui.available_width();
    let lead_w = if mark.is_some() || ic.is_some() {
        22.0
    } else {
        0.0
    };
    let galley = ui.painter().layout(
        text.to_owned(),
        regular(look::SECONDARY),
        c,
        (width - lead_w).max(60.0),
    );
    let h = galley.size().y.max(18.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let total = lead_w + galley.size().x;
    let left = rect.center().x - total / 2.0;
    let first = galley.rows.first().map_or(h, |r| r.height());
    let mc = pos2(left + 7.0, rect.top() + first / 2.0);
    if let Some(m) = mark {
        ui.painter().circle_filled(mc, 4.0, m);
    }
    if let Some(ic) = ic {
        paint_icon(
            ui.painter(),
            ic,
            Rect::from_center_size(mc, vec2(15.0, 15.0)),
            c,
            1.8,
        );
    }
    ui.painter()
        .galley(pos2(left + lead_w, rect.top()), galley, c);
}

/// The raised card of the ready screen.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    let pad = look::CARD_PAD as i8;
    egui::Frame::new()
        .fill(color(p.card))
        .corner_radius(radius(look::CARD_RADIUS))
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Secondary text (wraps).
pub fn secondary(ui: &mut Ui, text: &str) {
    let c = color(pal(ui).muted);
    ui.label(
        egui::RichText::new(text)
            .font(regular(look::SECONDARY))
            .color(c),
    );
}

/// Strong text of `size`.
pub fn strong_text(ui: &mut Ui, text: &str, size: f32) {
    let c = color(pal(ui).text);
    ui.label(egui::RichText::new(text).font(strong(size)).color(c));
}

/// Inset under/above a group (section labels and notes line up with the row text).
fn inset<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let m = look::ROW_INSET as i8;
    egui::Frame::new()
        .inner_margin(Margin {
            left: m,
            right: m,
            top: 0,
            bottom: 0,
        })
        .show(ui, add)
        .inner
}

/// A section label above a group.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(look::GROUP_GAP - ui.spacing().item_spacing.y);
    let c = color(pal(ui).muted);
    inset(ui, |ui| {
        ui.label(
            egui::RichText::new(text)
                .font(strong(look::SECTION))
                .color(c),
        );
    });
    ui.add_space(look::SECTION_GAP - ui.spacing().item_spacing.y);
}

/// A note under a group (secondary, wraps, never shortened).
pub fn note(ui: &mut Ui, text: &str) {
    inset(ui, |ui| secondary(ui, text));
}

/// Kind of an inline notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// Amber "!".
    Warn,
    /// Red "×".
    Error,
    /// Green check.
    Ok,
}

/// An inline notice: a small coloured badge and wrapped text in the normal text colour.
pub fn notice(ui: &mut Ui, kind: Notice, text: &str) {
    let p = pal(ui);
    let (badge, ic) = match kind {
        Notice::Warn => (color(p.amber), Icon::Exclaim),
        Notice::Error => (color(p.red), Icon::Cross),
        Notice::Ok => (color(p.green), Icon::Check),
    };
    let side = 20.0;
    let gap = 10.0;
    let width = ui.available_width().max(side + gap + 40.0);
    let galley = ui.painter().layout(
        text.to_owned(),
        regular(look::BODY - 1.0),
        color(p.text),
        width - side - gap,
    );
    let h = galley.size().y.max(side);
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let first_line = galley.rows.first().map_or(side, |r| r.height());
    let center = pos2(rect.left() + side / 2.0, rect.top() + first_line / 2.0);
    ui.painter().circle_filled(center, side / 2.0, badge);
    paint_icon(
        ui.painter(),
        ic,
        Rect::from_center_size(center, vec2(side, side) * 0.62),
        Color32::WHITE,
        3.2,
    );
    ui.painter().galley(
        pos2(rect.left() + side + gap, rect.top()),
        galley,
        color(p.text),
    );
}

// ---------------------------------------------------------------------------
// Grouped rows
// ---------------------------------------------------------------------------

/// A rounded group of rows with inset separators.
pub struct Group<'u> {
    ui: &'u mut Ui,
    rows: u32,
}

/// Draws a group; `add` adds its rows.
pub fn group<R>(ui: &mut Ui, add: impl FnOnce(&mut Group<'_>) -> R) -> R {
    let p = pal(ui);
    egui::Frame::new()
        .fill(color(p.card))
        .corner_radius(radius(look::GROUP_RADIUS))
        .shadow(Shadow {
            offset: [0, 1],
            blur: 2,
            spread: 0,
            color: Color32::from_black_alpha(10),
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut g = Group { ui, rows: 0 };
            add(&mut g)
        })
        .inner
}

impl Group<'_> {
    /// Separator above a row (not above the first) from `x` to the right edge.
    fn separator(&mut self, top: f32, x: f32) {
        if self.rows > 0 {
            let p = pal(self.ui);
            let right = self.ui.max_rect().right();
            self.ui.painter().line_segment(
                [pos2(x, top), pos2(right, top)],
                Stroke::new(1.0, color(p.sep)),
            );
        }
        self.rows += 1;
    }

    /// Allocates a full-width row of `h` (≥ 44) and paints the separator and hover tint.
    fn row(&mut self, h: f32, sep_x: f32, sense: Sense) -> (Rect, Response) {
        let width = self.ui.available_width();
        let (rect, resp) = self
            .ui
            .allocate_exact_size(vec2(width, h.max(look::HIT)), sense);
        self.separator(rect.top(), rect.left() + sep_x);
        if resp.hovered() && sense.senses_click() {
            let p = pal(self.ui);
            self.ui.painter().rect_filled(
                rect.shrink(3.0),
                radius(10.0),
                color(p.fill).gamma_multiply(0.6),
            );
        }
        (rect, resp)
    }

    /// Navigation row: coloured badge with a white icon, title, optional subtitle, chevron.
    pub fn nav(&mut self, ic: Icon, badge: Color32, title: &str, sub: Option<&str>) -> Response {
        let p = pal(self.ui);
        let width = self.ui.available_width();
        let text_x = look::ROW_INSET + look::BADGE + look::BADGE_GAP;
        let wrap = (width - text_x - 16.0 - look::ROW_INSET - 8.0).max(60.0);
        let t = self.ui.painter().layout(
            title.to_owned(),
            strong(look::ROW_TITLE),
            color(p.text),
            wrap,
        );
        let s = sub.map(|s| {
            self.ui
                .painter()
                .layout(s.to_owned(), regular(look::SECONDARY), color(p.muted), wrap)
        });
        let text_h = t.size().y + s.as_ref().map_or(0.0, |s| 2.0 + s.size().y);
        let h = (text_h.max(look::BADGE) + 2.0 * look::ROW_PAD_Y).max(look::HIT);
        let (rect, resp) = self.row(h, text_x, Sense::click());
        let painter = self.ui.painter();
        let badge_rect = Rect::from_min_size(
            pos2(
                rect.left() + look::ROW_INSET,
                rect.center().y - look::BADGE / 2.0,
            ),
            vec2(look::BADGE, look::BADGE),
        );
        painter.rect_filled(badge_rect, radius(look::BADGE_RADIUS), badge);
        paint_icon(painter, ic, badge_rect.shrink(7.0), Color32::WHITE, 2.0);
        let mut y = rect.center().y - text_h / 2.0;
        let x = rect.left() + text_x;
        let th = t.size().y;
        painter.galley(pos2(x, y), t, color(p.text));
        y += th + 2.0;
        if let Some(s) = s {
            painter.galley(pos2(x, y), s, color(p.muted));
        }
        let chev = Rect::from_center_size(
            pos2(rect.right() - look::ROW_INSET - 8.0, rect.center().y),
            vec2(16.0, 16.0),
        );
        paint_icon(painter, Icon::Chevron, chev, color(p.muted), 2.0);
        resp
    }

    /// Choice row: title, subtitle, blue check mark when selected.
    pub fn option(&mut self, title: &str, sub: Option<&str>, selected: bool) -> Response {
        let p = pal(self.ui);
        let width = self.ui.available_width();
        let wrap = (width - 2.0 * look::ROW_INSET - 32.0).max(60.0);
        let t = self.ui.painter().layout(
            title.to_owned(),
            regular(look::ROW_TITLE),
            color(p.text),
            wrap,
        );
        let s = sub.map(|s| {
            self.ui
                .painter()
                .layout(s.to_owned(), regular(look::SECONDARY), color(p.muted), wrap)
        });
        let text_h = t.size().y + s.as_ref().map_or(0.0, |s| 2.0 + s.size().y);
        let (rect, resp) = self.row(
            text_h + 2.0 * look::ROW_PAD_Y,
            look::ROW_INSET,
            Sense::click(),
        );
        let painter = self.ui.painter();
        let x = rect.left() + look::ROW_INSET;
        let mut y = rect.center().y - text_h / 2.0;
        let th = t.size().y;
        painter.galley(pos2(x, y), t, color(p.text));
        y += th + 2.0;
        if let Some(s) = s {
            painter.galley(pos2(x, y), s, color(p.muted));
        }
        if selected {
            let r = Rect::from_center_size(
                pos2(rect.right() - look::ROW_INSET - 10.0, rect.center().y),
                vec2(20.0, 20.0),
            );
            paint_icon(painter, Icon::Check, r, color(p.blue), 2.4);
        }
        resp
    }

    /// Switch row; returns `true` when the user flipped it (`on` is updated).
    pub fn toggle(&mut self, title: &str, on: &mut bool, enabled: bool) -> bool {
        let p = pal(self.ui);
        let width = self.ui.available_width();
        let wrap = (width - 2.0 * look::ROW_INSET - look::TOGGLE[0] - 12.0).max(60.0);
        let t = self.ui.painter().layout(
            title.to_owned(),
            regular(look::ROW_TITLE),
            dim(color(p.text), enabled),
            wrap,
        );
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, resp) = self.row(t.size().y + 2.0 * look::ROW_PAD_Y, look::ROW_INSET, sense);
        let changed = enabled && resp.clicked();
        if changed {
            *on = !*on;
        }
        let painter = self.ui.painter();
        let th = t.size().y;
        painter.galley(
            pos2(rect.left() + look::ROW_INSET, rect.center().y - th / 2.0),
            t,
            color(p.text),
        );
        let sw = Rect::from_min_size(
            pos2(
                rect.right() - look::ROW_INSET - look::TOGGLE[0],
                rect.center().y - look::TOGGLE[1] / 2.0,
            ),
            vec2(look::TOGGLE[0], look::TOGGLE[1]),
        );
        switch(painter, sw, *on, enabled, p);
        changed
    }

    /// Blue text action row ("Cihazları listele").
    pub fn action(&mut self, text: &str, enabled: bool) -> Response {
        let p = pal(self.ui);
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let width = self.ui.available_width();
        let t = self.ui.painter().layout(
            text.to_owned(),
            regular(look::ROW_TITLE),
            dim(color(p.blue), enabled),
            (width - 2.0 * look::ROW_INSET).max(60.0),
        );
        let (rect, resp) = self.row(t.size().y + 2.0 * look::ROW_PAD_Y, look::ROW_INSET, sense);
        let th = t.size().y;
        self.ui.painter().galley(
            pos2(rect.left() + look::ROW_INSET, rect.center().y - th / 2.0),
            t,
            color(p.blue),
        );
        resp
    }

    /// Row with free content (widgets) and the row padding.
    pub fn custom<R>(&mut self, add: impl FnOnce(&mut Ui) -> R) -> R {
        let top = self.ui.cursor().top();
        let x = self.ui.max_rect().left() + look::ROW_INSET;
        self.separator(top, x);
        let m = look::ROW_INSET as i8;
        egui::Frame::new()
            .inner_margin(Margin {
                left: m,
                right: m,
                top: 6,
                bottom: 6,
            })
            .show(self.ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(look::HIT - 12.0);
                ui.spacing_mut().item_spacing.y = look::ITEM_SPACING[1];
                add(ui)
            })
            .inner
    }

    /// A label on the left and widgets on the right of one row (in a narrow window the
    /// widgets follow the label and wrap; `right` adds them right-to-left in a wide one).
    pub fn labelled<R>(&mut self, label: &str, right: impl FnOnce(&mut Ui) -> R) -> R {
        self.custom(|ui| {
            let wide = ui.available_width() >= look::WIDE_ROW;
            let c = color(pal(ui).text);
            let text = egui::RichText::new(label)
                .font(regular(look::ROW_TITLE))
                .color(c);
            if wide {
                ui.horizontal(|ui| {
                    ui.set_min_height(look::HIT - 12.0);
                    ui.label(text);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right)
                        .inner
                })
                .inner
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.label(text);
                    right(ui)
                })
                .inner
            }
        })
    }

    /// A secondary text row (wraps).
    pub fn secondary(&mut self, text: &str) {
        self.custom(|ui| secondary(ui, text));
    }

    /// A notice row.
    pub fn notice(&mut self, kind: Notice, text: &str) {
        self.custom(|ui| {
            ui.add_space(4.0);
            notice(ui, kind, text);
            ui.add_space(4.0);
        });
    }
}

/// iOS-style switch.
fn switch(painter: &egui::Painter, rect: Rect, on: bool, enabled: bool, p: &Palette) {
    let track = if on {
        color(p.green)
    } else {
        color(p.toggle_off)
    };
    painter.rect_filled(rect, radius(rect.height() / 2.0), dim(track, enabled));
    let r = rect.height() / 2.0 - 2.0;
    let cx = if on {
        rect.right() - 2.0 - r
    } else {
        rect.left() + 2.0 + r
    };
    let c = pos2(cx, rect.center().y);
    painter.circle_filled(c + vec2(0.0, 1.0), r + 0.5, Color32::from_black_alpha(40));
    painter.circle_filled(c, r, dim(Color32::WHITE, enabled));
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

/// Primary action: a full-width filled capsule with white text (and an optional icon).
pub fn capsule(
    ui: &mut Ui,
    text: &str,
    ic: Option<Icon>,
    fill: Color32,
    enabled: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text.to_owned(),
        strong(look::BUTTON),
        Color32::WHITE,
        (width - 64.0).max(60.0),
    );
    let h = (galley.size().y + 16.0).max(look::CAPSULE_H);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), sense);
    let mut f = dim(fill, enabled);
    if resp.hovered() && enabled {
        f = f.gamma_multiply(0.92);
    }
    ui.painter()
        .rect_filled(rect, radius(look::CAPSULE_H / 2.0), f);
    let icon_w = if ic.is_some() { 19.0 + 9.0 } else { 0.0 };
    let total = icon_w + galley.size().x;
    let left = rect.center().x - total / 2.0;
    if let Some(ic) = ic {
        let r = Rect::from_center_size(pos2(left + 9.5, rect.center().y), vec2(19.0, 19.0));
        paint_icon(ui.painter(), ic, r, Color32::WHITE, 2.0);
    }
    let gh = galley.size().y;
    ui.painter().galley(
        pos2(left + icon_w, rect.center().y - gh / 2.0),
        galley,
        Color32::WHITE,
    );
    resp
}

/// T022 "hold to talk": a full-width capsule (≥ [`look::HIT`] high) with a microphone icon,
/// blue at rest and green while `talking`. It reports the raw pointer facts of this frame
/// ([`TalkPointer`]: a pointer button went down on it and is still down, the primary button is
/// down); whether that means "talk" is decided by [`crate::vm::sas::talk_wanted`]. It senses
/// drags only and is not focusable: no keyboard key can press or latch it, and it has no click
/// semantics.
pub fn hold_button(ui: &mut Ui, text: &str, talking: bool, enabled: bool) -> TalkPointer {
    let p = pal(ui);
    let sense = if enabled { Sense::DRAG } else { Sense::hover() };
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text.to_owned(),
        strong(look::BUTTON),
        Color32::WHITE,
        (width - 64.0).max(60.0),
    );
    let h = (galley.size().y + 16.0).max(look::CAPSULE_H).max(look::HIT);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), sense);
    let pointer = TalkPointer {
        enabled,
        down_on: resp.is_pointer_button_down_on(),
        primary_down: ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary)),
    };
    // Colour only; the talk decision is `vm::sas::talk_wanted`.
    let held = enabled && pointer.down_on && pointer.primary_down;
    let base = if talking || held {
        p.green_fill
    } else {
        p.blue
    };
    let mut f = dim(color(base), enabled);
    if resp.hovered() && enabled && !held {
        f = f.gamma_multiply(0.92);
    }
    ui.painter()
        .rect_filled(rect, radius(look::CAPSULE_H / 2.0), f);
    let icon_w = 19.0 + 9.0;
    let left = rect.center().x - (icon_w + galley.size().x) / 2.0;
    let r = Rect::from_center_size(pos2(left + 9.5, rect.center().y), vec2(19.0, 19.0));
    paint_icon(ui.painter(), Icon::Mic, r, Color32::WHITE, 2.0);
    let gh = galley.size().y;
    ui.painter().galley(
        pos2(left + icon_w, rect.center().y - gh / 2.0),
        galley,
        Color32::WHITE,
    );
    pointer
}

/// Secondary action: a full-width grey capsule with normal text.
pub fn plain_capsule(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let p = pal(ui);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text.to_owned(),
        strong(look::BUTTON),
        dim(color(p.text), enabled),
        (width - 48.0).max(60.0),
    );
    let h = (galley.size().y + 16.0).max(look::HIT);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), sense);
    let f = if resp.hovered() && enabled {
        p.fill_hover
    } else {
        p.fill
    };
    ui.painter().rect_filled(rect, radius(h / 2.0), color(f));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color(p.text));
    resp
}

/// Small in-row action: a grey capsule with blue text, in a 44-high target.
pub fn small_capsule(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let p = pal(ui);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        strong(look::SEG_TEXT),
        dim(color(p.blue_on_fill), enabled),
    );
    let w = galley.size().x + 28.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, look::HIT), sense);
    let vis = Rect::from_center_size(rect.center(), vec2(w, look::SMALL_CAPSULE_H));
    let f = if resp.hovered() && enabled {
        p.fill_hover
    } else {
        p.fill
    };
    ui.painter()
        .rect_filled(vis, radius(look::SMALL_CAPSULE_H / 2.0), color(f));
    ui.painter().galley(
        vis.center() - galley.size() / 2.0,
        galley,
        color(p.blue_on_fill),
    );
    resp
}

/// A static "waiting" mark: three dots in the secondary colour, then `text`. Nothing moves,
/// so nothing asks for a repaint (the window repaints at the app's own slow tick).
pub fn waiting(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(26.0, 18.0), Sense::hover());
        for k in 0..3_u8 {
            let c = pos2(rect.left() + 5.0 + 8.0 * f32::from(k), rect.center().y);
            ui.painter().circle_filled(c, 2.5, color(p.muted));
        }
        secondary(ui, text);
    });
}

/// A full-width disclosure row: `title` on the left, a chevron on the right (down when
/// closed, up when open); the whole row is the target. The open/closed state is egui's
/// collapsing state under the same id `CollapsingHeader::id_salt(salt)` uses. Returns what
/// `add` returned while the body is shown.
pub fn disclosure<R>(
    ui: &mut Ui,
    title: &str,
    salt: &str,
    bold: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let p = pal(ui);
    let id = ui.make_persistent_id(egui::IdSalt::new(salt));
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    let font = if bold {
        strong(look::ROW_TITLE)
    } else {
        regular(look::ROW_TITLE)
    };
    let width = ui.available_width();
    let galley = ui.painter().layout(
        title.to_owned(),
        font,
        color(p.text),
        (width - 32.0).max(60.0),
    );
    let h = (galley.size().y + 8.0).max(look::HIT);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
    if resp.clicked() {
        state.set_open(!state.is_open());
    }
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, radius(8.0), color(p.fill).gamma_multiply(0.5));
    }
    let gh = galley.size().y;
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - gh / 2.0),
        galley,
        color(p.text),
    );
    let ic = if state.is_open() {
        Icon::ChevronUp
    } else {
        Icon::ChevronDown
    };
    let chev = Rect::from_center_size(pos2(rect.right() - 9.0, rect.center().y), vec2(16.0, 16.0));
    paint_icon(ui.painter(), ic, chev, color(p.muted), 2.0);
    state.show_body_unindented(ui, add).map(|r| r.inner)
}

/// The list icon of a picker (`ComboBox::icon`): up/down chevrons instead of egui's triangle.
pub fn picker_icon(ui: &Ui, rect: Rect, visuals: &egui::style::WidgetVisuals, _open: bool) {
    paint_icon(
        ui.painter(),
        Icon::UpDown,
        rect,
        visuals.fg_stroke.color,
        2.0,
    );
}

/// Width of [`small_capsule`] for `text` (for laying out a row before drawing it).
fn small_capsule_width(ui: &Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), strong(look::SEG_TEXT), Color32::WHITE)
        .size()
        .x
        + 28.0
}

/// Inside a group row: `label` on the left; on the right edge `status` (secondary colour, or
/// the text colour and semibold when `strong_status`) followed by small capsules, aligned to
/// the same right edge as the switches of the neighbouring rows. When the label and the right
/// part do not fit side by side, the right part moves to a second line (still right-aligned);
/// in a very narrow row it wraps left to right. Returns the index of the enabled capsule that
/// was clicked.
pub fn trailing_row(
    ui: &mut Ui,
    label: &str,
    status: &str,
    strong_status: bool,
    buttons: &[(&str, bool)],
) -> Option<usize> {
    let p = pal(ui);
    let gap = ui.spacing().item_spacing.x;
    let (status_font, status_c) = if strong_status {
        (strong(look::BODY), color(p.text))
    } else {
        (regular(look::SECONDARY), color(p.muted))
    };
    let status_w = ui
        .painter()
        .layout_no_wrap(status.to_owned(), status_font.clone(), status_c)
        .size()
        .x;
    let buttons_w: f32 = buttons
        .iter()
        .map(|(t, _)| small_capsule_width(ui, t) + gap)
        .sum();
    let right_w = status_w + buttons_w;
    let label_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), regular(look::ROW_TITLE), color(p.text))
        .size()
        .x;
    let width = ui.available_width();
    let label_text = egui::RichText::new(label)
        .font(regular(look::ROW_TITLE))
        .color(color(p.text));
    let status_label = egui::Label::new(
        egui::RichText::new(status)
            .font(status_font)
            .color(status_c),
    );
    // Right to left: the last capsule first, the status text last (it ends up leftmost).
    let right = |ui: &mut Ui| {
        let mut clicked = None;
        for (i, (t, on)) in buttons.iter().enumerate().rev() {
            if small_capsule(ui, t, *on).clicked() && *on {
                clicked = Some(i);
            }
        }
        ui.add(status_label.wrap_mode(egui::TextWrapMode::Extend));
        clicked
    };
    let rtl = egui::Layout::right_to_left(egui::Align::Center);
    if label_w + 2.0 * gap + right_w <= width {
        return ui
            .horizontal(|ui| {
                ui.set_min_height(look::HIT);
                ui.label(label_text);
                ui.with_layout(rtl, right).inner
            })
            .inner;
    }
    ui.label(label_text);
    if right_w <= width {
        return ui
            .allocate_ui_with_layout(vec2(width, look::HIT), rtl, right)
            .inner;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(status)
                .font(if strong_status {
                    strong(look::BODY)
                } else {
                    regular(look::SECONDARY)
                })
                .color(status_c),
        );
        let mut clicked = None;
        for (i, (t, on)) in buttons.iter().enumerate() {
            if small_capsule(ui, t, *on).clicked() && *on {
                clicked = Some(i);
            }
        }
        clicked
    })
    .inner
}

/// Blue text action outside a group, 44 high.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let p = pal(ui);
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text.to_owned(),
        regular(look::BODY),
        color(p.blue),
        width.max(60.0),
    );
    let size = vec2(galley.size().x, galley.size().y.max(look::HIT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let pos = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    let under = resp.hovered();
    let gr = Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, color(p.blue));
    if under {
        ui.painter().line_segment(
            [gr.left_bottom(), gr.right_bottom()],
            Stroke::new(1.0, color(p.blue)),
        );
    }
    resp
}

/// "‹ Geri" link.
pub fn back_link(ui: &mut Ui, text: &str) -> Response {
    let p = pal(ui);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), regular(look::BODY), color(p.blue));
    let size = vec2(18.0 + 4.0 + galley.size().x + 8.0, look::HIT);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let ic = Rect::from_center_size(pos2(rect.left() + 9.0, rect.center().y), vec2(18.0, 18.0));
    paint_icon(ui.painter(), Icon::Back, ic, color(p.blue), 2.2);
    let gh = galley.size().y;
    ui.painter().galley(
        pos2(rect.left() + 22.0, rect.center().y - gh / 2.0),
        galley,
        color(p.blue),
    );
    resp
}

/// Look of a circle button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Circle {
    /// Glass (mute, deafen).
    Glass,
    /// Glass control that is switched on (muted / deafened): filled with the text colour.
    GlassOn,
    /// Green (accept).
    Green,
    /// Red (reject, end).
    Red,
}

/// A circle button of diameter `d` with its label underneath.
pub fn circle_button(
    ui: &mut Ui,
    ic: Icon,
    label: &str,
    kind: Circle,
    d: f32,
    enabled: bool,
) -> Response {
    let p = pal(ui);
    let galley = ui.painter().layout(
        label.to_owned(),
        regular(look::CIRCLE_LABEL),
        dim(color(p.text), enabled),
        look::CIRCLE_SLOT_W,
    );
    let size = vec2(
        look::CIRCLE_SLOT_W,
        d + look::CIRCLE_LABEL_GAP + galley.size().y,
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let c = pos2(rect.center().x, rect.top() + d / 2.0);
    let circle = Rect::from_center_size(c, vec2(d, d));
    let painter = ui.painter();
    let icon_c = match kind {
        Circle::Glass => {
            glass(painter, circle, d / 2.0, p);
            color(p.text)
        }
        Circle::GlassOn => {
            painter.circle_filled(c, d / 2.0, color(p.text));
            color(p.bg)
        }
        Circle::Green | Circle::Red => {
            let fill = if kind == Circle::Green {
                p.green_fill
            } else {
                p.red
            };
            let sh = Shadow {
                offset: [0, 8],
                blur: 20,
                spread: 0,
                color: Color32::from_black_alpha(46),
            };
            painter.add(sh.as_shape(circle, radius(d / 2.0)));
            painter.circle_filled(c, d / 2.0, dim(color(fill), enabled));
            Color32::WHITE
        }
    };
    if resp.hovered() && enabled {
        painter.circle_filled(c, d / 2.0, Color32::from_white_alpha(18));
    }
    let side = d * if matches!(kind, Circle::Green | Circle::Red) {
        0.42
    } else {
        0.38
    };
    paint_icon(
        painter,
        ic,
        Rect::from_center_size(c, vec2(side, side)),
        dim(icon_c, enabled),
        2.0,
    );
    let gs = galley.size();
    painter.galley(
        pos2(
            rect.center().x - gs.x / 2.0,
            circle.bottom() + look::CIRCLE_LABEL_GAP,
        ),
        galley,
        color(p.text),
    );
    resp
}

/// The floating glass bar under the call buttons; `add` places the buttons in a row.
pub fn call_bar<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = pal(ui);
    let [px, py] = look::CALL_BAR_PAD;
    // Fill and border go under the buttons: a slot added before them, filled afterwards.
    let slot = ui.painter().add(Shape::Noop);
    let inner = egui::Frame::new()
        .inner_margin(Margin {
            left: px as i8,
            right: px as i8,
            top: py as i8,
            bottom: (py - 2.0) as i8,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = look::CALL_BAR_GAP;
                add(ui)
            })
            .inner
        });
    let rect = inner.response.rect;
    let r = radius(look::CALL_BAR_RADIUS);
    let shadow = Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: color(p.glass_shadow),
    };
    ui.painter().set(
        slot,
        Shape::Vec(vec![
            shadow.as_shape(rect, r).into(),
            egui::epaint::RectShape::new(
                rect,
                r,
                color(p.glass),
                Stroke::new(1.0, color(p.glass_border)),
                StrokeKind::Inside,
            )
            .into(),
        ]),
    );
    inner.inner
}

/// The person avatar: a grey circle with a white person icon, centred in the row.
pub fn avatar(ui: &mut Ui, d: f32) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), d), Sense::hover());
    let c = rect.center();
    ui.painter().circle_filled(c, d / 2.0, color(p.avatar));
    paint_icon(
        ui.painter(),
        Icon::Person,
        Rect::from_center_size(c, vec2(d, d) * 0.5),
        Color32::WHITE,
        1.8,
    );
}

/// A level bar (`fill`, `peak` 0..1) `width` wide, centred, with the microphone icon in
/// front.
pub fn meter_bar(ui: &mut Ui, width: f32, fill: f32, peak: f32, speaking: bool) {
    let p = pal(ui);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let rect = Rect::from_center_size(row.center(), vec2(width.min(row.width()), 18.0));
    let ic = Rect::from_min_size(rect.min, vec2(18.0, 18.0));
    paint_icon(ui.painter(), Icon::Mic, ic, color(p.muted), 1.8);
    let track = Rect::from_min_max(
        pos2(ic.right() + 10.0, rect.center().y - look::METER_H / 2.0),
        pos2(rect.right(), rect.center().y + look::METER_H / 2.0),
    );
    let r = radius(look::METER_H / 2.0);
    ui.painter().rect_filled(track, r, color(p.fill));
    let mut bar = track;
    bar.set_width(track.width() * fill.clamp(0.0, 1.0));
    let c = if speaking {
        color(p.green)
    } else {
        color(p.muted)
    };
    ui.painter().rect_filled(bar, r, c);
    let x = track.left() + track.width() * peak.clamp(0.0, 1.0);
    ui.painter().line_segment(
        [pos2(x, track.top() - 2.0), pos2(x, track.bottom() + 2.0)],
        Stroke::new(1.5, color(p.text)),
    );
}

/// A segmented control (grey track, the selected part raised); returns the part clicked.
pub fn segmented(ui: &mut Ui, items: &[(&str, bool)]) -> Option<usize> {
    let p = pal(ui);
    let pad = 2.0;
    let galleys: Vec<_> = items
        .iter()
        .map(|(t, on)| {
            let font = if *on {
                strong(look::SECONDARY)
            } else {
                regular(look::SECONDARY)
            };
            ui.painter()
                .layout_no_wrap((*t).to_owned(), font, color(p.text))
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 24.0).collect();
    let total: f32 = widths.iter().sum::<f32>() + 2.0 * pad;
    let (rect, _) = ui.allocate_exact_size(vec2(total, look::HIT), Sense::hover());
    let track = Rect::from_center_size(rect.center(), vec2(total, 32.0));
    ui.painter().rect_filled(track, radius(9.0), color(p.fill));
    let mut x = track.left() + pad;
    let mut clicked = None;
    for (i, (g, w)) in galleys.into_iter().zip(widths).enumerate() {
        let hit = Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom()));
        let part = Rect::from_min_max(
            pos2(x, track.top() + pad),
            pos2(x + w, track.bottom() - pad),
        );
        let resp = ui.interact(hit, ui.scope_id().with((WASH_ID, 9_u8, i)), Sense::click());
        if items[i].1 {
            ui.painter().add(
                Shadow {
                    offset: [0, 1],
                    blur: 3,
                    spread: 0,
                    color: Color32::from_black_alpha(36),
                }
                .as_shape(part, radius(7.0)),
            );
            ui.painter()
                .rect_filled(part, radius(7.0), color(p.selected_tab));
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(part, radius(7.0), color(p.fill_hover));
        }
        ui.painter()
            .galley(part.center() - g.size() / 2.0, g, color(p.text));
        if resp.clicked() {
            clicked = Some(i);
        }
        x += w;
    }
    clicked
}

/// Wizard progress "1/3 2/3 3/3" as small pills, the current one inverted (page colour on
/// the text colour; small text keeps its contrast in both appearances).
pub fn steps(ui: &mut Ui, current: u8, total: u8) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for n in 1..=total {
            let (fg, bg) = if n == current {
                (color(p.bg), color(p.text))
            } else {
                (color(p.muted), color(p.fill))
            };
            let galley =
                ui.painter()
                    .layout_no_wrap(format!("{n}/{total}"), strong(look::SECONDARY), fg);
            let size = galley.size() + vec2(20.0, 10.0);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_filled(rect, radius(size.y / 2.0), bg);
            ui.painter()
                .galley(rect.center() - galley.size() / 2.0, galley, fg);
        }
    });
}

/// A row of `width`, centred horizontally (no spacing between its items).
pub fn centered<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        add(ui)
    })
    .inner
}

/// A safety word as a large raised label.
pub fn word_pill(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), strong(look::SAS_WORD), color(p.text));
    let size = galley.size() + vec2(28.0, 16.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, radius(12.0), color(p.fill));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color(p.text));
}
