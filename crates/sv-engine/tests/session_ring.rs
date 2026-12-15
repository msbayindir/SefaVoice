//! T016-B — hazır bekleme, yoklama ve çalma (sahte bağlantı + sahte saat; ağ ve ses aygıtı
//! yok). Gerçek QUIC ile uçtan uca: `session_standby.rs`.
//!
//! Kapsam: hazır bekleme kapalı → yoklama 0 / dinleme yok; açık → sanal saatte tam yoklama
//! sayısı, yalnız kanıtlı genel adreslere, 14 gün sonra durur, boşta olmayan durumda durur;
//! çal → kabul → ses yalnız kabulden sonra (kanarya); ret; arayan vazgeçer; 45 s zaman aşımı;
//! 5 s yeniden çalma sınırı; `RING`siz eski eş → bugünkü davranış; eşzamanlı arama; kayıt
//! biçimi geçişi; T016-D8 (gelen kaynağın kararlı adresi itmemesi, 3 arama).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sv_core::engine::{SessionCommand, SessionState};
use sv_core::error::TransportError;
use sv_core::net::CloseCode;
use sv_core::net::control::{ByeReason, ControlMessage};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{DatagramChannels, PathStats, Transport, TransportEvent};
use sv_core::redact::{LegId, PeerAddr, PublicKey, SasWords, SecretBytes};
use sv_core::signal::WakeSignal;
use sv_engine::session::{
    LinkKind, MediaParts, NetAction, PROBE_INTERVAL, PeerLink, RERING_BLOCK, RING_TIMEOUT, Session,
    SessionConfig, SessionEvent, text,
};
use sv_net::transport::unix_now;
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::{PinPolicy, SecretRecord, SecretStore};

// ---------------------------------------------------------------------------
// Sahte bağlantı (çalabilen)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LinkState {
    sent: Vec<ControlMessage>,
    events: VecDeque<TransportEvent>,
    closed: Option<CloseCode>,
    /// `enable_media` çağrıldı (ses kapısı açıldı / pipeline başlatılacaktı).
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
    fn sent_accept(&self) -> usize {
        self.sent()
            .iter()
            .filter(|m| matches!(m, ControlMessage::CallAccepted))
            .count()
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
    fn peer_accepts(&self) {
        self.push(TransportEvent::Control(ControlMessage::CallAccepted));
    }
}

struct FakeLink {
    peer: PublicKey,
    local_init: bool,
    addr: PeerAddr,
    rings: bool,
    leg: Option<LegId>,
    /// T016-C: davetle gelen (katılan) bağlantı sınaması için.
    kind: LinkKind,
    st: Probe,
}

impl FakeLink {
    fn new(peer: PublicKey, local_init: bool, rings: bool, at: &str) -> (Self, Probe) {
        let st = Probe(Arc::new(Mutex::new(LinkState::default())));
        (
            Self {
                peer,
                local_init,
                addr: PeerAddr::new(sock(at)),
                rings,
                leg: None,
                kind: LinkKind::Pinned,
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
        None
    }
    fn locally_initiated(&self) -> bool {
        self.local_init
    }
    fn remote_addr(&self) -> Option<PeerAddr> {
        Some(self.addr)
    }
    fn enable_media(&mut self) -> Option<MediaParts> {
        self.st.0.lock().unwrap().media = true;
        None
    }
    fn send_report(&mut self, _seq: u16, _report: &ReceiverReport) {}
    fn leg_id(&self) -> Option<LegId> {
        self.leg
    }
    fn rings(&self) -> bool {
        self.rings
    }
}

// ---------------------------------------------------------------------------
// Düzenek
// ---------------------------------------------------------------------------

fn sock(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn key(b: u8) -> PublicKey {
    PublicKey::from_bytes([b; 32])
}

/// Yerel anahtar 0x50; eş 0x90 (büyük) — bacak kimliksiz sahte bağlantılarda önemsiz.
const LOCAL: u8 = 0x50;
const PEER: u8 = 0x90;

const PUB_A: &str = "203.0.113.7:47820";
const PUB_B: &str = "198.51.100.4:47820";
const PRIV: &str = "192.168.1.20:47820";
const ANNOUNCED: &str = "203.0.113.99:47820";

/// Eşleşmiş kayıt; adresler (adres, kanıt zamanı Unix s; 0 = kanıtsız).
fn store_proven(addrs: &[(&str, u64)]) -> Arc<MemoryStore> {
    let s = MemoryStore::new();
    let mut r = SecretRecord::new(SecretBytes::new([7u8; 32]));
    r.pin_peer(key(PEER), 1, PinPolicy::OnlyIfEmpty).unwrap();
    let list: Vec<(PeerAddr, u64)> = addrs
        .iter()
        .map(|(a, t)| (PeerAddr::new(sock(a)), *t))
        .collect();
    r.set_peer_addrs_proven(&list).unwrap();
    s.save(&r).unwrap();
    Arc::new(s)
}

fn stored(s: &dyn SecretStore) -> Vec<(SocketAddr, u64)> {
    s.load()
        .unwrap()
        .unwrap()
        .peer_addrs_proven()
        .map(|(a, t)| (a.expose(), t))
        .collect()
}

/// Belgeleme blokları (203.0.113/24, 198.51.100/24) yalnız hata ayıklama derlemesinde ve bu
/// test anahtarıyla saklanabilir/yoklanabilir (genel IPv4 sınıfındadır).
fn cfg() -> SessionConfig {
    SessionConfig {
        allow_reserved_test_addrs: true,
        ..SessionConfig::default()
    }
}

struct Rig {
    s: Session<FakeLink>,
    now: Instant,
    actions: Vec<NetAction>,
    events: Vec<SessionEvent>,
    states: Vec<SessionState>,
}

impl Rig {
    fn new(store: Arc<dyn SecretStore>) -> Self {
        Self::with_cfg(store, cfg())
    }
    fn with_cfg(store: Arc<dyn SecretStore>, cfg: SessionConfig) -> Self {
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
                assert!(prev.can_transition_to(n), "geçiş {prev:?} -> {n:?}");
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
    fn standby(&mut self, on: bool) {
        self.s.set_standby(on, self.now);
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
    fn probes(&self) -> Vec<Vec<SocketAddr>> {
        self.actions
            .iter()
            .filter_map(|a| match a {
                NetAction::Probe { addrs } => Some(addrs.iter().map(PeerAddr::expose).collect()),
                _ => None,
            })
            .collect()
    }
    fn refreshes(&self) -> usize {
        self.actions
            .iter()
            .filter(|a| matches!(a, NetAction::RefreshExternal))
            .count()
    }
    fn listening(&self) -> Option<bool> {
        self.actions.iter().rev().find_map(|a| match a {
            NetAction::SetListening(on) => Some(*on),
            _ => None,
        })
    }
    fn texts(&self) -> Vec<&'static str> {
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
    fn last_dial(&self) -> Option<u64> {
        self.actions.iter().rev().find_map(|a| match a {
            NetAction::DialPinned { generation, .. } => Some(*generation),
            _ => None,
        })
    }
}

fn standard_store() -> Arc<MemoryStore> {
    let t = unix_now();
    store_proven(&[(PUB_A, t), (PRIV, t), (ANNOUNCED, 0), (PUB_B, t)])
}

/// Hazır beklemede gelen çalabilen arama → `Çalıyor (gelen)`.
fn ringing_callee() -> (Rig, Probe) {
    let mut r = Rig::new(standard_store());
    r.standby(true);
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    (r, p)
}

/// Eşleşmiş aramayı başlatan ve çalabilen bağlantıyı kuran arayan → `Çalıyor (giden)`.
fn ringing_caller() -> (Rig, Probe) {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CallPairedPeer);
    // Büyük anahtarlı eşe karşı küçük yerel anahtar hemen arar.
    let g = r.last_dial().expect("arama yok");
    let (l, p) = FakeLink::new(key(PEER), true, true, PUB_A);
    r.s.dial_result(g, Ok(l), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: false });
    (r, p)
}

// ---------------------------------------------------------------------------
// Hazır bekleme ve yoklama
// ---------------------------------------------------------------------------

/// Hazır bekleme kapalıyken (varsayılan): dinleme açılmaz, yoklama yok (tam 0), STUN
/// yenilemesi istenmez; gelen çalabilen bağlantı bugünkü gibi `Busy` ile kapanır.
#[test]
fn standby_off_sends_zero_probes_and_does_not_listen() {
    let mut r = Rig::new(standard_store());
    assert!(!r.s.standby_enabled());
    for _ in 0..30 {
        r.advance(Duration::from_secs(10));
    }
    assert!(r.probes().is_empty());
    assert_eq!(r.s.probes_sent(), 0);
    assert_eq!(r.refreshes(), 0);
    assert_ne!(r.listening(), Some(true));
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(p.closed(), Some(CloseCode::Busy));
    assert_eq!(p.sent_accept(), 0);
    // Açıp kapatmak da bir şey bırakmaz.
    r.standby(true);
    r.standby(false);
    r.actions.clear();
    for _ in 0..10 {
        r.advance(Duration::from_secs(20));
    }
    assert!(r.probes().is_empty());
    assert_eq!(r.listening(), None);
}

/// Hazır bekleme açık: dinleme açılır, başlangıçta tek STUN yenilemesi, hemen ve 20 sn'de bir
/// yoklama turu — yalnız kanıtlı **genel** adreslere (özel ve kanıtsız/yalnız duyurulmuş
/// adres hiç yoklanmaz). 100 sanal saniyede tam 6 tur × 2 adres.
#[test]
fn standby_probes_only_proven_public_addresses_every_20s_exactly() {
    let mut r = Rig::new(standard_store());
    assert!(r.probes().is_empty());
    r.standby(true);
    assert!(r.s.standby_active());
    assert_eq!(r.listening(), Some(true));
    assert_eq!(r.refreshes(), 1);
    // 1 s adımlarla 100 s.
    for _ in 0..100 {
        r.advance(Duration::from_secs(1));
    }
    let rounds = r.probes();
    assert_eq!(rounds.len(), 6, "{rounds:?}");
    for round in &rounds {
        assert_eq!(round, &vec![sock(PUB_A), sock(PUB_B)]);
    }
    assert_eq!(r.s.probes_sent(), 12);
    assert_eq!(r.refreshes(), 1, "STUN yalnız başlangıçta");
    assert_eq!(PROBE_INTERVAL, Duration::from_secs(20));
    // Ağ değişimi: tek yenileme + hemen yoklama.
    r.actions.clear();
    r.s.engine_event(sv_core::engine::EngineEvent::NetworkChanged, r.now);
    r.tick();
    assert_eq!(r.refreshes(), 1);
    assert_eq!(r.probes().len(), 1);
}

/// 14 gün: kanıtı 14 günden eski adres yoklanmaz; günler geçince son adres de düşer.
#[test]
fn probes_stop_14_days_after_last_proof() {
    let now = unix_now();
    let fourteen = 14 * 24 * 3600;
    // A: 40 s sonra 14 günü geçer; B: 1 gün önce kanıtlandı.
    let st = store_proven(&[(PUB_A, now - fourteen + 40), (PUB_B, now - 24 * 3600)]);
    let mut r = Rig::new(st);
    r.standby(true);
    for _ in 0..3 {
        r.advance(Duration::from_secs(20));
    }
    let rounds = r.probes();
    assert_eq!(rounds.len(), 4);
    assert_eq!(rounds[0], vec![sock(PUB_A), sock(PUB_B)]);
    assert_eq!(rounds[1], vec![sock(PUB_A), sock(PUB_B)]);
    assert_eq!(
        rounds[2],
        vec![sock(PUB_A), sock(PUB_B)],
        "tam 14 gün: hâlâ"
    );
    assert_eq!(rounds[3], vec![sock(PUB_B)], "14 günü geçti");
    // 13 gün sonra B de düşer; yoklama durur, sayaç artmaz.
    r.advance(Duration::from_secs(13 * 24 * 3600));
    let before = r.s.probes_sent();
    r.actions.clear();
    for _ in 0..5 {
        r.advance(Duration::from_secs(20));
    }
    assert!(r.probes().is_empty());
    assert_eq!(r.s.probes_sent(), before);
    // Kanıtsız kayıt (eski sürümden geçiş olmadan) hiç yoklanmaz.
    let mut r = Rig::new(store_proven(&[(PUB_A, 0), (PUB_B, 0)]));
    r.standby(true);
    r.advance(Duration::from_secs(60));
    assert!(r.probes().is_empty());
}

/// Yoklama yalnız `Boşta`: arama, çalma ve görüşme sırasında durur, boşa dönünce sürer.
#[test]
fn probes_stop_outside_idle_and_resume() {
    let mut r = Rig::new(standard_store());
    r.standby(true);
    assert_eq!(r.probes().len(), 1);
    // Arama (Bağlanıyor): yoklama yok.
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(r.s.state(), SessionState::Connecting);
    r.actions.clear();
    for _ in 0..5 {
        r.advance(Duration::from_secs(10));
    }
    assert!(r.probes().is_empty(), "aramada yoklama");
    r.cmd(SessionCommand::HangUp);
    assert_eq!(r.s.state(), SessionState::Idle);
    r.tick();
    assert_eq!(r.probes().len(), 1, "boşa dönünce hemen");
    // Çalarken ve görüşmede yoklama yok.
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    r.actions.clear();
    r.advance(Duration::from_secs(21));
    assert!(r.probes().is_empty(), "çalarken yoklama");
    p.peer_accepts();
    r.cmd(SessionCommand::AcceptCall);
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    r.advance(Duration::from_secs(30));
    assert!(r.probes().is_empty(), "görüşmede yoklama");
    let sent = r.s.probes_sent();
    assert_eq!(sent, 4, "2 tur × 2 adres");
}

/// Eşleşme yoksa hazır bekleme etkisiz: dinleme yok, yoklama yok.
#[test]
fn standby_without_pairing_does_nothing() {
    let s = MemoryStore::new();
    s.save(&SecretRecord::new(SecretBytes::new([7u8; 32])))
        .unwrap();
    let mut r = Rig::new(Arc::new(s));
    r.standby(true);
    assert!(r.s.standby_enabled() && !r.s.standby_active());
    r.advance(Duration::from_secs(60));
    assert!(r.probes().is_empty());
    assert_ne!(r.listening(), Some(true));
    assert_eq!(r.refreshes(), 0);
}

// ---------------------------------------------------------------------------
// Çalma
// ---------------------------------------------------------------------------

/// Gizlilik kanaryası (aranan): kabulden önce ses kapısı açılmaz (pipeline başlatılmaz), eşin
/// kabulü gelse de; `CallAccepted` yalnız kullanıcı kabul edince gider; sonra ses.
#[test]
fn callee_rings_and_media_starts_only_after_local_accept() {
    let (mut r, p) = ringing_callee();
    assert!(!p.media(), "kabulden önce ses");
    assert!(!r.s.media_enabled());
    assert_eq!(p.sent_accept(), 0, "kullanıcı kabul etmeden CallAccepted");
    assert_eq!(r.listening(), Some(true));
    // Arayanın kabulü gelir: yine çalıyor, ses yok.
    p.peer_accepts();
    for _ in 0..50 {
        r.tick();
    }
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert!(!p.media() && !r.s.media_enabled());
    // Kullanıcı kabul eder.
    r.cmd(SessionCommand::AcceptCall);
    assert_eq!(p.sent_accept(), 1);
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media(), "kabulden sonra ses kapısı açılmalı");
    // Tekrar kabul etkisiz; geç gelen tekrar `CallAccepted` zararsız.
    r.cmd(SessionCommand::AcceptCall);
    p.peer_accepts();
    r.tick();
    assert_eq!(p.sent_accept(), 1);
    assert_eq!(r.s.state(), SessionState::Connected);
}

/// Gizlilik kanaryası (arayan): `CallAccepted` hemen gider; eş kabul edene kadar `Çalıyor`,
/// ses yok; eşin kabulüyle ses.
#[test]
fn caller_waits_for_peer_accept_before_media() {
    let (mut r, p) = ringing_caller();
    assert_eq!(p.sent_accept(), 1);
    assert!(!p.media() && !r.s.media_enabled());
    for _ in 0..100 {
        r.tick();
    }
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: false });
    assert!(!p.media());
    // Arayan aramayı yalnız `AcceptCall` ile kabul edemez (zaten kabul etti); etkisiz.
    r.cmd(SessionCommand::AcceptCall);
    assert_eq!(p.sent_accept(), 1);
    p.peer_accepts();
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media());
}

/// Ret: `Bye { CallRejected }`, bağlantı kapanır, hiç ses yok; hazır beklemeye dönülür. Arayan
/// "Karşı taraf aramayı kabul etmedi." görür.
#[test]
fn reject_closes_with_distinct_reason_and_caller_sees_it() {
    let (mut r, p) = ringing_callee();
    p.peer_accepts();
    r.tick();
    r.cmd(SessionCommand::RejectCall);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(p.sent_bye(ByeReason::CallRejected));
    assert_eq!(p.sent_accept(), 0);
    assert!(!p.media());
    assert!(r.texts().contains(&text::YOU_REJECTED));
    r.advance(Duration::from_secs(1));
    assert_eq!(p.closed(), Some(CloseCode::Normal));
    assert_eq!(r.listening(), Some(true), "hazır beklemeye dönüldü");

    let (mut c, cp) = ringing_caller();
    cp.push(TransportEvent::Control(ControlMessage::Bye {
        reason: ByeReason::CallRejected,
    }));
    c.tick();
    assert_eq!(c.s.state(), SessionState::Idle);
    assert!(c.texts().contains(&text::PEER_REJECTED_CALL));
    assert_eq!(
        text::PEER_REJECTED_CALL,
        "Karşı taraf aramayı kabul etmedi."
    );
    assert!(!cp.media());
}

/// "Reddet" yerine "Kapat" (HangUp) da çalarken reddetmektir.
#[test]
fn hang_up_while_ringing_in_is_a_reject() {
    let (mut r, p) = ringing_callee();
    r.cmd(SessionCommand::HangUp);
    assert!(p.sent_bye(ByeReason::CallRejected));
    assert_eq!(r.s.state(), SessionState::Idle);
}

/// Arayan vazgeçer: arayanda "Arama iptal edildi.", arananda "Cevapsız arama" ve hazır
/// beklemeye dönüş; bağlantı kopması da cevapsız aramadır.
#[test]
fn caller_gives_up_and_callee_sees_missed_call() {
    let (mut c, cp) = ringing_caller();
    c.cmd(SessionCommand::HangUp);
    assert_eq!(c.s.state(), SessionState::Idle);
    assert!(cp.sent_bye(ByeReason::Hangup));
    assert!(c.texts().contains(&text::CALL_CANCELLED));

    let (mut r, p) = ringing_callee();
    p.push(TransportEvent::Control(ControlMessage::Bye {
        reason: ByeReason::Hangup,
    }));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(r.texts().contains(&text::MISSED_CALL));
    assert!(!p.media());

    let (mut r, p) = ringing_callee();
    p.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle, "yeniden bağlanma yok");
    assert!(r.texts().contains(&text::MISSED_CALL));
}

/// 45 s yanıtsız: arananda `Bye { NoAnswer }` + "Cevapsız arama"; arayanda "yanıtlamadı".
#[test]
fn ring_times_out_after_45s_on_both_sides() {
    assert_eq!(RING_TIMEOUT, Duration::from_secs(45));
    let (mut r, p) = ringing_callee();
    r.advance(Duration::from_secs(44));
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    r.advance(Duration::from_secs(1));
    assert_eq!(r.s.state(), SessionState::Idle);
    assert!(p.sent_bye(ByeReason::NoAnswer));
    assert!(r.texts().contains(&text::MISSED_CALL));
    assert!(!p.media());

    let (mut c, cp) = ringing_caller();
    c.advance(Duration::from_secs(44));
    assert_eq!(c.s.state(), SessionState::Ringing { incoming: false });
    c.advance(Duration::from_secs(1));
    assert_eq!(c.s.state(), SessionState::Idle);
    assert!(cp.sent_bye(ByeReason::Hangup));
    assert!(c.texts().contains(&text::NO_ANSWER));
    // Aranan tarafın süresi önce dolarsa arayan da aynı metni görür.
    let (mut c, cp) = ringing_caller();
    cp.push(TransportEvent::Control(ControlMessage::Bye {
        reason: ByeReason::NoAnswer,
    }));
    c.tick();
    assert!(c.texts().contains(&text::NO_ANSWER));
}

/// Yeniden çalma sınırı: reddedilen ya da yanıtsız aramadan sonra 5 s boyunca aynı eş
/// çalamaz (`Busy`), sonra çalabilir.
#[test]
fn same_peer_cannot_ring_again_for_5s() {
    assert_eq!(RERING_BLOCK, Duration::from_secs(5));
    let (mut r, _p) = ringing_callee();
    r.cmd(SessionCommand::RejectCall);
    r.advance(Duration::from_millis(4900));
    let (l, p2) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(p2.closed(), Some(CloseCode::Busy));
    r.advance(Duration::from_millis(100));
    let (l, p3) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert_eq!(p3.closed(), None);
    // Zaman aşımından sonra da sınır geçerli.
    r.advance(RING_TIMEOUT);
    assert_eq!(r.s.state(), SessionState::Idle);
    r.advance(Duration::from_secs(1));
    let (l, p4) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(p4.closed(), Some(CloseCode::Busy));
    // Kendimiz ararken sınır uygulanmaz (iki taraf da bastı).
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p5) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: false });
    assert_eq!(p5.sent_accept(), 1);
}

/// `RING`siz eski eş: hazır bekleyen (boştaki) taraf çalmaz ve kendiliğinden bağlanmaz
/// (`Busy`; bilinçli karar: eski eş bağlantı kurulunca kendini "bağlı" sayar, 45 s sessiz
/// "bağlı" ekran göstermesin). Kendisi ararken bugünkü gibi hemen `Bağlı` (iki taraf bastı).
/// Eski eşi aradığımızda da bugünkü gibi. Açık oda: `old_peer_rings_in_open_room_…`.
#[test]
fn old_peer_without_ring_gets_todays_behaviour() {
    let mut r = Rig::new(standard_store());
    r.standby(true);
    let (l, p) = FakeLink::new(key(PEER), false, false, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(p.closed(), Some(CloseCode::Busy));
    assert!(!p.media());
    // Biz de ararken (iki taraf bastı): hemen görüşme, `CallAccepted` gönderilmez.
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::new(key(PEER), false, false, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media());
    assert_eq!(p.sent_accept(), 0);
    // Eski eşi aramak.
    let mut c = Rig::new(standard_store());
    c.cmd(SessionCommand::CallPairedPeer);
    let g = c.last_dial().unwrap();
    let (l, p) = FakeLink::new(key(PEER), true, false, PUB_A);
    c.s.dial_result(g, Ok(l), c.now);
    c.pump();
    assert_eq!(c.s.state(), SessionState::Connected);
    assert!(p.media());
    assert_eq!(p.sent_accept(), 0);
}

/// Eşzamanlı arama: iki taraf da basmıştır → iki taraf da `CallAccepted`'ı hemen gönderir;
/// karşınınki gelince `Bağlı` (çalma beklenmez). Gelen yönden kurulsa da aynı.
#[test]
fn simultaneous_call_converges_without_ringing_for_the_user() {
    let mut r = Rig::new(standard_store());
    r.standby(true);
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: false });
    assert_eq!(p.sent_accept(), 1);
    p.peer_accepts();
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media());
}

/// Görüşme sürerken yenilenen bacak (yeniden bağlanma) yeniden çalmaz.
#[test]
fn reconnect_leg_does_not_ring_again() {
    let (mut c, cp) = ringing_caller();
    cp.peer_accepts();
    c.tick();
    assert_eq!(c.s.state(), SessionState::Connected);
    cp.push(TransportEvent::Closed {
        code: None,
        by_peer: false,
    });
    c.tick();
    assert_eq!(c.s.state(), SessionState::Reconnecting);
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    c.incoming(l);
    assert_eq!(c.s.state(), SessionState::Connected);
    assert!(p.media());
}

/// Açık oda varken (davet bekleniyor) eşleşmiş kişi ararsa: otomatik kabul yok, çalar.
#[test]
fn incoming_paired_call_while_room_open_rings() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.state(), SessionState::Listening);
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert!(!p.media());
    assert_eq!(p.sent_accept(), 0);
}

// ---------------------------------------------------------------------------
// Kanıtlı adresler, D8, geçiş
// ---------------------------------------------------------------------------

/// Hazır beklemede gelen bağlantının kaynağı kanıtlanır (kabul beklenmeden), ret de olsa.
#[test]
fn handshake_proves_address_even_if_rejected() {
    let st = store_proven(&[(PUB_A, unix_now())]);
    let mut r = Rig::new(st.clone());
    r.standby(true);
    let new_src = "198.51.100.50:51000";
    let (l, _p) = FakeLink::new(key(PEER), false, true, new_src);
    r.incoming(l);
    r.cmd(SessionCommand::RejectCall);
    let got = stored(st.as_ref());
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].0, sock(PUB_A), "gelen kaynak başa geçmez");
    assert_eq!(got[1].0, sock(new_src));
    assert!(got[1].1 > 0, "kaynak kanıtlı");
    // Artık yoklanır.
    r.actions.clear();
    r.advance(Duration::from_secs(20));
    assert_eq!(r.probes(), vec![vec![sock(PUB_A), sock(new_src)]]);
}

/// T016-D8 (inceleme önerisi): her aramada portu değişen gelen kaynak, 3 aramada kararlı
/// adresi kayıttan itmez ve başına geçmez. Eşin her görüşmede duyurduğu adresler de itmez.
#[test]
fn port_changing_incoming_source_never_evicts_stable_address_over_three_calls() {
    let stable = PUB_A;
    let st = store_proven(&[(stable, unix_now())]);
    let mut r = Rig::new(st.clone());
    r.s.set_local_candidates(vec![sock("192.168.1.5:47000")]);
    for (i, port) in [40001u16, 40002, 40003].iter().enumerate() {
        r.cmd(SessionCommand::CallPairedPeer);
        let src = format!("198.51.100.66:{port}");
        let (l, p) = FakeLink::new(key(PEER), false, false, &src);
        r.incoming(l);
        assert_eq!(r.s.state(), SessionState::Connected, "arama {i}");
        p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
            candidates: {
                let mut c = sv_core::net::control::CandidateList::new();
                for a in ["203.0.113.30:47000", "203.0.113.31:47000"] {
                    c.push(sv_core::net::control::Candidate::new(sock(a)).unwrap())
                        .unwrap();
                }
                c
            },
        }));
        r.tick();
        r.cmd(SessionCommand::HangUp);
        r.advance(Duration::from_secs(61));
        let got: Vec<SocketAddr> = stored(st.as_ref()).into_iter().map(|(a, _)| a).collect();
        assert_eq!(got.first(), Some(&sock(stable)), "arama {i}: {got:?}");
        assert!(got.contains(&sock(stable)));
    }
    // Sonraki arama kararlı adresi önce dener.
    r.actions.clear();
    r.cmd(SessionCommand::CallPairedPeer);
    let first = r.actions.iter().find_map(|a| match a {
        NetAction::DialPinned { addrs, .. } => addrs.first().map(PeerAddr::expose),
        _ => None,
    });
    assert_eq!(first, Some(sock(stable)));
}

/// T016-D3 kalanı: listenin başında yalnız kanıtlı adres durur; yalnız duyurulmuş adres
/// kanıtlıların önüne geçmez ve hiç yoklanmaz.
#[test]
fn announced_address_never_first_and_never_probed() {
    let st = store_proven(&[(PUB_A, unix_now())]);
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial().unwrap();
    let (l, p) = FakeLink::new(key(PEER), true, false, PUB_A);
    r.s.dial_result(g, Ok(l), r.now);
    r.pump();
    p.push(TransportEvent::Control(ControlMessage::CandidateUpdate {
        candidates: {
            let mut c = sv_core::net::control::CandidateList::new();
            c.push(sv_core::net::control::Candidate::new(sock(ANNOUNCED)).unwrap())
                .unwrap();
            c
        },
    }));
    r.tick();
    r.cmd(SessionCommand::HangUp);
    let got = stored(st.as_ref());
    assert_eq!(got[0].0, sock(PUB_A));
    assert!(got.iter().any(|(a, t)| *a == sock(ANNOUNCED) && *t == 0));
    r.standby(true);
    r.advance(Duration::from_secs(1));
    for round in r.probes() {
        assert!(
            !round.contains(&sock(ANNOUNCED)),
            "duyurulmuş adres yoklandı"
        );
    }
}

/// Kayıt biçimi geçişi (ORTA-2): v2 kayıt (kanıt alanı yok) adres kaybetmeden yüklenir ve
/// adresler **kanıtsız** v3 olarak yazılır: v2 eşin yalnız duyurduğu/davetteki adresleri de
/// tutabiliyordu. Hiçbiri yoklanmaz; ilk normal aramanın el sıkışması bağlanılan adresi
/// kanıtlar, ancak ondan sonra hazır bekleme o adresi yoklar.
#[test]
fn v2_record_is_migrated_unproven_and_probed_only_after_a_call() {
    let mut rec = SecretRecord::new(SecretBytes::new([7u8; 32]));
    rec.pin_peer(key(PEER), 1, PinPolicy::OnlyIfEmpty).unwrap();
    rec.set_peer_addrs(&[PeerAddr::new(sock(PUB_A)), PeerAddr::new(sock(PRIV))])
        .unwrap();
    let mut v2 = rec.encode()[..sv_secrets::store::RECORD_LEN_V2].to_vec();
    v2[4] = sv_secrets::store::RECORD_VERSION_V2;
    let st = Arc::new(MemoryStore::new());
    st.set_raw_blob(Some(&v2));
    let before = unix_now();
    let mut r = Rig::new(st.clone());
    let b = st.raw_blob().unwrap();
    assert_eq!(b[4], sv_secrets::store::RECORD_VERSION, "v3 yazıldı");
    let got = stored(st.as_ref());
    assert_eq!(
        got.iter().map(|(a, _)| *a).collect::<Vec<_>>(),
        vec![sock(PUB_A), sock(PRIV)]
    );
    assert!(got.iter().all(|(_, t)| *t == 0), "geçiş kanıt uydurmaz");
    // İkinci açılış yeniden yazmaz.
    let blob1 = st.raw_blob().unwrap().to_vec();
    let _r2 = Rig::new(st.clone());
    assert_eq!(st.raw_blob().unwrap().to_vec(), blob1);
    r.standby(true);
    for _ in 0..5 {
        r.advance(Duration::from_secs(20));
    }
    assert!(r.probes().is_empty(), "kanıtsız adres yoklandı");
    assert_eq!(r.s.probes_sent(), 0);
    // İlk normal arama (iki taraf bastı) PUB_A'yı kanıtlar.
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial().unwrap();
    let (l, _p) = FakeLink::new(key(PEER), true, true, PUB_A);
    r.s.dial_result(g, Ok(l), r.now);
    r.pump();
    r.cmd(SessionCommand::HangUp);
    let got = stored(st.as_ref());
    assert!(got.iter().any(|(a, t)| *a == sock(PUB_A) && *t >= before));
    assert!(got.iter().any(|(a, t)| *a == sock(PRIV) && *t == 0));
    r.actions.clear();
    r.advance(Duration::from_secs(20));
    assert_eq!(r.probes(), vec![vec![sock(PUB_A)]]);
}

// ---------------------------------------------------------------------------
// İnceleme 1 düzeltmeleri (ORTA-1, DÜŞÜK-1..4)
// ---------------------------------------------------------------------------

/// ORTA-1: açık oda varken RING bildirmeyen (eski) sabitlenmiş eş ararsa otomatik kabul yok:
/// yerelde çalar; kabul edilene kadar ses kapısı kapalı (pipeline yok, gelen ses atılır, giden
/// yok); ona `CallAccepted` gönderilmez (eski eş tanımaz), kabulü örtüktür.
#[test]
fn old_peer_rings_in_open_room_and_media_only_after_accept() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.state(), SessionState::Listening);
    let (l, p) = FakeLink::new(key(PEER), false, false, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    // Kanarya: eski eş kendini bağlı sayıp kontrol iletisi gönderse de kabulden önce ses yok.
    p.push(TransportEvent::Control(ControlMessage::MediaState {
        muted: false,
        deafened: false,
    }));
    for _ in 0..100 {
        r.tick();
        assert!(!p.media() && !r.s.media_enabled(), "kabulden önce ses");
    }
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert_eq!(p.sent_accept(), 0);
    r.cmd(SessionCommand::AcceptCall);
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media(), "kabulden sonra ses");
    assert_eq!(p.sent_accept(), 0, "eski eşe CallAccepted gitmez");
}

/// ORTA-1: eski eşin çalan araması reddedilir ya da yanıtsız kalırsa ona tanıdığı `Hangup`
/// gider (yeni `Bye` kodları değil), ses hiç açılmaz.
#[test]
fn old_peer_ring_reject_and_timeout_close_with_codes_it_knows() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    let (l, p) = FakeLink::new(key(PEER), false, false, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    r.cmd(SessionCommand::RejectCall);
    // T016-C (T016B-D3b): açık odadan gelen çalma reddedilince oda korunur.
    assert_eq!(r.s.state(), SessionState::Listening);
    assert!(p.sent_bye(ByeReason::Hangup));
    assert!(!p.sent_bye(ByeReason::CallRejected));
    assert!(!p.media());
    r.advance(RERING_BLOCK);
    let (l, p) = FakeLink::new(key(PEER), false, false, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    r.advance(RING_TIMEOUT);
    assert_eq!(r.s.state(), SessionState::Listening);
    assert!(p.sent_bye(ByeReason::Hangup));
    assert!(!p.sent_bye(ByeReason::NoAnswer));
    assert!(!p.media());
    assert!(r.texts().contains(&text::MISSED_CALL));
}

/// DÜŞÜK-3a: yeniden çalma sınırı açık odada da geçerli.
#[test]
fn rering_block_applies_in_open_room_too() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    let (l, _p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    r.cmd(SessionCommand::RejectCall);
    // T016-C (T016B-D3b): ret odayı kapatmaz; yeniden açmaya gerek yok.
    assert_eq!(r.s.state(), SessionState::Listening);
    r.advance(Duration::from_millis(4900));
    let (l, p2) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Listening, "oda açık kalır");
    assert_eq!(p2.closed(), Some(CloseCode::Busy));
    r.advance(Duration::from_millis(100));
    let (l, p3) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert_eq!(p3.closed(), None);
}

/// DÜŞÜK-1 + T016-C (T016B-D1): küçük saat kaymasıyla (≤ 5 dk) ileride kalan kanıt "şimdi"ye
/// kırpılır ve 14 gün sonra yoklama durur; çok ilerideki (saat ileri ayarlıyken yazılmış) kanıt
/// ise kanıtsız sayılır: hiç yoklanmaz.
#[test]
fn future_proof_timestamp_does_not_extend_probing() {
    let year = 365 * 24 * 3600;
    let mut r = Rig::new(store_proven(&[(PUB_A, unix_now() + year)]));
    r.standby(true);
    assert!(r.probes().is_empty(), "çok ilerideki kanıt yoklandı");
    let mut r = Rig::new(store_proven(&[(PUB_A, unix_now() + 60)]));
    r.standby(true);
    assert_eq!(r.probes(), vec![vec![sock(PUB_A)]]);
    r.advance(Duration::from_secs(14 * 24 * 3600 + 60));
    r.actions.clear();
    for _ in 0..3 {
        r.advance(Duration::from_secs(20));
    }
    assert!(r.probes().is_empty(), "gelecekteki kanıt süreyi uzattı");
}

static D1_CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn d1_clock() -> u64 {
    D1_CLOCK.load(std::sync::atomic::Ordering::SeqCst)
}

/// T016-C (T016B-D1): ileri tarihli kanıt yeniden başlatmalardan sağ çıkmaz. Saat (kanca)
/// geri alınıp oturum yeniden açılınca çok ilerideki kanıt kayda **bir kez** 0 (kanıtsız)
/// yazılır; sonraki açılışlarda da (saat yine ileri gitse bile) kanıtsız kalır ve yoklanmaz.
/// Küçük kaymalı kanıt kırpılmadan korunur.
#[test]
fn future_dated_proof_is_persisted_unproven_across_restarts() {
    use std::sync::atomic::Ordering::SeqCst;
    let day = 24 * 3600;
    let t0 = unix_now();
    let cfg = || SessionConfig {
        wall_clock: d1_clock,
        ..cfg()
    };
    // Saat 30 gün ileri ayarlıyken yazılmış kanıt (A) ve 2 dk ileride (B).
    let st = store_proven(&[(PUB_A, t0 + 30 * day), (PUB_B, t0 + 120)]);
    // 1. açılış: saat düzeltildi.
    D1_CLOCK.store(t0, SeqCst);
    let mut r = Rig::with_cfg(st.clone(), cfg());
    assert_eq!(
        stored(st.as_ref()),
        vec![(sock(PUB_A), 0), (sock(PUB_B), t0 + 120)],
        "ilerideki kanıt kayda kanıtsız yazılmalı"
    );
    r.standby(true);
    assert_eq!(r.probes(), vec![vec![sock(PUB_B)]]);
    drop(r);
    // 2. açılış: saat 31 gün ilerledi (A'nın eski zamanını geçti) — A yine kanıtsız.
    D1_CLOCK.store(t0 + 31 * day, SeqCst);
    let mut r = Rig::with_cfg(st.clone(), cfg());
    r.standby(true);
    assert!(
        r.probes().iter().all(|round| !round.contains(&sock(PUB_A))),
        "eski ileri tarihli kanıt yeniden başlatmada canlandı"
    );
    assert_eq!(stored(st.as_ref())[0], (sock(PUB_A), 0));
    // 3. açılış: saat geri — kayıt değişmez (tek yazım).
    D1_CLOCK.store(t0, SeqCst);
    let before = stored(st.as_ref());
    let _r = Rig::with_cfg(st.clone(), cfg());
    assert_eq!(stored(st.as_ref()), before);
}

// ---------------------------------------------------------------------------
// T016-C: T016B-D8 ve T016B-D3(b)
// ---------------------------------------------------------------------------

/// T016B-D8: gelen RING aramasında yalnız yerel `AcceptCall` (eşin `CallAccepted`'ı gelmeden)
/// `Çalıyor`da kalır, ses yok; eşin kabulüyle bağlanır. (`RingGate.peer: !rings` → `true`
/// mutantını öldürür.)
#[test]
fn local_accept_alone_does_not_connect_incoming_ring_call() {
    let (mut r, p) = ringing_callee();
    r.cmd(SessionCommand::AcceptCall);
    assert_eq!(p.sent_accept(), 1);
    for _ in 0..50 {
        r.tick();
        assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
        assert!(!p.media() && !r.s.media_enabled(), "eş kabul etmeden ses");
    }
    p.peer_accepts();
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media());
}

fn revokes(r: &Rig) -> usize {
    r.actions
        .iter()
        .filter(|a| matches!(a, NetAction::RevokeInvite))
        .count()
}

/// T016B-D3(b): açık odada çalan gelen arama reddedilir / cevapsız kalır / arayan vazgeçer
/// → `Dinliyor`a dönülür, oda ve davet korunur (`RevokeInvite` yok).
#[test]
fn ring_in_open_room_keeps_room_on_reject_timeout_and_missed() {
    for how in 0..3 {
        let mut r = Rig::new(standard_store());
        r.cmd(SessionCommand::CreateRoom);
        r.actions.clear();
        let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
        r.incoming(l);
        assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
        match how {
            0 => r.cmd(SessionCommand::RejectCall),
            1 => r.advance(RING_TIMEOUT),
            _ => {
                p.push(TransportEvent::Control(ControlMessage::Bye {
                    reason: ByeReason::Hangup,
                }));
                r.tick();
            }
        }
        assert_eq!(r.s.state(), SessionState::Listening, "durum {how}");
        assert_eq!(revokes(&r), 0, "oda kapandı {how}");
        assert!(!p.media());
        let ended = match how {
            0 => p.sent_bye(ByeReason::CallRejected),
            1 => p.sent_bye(ByeReason::NoAnswer),
            _ => p.closed().is_some(),
        };
        assert!(ended, "çalan bağlantı bitmedi {how}: {:?}", p.closed());
    }
}

/// T016B-D3(b): oda süresi çalarken dolduysa ret `Boşta`ya götürür ve oda kapanır.
#[test]
fn ring_in_open_room_after_room_expiry_goes_idle() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    // Oda 5 dk; 4 dk 30 s sonra çalar; oda çalarken dolar, sonra ret.
    r.advance(Duration::from_secs(4 * 60 + 30));
    assert_eq!(r.s.state(), SessionState::Listening);
    r.actions.clear();
    let (l, _p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    r.advance(Duration::from_secs(40));
    r.cmd(SessionCommand::RejectCall);
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(revokes(&r), 1);
}

/// T016B-D3(b): çalarken davetle gelen katılan `Busy` alır; çalan bağlantı etkilenmez. Kabul
/// edilince oda kapanır.
#[test]
fn joiner_while_ringing_gets_busy_and_accept_closes_room() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    r.actions.clear();
    let (l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    let (mut j, pj) = FakeLink::new(key(0x33), false, false, PUB_B);
    j.kind = LinkKind::Invited;
    r.incoming(j);
    r.tick();
    assert_eq!(pj.closed(), Some(CloseCode::Busy));
    assert!(!pj.media());
    assert_eq!(p.closed(), None);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert_eq!(revokes(&r), 0);
    r.cmd(SessionCommand::AcceptCall);
    p.peer_accepts();
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(revokes(&r), 1, "kabulde oda kapanmalı");
}

/// T016B-D3(b): oda açıkken RING'siz eski eşle (ya da arayan olarak) bugünkü davranış: oda
/// yalnız gelen çalmada korunur; bizim aramamız (`Çalıyor (giden)`) odayı korumaz.
#[test]
fn room_not_kept_for_non_ringing_peer_after_accept() {
    let mut r = Rig::new(standard_store());
    r.cmd(SessionCommand::CreateRoom);
    r.actions.clear();
    let (l, p) = FakeLink::new(key(PEER), false, false, PUB_A);
    r.incoming(l);
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    assert_eq!(revokes(&r), 0);
    r.cmd(SessionCommand::AcceptCall);
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media());
    assert_eq!(revokes(&r), 1);
}

static SLEEP_CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn sleep_clock() -> u64 {
    SLEEP_CLOCK.load(std::sync::atomic::Ordering::SeqCst)
}
static BACK_CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn back_clock() -> u64 {
    BACK_CLOCK.load(std::sync::atomic::Ordering::SeqCst)
}

/// DÜŞÜK-2 (macOS uykusu): `Instant` uykuda durur ve uyku olayı gelmez; sistem saati 2 gün
/// ilerler. Hazır bekleme turu duvar saatini sistem saatinden yeniler, 14 günü geçen kanıt
/// düşer.
#[test]
fn standby_rebases_wall_clock_after_sleep_without_resume_event() {
    use std::sync::atomic::Ordering::SeqCst;
    let t0 = unix_now();
    SLEEP_CLOCK.store(t0, SeqCst);
    let day = 24 * 3600;
    let cfg = SessionConfig {
        wall_clock: sleep_clock,
        ..cfg()
    };
    let mut r = Rig::with_cfg(
        store_proven(&[(PUB_A, t0 - 13 * day), (PUB_B, t0 - day)]),
        cfg,
    );
    r.standby(true);
    assert_eq!(r.probes(), vec![vec![sock(PUB_A), sock(PUB_B)]]);
    // "Uyku": sistem saati 2 gün ileri, tekdüze saat yalnız 20 s.
    SLEEP_CLOCK.store(t0 + 2 * day, SeqCst);
    r.actions.clear();
    r.advance(Duration::from_secs(20));
    assert_eq!(r.probes(), vec![vec![sock(PUB_B)]], "uyku süresi sayılmadı");
}

/// DÜŞÜK-2: sistem saati geri alınırsa duvar saati geri gitmez; kanıtın 14 günlük süresi
/// uzatılamaz.
#[test]
fn backwards_clock_jump_never_extends_probe_eligibility() {
    use std::sync::atomic::Ordering::SeqCst;
    let t0 = unix_now();
    BACK_CLOCK.store(t0, SeqCst);
    let day = 24 * 3600;
    let cfg = SessionConfig {
        wall_clock: back_clock,
        ..cfg()
    };
    let mut r = Rig::with_cfg(store_proven(&[(PUB_A, t0 - 14 * day + 10)]), cfg);
    r.standby(true);
    assert_eq!(r.probes(), vec![vec![sock(PUB_A)]]);
    BACK_CLOCK.store(t0 - 10 * day, SeqCst);
    r.actions.clear();
    for _ in 0..3 {
        r.advance(Duration::from_secs(20));
    }
    assert!(r.probes().is_empty(), "saat geri alınarak süre uzadı");
}

/// DÜŞÜK-4: çalarken aynı eşten gelen ikinci bacak (karar penceresi geçmiş olsa bile) çalan
/// bağlantının yerini almaz; kabul o bağlantıya bağlıdır.
#[test]
fn second_leg_while_ringing_never_replaces_the_ringing_link() {
    let mut r = Rig::new(standard_store());
    r.standby(true);
    let (mut l, p) = FakeLink::new(key(PEER), false, true, PUB_A);
    l.leg = Some(LegId::from_bytes([1; 16]));
    r.incoming(l);
    for _ in 0..50 {
        r.tick();
    }
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    // Karar penceresi (3 s) geçer; eş yolu "yeniler".
    r.advance(Duration::from_secs(5));
    let (mut l2, p2) = FakeLink::new(key(PEER), false, true, PUB_B);
    l2.leg = Some(LegId::from_bytes([2; 16]));
    r.incoming(l2);
    r.tick();
    assert_eq!(p2.closed(), Some(CloseCode::DuplicateLeg));
    assert_eq!(p.closed(), None, "çalan bağlantı kapandı");
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: true });
    r.cmd(SessionCommand::AcceptCall);
    p.peer_accepts();
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(p.media() && !p2.media());
}
