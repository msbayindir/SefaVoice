//! Destructive actions need an explicit second step (T012 acceptance: "all destructive
//! actions ask for confirmation"). The first click only opens the question; the command is
//! returned by [`ConfirmFlow::confirm`] for exactly the action that was asked about.

use sv_core::engine::SessionCommand;
use sv_engine::session::text;

use super::i18n::{
    FORGET_BODY, FORGET_CONFIRM, FORGET_TITLE, Lang, RENEW_BODY, RENEW_CONFIRM, RENEW_TITLE,
    RENEWED_FINGERPRINT, RENEWED_NOTE, Text,
};

/// A destructive action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destructive {
    /// Delete the pinned peer (and its stored addresses).
    ForgetPeer,
    /// New own identity: every pairing is deleted, the sibling must pair again.
    RenewIdentity,
}

impl Destructive {
    /// Question title.
    pub const fn title(self) -> Text {
        match self {
            Self::ForgetPeer => FORGET_TITLE,
            Self::RenewIdentity => RENEW_TITLE,
        }
    }

    /// Explanation (plain words).
    pub const fn body(self) -> Text {
        match self {
            Self::ForgetPeer => FORGET_BODY,
            Self::RenewIdentity => RENEW_BODY,
        }
    }

    /// Label of the confirming button (says what happens).
    pub const fn confirm_label(self) -> Text {
        match self {
            Self::ForgetPeer => FORGET_CONFIRM,
            Self::RenewIdentity => RENEW_CONFIRM,
        }
    }

    /// Session command executed after confirmation.
    pub const fn command(self) -> SessionCommand {
        match self {
            Self::ForgetPeer => SessionCommand::ForgetPeer,
            Self::RenewIdentity => SessionCommand::RenewIdentity,
        }
    }
}

/// Pending question (at most one).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmFlow {
    pending: Option<Destructive>,
}

impl ConfirmFlow {
    /// First click: opens the question (replaces another open question).
    pub fn request(&mut self, a: Destructive) {
        self.pending = Some(a);
    }

    /// The open question.
    pub const fn pending(&self) -> Option<Destructive> {
        self.pending
    }

    /// "Yes" on the question for `a`: returns the command once. A "yes" for an action that is
    /// not the open question does nothing.
    pub fn confirm(&mut self, a: Destructive) -> Option<SessionCommand> {
        if self.pending == Some(a) {
            self.pending = None;
            Some(a.command())
        } else {
            None
        }
    }

    /// "No" / closing the question.
    pub fn cancel(&mut self) {
        self.pending = None;
    }
}

/// The engine reported that the identity was renewed in this run (its notice, or the error it
/// gives for any network action afterwards). Compared with the engine's own constants.
pub fn renews_identity(engine_text: &str) -> bool {
    engine_text == text::IDENTITY_RENEWED || engine_text == text::RESTART_REQUIRED
}

/// What the trust page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustView {
    /// "Bu bilgisayar" fingerprint text.
    pub mine: String,
    /// "Eşi unut" / "Kimliğimi yenile" may be clicked.
    pub actions_enabled: bool,
    /// Extra note (after a renewal).
    pub note: Option<Text>,
}

/// Trust page decisions. `mine`: the running session's own fingerprint (`None`: no session
/// yet); `renewed`: [`renews_identity`] was seen in this run; `trust_changes`: the connection
/// state allows destructive trust changes. After a renewal (T012 LOW-2) the running session
/// still uses the old key until restart, so the old fingerprint is not shown as current.
pub fn trust_view(mine: Option<&str>, renewed: bool, trust_changes: bool, lang: Lang) -> TrustView {
    if renewed {
        return TrustView {
            mine: RENEWED_FINGERPRINT.get(lang).to_owned(),
            actions_enabled: false,
            note: Some(RENEWED_NOTE),
        };
    }
    TrustView {
        mine: mine.unwrap_or(crate::vm::format::DASH).to_owned(),
        actions_enabled: trust_changes,
        note: None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// T012 LOW-2: after a confirmed renewal the old fingerprint is not shown as current and
    /// trust actions stay off until restart.
    #[test]
    fn renewed_identity_hides_old_fingerprint_until_restart() {
        let v = trust_view(Some("AB12 CD34"), false, true, Lang::Tr);
        assert_eq!(v.mine, "AB12 CD34");
        assert!(v.actions_enabled);
        assert_eq!(v.note, None);
        assert!(!trust_view(Some("AB12 CD34"), false, false, Lang::Tr).actions_enabled);
        assert_eq!(
            trust_view(None, false, true, Lang::Tr).mine,
            crate::vm::format::DASH
        );
        let v = trust_view(Some("AB12 CD34"), true, true, Lang::Tr);
        assert_eq!(v.mine, RENEWED_FINGERPRINT.tr);
        assert_eq!(
            trust_view(Some("AB12 CD34"), true, true, Lang::En).mine,
            RENEWED_FINGERPRINT.en
        );
        assert!(!v.mine.contains("AB12"));
        assert!(!v.actions_enabled, "trust actions off until restart");
        assert_eq!(v.note, Some(RENEWED_NOTE));
        // Only the engine's renewal texts count.
        assert!(renews_identity(text::IDENTITY_RENEWED));
        assert!(renews_identity(text::RESTART_REQUIRED));
        assert!(!renews_identity(text::PEER_FORGOTTEN));
        assert!(!renews_identity(text::STORE_FAILED));
    }

    #[test]
    fn nothing_happens_without_the_second_step() {
        let mut f = ConfirmFlow::default();
        assert!(
            f.confirm(Destructive::ForgetPeer).is_none(),
            "no question open"
        );
        f.request(Destructive::ForgetPeer);
        assert_eq!(f.pending(), Some(Destructive::ForgetPeer));
        assert!(
            f.confirm(Destructive::RenewIdentity).is_none(),
            "other action"
        );
        assert!(matches!(
            f.confirm(Destructive::ForgetPeer),
            Some(SessionCommand::ForgetPeer)
        ));
        assert!(f.confirm(Destructive::ForgetPeer).is_none(), "only once");
        f.request(Destructive::RenewIdentity);
        f.cancel();
        assert!(f.confirm(Destructive::RenewIdentity).is_none(), "cancelled");
        f.request(Destructive::RenewIdentity);
        assert!(matches!(
            f.confirm(Destructive::RenewIdentity),
            Some(SessionCommand::RenewIdentity)
        ));
    }

    #[test]
    fn texts_say_it_cannot_be_undone() {
        for a in [Destructive::ForgetPeer, Destructive::RenewIdentity] {
            assert!(a.body().tr.contains("geri alınamaz"));
            assert!(a.confirm_label().tr.starts_with("Evet"));
            assert!(a.body().en.contains("cannot be undone"));
            assert!(a.confirm_label().en.starts_with("Yes"));
        }
    }
}
