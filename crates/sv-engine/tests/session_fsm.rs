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
use sv_core::redact::{LegId, PeerAddr, PublicKey, SasWords, SecretBytes, SecretString};
use sv_core::signal::WakeSignal;
use sv_engine::session::{
    CodeNote, LinkKind, MediaParts, NetAction, OwnCodeWarning, PeerLink, Session, SessionConfig,
    SessionEvent, StunOutcome, text,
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
    /// İki oturumlu benzetimde bağlantının öbür ucu (kapanış ve kontrol iletileri oraya
    /// yansır).
    remote: Option<Probe>,
    /// Öbür uç kapattı (kod).
    peer_closed: Option<CloseCode>,
    /// Yol öldü: hiçbir şey karşıya ulaşmaz.
    dead: bool,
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
    /// Bacak kimliği (T010; `None` = eski tekilleştirme kuralı).
    leg: Option<LegId>,
    /// Davet kipinde host mu (`None` = varsayılan: yerelde başlatılmadıysa host).
    invite_host: Option<bool>,
}

impl FakeLink {
    fn invited(peer: PublicKey, local_init: bool, sas: [u16; 4]) -> (Self, Probe) {
        Self::new(LinkKind::Invited, peer, local_init, SasWords::new(sas))
    }
    fn pinned(peer: PublicKey, local_init: bool) -> (Self, Probe) {
        Self::new(LinkKind::Pinned, peer, local_init, None)
    }
    fn at(mut self, a: SocketAddr) -> Self {
        self.addr = Some(PeerAddr::new(a));
        self
    }
    fn leg(mut self, id: u8) -> Self {
        self.leg = Some(leg_id(id));
        self
    }
    fn leg_raw(mut self, id: LegId) -> Self {
        self.leg = Some(id);
        self
    }
    fn host(mut self, on: bool) -> Self {
        self.invite_host = Some(on);
        self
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
                leg: None,
                invite_host: None,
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
        let remote = {
            let mut s = self.st.0.lock().unwrap();
            if let Some(c) = s.closed.or(s.peer_closed) {
                return Err(TransportError::Closed(Some(c)));
            }
            s.sent.push(*message);
            if s.dead { None } else { s.remote.clone() }
        };
        if let Some(r) = remote {
            r.push(TransportEvent::Control(*message));
        }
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
        let remote = {
            let mut s = self.st.0.lock().unwrap();
            if s.closed.is_some() {
                return;
            }
            s.closed = Some(code);
            if s.dead || s.peer_closed.is_some() {
                None
            } else {
                s.remote.clone()
            }
        };
        if let Some(r) = remote {
            let mut rs = r.0.lock().unwrap();
            if rs.closed.is_none() && rs.peer_closed.is_none() {
                rs.peer_closed = Some(code);
                rs.events.push_back(TransportEvent::Closed {
                    code: Some(code),
                    by_peer: true,
                });
            }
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
    fn leg_id(&self) -> Option<LegId> {
        self.leg
    }
    fn is_invite_host(&self) -> bool {
        self.invite_host.unwrap_or(!self.local_init)
    }
}

fn leg_id(b: u8) -> LegId {
    LegId::from_bytes([b; 16])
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

/// Bu dosyadaki sahte bağlantıların çoğunun bacak kimliği yoktur (eski tekilleştirme kuralı);
/// büyük anahtarlı tarafın bekleme süresi (`dial_grace`) T010 öncesi değerle sınanır. T010
/// varsayılanı (iki taraf aynı anda arar, `KeepLeg`) bu dosyada bacak kimlikli sahte
/// bağlantılarla (`FakeLink::leg`, ör. `cross_legs_converge_with_keep_leg`) ve
/// `session_quic.rs`'de gerçek QUIC ile sınanır.
fn cfg() -> SessionConfig {
    SessionConfig {
        dial_grace: Duration::from_secs(3),
        ..test_ranges()
    }
}

/// Bu dosyanın adresleri belgeleme bloklarındandır (198.51.100.0/24, 203.0.113.0/24,
/// 2001:db8::/32); T016-A DÜŞÜK-3 süzgeci bunları gerçek yapılandırmada atar. Testler
/// yalnız hata ayıklama derlemesinde etkili olan test anahtarını açar; süzgecin kendisi
/// `reserved_ranges_are_never_learned_or_stored` ile varsayılan yapılandırmada sınanır.
fn test_ranges() -> SessionConfig {
    SessionConfig {
        allow_reserved_test_addrs: true,
        ..SessionConfig::default()
    }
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
        Self::keyed(store, cfg, LOCAL)
    }
    fn keyed(store: Arc<MemoryStore>, cfg: SessionConfig, local: u8) -> Self {
        Self::on(store, cfg, local)
    }
    fn on(store: Arc<dyn SecretStore>, cfg: SessionConfig, local: u8) -> Self {
        let s = Session::new(cfg, store, key(local), None).unwrap();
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

/// T012 (inceleme değişmezi): geçici bağlantı düştükten sonra — eş onaylamış olsa bile — yeni
/// oda/katılım komutu gönderilmeden gelen geç `ConfirmSas(true)` (ör. UI'da eski ekrana
/// tıklama) hiçbir şey yapmaz: sabitleme yok, `SasConfirmed` gönderilmez, durum `Boşta`
/// kalır. `SessionCommand` nesil taşımadığı için UI'nın SAS nesil kapısı bu değişmeze dayanır.
#[test]
fn late_sas_confirmation_after_provisional_link_dropped_is_a_no_op() {
    for by_peer in [false, true] {
        let st = store(None);
        let before = blob(&st);
        let mut r = Rig::new(st.clone());
        let p = host_to_provisional(&mut r, BIG_PEER);
        // Eş onayladı; yerel karar henüz yok.
        p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
        r.tick();
        assert!(r.has_event(|e| matches!(e, SessionEvent::PeerConfirmedSas)));
        assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
        // Bağlantı düşer (yol öldü ya da eş kapattı).
        p.push(TransportEvent::Closed {
            code: by_peer.then_some(CloseCode::Normal),
            by_peer,
        });
        r.tick();
        assert_eq!(r.s.state(), SessionState::Idle);
        r.take_actions();
        r.take_events();
        // Geç onay: yeni oda/katılım yok.
        r.cmd(SessionCommand::ConfirmSas(true));
        for _ in 0..10 {
            r.tick();
        }
        assert_eq!(r.s.state(), SessionState::Idle, "by_peer={by_peer}");
        assert!(!r.s.is_paired());
        assert_eq!(blob(&st), before, "depo değişmedi");
        assert!(!p.sent_sas(), "eski bağlantıya onay gitmedi");
        assert!(
            !r.actions
                .iter()
                .any(|a| matches!(a, NetAction::SetPinnedPeer(Some(_)))),
            "sabitleme eylemi yok"
        );
        assert!(
            !r.has_event(|e| matches!(e, SessionEvent::Paired | SessionEvent::State(_))),
            "olay yok"
        );
    }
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
    // `Normal` değil: eşte "kapattı" görünmez (T006-D1).
    assert_eq!(po.closed(), Some(CloseCode::Busy));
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
    // Ulaşılamadı (T010): katılımcı yanıt kodunu gösterip bekler ve geri çekilerek yeniden
    // dener; davet süresi dolunca "güvenlik duvarı". Davette dış adres var (T016-A: yalnız ev
    // içi adresli davetin metinleri `lan_only_invite_*` testlerinde).
    for err in [NetError::Timeout, NetError::ConnectFailed] {
        let mut r = Rig::new(store(None));
        let code = invite_text(
            key(BIG_PEER),
            sock("203.0.113.70:47000"),
            Duration::from_secs(300),
            unix_now(),
        );
        r.cmd(SessionCommand::JoinWithInvite(code));
        assert!(
            r.actions
                .iter()
                .any(|a| matches!(a, NetAction::Joining(Some(_))))
        );
        assert_eq!(
            r.listening(),
            Some(true),
            "katılımcı host'un aramasını dinler"
        );
        let g = r.last_dial_generation().unwrap();
        r.s.dial_result(g, Err(err), r.now);
        r.pump();
        assert_eq!(r.s.state(), SessionState::Connecting, "{err:?}");
        assert!(r.errors().contains(&text::WAITING_FOR_HOST), "{err:?}");
        r.take_actions();
        r.advance(Duration::from_millis(600));
        let g2 = r.last_dial_generation().expect("yeniden arama");
        assert_ne!(g, g2);
        r.s.dial_result(g2, Err(err), r.now);
        r.pump();
        r.take_actions();
        r.advance(Duration::from_millis(600));
        assert!(r.last_dial_generation().is_none(), "ikinci bekleme 1 s");
        r.advance(Duration::from_millis(500));
        assert!(r.last_dial_generation().is_some());
        r.advance(Duration::from_secs(300));
        assert_eq!(r.s.state(), SessionState::Idle, "{err:?}");
        assert!(r.errors().contains(&text::FIREWALL), "{err:?}");
        assert!(
            r.actions
                .iter()
                .any(|a| matches!(a, NetAction::Joining(None)))
        );
        assert_eq!(r.listening(), Some(false));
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
        NetAction::DialPinned { addrs, key: k, .. } if addrs.first().map(PeerAddr::expose) == Some(addr()) && k.as_bytes() == &[BIG_PEER; 32]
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
    // Arama başarısız → pencere içinde yeniden dener; büyük anahtarlı taraf yinelemede de
    // `dial_grace` kadar fazladan bekler (ORTA-1).
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    r.take_actions();
    r.advance(Duration::from_millis(2100));
    assert!(r.last_dial_generation().is_none());
    r.advance(Duration::from_millis(3000));
    assert!(r.last_dial_generation().is_some());
    let g2 = r.last_dial_generation().unwrap();
    // Gelen sabit bağlantı → Bağlı (Doğrulanıyor üzerinden).
    let (l, p) = FakeLink::pinned(key(SMALL_PEER), false);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(r.states.contains(&SessionState::Authenticating));
    assert!(p.media());
    // Süren arama iptal edilmez; geç gelen bacak tekilleştirilir: tercih edilmeyen
    // (büyük anahtarın başlattığı) bacak `DuplicateLeg` ile kapanır, asla `Normal` ile değil.
    assert!(
        !r.actions
            .iter()
            .any(|a| matches!(a, NetAction::CancelDials))
    );
    let (late, pl) = FakeLink::pinned(key(SMALL_PEER), true);
    r.s.dial_result(g2, Ok(late), r.now);
    r.pump();
    assert_eq!(pl.closed(), Some(CloseCode::DuplicateLeg));
    assert!(p.closed().is_none());
    assert_eq!(r.s.state(), SessionState::Connected);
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
        addrs: vec![PeerAddr::new(addr())],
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

// ---------------------------------------------------------------------------
// ORTA-1: iki oturumlu çapraz bacak benzetimi (sahte ağ, sahte saat, rastgele sıralama)
// ---------------------------------------------------------------------------

/// Küçük, tohumlu, belirlenimci sayı üreteci (bağımlılık yok).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn ms(&mut self, max: u64) -> Duration {
        Duration::from_millis(self.next() % (max + 1))
    }
}

enum NetEv {
    /// El sıkışma tamamlanır (dinlemiyorsa arayana hata döner).
    Handshake {
        from: usize,
        generation: u64,
        epoch: u64,
        invited: bool,
    },
    /// Arayana sonuç.
    DialResult {
        side: usize,
        generation: u64,
        epoch: u64,
        result: Result<FakeLink, NetError>,
    },
    /// Aranana gelen bağlantı.
    Incoming { side: usize, link: FakeLink },
}

/// İki [`Session`] ve aralarında sahte ağ. Taraf 0 küçük (0x10), taraf 1 büyük (0x90)
/// anahtarlıdır.
struct Duo {
    r: [Rig; 2],
    keys: [u8; 2],
    listening: [bool; 2],
    /// `CancelDials` sayacı: iptalden önce başlamış aramaların sonucu gelmez.
    epoch: [u64; 2],
    queue: Vec<(Instant, NetEv)>,
    pairs: Vec<(Probe, Probe)>,
    rng: Lcg,
    /// T010: bağlantılar bacak kimliği taşır (gerçek QUIC gibi; `KeepLeg` turu).
    legs: bool,
}

impl Duo {
    fn new(seed: u64) -> Self {
        Self::with_stores(seed, store(Some(BIG_PEER)), store(Some(SMALL_PEER)))
    }

    /// T010 varsayılanı: bacak kimlikli bağlantılar, iki taraf aynı anda arar.
    fn with_legs(seed: u64) -> Self {
        Self::build(
            seed,
            store(Some(BIG_PEER)),
            store(Some(SMALL_PEER)),
            test_ranges(),
            true,
        )
    }

    fn with_stores(seed: u64, s0: Arc<MemoryStore>, s1: Arc<MemoryStore>) -> Self {
        Self::build(seed, s0, s1, cfg(), false)
    }

    fn build(
        seed: u64,
        s0: Arc<MemoryStore>,
        s1: Arc<MemoryStore>,
        c: SessionConfig,
        legs: bool,
    ) -> Self {
        let keys = [SMALL_PEER, BIG_PEER];
        let mut r = [
            Rig::keyed(s0, c.clone(), keys[0]),
            Rig::keyed(s1, c, keys[1]),
        ];
        let t = r[0].now;
        r[1].now = t;
        for rig in &mut r {
            rig.s.set_peer_address(PeerAddr::new(addr()));
        }
        Self {
            r,
            keys,
            listening: [false; 2],
            epoch: [0; 2],
            queue: Vec::new(),
            pairs: Vec::new(),
            rng: Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1)),
            legs,
        }
    }

    fn now(&self) -> Instant {
        self.r[0].now
    }

    fn cmd(&mut self, side: usize, c: SessionCommand) {
        self.r[side].cmd(c);
        self.net();
    }

    fn dial(&mut self, side: usize, generation: u64, invited: bool) {
        let at = self.now() + Duration::from_millis(5) + self.rng.ms(250);
        let epoch = self.epoch[side];
        self.queue.push((
            at,
            NetEv::Handshake {
                from: side,
                generation,
                epoch,
                invited,
            },
        ));
    }

    /// Sürücü eylemlerini sahte ağa çevirir.
    fn net(&mut self) {
        for side in 0..2 {
            for a in self.r[side].take_actions() {
                match a {
                    NetAction::SetListening(on) => self.listening[side] = on,
                    NetAction::CancelDials => self.epoch[side] += 1,
                    NetAction::DialPinned { generation, .. } => self.dial(side, generation, false),
                    NetAction::DialInvite { generation, .. } => self.dial(side, generation, true),
                    NetAction::HostInvite { .. } => {
                        let code = invite_text(
                            key(self.keys[side]),
                            addr(),
                            Duration::from_secs(300),
                            unix_now(),
                        );
                        self.r[side].s.invite_created(Ok(code));
                        self.r[side].pump();
                    }
                    _ => {}
                }
            }
        }
    }

    fn deliver(&mut self) {
        loop {
            let now = self.now();
            let Some(i) = self.queue.iter().position(|(t, _)| *t <= now) else {
                return;
            };
            let (_, ev) = self.queue.swap_remove(i);
            match ev {
                NetEv::Handshake {
                    from,
                    generation,
                    epoch,
                    invited,
                } => {
                    if epoch != self.epoch[from] {
                        continue; // Arama el sıkışmadan önce iptal edildi.
                    }
                    let to = 1 - from;
                    let result = if self.listening[to] {
                        let ((mut dl, dp), (mut il, ip)) = if invited {
                            (
                                FakeLink::invited(key(self.keys[to]), true, [3, 1, 4, 1]),
                                FakeLink::invited(key(self.keys[from]), false, [3, 1, 4, 1]),
                            )
                        } else {
                            (
                                FakeLink::pinned(key(self.keys[to]), true),
                                FakeLink::pinned(key(self.keys[from]), false),
                            )
                        };
                        if self.legs {
                            // İki uç aynı exporter türevli kimliği görür; değer rastgele.
                            let mut b = [0u8; 16];
                            for c in b.chunks_mut(4) {
                                c.copy_from_slice(&(self.rng.next() as u32).to_le_bytes());
                            }
                            dl = dl.leg_raw(LegId::from_bytes(b));
                            il = il.leg_raw(LegId::from_bytes(b));
                        }
                        dp.0.lock().unwrap().remote = Some(ip.clone());
                        ip.0.lock().unwrap().remote = Some(dp.clone());
                        self.pairs.push((dp, ip));
                        let at = now + self.rng.ms(40);
                        self.queue
                            .push((at, NetEv::Incoming { side: to, link: il }));
                        Ok(dl)
                    } else {
                        Err(NetError::ConnectFailed)
                    };
                    let at = now + self.rng.ms(40);
                    self.queue.push((
                        at,
                        NetEv::DialResult {
                            side: from,
                            generation,
                            epoch,
                            result,
                        },
                    ));
                }
                NetEv::DialResult {
                    side,
                    generation,
                    epoch,
                    result,
                } => {
                    if epoch != self.epoch[side] {
                        // Görev iptal edildi: bağlantı düşer (T010: sv-net el sıkışma
                        // sırasında `CloseGuard`, sonrasında `ConnCore` düşürmesiyle `Busy`
                        // ile kapatır; `Normal` değil).
                        if let Ok(mut l) = result {
                            l.close(CloseCode::Busy);
                        }
                        continue;
                    }
                    let t = self.r[side].now;
                    self.r[side].s.dial_result(generation, result, t);
                    self.r[side].pump();
                }
                NetEv::Incoming { side, link } => self.r[side].incoming(link),
            }
            self.net();
        }
    }

    fn step(&mut self, d: Duration) {
        for rig in &mut self.r {
            rig.advance(d);
        }
        self.net();
        self.deliver();
    }

    fn run(&mut self, d: Duration) {
        let end = self.now() + d;
        while self.now() < end {
            self.step(Duration::from_millis(10));
        }
    }

    /// İki uç da açık olan bağlantı çiftleri.
    fn open_pairs(&self) -> Vec<(Probe, Probe)> {
        self.pairs
            .iter()
            .filter(|(a, b)| {
                [a, b].iter().all(|p| {
                    let s = p.0.lock().unwrap();
                    s.closed.is_none() && s.peer_closed.is_none() && !s.dead
                })
            })
            .cloned()
            .collect()
    }

    /// Yol ölür: iki uç da (rastgele aralıkla) kapanışı yerel olarak fark eder.
    fn kill_path(&mut self) {
        for (a, b) in self.open_pairs() {
            for p in [&a, &b] {
                p.0.lock().unwrap().dead = true;
            }
            a.push(TransportEvent::Closed {
                code: None,
                by_peer: false,
            });
            let gap = self.rng.ms(300);
            self.run(gap);
            b.push(TransportEvent::Closed {
                code: None,
                by_peer: false,
            });
        }
    }

    fn converged(&self) -> bool {
        self.r
            .iter()
            .all(|r| r.s.state() == SessionState::Connected)
            && self.open_pairs().len() == 1
    }

    /// `limit` içinde yakınsar ve sonra 3 s kararlı kalır.
    fn assert_converges(&mut self, limit: Duration, what: &str, seed: u64) {
        let end = self.now() + limit;
        while !self.converged() && self.now() < end {
            self.step(Duration::from_millis(10));
        }
        assert!(
            self.converged(),
            "{what} (tohum {seed}): yakınsamadı: durumlar {:?}/{:?}, açık çift {}",
            self.r[0].s.state(),
            self.r[1].s.state(),
            self.open_pairs().len()
        );
        self.run(Duration::from_secs(3));
        assert!(self.converged(), "{what} (tohum {seed}): kararlı değil");
        let (a, b) = self.open_pairs().remove(0);
        assert!(
            a.media() && b.media(),
            "{what} (tohum {seed}): ses açık değil"
        );
    }

    /// Görüşmeyi bitiren ileti ya da hata yok; tekilleştirilen bacak `Normal` ile kapanmaz.
    fn assert_clean(&self, what: &str, seed: u64) {
        for (i, r) in self.r.iter().enumerate() {
            let bad: Vec<_> = r
                .events
                .iter()
                .filter(|e| matches!(e, SessionEvent::Ended(_) | SessionEvent::Error(_)))
                .collect();
            assert!(bad.is_empty(), "{what} (tohum {seed}) taraf {i}: {bad:?}");
        }
        let view: Vec<_> = self
            .pairs
            .iter()
            .map(|(a, b)| {
                let (a, b) = (a.0.lock().unwrap(), b.0.lock().unwrap());
                // Karşı tarafın gördüğü kapanış kodu (zaten kapanmış bağlantıyı yerelde
                // yeniden kapatmak karşıya ulaşmaz).
                (a.dead, a.peer_closed, b.peer_closed)
            })
            .collect();
        let normal = view.iter().any(|(dead, a, b)| {
            !dead && (*a == Some(CloseCode::Normal) || *b == Some(CloseCode::Normal))
        });
        assert!(
            !normal,
            "{what} (tohum {seed}): karşı taraf canlı bacağın Normal ile kapandığını gördü; \
             çiftler (ölü, arayanın gördüğü, arananın gördüğü) {view:?}"
        );
    }
}

/// ORTA-1: iki taraf aynı anda (ya da 0–4 s arayla) eşleşmiş aramayı başlatır, sonra yol
/// iki kez ölür (ikincisinde iki taraf da "Yeniden bağlan"a basar). Her turda tek bacakta
/// yakınsanır; "karşı taraf kapattı" ya da bağlantı kaybı iletisi çıkmaz.
#[test]
fn cross_legs_converge_on_simultaneous_call_and_reconnect() {
    for seed in 0..40u64 {
        cross_legs_scenario(Duo::new(seed), seed, true);
    }
}

/// T010: aynı senaryo, bacak kimlikli bağlantılarla ve varsayılan yapılandırmayla (iki
/// taraf aynı anda arar; tekilleştirme `KeepLeg` ile). Hiçbir turda iki taraf farklı bacak
/// tutmaz, "kapattı" görülmez.
#[test]
fn cross_legs_converge_with_keep_leg() {
    for seed in 0..60u64 {
        cross_legs_scenario(Duo::with_legs(seed), seed, false);
    }
}

/// `both_reconnect`: iki taraf da `YenidenBağlanıyor`'dan geçmeli. Bacak kimlikli kipte
/// kapanışı geç fark eden taraf, karşının yeni bacağını `KeepLeg` ile etkin bağlantının
/// yerine koyabilir (hiç `YenidenBağlanıyor` görmeden); o kipte en az bir taraf yeter.
fn cross_legs_scenario(mut d: Duo, seed: u64, both_reconnect: bool) {
    // Eşzamanlı arama; ikinci taraf bazen `dial_grace`'ten (3 s) geç basar.
    let first = (seed % 2) as usize;
    let offset = match seed % 4 {
        0 => Duration::ZERO,
        1 => d.rng.ms(300),
        2 => d.rng.ms(4000),
        _ => Duration::from_millis(3000) + d.rng.ms(1500),
    };
    d.cmd(first, SessionCommand::CallPairedPeer);
    d.run(offset);
    d.cmd(1 - first, SessionCommand::CallPairedPeer);
    d.assert_converges(Duration::from_secs(20), "eşzamanlı arama", seed);
    d.assert_clean("eşzamanlı arama", seed);

    // Yol ölür → YenidenBağlanıyor → iki taraf da arar (küçük hemen, büyük bekler).
    d.kill_path();
    d.assert_converges(Duration::from_secs(20), "yeniden bağlanma", seed);
    d.assert_clean("yeniden bağlanma", seed);

    // Yol yine ölür; bu kez iki taraf da (rastgele anda) "Yeniden bağlan"a basar.
    d.kill_path();
    d.step(Duration::from_millis(10));
    let (x, y) = (d.rng.ms(200), d.rng.ms(200));
    d.run(x);
    if d.r[0].s.state() == SessionState::Reconnecting {
        d.cmd(0, SessionCommand::ReconnectNow);
    }
    d.run(y);
    if d.r[1].s.state() == SessionState::Reconnecting {
        d.cmd(1, SessionCommand::ReconnectNow);
    }
    d.assert_converges(Duration::from_secs(20), "ReconnectNow", seed);
    d.assert_clean("ReconnectNow", seed);
    let went =
        d.r.iter()
            .filter(|r| r.states.contains(&SessionState::Reconnecting))
            .count();
    assert!(
        went == 2 || (!both_reconnect && went >= 1),
        "tohum {seed}: yeniden bağlanma yolu çalışmadı"
    );
}

/// REVIEW T006 DÜŞÜK-5: tek taraflı sabitleme. Eşleşme sırasında yol, A'nın onayı B'ye
/// ulaşmadan ölür: A sabitler (Bağlı), B sabitlemez (geçici bağlantı iz bırakmadan kapanır).
/// A 60 s yeniden bağlanmayı dener (B dinlemiyor) → "Yeni davet gerekli". Yeni davetle
/// yeniden eşleşme iki tarafı da sabitler ve sonraki eşleşmiş arama bağlanır.
#[test]
fn one_sided_pin_leads_to_new_invite_and_re_pairing_recovers() {
    let (sa, sb) = (store(None), store(None));
    let before_b = blob(&sb);
    let mut d = Duo::with_stores(7, sa.clone(), sb.clone());
    let (a, b) = (0usize, 1usize);
    let invite = || {
        invite_text(
            key(SMALL_PEER),
            addr(),
            Duration::from_secs(300),
            unix_now(),
        )
    };

    // Davet → iki tarafta BağlıGeçici.
    d.cmd(a, SessionCommand::CreateRoom);
    d.cmd(b, SessionCommand::JoinWithInvite(invite()));
    d.run(Duration::from_millis(600));
    assert_eq!(d.r[a].s.state(), SessionState::ConnectedProvisional);
    assert_eq!(d.r[b].s.state(), SessionState::ConnectedProvisional);

    // B onaylar (A'ya ulaşır); yol ölür; A onaylar (B'ye ulaşmaz) → yalnız A sabitler.
    d.cmd(b, SessionCommand::ConfirmSas(true));
    let open = d.open_pairs();
    assert_eq!(open.len(), 1);
    for p in [&open[0].0, &open[0].1] {
        p.0.lock().unwrap().dead = true;
    }
    d.step(Duration::from_millis(10));
    d.cmd(a, SessionCommand::ConfirmSas(true));
    assert_eq!(d.r[a].s.state(), SessionState::Connected);
    assert_eq!(pinned_in(&sa), Some([BIG_PEER; 32]));
    assert_eq!(pinned_in(&sb), None);
    for p in [&open[0].0, &open[0].1] {
        p.push(TransportEvent::Closed {
            code: None,
            by_peer: false,
        });
    }
    d.step(Duration::from_millis(10));
    assert_eq!(d.r[b].s.state(), SessionState::Idle);
    assert!(d.r[b].errors().contains(&text::PROVISIONAL_CLOSED));
    assert_eq!(blob(&sb), before_b, "B'de iz yok");
    assert_eq!(d.r[a].s.state(), SessionState::Reconnecting);

    // A 60 s boyunca arar; B dinlemediği için ulaşamaz → Yeni davet gerekli.
    d.run(Duration::from_secs(59));
    assert_eq!(d.r[a].s.state(), SessionState::Reconnecting);
    d.run(Duration::from_secs(2));
    assert_eq!(d.r[a].s.state(), SessionState::NewInviteRequired);
    assert!(d.r[a].errors().contains(&text::NEW_INVITE_REQUIRED));
    // B'nin eşleşmiş araması: eşleşme yok.
    d.cmd(b, SessionCommand::CallPairedPeer);
    assert!(d.r[b].errors().contains(&text::NOT_PAIRED));

    // Yeni davetle yeniden eşleşme: A'nın kayıtlı eşi aynı anahtar (değiştirme uyarısı yok).
    d.cmd(a, SessionCommand::CreateRoom);
    d.cmd(b, SessionCommand::JoinWithInvite(invite()));
    d.run(Duration::from_millis(600));
    assert_eq!(d.r[a].s.state(), SessionState::ConnectedProvisional);
    assert!(d.r[a].has_event(|e| matches!(
        e,
        SessionEvent::SasPrompt {
            replaces_pinned: false,
            ..
        }
    )));
    d.cmd(a, SessionCommand::ConfirmSas(true));
    d.cmd(b, SessionCommand::ConfirmSas(true));
    d.run(Duration::from_millis(200));
    assert!(
        d.converged(),
        "{:?}/{:?}",
        d.r[a].s.state(),
        d.r[b].s.state()
    );
    assert_eq!(pinned_in(&sa), Some([BIG_PEER; 32]));
    assert_eq!(pinned_in(&sb), Some([SMALL_PEER; 32]));

    // Sonraki eşleşmiş arama iki taraftan da bağlanır.
    d.cmd(b, SessionCommand::HangUp);
    d.run(Duration::from_millis(500));
    assert_eq!(d.r[a].s.state(), SessionState::Idle);
    d.cmd(a, SessionCommand::CallPairedPeer);
    d.cmd(b, SessionCommand::CallPairedPeer);
    d.assert_converges(Duration::from_secs(20), "yeniden eşleşme sonrası arama", 7);
}

// ---------------------------------------------------------------------------
// Testler: eşin son bilinen adresi depoda (T006-O3)
// ---------------------------------------------------------------------------

fn sock(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

/// Sabitlenmiş eş + kayıtlı adresler.
fn store_with_addrs(pinned: u8, addrs: &[&str]) -> Arc<MemoryStore> {
    let s = MemoryStore::new();
    let mut r = SecretRecord::new(SecretBytes::new([7u8; 32]));
    r.pin_peer(key(pinned), 1, PinPolicy::OnlyIfEmpty).unwrap();
    let list: Vec<PeerAddr> = addrs.iter().map(|a| PeerAddr::new(sock(a))).collect();
    assert!(r.set_peer_addrs(&list).unwrap());
    s.save(&r).unwrap();
    Arc::new(s)
}

fn stored(s: &dyn SecretStore) -> Vec<SocketAddr> {
    s.load()
        .unwrap()
        .unwrap()
        .peer_addrs()
        .map(|a| a.expose())
        .collect()
}

/// Yükleme/kaydetme sayan depo ("değişmediyse yazma yok" kanıtı).
#[derive(Default)]
struct CountingStore {
    inner: MemoryStore,
    loads: std::sync::atomic::AtomicUsize,
    saves: std::sync::atomic::AtomicUsize,
}

impl CountingStore {
    fn counts(&self) -> (usize, usize) {
        use std::sync::atomic::Ordering::SeqCst;
        (self.loads.load(SeqCst), self.saves.load(SeqCst))
    }
}

impl SecretStore for CountingStore {
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
        self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.load()
    }
    fn save(&self, r: &SecretRecord) -> Result<(), SecretsError> {
        self.saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.save(r)
    }
    fn erase(&self) -> Result<(), SecretsError> {
        self.inner.erase()
    }
}

/// Son `DialPinned` eyleminin adresi.
fn last_pinned_dial(r: &Rig) -> Option<(u64, SocketAddr)> {
    r.actions.iter().rev().find_map(|a| match a {
        NetAction::DialPinned {
            generation, addrs, ..
        } => addrs.first().map(|a| (*generation, a.expose())),
        _ => None,
    })
}

/// Yeni bir `DialPinned` görünene kadar saati ilerletir.
fn next_pinned_dial(r: &mut Rig) -> (u64, SocketAddr) {
    r.take_actions();
    for _ in 0..200 {
        if let Some(d) = last_pinned_dial(r) {
            return d;
        }
        r.advance(Duration::from_millis(100));
    }
    panic!("yeni arama yok");
}

#[test]
fn pinned_connect_stores_address_once_and_restart_dials_it_without_input() {
    let st = Arc::new(CountingStore::default());
    st.inner
        .save(&{
            let mut r = SecretRecord::new(SecretBytes::new([7u8; 32]));
            r.pin_peer(key(BIG_PEER), 1, PinPolicy::OnlyIfEmpty)
                .unwrap();
            r
        })
        .unwrap();
    let dyn_st: Arc<dyn SecretStore> = st.clone();

    // İlk çalışma: adres yok; elle girilen adresle bağlanılır, bağlanılan adres saklanır.
    let mut r = Rig::on(dyn_st.clone(), cfg(), LOCAL);
    assert!(!r.s.has_stored_peer_address() && !r.s.knows_peer_address());
    let (_, saves0) = st.counts();
    let p = connected(&mut r, BIG_PEER, true);
    assert_eq!(stored(&st.inner), vec![addr()]);
    assert!(r.s.has_stored_peer_address());
    let (loads1, saves1) = st.counts();
    assert_eq!(saves1, saves0 + 1, "bağlantıda tek yazım");

    // Aynı adresle yeniden bağlantı: depoya dokunulmaz (okuma da yok).
    r.cmd(SessionCommand::HangUp);
    assert!(p.sent_bye(ByeReason::Hangup));
    r.advance(Duration::from_secs(2));
    let _p = connected(&mut r, BIG_PEER, true);
    assert_eq!(
        st.counts(),
        (loads1, saves1),
        "değişmeyen adres yeniden yazıldı"
    );

    // Gizlilik: oturum, olay ve durum çıktılarında adres yok.
    let dbg = format!("{:?} {:?} {:?}", r.s, r.events, r.actions);
    assert!(!dbg.contains("192.168") && !dbg.contains("47000"), "{dbg}");
    r.cmd(SessionCommand::HangUp);

    // "Yeniden başlatma": adres verilmeden arama depodaki adrese gider.
    let mut r = Rig::on(dyn_st.clone(), cfg(), LOCAL);
    assert!(r.s.has_stored_peer_address() && r.s.knows_peer_address());
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(!r.errors().contains(&text::WAITING_FOR_PEER));
    let (g, a) = last_pinned_dial(&r).expect("depodaki adres aranmadı");
    assert_eq!(a, addr());
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(st.counts().1, saves1, "değişmeyen adres yeniden yazıldı");

    // Yol değişti: eş yeni adresten **bizi arar** → gelen bağlantının kaynak adresi (NAT'ın
    // geçici eşlemesi olabilir) kararlı adresin önüne geçmez: sona eklenir (tek yazım) ve
    // sonraki aramanın hedefi kararlı adres kalır (ORTA-2/O3).
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let (l, p2) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(l.at(sock("203.0.113.9:47001")));
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(stored(&st.inner), vec![addr(), sock("203.0.113.9:47001")]);
    assert_eq!(st.counts().1, saves1 + 1);

    // Bizim aradığımız (başarıyla aranmış) adres başa geçer. Yeniden bağlanırken başlamış
    // arama sürücüde zaman aşımıyla biter (bayat kuşak).
    if let Some((g, _)) = last_pinned_dial(&r) {
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
    }
    r.take_actions();
    p2.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let (g, a) = pending_or_next_dial(&mut r);
    assert_eq!(a, addr(), "kararlı adres önce aranır");
    let (l, _p3) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.at(sock("203.0.113.9:47001"))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(stored(&st.inner), vec![sock("203.0.113.9:47001"), addr()]);
    assert_eq!(st.counts().1, saves1 + 2);
}

#[test]
fn manual_address_has_priority_and_failed_dials_rotate_stored_addresses() {
    let list = [
        "192.168.1.21:47000",
        "192.168.1.22:47000",
        "192.168.1.23:47000",
    ];
    // Yerel 0x50 < eş 0x90: hemen arar; başarısız aramada sıradaki kayıtlı adres.
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    let mut seen = Vec::new();
    let (mut g, a) = last_pinned_dial(&r).unwrap();
    seen.push(a);
    for _ in 0..3 {
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
        r.pump();
        let (g2, a) = next_pinned_dial(&mut r);
        g = g2;
        seen.push(a);
    }
    let want: Vec<SocketAddr> = list.iter().chain(&list[..1]).map(|a| sock(a)).collect();
    assert_eq!(seen, want, "kayıtlı adresler sırayla, döngüsel");
    assert_eq!(r.s.state(), SessionState::Connecting);

    // Elle girilen adres öncelikli ve başarısızlıkta değiştirilmez.
    let manual = sock("198.51.100.5:47000");
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.s.set_peer_address(PeerAddr::new(manual));
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, a) = last_pinned_dial(&r).unwrap();
    assert_eq!(a, manual);
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    assert_eq!(next_pinned_dial(&mut r).1, manual);

    // Büyük anahtarlı taraf da kayıtlı adresi kullanır (bekleme süresinden sonra).
    let mut r = Rig::new(store_with_addrs(SMALL_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(last_pinned_dial(&r).is_none());
    assert_eq!(next_pinned_dial(&mut r).1, sock(list[0]));

    // Geri döngü adresi politika kapalıyken kullanılmaz.
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &["127.0.0.1:47000"]));
    assert!(!r.s.has_stored_peer_address() && !r.s.knows_peer_address());
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(r.errors().contains(&text::WAITING_FOR_PEER));
    let r = Rig::with(
        store_with_addrs(BIG_PEER, &["127.0.0.1:47000"]),
        loopback_cfg(),
    );
    assert!(r.s.has_stored_peer_address());
}

#[test]
fn forget_renew_and_peer_replacement_erase_stored_addresses() {
    // Eşi unut.
    let st = store_with_addrs(BIG_PEER, &["192.168.1.21:47000"]);
    let mut r = Rig::new(st.clone());
    assert!(r.s.has_stored_peer_address());
    r.cmd(SessionCommand::ForgetPeer);
    assert!(!r.s.has_stored_peer_address() && !r.s.knows_peer_address());
    let rec = st.load().unwrap().unwrap();
    assert!(rec.peer().is_none());
    assert_eq!(rec.peer_addr_count(), 0);

    // Unut, görüşme sırasında: adresler de gider; yeniden arama adres bilmez.
    let st = store(Some(BIG_PEER));
    let mut r = Rig::new(st.clone());
    let _p = connected(&mut r, BIG_PEER, true);
    assert_eq!(stored(st.as_ref()), vec![addr()]);
    r.cmd(SessionCommand::ForgetPeer);
    assert_eq!(st.load().unwrap().unwrap().peer_addr_count(), 0);
    assert!(!r.s.knows_peer_address());

    // Kimliği yenile.
    let st = store_with_addrs(BIG_PEER, &["192.168.1.21:47000"]);
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::RenewIdentity);
    assert_eq!(st.load().unwrap().unwrap().peer_addr_count(), 0);
    assert!(!r.s.has_stored_peer_address());

    // Eş değişimi (iki onayla): eski eşin adresleri silinir, yalnız yeni eşin adresi kalır.
    let st = store_with_addrs(SMALL_PEER, &["192.168.1.21:47000", "192.168.1.22:47000"]);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(pinned_in(&st), Some([BIG_PEER; 32]));
    assert_eq!(stored(st.as_ref()), vec![addr()]);
}

#[test]
fn unconfirmed_pairing_never_stores_addresses_and_confirmed_joiner_stores_candidates() {
    let cand = sock("192.168.1.30:47000");
    // (a) Katılımcı, yalnız yerel onay, eş kapatır: depo baytları aynı.
    for close in [true, false] {
        let st = store_with_addrs(SMALL_PEER, &["192.168.1.21:47000"]);
        let before = blob(&st);
        let mut r = Rig::new(st.clone());
        let code = invite_text(key(BIG_PEER), cand, Duration::from_secs(300), unix_now());
        r.cmd(SessionCommand::JoinWithInvite(code));
        let g = r.last_dial_generation().unwrap();
        let (l, p) = FakeLink::invited(key(BIG_PEER), true, [1, 2, 3, 4]);
        r.s.dial_result(g, Ok(l.at(sock("10.1.2.3:47002"))), r.now);
        r.pump();
        assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
        if close {
            r.cmd(SessionCommand::ConfirmSas(true));
            p.push(TransportEvent::Closed {
                code: Some(CloseCode::Normal),
                by_peer: true,
            });
            r.tick();
        } else {
            // Süre aşımı.
            r.advance(Duration::from_secs(600));
        }
        assert_eq!(r.s.state(), SessionState::Idle);
        assert_eq!(blob(&st), before, "onaysız eşleşme depoyu değiştirdi");
    }

    // (b) Host tarafında yerel ret: iz yok.
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::new(st.clone());
    let _p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(false));
    assert_eq!(blob(&st), before);
    assert!(!r.s.has_stored_peer_address());

    // (c) Katılımcı, iki onay: bağlanılan uzak adres önce, davet adayları sonra.
    let st = store(None);
    let mut r = Rig::new(st.clone());
    let code = invite_text(key(BIG_PEER), cand, Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    let g = r.last_dial_generation().unwrap();
    let (l, p) = FakeLink::invited(key(BIG_PEER), true, [1, 2, 3, 4]);
    r.s.dial_result(g, Ok(l.at(sock("10.1.2.3:47002"))), r.now);
    r.pump();
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(stored(st.as_ref()), vec![sock("10.1.2.3:47002"), cand]);
    assert!(r.s.has_stored_peer_address());

    // (d) Host, iki onay: yalnız bağlantının uzak adresi (kendi davet adayları değil).
    let st = store(None);
    let mut r = Rig::new(st.clone());
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(stored(st.as_ref()), vec![addr()]);
}

/// v1 kayıtla başlayan kurulum: eşleşmiş arama çalışır, ilk adres yazımı kaydı v2'ye
/// yükseltir (kimlik ve eş korunur).
#[test]
fn v1_record_is_upgraded_on_first_address_write() {
    let mut v1 = Vec::new();
    v1.extend_from_slice(b"SVSR");
    v1.push(1);
    v1.push(1);
    v1.extend_from_slice(&[7u8; 32]);
    v1.extend_from_slice(&[BIG_PEER; 32]);
    v1.extend_from_slice(&5u64.to_be_bytes());
    let st = Arc::new(MemoryStore::new());
    st.set_raw_blob(Some(&v1));
    let mut r = Rig::new(st.clone());
    assert!(r.s.is_paired() && !r.s.has_stored_peer_address());
    let _p = connected(&mut r, BIG_PEER, true);
    let b = blob(&st);
    assert_eq!(b.len(), sv_secrets::store::RECORD_LEN);
    assert_eq!(b[4], sv_secrets::store::RECORD_VERSION);
    let rec = st.load().unwrap().unwrap();
    assert_eq!(rec.identity_seed().expose(), &[7u8; 32]);
    assert_eq!(rec.peer().unwrap().public_key.as_bytes(), &[BIG_PEER; 32]);
    assert_eq!(stored(st.as_ref()), vec![addr()]);
}

/// İki ardışık katılma: ilki onaysız biter (yerel SAS reddi, eşin SAS reddi ya da arama
/// hatası), ikincisi iki onayla eşleşir. Depoya yalnız **ikinci** davetin adayları yazılır;
/// ilk davetin adayları bellekte kalıp sızmaz.
#[test]
fn second_join_stores_only_its_own_invite_candidates() {
    let first = sock("192.168.1.31:47000");
    let second = sock("192.168.1.32:47000");
    let remote = sock("10.1.2.3:47002");
    for how in ["local_reject", "peer_reject", "dial_error"] {
        let st = store(None);
        let before = blob(&st);
        let mut r = Rig::new(st.clone());

        // 1. katılma: onaysız biter.
        let code = invite_text(key(BIG_PEER), first, Duration::from_secs(300), unix_now());
        r.cmd(SessionCommand::JoinWithInvite(code));
        assert_eq!(r.s.state(), SessionState::Connecting, "{how}");
        let g = r.last_dial_generation().unwrap();
        if how == "dial_error" {
            r.s.dial_result(g, Err(NetError::RejectedByPeer), r.now);
            r.pump();
        } else {
            let (l, p) = FakeLink::invited(key(BIG_PEER), true, [1, 2, 3, 4]);
            r.s.dial_result(g, Ok(l.at(remote)), r.now);
            r.pump();
            assert_eq!(r.s.state(), SessionState::ConnectedProvisional, "{how}");
            if how == "local_reject" {
                r.cmd(SessionCommand::ConfirmSas(false));
            } else {
                p.push(TransportEvent::Control(ControlMessage::Bye {
                    reason: ByeReason::SasRejected,
                }));
                r.tick();
            }
        }
        r.advance(Duration::from_secs(1));
        assert_eq!(r.s.state(), SessionState::Idle, "{how}");
        assert_eq!(
            blob(&st),
            before,
            "{how}: onaysız katılma depoyu değiştirdi"
        );

        // 2. katılma: iki onayla eşleşir.
        r.take_actions();
        let code = invite_text(key(BIG_PEER), second, Duration::from_secs(300), unix_now());
        r.cmd(SessionCommand::JoinWithInvite(code));
        assert_eq!(r.s.state(), SessionState::Connecting, "{how}");
        let g = r.last_dial_generation().unwrap();
        let (l, p) = FakeLink::invited(key(BIG_PEER), true, [5, 6, 7, 8]);
        r.s.dial_result(g, Ok(l.at(remote)), r.now);
        r.pump();
        r.cmd(SessionCommand::ConfirmSas(true));
        p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
        r.tick();
        assert_eq!(r.s.state(), SessionState::Connected, "{how}");
        assert_eq!(
            stored(st.as_ref()),
            vec![remote, second],
            "{how}: ilk davetin adayı depoya sızdı"
        );
    }
}

// ---------------------------------------------------------------------------
// T010: bacak kimlikli tekilleştirme (ADR-002 Ek A) ve iki yönlü davet
// ---------------------------------------------------------------------------

fn keep_legs_sent(p: &Probe) -> Vec<LegId> {
    p.sent()
        .iter()
        .filter_map(|m| match m {
            ControlMessage::KeepLeg { leg } => Some(*leg),
            _ => None,
        })
        .collect()
}

fn t010_cfg() -> SessionConfig {
    test_ranges()
}

#[test]
fn decider_keeps_own_leg_sends_keep_leg_and_replaces_after_window() {
    // Yerel 0x50 < eş 0x90: karar veren.
    let mut r = Rig::with(store(Some(BIG_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial_generation().expect("küçük taraf hemen arar");
    let (own, po) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(own.leg(5)), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(keep_legs_sent(&po), vec![leg_id(5)]);
    assert!(po.media());
    // Pencere içinde gelen eş bacağı çifttir.
    r.advance(Duration::from_millis(500));
    let (dup, pd) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(dup.leg(3));
    assert_eq!(pd.closed(), Some(CloseCode::DuplicateLeg));
    assert!(po.closed().is_none());
    // Pencereden sonra gelen bacak: eş yolu yeniledi → yeni bacak eskinin yerini alır.
    r.advance(Duration::from_secs(3));
    let (fresh, pf) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(fresh.leg(7));
    assert_eq!(po.closed(), Some(CloseCode::Replaced));
    assert_eq!(keep_legs_sent(&pf), vec![leg_id(7)]);
    assert!(pf.media());
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(!r.has_event(|e| matches!(e, SessionEvent::Ended(_) | SessionEvent::Error(_))));
}

#[test]
fn decider_waits_settle_for_own_leg_then_takes_peer_leg() {
    let mut r = Rig::with(store(Some(BIG_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial_generation().unwrap();
    // Kendi aramamız sürerken yalnız eşin bacağı geldi: kısa süre beklenir.
    let (inc, pi) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(inc.leg(2));
    assert_eq!(r.s.state(), SessionState::Connecting);
    assert!(!pi.media() && keep_legs_sent(&pi).is_empty());
    // Kendi bacağımız gelirse o tutulur (Ek A kural 1), eşinki çift.
    let (own, po) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(own.leg(9)), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(keep_legs_sent(&po), vec![leg_id(9)]);
    assert_eq!(pi.closed(), Some(CloseCode::DuplicateLeg));

    // Kendi bacağımız gelmezse `leg_settle` sonunda eşinki alınır.
    let mut r = Rig::with(store(Some(BIG_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let (inc, pi) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(inc.leg(2));
    r.advance(Duration::from_millis(300));
    assert_eq!(r.s.state(), SessionState::Connecting);
    r.advance(Duration::from_millis(300));
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(keep_legs_sent(&pi), vec![leg_id(2)]);
    assert!(pi.media());
}

#[test]
fn follower_waits_for_keep_leg_and_times_out() {
    // Yerel 0x50 > eş 0x10: KeepLeg bekleyen.
    let mut r = Rig::with(store(Some(SMALL_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r
        .last_dial_generation()
        .expect("T010: büyük taraf da hemen arar");
    let (own, po) = FakeLink::pinned(key(SMALL_PEER), true);
    r.s.dial_result(g, Ok(own.leg(9)), r.now);
    r.pump();
    let (inc, pi) = FakeLink::pinned(key(SMALL_PEER), false);
    r.incoming(inc.leg(4));
    r.tick();
    // Karar gelmeden ses yok, durum değişmez.
    assert_eq!(r.s.state(), SessionState::Connecting);
    assert!(!po.media() && !pi.media());
    assert!(keep_legs_sent(&po).is_empty() && keep_legs_sent(&pi).is_empty());
    // Yanlış kimlikli KeepLeg yok sayılır; doğru olan bacağı seçer.
    pi.push(TransportEvent::Control(ControlMessage::KeepLeg {
        leg: leg_id(1),
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connecting);
    po.push(TransportEvent::Control(ControlMessage::KeepLeg {
        leg: leg_id(9),
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(po.media());
    assert_eq!(pi.closed(), Some(CloseCode::DuplicateLeg));
    assert!(po.closed().is_none());

    // KeepLeg hiç gelmezse: pencere sonunda `KeepLegTimeout` ve yeniden arama.
    let mut r = Rig::with(store(Some(SMALL_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial_generation().unwrap();
    let (own, po) = FakeLink::pinned(key(SMALL_PEER), true);
    r.s.dial_result(g, Ok(own.leg(9)), r.now);
    r.pump();
    r.take_actions();
    r.advance(Duration::from_millis(2900));
    assert!(po.closed().is_none());
    r.advance(Duration::from_millis(200));
    assert_eq!(po.closed(), Some(CloseCode::KeepLegTimeout));
    assert_eq!(r.s.state(), SessionState::Connecting);
    assert!(r.last_dial_generation().is_some(), "yeniden arama");
}

#[test]
fn stale_pinned_leg_is_not_accepted_in_listening() {
    let mut r = Rig::with(store(Some(BIG_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial_generation().unwrap();
    r.cmd(SessionCommand::HangUp);
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    assert_eq!(r.s.state(), SessionState::Listening);
    let (late, pl) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(late.leg(1)), r.now);
    r.pump();
    assert_eq!(
        pl.closed(),
        Some(CloseCode::Busy),
        "bayat bacak, Normal değil"
    );
    assert_eq!(r.s.state(), SessionState::Listening);
}

#[test]
fn call_cancels_hanging_dial() {
    let mut r = Rig::with(store(Some(BIG_PEER)), t010_cfg());
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let g1 = r.last_dial_generation().unwrap();
    r.cmd(SessionCommand::HangUp);
    r.take_actions();
    // Önceki arama asılı (sonuç gelmedi): yeni arama onu beklemez.
    r.cmd(SessionCommand::CallPairedPeer);
    let g2 = r.last_dial_generation().expect("yeni arama hemen");
    assert_ne!(g1, g2);
}

/// İki yönlü davet: yanıt kodu üretimi için gerçek davet + yanıt metni.
fn response_text(host: PublicKey, joiner: PublicKey, cand: SocketAddr) -> SecretString {
    let invite = invite_text(host, addr(), Duration::from_secs(300), unix_now());
    let code = sv_net::invite::InviteCode::decode(invite.expose()).unwrap();
    let mut c = CandidateList::new();
    c.push(Candidate::new(cand).unwrap()).unwrap();
    sv_net::invite::ResponseCode::create(&code, joiner, &c).unwrap()
}

#[test]
fn host_accepts_response_and_dials_joiner() {
    let joiner_addr: SocketAddr = "203.0.113.9:51000".parse().unwrap();
    // Oda yokken yanıt kodu reddedilir.
    let mut r = Rig::with(store(None), t010_cfg());
    r.cmd(SessionCommand::AcceptInviteResponse(response_text(
        key(LOCAL),
        key(BIG_PEER),
        joiner_addr,
    )));
    assert!(r.errors().contains(&text::RESPONSE_NO_ROOM));

    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    r.cmd(SessionCommand::AcceptInviteResponse(SecretString::new(
        "SVR1NOTACODE".into(),
    )));
    assert!(r.errors().contains(&text::RESPONSE_INVALID));
    r.take_actions();
    r.cmd(SessionCommand::AcceptInviteResponse(response_text(
        key(LOCAL),
        key(BIG_PEER),
        joiner_addr,
    )));
    let g = r
        .actions
        .iter()
        .find_map(|a| match a {
            NetAction::DialJoiner {
                generation, addrs, ..
            } if addrs.len() == 1 && addrs[0].expose() == joiner_addr => Some(*generation),
            _ => None,
        })
        .expect("DialJoiner");
    assert!(r.errors().contains(&text::RESPONSE_ACCEPTED));
    assert_eq!(r.s.state(), SessionState::Listening);
    // Host'un katılımcıya açtığı bacak (host = biz, karar veren = küçük anahtar = biz).
    let (l, p) = FakeLink::invited(key(BIG_PEER), true, [1, 2, 3, 4]);
    r.s.dial_result(g, Ok(l.host(true).leg(6)), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert_eq!(keep_legs_sent(&p), vec![leg_id(6)]);
    assert!(r.has_event(|e| matches!(e, SessionEvent::SasPrompt { .. })));
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::RevokeInvite))
    );
    // Katılımcının aynı anda açtığı diğer bacak çifttir.
    let (other, po) = FakeLink::invited(key(BIG_PEER), false, [1, 2, 3, 4]);
    r.incoming(other.leg(2));
    assert_eq!(po.closed(), Some(CloseCode::DuplicateLeg));
    assert!(p.closed().is_none());

    // Delme başarısız: oda açık kalır, açık ileti.
    let mut r = Rig::with(store(None), t010_cfg());
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    r.cmd(SessionCommand::AcceptInviteResponse(response_text(
        key(LOCAL),
        key(BIG_PEER),
        joiner_addr,
    )));
    let g = r
        .actions
        .iter()
        .find_map(|a| match a {
            NetAction::DialJoiner { generation, .. } => Some(*generation),
            _ => None,
        })
        .unwrap();
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    assert!(r.errors().contains(&text::RESPONSE_UNREACHABLE));
    assert_eq!(r.s.state(), SessionState::Listening);
}

#[test]
fn joiner_shows_response_and_accepts_host_leg_after_keep_leg() {
    // Yerel 0x50 > host 0x10: katılımcı KeepLeg bekler.
    let mut r = Rig::with(store(None), t010_cfg());
    let code = invite_text(
        key(SMALL_PEER),
        addr(),
        Duration::from_secs(300),
        unix_now(),
    );
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::Joining(Some(_))))
    );
    assert_eq!(r.listening(), Some(true));
    r.s.response_created(Ok(SecretString::new("SVR1X".into())));
    r.pump();
    assert!(r.has_event(|e| matches!(e, SessionEvent::ResponseReady(_))));
    // Host'un açtığı bacak (gelen; host değiliz).
    let (l, p) = FakeLink::invited(key(SMALL_PEER), false, [5, 6, 7, 8]);
    r.incoming(l.host(false).leg(3));
    assert_eq!(r.s.state(), SessionState::Connecting);
    assert!(!r.has_event(|e| matches!(e, SessionEvent::SasPrompt { .. })));
    p.push(TransportEvent::Control(ControlMessage::KeepLeg {
        leg: leg_id(3),
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert!(r.has_event(|e| matches!(e, SessionEvent::SasPrompt { .. })));
    assert!(p.media());
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::Joining(None)))
    );
    // Kendi davet aramamızın geç sonucu çifttir.
    let g = r.last_dial_generation().unwrap();
    let (late, pl) = FakeLink::invited(key(SMALL_PEER), true, [5, 6, 7, 8]);
    r.s.dial_result(g, Ok(late.host(false).leg(4)), r.now);
    r.pump();
    assert!(matches!(
        pl.closed(),
        Some(CloseCode::DuplicateLeg | CloseCode::Busy)
    ));
    assert!(p.closed().is_none());
}

#[test]
fn joiner_cancel_stops_waiting() {
    let mut r = Rig::with(store(None), t010_cfg());
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connecting);
    r.cmd(SessionCommand::CancelInvite);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.listening(), Some(false));
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::Joining(None)))
    );
    assert!(
        r.actions
            .iter()
            .any(|a| matches!(a, NetAction::CancelDials))
    );
}

// ---------------------------------------------------------------------------
// T010: aday güncellemesi ve yeniden bağlanma
// ---------------------------------------------------------------------------

/// `sv-core`'un kabul ettiği adaylar (ör. çok noktaya yayın tel biçiminde zaten reddedilir).
fn cand_list(addrs: &[&str]) -> CandidateList {
    let mut l = CandidateList::new();
    for a in addrs {
        if let Ok(c) = Candidate::new(sock(a)) {
            l.push(c).unwrap();
        }
    }
    l
}

/// Bekleyen (henüz alınmamış) ya da sonraki `DialPinned`.
fn pending_or_next_dial(r: &mut Rig) -> (u64, SocketAddr) {
    if let Some(d) = last_pinned_dial(r) {
        r.take_actions();
        return d;
    }
    next_pinned_dial(r)
}

fn sent_updates(p: &Probe) -> usize {
    p.sent()
        .iter()
        .filter(|m| matches!(m, ControlMessage::CandidateUpdate { .. }))
        .count()
}

/// Sabit kipte `Bağlı` (yerel 0x50 karar veren) + bağlantı sondası.
fn connected_decider(addrs: &[&str]) -> (Rig, Probe) {
    let mut r = Rig::with(store_with_addrs(BIG_PEER, addrs), t010_cfg());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000"), sock("203.0.113.5:47000")]);
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = last_pinned_dial(&r).unwrap();
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock(addrs[0]))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    (r, p)
}

#[test]
fn candidate_update_is_sent_on_connect_and_rate_limited() {
    let (mut r, p) = connected_decider(&["198.51.100.7:47000"]);
    r.tick();
    assert_eq!(sent_updates(&p), 1, "bağlanınca bir kez");
    let got = p.sent().into_iter().find_map(|m| match m {
        ControlMessage::CandidateUpdate { candidates } => Some(candidates),
        _ => None,
    });
    assert_eq!(got.unwrap().len(), 2);
    // Ağ değişti (yeni yerel adres): hemen değil, 5 s aralıkla.
    r.s.set_local_candidates(vec![sock("10.0.0.9:47000")]);
    r.advance(Duration::from_secs(1));
    assert_eq!(sent_updates(&p), 1);
    r.advance(Duration::from_secs(4));
    assert_eq!(sent_updates(&p), 2);
    // Değişmeyen liste yeniden gönderilmez.
    r.s.set_local_candidates(vec![sock("10.0.0.9:47000")]);
    r.advance(Duration::from_secs(6));
    assert_eq!(sent_updates(&p), 2);
}

#[test]
fn candidate_update_is_not_sent_to_provisional_peer() {
    let mut r = Rig::with(store(None), t010_cfg());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000")]);
    let p = host_to_provisional(&mut r, BIG_PEER);
    r.advance(Duration::from_secs(6));
    assert_eq!(sent_updates(&p), 0);
}

#[test]
fn single_address_change_reconnects_via_learned_candidate_with_backoff() {
    let old = "198.51.100.7:47000";
    let (mut r, p) = connected_decider(&[old]);
    let t_start = r.now;
    // Eş yeni adresini bildirir; geri döngü, çok noktaya yayın, port 0 ve kendi adresimiz
    // süzülür.
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&[
            "127.0.0.1:47000",
            "224.0.0.1:47000",
            "192.168.1.5:47000",
            "203.0.113.50:47001",
        ]),
    }));
    r.tick();
    // Yol ölür (eşin eski adresi geçersiz).
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let mut dials = Vec::new();
    let mut at = Vec::new();
    let (mut g, mut a) = pending_or_next_dial(&mut r);
    for _ in 0..4 {
        dials.push(a);
        at.push(r.now);
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
        r.pump();
        (g, a) = next_pinned_dial(&mut r);
    }
    dials.push(a);
    assert!(dials.contains(&sock("203.0.113.50:47001")), "{dials:?}");
    assert!(dials.contains(&sock(old)));
    for bad in ["127.0.0.1:47000", "224.0.0.1:47000", "192.168.1.5:47000"] {
        assert!(!dials.contains(&sock(bad)), "{bad}");
    }
    // Geri çekilme artar (0,5 s → 1 → 2 → 4; 100 ms adımla ölçülür).
    let gaps: Vec<u128> = at.windows(2).map(|w| (w[1] - w[0]).as_millis()).collect();
    assert!(gaps.windows(2).all(|w| w[1] > w[0]), "{gaps:?}");
    // Yeni adresle bağlanılır.
    let (l, p2) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(2).at(sock("203.0.113.50:47001"))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p2.media());
    assert!(r.now - t_start < Duration::from_secs(60));
    assert!(!r.has_event(|e| matches!(e, SessionEvent::Ended(_))));
}

#[test]
fn double_address_change_ends_with_new_invite_required() {
    let (mut r, p) = connected_decider(&["198.51.100.7:47000"]);
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let t0 = r.now;
    let mut n = 0;
    while r.s.state() == SessionState::Reconnecting && r.now - t0 < Duration::from_secs(70) {
        if let Some((g, _)) = last_pinned_dial(&r) {
            n += 1;
            r.take_actions();
            r.s.dial_result(g, Err(NetError::Timeout), r.now);
            r.pump();
        }
        r.take_actions();
        r.advance(Duration::from_millis(100));
    }
    assert_eq!(r.s.state(), SessionState::NewInviteRequired);
    let took = r.now - t0;
    assert!(
        took >= Duration::from_secs(60) && took < Duration::from_secs(61),
        "{took:?}"
    );
    assert!(r.errors().contains(&text::NEW_INVITE_REQUIRED));
    // 0,5+1+2+4+8+8+… ≈ 60 s içinde en çok ~12 deneme (sürekli yoklama yok).
    assert!((5..=14).contains(&n), "deneme {n}");
}

#[test]
fn incoming_candidate_updates_are_rate_limited() {
    let (mut r, p) = connected_decider(&["198.51.100.7:47000"]);
    for a in [
        "203.0.113.61:1000",
        "203.0.113.62:1000",
        "203.0.113.63:1000",
        "203.0.113.64:1000",
    ] {
        p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
            candidates: cand_list(&[a]),
        }));
    }
    r.tick();
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    let mut seen = Vec::new();
    for _ in 0..4 {
        let (g, a) = pending_or_next_dial(&mut r);
        seen.push(a);
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
        r.pump();
    }
    // Kova 3: üçüncü güncelleme uygulandı, dördüncü atıldı.
    assert!(seen.contains(&sock("203.0.113.63:1000")), "{seen:?}");
    assert!(!seen.contains(&sock("203.0.113.64:1000")), "{seen:?}");
}

#[test]
fn connection_mode_reflects_real_link() {
    use sv_core::engine::ConnectionMode;
    use sv_engine::session::connection_mode_text;
    // LAN adresiyle doğrudan.
    let (r, _p) = connected_decider(&["192.168.1.20:47000"]);
    assert_eq!(r.s.connection_mode(), ConnectionMode::Lan);
    // Genel IPv4, iki taraf aynı anda arıyor (eşin bacağı + kendi aramamız sürüyor) → delinmiş.
    let mut r = Rig::with(
        store_with_addrs(BIG_PEER, &["198.51.100.7:47000"]),
        t010_cfg(),
    );
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, _p) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(l.leg(2).at(sock("198.51.100.7:47000")));
    r.advance(Duration::from_millis(600));
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(r.s.connection_mode(), ConnectionMode::Punched);
    // Genel IPv4, yalnız kendi aramamız → doğrudan.
    let (r, _p) = connected_decider(&["198.51.100.7:47000"]);
    assert_eq!(r.s.connection_mode(), ConnectionMode::DirectV4);
    let (r, _p) = connected_decider(&["[2001:db8::7]:47000"]);
    assert_eq!(r.s.connection_mode(), ConnectionMode::Ipv6);
    let (mut r, p) = connected_decider(&["100.100.1.2:47000"]);
    assert_eq!(r.s.connection_mode(), ConnectionMode::Overlay);
    assert!(connection_mode_text(ConnectionMode::Overlay).contains("Tailscale"));
    // Bağlantı yokken bilinmiyor.
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.connection_mode(), ConnectionMode::Unknown);
}

// ---------------------------------------------------------------------------
// T010 1. inceleme düzeltmeleri (ORTA-2: O3, D1, D4)
// ---------------------------------------------------------------------------

fn pinned_dial_addrs(r: &Rig) -> Option<(u64, Vec<SocketAddr>)> {
    r.actions.iter().rev().find_map(|a| match a {
        NetAction::DialPinned {
            generation, addrs, ..
        } => Some((*generation, addrs.iter().map(PeerAddr::expose).collect())),
        _ => None,
    })
}

/// D4: sabit kipte tüm kayıtlı adresler tek aramada listelenir (sürücü kademeli paralel dener);
/// birincil hedef önce, elle girilen adres tek başına.
#[test]
fn pinned_dial_lists_all_stored_addresses_primary_first() {
    let list = [
        "192.168.1.21:47000",
        "192.168.1.22:47000",
        "192.168.1.23:47000",
    ];
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs, list.iter().map(|a| sock(a)).collect::<Vec<_>>());
    // Başarısız tur: sonraki turun birincil hedefi sıradaki adres, liste yine tam.
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    let (_, a) = next_pinned_dial(&mut r);
    assert_eq!(a, sock(list[1]));
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs.len(), 3);
    r.cmd(SessionCommand::HangUp);

    // Elle girilen adres: yalnız o.
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.s.set_peer_address(PeerAddr::new(sock("198.51.100.4:47000")));
    r.cmd(SessionCommand::CallPairedPeer);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs, vec![sock("198.51.100.4:47000")]);
}

/// D1: başka anahtarla yanıt veren adres elenir ve arama kalan adreslerle sürer; tüm adresler
/// tükenince ölümcül ("anahtar uyuşmuyor") hata. Elenen adresler yalnız bellekten çıkar.
#[test]
fn key_mismatch_drops_that_address_and_continues_until_exhausted() {
    let list = [
        "192.168.1.21:47000",
        "192.168.1.22:47000",
        "192.168.1.23:47000",
    ];
    let st = store_with_addrs(BIG_PEER, &list);
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = pinned_dial_addrs(&r).unwrap();
    // Sürücü: ilk adres yanlış anahtar, diğerleri yanıtsız.
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock(list[0])));
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connecting);
    assert!(!r.errors().contains(&text::KEY_MISMATCH));
    let (g, a) = next_pinned_dial(&mut r);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert!(!addrs.contains(&sock(list[0])), "elenen adres yine arandı");
    assert_eq!(addrs.len(), 2);
    assert_ne!(a, sock(list[0]));
    // Kalan iki adres de yanlış anahtar: sürücü tek `PeerKeyMismatch` verir → ölümcül.
    r.s.dial_result(g, Err(NetError::PeerKeyMismatch), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::KEY_MISMATCH));
    // Kayıt değişmedi (eleme yalnız bellekte; DPAPI yazımı yok).
    assert_eq!(stored(st.as_ref()).len(), 3);
}

/// D1: turdaki tüm adresler yanlış anahtar → adres kalmaz → ölümcül; `RejectedByPeer` adres
/// kalsa bile ölümcüldür; elle girilen adreste yanlış anahtar ölümcüldür (elenmez).
#[test]
fn key_mismatch_of_all_addresses_and_rejection_are_fatal() {
    let list = ["192.168.1.21:47000", "192.168.1.22:47000"];
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs.len(), 2);
    r.s.dial_result(g, Err(NetError::PeerKeyMismatch), r.now);
    r.pump();
    // Turda aranan tüm adresler elendi → adres kalmadı → ölümcül.
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::KEY_MISMATCH));

    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = pinned_dial_addrs(&r).unwrap();
    r.s.dial_result(g, Err(NetError::RejectedByPeer), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(!r.errors().is_empty());

    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.s.set_peer_address(PeerAddr::new(sock("198.51.100.4:47000")));
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = pinned_dial_addrs(&r).unwrap();
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock("198.51.100.4:47000")));
    r.s.dial_result(g, Err(NetError::PeerKeyMismatch), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::KEY_MISMATCH));
}

/// O3, katılımcı: host'un iki yönlü davetle açtığı (gelen) bacağın kaynak adresi eşleşmede
/// davetteki adresin **arkasına** yazılır.
#[test]
fn joiner_pairing_stores_invite_address_before_incoming_source() {
    let st = store(None);
    let mut r = Rig::with(st.clone(), t010_cfg());
    let code = invite_text(
        key(SMALL_PEER),
        addr(),
        Duration::from_secs(300),
        unix_now(),
    );
    r.cmd(SessionCommand::JoinWithInvite(code));
    let nat_src = sock("198.51.100.77:40000");
    let (l, p) = FakeLink::invited(key(SMALL_PEER), false, [5, 6, 7, 8]);
    r.incoming(l.host(false).leg(3).at(nat_src));
    p.push(TransportEvent::Control(ControlMessage::KeepLeg {
        leg: leg_id(3),
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    // T016-B (T016-D3 kalanı): listenin başında yalnız el sıkışmasıyla kanıtlanmış adres
    // durabilir; davetteki adres kanıtsızdır, gelen bacağın kaynağı kanıtlıdır. Davet adresi
    // korunur (O3: kayıttan atılmaz).
    assert_eq!(stored(st.as_ref()), vec![nat_src, addr()]);
}

/// O3, host: yanıt kodundaki adres kararlıdır; katılımcının (gelen) bacağının kaynak adresi
/// arkasına yazılır.
#[test]
fn host_pairing_stores_response_address_before_incoming_source() {
    let st = store(None);
    let mut r = Rig::with(st.clone(), t010_cfg());
    let joiner_addr = sock("203.0.113.9:51000");
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    r.cmd(SessionCommand::AcceptInviteResponse(response_text(
        key(LOCAL),
        key(BIG_PEER),
        joiner_addr,
    )));
    let nat_src = sock("198.51.100.66:61000");
    let (l, p) = FakeLink::invited(key(BIG_PEER), false, [1, 2, 3, 4]);
    r.incoming(l.leg(2).at(nat_src));
    for _ in 0..20 {
        r.advance(Duration::from_millis(100));
    }
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    // T016-B: yalnız kanıtlı adres başta (yanıt kodundaki adres kanıtsız; korunur).
    assert_eq!(stored(st.as_ref()), vec![nat_src, joiner_addr]);
}

// ---------------------------------------------------------------------------
// T010-B bakım turu (DÜŞÜK-C, DÜŞÜK-D, DÜŞÜK-E)
// ---------------------------------------------------------------------------

const MAX_CANDIDATES: usize = sv_core::net::control::MAX_CANDIDATES;

/// DÜŞÜK-C: davetle katılma aramasında bildirilen adres uyuşmazlığı sabitlenmiş eşin adres
/// listesine dokunmaz (yalnız `DialPinned` kuşağı eleme yapar).
#[test]
fn invite_dial_mismatch_does_not_touch_pinned_peer_addresses() {
    let list = ["192.168.1.21:47000", "192.168.1.22:47000"];
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    // Başka bir host'un daveti; adayı sabitlenmiş eşin kayıtlı adresiyle aynı.
    let code = invite_text(
        key(SMALL_PEER),
        sock(list[0]),
        Duration::from_secs(300),
        unix_now(),
    );
    r.cmd(SessionCommand::JoinWithInvite(code));
    let g = r.last_dial_generation().unwrap();
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock(list[0])));
    assert_eq!(r.s.addr_mismatch_count(), 0, "davet kuşağı sayılmadı");
    r.cmd(SessionCommand::CancelInvite);
    assert_eq!(r.s.state(), SessionState::Idle);
    r.take_actions();
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs, vec![sock(list[0]), sock(list[1])]);
    // Sabit kip kuşağında aynı bildirim elemeyi yapar.
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock(list[0])));
    assert_eq!(r.s.addr_mismatch_count(), 1);
}

/// DÜŞÜK-D: D1 elemesi yalnız süreç belleğindedir. Sonraki başarılı bağlantıda diske yazılan
/// listede elenen adres **korunur** ve sona düşer; o süreçte aramada atlanmaya devam eder.
#[test]
fn eliminated_address_is_kept_on_disk_but_moved_last() {
    let list = [
        "192.168.1.21:47000",
        "192.168.1.22:47000",
        "192.168.1.23:47000",
    ];
    let st = store_with_addrs(BIG_PEER, &list);
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = pinned_dial_addrs(&r).unwrap();
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock(list[0])));
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    let (g, a) = next_pinned_dial(&mut r);
    assert_ne!(a, sock(list[0]));
    // Eş ikinci adreste bağlanır (bizim aramamız): o adres başa, elenen adres sona.
    let (l, _p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.at(sock(list[1]))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(
        stored(st.as_ref()),
        vec![sock(list[1]), sock(list[2]), sock(list[0])]
    );
}

/// DÜŞÜK-E: o turda aranan adreslerin hepsi yanlış anahtar verse de halkada aranmamış adres
/// kaldıysa (kayıtlı + eşin bildirdiği adresler > tur başına [`MAX_CANDIDATES`]) arama
/// ölümcül değildir; sonraki tur kalan adresleri arar.
#[test]
fn key_mismatch_with_addresses_left_is_not_fatal() {
    let stored_list = [
        "198.51.100.1:47000",
        "198.51.100.2:47000",
        "198.51.100.3:47000",
        "198.51.100.4:47000",
    ];
    let (mut r, p) = connected_decider(&stored_list);
    // Ev içi adresler (T016-A): kalıcı kayıtta dış adreslerin arkasına düşer, kayıt (4 dış
    // adres) değişmez; halka 4 kayıtlı + 6 öğrenilmiş = 10 adres kalır.
    let learned = [
        "10.0.0.31:47000",
        "10.0.0.32:47000",
        "10.0.0.33:47000",
        "10.0.0.34:47000",
        "10.0.0.35:47000",
        "10.0.0.36:47000",
    ];
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&learned),
    }));
    r.tick();
    r.take_actions();
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let mut found = None;
    for _ in 0..200 {
        found = pinned_dial_addrs(&r);
        if found.is_some() {
            break;
        }
        r.advance(Duration::from_millis(100));
    }
    let (g, first_round) = found.expect("yeniden arama yok");
    r.take_actions();
    assert_eq!(first_round.len(), MAX_CANDIDATES);
    r.s.dial_result(g, Err(NetError::PeerKeyMismatch), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Reconnecting, "ölümcül sayıldı");
    assert!(!r.errors().contains(&text::KEY_MISMATCH));
    let (_, _) = next_pinned_dial(&mut r);
    let (_, rest) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(rest.len(), 10 - MAX_CANDIDATES);
    assert!(rest.iter().all(|a| !first_round.contains(a)), "{rest:?}");
}

// ---------------------------------------------------------------------------
// T010-B dar inceleme düzeltmeleri (ORTA-1, DÜŞÜK-1, DÜŞÜK-2)
// ---------------------------------------------------------------------------

/// Elenene kadar arar: `addrs` içindeki `bad` başka anahtarla yanıt verir, tur o hatayla biter.
fn dial_round_with_mismatch(r: &mut Rig, bad: &[&str], err: NetError) -> Vec<SocketAddr> {
    let (g, addrs) = pinned_dial_addrs(r).expect("DialPinned yok");
    for b in bad {
        r.s.dial_addr_mismatch(g, PeerAddr::new(sock(b)));
    }
    r.s.dial_result(g, Err(err), r.now);
    r.pump();
    addrs
}

/// ORTA-1: eş kimliğini yeniledi; kayıtlı X adresi yeni anahtarla yanıt verdiği için elendi.
/// Davetle (biz host, yanıt kodu adresi X, eş gelen bağlantıyla Y'den) yeni anahtarla yeniden
/// eşleşince eleme temizlenir: X kayıtta önce gelir ve sonraki aramada aranır.
#[test]
fn re_pairing_with_new_key_clears_skipped_addresses() {
    const NEW_KEY: u8 = 0x95; // LOCAL (0x50) küçük: karar veren biziz.
    let x = "203.0.113.9:51000";
    let st = store_with_addrs(BIG_PEER, &[x]);
    let mut r = Rig::with(st.clone(), t010_cfg());
    r.cmd(SessionCommand::CallPairedPeer);
    dial_round_with_mismatch(&mut r, &[x], NetError::PeerKeyMismatch);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::KEY_MISMATCH));
    assert_eq!(r.s.skipped_addr_count(), 1);

    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created(Ok(SecretString::new("x".into())));
    r.pump();
    r.cmd(SessionCommand::AcceptInviteResponse(response_text(
        key(LOCAL),
        key(NEW_KEY),
        sock(x),
    )));
    let nat_src = sock("198.51.100.66:61000");
    let (l, p) = FakeLink::invited(key(NEW_KEY), false, [1, 2, 3, 4]);
    r.incoming(l.leg(2).at(nat_src));
    for _ in 0..20 {
        r.advance(Duration::from_millis(100));
    }
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(pinned_in(&st), Some([NEW_KEY; 32]));
    r.cmd(SessionCommand::HangUp);
    r.take_actions();
    r.cmd(SessionCommand::CallPairedPeer);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert!(addrs.contains(&sock(x)), "X aranmadı: {addrs:?}");
    // T016-B: kanıtlı (gelen bacağın) adres başta; X kanıtsız ama aranır.
    assert_eq!(addrs.first(), Some(&nat_src));
    assert_eq!(stored(st.as_ref()), vec![nat_src, sock(x)]);
    assert_eq!(r.s.skipped_addr_count(), 0);
}

/// DÜŞÜK-1: tüm kayıtlı adresler bu süreçte elendiyse kullanıcının "Ara"sı elemeyi temizler ve
/// kayıtlı adresleri yeniden dener. Otomatik yeniden bağlanma turu temizlemez.
#[test]
fn user_call_retries_skipped_addresses_but_reconnect_does_not() {
    let list = ["192.168.1.21:47000", "192.168.1.22:47000"];
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    dial_round_with_mismatch(&mut r, &list, NetError::PeerKeyMismatch);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.s.skipped_addr_count(), 2);
    r.take_actions();
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(!r.errors().contains(&text::WAITING_FOR_PEER));
    let (_, addrs) = pinned_dial_addrs(&r).expect("yeniden denenmedi");
    assert_eq!(addrs, vec![sock(list[0]), sock(list[1])]);
    assert_eq!(r.s.skipped_addr_count(), 0);

    // Yeniden bağlanma: bağlıyken bir adres elenir, yol ölür; otomatik turlar elenen adresi
    // aramaz (temizleme yok).
    let (mut r, p) = connected_decider(&list);
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Reconnecting);
    let mut found = None;
    for _ in 0..200 {
        found = pinned_dial_addrs(&r);
        if found.is_some() {
            break;
        }
        r.advance(Duration::from_millis(100));
    }
    let (g, _) = found.unwrap();
    r.take_actions();
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock(list[1])));
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    for _ in 0..3 {
        let (g, _) = next_pinned_dial(&mut r);
        let (_, addrs) = pinned_dial_addrs(&r).unwrap();
        assert!(!addrs.contains(&sock(list[1])), "{addrs:?}");
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
        r.pump();
    }
    assert_eq!(r.s.skipped_addr_count(), 1);
}

/// DÜŞÜK-2: eşi unutmak ve kimliği yenilemek elemeyi temizler.
#[test]
fn forget_and_renew_clear_skipped_addresses() {
    let list = ["192.168.1.21:47000", "192.168.1.22:47000"];
    for cmd in [SessionCommand::ForgetPeer, SessionCommand::RenewIdentity] {
        let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
        r.cmd(SessionCommand::CallPairedPeer);
        dial_round_with_mismatch(&mut r, &list[..1], NetError::Timeout);
        assert_eq!(r.s.skipped_addr_count(), 1);
        r.cmd(SessionCommand::HangUp);
        r.cmd(cmd);
        assert_eq!(r.s.skipped_addr_count(), 0);
    }
}

/// DÜŞÜK-2: elenen adreste bizim aramamız başarılı olursa adres elemeden düşer ve yeniden
/// adres halkasına girer.
#[test]
fn successful_dial_to_skipped_address_restores_it() {
    let list = ["192.168.1.21:47000", "192.168.1.22:47000"];
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    dial_round_with_mismatch(&mut r, &list[..1], NetError::Timeout);
    let (g, _) = next_pinned_dial(&mut r);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs, vec![sock(list[1])], "elenen adres atlanır");
    // Elle verilen adresle X'e ulaşılır (eş artık orada).
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    r.cmd(SessionCommand::HangUp);
    r.s.set_peer_address(PeerAddr::new(sock(list[0])));
    r.take_actions();
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs, vec![sock(list[0])]);
    let (l, _p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.at(sock(list[0]))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(r.s.skipped_addr_count(), 0);
    r.cmd(SessionCommand::HangUp);
    r.take_actions();
    r.cmd(SessionCommand::CallPairedPeer);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs.len(), 2, "{addrs:?}");
    assert!(addrs.contains(&sock(list[0])) && addrs.contains(&sock(list[1])));
}

/// DÜŞÜK-2: eleme listesi en çok 16 adres tutar; 17. eleme **en eskisini** düşürür ve o adres
/// yeniden aranır.
#[test]
fn skipped_address_list_is_bounded_and_drops_the_oldest() {
    let list = ["192.168.1.21:47000", "192.168.1.22:47000"];
    let mut r = Rig::new(store_with_addrs(BIG_PEER, &list));
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = pinned_dial_addrs(&r).unwrap();
    // İlk eleme kayıtlı adres; 15 tane daha (kayıtta olmayan) → toplam 16.
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock(list[0])));
    for i in 0..15u8 {
        r.s.dial_addr_mismatch(g, PeerAddr::new(sock(&format!("198.51.100.{i}:47000"))));
    }
    assert_eq!(r.s.skipped_addr_count(), 16);
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    let (g, _) = next_pinned_dial(&mut r);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert!(!addrs.contains(&sock(list[0])), "16 elemede hâlâ atlanmalı");
    // 17. eleme: en eski (kayıtlı adres) düşer.
    r.s.dial_addr_mismatch(g, PeerAddr::new(sock("198.51.100.200:47000")));
    assert_eq!(r.s.skipped_addr_count(), 16);
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    let (_, _) = next_pinned_dial(&mut r);
    let (_, addrs) = pinned_dial_addrs(&r).unwrap();
    assert!(
        addrs.contains(&sock(list[0])),
        "en eski eleme düşmedi: {addrs:?}"
    );
}

// ---------------------------------------------------------------------------
// T016-A: yalnız ev içi adresli kod uyarıları, dış adres yenileme, adres kalıcılığı
// ---------------------------------------------------------------------------

/// Katılımcı: davette yalnız ev içi adres var → ilk ulaşılamama ve bekleme sonu metinleri bunu
/// söyler ("güvenlik duvarı" değil). Host'un kararı (ölümcül hata) kendi metnini korur.
#[test]
fn lan_only_invite_joiner_texts() {
    for lan in ["192.168.1.20:47000", "[fe80::1]:47000", "[fd00::5]:47000"] {
        let mut r = Rig::with(store(None), t010_cfg());
        let code = invite_text(
            key(BIG_PEER),
            sock(lan),
            Duration::from_secs(300),
            unix_now(),
        );
        r.cmd(SessionCommand::JoinWithInvite(code));
        let Some(g) = r.last_dial_generation() else {
            // Bağlantı-yerel IPv6 aday kanonik biçimden geçmez (kapsam kimliği; T007H-D3).
            assert!(r.errors().contains(&text::NO_CANDIDATES), "{lan}");
            continue;
        };
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
        r.pump();
        assert_eq!(r.s.state(), SessionState::Connecting, "{lan}");
        assert!(
            r.errors().contains(&text::PEER_INVITE_LAN_ONLY_WAIT),
            "{lan}"
        );
        assert!(!r.errors().contains(&text::WAITING_FOR_HOST), "{lan}");
        r.advance(Duration::from_secs(301));
        assert_eq!(r.s.state(), SessionState::Idle, "{lan}");
        assert!(r.errors().contains(&text::PEER_INVITE_LAN_ONLY), "{lan}");
        assert!(!r.errors().contains(&text::FIREWALL), "{lan}");
    }
    // Bekleme sonu dial hatasıyla gelirse de aynı metin.
    let mut r = Rig::with(store(None), t010_cfg());
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    let g = r.last_dial_generation().unwrap();
    r.now += Duration::from_secs(301);
    r.s.dial_result(g, Err(NetError::ConnectFailed), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.errors().contains(&text::PEER_INVITE_LAN_ONLY));
    // Ölümcül hata: kendi metni.
    let mut r = Rig::with(store(None), t010_cfg());
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(
        g,
        Err(NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed)),
        r.now,
    );
    r.pump();
    assert!(r.errors().contains(&text::INVITE_USED));
    assert!(!r.errors().contains(&text::PEER_INVITE_LAN_ONLY));
    // Dış adresli davet: eski metinler (geri dönüş yok).
    let mut r = Rig::with(store(None), t010_cfg());
    let code = invite_text(
        key(BIG_PEER),
        sock("203.0.113.70:47000"),
        Duration::from_secs(300),
        unix_now(),
    );
    r.cmd(SessionCommand::JoinWithInvite(code));
    let g = r.last_dial_generation().unwrap();
    r.s.dial_result(g, Err(NetError::Timeout), r.now);
    r.pump();
    assert!(r.errors().contains(&text::WAITING_FOR_HOST));
    assert!(!r.errors().contains(&text::PEER_INVITE_LAN_ONLY_WAIT));
}

/// Host: yanıt kodunda yalnız ev içi adres var ve ulaşılamadı → açıklayıcı metin, oda açık.
#[test]
fn lan_only_response_host_text() {
    for (joiner, want, not) in [
        (
            "192.168.7.9:51000",
            text::RESPONSE_LAN_ONLY,
            text::RESPONSE_UNREACHABLE,
        ),
        (
            "203.0.113.9:51000",
            text::RESPONSE_UNREACHABLE,
            text::RESPONSE_LAN_ONLY,
        ),
        // Paylaşılan/overlay (ör. Tailscale) ev içi sayılmaz.
        (
            "100.64.3.4:51000",
            text::RESPONSE_UNREACHABLE,
            text::RESPONSE_LAN_ONLY,
        ),
    ] {
        let mut r = Rig::with(store(None), t010_cfg());
        r.cmd(SessionCommand::CreateRoom);
        r.s.invite_created(Ok(SecretString::new("x".into())));
        r.pump();
        r.cmd(SessionCommand::AcceptInviteResponse(response_text(
            key(LOCAL),
            key(BIG_PEER),
            sock(joiner),
        )));
        let g = r
            .actions
            .iter()
            .find_map(|a| match a {
                NetAction::DialJoiner { generation, .. } => Some(*generation),
                _ => None,
            })
            .unwrap();
        r.s.dial_result(g, Err(NetError::Timeout), r.now);
        r.pump();
        assert!(r.errors().contains(&want), "{joiner}");
        assert!(!r.errors().contains(&not), "{joiner}");
        assert_eq!(r.s.state(), SessionState::Listening, "{joiner}");
    }
}

/// Kendi kodumuzun uyarısı yalnız kod kullanımdayken görünür; eski/başarısız kod not bırakmaz.
#[test]
fn own_code_warning_follows_code_lifecycle() {
    let lan_off = CodeNote {
        lan_only: true,
        stun: StunOutcome::Off,
    };
    let failed = CodeNote {
        lan_only: false,
        stun: StunOutcome::Failed,
    };
    let found = CodeNote {
        lan_only: false,
        stun: StunOutcome::Found,
    };
    // Host: oda açık → uyarı; bağlantı gelince → yok.
    let mut r = Rig::with(store(None), t010_cfg());
    assert_eq!(r.s.own_code_warning(), None);
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created_noted(Ok(SecretString::new("x".into())), lan_off);
    r.pump();
    assert!(r.has_event(|e| matches!(e, SessionEvent::InviteReady(_))));
    assert_eq!(r.s.own_code_warning(), Some(OwnCodeWarning::LanOnlyStunOff));
    let (l, _p) = FakeLink::invited(key(BIG_PEER), false, [1, 2, 3, 4]);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert_eq!(r.s.own_code_warning(), None);
    // Yeni oda eski notu taşımaz; dış adres bulunduysa uyarı yok.
    let mut r = Rig::with(store(None), t010_cfg());
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created_noted(Ok(SecretString::new("x".into())), lan_off);
    r.pump();
    r.cmd(SessionCommand::CancelInvite);
    assert_eq!(r.s.own_code_warning(), None);
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.own_code_warning(), None, "yeni oda eski notu gösterdi");
    r.s.invite_created_noted(Ok(SecretString::new("x".into())), found);
    r.pump();
    assert_eq!(r.s.own_code_warning(), None);
    // Davet üretilemedi: not yok.
    let mut r = Rig::with(store(None), t010_cfg());
    r.cmd(SessionCommand::CreateRoom);
    r.s.invite_created_noted(Err(NetError::ConnectFailed), lan_off);
    r.pump();
    assert_eq!(r.s.own_code_warning(), None);
    // Oda kapandıktan sonra gelen davet sonucu not bırakmaz.
    let mut r = Rig::with(store(None), t010_cfg());
    r.cmd(SessionCommand::CreateRoom);
    r.cmd(SessionCommand::CancelInvite);
    r.s.invite_created_noted(Ok(SecretString::new("x".into())), lan_off);
    r.pump();
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.own_code_warning(), None);
    // Katılımcı: yanıt kodu üretildi, STUN yanıtsız → uyarı; iptal → yok.
    let mut r = Rig::with(store(None), t010_cfg());
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    r.s.response_created_noted(Ok(SecretString::new("SVR1X".into())), failed);
    r.pump();
    assert!(r.has_event(|e| matches!(e, SessionEvent::ResponseReady(_))));
    assert_eq!(r.s.own_code_warning(), Some(OwnCodeWarning::StunFailed));
    r.cmd(SessionCommand::CancelInvite);
    assert_eq!(r.s.own_code_warning(), None);
    // Katılmıyorken gelen yanıt kodu not bırakmaz.
    r.s.response_created_noted(Ok(SecretString::new("SVR1X".into())), failed);
    r.pump();
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    r.cmd(SessionCommand::JoinWithInvite(code));
    assert_eq!(r.s.own_code_warning(), None);
}

/// Eşleşmiş arama dış adresi yeniler (sürücü yalnız onay açıksa sorgular); oda açma ve
/// katılma bu eylemi üretmez (kendi sorgularını kod üretirken yaparlar).
#[test]
fn paired_call_requests_external_refresh() {
    let refresh = |r: &Rig| {
        r.actions
            .iter()
            .filter(|a| matches!(a, NetAction::RefreshExternal))
            .count()
    };
    let mut r = Rig::with(
        store_with_addrs(BIG_PEER, &["198.51.100.7:47000"]),
        t010_cfg(),
    );
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(refresh(&r), 1);
    // Adres bilinmeden (eşi bekleyerek) aramada da.
    let mut r = Rig::with(store(Some(BIG_PEER)), t010_cfg());
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(refresh(&r), 1);
    // Eşleşmemişken arama reddedilir: sorgu yok.
    let mut r = Rig::with(store(None), t010_cfg());
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(refresh(&r), 0);
    r.cmd(SessionCommand::CreateRoom);
    let code = invite_text(key(BIG_PEER), addr(), Duration::from_secs(300), unix_now());
    let mut j = Rig::with(store(None), t010_cfg());
    j.cmd(SessionCommand::JoinWithInvite(code));
    assert_eq!(refresh(&r) + refresh(&j), 0);
}

/// Eşin bildirdiği adresler kalıcı kayda yazılır: bağlı olunan adres başta, sonra eşin dış
/// adresleri (bildirim sırasıyla), sonra eski kayıt, en son ev içi; en çok 4; geri döngü, çok
/// noktaya yayın ve kendi adresimiz (yansıtma) girmez. Liste değişmediyse yazım yok.
#[test]
fn learned_addresses_are_persisted_external_first() {
    let st = store_with_addrs(BIG_PEER, &["198.51.100.7:47000", "198.51.100.8:47000"]);
    let mut r = Rig::with(st.clone(), t010_cfg());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000"), sock("203.0.113.5:47000")]);
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = last_pinned_dial(&r).unwrap();
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock("198.51.100.7:47000"))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&[
            "192.168.1.40:47000",
            "127.0.0.1:47000",
            "203.0.113.5:47000",
            "[2001:db8::9]:47000",
            "100.64.0.9:47000",
        ]),
    }));
    r.tick();
    assert_eq!(
        stored(st.as_ref()),
        vec![
            sock("198.51.100.7:47000"),
            sock("[2001:db8::9]:47000"),
            sock("100.64.0.9:47000"),
            sock("198.51.100.8:47000"),
        ]
    );
    // Yalnız ev içi adres bildiren eş: dış adresler korunur, ev içi sona (yer varsa).
    let st = store_with_addrs(BIG_PEER, &["198.51.100.7:47000"]);
    let mut r = Rig::with(st.clone(), t010_cfg());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000")]);
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = last_pinned_dial(&r).unwrap();
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock("198.51.100.7:47000"))), r.now);
    r.pump();
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["192.168.1.40:47000", "192.168.1.5:47000"]),
    }));
    r.tick();
    assert_eq!(
        stored(st.as_ref()),
        vec![sock("198.51.100.7:47000"), sock("192.168.1.40:47000")]
    );
    // Yeniden başlatınca kayıttaki öğrenilmiş adres aranır (girdi gerekmez).
    let mut r2 = Rig::with(st.clone(), t010_cfg());
    r2.cmd(SessionCommand::CallPairedPeer);
    let (_, addrs) = pinned_dial_addrs(&r2).unwrap();
    assert!(addrs.contains(&sock("192.168.1.40:47000")), "{addrs:?}");
}

/// Kalıcı yazım yalnız liste değişince (her güncellemede DPAPI yazımı yok).
#[test]
fn learned_addresses_write_only_on_change() {
    let inner = MemoryStore::new();
    let mut rec = SecretRecord::new(SecretBytes::new([7u8; 32]));
    rec.pin_peer(key(BIG_PEER), 1, PinPolicy::OnlyIfEmpty)
        .unwrap();
    assert!(
        rec.set_peer_addrs(&[PeerAddr::new(sock("198.51.100.7:47000"))])
            .unwrap()
    );
    inner.save(&rec).unwrap();
    let st = Arc::new(CountingStore {
        inner,
        ..CountingStore::default()
    });
    let mut r = Rig::on(st.clone(), t010_cfg(), LOCAL);
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = last_pinned_dial(&r).unwrap();
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock("198.51.100.7:47000"))), r.now);
    r.pump();
    let before = st.counts();
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["203.0.113.80:47000"]),
    }));
    r.tick();
    let after_first = st.counts();
    assert_eq!(after_first.1, before.1 + 1, "ilk güncelleme yazılır");
    for _ in 0..2 {
        r.advance(Duration::from_secs(6));
        p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
            candidates: cand_list(&["203.0.113.80:47000"]),
        }));
        r.tick();
    }
    assert_eq!(st.counts(), after_first, "değişmeyen liste yeniden yazıldı");
    assert_eq!(
        stored(st.as_ref()),
        vec![sock("198.51.100.7:47000"), sock("203.0.113.80:47000")]
    );
}

/// T016-A ORTA-2: gelen bağlantının adresi (kayıtta ikinci sırada) başa geçer; eşin bildirdiği
/// 4 dış adres kayıttan en çok 2 yuva alır, önceden kayıtlı (ulaşılmış) adres korunur.
#[test]
fn incoming_working_address_survives_peer_announcement() {
    let st = store_with_addrs(BIG_PEER, &["198.51.100.20:47000", "198.51.100.21:47000"]);
    let mut r = Rig::with(st.clone(), t010_cfg());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000")]);
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::pinned(key(BIG_PEER), false);
    r.incoming(l.at(sock("198.51.100.21:47000")));
    assert_eq!(r.s.state(), SessionState::Connected);
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&[
            "203.0.113.30:47000",
            "203.0.113.31:47000",
            "203.0.113.32:47000",
            "203.0.113.33:47000",
        ]),
    }));
    r.tick();
    // T016-D8: gelen bağlantının kaynağı kayıttaki yerinde kalır, eşin duyurdukları yalnız boş
    // yuvalara; T016-B: baştaki kanıtsız adres (.20) yerine kanıtlı olan (.21, el sıkışması
    // tamamlandı) başa geçer.
    assert_eq!(
        stored(st.as_ref()),
        vec![
            sock("198.51.100.21:47000"),
            sock("198.51.100.20:47000"),
            sock("203.0.113.30:47000"),
            sock("203.0.113.31:47000"),
        ]
    );
    // Aynı görüşmede ikinci bir dörtlü bildirim de (60 s sonra yazılır) önceki bildirimi
    // "kayıtlı" saymaz: ulaşılan eski adres yine kalır.
    r.advance(Duration::from_secs(10));
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&[
            "203.0.113.40:47000",
            "203.0.113.41:47000",
            "203.0.113.42:47000",
            "203.0.113.43:47000",
        ]),
    }));
    r.tick();
    r.advance(Duration::from_secs(61));
    assert_eq!(
        stored(st.as_ref()),
        vec![
            sock("198.51.100.21:47000"),
            sock("198.51.100.20:47000"),
            sock("203.0.113.40:47000"),
            sock("203.0.113.41:47000"),
        ]
    );
}

/// T016-A ORTA-2: aradığımız adres kayıtta yoksa da başa geçer; kayıt doluyken eşin dört dış
/// adresi en çok 2 yuva alır ve kayıtlı adreslerden biri kalır. Eşin bildirdiği adreslerden
/// biri bağlı olunan adresse yinelenmez (yuvası boşa gitmez).
#[test]
fn dialed_working_address_first_and_peer_capped() {
    let full = [
        "198.51.100.20:47000",
        "198.51.100.21:47000",
        "198.51.100.22:47000",
        "198.51.100.23:47000",
    ];
    let st = store_with_addrs(BIG_PEER, &full);
    let mut r = Rig::with(st.clone(), t010_cfg());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000")]);
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = last_pinned_dial(&r).unwrap();
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock("198.51.100.24:47000"))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&[
            "198.51.100.24:47000",
            "203.0.113.30:47000",
            "203.0.113.31:47000",
            "203.0.113.32:47000",
        ]),
    }));
    r.tick();
    assert_eq!(
        stored(st.as_ref()),
        vec![
            sock("198.51.100.24:47000"),
            sock("203.0.113.30:47000"),
            sock("203.0.113.31:47000"),
            sock("198.51.100.20:47000"),
        ]
    );
}

/// T016-A DÜŞÜK-2: eşin dönüşümlü bildirimleri (her 6 s'de farklı liste) 10 dakikada en çok
/// 11 kalıcı yazım üretir (ilk hemen, sonra en çok 60 s'de bir); görüşme bitince son liste
/// bir kez yazılır.
#[test]
fn alternating_announcements_are_debounced() {
    let inner = MemoryStore::new();
    let mut rec = SecretRecord::new(SecretBytes::new([7u8; 32]));
    rec.pin_peer(key(BIG_PEER), 1, PinPolicy::OnlyIfEmpty)
        .unwrap();
    assert!(
        rec.set_peer_addrs(&[PeerAddr::new(sock("198.51.100.7:47000"))])
            .unwrap()
    );
    inner.save(&rec).unwrap();
    let st = Arc::new(CountingStore {
        inner,
        ..CountingStore::default()
    });
    let mut r = Rig::on(st.clone(), t010_cfg(), LOCAL);
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, _) = last_pinned_dial(&r).unwrap();
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock("198.51.100.7:47000"))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    let before = st.counts().1;
    let lists = [["203.0.113.80:47000"], ["203.0.113.81:47000"]];
    let start = r.now;
    let mut i = 0usize;
    while r.now.duration_since(start) < Duration::from_secs(600) {
        p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
            candidates: cand_list(&lists[i % 2]),
        }));
        r.tick();
        i += 1;
        r.advance(Duration::from_secs(6));
    }
    assert!(i >= 99, "{i}");
    let during = st.counts().1 - before;
    assert!(during <= 11, "10 dakikada {during} yazım");
    assert!(during >= 2, "hiç/tek yazım: {during}");
    // Son bildirim (henüz yazılmamış olabilir) görüşme bitince en çok bir kez yazılır.
    let last = sock(lists[(i - 1) % 2][0]);
    r.cmd(SessionCommand::HangUp);
    assert!(st.counts().1 - before <= during + 1, "son yazım birden çok");
    assert_eq!(stored(st.as_ref())[..2], [sock("198.51.100.7:47000"), last]);
    // Görüşme bittikten sonra ek yazım yok.
    let end = st.counts().1;
    r.advance(Duration::from_secs(120));
    assert_eq!(st.counts().1, end);
}

/// T016-A DÜŞÜK-2: süre dolunca bekleyen değişiklik yeni bildirim gelmeden de (`tick`) yazılır;
/// süre dolmadan görüşme biterse bekleyen değişiklik kapanışta bir kez yazılır.
#[test]
fn pending_learned_change_is_written_after_interval() {
    let st = store_with_addrs(BIG_PEER, &["198.51.100.7:47000"]);
    let (mut r, p) = {
        let mut r = Rig::with(st.clone(), t010_cfg());
        r.cmd(SessionCommand::CallPairedPeer);
        let (g, _) = last_pinned_dial(&r).unwrap();
        let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
        r.s.dial_result(g, Ok(l.leg(1).at(sock("198.51.100.7:47000"))), r.now);
        r.pump();
        (r, p)
    };
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["203.0.113.80:47000"]),
    }));
    r.tick();
    assert_eq!(
        stored(st.as_ref()),
        vec![sock("198.51.100.7:47000"), sock("203.0.113.80:47000")]
    );
    r.advance(Duration::from_secs(10));
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["203.0.113.81:47000"]),
    }));
    r.tick();
    // Hız sınırı: henüz yazılmadı.
    assert_eq!(
        stored(st.as_ref()),
        vec![sock("198.51.100.7:47000"), sock("203.0.113.80:47000")]
    );
    for _ in 0..60 {
        r.advance(Duration::from_secs(1));
    }
    // Bu görüşmede eşin önceki bildirimi (.80) "kayıtlı" sayılmaz: yerini yenisi alır.
    assert_eq!(
        stored(st.as_ref()),
        vec![sock("198.51.100.7:47000"), sock("203.0.113.81:47000")]
    );
    // Yeni değişiklik, hız sınırı içinde görüşme biter: kapanışta yazılır.
    r.advance(Duration::from_secs(5));
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["203.0.113.82:47000"]),
    }));
    r.tick();
    assert!(!stored(st.as_ref()).contains(&sock("203.0.113.82:47000")));
    r.cmd(SessionCommand::HangUp);
    assert_eq!(
        stored(st.as_ref()),
        vec![sock("198.51.100.7:47000"), sock("203.0.113.82:47000")]
    );
}

/// T016-A DÜŞÜK-3: varsayılan (sürüm) yapılandırmada ayrılmış ve belgeleme blokları eşin
/// bildiriminden öğrenilmez, kayda yazılmaz ve kayıttan aranmaz; gerçek dış adres yazılır.
#[test]
fn reserved_ranges_are_never_learned_or_stored() {
    let real = cfg_default_real();
    assert!(!real.allow_reserved_test_addrs);
    // Kayıtta ayrılmış adres + gerçek adres: yüklemede ayrılmış olan atılır.
    let st = store_with_addrs(BIG_PEER, &["192.0.2.10:47000", "8.8.4.20:47000"]);
    let mut r = Rig::with(st.clone(), real.clone());
    r.cmd(SessionCommand::CallPairedPeer);
    let (g, addrs) = pinned_dial_addrs(&r).unwrap();
    assert_eq!(addrs, vec![sock("8.8.4.20:47000")]);
    let (l, p) = FakeLink::pinned(key(BIG_PEER), true);
    r.s.dial_result(g, Ok(l.leg(1).at(sock("8.8.4.20:47000"))), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    let reserved = [
        "0.1.2.3:47000",
        "240.0.0.1:47000",
        "255.255.255.255:47000",
        "198.18.0.1:47000",
        "198.19.255.1:47000",
        "192.0.2.1:47000",
        "198.51.100.1:47000",
        "203.0.113.1:47000",
        "[2001:db8::1]:47000",
        "[::ffff:203.0.113.2]:47000",
    ];
    for chunk in reserved.chunks(4) {
        p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
            candidates: cand_list(chunk),
        }));
        r.tick();
        r.advance(Duration::from_secs(61));
        // Değişiklik yok, yazım yok. (T016-B: bağlanılan adresin kanıt zamanı bağlantıda bir
        // kez yazıldı; o yazımda kayıttaki eski ayrılmış adres de düştü.)
        assert_eq!(
            stored(st.as_ref()),
            vec![sock("8.8.4.20:47000")],
            "{chunk:?}"
        );
    }
    // Komşu (ayrılmamış) bloklar kabul edilir: 198.20 ve 2001:db9; yazımda kayıttaki eski
    // ayrılmış adres de düşer.
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["198.20.0.1:47000", "[2001:db9::1]:47000"]),
    }));
    r.tick();
    assert_eq!(
        stored(st.as_ref()),
        vec![
            sock("8.8.4.20:47000"),
            sock("198.20.0.1:47000"),
            sock("[2001:db9::1]:47000"),
        ]
    );
    // Bağlantı koparsa yeniden aramada da ayrılmış adres yok.
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    let mut found = None;
    for _ in 0..200 {
        found = pinned_dial_addrs(&r);
        if found.is_some() {
            break;
        }
        r.advance(Duration::from_millis(100));
    }
    let (_, ring) = found.expect("yeniden arama yok");
    for a in &ring {
        assert!(
            !reserved.iter().any(|x| sock(x) == *a),
            "ayrılmış adres arandı: {a}"
        );
    }
}

/// Testlerin belgeleme anahtarı kapalı, uygulamanın kullandığı yapılandırma.
fn cfg_default_real() -> SessionConfig {
    SessionConfig::default()
}

/// Geçici (eşleşmemiş) eşin bildirdiği adresler hiçbir zaman kayda yazılmaz.
#[test]
fn provisional_peer_candidates_are_not_persisted() {
    let st = store(None);
    let before = blob(&st);
    let mut r = Rig::with(st.clone(), t010_cfg());
    let p = host_to_provisional(&mut r, BIG_PEER);
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: cand_list(&["203.0.113.81:47000"]),
    }));
    r.tick();
    assert_eq!(blob(&st), before);
}
