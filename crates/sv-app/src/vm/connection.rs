//! Connection screen: session state → texts and enabled actions.

use sv_core::engine::SessionState;

/// State line.
pub const fn state_text(s: SessionState) -> &'static str {
    match s {
        SessionState::Idle => "Boşta",
        SessionState::Listening => "Oda açık: davet bekleniyor",
        SessionState::Connecting => "Bağlanıyor…",
        SessionState::Authenticating => "Doğrulanıyor…",
        SessionState::ConnectedProvisional => "Bağlandı (eşleşme onayı bekleniyor)",
        SessionState::Connected => "Görüşmede",
        SessionState::Reconnecting => "Yeniden bağlanıyor…",
        SessionState::NewInviteRequired => "Yeni davet gerekli",
    }
}

/// Reconnect indicator (only while reconnecting).
pub const RECONNECTING: &str = "Bağlantı koptu; otomatik olarak yeniden bağlanılıyor. \
Ses birkaç saniye kesilebilir.";

/// Guidance after the reconnect window ran out.
pub const NEW_INVITE_GUIDE_PAIRED: &str = "Bağlantı yeniden kurulamadı. Önce \"Kardeşimi ara\" \
ile tekrar deneyin (ikiniz de basın). Olmazsa yeni bir davet oluşturup kardeşinize gönderin.";
/// Same, without a pairing.
pub const NEW_INVITE_GUIDE_UNPAIRED: &str =
    "Bağlantı kurulamadı. Yeni bir davet oluşturup kardeşinize gönderin.";

/// Warning shown next to every invite / response code.
pub const INVITE_HAS_ADDRESS: &str =
    "Davet kodu bu bilgisayarın ağ adresini (IP) içerir; yalnız kardeşinizle paylaşın.";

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
    /// Forget peer / renew identity (destructive; confirmed separately).
    pub trust_changes: bool,
    /// Guidance text (`NewInviteRequired`).
    pub guide: Option<&'static str>,
}

/// Actions for a state. `has_session`: the session was started (before the first network
/// action it is not; calling is still offered and starts it).
pub const fn actions(state: SessionState, paired: bool, has_session: bool) -> ConnActions {
    let idle = matches!(state, SessionState::Idle | SessionState::NewInviteRequired);
    ConnActions {
        create_or_join: idle,
        call_paired: idle && (paired || !has_session),
        cancel_invite: matches!(state, SessionState::Listening),
        // T006 behaviour kept: "İptal" while connecting is a hang-up.
        hang_up: matches!(
            state,
            SessionState::Connecting
                | SessionState::Connected
                | SessionState::ConnectedProvisional
                | SessionState::Reconnecting
                | SessionState::Authenticating
        ),
        reconnect_now: matches!(state, SessionState::Reconnecting),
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const ALL: [SessionState; 8] = [
        SessionState::Idle,
        SessionState::Listening,
        SessionState::Connecting,
        SessionState::Authenticating,
        SessionState::ConnectedProvisional,
        SessionState::Connected,
        SessionState::Reconnecting,
        SessionState::NewInviteRequired,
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
            assert!(!state_text(s).is_empty());
        }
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

    #[test]
    fn invite_warning_mentions_the_ip_address() {
        assert!(INVITE_HAS_ADDRESS.contains("IP"));
    }
}
