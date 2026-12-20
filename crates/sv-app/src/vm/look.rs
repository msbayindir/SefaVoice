//! Look of the window (T017 sizes; T021 Apple-style redesign): every colour, size and
//! layout number of the window as plain data, plus the few pure decisions the look needs
//! (light or dark, which system font file, where the tab selector sits). `ui.rs`, `ui_kit.rs`
//! and `ui_theme.rs` only turn these into egui calls, so a correction after looking at the
//! screenshots is a change of one number here.
//!
//! Colours (T021, `docs/assets/design/t021-tasarim-kaynagi.py` `LIGHT`/`DARK`): green = call /
//! connected / go, red = end / error, amber = warning, blue = a text action. White text sits
//! only on a filled green or red shape. Contrast of every text/background pair is tested
//! below (WCAG 2 relative luminance).
//!
//! Nothing here reads a file, logs or draws.

// ---------------------------------------------------------------------------
// Window and layout (logical points)
// ---------------------------------------------------------------------------

/// Default inner window size (logical points).
pub const WINDOW_SIZE: [f32; 2] = [600.0, 680.0];
/// Smallest inner window size.
pub const MIN_WINDOW_SIZE: [f32; 2] = [460.0, 420.0];

/// The smallest height of anything that can be clicked (Apple HIG: 44 pt).
pub const HIT: f32 = 44.0;

/// Left/right margin of the page content.
pub const MARGIN_X: f32 = 24.0;
/// Space between the top bar and the first item of a page.
pub const CONTENT_TOP: f32 = 8.0;
/// Space below the last item of a scrolled page.
pub const CONTENT_BOTTOM: f32 = 16.0;

/// Top bar: distance from the window top to the glass tab selector.
pub const SEG_TOP: f32 = 12.0;
/// Width of one tab of the selector.
pub const SEG_W: f32 = 124.0;
/// Height of one tab (a click target: ≥ [`HIT`]).
pub const SEG_H: f32 = 44.0;
/// Padding between the glass capsule and its tabs.
pub const SEG_PAD: f32 = 4.0;
/// Gap between the two tabs.
pub const SEG_GAP: f32 = 2.0;
/// Height of the whole top bar (selector plus the space under it).
pub const TOP_BAR_H: f32 = SEG_TOP + SEG_H + 2.0 * SEG_PAD + 6.0;
/// Height of the privacy line at the bottom of the window.
pub const FOOTER_H: f32 = 40.0;

/// A grouped list ("iOS Settings" style): corner radius.
pub const GROUP_RADIUS: f32 = 16.0;
/// Left inset of a row's content and of the separator line between rows.
pub const ROW_INSET: f32 = 16.0;
/// Top/bottom padding inside a row.
pub const ROW_PAD_Y: f32 = 11.0;
/// Coloured icon badge at the left of a navigation row.
pub const BADGE: f32 = 32.0;
/// Corner radius of the icon badge.
pub const BADGE_RADIUS: f32 = 8.0;
/// Gap between the badge and the row title.
pub const BADGE_GAP: f32 = 12.0;
/// Space between groups / sections.
pub const GROUP_GAP: f32 = 16.0;
/// Space between a section label and its group.
pub const SECTION_GAP: f32 = 6.0;

/// Primary action: filled capsule height.
pub const CAPSULE_H: f32 = 50.0;
/// Small in-row action ("Tuş ata"): visible capsule height (its click target is [`HIT`]).
pub const SMALL_CAPSULE_H: f32 = 32.0;
/// iOS-style switch (width, height).
pub const TOGGLE: [f32; 2] = [50.0, 30.0];
/// Incoming call: accept/reject circle diameter.
pub const RING_BUTTON: f32 = 72.0;
/// In a call: mute/deafen/end circle diameter.
pub const CALL_BUTTON: f32 = 60.0;
/// Width of one circle button with its label.
pub const CIRCLE_SLOT_W: f32 = 108.0;
/// Gap between the circle and its label.
pub const CIRCLE_LABEL_GAP: f32 = 8.0;
/// Space between the two incoming-call buttons.
pub const RING_BUTTON_GAP: f32 = 56.0;
/// Corner radius and padding of the floating call bar.
pub const CALL_BAR_RADIUS: f32 = 36.0;
/// Padding inside the floating call bar.
pub const CALL_BAR_PAD: [f32; 2] = [14.0, 14.0];
/// Gap between the circle buttons of the call bar.
pub const CALL_BAR_GAP: f32 = 4.0;

/// Width of the floating call bar holding `buttons` circle buttons (for centring it).
pub fn call_bar_width(buttons: u8) -> f32 {
    let n = f32::from(buttons);
    n * CIRCLE_SLOT_W + (n - 1.0).max(0.0) * CALL_BAR_GAP + 2.0 * CALL_BAR_PAD[0]
}

/// Avatar diameters: ready card, incoming call, in a call.
pub const AVATAR_READY: f32 = 84.0;
/// Avatar diameter (incoming call).
pub const AVATAR_RING: f32 = 120.0;
/// Smallest avatar worth drawing on the incoming-call screen; below it the avatar is left out.
pub const AVATAR_RING_MIN: f32 = 56.0;
/// Incoming-call screen: estimated height of the three text lines (name, state, one or two
/// lines of explanation), of the ring buttons with their labels, and of the item spacing.
pub const RING_TEXT_H: f32 = 96.0;
/// Height of a ring button with its label (estimate, one label line).
pub const RING_BUTTONS_H: f32 = RING_BUTTON + CIRCLE_LABEL_GAP + 18.0;
/// Item spacing on the incoming-call screen (five gaps between six items).
const RING_SPACING_H: f32 = 5.0 * ITEM_SPACING[1];

/// Sizes of the incoming-call screen for a body (scroll view) height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingLayout {
    /// Space above the avatar.
    pub top_gap: f32,
    /// Avatar diameter (0: not drawn).
    pub avatar: f32,
    /// Space between the text and the buttons.
    pub button_gap: f32,
}

/// The incoming-call sizes for a body of `body_h` points: the full design when it fits;
/// otherwise small gaps and a smaller (or no) avatar, so Reject / Accept stay visible without
/// scrolling (review LOW-5).
pub fn ring_layout(body_h: f32) -> RingLayout {
    let full = RingLayout {
        top_gap: GROUP_GAP,
        avatar: AVATAR_RING,
        button_gap: 2.0 * GROUP_GAP,
    };
    if ring_height(full) <= body_h {
        return full;
    }
    let compact = RingLayout {
        top_gap: 0.0,
        avatar: 0.0,
        button_gap: GROUP_GAP,
    };
    let room = body_h - ring_height(compact);
    let avatar = room.min(AVATAR_RING);
    RingLayout {
        avatar: if avatar >= AVATAR_RING_MIN {
            avatar
        } else {
            0.0
        },
        ..compact
    }
}

/// Estimated height of the incoming-call screen with sizes `l`.
pub fn ring_height(l: RingLayout) -> f32 {
    l.top_gap + l.avatar + RING_TEXT_H + l.button_gap + RING_BUTTONS_H + RING_SPACING_H
}

/// Avatar diameter (in a call, ringing out).
pub const AVATAR_CALL: f32 = 112.0;
/// Level meter: width on the call screen, bar height.
pub const METER_W: f32 = 260.0;
/// Level meter bar height.
pub const METER_H: f32 = 6.0;
/// Width of a code paste box.
pub const CODE_BOX_W: f32 = 280.0;

/// Narrower than this, a row with a label and controls on the right wraps instead (no
/// overlapping text in a small window).
pub const WIDE_ROW: f32 = 420.0;
/// Corner radius of the ready card.
pub const CARD_RADIUS: f32 = 20.0;
/// Padding inside the ready card.
pub const CARD_PAD: f32 = 20.0;

/// Corner radius of text boxes, combo boxes and plain buttons.
pub const CONTROL_RADIUS: f32 = 10.0;
/// Padding inside plain buttons.
pub const BUTTON_PADDING: [f32; 2] = [14.0, 8.0];
/// Space between items.
pub const ITEM_SPACING: [f32; 2] = [10.0, 8.0];

// --- Text sizes ---------------------------------------------------------------

/// Large page title.
pub const LARGE_TITLE: f32 = 28.0;
/// The sibling's name on the call screens.
pub const NAME: f32 = 28.0;
/// The sibling's name on the ready card.
pub const NAME_SMALL: f32 = 22.0;
/// Body text.
pub const BODY: f32 = 15.0;
/// Title of a list row.
pub const ROW_TITLE: f32 = 16.0;
/// Secondary text (row subtitle, notes under a group).
pub const SECONDARY: f32 = 13.0;
/// Section label above a group.
pub const SECTION: f32 = 13.0;
/// Text on buttons.
pub const BUTTON: f32 = 16.0;
/// Tab selector text.
pub const SEG_TEXT: f32 = 14.0;
/// Label under a circle button.
pub const CIRCLE_LABEL: f32 = 12.5;
/// The bottom privacy line.
pub const FOOTER: f32 = 12.5;
/// Call duration line.
pub const DURATION: f32 = 17.0;
/// Monospace (fingerprints, statistics).
pub const MONO: f32 = 14.0;
/// Size of the safety words.
pub const SAS_WORD: f32 = 24.0;

// ---------------------------------------------------------------------------
// Appearance (light / dark)
// ---------------------------------------------------------------------------

/// Light or dark look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    /// Light (also when the system theme is unknown).
    Light,
    /// Dark.
    Dark,
}

/// T021: follow the system theme; `None` (not reported by the system) means light.
pub const fn appearance(system_dark: Option<bool>) -> Appearance {
    match system_dark {
        Some(true) => Appearance::Dark,
        Some(false) | None => Appearance::Light,
    }
}

/// An sRGB colour with straight (not premultiplied) alpha.
pub type Rgba = [u8; 4];

const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
    [r, g, b, 255]
}

/// Alpha 0..1 as a byte (rounded).
const fn a(v: f32) -> u8 {
    (v * 255.0 + 0.5) as u8
}

/// One soft colour spot of the background wash (an ellipse that fades out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WashSpot {
    /// Centre as a fraction of the window (x, y; may lie outside 0..1).
    pub at: [f32; 2],
    /// Radii (points) at which the colour has faded to nothing.
    pub radius: [f32; 2],
    /// Colour at the centre.
    pub color: Rgba,
}

/// Every colour of one appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Window background.
    pub bg: Rgba,
    /// Grouped list / card background.
    pub card: Rgba,
    /// Main text.
    pub text: Rgba,
    /// Secondary text.
    pub muted: Rgba,
    /// Separator lines between rows.
    pub sep: Rgba,
    /// Text actions (links) on `bg` / `card`.
    pub blue: Rgba,
    /// Blue text on the grey `fill` (small capsule buttons).
    pub blue_on_fill: Rgba,
    /// Green for non-text marks (switch, meter, dot, badge).
    pub green: Rgba,
    /// Filled green button under white text.
    pub green_fill: Rgba,
    /// Red (filled end/reject button under white text; error badge).
    pub red: Rgba,
    /// Amber warning badge.
    pub amber: Rgba,
    /// Orange badge ("same home").
    pub orange: Rgba,
    /// Grey fill (small capsules, text boxes, segmented controls, meter track).
    pub fill: Rgba,
    /// Hovered grey fill.
    pub fill_hover: Rgba,
    /// Selected tab of the glass selector.
    pub selected_tab: Rgba,
    /// Switch background when off.
    pub toggle_off: Rgba,
    /// Glass: translucent fill.
    pub glass: Rgba,
    /// Glass: thin light border.
    pub glass_border: Rgba,
    /// Glass: soft shadow.
    pub glass_shadow: Rgba,
    /// Avatar circle (person icon in white on it).
    pub avatar: Rgba,
    /// Background wash at the top corners.
    pub wash_top: [WashSpot; 2],
    /// Extra wash at the bottom (call screen).
    pub wash_bottom: WashSpot,
}

/// Light appearance (`LIGHT` of the design source).
pub const LIGHT: Palette = Palette {
    bg: rgb(0xF2, 0xF2, 0xF7),
    card: rgb(0xFF, 0xFF, 0xFF),
    text: rgb(0x1C, 0x1C, 0x1E),
    muted: rgb(0x63, 0x63, 0x66),
    sep: rgb(0xE3, 0xE3, 0xE8),
    blue: rgb(0x0A, 0x66, 0xE0),
    blue_on_fill: rgb(0x00, 0x58, 0xC7),
    green: rgb(0x1B, 0x87, 0x3A),
    green_fill: rgb(0x1B, 0x87, 0x3A),
    red: rgb(0xD9, 0x2D, 0x2A),
    amber: rgb(0xE0, 0x8A, 0x00),
    orange: rgb(0xE5, 0x82, 0x1A),
    fill: rgb(0xE9, 0xE9, 0xEE),
    fill_hover: rgb(0xDD, 0xDD, 0xE3),
    selected_tab: rgb(0xFF, 0xFF, 0xFF),
    toggle_off: rgb(0xD1, 0xD1, 0xD6),
    glass: [255, 255, 255, a(0.58)],
    glass_border: [255, 255, 255, a(0.85)],
    glass_shadow: [20, 30, 60, a(0.14)],
    avatar: rgb(0x87, 0x90, 0x9F),
    wash_top: [
        WashSpot {
            at: [0.12, -0.08],
            radius: [364.0, 182.0],
            color: [88, 160, 255, a(0.30)],
        },
        WashSpot {
            at: [0.96, 0.0],
            radius: [322.0, 168.0],
            color: [72, 200, 140, a(0.24)],
        },
    ],
    wash_bottom: WashSpot {
        at: [0.5, 1.12],
        radius: [392.0, 210.0],
        color: [88, 160, 255, a(0.26)],
    },
};

/// Dark appearance (`DARK` of the design source). `green_fill` is darker than `green` so that
/// white button text keeps ≥ 3:1 (the design's `#2FB65A` gives 2.6:1).
pub const DARK: Palette = Palette {
    bg: rgb(0x00, 0x00, 0x00),
    card: rgb(0x1C, 0x1C, 0x1E),
    text: rgb(0xF5, 0xF5, 0xF7),
    muted: rgb(0xA1, 0xA1, 0xA8),
    sep: rgb(0x2E, 0x2E, 0x33),
    blue: rgb(0x4C, 0x9B, 0xFF),
    blue_on_fill: rgb(0x64, 0xA8, 0xFF),
    green: rgb(0x2F, 0xB6, 0x5A),
    green_fill: rgb(0x25, 0xA0, 0x4E),
    red: rgb(0xFF, 0x5A, 0x52),
    amber: rgb(0xFF, 0x9F, 0x0A),
    orange: rgb(0xE5, 0x82, 0x1A),
    fill: rgb(0x2C, 0x2C, 0x2E),
    fill_hover: rgb(0x3A, 0x3A, 0x3C),
    selected_tab: rgb(0x63, 0x63, 0x66),
    toggle_off: rgb(0x39, 0x39, 0x3D),
    glass: [60, 60, 67, a(0.50)],
    glass_border: [255, 255, 255, a(0.16)],
    glass_shadow: [0, 0, 0, a(0.5)],
    avatar: rgb(0x5C, 0x62, 0x6E),
    wash_top: [
        WashSpot {
            at: [0.12, -0.08],
            radius: [364.0, 182.0],
            color: [60, 120, 255, a(0.34)],
        },
        WashSpot {
            at: [0.96, 0.0],
            radius: [322.0, 168.0],
            color: [40, 180, 120, a(0.26)],
        },
    ],
    wash_bottom: WashSpot {
        at: [0.5, 1.12],
        radius: [392.0, 210.0],
        color: [60, 120, 255, a(0.30)],
    },
};

/// The palette of an appearance.
pub const fn palette(a: Appearance) -> &'static Palette {
    match a {
        Appearance::Light => &LIGHT,
        Appearance::Dark => &DARK,
    }
}

/// Number of rings and segments of a wash spot mesh (built once per window size/appearance).
pub const WASH_RINGS: u32 = 6;
/// Segments around one wash spot.
pub const WASH_SEGMENTS: u32 = 36;

/// Opacity factor of ring `ring` of `rings` (0 = centre, `rings` = edge): a smooth fall-off
/// to nothing at the edge (like the CSS radial gradient of the design).
pub fn wash_falloff(ring: u32, rings: u32) -> f32 {
    if rings == 0 {
        return 0.0;
    }
    let t = (ring.min(rings) as f32) / (rings as f32);
    // Smoothstep from 1 to 0.
    let s = 1.0 - t;
    s * s * (3.0 - 2.0 * s)
}

// ---------------------------------------------------------------------------
// Top bar layout
// ---------------------------------------------------------------------------

/// A rectangle: left, top, right, bottom (logical points from the window's top-left).
pub type Box4 = [f32; 4];

/// The glass capsule of the tab selector, centred in a window `width` wide.
pub fn selector_capsule(width: f32) -> Box4 {
    let w = 2.0 * SEG_W + SEG_GAP + 2.0 * SEG_PAD;
    let left = ((width - w) / 2.0).max(0.0);
    [left, SEG_TOP, left + w, SEG_TOP + SEG_H + 2.0 * SEG_PAD]
}

/// The two tabs (Call, Settings) inside [`selector_capsule`].
pub fn selector_tabs(width: f32) -> [Box4; 2] {
    let c = selector_capsule(width);
    let top = c[1] + SEG_PAD;
    let first = c[0] + SEG_PAD;
    let second = first + SEG_W + SEG_GAP;
    [
        [first, top, first + SEG_W, top + SEG_H],
        [second, top, second + SEG_W, top + SEG_H],
    ]
}

// ---------------------------------------------------------------------------
// System font (T021): which fixed file to try; the reading is in `ui_theme.rs`
// ---------------------------------------------------------------------------

/// Largest font file read (bytes). Segoe UI is ≈ 1 MB, the macOS system font ≈ 15–20 MB.
pub const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

/// egui font data key and family name of the regular system face.
pub const FONT_REGULAR: &str = "sv-regular";
/// egui font data key and family name of the semibold/bold system face (titles, buttons).
pub const FONT_STRONG: &str = "sv-strong";

/// The operating system the font plan is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontOs {
    /// Windows.
    Windows,
    /// macOS.
    Mac,
    /// Anything else (egui's own fonts).
    Other,
}

/// The build's operating system.
pub const CURRENT_OS: FontOs = if cfg!(windows) {
    FontOs::Windows
} else if cfg!(target_os = "macos") {
    FontOs::Mac
} else {
    FontOs::Other
};

/// One candidate font face: a fixed system path and, for a variable font, the weight to use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontFace {
    /// Fixed absolute path (never built from user input or environment).
    pub path: &'static str,
    /// `wght` axis value for a variable font (`None`: the file's default).
    pub weight: Option<f32>,
}

/// Candidate files, best first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontPlan {
    /// Regular text.
    pub regular: &'static [FontFace],
    /// Titles, row titles and buttons.
    pub strong: &'static [FontFace],
}

const WIN_REGULAR: &[FontFace] = &[FontFace {
    path: "C:\\Windows\\Fonts\\segoeui.ttf",
    weight: None,
}];
const WIN_STRONG: &[FontFace] = &[
    FontFace {
        path: "C:\\Windows\\Fonts\\seguisb.ttf",
        weight: None,
    },
    FontFace {
        path: "C:\\Windows\\Fonts\\segoeuib.ttf",
        weight: None,
    },
];
// macOS: the system font is one variable file (UNVERIFIED with egui; the fallback covers it).
const MAC_REGULAR: &[FontFace] = &[FontFace {
    path: "/System/Library/Fonts/SFNS.ttf",
    weight: Some(400.0),
}];
const MAC_STRONG: &[FontFace] = &[FontFace {
    path: "/System/Library/Fonts/SFNS.ttf",
    weight: Some(600.0),
}];

/// The font files to try on `os`.
pub const fn font_plan(os: FontOs) -> FontPlan {
    match os {
        FontOs::Windows => FontPlan {
            regular: WIN_REGULAR,
            strong: WIN_STRONG,
        },
        FontOs::Mac => FontPlan {
            regular: MAC_REGULAR,
            strong: MAC_STRONG,
        },
        FontOs::Other => FontPlan {
            regular: &[],
            strong: &[],
        },
    }
}

/// The first usable candidate: `size_of(path)` returns the file size, `None` when the file is
/// missing or unreadable. Empty or larger than [`MAX_FONT_BYTES`] = not usable.
pub fn pick_font(
    candidates: &'static [FontFace],
    mut size_of: impl FnMut(&str) -> Option<u64>,
) -> Option<FontFace> {
    candidates
        .iter()
        .copied()
        .find(|f| size_of(f.path).is_some_and(|n| n > 0 && n <= MAX_FONT_BYTES))
}

/// A font file's first bytes look like TrueType/OpenType (or a collection).
pub fn looks_like_font(bytes: &[u8]) -> bool {
    matches!(
        be_u32(bytes, 0).and_then(|v| u32::try_from(v).ok()),
        Some(SFNT_TRUETYPE | SFNT_APPLE | SFNT_CFF | SFNT_COLLECTION)
    )
}

// OpenType tags as big-endian numbers (no letters in literals: the source scans of
// `vm/i18n.rs` treat a quoted word as a shown text).
/// `00 01 00 00`: TrueType outlines.
const SFNT_TRUETYPE: u32 = 0x0001_0000;
/// `true`: old Apple TrueType.
const SFNT_APPLE: u32 = 0x7472_7565;
/// `OTTO`: CFF outlines.
const SFNT_CFF: u32 = 0x4F54_544F;
/// `ttcf`: a font collection.
const SFNT_COLLECTION: u32 = 0x7474_6366;
/// Tables every outline font needs (`cmap`, `head`, `hhea`, `hmtx`, `maxp`) …
const NEEDED_TABLES: [u32; 5] = [
    0x636D_6170,
    0x6865_6164,
    0x6868_6561,
    0x686D_7478,
    0x6D61_7870,
];
/// … and one of the outline tables (`glyf`, `CFF `, `CFF2`).
const OUTLINE_TABLES: [u32; 3] = [0x676C_7966, 0x4346_4620, 0x4346_4632];

fn be_u16(b: &[u8], at: usize) -> Option<usize> {
    let s = b.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes([s[0], s[1]])))
}

fn be_u32(b: &[u8], at: usize) -> Option<usize> {
    let s = b.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_be_bytes([s[0], s[1], s[2], s[3]])).ok()
}

/// Structural check of a font file before egui sees it (egui stops the program on a font it
/// cannot parse): the table directory of the first face is inside the file and has the tables
/// every outline font needs. Not a full parse; the system's own files are expected to pass.
pub fn font_tables_ok(bytes: &[u8]) -> bool {
    if !looks_like_font(bytes) {
        return false;
    }
    let tag_at = |at: usize| be_u32(bytes, at).and_then(|v| u32::try_from(v).ok());
    // A collection: check its first face.
    let face = if tag_at(0) == Some(SFNT_COLLECTION) {
        match (be_u32(bytes, 8), be_u32(bytes, 12)) {
            (Some(n), Some(off)) if n > 0 => off,
            _ => return false,
        }
    } else {
        0
    };
    if !matches!(tag_at(face), Some(SFNT_TRUETYPE | SFNT_APPLE | SFNT_CFF)) {
        return false;
    }
    let Some(n) = be_u16(bytes, face + 4) else {
        return false;
    };
    if n == 0 || n > 128 {
        return false;
    }
    let mut needed = [false; NEEDED_TABLES.len()];
    let mut outlines = false;
    for i in 0..n {
        let rec = face + 12 + 16 * i;
        let (Some(tag), Some(off), Some(len)) =
            (tag_at(rec), be_u32(bytes, rec + 8), be_u32(bytes, rec + 12))
        else {
            return false;
        };
        if off.checked_add(len).is_none_or(|end| end > bytes.len()) {
            return false;
        }
        for (k, t) in NEEDED_TABLES.iter().enumerate() {
            if tag == *t {
                needed[k] = true;
            }
        }
        outlines |= OUTLINE_TABLES.contains(&tag);
    }
    needed.iter().all(|s| *s) && outlines
}

/// What the font set-up does with the faces it could read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontSetup {
    /// egui's own fonts only (nothing read, or the regular face is missing).
    Fallback,
    /// The system font; `strong` is `None` when only the regular face was read (titles then
    /// use the regular face).
    System {
        /// Regular face.
        regular: FontFace,
        /// Strong face, if read.
        strong: Option<FontFace>,
    },
}

/// Decides the set-up from the faces that were read successfully. A strong face without a
/// regular one is not used (mixed fonts look worse than egui's own).
pub const fn font_setup(regular: Option<FontFace>, strong: Option<FontFace>) -> FontSetup {
    match regular {
        Some(regular) => FontSetup::System { regular, strong },
        None => FontSetup::Fallback,
    }
}

// ---------------------------------------------------------------------------
// Contrast (WCAG 2)
// ---------------------------------------------------------------------------

#[cfg(test)]
fn channel(c: u8) -> f64 {
    let s = f64::from(c) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance of an opaque colour.
#[cfg(test)]
pub fn luminance(c: Rgba) -> f64 {
    0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
}

/// Contrast ratio of two opaque colours (1..21).
#[cfg(test)]
pub fn contrast(a: Rgba, b: Rgba) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

/// `top` (with its alpha) painted over the opaque `under`.
#[cfg(test)]
pub fn over(top: Rgba, under: Rgba) -> Rgba {
    let al = f32::from(top[3]) / 255.0;
    let mix = |t: u8, u: u8| (f32::from(t) * al + f32::from(u) * (1.0 - al) + 0.5) as u8;
    [
        mix(top[0], under[0]),
        mix(top[1], under[1]),
        mix(top[2], under[2]),
        255,
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const WHITE: Rgba = [255, 255, 255, 255];

    #[test]
    fn sizes_are_sensible() {
        const { assert!(WINDOW_SIZE[0] >= MIN_WINDOW_SIZE[0]) };
        const { assert!(WINDOW_SIZE[1] >= MIN_WINDOW_SIZE[1]) };
        // Fits a 1366x768 laptop screen with a taskbar.
        const { assert!(WINDOW_SIZE[0] <= 1366.0 && WINDOW_SIZE[1] <= 720.0) };
        // Every click target is at least 44 points high (Apple HIG).
        for h in [
            HIT,
            SEG_H,
            CAPSULE_H,
            RING_BUTTON,
            CALL_BUTTON,
            BADGE + 2.0 * ROW_PAD_Y,
        ] {
            assert!(h >= 44.0, "{h}");
        }
        // Visual parts smaller than 44 sit inside a 44-high target.
        const { assert!(SMALL_CAPSULE_H < HIT && TOGGLE[1] < HIT) };
        // The selector fits the smallest window with room for the margins.
        let c = selector_capsule(MIN_WINDOW_SIZE[0]);
        assert!(c[0] >= MARGIN_X && c[2] <= MIN_WINDOW_SIZE[0] - MARGIN_X);
        assert!(TOP_BAR_H >= c[3]);
        // The fixed parts leave room for content in the smallest window.
        const { assert!(MIN_WINDOW_SIZE[1] - TOP_BAR_H - FOOTER_H > 250.0) };
        // Two circle buttons + gap fit the smallest window; three call buttons too.
        const { assert!(2.0 * CIRCLE_SLOT_W + RING_BUTTON_GAP < MIN_WINDOW_SIZE[0] - 2.0 * MARGIN_X) };
        assert!(call_bar_width(3) < MIN_WINDOW_SIZE[0] - 2.0 * MARGIN_X);
        assert!(call_bar_width(2) < call_bar_width(3));
        assert!((call_bar_width(1) - (CIRCLE_SLOT_W + 2.0 * CALL_BAR_PAD[0])).abs() < 1e-3);
        const { assert!(CODE_BOX_W < MIN_WINDOW_SIZE[0] - 2.0 * MARGIN_X - 2.0 * ROW_INSET) };
        // Text sizes: secondary < body ≤ row title < name ≤ large title.
        const { assert!(SECONDARY < BODY && BODY <= ROW_TITLE && ROW_TITLE < NAME_SMALL) };
        const { assert!(NAME_SMALL < NAME && NAME <= LARGE_TITLE) };
        const { assert!(BODY > 13.0 && SECTION >= 12.0 && FOOTER >= 12.0) };
        // Circles: the in-call ones are smaller than the incoming ones.
        const { assert!(CALL_BUTTON < RING_BUTTON) };
    }

    #[test]
    fn selector_is_centred_and_in_the_top_bar() {
        for w in [MIN_WINDOW_SIZE[0], WINDOW_SIZE[0], 1000.0] {
            let c = selector_capsule(w);
            assert!(((c[0] + c[2]) / 2.0 - w / 2.0).abs() < 0.01, "{w}");
            let [call, settings] = selector_tabs(w);
            assert!(call[2] < settings[0], "tabs do not overlap");
            for t in [call, settings] {
                assert!(t[3] - t[1] >= HIT);
                assert!(t[0] >= c[0] && t[2] <= c[2] && t[1] >= c[1] && t[3] <= c[3]);
            }
            assert!(c[3] <= TOP_BAR_H);
        }
        // Default window: the numbers the screenshot script uses (`capture.ps1` `$Layout`).
        let [call, settings] = selector_tabs(WINDOW_SIZE[0]);
        assert_eq!(call, [175.0, 16.0, 299.0, 60.0]);
        assert_eq!(settings, [301.0, 16.0, 425.0, 60.0]);
    }

    /// `capture.ps1` clicks along the tab row (`TabY`, `TabXFrom..TabXTo`): the row must cross
    /// the Settings tab of the default window, and the "already paired" link must stay below
    /// the first choice row (`ChooseYTo` well above the link; see the script's comments).
    #[test]
    fn screenshot_script_matches_the_layout() {
        let script =
            include_str!("../../../../packaging/screenshots/capture.ps1").replace("\r\n", "\n");
        let num = |key: &str| -> f32 {
            let line = script
                .lines()
                .find(|l| l.trim_start().starts_with(&format!("{key} ")))
                .unwrap_or_else(|| panic!("{key} missing"));
            line.split('=').nth(1).unwrap().trim().parse().unwrap()
        };
        let [call, settings] = selector_tabs(WINDOW_SIZE[0]);
        let y = num("TabY");
        assert!(y > settings[1] + 4.0 && y < settings[3] - 4.0, "{y}");
        assert!(num("TabXFrom") >= call[0] && num("TabXTo") <= settings[2] + 20.0);
        assert!(num("TabXTo") > settings[0] + 10.0);
        // Choice rows start below the top bar.
        assert!(num("ChooseYFrom") > TOP_BAR_H + CONTENT_TOP + LARGE_TITLE);
        assert!(num("ChooseYTo") > num("ChooseYFrom"));
        // Review LOW-7: the click column stays inside the two rows and clearly above the
        // "already paired" link (it would start a call). Lower-bound estimate of the layout
        // (ui.rs `choose`, no banner): a line is at least 1.2 x its font size.
        let line = |size: f32| 1.2 * size;
        let gap = GROUP_GAP; // `gap()` = add_space(GROUP_GAP - spacing) + spacing
        let rows_top =
            TOP_BAR_H + CONTENT_TOP + line(LARGE_TITLE) + ITEM_SPACING[1] + line(BODY) + gap;
        let row_h = BADGE.max(line(ROW_TITLE) + 2.0 + line(SECONDARY)) + 2.0 * ROW_PAD_Y;
        let link_top = rows_top + 2.0 * row_h + gap;
        assert!(num("ChooseYFrom") >= rows_top, "{rows_top}");
        assert!(
            num("ChooseYTo") + num("ChooseYStep") <= link_top,
            "link at {link_top}"
        );
        // Horizontally inside the rows, left of the chevron, right of the badge.
        let x = num("ChooseX");
        assert!(
            x > MARGIN_X + ROW_INSET + BADGE && x < WINDOW_SIZE[0] - MARGIN_X - 40.0,
            "{x}"
        );
    }

    #[test]
    fn incoming_call_fits_small_windows() {
        let body = |win_h: f32| win_h - TOP_BAR_H - FOOTER_H - CONTENT_TOP - CONTENT_BOTTOM;
        // The default window shows the full design.
        let full = ring_layout(body(WINDOW_SIZE[1]));
        assert_eq!(full.avatar, AVATAR_RING);
        assert!(ring_height(full) <= body(WINDOW_SIZE[1]));
        // The smallest window keeps the buttons on screen.
        let small = ring_layout(body(MIN_WINDOW_SIZE[1]));
        assert!(ring_height(small) <= body(MIN_WINDOW_SIZE[1]), "{small:?}");
        assert!(small.avatar == 0.0 || small.avatar >= AVATAR_RING_MIN);
        // In between the avatar shrinks smoothly and never grows past the design.
        let mut last = 0.0;
        for h in (300..=800).step_by(10) {
            let l = ring_layout(h as f32);
            assert!(l.avatar <= AVATAR_RING);
            assert!(l.avatar >= last || l.avatar == AVATAR_RING, "{h}");
            last = l.avatar;
        }
    }

    #[test]
    fn appearance_follows_the_system_and_falls_back_to_light() {
        assert_eq!(appearance(Some(true)), Appearance::Dark);
        assert_eq!(appearance(Some(false)), Appearance::Light);
        assert_eq!(appearance(None), Appearance::Light);
        assert_eq!(palette(Appearance::Light), &LIGHT);
        assert_eq!(palette(Appearance::Dark), &DARK);
        assert_ne!(LIGHT.bg, DARK.bg);
    }

    #[test]
    fn contrast_math() {
        assert!((contrast(WHITE, [0, 0, 0, 255]) - 21.0).abs() < 0.01);
        assert!((contrast(WHITE, WHITE) - 1.0).abs() < 1e-9);
        assert_eq!(
            over([255, 255, 255, 0], [10, 20, 30, 255]),
            [10, 20, 30, 255]
        );
        assert_eq!(over([255, 255, 255, 255], [10, 20, 30, 255]), WHITE);
        assert_eq!(over([0, 0, 0, 128], WHITE), [127, 127, 127, 255]);
    }

    /// The most coloured background at or below `from_y` (default window; grid sampled),
    /// with the continuous fall-off the mesh approximates.
    fn washed_bg(p: &Palette, from_y: f32, bottom: bool) -> Rgba {
        let [w, h] = WINDOW_SIZE;
        let mut worst = p.bg;
        let mut worst_c = f64::MAX;
        let spots: Vec<&WashSpot> = p
            .wash_top
            .iter()
            .chain(bottom.then_some(&p.wash_bottom))
            .collect();
        let mut y = from_y;
        while y <= h {
            let mut x = 0.0;
            while x <= w {
                let mut c = p.bg;
                for s in &spots {
                    let dx = (x - s.at[0] * w) / s.radius[0];
                    let dy = (y - s.at[1] * h) / s.radius[1];
                    let t = (dx * dx + dy * dy).sqrt().min(1.0);
                    let k = 1.0 - t;
                    let f = k * k * (3.0 - 2.0 * k);
                    let mut col = s.color;
                    col[3] = (f32::from(col[3]) * f).round() as u8;
                    c = over(col, c);
                }
                let k = contrast(p.muted, c);
                if k < worst_c {
                    worst_c = k;
                    worst = c;
                }
                x += 8.0;
            }
            y += 8.0;
        }
        worst
    }

    /// Every text/background pair of both appearances: body and secondary text ≥ 4.5:1,
    /// white on a filled button and large titles ≥ 3:1.
    #[test]
    fn text_contrast_in_both_appearances() {
        for (name, p) in [("light", LIGHT), ("dark", DARK)] {
            // Glass sits at the very top, over the strongest part of the wash.
            let glass_on_bg = over(p.glass, washed_bg(&p, 0.0, true));
            // Page text starts under the top bar (the call screen also has the bottom wash).
            let washed = washed_bg(&p, TOP_BAR_H, true);
            let normal = [
                ("text/bg", p.text, p.bg),
                ("text/card", p.text, p.card),
                ("text/fill", p.text, p.fill),
                ("text/glass", p.text, glass_on_bg),
                ("text/selected tab", p.text, p.selected_tab),
                ("text/washed bg", p.text, washed),
                ("muted/bg", p.muted, p.bg),
                ("muted/card", p.muted, p.card),
                ("muted/glass", p.muted, glass_on_bg),
                ("muted/washed bg", p.muted, washed),
                ("blue/bg", p.blue, p.bg),
                ("blue/card", p.blue, p.card),
                ("blue on fill/fill", p.blue_on_fill, p.fill),
                ("text/fill hover", p.text, p.fill_hover),
                ("blue on fill/fill hover", p.blue_on_fill, p.fill_hover),
                ("muted/fill", p.muted, p.fill),
                (
                    "bg/text (current step, switched-on glass button)",
                    p.bg,
                    p.text,
                ),
            ];
            for (pair, fg, bg) in normal {
                let c = contrast(fg, bg);
                assert!(c >= 4.5, "{name} {pair}: {c:.2}");
            }
            let large = [
                ("white/green fill", WHITE, p.green_fill),
                ("white/red", WHITE, p.red),
                ("white/avatar icon", WHITE, p.avatar),
                ("large title/bg", p.text, p.bg),
            ];
            for (pair, fg, bg) in large {
                let c = contrast(fg, bg);
                assert!(c >= 3.0, "{name} {pair}: {c:.2}");
            }
            // Non-text marks stand out from their background (≥ 3:1 for UI components)
            // or are paired with a label.
            assert!(contrast(p.green, p.card) >= 3.0, "{name} green/card");
            assert!(contrast(p.blue, p.card) >= 3.0, "{name} blue/card");
            // Opaque colours are opaque; glass is translucent.
            for c in [p.bg, p.card, p.text, p.muted, p.fill, p.green_fill, p.red] {
                assert_eq!(c[3], 255);
            }
            assert!(p.glass[3] > 0 && p.glass[3] < 255);
        }
        // The design's dark green under white text would fail; the fill is darker.
        assert!(contrast(WHITE, DARK.green) < 3.0);
    }

    #[test]
    fn wash_fades_to_nothing() {
        assert!((wash_falloff(0, WASH_RINGS) - 1.0).abs() < 1e-6);
        assert!(wash_falloff(WASH_RINGS, WASH_RINGS).abs() < 1e-6);
        assert!(wash_falloff(WASH_RINGS + 3, WASH_RINGS).abs() < 1e-6);
        assert!(wash_falloff(1, 0).abs() < 1e-6);
        for r in 0..WASH_RINGS {
            assert!(wash_falloff(r, WASH_RINGS) > wash_falloff(r + 1, WASH_RINGS));
        }
        for p in [LIGHT, DARK] {
            for s in p.wash_top.iter().chain([&p.wash_bottom]) {
                // "Very subtle": at most about a third opaque at the centre.
                assert!(s.color[3] <= a(0.35), "{s:?}");
                assert!(s.radius[0] > 0.0 && s.radius[1] > 0.0);
            }
        }
    }

    #[test]
    fn font_plan_per_system() {
        let w = font_plan(FontOs::Windows);
        assert_eq!(w.regular[0].path, "C:\\Windows\\Fonts\\segoeui.ttf");
        assert_eq!(w.strong[0].path, "C:\\Windows\\Fonts\\seguisb.ttf");
        let m = font_plan(FontOs::Mac);
        assert!(m.regular[0].path.starts_with("/System/Library/Fonts/"));
        assert!(m.strong[0].weight.unwrap() > m.regular[0].weight.unwrap());
        let o = font_plan(FontOs::Other);
        assert!(o.regular.is_empty() && o.strong.is_empty());
        // Only fixed absolute system paths (no user folder, no environment variable).
        for p in [w, m] {
            for f in p.regular.iter().chain(p.strong) {
                assert!(
                    f.path.starts_with("C:\\Windows\\Fonts\\")
                        || f.path.starts_with("/System/Library/Fonts/"),
                    "{}",
                    f.path
                );
                assert!(!f.path.contains('%') && !f.path.contains('~') && !f.path.contains(".."));
            }
        }
        if cfg!(windows) {
            assert_eq!(CURRENT_OS, FontOs::Windows);
        } else if cfg!(target_os = "macos") {
            assert_eq!(CURRENT_OS, FontOs::Mac);
        } else {
            assert_eq!(CURRENT_OS, FontOs::Other);
        }
    }

    #[test]
    fn font_choice_and_fallback() {
        let w = font_plan(FontOs::Windows);
        // Missing file → next candidate → none.
        let semibold_missing = |p: &str| (!p.ends_with("seguisb.ttf")).then_some(900_000);
        assert_eq!(
            pick_font(w.strong, semibold_missing).unwrap().path,
            "C:\\Windows\\Fonts\\segoeuib.ttf"
        );
        assert_eq!(pick_font(w.strong, |_| None), None);
        assert_eq!(
            pick_font(w.regular, |_| Some(1_000_000)),
            Some(w.regular[0])
        );
        // Empty and oversized files are not used; the cap itself is.
        assert_eq!(pick_font(w.regular, |_| Some(0)), None);
        assert_eq!(pick_font(w.regular, |_| Some(MAX_FONT_BYTES + 1)), None);
        assert!(pick_font(w.regular, |_| Some(MAX_FONT_BYTES)).is_some());
        assert_eq!(pick_font(&[], |_| Some(1)), None);
        // Set-up decision.
        let r = w.regular[0];
        let s = w.strong[0];
        assert_eq!(font_setup(None, None), FontSetup::Fallback);
        assert_eq!(font_setup(None, Some(s)), FontSetup::Fallback);
        assert_eq!(
            font_setup(Some(r), None),
            FontSetup::System {
                regular: r,
                strong: None
            }
        );
        assert_eq!(
            font_setup(Some(r), Some(s)),
            FontSetup::System {
                regular: r,
                strong: Some(s)
            }
        );
        // Magic bytes.
        assert!(looks_like_font(&[0, 1, 0, 0, 9]));
        assert!(looks_like_font(b"OTTO...."));
        assert!(looks_like_font(b"ttcf"));
        assert!(looks_like_font(b"true"));
        assert!(!looks_like_font(b"<htm"));
        assert!(!looks_like_font(&[0, 1, 0]));
        assert!(!looks_like_font(&[]));
    }

    /// A minimal font-shaped buffer: header, table records, then the table bytes.
    fn fake_font(version: &[u8; 4], tags: &[&[u8; 4]], table_len: u32) -> Vec<u8> {
        let n = tags.len();
        let mut b = Vec::new();
        b.extend_from_slice(version);
        b.extend_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
        b.extend_from_slice(&[0; 6]);
        let data_start = 12 + 16 * n;
        for (i, t) in tags.iter().enumerate() {
            b.extend_from_slice(t.as_slice());
            b.extend_from_slice(&[0; 4]);
            let off = u32::try_from(data_start).unwrap() + 8 * u32::try_from(i).unwrap();
            b.extend_from_slice(&off.to_be_bytes());
            b.extend_from_slice(&table_len.to_be_bytes());
        }
        b.resize(data_start + 8 * n, 0);
        b
    }

    #[test]
    fn font_table_check() {
        let tt: &[&[u8; 4]] = &[
            b"cmap", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp",
        ];
        assert!(font_tables_ok(&fake_font(&[0, 1, 0, 0], tt, 8)));
        let cff: &[&[u8; 4]] = &[b"CFF ", b"cmap", b"head", b"hhea", b"hmtx", b"maxp"];
        assert!(font_tables_ok(&fake_font(b"OTTO", cff, 8)));
        // A table running past the end of the file.
        assert!(!font_tables_ok(&fake_font(&[0, 1, 0, 0], tt, 9_999)));
        // A missing required table; no outlines.
        let no_cmap: &[&[u8; 4]] = &[b"glyf", b"head", b"hhea", b"hmtx", b"maxp"];
        assert!(!font_tables_ok(&fake_font(&[0, 1, 0, 0], no_cmap, 8)));
        let no_outlines: &[&[u8; 4]] = &[b"cmap", b"head", b"hhea", b"hmtx", b"maxp"];
        assert!(!font_tables_ok(&fake_font(&[0, 1, 0, 0], no_outlines, 8)));
        // Not a font, truncated, empty directory.
        assert!(!font_tables_ok(b"<html></html>"));
        let f = fake_font(&[0, 1, 0, 0], tt, 8);
        assert!(!font_tables_ok(&f[..20]));
        assert!(!font_tables_ok(&fake_font(&[0, 1, 0, 0], &[], 8)));
        // A collection pointing at a valid face; and at nothing.
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&[0, 1, 0, 0]);
        ttc.extend_from_slice(&1u32.to_be_bytes());
        ttc.extend_from_slice(&16u32.to_be_bytes());
        let mut inner = fake_font(&[0, 1, 0, 0], tt, 8);
        // Table offsets are from the start of the file: shift them by the collection header.
        for i in 0..tt.len() {
            let at = 12 + 16 * i + 8;
            let off = u32::from_be_bytes(inner[at..at + 4].try_into().unwrap()) + 16;
            inner[at..at + 4].copy_from_slice(&off.to_be_bytes());
        }
        ttc.extend_from_slice(&inner);
        assert!(font_tables_ok(&ttc));
        let mut bad = ttc.clone();
        bad[12..16].copy_from_slice(&9_999u32.to_be_bytes());
        assert!(!font_tables_ok(&bad));
    }
}
