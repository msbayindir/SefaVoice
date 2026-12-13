//! Destructive actions need an explicit second step (T012 acceptance: "all destructive
//! actions ask for confirmation"). The first click only opens the question; the command is
//! returned by [`ConfirmFlow::confirm`] for exactly the action that was asked about.

use sv_core::engine::SessionCommand;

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
    pub const fn title(self) -> &'static str {
        match self {
            Self::ForgetPeer => "Eşleşme silinsin mi?",
            Self::RenewIdentity => "Kimliğiniz yenilensin mi?",
        }
    }

    /// Explanation (plain Turkish).
    pub const fn body(self) -> &'static str {
        match self {
            Self::ForgetPeer => {
                "Kayıtlı kardeşiniz ve bilinen adresi bu bilgisayardan silinir. Yeniden \
                 konuşmak için yeni bir davetle eşleşmeniz ve güvenlik kelimelerini yeniden \
                 karşılaştırmanız gerekir. Bu işlem geri alınamaz."
            }
            Self::RenewIdentity => {
                "Bu bilgisayarın SefaVoice kimliği yeniden oluşturulur ve eşleşme silinir. \
                 Kardeşiniz sizi yeniden eşleşene kadar arayamaz. Uygulamayı yeniden \
                 başlatmanız gerekir. Bu işlem geri alınamaz."
            }
        }
    }

    /// Label of the confirming button (says what happens).
    pub const fn confirm_label(self) -> &'static str {
        match self {
            Self::ForgetPeer => "Evet, eşleşmeyi sil",
            Self::RenewIdentity => "Evet, kimliğimi yenile",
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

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
            assert!(a.body().contains("geri alınamaz"));
            assert!(a.confirm_label().starts_with("Evet"));
        }
    }
}
