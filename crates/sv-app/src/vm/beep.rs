//! Incoming-call alert sound cadence (T016-C). Pure timer: the app calls [`BeepTimer::update`]
//! on the UI thread with the current session state; it says when to play the OS standard
//! alert sound (never through SefaVoice's audio pipeline or devices) and when to wake the UI
//! for the next one.
//!
//! Rules (tested): the first beep sounds as soon as the state becomes
//! `Ringing { incoming: true }`, then one every [`BEEP_INTERVAL`] while it stays so; any
//! other state (accepted → `Connected`, rejected/missed/cancelled → `Idle`/`Listening`, …)
//! stops it at once, and a new ring starts a new cadence.

use std::time::{Duration, Instant};

use sv_core::engine::SessionState;

/// Gap between alert sounds while an incoming call rings.
pub const BEEP_INTERVAL: Duration = Duration::from_secs(3);

/// What the UI does this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeepStep {
    /// Play the alert sound once now.
    pub beep: bool,
    /// Wake the UI after this long for the next beep (`None`: not ringing).
    pub wake_after: Option<Duration>,
}

/// Cadence state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BeepTimer {
    next: Option<Instant>,
}

impl BeepTimer {
    /// New, silent timer.
    pub const fn new() -> Self {
        Self { next: None }
    }

    /// `true` while an incoming call rings (a cadence is running).
    pub const fn ringing(&self) -> bool {
        self.next.is_some()
    }

    /// One UI frame. `state`: the session state the UI shows now.
    pub fn update(&mut self, state: SessionState, now: Instant) -> BeepStep {
        if state != (SessionState::Ringing { incoming: true }) {
            self.next = None;
            return BeepStep {
                beep: false,
                wake_after: None,
            };
        }
        let due = self.next.is_none_or(|t| now >= t);
        if due {
            self.next = Some(now + BEEP_INTERVAL);
        }
        let wake_after = self.next.map(|t| t.saturating_duration_since(now));
        BeepStep {
            beep: due,
            wake_after,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RING: SessionState = SessionState::Ringing { incoming: true };

    fn beeps(t: &mut BeepTimer, state: SessionState, start: Instant, ms: &[u64]) -> Vec<bool> {
        ms.iter()
            .map(|m| t.update(state, start + Duration::from_millis(*m)).beep)
            .collect()
    }

    #[test]
    fn first_beep_immediately_then_every_three_seconds() {
        let t0 = Instant::now();
        let mut t = BeepTimer::new();
        let got = beeps(
            &mut t,
            RING,
            t0,
            &[0, 16, 1000, 2999, 3000, 3100, 5999, 6000, 9000],
        );
        assert_eq!(
            got,
            [true, false, false, false, true, false, false, true, true]
        );
    }

    #[test]
    fn wake_after_points_at_next_beep() {
        let t0 = Instant::now();
        let mut t = BeepTimer::new();
        assert_eq!(t.update(RING, t0).wake_after, Some(BEEP_INTERVAL));
        let s = t.update(RING, t0 + Duration::from_millis(1000));
        assert_eq!(s.wake_after, Some(Duration::from_millis(2000)));
        assert!(t.ringing());
    }

    #[test]
    fn a_late_frame_beeps_once_not_a_burst() {
        // The UI slept 10 s (e.g. busy): one beep, not three.
        let t0 = Instant::now();
        let mut t = BeepTimer::new();
        assert!(t.update(RING, t0).beep);
        let late = t0 + Duration::from_secs(10);
        assert!(t.update(RING, late).beep);
        assert!(!t.update(RING, late).beep);
        assert_eq!(t.update(RING, late).wake_after, Some(BEEP_INTERVAL));
    }

    #[test]
    fn any_other_state_stops_at_once() {
        let stops = [
            SessionState::Connected,
            SessionState::Idle,
            SessionState::Listening,
            SessionState::Ringing { incoming: false },
            SessionState::Connecting,
            SessionState::Reconnecting,
            SessionState::NewInviteRequired,
        ];
        for s in stops {
            let t0 = Instant::now();
            let mut t = BeepTimer::new();
            assert!(t.update(RING, t0).beep);
            let step = t.update(s, t0 + Duration::from_millis(10));
            assert_eq!(
                step,
                BeepStep {
                    beep: false,
                    wake_after: None
                },
                "{s:?}"
            );
            assert!(!t.ringing(), "{s:?}");
            // Still silent at the moment the next beep would have sounded.
            assert!(!t.update(s, t0 + BEEP_INTERVAL).beep, "{s:?}");
        }
    }

    #[test]
    fn outgoing_ring_never_beeps() {
        let t0 = Instant::now();
        let mut t = BeepTimer::new();
        let got = beeps(
            &mut t,
            SessionState::Ringing { incoming: false },
            t0,
            &[0, 3000, 6000],
        );
        assert_eq!(got, [false, false, false]);
    }

    #[test]
    fn a_new_ring_restarts_the_cadence() {
        let t0 = Instant::now();
        let mut t = BeepTimer::new();
        assert!(t.update(RING, t0).beep);
        // Rejected 1 s later, a new call rings 1.5 s later: beeps at once (not at t0+3 s).
        assert!(
            !t.update(SessionState::Idle, t0 + Duration::from_millis(1000))
                .beep
        );
        assert!(t.update(RING, t0 + Duration::from_millis(1500)).beep);
        assert!(!t.update(RING, t0 + Duration::from_millis(3000)).beep);
        assert!(t.update(RING, t0 + Duration::from_millis(4500)).beep);
    }
}
