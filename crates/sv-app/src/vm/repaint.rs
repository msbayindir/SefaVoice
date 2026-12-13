//! Repaint policy (ADR-007 Ek A, T012): while the window is hidden nothing is drawn and no
//! repaint is requested (the platform mailbox and the session notifier wake the UI with a
//! single `request_repaint` when something happens). While visible, a slow repaint
//! ([`SLOW`]) is requested only when something on screen changes without an event: live
//! statistics/diagnostics, a connection attempt, an unconfirmed media change, the SAS
//! button delay, a key assignment wait, or the PTT "sending" indicator during a call.
//! A level bar (T012-E) repaints faster ([`METER`]) but only while it is on the visible page,
//! measuring **and the window has keyboard focus**; visible but unfocused (e.g. behind a
//! game, T012E-D5: game FPS comes first) it falls back to [`SLOW`]. There is no
//! unconditional repaint.

use std::time::Duration;

/// Repaint interval while something changes without an event.
pub const SLOW: Duration = Duration::from_millis(250);
/// Repaint interval while a level bar is on screen (T012-E): ≈ 15 frames per second, only
/// while visible **and focused** and a call or a microphone test is on.
pub const METER: Duration = Duration::from_millis(66);

/// Inputs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct RepaintInput {
    /// The app hid the window (tray).
    pub hidden: bool,
    /// The window has keyboard focus (the OS foreground window). `false` (the default) is the
    /// conservative value: the meter then repaints only at [`SLOW`].
    pub focused: bool,
    /// Statistics or diagnostics page open.
    pub live_page: bool,
    /// A call is up.
    pub in_call: bool,
    /// Connecting / authenticating / reconnecting.
    pub connecting: bool,
    /// Mute/deafen requested but not yet confirmed by the pipeline.
    pub media_unconfirmed: bool,
    /// SAS buttons are still delayed.
    pub sas_settling: bool,
    /// Waiting for a key to assign.
    pub assigning_key: bool,
    /// PTT mode is on.
    pub ptt_mode: bool,
    /// A level bar is on the visible page and its source runs (call page during a call with
    /// audio, or the settings page during a microphone test).
    pub meter_on_screen: bool,
}

/// `Some(interval)`: request a repaint after it; `None`: request nothing.
pub const fn repaint_after(i: &RepaintInput) -> Option<Duration> {
    if i.hidden {
        return None;
    }
    if i.meter_on_screen {
        // Unfocused (behind a game or another window): the slow interval only.
        return Some(if i.focused { METER } else { SLOW });
    }
    let live = (i.live_page && i.in_call)
        || i.connecting
        || i.media_unconfirmed
        || i.sas_settling
        || i.assigning_key
        || (i.ptt_mode && i.in_call);
    if live { Some(SLOW) } else { None }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn hidden_never_repaints() {
        let all = RepaintInput {
            hidden: true,
            focused: true,
            live_page: true,
            in_call: true,
            connecting: true,
            media_unconfirmed: true,
            sas_settling: true,
            assigning_key: true,
            ptt_mode: true,
            meter_on_screen: true,
        };
        assert_eq!(repaint_after(&all), None);
    }

    #[test]
    fn idle_visible_window_requests_nothing() {
        assert_eq!(repaint_after(&RepaintInput::default()), None);
        // Statistics page open but no call: nothing changes.
        assert_eq!(
            repaint_after(&RepaintInput {
                live_page: true,
                ..RepaintInput::default()
            }),
            None
        );
        // PTT mode outside a call: nothing to show.
        assert_eq!(
            repaint_after(&RepaintInput {
                ptt_mode: true,
                ..RepaintInput::default()
            }),
            None
        );
    }

    #[test]
    fn live_states_repaint_slowly() {
        for i in [
            RepaintInput {
                live_page: true,
                in_call: true,
                ..RepaintInput::default()
            },
            RepaintInput {
                connecting: true,
                ..RepaintInput::default()
            },
            RepaintInput {
                media_unconfirmed: true,
                ..RepaintInput::default()
            },
            RepaintInput {
                sas_settling: true,
                ..RepaintInput::default()
            },
            RepaintInput {
                assigning_key: true,
                ..RepaintInput::default()
            },
            RepaintInput {
                ptt_mode: true,
                in_call: true,
                ..RepaintInput::default()
            },
        ] {
            assert_eq!(repaint_after(&i), Some(SLOW), "{i:?}");
        }
        assert_eq!(SLOW, Duration::from_millis(250));
    }

    /// T012-E: the meter repaints at a bounded rate, only while on screen and visible.
    #[test]
    fn meter_repaints_bounded_and_only_when_visible() {
        let on = RepaintInput {
            meter_on_screen: true,
            focused: true,
            ..RepaintInput::default()
        };
        assert_eq!(repaint_after(&on), Some(METER));
        assert!(METER >= Duration::from_millis(50), "bounded rate");
        assert_eq!(repaint_after(&RepaintInput { hidden: true, ..on }), None);
        assert_eq!(repaint_after(&RepaintInput::default()), None);
    }

    /// T012E-D5: the fast meter interval only while focused. Visible but unfocused (window
    /// behind a game) → the slow interval; hidden → nothing. Same for the call page and the
    /// microphone test (both arrive as `meter_on_screen`), with or without other live state.
    #[test]
    fn meter_is_fast_only_while_focused() {
        // (in_call, ptt_mode) — a call meter, a call meter on top of other live state, and a
        // microphone test (no call).
        for (in_call, ptt_mode) in [(true, false), (true, true), (false, false)] {
            let base = RepaintInput {
                in_call,
                ptt_mode,
                meter_on_screen: true,
                ..RepaintInput::default()
            };
            let focused = RepaintInput {
                focused: true,
                ..base
            };
            assert_eq!(repaint_after(&focused), Some(METER), "focused {base:?}");
            assert_eq!(repaint_after(&base), Some(SLOW), "unfocused {base:?}");
            assert_eq!(
                repaint_after(&RepaintInput {
                    hidden: true,
                    ..focused
                }),
                None,
                "hidden+focused {base:?}"
            );
            assert_eq!(
                repaint_after(&RepaintInput {
                    hidden: true,
                    ..base
                }),
                None,
                "hidden {base:?}"
            );
        }
        // Focus alone never causes a repaint (no meter, nothing live).
        assert_eq!(
            repaint_after(&RepaintInput {
                focused: true,
                ..RepaintInput::default()
            }),
            None
        );
        // Unfocused without a meter keeps the old behaviour (slow while live).
        assert_eq!(
            repaint_after(&RepaintInput {
                in_call: true,
                live_page: true,
                ..RepaintInput::default()
            }),
            Some(SLOW)
        );
        assert!(SLOW > METER);
    }
}
