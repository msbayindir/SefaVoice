//! Look of the window (T017): sizes only, as plain numbers, so `main.rs` (window size) and
//! `ui.rs` (egui style) use the same values and they are tested here. Colours follow one rule:
//! green = connected / go, yellow = warning, red = end / error.

/// Default inner window size (logical points): room for the larger text without scrolling
/// on the main screens.
pub const WINDOW_SIZE: [f32; 2] = [600.0, 680.0];
/// Smallest inner window size.
pub const MIN_WINDOW_SIZE: [f32; 2] = [460.0, 420.0];

/// Body text size (egui default 13).
pub const BODY: f32 = 16.0;
/// Button text size.
pub const BUTTON: f32 = 16.0;
/// Heading size.
pub const HEADING: f32 = 24.0;
/// Big status line (call screen, screen titles).
pub const TITLE: f32 = 20.0;
/// Small text.
pub const SMALL: f32 = 12.0;
/// Monospace (fingerprints).
pub const MONO: f32 = 14.0;
/// Space between items.
pub const ITEM_SPACING: [f32; 2] = [10.0, 10.0];
/// Padding inside buttons.
pub const BUTTON_PADDING: [f32; 2] = [12.0, 6.0];
/// Minimum size of a big (primary) button.
pub const BIG_BUTTON: [f32; 2] = [240.0, 44.0];
/// Size of the safety words.
pub const SAS_WORD: f32 = 30.0;

/// RGB colours (one meaning each).
pub const GREEN: [u8; 3] = [46, 140, 70];
/// Warning.
pub const YELLOW: [u8; 3] = [200, 150, 20];
/// End / error.
pub const RED: [u8; 3] = [200, 60, 50];

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_sensible() {
        const { assert!(WINDOW_SIZE[0] >= MIN_WINDOW_SIZE[0]) };
        const { assert!(WINDOW_SIZE[1] >= MIN_WINDOW_SIZE[1]) };
        // Fits a 1366x768 laptop screen with a taskbar.
        const { assert!(WINDOW_SIZE[0] <= 1366.0 && WINDOW_SIZE[1] <= 720.0) };
        const { assert!(BIG_BUTTON[0] <= MIN_WINDOW_SIZE[0]) };
        // Larger than egui's defaults (13 body, 18 heading).
        const { assert!(BODY > 13.0 && BUTTON > 13.0 && HEADING > 18.0) };
        const { assert!(SMALL < BODY && BODY < TITLE && TITLE < HEADING && HEADING < SAS_WORD) };
        assert!(GREEN != YELLOW && YELLOW != RED && GREEN != RED);
    }
}
