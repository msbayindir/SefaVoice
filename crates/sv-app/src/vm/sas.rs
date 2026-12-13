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

use std::time::{Duration, Instant};

use sv_core::engine::SessionState;
use sv_engine::session::SasView;

/// The same generation must be visible this long before it can be confirmed.
pub const SAS_MIN_VIEW: Duration = Duration::from_millis(1_500);

/// Status line under the words.
pub const TEXT_READ_FIRST: &str =
    "Kelimeleri kardeşinizle sesli karşılaştırın; düğmeler birazdan açılır.";
/// Local confirmation sent.
pub const TEXT_SENT: &str = "Onayınız gönderildi; karşı tarafın onayı bekleniyor.";
/// The words changed between drawing and clicking.
pub const TEXT_CHANGED: &str =
    "Kelimeler değişti (yeni bağlantı). Lütfen yeni kelimeleri yeniden karşılaştırın.";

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
    pub status: Option<&'static str>,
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
            Some(TEXT_SENT)
        } else if self.changed {
            Some(TEXT_CHANGED)
        } else if !settled {
            Some(TEXT_READ_FIRST)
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
        assert_eq!(s.status, Some(TEXT_READ_FIRST));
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
        assert_eq!(s.status, Some(TEXT_CHANGED));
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
        assert_eq!(s.status, Some(TEXT_SENT));
        assert!(!g.decide(3, P, &view(true, 3, None), t1));
        // The engine's own record of the local decision also closes the buttons (restart of
        // the UI state, e.g. after the window was hidden).
        let mut fresh = SasGate::default();
        fresh.screen(P, &view(true, 3, Some(true)), t0);
        let s = fresh.screen(P, &view(true, 3, Some(true)), t1).unwrap();
        assert!(!s.can_decide);
        assert_eq!(s.status, Some(TEXT_SENT));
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
        assert_eq!(s.status, Some(TEXT_READ_FIRST));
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
}
