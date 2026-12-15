//! Connection screen: session state → texts and enabled actions.

use sv_core::engine::SessionState;
use sv_engine::session::{DroppedCode, SessionEvent};

use super::i18n::{
    NEW_INVITE_GUIDE_PAIRED, NEW_INVITE_GUIDE_UNPAIRED, STATE_AUTHENTICATING, STATE_CONNECTED,
    STATE_CONNECTING, STATE_IDLE, STATE_LISTENING, STATE_NEW_INVITE, STATE_PROVISIONAL,
    STATE_RECONNECTING, STATE_RINGING_IN, STATE_RINGING_OUT, Text,
};

/// State line.
pub const fn state_text(s: SessionState) -> Text {
    match s {
        SessionState::Idle => STATE_IDLE,
        SessionState::Listening => STATE_LISTENING,
        SessionState::Connecting => STATE_CONNECTING,
        SessionState::Authenticating => STATE_AUTHENTICATING,
        SessionState::ConnectedProvisional => STATE_PROVISIONAL,
        SessionState::Connected => STATE_CONNECTED,
        SessionState::Reconnecting => STATE_RECONNECTING,
        SessionState::NewInviteRequired => STATE_NEW_INVITE,
        SessionState::Ringing { incoming: true } => STATE_RINGING_IN,
        SessionState::Ringing { incoming: false } => STATE_RINGING_OUT,
    }
}

/// T016-B: ask for the user's attention (window to front + attention request) only on
/// *entry* into an incoming ring (one shot per call).
pub fn incoming_ring_started(prev: SessionState, now: SessionState) -> bool {
    now == (SessionState::Ringing { incoming: true }) && prev != now
}

/// Review L5a: "Kabul et" is armed only after the incoming-call view has been on screen this
/// long, so a click aimed at another control (or one already in progress when the view
/// appeared) cannot accept the call. Keyboard activation is never accepted (pointer click
/// only; see `ui::incoming_call`). "Reddet" is never delayed.
pub const ACCEPT_ARM_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

/// Review L5a: can a pointer click on "Kabul et" accept now (`shown_at`: when the incoming
/// view first appeared; `None` = not shown yet).
pub fn accept_armed(shown_at: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    shown_at.is_some_and(|t| now.saturating_duration_since(t) >= ACCEPT_ARM_DELAY)
}

/// Which actions the connection screen offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct ConnActions {
    /// "Oda oluştur" / join with an invite.
    pub create_or_join: bool,
    /// Call the paired sibling without an invite.
    pub call_paired: bool,
    /// Close the open room.
    pub cancel_invite: bool,
    /// Hang up / leave / cancel connecting.
    pub hang_up: bool,
    /// Retry now while reconnecting.
    pub reconnect_now: bool,
    /// T016-B: "Kabul et" / "Reddet" (incoming ring only).
    pub answer: bool,
    /// Forget peer / renew identity (destructive; confirmed separately).
    pub trust_changes: bool,
    /// Guidance text (`NewInviteRequired`).
    pub guide: Option<Text>,
}

/// Actions for a state. `has_session`: the session was started (before the first network
/// action it is not; calling is still offered and starts it).
pub const fn actions(state: SessionState, paired: bool, has_session: bool) -> ConnActions {
    let idle = matches!(state, SessionState::Idle | SessionState::NewInviteRequired);
    ConnActions {
        create_or_join: idle,
        call_paired: idle && (paired || !has_session),
        cancel_invite: matches!(state, SessionState::Listening),
        // T006 behaviour kept: "İptal" while connecting is a hang-up. T016-B: the caller's
        // "Vazgeç" while ringing is a hang-up too; the callee answers with accept/reject.
        hang_up: matches!(
            state,
            SessionState::Connecting
                | SessionState::Connected
                | SessionState::ConnectedProvisional
                | SessionState::Reconnecting
                | SessionState::Authenticating
                | SessionState::Ringing { incoming: false }
        ),
        reconnect_now: matches!(state, SessionState::Reconnecting),
        answer: matches!(state, SessionState::Ringing { incoming: true }),
        trust_changes: idle && has_session,
        guide: if matches!(state, SessionState::NewInviteRequired) {
            Some(if paired {
                NEW_INVITE_GUIDE_PAIRED
            } else {
                NEW_INVITE_GUIDE_UNPAIRED
            })
        } else {
            None
        },
    }
}

/// Switch to the call page? Only on *entry* into `ConnectedProvisional` (one shot), so the
/// SAS words are on screen; afterwards the user may navigate freely (T012 LOW-5).
pub fn focus_call_page(prev: SessionState, now: SessionState) -> bool {
    now == SessionState::ConnectedProvisional && prev != SessionState::ConnectedProvisional
}

/// An invite / response code the engine dropped on a full event queue
/// (`SessionHandle::take_dropped_code`, T012 MEDIUM-3) becomes the event it came from — but
/// only while the state still fits (invite: room open; response: connecting; T016-C address
/// code: idle, where the paired-call section shows it). Otherwise it is
/// stale and dropped here (its `SecretString` is zeroized on drop).
pub fn recovered_code_event(code: DroppedCode, state: SessionState) -> Option<SessionEvent> {
    match (code, state) {
        (DroppedCode::Invite(c), SessionState::Listening) => Some(SessionEvent::InviteReady(c)),
        (DroppedCode::Response(c), SessionState::Connecting) => {
            Some(SessionEvent::ResponseReady(c))
        }
        (DroppedCode::Address(c), SessionState::Idle | SessionState::NewInviteRequired) => {
            Some(SessionEvent::AddressCodeReady(c))
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::vm::i18n::{
        ADDRESS_CODE_HAS_ADDRESS, ADDRESS_CODE_HINT, CALLER_RINGING, INCOMING_CALL,
        INVITE_HAS_ADDRESS, STANDBY_ON,
    };
    use sv_core::redact::SecretString;

    const ALL: [SessionState; 10] = [
        SessionState::Idle,
        SessionState::Listening,
        SessionState::Connecting,
        SessionState::Authenticating,
        SessionState::ConnectedProvisional,
        SessionState::Connected,
        SessionState::Reconnecting,
        SessionState::NewInviteRequired,
        SessionState::Ringing { incoming: true },
        SessionState::Ringing { incoming: false },
    ];

    #[test]
    fn actions_follow_the_state() {
        for s in ALL {
            let a = actions(s, true, true);
            let idle = matches!(s, SessionState::Idle | SessionState::NewInviteRequired);
            assert_eq!(a.create_or_join, idle, "{s:?}");
            assert_eq!(a.trust_changes, idle, "{s:?}");
            assert!(!(a.hang_up && a.create_or_join), "{s:?}");
            assert_eq!(a.reconnect_now, s == SessionState::Reconnecting);
            assert_eq!(a.guide.is_some(), s == SessionState::NewInviteRequired);
            assert!(!state_text(s).tr.is_empty() && !state_text(s).en.is_empty());
            assert!(!(a.answer && (a.hang_up || a.create_or_join)), "{s:?}");
        }
        // T016-B: the callee answers (accept/reject), the caller can give up; neither can
        // start a room or another call meanwhile.
        let callee = actions(SessionState::Ringing { incoming: true }, true, true);
        assert!(callee.answer && !callee.hang_up && !callee.call_paired);
        let caller = actions(SessionState::Ringing { incoming: false }, true, true);
        assert!(caller.hang_up && !caller.answer && !caller.call_paired);
        // Destructive changes never during a call.
        assert!(!actions(SessionState::Connected, true, true).trust_changes);
        assert!(!actions(SessionState::ConnectedProvisional, true, true).trust_changes);
        // Unpaired: no paired call once the session knows there is no peer.
        assert!(!actions(SessionState::Idle, false, true).call_paired);
        assert!(actions(SessionState::Idle, false, false).call_paired);
        assert_eq!(
            actions(SessionState::NewInviteRequired, false, true).guide,
            Some(NEW_INVITE_GUIDE_UNPAIRED)
        );
        assert_eq!(
            actions(SessionState::NewInviteRequired, true, true).guide,
            Some(NEW_INVITE_GUIDE_PAIRED)
        );
    }

    /// T012 LOW-5: one shot on entry into the provisional (SAS) state only.
    #[test]
    fn call_page_is_focused_once_on_entering_sas() {
        for prev in ALL {
            for now in ALL {
                assert_eq!(
                    focus_call_page(prev, now),
                    now == SessionState::ConnectedProvisional
                        && prev != SessionState::ConnectedProvisional,
                    "{prev:?} -> {now:?}"
                );
            }
        }
        // Staying provisional (the user navigated away): not pulled back.
        assert!(!focus_call_page(
            SessionState::ConnectedProvisional,
            SessionState::ConnectedProvisional
        ));
        assert!(focus_call_page(
            SessionState::Listening,
            SessionState::ConnectedProvisional
        ));
        assert!(focus_call_page(
            SessionState::Authenticating,
            SessionState::ConnectedProvisional
        ));
    }

    /// T012 MEDIUM-3: a recovered code is shown only while its state still fits.
    #[test]
    fn recovered_codes_only_in_the_matching_state() {
        let inv = || DroppedCode::Invite(SecretString::new("SV1x".into()));
        let resp = || DroppedCode::Response(SecretString::new("SVR1x".into()));
        for s in ALL {
            let e = recovered_code_event(inv(), s);
            assert_eq!(e.is_some(), s == SessionState::Listening, "{s:?}");
            if let Some(e) = e {
                let SessionEvent::InviteReady(c) = e else {
                    panic!("invite expected");
                };
                assert_eq!(c.expose(), "SV1x");
            }
            let e = recovered_code_event(resp(), s);
            assert_eq!(e.is_some(), s == SessionState::Connecting, "{s:?}");
            if let Some(e) = e {
                let SessionEvent::ResponseReady(c) = e else {
                    panic!("response expected");
                };
                assert_eq!(c.expose(), "SVR1x");
            }
            let addr = DroppedCode::Address(SecretString::new("SVA1x".into()));
            let e = recovered_code_event(addr, s);
            assert_eq!(
                e.is_some(),
                matches!(s, SessionState::Idle | SessionState::NewInviteRequired),
                "{s:?}"
            );
            if let Some(e) = e {
                let SessionEvent::AddressCodeReady(c) = e else {
                    panic!("address code expected");
                };
                assert_eq!(c.expose(), "SVA1x");
            }
        }
    }

    /// T016-B: attention only on entry into an incoming ring, never for the caller.
    #[test]
    fn attention_only_on_entering_an_incoming_ring() {
        let ring_in = SessionState::Ringing { incoming: true };
        for prev in ALL {
            for now in ALL {
                assert_eq!(
                    incoming_ring_started(prev, now),
                    now == ring_in && prev != ring_in,
                    "{prev:?} -> {now:?}"
                );
            }
        }
        assert!(INCOMING_CALL.tr.contains("kabul etmeden ses başlamaz"));
        assert!(
            INCOMING_CALL
                .en
                .contains("No audio starts until you accept")
        );
        assert!(!INCOMING_CALL.tr.contains("Windows"));
        assert!(!CALLER_RINGING.tr.contains("Windows"));
    }

    #[test]
    fn invite_warning_mentions_the_ip_address() {
        assert!(INVITE_HAS_ADDRESS.tr.contains("IP"));
        assert!(INVITE_HAS_ADDRESS.en.contains("IP"));
    }

    /// T016-C: the address-code texts say what the code holds and that the key still decides.
    #[test]
    fn address_code_texts() {
        assert_eq!(
            ADDRESS_CODE_HINT.tr,
            "Eşleştiğiniz kişiye ulaşılamıyorsa (ör. modemin dış adresi değiştiyse) bir taraf \
             adres kodu oluşturup diğerine gönderir. Kod yalnız adres içerir; kimliği yine \
             kayıtlı anahtar doğrular."
        );
        assert!(ADDRESS_CODE_HAS_ADDRESS.tr.contains("IP"));
        assert!(ADDRESS_CODE_HAS_ADDRESS.en.contains("IP"));
        assert!(!ADDRESS_CODE_HINT.tr.contains("Windows"));
    }

    /// Review L5a/L5c.
    #[test]
    fn accept_is_armed_only_after_the_view_was_visible_and_standby_text_is_honest() {
        let t = std::time::Instant::now();
        assert!(!accept_armed(None, t));
        assert!(!accept_armed(Some(t), t));
        assert!(!accept_armed(
            Some(t),
            t + ACCEPT_ARM_DELAY - std::time::Duration::from_millis(1)
        ));
        assert!(accept_armed(Some(t), t + ACCEPT_ARM_DELAY));
        assert!(ACCEPT_ARM_DELAY <= std::time::Duration::from_secs(1));
        assert!(STANDBY_ON.tr.contains("güncel sürüm"));
        assert!(STANDBY_ON.en.contains("current version"));
        assert!(!STANDBY_ON.tr.contains("Windows"));
    }
}
