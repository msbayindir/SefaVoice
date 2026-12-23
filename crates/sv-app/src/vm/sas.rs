//! SAS confirmation screen bound to the connection generation (REVIEW T006-D3).
//!
//! The words come from `SessionHandle::sas_view()`, which the session thread re-publishes
//! every turn **from the active connection itself** (a dropped `SasPrompt` event cannot leave
//! stale words, and the words of a closed connection disappear with it). Its `epoch` changes
//! with every new provisional connection (and whenever the words change). This gate adds:
//!
//! - the decision buttons appear only after the same generation has been on screen for
//!   [`SAS_MIN_VIEW`] (a connection that replaces another one a moment before the click
//!   cannot inherit the click);
//! - a click is sent only if the generation re-read **at click time** equals the one that was
//!   drawn; otherwise nothing is sent and the screen redraws with the new words;
//! - after a decision for a generation was sent, it is not offered again for that generation.
//!
//! Residual window (engine contract): `SessionCommand::ConfirmSas(bool)` carries no
//! generation, so a connection switch between this check and the session thread processing
//! the command (one control-queue hop) cannot be detected here. See the T012 report
//! ("missing contracts").
//!
//! T022: the words screen's "hold to talk" button. The microphone gate itself is in the engine
//! (`SessionCommand::SetProvisionalTalk`; closed on every entry, 30 s cap per press); here only
//! the edges are decided: [`talk_wanted`] (primary button held on it, window focused and
//! visible, still provisional) and [`TalkLatch`] (send `true` once on the press, `false` once
//! on any release; a refused press is not retried until released, a refused release is retried
//! every pass, at first quickly, then slowly ([`TalkLatch::release_retry`]), until the session
//! is gone). [`talk_view`] picks the words-screen lines from the engine's real state.

use std::time::{Duration, Instant};

use sv_core::engine::SessionState;
use sv_engine::controller::MediaIndicator;
use sv_engine::events::GateSend;
use sv_engine::session::SasView;

use super::i18n::{
    MIC_STATE_APPLYING, MUTE_UNCONFIRMED, SAS_CHANGED, SAS_READ_FIRST, SAS_SENT,
    TALK_DEAFENED_NOTE, TALK_MUTED_NOTE, TALK_OFF_HINT, TALK_ON, TALK_PTT_KEY_NOTE, TALK_TIME_UP,
    Text,
};

/// The same generation must be visible this long before it can be confirmed.
pub const SAS_MIN_VIEW: Duration = Duration::from_millis(1_500);

/// What the SAS screen shows.
#[derive(Clone, PartialEq, Eq)]
pub struct SasScreen {
    /// Words (shown, never logged).
    pub words: [String; 4],
    /// Generation drawn; pass it back to [`SasGate::decide`].
    pub epoch: u16,
    /// Confirming replaces another pinned peer.
    pub replaces_pinned: bool,
    /// The peer confirmed.
    pub peer_confirmed: bool,
    /// "Same words" / "Different words" buttons are enabled.
    pub can_decide: bool,
    /// Status line (`None`: buttons are the only content).
    pub status: Option<Text>,
}

impl core::fmt::Debug for SasScreen {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SasScreen")
            .field("words", &"[REDACTED]")
            .field("epoch", &self.epoch)
            .field("can_decide", &self.can_decide)
            .finish_non_exhaustive()
    }
}

/// UI-thread state of the SAS screen.
#[derive(Debug, Default, Clone)]
pub struct SasGate {
    /// Generation on screen and since when.
    shown: Option<(u16, Instant)>,
    /// Generation a decision was sent for.
    sent: Option<u16>,
    /// The last click was refused because the generation changed.
    changed: bool,
}

impl SasGate {
    /// Screen for the current engine state (`None`: no SAS screen).
    pub fn screen(&mut self, state: SessionState, v: &SasView, now: Instant) -> Option<SasScreen> {
        let words = (state == SessionState::ConnectedProvisional)
            .then(|| v.words_text())
            .flatten();
        let Some(words) = words else {
            self.shown = None;
            self.sent = None;
            self.changed = false;
            return None;
        };
        if self.shown.map(|(e, _)| e) != Some(v.epoch) {
            self.shown = Some((v.epoch, now));
            self.sent = None;
        }
        let settled = self
            .shown
            .is_some_and(|(_, t)| now.saturating_duration_since(t) >= SAS_MIN_VIEW);
        let sent = self.sent == Some(v.epoch) || v.local == Some(true);
        let can_decide = settled && !sent && v.local.is_none();
        let status = if sent {
            Some(SAS_SENT)
        } else if self.changed {
            Some(SAS_CHANGED)
        } else if !settled {
            Some(SAS_READ_FIRST)
        } else {
            None
        };
        Some(SasScreen {
            words,
            epoch: v.epoch,
            replaces_pinned: v.replaces_pinned,
            peer_confirmed: v.peer_confirmed,
            can_decide,
            status,
        })
    }

    /// A decision button was clicked on the screen drawn for `drawn_epoch`. `now_view` must be
    /// re-read from the session **at click time**. `true`: send `ConfirmSas(ok)` now (then
    /// call [`Self::sent`] if the queue accepted it).
    pub fn decide(
        &mut self,
        drawn_epoch: u16,
        state: SessionState,
        now_view: &SasView,
        now: Instant,
    ) -> bool {
        let fresh = state == SessionState::ConnectedProvisional
            && now_view.active
            && now_view.epoch == drawn_epoch
            && self.shown.map(|(e, _)| e) == Some(drawn_epoch);
        if !fresh {
            self.changed = true;
            return false;
        }
        let settled = self
            .shown
            .is_some_and(|(_, t)| now.saturating_duration_since(t) >= SAS_MIN_VIEW);
        settled && now_view.local.is_none() && self.sent != Some(drawn_epoch)
    }

    /// The decision for `epoch` was accepted by the session queue.
    pub fn sent(&mut self, epoch: u16) {
        self.sent = Some(epoch);
        self.changed = false;
    }

    /// The screen still waits for [`SAS_MIN_VIEW`] (the caller schedules a slow repaint so the
    /// buttons appear without input).
    pub fn settling(&self, now: Instant) -> bool {
        self.shown
            .is_some_and(|(_, t)| now.saturating_duration_since(t) < SAS_MIN_VIEW)
    }
}

// ---------------------------------------------------------------------------
// T022: hold to talk
// ---------------------------------------------------------------------------

/// The hold-to-talk button's raw pointer facts of one frame (from `ui_kit::hold_button`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TalkPointer {
    /// The button is enabled.
    pub enabled: bool,
    /// A pointer button went down on the button and is still down (`is_pointer_button_down_on`;
    /// hovering alone is not enough).
    pub down_on: bool,
    /// The primary pointer button is down.
    pub primary_down: bool,
}

/// One frame's input of the hold-to-talk button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TalkInput {
    /// The engine state is `ConnectedProvisional` (the button is drawn only then).
    pub provisional: bool,
    /// The button's pointer facts (pointer only; no keyboard).
    pub pointer: TalkPointer,
    /// The native window has focus.
    pub focused: bool,
    /// The window is shown and not minimised.
    pub visible: bool,
}

/// The single per-frame decision: should the microphone gate be open. Only when the enabled
/// button is held down by the primary pointer button, and the window is focused, visible and
/// still provisional. Any of them false → release.
pub const fn talk_wanted(i: &TalkInput) -> bool {
    i.provisional
        && i.pointer.enabled
        && i.pointer.down_on
        && i.pointer.primary_down
        && i.focused
        && i.visible
}

/// After this long holding without the engine gate open, the engine's cap closed it.
const TIME_UP_GRACE: Duration = Duration::from_secs(1);

/// Retry interval of a refused release at first (the queue is normally emptied within a tick).
const RETRY_FAST: Duration = Duration::from_millis(10);
/// How long a refused release is retried at [`RETRY_FAST`].
const RETRY_FAST_FOR: Duration = Duration::from_secs(1);
/// Retry interval afterwards (the session thread is stuck).
const RETRY_SLOW: Duration = super::repaint::SLOW;

/// Edge latch of the hold-to-talk button (UI thread).
#[derive(Debug, Default, Clone, Copy)]
pub struct TalkLatch {
    /// `true` was sent (and accepted) and no accepted `false` since.
    on: bool,
    /// When `on` became true.
    since: Option<Instant>,
    /// A press was refused (queue full): not retried until the button is released.
    refused: bool,
    /// When the current release was first refused (queue full); it is still to be sent.
    release_refused: Option<Instant>,
}

impl TalkLatch {
    /// The command to send for this frame (`None`: nothing to send). After sending, call
    /// [`Self::sent`].
    pub fn update(&mut self, wanted: bool) -> Option<bool> {
        if wanted {
            self.release_refused = None;
        } else {
            self.refused = false;
        }
        if wanted == self.on || (wanted && self.refused) {
            return None;
        }
        Some(wanted)
    }

    /// The command `v` was offered to the session queue with this outcome.
    pub fn sent(&mut self, v: bool, outcome: GateSend, now: Instant) {
        match (v, outcome) {
            (_, GateSend::Accepted) => {
                self.on = v;
                self.since = v.then_some(now);
                self.release_refused = None;
            }
            // A late-opening microphone is not fail-safe: no retry of the press.
            (true, GateSend::Full | GateSend::Closed) => self.refused = true,
            // Keeps `on`: the next pass sends the release again.
            (false, GateSend::Full) => {
                self.release_refused.get_or_insert(now);
            }
            // The session thread is gone: nothing transmits, nothing to release.
            (false, GateSend::Closed) => self.reset(),
        }
    }

    /// When the caller must run another pass to retry a refused release (`None`: nothing is
    /// pending). Never gives up while the queue is only full, but slows down after
    /// [`RETRY_FAST_FOR`] (T022-D3: no endless 100 Hz repaint).
    pub fn release_retry(&self, now: Instant) -> Option<Duration> {
        self.release_refused.map(|t| {
            if now.saturating_duration_since(t) < RETRY_FAST_FOR {
                RETRY_FAST
            } else {
                RETRY_SLOW
            }
        })
    }

    /// The press was sent and not released yet.
    #[cfg(test)]
    pub const fn is_on(&self) -> bool {
        self.on
    }

    /// Forget everything without sending (the session is gone; the engine closed the gate).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Held for at least [`TIME_UP_GRACE`].
    fn held_long(&self, now: Instant) -> bool {
        self.on
            && self
                .since
                .is_some_and(|t| now.saturating_duration_since(t) >= TIME_UP_GRACE)
    }
}

/// What the words screen shows around the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TalkView {
    /// Main line under the button (`None`: only the note or the friend's line explains; review
    /// LOW-5/LOW-2).
    pub line: Option<TalkLine>,
    /// Why the button does nothing (muted / sound off), if so.
    pub note: Option<Text>,
    /// The push-to-talk key does not work here (shown in push-to-talk mode).
    pub ptt_note: Option<Text>,
}

/// The main line under the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TalkLine {
    /// Microphone off: hold the button.
    Off(Text),
    /// The microphone is really on (gate open, applied, not muted/deafened).
    On(Text),
    /// The app closed it after 30 s while the button is still held.
    TimeUp(Text),
    /// The change is being applied.
    Applying(Text),
    /// The change is not confirmed after a while (fail-safe warning).
    Unconfirmed(Text),
}

/// Engine and UI facts for [`talk_view`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TalkFacts {
    /// Engine: the provisional gate is open (`StatusView::provisional_talk`).
    pub gate_open: bool,
    /// User muted / deafened (their own choices).
    pub user_muted: bool,
    /// User turned the sound off.
    pub user_deafened: bool,
    /// The friend turned their sound off: sending is cut (`effective_tx_muted`), so "on" would
    /// be false; the words screen shows the friend's line instead.
    pub peer_deafened: bool,
    /// The media state indicator (the pipeline applied the requested state).
    pub indicator: MediaIndicator,
    /// Push-to-talk mode is on.
    pub ptt_mode: bool,
}

/// The words-screen lines (only from the engine's real state; "on" only once applied).
pub fn talk_view(f: &TalkFacts, latch: &TalkLatch, now: Instant) -> TalkView {
    let blocked = f.user_muted || f.user_deafened || f.peer_deafened;
    let line = match f.indicator {
        // Fail-safe warnings are always shown.
        MediaIndicator::Unconfirmed => Some(TalkLine::Unconfirmed(MUTE_UNCONFIRMED)),
        MediaIndicator::Applying => Some(TalkLine::Applying(MIC_STATE_APPLYING)),
        // Muted / sound off (either side): the button cannot help; only the note (or the
        // friend's line) is shown, never "hold the button" or "on".
        MediaIndicator::Applied if blocked => None,
        MediaIndicator::Applied if f.gate_open => Some(TalkLine::On(TALK_ON)),
        MediaIndicator::Applied if latch.held_long(now) => Some(TalkLine::TimeUp(TALK_TIME_UP)),
        MediaIndicator::Applied => Some(TalkLine::Off(TALK_OFF_HINT)),
    };
    let note = if f.user_muted {
        Some(TALK_MUTED_NOTE)
    } else if f.user_deafened {
        Some(TALK_DEAFENED_NOTE)
    } else {
        None
    };
    TalkView {
        line,
        note,
        ptt_note: f.ptt_mode.then_some(TALK_PTT_KEY_NOTE),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// Builds a `SasView` the way the session publishes it (through its public API only:
    /// the packed form is private, so these tests use a tiny real session-free stand-in).
    fn view(active: bool, epoch: u16, local: Option<bool>) -> SasView {
        SasView::for_tests(active, epoch, [1, 2, 3, 4], local)
    }

    const P: SessionState = SessionState::ConnectedProvisional;

    #[test]
    fn buttons_open_only_after_the_same_generation_was_visible() {
        let t0 = Instant::now();
        let mut g = SasGate::default();
        let s = g.screen(P, &view(true, 7, None), t0).unwrap();
        assert!(!s.can_decide);
        assert_eq!(s.status, Some(SAS_READ_FIRST));
        assert!(g.settling(t0));
        assert!(!g.decide(7, P, &view(true, 7, None), t0), "too early");
        let t1 = t0 + SAS_MIN_VIEW;
        let s = g.screen(P, &view(true, 7, None), t1).unwrap();
        assert!(s.can_decide);
        assert_eq!(s.status, None);
        assert!(!g.settling(t1));
        assert!(g.decide(7, P, &view(true, 7, None), t1));
    }

    /// T006-D3: words drawn for one connection are never confirmable on a new one.
    #[test]
    fn a_new_generation_resets_the_gate_and_refuses_the_old_click() {
        let t0 = Instant::now();
        let mut g = SasGate::default();
        g.screen(P, &view(true, 1, None), t0).unwrap();
        let t1 = t0 + SAS_MIN_VIEW * 2;
        assert!(g.screen(P, &view(true, 1, None), t1).unwrap().can_decide);
        // The engine switched to another provisional connection before the click.
        assert!(!g.decide(1, P, &view(true, 2, None), t1));
        // The new screen starts over (timer, status) and says why.
        let s = g.screen(P, &view(true, 2, None), t1).unwrap();
        assert_eq!(s.epoch, 2);
        assert!(!s.can_decide);
        assert_eq!(s.status, Some(SAS_CHANGED));
        // Even after the delay, a click carrying the old generation is refused.
        let t2 = t1 + SAS_MIN_VIEW;
        assert!(g.screen(P, &view(true, 2, None), t2).unwrap().can_decide);
        assert!(!g.decide(1, P, &view(true, 2, None), t2));
        assert!(g.decide(2, P, &view(true, 2, None), t2));
    }

    #[test]
    fn no_screen_outside_provisional_or_without_words() {
        let t0 = Instant::now();
        let mut g = SasGate::default();
        assert!(
            g.screen(SessionState::Connected, &view(true, 1, None), t0)
                .is_none()
        );
        assert!(g.screen(P, &view(false, 1, None), t0).is_none());
        assert!(!g.decide(1, SessionState::Connected, &view(true, 1, None), t0));
        assert!(!g.decide(1, P, &view(false, 1, None), t0));
    }

    #[test]
    fn a_sent_decision_is_not_offered_again() {
        let t0 = Instant::now();
        let mut g = SasGate::default();
        g.screen(P, &view(true, 3, None), t0);
        let t1 = t0 + SAS_MIN_VIEW;
        assert!(g.decide(3, P, &view(true, 3, None), t1));
        g.sent(3);
        let s = g.screen(P, &view(true, 3, None), t1).unwrap();
        assert!(!s.can_decide);
        assert_eq!(s.status, Some(SAS_SENT));
        assert!(!g.decide(3, P, &view(true, 3, None), t1));
        // The engine's own record of the local decision also closes the buttons (restart of
        // the UI state, e.g. after the window was hidden).
        let mut fresh = SasGate::default();
        fresh.screen(P, &view(true, 3, Some(true)), t0);
        let s = fresh.screen(P, &view(true, 3, Some(true)), t1).unwrap();
        assert!(!s.can_decide);
        assert_eq!(s.status, Some(SAS_SENT));
    }

    #[test]
    fn leaving_provisional_forgets_everything() {
        let t0 = Instant::now();
        let mut g = SasGate::default();
        g.screen(P, &view(true, 4, None), t0);
        g.sent(4);
        assert!(
            g.screen(SessionState::Idle, &view(false, 4, None), t0)
                .is_none()
        );
        // Same generation number again (15-bit wrap): starts from scratch.
        let s = g.screen(P, &view(true, 4, None), t0).unwrap();
        assert!(!s.can_decide);
        assert_eq!(s.status, Some(SAS_READ_FIRST));
    }

    #[test]
    fn debug_hides_words() {
        let mut g = SasGate::default();
        let s = g.screen(P, &view(true, 1, None), Instant::now()).unwrap();
        let d = format!("{s:?}");
        for w in &s.words {
            assert!(!d.contains(w.as_str()), "{d}");
        }
    }

    // --- T022 ---------------------------------------------------------------

    fn input(provisional: bool, held: bool, focused: bool, visible: bool) -> TalkInput {
        TalkInput {
            provisional,
            pointer: TalkPointer {
                enabled: true,
                down_on: held,
                primary_down: held,
            },
            focused,
            visible,
        }
    }

    /// (j, review MEDIUM-2) The single per-frame decision, behaviourally: every fact must hold;
    /// any one false (not focused, not shown, not held, hovering only, secondary button, not
    /// provisional, disabled) → `false`.
    #[test]
    fn talk_is_wanted_only_while_held_focused_visible_and_provisional() {
        let all = input(true, true, true, true);
        assert!(talk_wanted(&all));
        let mut cases = vec![
            ("not provisional", input(false, true, true, true)),
            ("not held", input(true, false, true, true)),
            ("not focused", input(true, true, false, true)),
            ("not shown", input(true, true, true, false)),
            ("nothing", TalkInput::default()),
        ];
        let mut p = all;
        p.pointer.enabled = false;
        cases.push(("disabled", p));
        let mut p = all;
        p.pointer.down_on = false;
        cases.push(("primary down elsewhere / hover only", p));
        let mut p = all;
        p.pointer.primary_down = false;
        cases.push(("another button on it", p));
        for (what, i) in cases {
            assert!(!talk_wanted(&i), "{what}: {i:?}");
        }
    }

    /// (j) Edges only: one `true` on press, one `false` on release (also on focus loss).
    #[test]
    fn latch_sends_one_edge_per_press_and_release() {
        let t = Instant::now();
        let mut l = TalkLatch::default();
        assert_eq!(l.update(false), None, "nothing at rest");
        assert_eq!(l.update(true), Some(true));
        l.sent(true, GateSend::Accepted, t);
        assert!(l.is_on());
        for _ in 0..5 {
            assert_eq!(l.update(true), None, "no repeat while held");
        }
        // Focus lost while held: `talk_wanted` is false → release.
        let lost = talk_wanted(&input(true, true, false, true));
        assert_eq!(l.update(lost), Some(false));
        l.sent(false, GateSend::Accepted, t);
        assert!(!l.is_on());
        assert_eq!(l.update(false), None);
    }

    /// A refused release is retried every pass; a refused press is not (until released).
    #[test]
    fn refused_release_retries_and_refused_press_does_not() {
        let t = Instant::now();
        let mut l = TalkLatch::default();
        assert_eq!(l.update(true), Some(true));
        l.sent(true, GateSend::Full, t);
        assert!(!l.is_on());
        assert_eq!(l.update(true), None, "no late press");
        assert_eq!(l.update(false), None, "nothing was on");
        assert_eq!(l.update(true), Some(true), "a new press after release");
        l.sent(true, GateSend::Accepted, t);
        assert_eq!(l.update(false), Some(false));
        l.sent(false, GateSend::Full, t);
        assert!(l.is_on());
        assert_eq!(l.update(false), Some(false), "release retried");
        l.sent(false, GateSend::Accepted, t);
        assert!(!l.is_on());
        l.sent(true, GateSend::Accepted, t);
        l.reset();
        assert!(!l.is_on());
        assert_eq!(l.update(false), None);
    }

    /// T022-D3: a refused release is retried quickly for a bounded time, then slowly, for as
    /// long as the queue is only full; a session that is gone ends the retry.
    #[test]
    fn refused_release_backs_off_and_stops_when_the_session_is_gone() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut l = TalkLatch::default();
        assert_eq!(l.release_retry(t), None, "at rest");
        l.sent(true, GateSend::Accepted, t);
        assert_eq!(l.release_retry(t), None, "held");
        // Wedged session: passes run exactly when asked for, for one minute.
        let mut now = t;
        let mut passes = 0;
        while now < t + Duration::from_secs(60) {
            assert_eq!(l.update(false), Some(false), "every pass still sends it");
            l.sent(false, GateSend::Full, now);
            let d = l.release_retry(now).expect("never gives up while full");
            assert_eq!(d, if now < t + ms(1_000) { ms(10) } else { ms(250) });
            now += d;
            passes += 1;
        }
        assert_eq!(passes, 100 + 59 * 4);
        // Room again: sent, nothing pending.
        l.sent(false, GateSend::Accepted, now);
        assert!(!l.is_on());
        assert_eq!(l.release_retry(now), None);
        // The next refused release starts quickly again, also after a press in between.
        l.sent(true, GateSend::Accepted, now);
        l.sent(false, GateSend::Full, now);
        assert_eq!(l.release_retry(now + ms(1_000)), Some(ms(250)));
        assert_eq!(
            l.update(true),
            None,
            "pressed again before the release got through"
        );
        assert_eq!(l.release_retry(now), None);
        now += ms(5_000);
        assert_eq!(l.update(false), Some(false));
        l.sent(false, GateSend::Full, now);
        assert_eq!(l.release_retry(now), Some(ms(10)));
        // Session gone: no retry, nothing left to send.
        l.sent(false, GateSend::Closed, now);
        assert!(!l.is_on());
        assert_eq!(l.release_retry(now), None);
        assert_eq!(l.update(false), None);
        // A press on a gone session is refused, not retried.
        assert_eq!(l.update(true), Some(true));
        l.sent(true, GateSend::Closed, now);
        assert_eq!(l.update(true), None);
        assert!(!l.is_on());
        assert_eq!(l.release_retry(now), None);
    }

    fn facts(gate_open: bool, muted: bool, deafened: bool, ind: MediaIndicator) -> TalkFacts {
        TalkFacts {
            gate_open,
            user_muted: muted,
            user_deafened: deafened,
            peer_deafened: false,
            indicator: ind,
            ptt_mode: false,
        }
    }

    #[test]
    fn talk_view_says_on_only_when_really_on() {
        use MediaIndicator::{Applied, Applying, Unconfirmed};
        let t = Instant::now();
        let idle = TalkLatch::default();
        assert_eq!(
            talk_view(&facts(false, false, false, Applied), &idle, t).line,
            Some(TalkLine::Off(TALK_OFF_HINT))
        );
        assert_eq!(
            talk_view(&facts(true, false, false, Applied), &idle, t).line,
            Some(TalkLine::On(TALK_ON))
        );
        assert_eq!(
            talk_view(&facts(true, false, false, Applying), &idle, t).line,
            Some(TalkLine::Applying(MIC_STATE_APPLYING))
        );
        assert_eq!(
            talk_view(&facts(true, false, false, Unconfirmed), &idle, t).line,
            Some(TalkLine::Unconfirmed(MUTE_UNCONFIRMED))
        );
        // Review LOW-5: muted or sound off: no "on" and no "hold the button" line, only the
        // note that says why (gate open or closed).
        for gate in [false, true] {
            let v = talk_view(&facts(gate, true, false, Applied), &idle, t);
            assert_eq!((v.line, v.note), (None, Some(TALK_MUTED_NOTE)), "{gate}");
            let v = talk_view(&facts(gate, false, true, Applied), &idle, t);
            assert_eq!((v.line, v.note), (None, Some(TALK_DEAFENED_NOTE)), "{gate}");
            assert_eq!(v.ptt_note, None);
            // Review LOW-2: the friend's sound is off: sending is cut, so never "on".
            let mut f = facts(gate, false, false, Applied);
            f.peer_deafened = true;
            let v = talk_view(&f, &idle, t);
            assert_eq!((v.line, v.note), (None, None), "{gate}");
        }
        // The fail-safe warnings still show while muted.
        assert_eq!(
            talk_view(&facts(true, true, false, Unconfirmed), &idle, t).line,
            Some(TalkLine::Unconfirmed(MUTE_UNCONFIRMED))
        );
        let mut f = facts(false, false, false, Applied);
        f.ptt_mode = true;
        assert_eq!(talk_view(&f, &idle, t).ptt_note, Some(TALK_PTT_KEY_NOTE));
        // Still held but the engine closed the gate (30 s cap): say so after a grace.
        let mut held = TalkLatch::default();
        held.sent(true, GateSend::Accepted, t);
        assert_eq!(
            talk_view(&facts(false, false, false, Applied), &held, t).line,
            Some(TalkLine::Off(TALK_OFF_HINT)),
            "not yet applied right after the press"
        );
        assert_eq!(
            talk_view(
                &facts(false, false, false, Applied),
                &held,
                t + TIME_UP_GRACE
            )
            .line,
            Some(TalkLine::TimeUp(TALK_TIME_UP))
        );
        // The text names the engine's cap.
        assert_eq!(
            sv_engine::session::PROVISIONAL_TALK_MAX,
            Duration::from_secs(30)
        );
        assert!(TALK_TIME_UP.tr.contains("30") && TALK_TIME_UP.en.contains("30"));
    }
}
