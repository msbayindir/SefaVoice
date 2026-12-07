//! Oturum durum makinesi geçiş testleri (T006): sahte bağlantı + sahte saat. Ağ yok,
//! ses aygıtı yok.
//!
//! Kapsam: tek yönlü davet akışı (host ve katılımcı), çift taraflı SAS onayı → sabitleme,
//! onaysız/ret ile kapanışta deponun değişmemesi, eşleşmiş arama, hata iletileri, çapraz
//! bacak seçimi, `EngineEvent` iskeleti (`YenidenBağlanıyor`), ulaşılabilirlik.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sv_core::engine::{EngineEvent, SessionCommand, SessionState};
use sv_core::error::TransportError;
use sv_core::net::CloseCode;
use sv_core::net::control::{AuthResultCode, ByeReason, Candidate, CandidateList, ControlMessage};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{DatagramChannels, PathStats, Transport, TransportEvent};
use sv_core::redact::{PeerAddr, PublicKey, SasWords, SecretBytes, SecretString};
use sv_core::signal::WakeSignal;
use sv_engine::session::{
    LinkKind, MediaParts, NetAction, PeerLink, Session, SessionConfig, SessionEvent, text,
};
use sv_net::error::NetError;
use sv_net::invite::HostInvite;
use sv_net::transport::unix_now;
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::{PinPolicy, SecretRecord, SecretStore, SecretsError};

// ---------------------------------------------------------------------------
// Sahte bağlantı
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LinkState {
    sent: Vec<ControlMessage>,
    events: VecDeque<TransportEvent>,
    closed: Option<CloseCode>,
    media: bool,
}

#[derive(Clone)]
struct Probe(Arc<Mutex<LinkState>>);

impl Probe {
    fn push(&self, ev: TransportEvent) {
        self.0.lock().unwrap().events.push_back(ev);
    }
    fn sent(&self) -> Vec<ControlMessage> {
        self.0.lock().unwrap().sent.clone()
    }
    fn sent_sas(&self) -> bool {
        self.sent()
            .iter()
            .any(|m| matches!(m, ControlMessage::SasConfirmed))
    }
    fn sent_bye(&self, want: ByeReason) -> bool {
        self.sent()
            .iter()
            .any(|m| matches!(m, ControlMessage::Bye { reason } if *reason == want))
    }
    fn closed(&self) -> Option<CloseCode> {
        self.0.lock().unwrap().closed
    }
    fn media(&self) -> bool {
        self.0.lock().unwrap().media
    }
}

struct FakeLink {
    kind: LinkKind,
    sas: Option<SasWords>,
    peer: PublicKey,
    local_init: bool,
    addr: Option<PeerAddr>,
    st: Probe,
}

impl FakeLink {
    fn invited(peer: PublicKey, local_init: bool, sas: [u16; 4]) -> (Self, Probe) {
        Self::new(LinkKind::Invited, peer, local_init, SasWords::new(sas))
    }
    fn pinned(peer: PublicKey, local_init: bool) -> (Self, Probe) {
        Self::new(LinkKind::Pinned, peer, local_init, None)
    }
    fn new(
        kind: LinkKind,
        peer: PublicKey,
        local_init: bool,
        sas: Option<SasWords>,
    ) -> (Self, Probe) {
        let st = Probe(Arc::new(Mutex::new(LinkState::default())));
        (
            Self {
                kind,
                sas,
                peer,
                local_init,
                addr: Some(PeerAddr::new(addr())),
                st: st.clone(),
            },
            st,
        )
    }
}

impl Transport for FakeLink {
    fn take_datagram_channels(&mut self) -> Option<DatagramChannels> {
        None
    }
    fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError> {
        let mut s = self.st.0.lock().unwrap();
        if let Some(c) = s.closed {
            return Err(TransportError::Closed(Some(c)));
        }
        s.sent.push(*message);
        Ok(())
    }
    fn poll_event(&mut self) -> Option<TransportEvent> {
        self.st.0.lock().unwrap().events.pop_front()
    }
    fn set_event_signal(&mut self, _signal: Arc<dyn WakeSignal>) {}
    fn peer_public_key(&self) -> Option<PublicKey> {
        Some(self.peer)
    }
    fn path_stats(&self) -> PathStats {
        PathStats::default()
    }
    fn close(&mut self, code: CloseCode) {
        let mut s = self.st.0.lock().unwrap();
        if s.closed.is_none() {
            s.closed = Some(code);
        }
    }
}

impl PeerLink for FakeLink {
    fn link_kind(&self) -> LinkKind {
        self.kind
    }
    fn sas_words(&self) -> Option<SasWords> {
        self.sas
    }
    fn locally_initiated(&self) -> bool {
        self.local_init
    }
    fn remote_addr(&self) -> Option<PeerAddr> {
        self.addr
    }
    fn enable_media(&mut self) -> Option<MediaParts> {
        self.st.0.lock().unwrap().media = true;
        None
    }
    fn send_report(&mut self, _seq: u16, _report: &ReceiverReport) {}
}

// ---------------------------------------------------------------------------
// Düzenek
// ---------------------------------------------------------------------------

fn addr() -> SocketAddr {
    "192.168.1.20:47000".parse().unwrap()
}

fn key(b: u8) -> PublicKey {
    PublicKey::from_bytes([b; 32])
}

/// Yerel anahtar 0x50: 0x10 küçük, 0x90 büyük eş.
const LOCAL: u8 = 0x50;
const SMALL_PEER: u8 = 0x10;
const BIG_PEER: u8 = 0x90;

fn store(pinned: Option<u8>) -> Arc<MemoryStore> {
    let s = MemoryStore::new();
    let mut r = SecretRecord::new(SecretBytes::new([7u8; 32]));
    if let Some(p) = pinned {
        r.pin_peer(key(p), 1, PinPolicy::OnlyIfEmpty).unwrap();
    }
    s.save(&r).unwrap();
    Arc::new(s)
}

fn blob(s: &MemoryStore) -> Vec<u8> {
    s.raw_blob().unwrap().to_vec()
}

fn pinned_in(s: &MemoryStore) -> Option<[u8; 32]> {
    s.load()
        .unwrap()
        .unwrap()
        .peer()
        .map(|p| *p.public_key.as_bytes())
}

fn cfg() -> SessionConfig {
    SessionConfig::default()
}

/// Testi süren yardımcı: sahte saat, eylem/olay günlüğü, geçiş denetimi.
struct Rig {
    s: Session<FakeLink>,
    now: Instant,
    actions: Vec<NetAction>,
    events: Vec<SessionEvent>,
    states: Vec<SessionState>,
}

impl Rig {
    fn new(store: Arc<MemoryStore>) -> Self {
        Self::with(store, cfg())
    }
    fn with(store: Arc<MemoryStore>, cfg: SessionConfig) -> Self {
        let s = Session::new(cfg, store, key(LOCAL), None).unwrap();
        Self {
            s,
            now: Instant::now(),
            actions: Vec::new(),
            events: Vec::new(),
            states: vec![SessionState::Idle],
        }
    }
    fn pump(&mut self) {
        while let Some(a) = self.s.next_action() {
            self.actions.push(a);
        }
        while let Some(e) = self.s.next_event() {
            if let SessionEvent::State(n) = e {
                let prev = *self.states.last().unwrap();
                assert!(
                    prev.can_transition_to(n),
                    "izin verilmeyen geçiş {prev:?} -> {n:?}"
                );
                self.states.push(n);
            }
            self.events.push(e);
        }
        assert_eq!(*self.states.last().unwrap(), self.s.state());
    }
    fn cmd(&mut self, c: SessionCommand) {
        self.s.command(c, self.now);
        self.pump();
    }
    fn advance(&mut self, d: Duration) {
        self.now += d;
        self.s.tick(self.now);
        self.pump();
    }
    fn tick(&mut self) {
        self.advance(Duration::from_millis(20));
    }
    fn incoming(&mut self, l: FakeLink) {
        self.s.incoming(l, self.now);
        self.pump();
    }
    fn take_actions(&mut self) -> Vec<NetAction> {
        std::mem::take(&mut self.actions)
    }
    fn take_events(&mut self) -> Vec<SessionEvent> {
        std::mem::take(&mut self.events)
    }
    fn errors(&self) -> Vec<&'static str> {
        self.events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::Error(m) | SessionEvent::Ended(m) | SessionEvent::Notice(m) => {
                    Some(*m)
                }
                _ => None,
            })
            .collect()
    }
    fn has_event(&self, f: impl Fn(&SessionEvent) -> bool) -> bool {
        self.events.iter().any(f)
    }
    fn last_dial_generation(&self) -> Option<u64> {
        self.actions.iter().rev().find_map(|a| match a {
            NetAction::DialInvite { generation, .. } | NetAction::DialPinned { generation, .. } => {
                Some(*generation)
            }
            _ => None,
        })
    }
    fn listening(&self) -> Option<bool> {
        self.actions.iter().rev().find_map(|a| match a {
            NetAction::SetListening(on) => Some(*on),
            _ => None,
        })
    }
}

fn is_pinned_action(a: &NetAction, want: Option<u8>) -> bool {
    match (a, want) {
        (NetAction::SetPinnedPeer(Some(k)), Some(b)) => k.as_bytes() == &[b; 32],
        (NetAction::SetPinnedPeer(None), None) => true,
        _ => false,
    }
}

fn invite_text(host: PublicKey, cand: SocketAddr, ttl: Duration, now_unix: u64) -> SecretString {
    let mut c = CandidateList::new();
    c.push(Candidate::new(cand).unwrap()).unwrap();
    let (_h, code) = HostInvite::create(host, c, ttl, now_unix, Instant::now()).unwrap();
    code.encode()
}

/// Host: oda aç → gelen davet bağlantısı → `BağlıGeçici`.
fn host_to_provisional(r: &mut Rig, peer: u8) -> Probe {
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.state(), SessionState::Listening);
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::HostInvite { .. }))
    );
    assert_eq!(r.listening(), Some(true));
    r.s.invite_created(Ok(SecretString::new("SV1TEST".into())));
    r.pump();
    assert!(r.has_event(|e| matches!(e, SessionEvent::InviteReady(_))));
    let (l, p) = FakeLink::invited(key(peer), false, [1, 2, 3, 4]);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::RevokeInvite))
    );
    assert!(p.media(), "geçici bağlantıda ses açılır");
    p
}

// ---------------------------------------------------------------------------
// Testler: eşleşme
// ---------------------------------------------------------------------------

#[test]
fn pin_only_after_both_confirmations_local_first() {
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    assert!(r.has_event(|e| matches!(
        e,
        SessionEvent::SasPrompt {
            replaces_pinned: false,
            ..
        }
    )));
    // Yerel onay: SasConfirmed gider, depo değişmez, hâlâ geçici.
    r.cmd(SessionCommand::ConfirmSas(true));
    assert!(p.sent_sas());
    assert_eq!(blob(&st), before);
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    for _ in 0..10 {
        r.tick();
    }
    assert_eq!(blob(&st), before, "eş onaylamadan sabitlendi");
    assert!(!r.s.is_paired());
    // Eş onayı: sabitlenir, Bağlı.
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(pinned_in(&st), Some([BIG_PEER; 32]));
    assert!(r.has_event(|e| matches!(e, SessionEvent::Paired)));
    assert!(
        r.actions
            .iter()
            .any(|a| is_pinned_action(a, Some(BIG_PEER)))
    );
    assert!(r.s.is_paired());
    assert!(p.closed().is_none());
}

#[test]
fn pin_only_after_both_confirmations_peer_first() {
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, SMALL_PEER);
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert!(r.has_event(|e| matches!(e, SessionEvent::PeerConfirmedSas)));
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert_eq!(blob(&st), before, "yerel onay olmadan sabitlendi");
    r.cmd(SessionCommand::ConfirmSas(true));
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(pinned_in(&st), Some([SMALL_PEER; 32]));
}

#[test]
fn close_without_confirmation_leaves_store_untouched() {
    // (a) Eş kapattı, yerel onay verilmişti.
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Closed {
        code: Some(CloseCode::Normal),
        by_peer: true,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(blob(&st), before);
    assert!(r.errors().contains(&text::PROVISIONAL_CLOSED));
    assert!(
        !r.actions
            .iter()
            .any(|a| matches!(a, NetAction::SetPinnedPeer(Some(_))))
    );
    // Geçici eşe yeniden bağlanma yok.
    assert!(
        !r.actions
            .iter()
            .any(|a| matches!(a, NetAction::DialPinned { .. }))
    );
    for _ in 0..200 {
        r.advance(Duration::from_secs(1));
    }
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.listening(), Some(false));

    // (b) Yol öldü (kod yok), hiç onay yok.
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(blob(&st), before);

    // (c) Yerel kapatma (HangUp) geçici durumda.
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::HangUp);
    r.advance(Duration::from_secs(1));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(blob(&st), before);
    assert!(p.closed().is_some());
}

#[test]
fn local_sas_rejection_sends_bye_and_leaves_no_trace() {
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(false));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(p.sent_bye(ByeReason::SasRejected));
    assert!(!p.sent_sas());
    assert!(p.closed().is_none(), "Bye'ın gitmesi için kısa bekleme");
    r.advance(Duration::from_millis(400));
    assert_eq!(p.closed(), Some(CloseCode::Normal));
    assert_eq!(blob(&st), before);
    assert!(r.errors().contains(&text::LOCAL_REJECTED_SAS));
    // Eşin sonradan gelen onayı hiçbir şeyi değiştirmez.
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(blob(&st), before);
}

#[test]
fn peer_sas_rejection_ends_without_trace() {
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::Bye {
        reason: ByeReason::SasRejected,
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(blob(&st), before);
    assert!(r.errors().contains(&text::PEER_REJECTED_SAS));
}

#[test]
fn replacing_a_different_pinned_peer_is_flagged_and_requires_both_confirmations() {
    let st = store(Some(SMALL_PEER));
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    assert!(r.has_event(|e| matches!(
        e,
        SessionEvent::SasPrompt {
            replaces_pinned: true,
            ..
        }
    )));
    r.cmd(SessionCommand::ConfirmSas(true));
    assert_eq!(blob(&st), before);
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(pinned_in(&st), Some([BIG_PEER; 32]));
}

/// Depo yazılamazsa: eşleşme yok, `Bağlı` yok, bağlantı kapanır.
#[test]
fn pin_failure_does_not_reach_connected() {
    struct FailingSave(MemoryStore);
    impl SecretStore for FailingSave {
        fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
            self.0.load()
        }
        fn save(&self, _r: &SecretRecord) -> Result<(), SecretsError> {
            Err(SecretsError::Io(std::io::ErrorKind::PermissionDenied))
        }
        fn erase(&self) -> Result<(), SecretsError> {
            self.0.erase()
        }
    }
    let inner = MemoryStore::new();
    inner
        .save(&SecretRecord::new(SecretBytes::new([7u8; 32])))
        .unwrap();
    let st: Arc<dyn SecretStore> = Arc::new(FailingSave(inner));
    let mut s: Session<FakeLink> = Session::new(cfg(), st.clone(), key(LOCAL), None).unwrap();
    let now = Instant::now();
    s.command(SessionCommand::CreateRoom, now);
    s.invite_created(Ok(SecretString::new("x".into())));
    let (l, p) = FakeLink::invited(key(BIG_PEER), false, [1, 2, 3, 4]);
    s.incoming(l, now);
    s.command(SessionCommand::ConfirmSas(true), now);
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    s.tick(now);
    assert_eq!(s.state(), SessionState::Idle);
    assert!(!s.is_paired());
    assert!(st.load().unwrap().unwrap().peer().is_none());
    let mut saw = false;
    while let Some(e) = s.next_event() {
        saw |= matches!(e, SessionEvent::Error(m) if m == text::PIN_FAILED);
    }
    assert!(saw);
    s.tick(now + Duration::from_secs(1));
    assert!(p.closed().is_some());
}

#[test]
fn sas_confirmed_on_pinned_link_is_a_violation() {
    let st = store(Some(BIG_PEER));
    let mut r = Rig::new(st);
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Connected);
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(p.closed(), Some(CloseCode::ProtocolViolation));
}

// ---------------------------------------------------------------------------
// Testler: katılımcı akışı ve hata iletileri
// ---------------------------------------------------------------------------

fn loopback_cfg() -> SessionConfig {
    SessionConfig {
        allow_loopback_candidates: true,
        ..cfg()
    }
}

#[test]
fn joiner_flow_to_provisional_and_stale_results_are_closed() {
    let st = store(None);
    let mut r = Rig::new(st);
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert_eq!(r.s.state(), SessionState::Connecting);
    let g = r.last_dial_generation().unwrap();
    assert!(r.actions.iter().any(|a| matches!(
        a,
        NetAction::DialInvite { addrs, .. } if addrs.len() == 1 && addrs[0].expose() == addr()
    )));
    // Eski kuşaktan gelen sonuç kapatılır.
    let (old, po) = FakeLink::invited(key(BIG_PEER), true, [1, 2, 3, 4]);
    r.s.dial_result(g.wrapping_sub(1), Ok(old), r.now);
    r.pump();
    assert_eq!(po.closed(), Some(CloseCode::Normal));
    assert_eq!(r.s.state(), SessionState::Connecting);
    let (l, p) = FakeLink::invited(key(BIG_PEER), true, [9, 8, 7, 6]);
    r.s.dial_result(g, Ok(l), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert!(r.has_event(|e| matches!(e, SessionEvent::SasPrompt { .. })));
    assert!(p.media());
    // Katılımcı tarafında da ret → iz yok.
    r.cmd(SessionCommand::ConfirmSas(false));
    assert_eq!(r.s.state(), SessionState::Idle);
}

#[test]
fn loopback_candidates_are_filtered_by_policy() {
    let code = invite_text(
        key(BIG_PEER),
        "127.0.0.1:47000".parse().unwrap(),
        Duration::from_secs(300),
        unix_now(),
    );
    let mut r = Rig::new(store(None));
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::NO_CANDIDATES));

    let code = invite_text(
        key(BIG_PEER),
        "127.0.0.1:47000".parse().unwrap(),
        Duration::from_secs(300),
        unix_now(),
    );
    let mut r = Rig::with(store(None), loopback_cfg());
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert_eq!(r.s.state(), SessionState::Connecting);
}

#[test]
fn join_error_messages() {
    // Geçersiz metin.
    let mut r = Rig::new(store(None));
    r.cmd(SessionCommand::JoinWithInvite(SecretString::new(
        "SV1-NOT-A-REAL-CODE".into(),
    )));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.errors().len(), 1);

    // Süresi dolmuş (yerel denetim, ağa çıkılmaz).
    let mut r = Rig::new(store(None));
    let code = invite_text(
        key(BIG_PEER),
        addr(),
        Duration::from_secs(60),
        unix_now() - 3600,
    );
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::INVITE_EXPIRED));
    assert!(r.last_dial_generation().is_none());

    // Kendi davetimiz.
    let mut r = Rig::new(store(None));
    let code = invite_text(key(LOCAL), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert!(r.errors().contains(&text::OWN_INVITE));

    // Ağdan gelen hatalar.
    let cases = [
        (
            NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed),
            text::INVITE_USED,
        ),
        (
            NetError::AuthRejected(AuthResultCode::InviteExpired),
            text::INVITE_EXPIRED,
        ),
        (NetError::PeerKeyMismatch, text::KEY_MISMATCH),
        (NetError::Timeout, text::FIREWALL),
        (NetError::ConnectFailed, text::FIREWALL),
        (NetError::RejectedByPeer, text::INVITE_NOT_OPEN),
    ];
    for (err, want) in cases {
        let mut r = Rig::new(store(None));
        let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
        r.cmd(SessionCommand::JoinWithInvite(code));
        let g = r.last_dial_generation().unwrap();
        r.s.dial_result(g, Err(err), r.now);
        r.pump();
        assert_eq!(r.s.state(), SessionState::Idle, "{err:?}");
        assert!(r.errors().contains(&want), "{err:?}");
    }
}

#[test]
fn room_expires_and_can_be_cancelled() {
    let mut r = Rig::new(store(None));
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    r.advance(Duration::from_secs(299));
    assert_eq!(r.s.state(), SessionState::Listening);
    r.advance(Duration::from_secs(2));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::ROOM_EXPIRED));
    assert_eq!(r.listening(), Some(false));

    r.cmd(SessionCommand::CreateRoom);
    r.cmd(SessionCommand::CancelInvite);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.listening(), Some(false));
    // Gecikmiş davet sonucu açık oda yaratmaz.
    r.take_events();
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    assert!(!r.has_event(|e| matches!(e, SessionEvent::InviteReady(_))));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(matches!(r.actions.last(), Some(NetAction::RevokeInvite)));
}

#[test]
fn host_invite_failure_returns_to_idle() {
    let mut r = Rig::new(store(None));
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Err(NetError::Io(std::io::ErrorKind::AddrNotAvailable)));
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.errors().len(), 1);
}

#[test]
fn unexpected_links_are_refused() {
    // Boştayken (dinleme kapalı; yarış) gelen davet bağlantısı.
    let mut r = Rig::new(store(None));
    let (l, p) = FakeLink::invited(key(BIG_PEER), false, [1, 2, 3, 4]);
    r.incoming(l);
    assert_eq!(p.closed(), Some(CloseCode::Busy));
    assert_eq!(r.s.state(), SessionState::Idle);

    // Görüşme sürerken ikinci davet bağlantısı etkin eşi yerinden edemez.
    let st = store(None);
    let mut r = Rig::new(st);
    let p1 = host_to_provisional(&mut r, BIG_PEER);
    let (l2, p2) = FakeLink::invited(key(SMALL_PEER), false, [5, 5, 5, 5]);
    r.incoming(l2);
    assert_eq!(p2.closed(), Some(CloseCode::Busy));
    assert!(p1.closed().is_none());
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);

    // Sabitlenmemiş anahtarla gelen sabit-kip bağlantı.
    let mut r = Rig::new(store(Some(BIG_PEER)));
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::pinned(key(SMALL_PEER), false);
    r.incoming(l);
    assert_eq!(p.closed(), Some(CloseCode::AuthFailed));
    assert!(r.errors().contains(&text::KEY_MISMATCH));
    assert_eq!(r.s.state(), SessionState::Connecting);
}

// ---------------------------------------------------------------------------
// Testler: eşleşmiş arama, yeniden bağlanma iskeleti
// ---------------------------------------------------------------------------

#[test]
fn paired_call_requires_pairing() {
    let mut r = Rig::new(store(None));
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::NOT_PAIRED));
}

#[test]
fn paired_call_without_address_waits_then_reports_firewall() {
    let mut r = Rig::new(store(Some(BIG_PEER)));
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(r.s.state(), SessionState::Connecting);
    assert_eq!(r.listening(), Some(true));
    assert!(r.errors().contains(&text::WAITING_FOR_PEER));
    assert!(r.last_dial_generation().is_none());
    r.advance(Duration::from_secs(59));
    assert_eq!(r.s.state(), SessionState::Connecting);
    r.advance(Duration::from_secs(2));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::FIREWALL));
    assert_eq!(r.listening(), Some(false));
}

#[test]
fn smaller_key_dials_immediately_larger_waits_grace() {
    // Yerel küçük (eş 0x90): hemen arar.
    let mut r = Rig::new(store(Some(BIG_PEER)));
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(r.actions.iter().any(|a| matches!(
        a,
        NetAction::DialPinned { addr: a2, key: k, .. } if a2.expose() == addr() && k.as_bytes() == &[BIG_PEER; 32]
    )));
    // Yerel büyük (eş 0x10): önce dinler, 3 s sonra arar.
    let mut r = Rig::new(store(Some(SMALL_PEER)));
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(r.last_dial_generation().is_none());
    r.advance(Duration::from_secs(2));
    assert!(r.last_dial_generation().is_none());
    r.advance(Duration::from_millis(1100));
    assert!(r.last_dial_generation().is_some());
    // Arama başarısız → pencere içinde yeniden dener.
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    r.take_actions();
    r.advance(Duration::from_millis(2100));
    assert!(r.last_dial_generation().is_some());
    // Gelen sabit bağlantı → Bağlı (Doğrulanıyor üzerinden).
    let (l, p) = FakeLink::pinned(key(SMALL_PEER), false);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(r.states.contains(&SessionState::Authenticating));
    assert!(p.media());
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::CancelDials))
    );
}

#[test]
fn paired_call_with_wrong_key_dial_error_stops() {
    let mut r = Rig::new(store(Some(BIG_PEER)));
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(g, Err(NetError::PeerKeyMismatch), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::KEY_MISMATCH));
}

fn connected(r: &mut Rig, peer: u8, local_init: bool) -> Probe {
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::pinned(key(peer), local_init);
    if local_init {
        if r.last_dial_generation().is_none() {
            // Büyük anahtarlı taraf: önce bekleme süresi.
            r.advance(Duration::from_millis(3100));
        }
        let g = r.last_dial_generation().unwrap();
        r.s.dial_result(g, Ok(l), r.now);
        r.pump();
    } else {
        r.incoming(l);
    }
    assert_eq!(r.s.state(), SessionState::Connected);
    p
}

#[test]
fn path_death_goes_reconnecting_then_new_invite_required() {
    let mut r = Rig::new(store(Some(BIG_PEER)));
    let p = connected(&mut r, BIG_PEER, true);
    r.take_actions();
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    assert_eq!(r.listening(), Some(true));
    assert!(r.last_dial_generation().is_some(), "eşzamanlı arama");
    r.advance(Duration::from_secs(59));
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    r.advance(Duration::from_secs(2));
    assert_eq!(r.s.state(), SessionState::NewInviteRequired);
    assert!(r.errors().contains(&text::NEW_INVITE_REQUIRED));
    assert_eq!(r.listening(), Some(false));
    // Çıkış var: yeni oda ya da yeniden arama.
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.state(), SessionState::Listening);
}

#[test]
fn reconnecting_recovers_with_new_pinned_link() {
    let mut r = Rig::new(store(Some(BIG_PEER)));
    let p = connected(&mut r, BIG_PEER, true);
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    // Başarısız eşzamanlı arama pencere içinde yinelenir.
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    r.take_actions();
    r.advance(Duration::from_millis(2100));
    assert!(r.last_dial_generation().is_some(), "yeniden arama yok");
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let (l, _p2) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Connected);
}

#[test]
fn orderly_peer_close_and_bye_end_the_call() {
    let mut r = Rig::new(store(Some(BIG_PEER)));
    let p = connected(&mut r, BIG_PEER, true);
    p.push(TransportEvent::Control(ControlMessage::Bye {
        reason: ByeReason::Hangup,
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::PEER_HUNG_UP));

    let mut r = Rig::new(store(Some(BIG_PEER)));
    let p = connected(&mut r, BIG_PEER, true);
    p.push(TransportEvent::Closed {
        code: Some(CloseCode::Normal),
        by_peer: true,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);

    let mut r = Rig::new(store(Some(BIG_PEER)));
    let p = connected(&mut r, BIG_PEER, true);
    r.cmd(SessionCommand::HangUp);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(p.sent_bye(ByeReason::Hangup));
}

#[test]
fn sleep_or_network_change_enters_reconnecting_skeleton() {
    for ev in [EngineEvent::ResumedFromSleep, EngineEvent::NetworkChanged] {
        let mut r = Rig::new(store(Some(BIG_PEER)));
        let _p = connected(&mut r, BIG_PEER, true);
        r.s.engine_event(ev, r.now);
        r.pump();
        assert_eq!(r.s.state(), SessionState::Reconnecting);
        // Bağlantı sağ: yoklamadan sonra Bağlı'ya döner.
        r.advance(Duration::from_millis(2100));
        assert_eq!(r.s.state(), SessionState::Connected);
    }
    // Boştayken etkisi yok.
    let mut r = Rig::new(store(Some(BIG_PEER)));
    r.s.engine_event(EngineEvent::NetworkChanged, r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
}

#[test]
fn duplicate_legs_keep_the_one_initiated_by_smaller_key() {
    // Yerel 0x50 < eş 0x90: yerelin başlattığı bacak tercih edilir.
    let mut r = Rig::new(store(Some(BIG_PEER)));
    let p_in = connected(&mut r, BIG_PEER, false); // eşin başlattığı (tercih edilmeyen)
    let (l, p_out) = FakeLink::pinned(key(BIG_PEER), true);
    r.incoming(l);
    assert_eq!(p_in.closed(), Some(CloseCode::DuplicateLeg));
    assert!(p_out.closed().is_none());
    assert_eq!(r.s.state(), SessionState::Connected);
    // Tercih edilmeyen ikinci bacak kapatılır, etkin bacak kalır.
    let (l, p3) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(l);
    assert_eq!(p3.closed(), Some(CloseCode::DuplicateLeg));
    assert!(p_out.closed().is_none());

    // Karşı taraf bizim bacağımızı DuplicateLeg ile kapatırsa görüşme bitmez; diğer
    // bacak gelir.
    let mut r = Rig::new(store(Some(SMALL_PEER)));
    let p = connected(&mut r, SMALL_PEER, true);
    p.push(TransportEvent::Closed {
        code: Some(CloseCode::DuplicateLeg),
        by_peer: true,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let (l, _p2) = FakeLink::pinned(key(SMALL_PEER), false);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Connected);
}

#[test]
fn forget_peer_ends_call_and_erases_pin() {
    let st = store(Some(BIG_PEER));
    let mut r = Rig::new(st.clone());
    let p = connected(&mut r, BIG_PEER, true);
    r.cmd(SessionCommand::ForgetPeer);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(p.sent_bye(ByeReason::PeerForgotten));
    assert_eq!(pinned_in(&st), None);
    assert!(r.actions.iter().any(|a| is_pinned_action(a, None)));
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(r.errors().contains(&text::NOT_PAIRED));
}

#[test]
fn renew_identity_clears_pin_and_blocks_until_restart() {
    let st = store(Some(BIG_PEER));
    let old_seed = *st.load().unwrap().unwrap().identity_seed().expose();
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::RenewIdentity);
    let rec = st.load().unwrap().unwrap();
    assert!(rec.peer().is_none());
    assert_ne!(*rec.identity_seed().expose(), old_seed);
    r.cmd(SessionCommand::CreateRoom);
    assert!(r.errors().contains(&text::RESTART_REQUIRED));
    assert_eq!(r.s.state(), SessionState::Idle);
}

#[test]
fn busy_session_rejects_new_room_or_join() {
    let mut r = Rig::new(store(None));
    let _p = host_to_provisional(&mut r, BIG_PEER);
    r.take_events();
    r.cmd(SessionCommand::CreateRoom);
    assert!(r.errors().contains(&text::BUSY_LOCAL));
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
}

/// Her durumdan `Boşta`'ya çıkış var (ulaşılamayan/çıkışsız durum yok): HangUp her
/// ulaşılan durumdan Boşta'ya götürür.
#[test]
fn hang_up_exits_every_reachable_state() {
    type Setup = fn(&mut Rig);
    let setups: [(SessionState, Setup); 6] = [
        (SessionState::Listening, |r| {
            r.cmd(SessionCommand::CreateRoom)
        }),
        (SessionState::Connecting, |r| {
            r.cmd(SessionCommand::CallPairedPeer);
        }),
        (SessionState::ConnectedProvisional, |r| {
            r.cmd(SessionCommand::CreateRoom);
            let (l, _p) = FakeLink::invited(key(SMALL_PEER), false, [1, 1, 1, 1]);
            r.incoming(l);
        }),
        (SessionState::Connected, |r| {
            let _ = connected(r, BIG_PEER, true);
        }),
        (SessionState::Reconnecting, |r| {
            let _ = connected(r, BIG_PEER, true);
            r.s.engine_event(EngineEvent::NetworkChanged, r.now);
            r.pump();
        }),
        (SessionState::NewInviteRequired, |r| {
            let p = connected(r, BIG_PEER, true);
            p.push(TransportEvent::Closed {
                code: None,
                by_peer: false,
            });
            r.tick();
            r.advance(Duration::from_secs(61));
        }),
    ];
    for (want, setup) in setups {
        let mut r = Rig::new(store(Some(BIG_PEER)));
        setup(&mut r);
        assert_eq!(r.s.state(), want);
        r.cmd(SessionCommand::HangUp);
        assert_eq!(r.s.state(), SessionState::Idle, "{want:?}");
        assert_eq!(r.listening(), Some(false), "{want:?}");
    }
}

#[test]
fn event_debug_does_not_leak_invite_or_words() {
    let e = SessionEvent::InviteReady(SecretString::new("SV1SECRETINVITE".into()));
    assert!(!format!("{e:?}").contains("SECRET"));
    let e = SessionEvent::SasPrompt {
        words: ["baza".into(), "köme".into(), "luma".into(), "tiye".into()],
        replaces_pinned: false,
    };
    let d = format!("{e:?}");
    assert!(!d.contains("baza") && !d.contains("köme"));
    let a = NetAction::DialPinned {
        generation: 1,
        addr: PeerAddr::new(addr()),
        key: key(1),
    };
    assert!(!format!("{a:?}").contains("192.168"));
}

/// ORTA-6: SAS onayı bekleyen geçici bağlantı 120 s sonra iz bırakmadan kapanır; yerel
/// onaydan sonra da kapatılabilir.
#[test]
fn provisional_times_out_and_can_be_closed_after_local_confirm() {
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    r.advance(Duration::from_secs(119));
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    r.advance(Duration::from_secs(2));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::PROVISIONAL_TIMEOUT));
    assert!(p.sent_bye(ByeReason::Hangup));
    r.advance(Duration::from_secs(1));
    assert!(p.closed().is_some());
    assert_eq!(blob(&st), before);
    // Geç gelen eş onayı bir şey değiştirmez.
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(blob(&st), before);

    // Yerel onaydan sonra kapatma (UI "Kapat").
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    r.cmd(SessionCommand::HangUp);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(p.sent_bye(ByeReason::Hangup));
    assert_eq!(blob(&st), before);

    // Eşleşme tamamlanınca zaman aşımı işlemez.
    let mut r = Rig::new(store(None));
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    r.advance(Duration::from_secs(200));
    assert_eq!(r.s.state(), SessionState::Connected);
}
