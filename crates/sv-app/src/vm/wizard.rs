//! Main screen and pairing wizard (T017): which one job the call page shows.
//!
//! - **One job per state** ([`screen`]): an incoming call, a ringing call, a call, the four
//!   words, a connection attempt, the paired idle screen, or the pairing wizard.
//! - **Wizard** ([`Wizard`]): the user picks a role ("I will invite" / "I got an invite"),
//!   answers one question ("same home or apart?") and — only for "apart" while the outside
//!   address may not be looked up yet — a consent question. Then three steps, numbered
//!   1/3 · 2/3 · 3/3, follow the engine's state ([`step_view`]): the inviting side creates and
//!   copies the code (1), waits / pastes a reply code (2), compares the four words (3); the
//!   invited side pastes the code (1), sends a reply code if one appears (2), compares the
//!   words (3).
//! - The consent is never given here: answering "yes" only makes the app call the same
//!   function as ticking the Settings checkbox (an explicit user action; default off).
//! - Pairing is known only once the session runs ([`pairing`]); before that, a computer that
//!   never made a network action cannot be paired, anything else is "unknown".
//!
//! Nothing here logs; no text or value here contains a code, key or address.

use sv_core::engine::SessionState;

/// Which side of the pairing this computer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// "Davet edeceğim": creates the invite code.
    Invite,
    /// "Bana davet geldi": uses the invite code.
    Join,
}

/// Answer to "same home or apart?".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    SameHome,
    Apart,
}

/// Where the user is in the wizard (UI state only; the engine state decides the step).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    /// Not in the wizard (paired idle screen, or the not-paired choice screen).
    #[default]
    Closed,
    /// Choosing a role (the not-paired screen, or "pair again" from the paired screen).
    ChooseRole,
    /// The "same home or apart?" question.
    Place(Role),
    /// The outside-address consent question ("apart" without consent).
    Consent(Role),
    /// The numbered steps.
    Steps(Role),
}

/// The wizard's own state (transitions are pure and tested).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Wizard {
    stage: Stage,
}

impl Wizard {
    /// Current stage.
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// "Yeniden eşleş" (paired screen): back to the role choice.
    pub const fn open(&mut self) {
        self.stage = Stage::ChooseRole;
    }

    /// A role was picked: the "same home or apart?" question.
    pub const fn choose(&mut self, role: Role) {
        self.stage = Stage::Place(role);
    }

    /// The question was answered. `consent_given`: the outside address may already be looked
    /// up (the user consented before). "Apart" without consent asks for it; everything else
    /// goes to the steps.
    pub const fn place(&mut self, place: Place, consent_given: bool) {
        let role = match self.stage {
            Stage::Place(r) => r,
            _ => return,
        };
        self.stage = match place {
            Place::Apart if !consent_given => Stage::Consent(role),
            Place::SameHome | Place::Apart => Stage::Steps(role),
        };
    }

    /// The consent question was answered; the app applied a "yes" first. `enabled`: the
    /// address lookup is on now. A "yes" that could not be applied (e.g. the server in
    /// Settings → Advanced is not valid) keeps the question on screen (T017 follow-up LOW-1).
    pub const fn consent_answered(&mut self, yes: bool, enabled: bool) {
        if yes && !enabled {
            return;
        }
        if let Stage::Consent(r) = self.stage {
            self.stage = Stage::Steps(r);
        }
    }

    /// "Geri": one stage back (steps → question → role choice).
    pub const fn back(&mut self) {
        self.stage = match self.stage {
            Stage::Closed | Stage::ChooseRole => Stage::Closed,
            Stage::Place(_) => Stage::ChooseRole,
            Stage::Consent(r) | Stage::Steps(r) => Stage::Place(r),
        };
    }

    /// Leave the wizard (cancelled, or the pairing is done).
    pub const fn close(&mut self) {
        self.stage = Stage::Closed;
    }

    /// The pairing finished or failed for good: close when the session reaches a confirmed
    /// call (pairing saved). Returns whether it closed.
    pub const fn on_state(&mut self, state: SessionState) -> bool {
        if matches!(state, SessionState::Connected) && !matches!(self.stage, Stage::Closed) {
            self.stage = Stage::Closed;
            return true;
        }
        false
    }
}

/// Whether a pairing is saved, as far as the window can know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pairing {
    Yes,
    No,
    /// No session yet (the window does not read the secret store itself).
    Unknown,
}

/// `has_session`: the session runs (its `paired` is real). `network_used`: the first-use note
/// was accepted on this computer before (no network action ever → no pairing possible).
pub const fn pairing(has_session: bool, paired: bool, network_used: bool) -> Pairing {
    if has_session {
        if paired { Pairing::Yes } else { Pairing::No }
    } else if network_used {
        Pairing::Unknown
    } else {
        Pairing::No
    }
}

/// One numbered wizard step, as the engine state allows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepView {
    /// 1/3 inviting: "Davet kodu oluştur".
    InviteCreate,
    /// 1/3 inviting: the code is being made.
    InvitePreparing,
    /// 1/3 inviting: copy the code.
    InviteCopy,
    /// 2/3 inviting: wait; paste a reply code if one comes.
    InviteWaitReply,
    /// 2/3 inviting: the friend used the code, connecting.
    InviteConnecting,
    /// 1/3 invited: paste the invite code.
    JoinPaste,
    /// 2/3 invited: connecting, no reply code (yet).
    JoinWait,
    /// 2/3 invited: send the reply code back.
    JoinSendReply,
    /// 3/3: compare the four words.
    Words,
}

impl StepView {
    /// Step number (1 to 3).
    pub const fn number(self) -> u8 {
        match self {
            Self::InviteCreate | Self::InvitePreparing | Self::InviteCopy | Self::JoinPaste => 1,
            Self::InviteWaitReply
            | Self::InviteConnecting
            | Self::JoinWait
            | Self::JoinSendReply => 2,
            Self::Words => 3,
        }
    }
}

/// Number of wizard steps (the progress shows 1/3 · 2/3 · 3/3).
pub const STEPS: u8 = 3;

/// The codes this side holds (only their presence; never the codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Codes {
    /// The invite code is ready (inviting side).
    pub invite_ready: bool,
    /// It was copied.
    pub invite_copied: bool,
    /// A reply code is ready (invited side).
    pub reply_ready: bool,
}

/// The step for a role in an engine state. States outside the pairing (a call, ringing) are
/// handled by [`screen`] first and map to the connecting step here.
pub const fn step_view(role: Role, state: SessionState, c: Codes) -> StepView {
    let idle = matches!(state, SessionState::Idle | SessionState::NewInviteRequired);
    if matches!(state, SessionState::ConnectedProvisional) {
        return StepView::Words;
    }
    match role {
        Role::Invite => {
            if idle {
                StepView::InviteCreate
            } else if matches!(state, SessionState::Listening) {
                if !c.invite_ready {
                    StepView::InvitePreparing
                } else if !c.invite_copied {
                    StepView::InviteCopy
                } else {
                    StepView::InviteWaitReply
                }
            } else {
                StepView::InviteConnecting
            }
        }
        Role::Join => {
            if idle {
                StepView::JoinPaste
            } else if c.reply_ready {
                StepView::JoinSendReply
            } else {
                StepView::JoinWait
            }
        }
    }
}

/// What the call page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// "Arkadaşınla eşleş" with the two choices (`repair`: a pairing exists or may exist, so
    /// the choice can be left with "Vazgeç" and warns that a new pairing replaces it).
    Choose { repair: bool },
    /// "Same home or apart?".
    Place(Role),
    /// Consent question.
    Consent(Role),
    /// A numbered step (`Words` included, with the progress).
    Step(Role, StepView),
    /// The four words outside the wizard (no progress shown).
    Words,
    /// Paired (or perhaps paired), idle: big "Ara".
    Idle,
    /// A paired call is being set up: one sentence + "Vazgeç".
    Connecting,
    /// The other side rings ("Çalıyor…" + "Vazgeç").
    Outgoing,
    /// Incoming call: who + accept / reject.
    Incoming,
    /// In a call (also while reconnecting).
    InCall,
}

/// Inputs of [`screen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenInput {
    pub state: SessionState,
    pub pairing: Pairing,
    pub stage: Stage,
    pub codes: Codes,
}

/// The one job of the call page.
pub const fn screen(i: &ScreenInput) -> Screen {
    let role = match (i.state, i.stage) {
        // An open room is always the inviting side's (also after a lost UI state).
        (SessionState::Listening, _) => Some(Role::Invite),
        (_, Stage::Steps(r)) => Some(r),
        _ => None,
    };
    match i.state {
        SessionState::Ringing { incoming: true } => Screen::Incoming,
        SessionState::Ringing { incoming: false } => Screen::Outgoing,
        SessionState::Connected | SessionState::Reconnecting => Screen::InCall,
        SessionState::ConnectedProvisional => match role {
            Some(r) => Screen::Step(r, StepView::Words),
            None => Screen::Words,
        },
        SessionState::Listening | SessionState::Connecting | SessionState::Authenticating => {
            match role {
                Some(r) => Screen::Step(r, step_view(r, i.state, i.codes)),
                None => Screen::Connecting,
            }
        }
        SessionState::Idle | SessionState::NewInviteRequired => match i.stage {
            Stage::Steps(r) => Screen::Step(r, step_view(r, i.state, i.codes)),
            Stage::Place(r) => Screen::Place(r),
            Stage::Consent(r) => Screen::Consent(r),
            Stage::ChooseRole => Screen::Choose {
                repair: !matches!(i.pairing, Pairing::No),
            },
            Stage::Closed => match i.pairing {
                Pairing::No => Screen::Choose { repair: false },
                Pairing::Yes | Pairing::Unknown => Screen::Idle,
            },
        },
    }
}

/// What a single code button does: use the code typed into the box, or (box empty) paste it
/// from the clipboard first. Replaces the separate "paste" and "use" buttons (T017, T016-C
/// addendum: "two paste buttons become one").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeSource {
    Field,
    Clipboard,
}

/// See [`CodeSource`].
pub fn code_source(field: &str) -> CodeSource {
    if field.trim().is_empty() {
        CodeSource::Clipboard
    } else {
        CodeSource::Field
    }
}

/// Call clock: when the current call started (`None` outside a confirmed call). Starts on
/// entry into `Connected`, keeps running while reconnecting, stops otherwise.
pub fn call_clock(
    since: Option<std::time::Instant>,
    state: SessionState,
    now: std::time::Instant,
) -> Option<std::time::Instant> {
    match state {
        SessionState::Connected => Some(since.unwrap_or(now)),
        SessionState::Reconnecting => since,
        _ => None,
    }
}

/// Call duration as "m:ss" (under an hour) or "h:mm:ss"; the same in both languages.
pub fn duration_text(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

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

    const STAGES: [Stage; 8] = [
        Stage::Closed,
        Stage::ChooseRole,
        Stage::Place(Role::Invite),
        Stage::Place(Role::Join),
        Stage::Consent(Role::Invite),
        Stage::Consent(Role::Join),
        Stage::Steps(Role::Invite),
        Stage::Steps(Role::Join),
    ];

    fn codes(invite_ready: bool, invite_copied: bool, reply_ready: bool) -> Codes {
        Codes {
            invite_ready,
            invite_copied,
            reply_ready,
        }
    }

    #[test]
    fn wizard_transitions() {
        let mut w = Wizard::default();
        assert_eq!(w.stage(), Stage::Closed);
        w.choose(Role::Invite);
        assert_eq!(w.stage(), Stage::Place(Role::Invite));
        // Same home: straight to the steps, consent or not.
        for consent in [false, true] {
            let mut x = w;
            x.place(Place::SameHome, consent);
            assert_eq!(x.stage(), Stage::Steps(Role::Invite));
        }
        // Apart: the consent question only while there is no consent.
        let mut x = w;
        x.place(Place::Apart, true);
        assert_eq!(x.stage(), Stage::Steps(Role::Invite));
        w.place(Place::Apart, false);
        assert_eq!(w.stage(), Stage::Consent(Role::Invite));
        // A "yes" that did not turn the lookup on stays on the question.
        w.consent_answered(true, false);
        assert_eq!(w.stage(), Stage::Consent(Role::Invite));
        let mut no = w;
        no.consent_answered(false, false);
        assert_eq!(no.stage(), Stage::Steps(Role::Invite));
        w.consent_answered(true, true);
        assert_eq!(w.stage(), Stage::Steps(Role::Invite));
        // Back: steps → question → role choice → closed.
        w.back();
        assert_eq!(w.stage(), Stage::Place(Role::Invite));
        w.back();
        assert_eq!(w.stage(), Stage::ChooseRole);
        w.back();
        assert_eq!(w.stage(), Stage::Closed);
        w.back();
        assert_eq!(w.stage(), Stage::Closed);
        // Consent → back → question (the role is kept).
        let mut j = Wizard::default();
        j.choose(Role::Join);
        j.place(Place::Apart, false);
        assert_eq!(j.stage(), Stage::Consent(Role::Join));
        j.back();
        assert_eq!(j.stage(), Stage::Place(Role::Join));
        // Answers outside their stage change nothing.
        let mut c = Wizard::default();
        c.place(Place::Apart, false);
        assert_eq!(c.stage(), Stage::Closed);
        c.consent_answered(true, true);
        assert_eq!(c.stage(), Stage::Closed);
        c.open();
        assert_eq!(c.stage(), Stage::ChooseRole);
        c.consent_answered(false, false);
        assert_eq!(c.stage(), Stage::ChooseRole);
        c.close();
        assert_eq!(c.stage(), Stage::Closed);
    }

    /// The wizard closes only when the pairing really ends in a confirmed call.
    #[test]
    fn wizard_closes_on_a_confirmed_call_only() {
        for s in ALL {
            for stage in STAGES {
                let mut w = Wizard { stage };
                let closed = w.on_state(s);
                let want = s == SessionState::Connected && stage != Stage::Closed;
                assert_eq!(closed, want, "{s:?} {stage:?}");
                if s == SessionState::Connected {
                    assert_eq!(w.stage(), Stage::Closed);
                } else {
                    assert_eq!(w.stage(), stage);
                }
            }
        }
    }

    #[test]
    fn pairing_is_known_only_with_a_session() {
        assert_eq!(pairing(true, true, true), Pairing::Yes);
        assert_eq!(pairing(true, true, false), Pairing::Yes);
        assert_eq!(pairing(true, false, true), Pairing::No);
        assert_eq!(pairing(true, false, false), Pairing::No);
        assert_eq!(pairing(false, true, true), Pairing::Unknown);
        assert_eq!(pairing(false, false, true), Pairing::Unknown);
        // Never a network action on this computer: no pairing can exist.
        assert_eq!(pairing(false, false, false), Pairing::No);
        assert_eq!(pairing(false, true, false), Pairing::No);
    }

    #[test]
    fn inviting_steps_follow_the_engine() {
        use SessionState as S;
        let r = Role::Invite;
        for s in [S::Idle, S::NewInviteRequired] {
            assert_eq!(
                step_view(r, s, codes(true, true, true)),
                StepView::InviteCreate
            );
        }
        assert_eq!(
            step_view(r, S::Listening, codes(false, false, false)),
            StepView::InvitePreparing
        );
        assert_eq!(
            step_view(r, S::Listening, codes(false, true, true)),
            StepView::InvitePreparing
        );
        assert_eq!(
            step_view(r, S::Listening, codes(true, false, false)),
            StepView::InviteCopy
        );
        assert_eq!(
            step_view(r, S::Listening, codes(true, true, false)),
            StepView::InviteWaitReply
        );
        for s in [S::Connecting, S::Authenticating] {
            assert_eq!(
                step_view(r, s, codes(true, true, false)),
                StepView::InviteConnecting
            );
        }
        assert_eq!(
            step_view(r, S::ConnectedProvisional, codes(false, false, false)),
            StepView::Words
        );
    }

    #[test]
    fn invited_steps_follow_the_engine() {
        use SessionState as S;
        let r = Role::Join;
        for s in [S::Idle, S::NewInviteRequired] {
            assert_eq!(
                step_view(r, s, codes(true, true, true)),
                StepView::JoinPaste
            );
        }
        for s in [S::Connecting, S::Authenticating] {
            assert_eq!(
                step_view(r, s, codes(true, true, false)),
                StepView::JoinWait
            );
            assert_eq!(
                step_view(r, s, codes(false, false, true)),
                StepView::JoinSendReply
            );
        }
        assert_eq!(
            step_view(r, S::ConnectedProvisional, codes(false, false, true)),
            StepView::Words
        );
    }

    #[test]
    fn step_numbers() {
        use StepView as V;
        for v in [
            V::InviteCreate,
            V::InvitePreparing,
            V::InviteCopy,
            V::JoinPaste,
        ] {
            assert_eq!(v.number(), 1, "{v:?}");
        }
        for v in [
            V::InviteWaitReply,
            V::InviteConnecting,
            V::JoinWait,
            V::JoinSendReply,
        ] {
            assert_eq!(v.number(), 2, "{v:?}");
        }
        assert_eq!(V::Words.number(), STEPS);
        // Every step of every state is within 1..=3.
        for s in ALL {
            for role in [Role::Invite, Role::Join] {
                for c in [codes(false, false, false), codes(true, true, true)] {
                    let n = step_view(role, s, c).number();
                    assert!((1..=STEPS).contains(&n));
                }
            }
        }
    }

    fn input(state: SessionState, pairing: Pairing, stage: Stage) -> ScreenInput {
        ScreenInput {
            state,
            pairing,
            stage,
            codes: Codes::default(),
        }
    }

    /// One job per state; calls and rings win over any wizard stage.
    #[test]
    fn screen_per_state() {
        use SessionState as S;
        for stage in STAGES {
            for p in [Pairing::Yes, Pairing::No, Pairing::Unknown] {
                let i = |s| screen(&input(s, p, stage));
                assert_eq!(i(S::Ringing { incoming: true }), Screen::Incoming);
                assert_eq!(i(S::Ringing { incoming: false }), Screen::Outgoing);
                assert_eq!(i(S::Connected), Screen::InCall);
                assert_eq!(i(S::Reconnecting), Screen::InCall);
                // An open room is always the inviting side's wizard.
                assert!(matches!(i(S::Listening), Screen::Step(Role::Invite, _)));
            }
        }
        // Idle, wizard closed: paired / unknown → "Ara"; not paired → the choice.
        for s in [S::Idle, S::NewInviteRequired] {
            assert_eq!(screen(&input(s, Pairing::Yes, Stage::Closed)), Screen::Idle);
            assert_eq!(
                screen(&input(s, Pairing::Unknown, Stage::Closed)),
                Screen::Idle
            );
            assert_eq!(
                screen(&input(s, Pairing::No, Stage::Closed)),
                Screen::Choose { repair: false }
            );
            assert_eq!(
                screen(&input(s, Pairing::Yes, Stage::ChooseRole)),
                Screen::Choose { repair: true }
            );
            assert_eq!(
                screen(&input(s, Pairing::Unknown, Stage::ChooseRole)),
                Screen::Choose { repair: true }
            );
            assert_eq!(
                screen(&input(s, Pairing::No, Stage::ChooseRole)),
                Screen::Choose { repair: false }
            );
            assert_eq!(
                screen(&input(s, Pairing::No, Stage::Place(Role::Join))),
                Screen::Place(Role::Join)
            );
            assert_eq!(
                screen(&input(s, Pairing::No, Stage::Consent(Role::Invite))),
                Screen::Consent(Role::Invite)
            );
            assert_eq!(
                screen(&input(s, Pairing::Yes, Stage::Steps(Role::Join))),
                Screen::Step(Role::Join, StepView::JoinPaste)
            );
        }
        // T017 follow-up LOW-7: a question stage (Place / Consent) is not a role; the engine
        // state still decides (the inviting side for an open room, otherwise no wizard step).
        for stage in [
            Stage::ChooseRole,
            Stage::Place(Role::Join),
            Stage::Place(Role::Invite),
            Stage::Consent(Role::Join),
            Stage::Consent(Role::Invite),
        ] {
            for p in [Pairing::Yes, Pairing::No, Pairing::Unknown] {
                let i = |s| screen(&input(s, p, stage));
                assert_eq!(
                    i(S::Listening),
                    Screen::Step(Role::Invite, StepView::InvitePreparing),
                    "{stage:?}"
                );
                assert_eq!(i(S::Connecting), Screen::Connecting, "{stage:?}");
                assert_eq!(i(S::Authenticating), Screen::Connecting, "{stage:?}");
                assert_eq!(i(S::ConnectedProvisional), Screen::Words, "{stage:?}");
            }
        }
        // Connecting: the wizard's step 2, or (no wizard) a paired call.
        for s in [S::Connecting, S::Authenticating] {
            assert_eq!(
                screen(&input(s, Pairing::Yes, Stage::Closed)),
                Screen::Connecting
            );
            assert_eq!(
                screen(&input(s, Pairing::No, Stage::Steps(Role::Join))),
                Screen::Step(Role::Join, StepView::JoinWait)
            );
            assert_eq!(
                screen(&input(s, Pairing::No, Stage::Steps(Role::Invite))),
                Screen::Step(Role::Invite, StepView::InviteConnecting)
            );
        }
        // The words: 3/3 inside the wizard, plain outside it.
        assert_eq!(
            screen(&input(
                S::ConnectedProvisional,
                Pairing::No,
                Stage::Steps(Role::Join)
            )),
            Screen::Step(Role::Join, StepView::Words)
        );
        assert_eq!(
            screen(&input(S::ConnectedProvisional, Pairing::No, Stage::Closed)),
            Screen::Words
        );
    }

    #[test]
    fn one_code_button() {
        assert_eq!(code_source(""), CodeSource::Clipboard);
        assert_eq!(code_source("  \n"), CodeSource::Clipboard);
        assert_eq!(code_source("SV1abc"), CodeSource::Field);
        assert_eq!(code_source(" x "), CodeSource::Field);
    }

    #[test]
    fn call_clock_and_duration() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(call_clock(None, SessionState::Connected, t0), Some(t0));
        assert_eq!(call_clock(Some(t0), SessionState::Connected, t1), Some(t0));
        assert_eq!(
            call_clock(Some(t0), SessionState::Reconnecting, t1),
            Some(t0)
        );
        assert_eq!(call_clock(None, SessionState::Reconnecting, t1), None);
        for s in ALL {
            if !matches!(s, SessionState::Connected | SessionState::Reconnecting) {
                assert_eq!(call_clock(Some(t0), s, t1), None, "{s:?}");
            }
        }
        assert_eq!(duration_text(0), "0:00");
        assert_eq!(duration_text(9), "0:09");
        assert_eq!(duration_text(65), "1:05");
        assert_eq!(duration_text(3599), "59:59");
        assert_eq!(duration_text(3600), "1:00:00");
        assert_eq!(duration_text(3600 + 61), "1:01:01");
    }
}
