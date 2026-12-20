//! T021: light/dark look that follows the system theme, and the system font.
//!
//! - **Theme:** egui's own system-theme preference (`ThemePreference::System`); when the
//!   system does not report a theme egui falls back to light ([`look::appearance`]). Both
//!   egui styles (light and dark) get their colours from [`look::LIGHT`] / [`look::DARK`] in
//!   [`apply_style`]; nothing here repaints by itself.
//! - **System font:** read once at start, on the UI thread, never on the audio path. Only
//!   the fixed paths of [`look::font_plan`], at most [`look::MAX_FONT_BYTES`]; a missing,
//!   unreadable, oversized or malformed file falls back silently to egui's own fonts
//!   ([`look::font_setup`]). The path is not logged (it is a fixed system path anyway; the
//!   log line names only the kind of failure).

use std::io::Read as _;
use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Shadow,
    Stroke, TextStyle,
};

use crate::vm::look::{self, FontFace, FontSetup, Palette, Rgba};

/// An opaque/translucent design colour as an egui colour.
pub fn color(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// The palette of an egui style (light or dark).
pub fn palette_of(dark_mode: bool) -> &'static Palette {
    look::palette(look::appearance(Some(dark_mode)))
}

/// The font for titles, row titles and buttons (semibold/bold system face when available).
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(look::FONT_STRONG.into()))
}

/// Regular text font.
pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Theme preference and fonts; called once when the window is created, before the app.
pub fn install(ctx: &egui::Context) {
    ctx.options_mut(|o| {
        o.theme_preference = egui::ThemePreference::System;
        o.fallback_theme = egui::Theme::Light;
    });
    ctx.set_fonts(font_definitions());
}

/// Why a system font file was not used (logged as a kind only).
#[derive(Debug)]
enum FontError {
    Read,
    TooLarge,
    NotAFont,
    NoWeightAxis,
}

/// File size, `None` if it is not a readable regular file.
fn file_size(path: &str) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|m| m.len())
}

/// Reads a font file with the size cap and checks its structure.
fn read_font(path: &str) -> Result<Vec<u8>, FontError> {
    let file = std::fs::File::open(path).map_err(|_| FontError::Read)?;
    let mut bytes = Vec::new();
    file.take(look::MAX_FONT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FontError::Read)?;
    if u64::try_from(bytes.len()).map_or(true, |n| n > look::MAX_FONT_BYTES) {
        return Err(FontError::TooLarge);
    }
    if !look::font_tables_ok(&bytes) {
        return Err(FontError::NotAFont);
    }
    Ok(bytes)
}

/// `wght` (the weight axis) as a big-endian tag number.
const WGHT: u32 = 0x7767_6874;

/// egui font data for a face (with its weight for a variable font).
fn face_data(face: FontFace, blob: &egui::epaint::text::Blob) -> Result<FontData, FontError> {
    let data = FontData::from_blob(Arc::clone(blob), 0);
    let Some(w) = face.weight else {
        return Ok(data);
    };
    // A weight needs a variable font; no axes also means skrifa could not read the file.
    let has_wght = data
        .variation_axes()
        .iter()
        .any(|a| u32::from_be_bytes(a.tag.to_be_bytes()) == WGHT);
    if !has_wght {
        return Err(FontError::NoWeightAxis);
    }
    Ok(data.tweak(FontTweak {
        coords: egui::epaint::text::VariationCoords::new([(WGHT, w)]),
        ..FontTweak::default()
    }))
}

/// The first candidate that exists, is within the cap and reads as a font. Files already read
/// (same path) are reused.
fn load(
    candidates: &'static [FontFace],
    cache: &mut Vec<(&'static str, egui::epaint::text::Blob)>,
) -> Option<(FontFace, FontData)> {
    for c in candidates {
        let Some(face) = look::pick_font(std::slice::from_ref(c), file_size) else {
            continue;
        };
        let blob = match cache.iter().find(|(p, _)| *p == face.path) {
            Some((_, b)) => Arc::clone(b),
            None => match read_font(face.path) {
                Ok(bytes) => {
                    let b: egui::epaint::text::Blob = Arc::new(bytes);
                    cache.push((face.path, Arc::clone(&b)));
                    b
                }
                Err(e) => {
                    tracing::info!(reason = ?e, "app: system font not used");
                    continue;
                }
            },
        };
        match face_data(face, &blob) {
            Ok(d) => return Some((face, d)),
            Err(e) => tracing::info!(reason = ?e, "app: system font not used"),
        }
    }
    None
}

/// egui's default fonts plus the system font first (when it could be read).
fn font_definitions() -> FontDefinitions {
    let plan = look::font_plan(look::CURRENT_OS);
    let mut cache = Vec::new();
    let regular = load(plan.regular, &mut cache);
    let strong = load(plan.strong, &mut cache);
    let setup = look::font_setup(
        regular.as_ref().map(|(f, _)| *f),
        strong.as_ref().map(|(f, _)| *f),
    );
    let mut defs = FontDefinitions::default();
    let defaults = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    // The strong family always exists (egui stops on an unknown family).
    let mut strong_family = defaults.clone();
    if let (FontSetup::System { strong: s, .. }, Some((_, r))) = (setup, regular) {
        defs.font_data
            .insert(look::FONT_REGULAR.to_owned(), Arc::new(r));
        if let Some(p) = defs.families.get_mut(&FontFamily::Proportional) {
            p.insert(0, look::FONT_REGULAR.to_owned());
        }
        match (s, strong) {
            (Some(_), Some((_, d))) => {
                defs.font_data
                    .insert(look::FONT_STRONG.to_owned(), Arc::new(d));
                strong_family.insert(0, look::FONT_STRONG.to_owned());
            }
            _ => strong_family.insert(0, look::FONT_REGULAR.to_owned()),
        }
    } else {
        tracing::info!("app: egui default fonts in use");
    }
    defs.families
        .insert(FontFamily::Name(look::FONT_STRONG.into()), strong_family);
    defs
}

fn radius(r: f32) -> CornerRadius {
    CornerRadius::same(r.round().clamp(0.0, 255.0) as u8)
}

/// Sizes, spacing and colours of one egui style (light or dark by `s.visuals.dark_mode`).
pub fn apply_style(s: &mut egui::Style) {
    let p = palette_of(s.visuals.dark_mode);
    for (style, font) in [
        (TextStyle::Body, regular(look::BODY)),
        (TextStyle::Button, regular(look::BUTTON)),
        (TextStyle::Heading, strong(look::LARGE_TITLE)),
        (TextStyle::Small, regular(look::SECONDARY)),
        (TextStyle::Monospace, FontId::monospace(look::MONO)),
    ] {
        s.text_styles.insert(style, font);
    }
    s.spacing.item_spacing = egui::vec2(look::ITEM_SPACING[0], look::ITEM_SPACING[1]);
    s.spacing.button_padding = egui::vec2(look::BUTTON_PADDING[0], look::BUTTON_PADDING[1]);
    // Every plain button, checkbox row, combo box and collapsing header is ≥ 44 high.
    s.spacing.interact_size.y = look::HIT;

    let v = &mut s.visuals;
    let (bg, card, text, muted, sep, fill) = (
        color(p.bg),
        color(p.card),
        color(p.text),
        color(p.muted),
        color(p.sep),
        color(p.fill),
    );
    v.panel_fill = bg;
    v.window_fill = card;
    v.window_stroke = Stroke::new(1.0, sep);
    v.window_corner_radius = radius(look::GROUP_RADIUS);
    v.menu_corner_radius = radius(look::CONTROL_RADIUS);
    let shadow = Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: color(p.glass_shadow),
    };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v.extreme_bg_color = card;
    v.text_edit_bg_color = Some(fill);
    v.faint_bg_color = fill;
    v.weak_text_color = Some(muted);
    v.hyperlink_color = color(p.blue);
    v.warn_fg_color = color(p.amber);
    v.error_fg_color = color(p.red);
    v.selection.bg_fill = color(p.blue);
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = false;
    let r = radius(look::CONTROL_RADIUS);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = card;
    w.noninteractive.weak_bg_fill = card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, sep);
    w.noninteractive.fg_stroke = Stroke::new(1.0, text);
    w.noninteractive.corner_radius = r;
    for (wv, f) in [
        (&mut w.inactive, fill),
        (&mut w.hovered, color(p.fill_hover)),
        (&mut w.active, color(p.fill_hover)),
        (&mut w.open, color(p.fill_hover)),
    ] {
        wv.bg_fill = f;
        wv.weak_bg_fill = f;
        wv.bg_stroke = Stroke::NONE;
        wv.fg_stroke = Stroke::new(1.5, text);
        wv.corner_radius = r;
        wv.expansion = 0.0;
    }
    w.hovered.bg_stroke = Stroke::new(1.0, sep);
}
