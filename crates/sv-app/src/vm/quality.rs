//! Connection quality as one word and a coloured dot (T017): İyi / Orta / Zayıf.
//!
//! Derived only from what the engine measures (`CallStatsView`): the QUIC round-trip time,
//! the incoming arrival jitter, the incoming loss over the last window of played frames
//! ([`LossWindow`]) and the outgoing loss from the other side's last receiver report. The
//! worst of them decides. Nothing measured yet → no word ([`quality`] returns `None`; the
//! window says "measuring"). The thresholds are plain planning values for voice (not tuned on
//! real calls yet — DOĞRULANMADI):
//!
//! | measure                    | İyi (good)  | Orta (fair)  | Zayıf (poor) |
//! |----------------------------|-------------|--------------|--------------|
//! | network round trip (RTT)   | < 150 ms    | < 300 ms     | ≥ 300 ms     |
//! | incoming jitter            | < 30 ms     | < 60 ms      | ≥ 60 ms      |
//! | loss (either direction)    | < 2 %       | < 5 %        | ≥ 5 %        |
//!
//! Nothing here logs.

use sv_core::engine::SessionState;
use sv_engine::session::CallStatsView;

use super::i18n::{QUALITY_FAIR, QUALITY_GOOD, QUALITY_POOR, Text};

/// One word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Good,
    Fair,
    Poor,
}

impl Quality {
    /// The word.
    pub const fn text(self) -> Text {
        match self {
            Self::Good => QUALITY_GOOD,
            Self::Fair => QUALITY_FAIR,
            Self::Poor => QUALITY_POOR,
        }
    }
}

/// Round trip (µs): below → good.
pub const RTT_GOOD_US: u32 = 150_000;
/// Round trip (µs): below → fair, otherwise poor.
pub const RTT_FAIR_US: u32 = 300_000;
/// Jitter (µs): below → good.
pub const JITTER_GOOD_US: u32 = 30_000;
/// Jitter (µs): below → fair, otherwise poor.
pub const JITTER_FAIR_US: u32 = 60_000;
/// Loss (per mille): below → good.
pub const LOSS_GOOD_PERMILLE: u32 = 20;
/// Loss (per mille): below → fair, otherwise poor.
pub const LOSS_FAIR_PERMILLE: u32 = 50;

const fn grade(v: u32, good_below: u32, fair_below: u32) -> Quality {
    if v < good_below {
        Quality::Good
    } else if v < fair_below {
        Quality::Fair
    } else {
        Quality::Poor
    }
}

/// Measured inputs (all optional).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QualityInput {
    pub rtt_us: Option<u32>,
    pub jitter_us: Option<u32>,
    /// Incoming loss over the last window (per mille).
    pub rx_loss_permille: Option<u32>,
    /// Outgoing loss from the other side's last report (per mille).
    pub tx_loss_permille: Option<u32>,
}

/// The worst grade of the measured inputs; `None` when nothing is measured.
pub fn quality(i: &QualityInput) -> Option<Quality> {
    [
        i.rtt_us.map(|v| grade(v, RTT_GOOD_US, RTT_FAIR_US)),
        i.jitter_us
            .map(|v| grade(v, JITTER_GOOD_US, JITTER_FAIR_US)),
        i.rx_loss_permille
            .map(|v| grade(v, LOSS_GOOD_PERMILLE, LOSS_FAIR_PERMILLE)),
        i.tx_loss_permille
            .map(|v| grade(v, LOSS_GOOD_PERMILLE, LOSS_FAIR_PERMILLE)),
    ]
    .into_iter()
    .flatten()
    .max()
}

/// The word the call screen shows: only in a confirmed call. While reconnecting the last
/// measurements are stale, so the screen says "measuring" (T017 follow-up LOW-9).
pub fn shown(state: SessionState, i: &QualityInput) -> Option<Quality> {
    if matches!(state, SessionState::Connected) {
        quality(i)
    } else {
        None
    }
}

/// `lost / total` in per mille (rounded down); `None` without a denominator.
pub fn permille(lost: u64, total: u64) -> Option<u32> {
    if total == 0 {
        return None;
    }
    let v = u128::from(lost.min(total)) * 1000 / u128::from(total);
    u32::try_from(v).ok()
}

/// Inputs from the engine's statistics. Pipeline-sourced values (jitter, the other side's
/// report) count only when the pipeline was really measured; the round trip comes from the
/// connection itself.
pub fn input_from(stats: Option<&CallStatsView>, rx_loss_permille: Option<u32>) -> QualityInput {
    let Some(s) = stats else {
        return QualityInput::default();
    };
    let p = s.pipeline_measured;
    QualityInput {
        rtt_us: s.rtt_us,
        jitter_us: if p { s.jitter_us } else { None },
        rx_loss_permille: if p { rx_loss_permille } else { None },
        tx_loss_permille: if p {
            s.peer_report.and_then(|(expected, received)| {
                permille(
                    u64::from(expected.saturating_sub(received)),
                    u64::from(expected),
                )
            })
        } else {
            None
        },
    }
}

/// Played frames per loss window (≈ 5 s at 20 ms frames).
pub const LOSS_WINDOW_FRAMES: u64 = 250;

/// Incoming loss over the last window of played frames (the engine's counters are for the
/// whole call; a short bad patch would vanish in them). UI thread only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LossWindow {
    base: Option<(u64, u64)>,
    last: Option<u32>,
}

impl LossWindow {
    /// New call: forget everything.
    pub const fn reset(&mut self) {
        self.base = None;
        self.last = None;
    }

    /// Feed the counters (`frames` played, `lost` of them); returns the loss of the last full
    /// window (`None` until one is complete). Counters that go back (a new link) restart.
    pub fn observe(&mut self, frames: u64, lost: u64) -> Option<u32> {
        match self.base {
            Some((f0, l0)) if frames >= f0 && lost >= l0 => {
                let df = frames - f0;
                if df >= LOSS_WINDOW_FRAMES {
                    self.last = permille(lost - l0, df);
                    self.base = Some((frames, lost));
                }
            }
            _ => {
                self.base = Some((frames, lost));
                self.last = None;
            }
        }
        self.last
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn only(f: impl Fn(&mut QualityInput)) -> Option<Quality> {
        let mut i = QualityInput::default();
        f(&mut i);
        quality(&i)
    }

    #[test]
    fn thresholds() {
        assert_eq!(quality(&QualityInput::default()), None);
        // Round trip.
        assert_eq!(only(|i| i.rtt_us = Some(0)), Some(Quality::Good));
        assert_eq!(only(|i| i.rtt_us = Some(149_999)), Some(Quality::Good));
        assert_eq!(only(|i| i.rtt_us = Some(150_000)), Some(Quality::Fair));
        assert_eq!(only(|i| i.rtt_us = Some(299_999)), Some(Quality::Fair));
        assert_eq!(only(|i| i.rtt_us = Some(300_000)), Some(Quality::Poor));
        // Jitter.
        assert_eq!(only(|i| i.jitter_us = Some(29_999)), Some(Quality::Good));
        assert_eq!(only(|i| i.jitter_us = Some(30_000)), Some(Quality::Fair));
        assert_eq!(only(|i| i.jitter_us = Some(59_999)), Some(Quality::Fair));
        assert_eq!(only(|i| i.jitter_us = Some(60_000)), Some(Quality::Poor));
        // Loss, both directions.
        for set in [
            |i: &mut QualityInput, v| i.rx_loss_permille = Some(v),
            |i: &mut QualityInput, v| i.tx_loss_permille = Some(v),
        ] {
            assert_eq!(only(|i| set(i, 19)), Some(Quality::Good));
            assert_eq!(only(|i| set(i, 20)), Some(Quality::Fair));
            assert_eq!(only(|i| set(i, 49)), Some(Quality::Fair));
            assert_eq!(only(|i| set(i, 50)), Some(Quality::Poor));
        }
    }

    #[test]
    fn the_worst_measure_decides() {
        let good = QualityInput {
            rtt_us: Some(20_000),
            jitter_us: Some(5_000),
            rx_loss_permille: Some(0),
            tx_loss_permille: Some(0),
        };
        assert_eq!(quality(&good), Some(Quality::Good));
        assert_eq!(
            quality(&QualityInput {
                jitter_us: Some(40_000),
                ..good
            }),
            Some(Quality::Fair)
        );
        assert_eq!(
            quality(&QualityInput {
                tx_loss_permille: Some(80),
                jitter_us: Some(40_000),
                ..good
            }),
            Some(Quality::Poor)
        );
        assert_eq!(
            quality(&QualityInput {
                rtt_us: None,
                rx_loss_permille: Some(30),
                ..good
            }),
            Some(Quality::Fair)
        );
        assert_eq!(Quality::Good.text(), QUALITY_GOOD);
        assert_eq!(Quality::Fair.text(), QUALITY_FAIR);
        assert_eq!(Quality::Poor.text(), QUALITY_POOR);
        assert_eq!(QUALITY_GOOD.tr, "İyi");
        assert_eq!(QUALITY_FAIR.tr, "Orta");
        assert_eq!(QUALITY_POOR.tr, "Zayıf");
    }

    #[test]
    fn reconnecting_shows_measuring() {
        let bad = QualityInput {
            rtt_us: Some(RTT_FAIR_US),
            ..QualityInput::default()
        };
        assert_eq!(shown(SessionState::Connected, &bad), Some(Quality::Poor));
        for s in [
            SessionState::Reconnecting,
            SessionState::ConnectedProvisional,
            SessionState::Idle,
        ] {
            assert_eq!(shown(s, &bad), None, "{s:?}");
        }
    }

    #[test]
    fn inputs_only_from_measured_values() {
        assert_eq!(input_from(None, Some(5)), QualityInput::default());
        let mut s = CallStatsView {
            rtt_us: Some(40_000),
            jitter_us: Some(70_000),
            peer_report: Some((100, 90)),
            pipeline_measured: false,
            ..CallStatsView::default()
        };
        // Pipeline not measured: only the round trip counts.
        assert_eq!(
            input_from(Some(&s), Some(80)),
            QualityInput {
                rtt_us: Some(40_000),
                ..QualityInput::default()
            }
        );
        s.pipeline_measured = true;
        let i = input_from(Some(&s), Some(80));
        assert_eq!(i.jitter_us, Some(70_000));
        assert_eq!(i.rx_loss_permille, Some(80));
        assert_eq!(i.tx_loss_permille, Some(100));
        assert_eq!(quality(&i), Some(Quality::Poor));
        // A report with nothing expected is not a measurement.
        s.peer_report = Some((0, 0));
        assert_eq!(input_from(Some(&s), None).tx_loss_permille, None);
        // More received than expected (duplicates) is no loss, never an underflow.
        s.peer_report = Some((10, 12));
        assert_eq!(input_from(Some(&s), None).tx_loss_permille, Some(0));
    }

    #[test]
    fn permille_math() {
        assert_eq!(permille(0, 0), None);
        assert_eq!(permille(5, 0), None);
        assert_eq!(permille(0, 10), Some(0));
        assert_eq!(permille(1, 50), Some(20));
        assert_eq!(permille(1, 3), Some(333));
        assert_eq!(permille(9, 3), Some(1000), "clamped");
        assert_eq!(permille(u64::MAX, u64::MAX), Some(1000));
    }

    #[test]
    fn loss_window() {
        let mut w = LossWindow::default();
        assert_eq!(w.observe(0, 0), None);
        assert_eq!(w.observe(100, 50), None, "window not full yet");
        // First full window: 10 lost in 250.
        assert_eq!(w.observe(250, 10), Some(40));
        // Next window clean: the old patch is forgotten.
        assert_eq!(
            w.observe(400, 10),
            Some(40),
            "kept until the next window ends"
        );
        assert_eq!(w.observe(500, 10), Some(0));
        // Counters back (new link): restart, nothing known.
        assert_eq!(w.observe(10, 0), None);
        assert_eq!(w.observe(260, 25), Some(100));
        w.reset();
        assert_eq!(w, LossWindow::default());
        assert_eq!(w.observe(1000, 999), None);
        // Lost going back alone restarts too.
        assert_eq!(w.observe(2000, 5), None);
        assert_eq!(LOSS_WINDOW_FRAMES, 250);
    }
}
