//! Level bar and talking indicator (T012-E) from the engine's lock-free measurement
//! (`sv_engine::meter::LevelMeter`).
//!
//! - **Only real measurements:** with no reading, or when the measurement stopped (its block
//!   counter did not move for [`STALE`]), nothing is shown — no constant, no last value
//!   frozen on screen. The counter stops when the pipeline is gone, when the incoming chain is
//!   not run (deafened) and after a microphone test ends.
//! - The bar is on a dB scale ([`FLOOR_DB`]..0 dBFS) of the smoothed RMS; the thin marker is
//!   the peak since the previous read.
//! - The UI reads only while the window is visible and a call or a microphone test is on
//!   (`vm::repaint`); reading is a few atomic loads.

use std::time::{Duration, Instant};

use sv_engine::meter::LevelReading;

use super::i18n::{
    METER_ME_BLOCKED, METER_ME_MUTED, METER_ME_SILENT, METER_ME_TALKING, METER_PEER_SILENT,
    METER_PEER_TALKING, METER_TEST_SILENT, METER_TEST_SOUND, Text,
};

/// A measurement whose counter has not moved for this long is treated as stopped.
pub const STALE: Duration = Duration::from_millis(300);
/// Bottom of the bar (dBFS).
pub const FLOOR_DB: f32 = -60.0;

/// What to draw for one meter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterView {
    /// Bar length 0..=1 (smoothed RMS on the dB scale).
    pub fill: f32,
    /// Peak marker 0..=1.
    pub peak: f32,
    /// Speech detected.
    pub speaking: bool,
    /// The block was muted (nothing is sent).
    pub muted: bool,
}

/// Linear amplitude → 0..=1 on the [`FLOOR_DB`]..0 dB scale.
pub fn scale(amplitude: f32) -> f32 {
    if !amplitude.is_finite() || amplitude <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * amplitude.log10();
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// Freshness tracker of one meter (UI thread).
#[derive(Debug, Clone, Copy, Default)]
pub struct MeterWatch {
    last_seq: Option<u32>,
    changed_at: Option<Instant>,
}

impl MeterWatch {
    /// Forget the previous reading (a new call or test starts).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `None`: nothing measured or the measurement stopped — draw nothing.
    pub fn observe(&mut self, reading: Option<LevelReading>, now: Instant) -> Option<MeterView> {
        let r = reading?;
        if self.last_seq != Some(r.seq) {
            self.last_seq = Some(r.seq);
            self.changed_at = Some(now);
        }
        let fresh = self
            .changed_at
            .is_some_and(|t| now.saturating_duration_since(t) <= STALE);
        fresh.then(|| MeterView {
            fill: scale(r.rms),
            peak: scale(r.peak),
            speaking: r.speaking,
            muted: r.muted,
        })
    }
}

/// Whose meter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// My outgoing (processed) voice.
    Me,
    /// The sibling's incoming voice.
    Peer,
    /// Microphone test.
    Test,
}

/// One meter line: the bar (if any) and its caption.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterLine {
    /// Bar to draw (`None`: caption only).
    pub bar: Option<MeterView>,
    /// Caption (resolved in the UI's language at draw time).
    pub text: Text,
}

/// Caption and bar for a meter. `ptt_blocked`: push-to-talk mode and the key is released
/// (my voice is measured but not sent). `None`: draw nothing.
pub fn line(who: Who, view: Option<MeterView>, ptt_blocked: bool) -> Option<MeterLine> {
    let v = view?;
    if who == Who::Me && v.muted {
        return Some(MeterLine {
            bar: None,
            text: METER_ME_MUTED,
        });
    }
    let text = match (who, v.speaking) {
        (Who::Me, true) if ptt_blocked => METER_ME_BLOCKED,
        (Who::Me, true) => METER_ME_TALKING,
        (Who::Me, false) => METER_ME_SILENT,
        (Who::Peer, true) => METER_PEER_TALKING,
        (Who::Peer, false) => METER_PEER_SILENT,
        (Who::Test, true) => METER_TEST_SOUND,
        (Who::Test, false) => METER_TEST_SILENT,
    };
    Some(MeterLine { bar: Some(v), text })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]
mod tests {
    use super::*;

    fn reading(seq: u32, rms: f32, speaking: bool, muted: bool) -> LevelReading {
        LevelReading {
            peak: rms * 1.4,
            rms,
            speaking,
            muted,
            seq,
        }
    }

    #[test]
    fn nothing_measured_shows_nothing() {
        let mut w = MeterWatch::default();
        assert_eq!(w.observe(None, Instant::now()), None);
        assert_eq!(line(Who::Me, None, false), None);
        assert_eq!(line(Who::Peer, None, false), None);
    }

    #[test]
    fn stopped_measurement_is_hidden_not_frozen() {
        let mut w = MeterWatch::default();
        let t0 = Instant::now();
        let v = w.observe(Some(reading(5, 0.1, true, false)), t0).unwrap();
        assert!(v.speaking);
        // Same counter shortly after: still fresh.
        assert!(
            w.observe(Some(reading(5, 0.1, true, false)), t0 + STALE)
                .is_some()
        );
        // Counter did not move for longer than STALE: hidden.
        let late = t0 + STALE + Duration::from_millis(1);
        assert_eq!(w.observe(Some(reading(5, 0.1, true, false)), late), None);
        // It moves again: shown again.
        assert!(
            w.observe(Some(reading(6, 0.1, true, false)), late)
                .is_some()
        );
        w.reset();
        assert!(
            w.observe(Some(reading(6, 0.1, true, false)), late)
                .is_some(),
            "after reset the first reading counts as fresh"
        );
    }

    #[test]
    fn scale_is_db_and_bounded() {
        assert_eq!(scale(0.0), 0.0);
        assert_eq!(scale(-1.0), 0.0);
        assert_eq!(scale(f32::NAN), 0.0);
        assert_eq!(scale(1.0), 1.0);
        assert_eq!(scale(4.0), 1.0);
        assert!((scale(0.001) - 0.0).abs() < 1e-5, "-60 dBFS = floor");
        assert!((scale(0.031_622_78) - 0.5).abs() < 1e-3, "-30 dBFS = half");
    }

    #[test]
    fn captions_follow_measurement() {
        let v = |speaking, muted| {
            Some(MeterView {
                fill: 0.5,
                peak: 0.6,
                speaking,
                muted,
            })
        };
        let me_muted = line(Who::Me, v(false, true), false).unwrap();
        assert!(me_muted.bar.is_none(), "muted: no bar");
        assert!(me_muted.text.tr.contains("kapalı"));
        assert!(
            line(Who::Me, v(true, false), true)
                .unwrap()
                .text
                .tr
                .contains("gitmiyor")
        );
        assert!(
            line(Who::Me, v(true, false), false)
                .unwrap()
                .text
                .tr
                .contains("konuşuyorsunuz")
        );
        assert!(
            line(Who::Peer, v(true, false), false)
                .unwrap()
                .text
                .tr
                .contains("konuşuyor")
        );
        assert!(
            line(Who::Peer, v(false, false), false)
                .unwrap()
                .text
                .tr
                .contains("sessiz")
        );
        assert!(
            line(Who::Test, v(true, false), false)
                .unwrap()
                .bar
                .is_some()
        );
        assert_eq!(me_muted.text.en, "You: microphone off, nothing is sent");
    }
}
