//! Davet ve Auth (spike): HMAC-SHA256(davet_sirri, ...) + TLS exporter kanal baglama.
//! ARCHITECTURE §4 tarifi. N7 kurali: ilk basarili Auth daveti o katilimci
//! anahtarina baglar; ayni anahtardan ikinci Auth kabul; baska anahtar ret;
//! 5 hatali MAC daveti yakar.

use std::fmt;

use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

use crate::tlsconf::BoxErr;

pub const PROTO_VERSION: u8 = 1;
pub const PAIR_LABEL: &[u8] = b"EXPORTER-SefaVoice-pair-v1";
pub const MAX_FAILURES: u32 = 5;

#[derive(Clone)]
pub struct Invite {
    pub session_id: [u8; 16],
    secret: [u8; 16],
}

impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Invite{<redacted>}")
    }
}

impl Invite {
    pub fn generate() -> Result<Self, BoxErr> {
        let rng = SystemRandom::new();
        let mut session_id = [0u8; 16];
        let mut secret = [0u8; 16];
        rng.fill(&mut session_id).map_err(|_| "rng")?;
        rng.fill(&mut secret).map_err(|_| "rng")?;
        Ok(Self { session_id, secret })
    }

    pub fn from_parts(session_id: [u8; 16], secret: [u8; 16]) -> Self {
        Self { session_id, secret }
    }

    pub fn secret(&self) -> &[u8; 16] {
        &self.secret
    }
}

/// Sabit uzunluklu alanlar: surum ‖ "host" ‖ host_pk ‖ "joiner" ‖ joiner_pk ‖ oturum ‖ K.
fn auth_msg(
    host_pk: &[u8; 32],
    joiner_pk: &[u8; 32],
    session_id: &[u8; 16],
    k: &[u8; 32],
) -> Vec<u8> {
    let mut m = Vec::with_capacity(1 + 4 + 32 + 6 + 32 + 16 + 32);
    m.push(PROTO_VERSION);
    m.extend_from_slice(b"host");
    m.extend_from_slice(host_pk);
    m.extend_from_slice(b"joiner");
    m.extend_from_slice(joiner_pk);
    m.extend_from_slice(session_id);
    m.extend_from_slice(k);
    m
}

pub fn auth_tag(
    secret: &[u8; 16],
    host_pk: &[u8; 32],
    joiner_pk: &[u8; 32],
    session_id: &[u8; 16],
    k: &[u8; 32],
) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let tag = hmac::sign(&key, &auth_msg(host_pk, joiner_pk, session_id, k));
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthOutcome {
    AcceptedFirst,
    AcceptedSameKey,
    RejectedOtherKey,
    RejectedBadMac,
    RejectedBurned,
}

pub const CODE_ACCEPTED_FIRST: u8 = 0x00;
pub const CODE_ACCEPTED_SAME_KEY: u8 = 0x01;
pub const CODE_REJECTED_OTHER_KEY: u8 = 0x10;
pub const CODE_REJECTED_BAD_MAC: u8 = 0x11;
pub const CODE_REJECTED_BURNED: u8 = 0x12;

impl AuthOutcome {
    pub fn code(self) -> u8 {
        match self {
            AuthOutcome::AcceptedFirst => CODE_ACCEPTED_FIRST,
            AuthOutcome::AcceptedSameKey => CODE_ACCEPTED_SAME_KEY,
            AuthOutcome::RejectedOtherKey => CODE_REJECTED_OTHER_KEY,
            AuthOutcome::RejectedBadMac => CODE_REJECTED_BAD_MAC,
            AuthOutcome::RejectedBurned => CODE_REJECTED_BURNED,
        }
    }

    pub fn accepted(self) -> bool {
        matches!(
            self,
            AuthOutcome::AcceptedFirst | AuthOutcome::AcceptedSameKey
        )
    }
}

pub fn code_name(c: u8) -> &'static str {
    match c {
        CODE_ACCEPTED_FIRST => "accepted-first",
        CODE_ACCEPTED_SAME_KEY => "accepted-same-key",
        CODE_REJECTED_OTHER_KEY => "rejected-other-key",
        CODE_REJECTED_BAD_MAC => "rejected-bad-mac",
        CODE_REJECTED_BURNED => "rejected-burned",
        0xF0 => "local-error",
        0xF1 => "no-reply",
        _ => "unknown",
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct InviteStats {
    pub binds: u32,
    pub accepted_same_key: u32,
    pub rejected_other_key: u32,
    pub rejected_bad_mac: u32,
    pub rejected_burned: u32,
}

pub struct InviteState {
    invite: Invite,
    bound: Option<[u8; 32]>,
    failures: u32,
    burned: bool,
    pub stats: InviteStats,
}

impl InviteState {
    pub fn new(invite: Invite) -> Self {
        Self {
            invite,
            bound: None,
            failures: 0,
            burned: false,
            stats: InviteStats::default(),
        }
    }

    pub fn session_id(&self) -> [u8; 16] {
        self.invite.session_id
    }

    /// `joiner_pk` TLS oturumundan gelir; `k` bu baglantinin exporter cikisidir.
    pub fn on_auth(
        &mut self,
        host_pk: &[u8; 32],
        joiner_pk: &[u8; 32],
        k: &[u8; 32],
        tag: &[u8],
    ) -> AuthOutcome {
        if self.burned {
            self.stats.rejected_burned += 1;
            return AuthOutcome::RejectedBurned;
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.invite.secret);
        let msg = auth_msg(host_pk, joiner_pk, &self.invite.session_id, k);
        if hmac::verify(&key, &msg, tag).is_err() {
            self.failures += 1;
            if self.failures >= MAX_FAILURES {
                self.burned = true;
            }
            self.stats.rejected_bad_mac += 1;
            return AuthOutcome::RejectedBadMac;
        }
        match self.bound {
            None => {
                self.bound = Some(*joiner_pk);
                self.stats.binds += 1;
                AuthOutcome::AcceptedFirst
            }
            Some(b) if b == *joiner_pk => {
                self.stats.accepted_same_key += 1;
                AuthOutcome::AcceptedSameKey
            }
            Some(_) => {
                self.stats.rejected_other_key += 1;
                AuthOutcome::RejectedOtherKey
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: [u8; 32] = [1; 32];
    const J: [u8; 32] = [2; 32];
    const C: [u8; 32] = [3; 32];
    const K1: [u8; 32] = [9; 32];
    const K2: [u8; 32] = [8; 32];

    fn st() -> (Invite, InviteState) {
        let inv = Invite::from_parts([5; 16], [6; 16]);
        (inv.clone(), InviteState::new(inv))
    }

    #[test]
    fn first_binds_same_key_accepted_other_rejected() {
        let (inv, mut s) = st();
        let t = auth_tag(inv.secret(), &H, &J, &inv.session_id, &K1);
        assert_eq!(s.on_auth(&H, &J, &K1, &t), AuthOutcome::AcceptedFirst);
        let t2 = auth_tag(inv.secret(), &H, &J, &inv.session_id, &K2);
        assert_eq!(s.on_auth(&H, &J, &K2, &t2), AuthOutcome::AcceptedSameKey);
        let t3 = auth_tag(inv.secret(), &H, &C, &inv.session_id, &K2);
        assert_eq!(s.on_auth(&H, &C, &K2, &t3), AuthOutcome::RejectedOtherKey);
        assert_eq!(s.stats.binds, 1);
    }

    #[test]
    fn channel_binding_rejects_replay_on_other_connection() {
        let (inv, mut s) = st();
        let t = auth_tag(inv.secret(), &H, &J, &inv.session_id, &K1);
        assert_eq!(s.on_auth(&H, &J, &K2, &t), AuthOutcome::RejectedBadMac);
    }

    #[test]
    fn five_failures_burn() {
        let (inv, mut s) = st();
        for _ in 0..MAX_FAILURES {
            assert_eq!(
                s.on_auth(&H, &J, &K1, &[0u8; 32]),
                AuthOutcome::RejectedBadMac
            );
        }
        let t = auth_tag(inv.secret(), &H, &J, &inv.session_id, &K1);
        assert_eq!(s.on_auth(&H, &J, &K1, &t), AuthOutcome::RejectedBurned);
    }

    #[test]
    fn host_key_is_bound() {
        let (inv, mut s) = st();
        let t = auth_tag(inv.secret(), &C, &J, &inv.session_id, &K1);
        assert_eq!(s.on_auth(&H, &J, &K1, &t), AuthOutcome::RejectedBadMac);
    }
}
