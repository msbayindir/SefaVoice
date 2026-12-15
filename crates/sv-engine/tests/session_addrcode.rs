//! T016-C — adres kodu (sahte bağlantı + sahte saat; ağ ve ses aygıtı yok). Gerçek sürücüyle
//! STUN sayımı ve log kanaryası: `session_quic.rs`.
//!
//! Kapsam: yapıştırılan adresler yalnız **sonraki** eşleşmiş arama girişiminde ek hedeftir;
//! girişim bitince ve 10 dk sonra düşer; kaydedilmez ve kanıtlanana kadar yoklanmaz; sabitlenmiş
//! el sıkışmasından sonra olağan kanıt kuralıyla kayda girer; sahte kodla arama sayısı sınırlı;
//! yanlış tür / bozuk / kendi kodumuz / kullanılamaz adres açık hata.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sv_core::engine::{SessionCommand, SessionState};
use sv_core::error::TransportError;
use sv_core::net::CloseCode;
use sv_core::net::control::{ByeReason, ControlMessage};
use sv_core::net::control::{Candidate, CandidateList};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{DatagramChannels, PathStats, Transport, TransportEvent};
use sv_core::redact::SecretString;
use sv_core::redact::{LegId, PeerAddr, PublicKey, SasWords, SecretBytes};
use sv_core::signal::WakeSignal;
use sv_engine::session::{
    CodeNote, LinkKind, MediaParts, NetAction, PeerLink, Session, SessionConfig, SessionEvent,
    StunOutcome, text,
};
use sv_net::invite::{AddressCode, HostInvite, ResponseCode};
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

const NEW_A: &str = "203.0.113.50:47999";
const NEW_PRIV: &str = "192.168.1.77:47999";

fn paired_no_addrs() -> Arc<MemoryStore> {
    store_proven(&[])
}

fn list(addrs: &[&str]) -> CandidateList {
    let mut l = CandidateList::new();
    for a in addrs {
        l.push(Candidate::new(sock(a)).unwrap()).unwrap();
    }
    l
}

fn code(addrs: &[&str]) -> SecretString {
    AddressCode::create(&list(addrs)).unwrap()
}

fn dials(r: &Rig) -> Vec<Vec<SocketAddr>> {
    r.actions
        .iter()
        .filter_map(|a| match a {
            NetAction::DialPinned { addrs, .. } => {
                Some(addrs.iter().map(PeerAddr::expose).collect())
            }
            _ => None,
        })
        .collect()
}

fn fail_dial(r: &mut Rig) {
    let g = r.last_dial().expect("arama yok");
    r.s.dial_result(g, Err(sv_net::error::NetError::Timeout), r.now);
    r.pump();
}

/// Henüz sonuçlanmamış son aramayı başarısız bitirir (her kuşak bir kez).
fn fail_new_dial(r: &mut Rig, done: &mut Option<u64>) {
    let g = r.last_dial();
    if g.is_some() && g != *done {
        *done = g;
        fail_dial(r);
    }
}

fn errors(r: &Rig) -> Vec<&'static str> {
    r.events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Error(m) => Some(*m),
            _ => None,
        })
        .collect()
}

/// Kod adresleri yalnız sonraki girişimde ve en çok `CODE_DIAL_ROUNDS` (4) turda aranır;
/// girişim bitince düşer, sonraki girişim onları denemez.
#[test]
fn pasted_addresses_are_used_only_for_the_next_attempt() {
    let st = paired_no_addrs();
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A, NEW_PRIV])));
    assert!(r.texts().contains(&text::ADDRESS_CODE_ACCEPTED));
    assert_eq!(r.s.address_code_pending(), 2);
    // Kod yapıştırmak tek başına hiçbir şey aramaz.
    assert!(dials(&r).is_empty());
    for _ in 0..50 {
        r.advance(Duration::from_secs(1));
    }
    assert!(dials(&r).is_empty(), "girişimsiz arama");
    r.cmd(SessionCommand::CallPairedPeer);
    let d = dials(&r);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0], vec![sock(NEW_A), sock(NEW_PRIV)]);
    // Başarısız turlar: en çok 4 turda kod adresi.
    let mut done = None;
    for _ in 0..30 {
        if r.s.state() != SessionState::Connecting {
            break;
        }
        fail_new_dial(&mut r, &mut done);
        r.advance(Duration::from_secs(1));
    }
    let code_rounds = dials(&r)
        .iter()
        .filter(|d| d.contains(&sock(NEW_A)))
        .count();
    assert_eq!(code_rounds, 4, "{:?}", dials(&r));
    assert_eq!(r.s.address_code_dials(), 8);
    // Girişim biter (kullanıcı kapatır): kod düşer.
    r.cmd(SessionCommand::HangUp);
    r.tick();
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.s.address_code_pending(), 0);
    r.actions.clear();
    r.cmd(SessionCommand::CallPairedPeer);
    for _ in 0..20 {
        r.advance(Duration::from_secs(1));
    }
    assert!(dials(&r).is_empty(), "sonraki girişim kodu yeniden denedi");
    // Hiçbir şey kaydedilmedi.
    assert!(stored(st.as_ref()).is_empty());
}

/// Girişim pencere dolarak (bağlantısız) biterse de kod düşer.
#[test]
fn pasted_addresses_expire_when_the_attempt_times_out() {
    let mut r = Rig::new(paired_no_addrs());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(dials(&r).len(), 1);
    for _ in 0..120 {
        r.advance(Duration::from_secs(1));
    }
    assert_eq!(r.s.state(), SessionState::Idle);
    assert_eq!(r.s.address_code_pending(), 0);
}

/// Yapıştırılıp kullanılmayan kod 10 dk sonra düşer (9:59'da hâlâ geçerli).
#[test]
fn pasted_addresses_expire_after_ten_minutes() {
    let mut r = Rig::new(paired_no_addrs());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    r.advance(Duration::from_secs(599));
    assert_eq!(r.s.address_code_pending(), 1);
    r.advance(Duration::from_secs(1));
    assert_eq!(r.s.address_code_pending(), 0);
    r.actions.clear();
    r.cmd(SessionCommand::CallPairedPeer);
    for _ in 0..10 {
        r.advance(Duration::from_secs(1));
    }
    assert!(dials(&r).is_empty(), "süresi dolan kod arandı");
    // Aramadan da düşer: süre dolunca `CallPairedPeer` girişimi kodu almaz (tick olmadan).
    let mut r = Rig::new(paired_no_addrs());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    r.now += Duration::from_secs(601);
    r.cmd(SessionCommand::CallPairedPeer);
    assert!(dials(&r).is_empty());
}

/// Kod adresleri kaydedilmez, hazır beklemede yoklanmaz; kayıtlı adres varken kod adresleri
/// birincil hedeften sonra eklenir.
#[test]
fn pasted_addresses_are_never_persisted_or_probed_before_proof() {
    let t = unix_now();
    let st = store_proven(&[(PUB_A, t)]);
    let mut r = Rig::new(st.clone());
    let before = stored(st.as_ref());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    r.standby(true);
    for _ in 0..100 {
        r.advance(Duration::from_secs(1));
    }
    for round in r.probes() {
        assert!(
            !round.contains(&sock(NEW_A)),
            "kanıtsız kod adresi yoklandı"
        );
    }
    assert!(!r.probes().is_empty());
    r.standby(false);
    r.actions.clear();
    r.cmd(SessionCommand::CallPairedPeer);
    let d = dials(&r);
    assert_eq!(d[0], vec![sock(PUB_A), sock(NEW_A)], "birincil önce");
    fail_dial(&mut r);
    r.advance(Duration::from_secs(3));
    assert_eq!(stored(st.as_ref()), before, "kod adresi kayda girdi");
}

/// Sabitlenmiş el sıkışması kod adresinde tamamlanınca adres olağan kuralla kanıtlı kayda
/// girer (ret edilse bile; kanıt kabul beklemez).
#[test]
fn pasted_address_is_proven_after_a_pinned_handshake() {
    let st = paired_no_addrs();
    let mut r = Rig::new(st.clone());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    r.cmd(SessionCommand::CallPairedPeer);
    let g = r.last_dial().unwrap();
    let (l, p) = FakeLink::new(key(PEER), true, true, NEW_A);
    r.s.dial_result(g, Ok(l), r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Ringing { incoming: false });
    let s = stored(st.as_ref());
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].0, sock(NEW_A));
    assert!(s[0].1 > 0, "kanıt zamanı yok");
    p.peer_accepts();
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    // Girişim bitti (bağlandı): kod düştü.
    assert_eq!(r.s.address_code_pending(), 0);
}

/// Sahte kod (8 genel + özel adres): en çok 2 genel + 2 özel tutulur, ayrılmış bloklar elenir;
/// arama sayısı sınırlıdır (4 tur × 4 adres).
#[test]
fn forged_code_gives_bounded_dial_attempts() {
    let mut r = Rig::new(paired_no_addrs());
    let forged = [
        "203.0.113.1:1000",
        "203.0.113.2:1000",
        "203.0.113.3:1000",
        "198.51.100.4:1000",
        "192.168.1.5:1000",
        "10.0.0.6:1000",
        "172.16.0.7:1000",
        "198.51.100.8:1000",
    ];
    r.cmd(SessionCommand::UseAddressCode(code(&forged)));
    assert_eq!(r.s.address_code_pending(), 4);
    r.cmd(SessionCommand::CallPairedPeer);
    let first = dials(&r)[0].clone();
    assert_eq!(
        first,
        vec![
            sock("203.0.113.1:1000"),
            sock("203.0.113.2:1000"),
            sock("192.168.1.5:1000"),
            sock("10.0.0.6:1000"),
        ]
    );
    let mut done = None;
    for _ in 0..60 {
        if r.s.state() != SessionState::Connecting {
            break;
        }
        fail_new_dial(&mut r, &mut done);
        r.advance(Duration::from_secs(1));
    }
    let total: usize = dials(&r).iter().map(Vec::len).sum();
    assert_eq!(dials(&r).len(), 4, "tur sayısı");
    assert_eq!(total, 16);
    assert_eq!(r.s.address_code_dials(), 16);
}

/// Ayrılmış/belgeleme blokları (test anahtarı kapalıyken), çok noktaya yayın, belirsiz adres:
/// kullanılabilir adres yok.
#[test]
fn reserved_ranges_are_rejected() {
    let cfg = SessionConfig::default();
    let mut r = Rig::with_cfg(paired_no_addrs(), cfg);
    r.cmd(SessionCommand::UseAddressCode(code(&[
        "203.0.113.1:1000",
        "198.51.100.2:1000",
        "192.0.2.3:1000",
        "240.0.0.4:1000",
        "198.18.0.5:1000",
        "0.1.2.3:1000",
        "127.0.0.1:1000",
        "[2001:db8::1]:1000",
    ])));
    assert_eq!(errors(&r), vec![text::ADDRESS_CODE_NO_USABLE]);
    assert_eq!(r.s.address_code_pending(), 0);
}

fn invite_and_response() -> (SecretString, SecretString) {
    let (_h, invite) = HostInvite::create(
        key(PEER),
        list(&[PUB_A]),
        Duration::from_secs(300),
        unix_now(),
        Instant::now(),
    )
    .unwrap();
    let resp = ResponseCode::create(&invite, key(LOCAL), &list(&[PUB_B])).unwrap();
    (invite.encode(), resp)
}

/// Yanlış tür her iki yönde açık hata: adres alanına davet/yanıt, davet/yanıt alanına adres
/// kodu; bozuk kod; kendi kodumuz; eşleşme yok; meşgul.
#[test]
fn wrong_kind_corrupted_own_and_state_errors() {
    let (inv, resp) = invite_and_response();
    let mut r = Rig::new(paired_no_addrs());
    r.cmd(SessionCommand::UseAddressCode(inv));
    r.cmd(SessionCommand::UseAddressCode(resp));
    r.cmd(SessionCommand::UseAddressCode(SecretString::new(
        "SVA1-ABCD-EFGH".to_owned(),
    )));
    let mut bad = code(&[NEW_A]).expose().to_owned();
    let last = bad.pop().unwrap();
    bad.push(if last == 'A' { 'B' } else { 'A' });
    r.cmd(SessionCommand::UseAddressCode(SecretString::new(bad)));
    r.cmd(SessionCommand::UseAddressCode(SecretString::new(
        "x".repeat(10_000),
    )));
    assert_eq!(
        errors(&r),
        vec![
            text::ADDRESS_CODE_IS_INVITE,
            text::ADDRESS_CODE_IS_RESPONSE,
            text::ADDRESS_CODE_INVALID,
            text::ADDRESS_CODE_INVALID,
            text::ADDRESS_CODE_INVALID,
        ]
    );
    assert_eq!(r.s.address_code_pending(), 0);
    // Davet alanına adres kodu.
    r.events.clear();
    r.cmd(SessionCommand::JoinWithInvite(code(&[NEW_A])));
    assert_eq!(errors(&r), vec![text::ADDRESS_CODE_WRONG_FIELD]);
    assert_eq!(r.s.state(), SessionState::Idle);
    // Yanıt alanına adres kodu (oda açık).
    r.events.clear();
    r.cmd(SessionCommand::CreateRoom);
    r.cmd(SessionCommand::AcceptInviteResponse(code(&[NEW_A])));
    assert_eq!(errors(&r), vec![text::ADDRESS_CODE_WRONG_FIELD]);
    assert_eq!(r.s.state(), SessionState::Listening);
    // Oda açıkken adres kodu kabul edilmez (meşgul).
    r.events.clear();
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    assert_eq!(errors(&r), vec![text::BUSY_LOCAL]);
    // Kendi kodumuz.
    let mut r = Rig::new(paired_no_addrs());
    r.s.set_local_candidates(vec![sock(NEW_A), sock(NEW_PRIV)]);
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_PRIV, NEW_A])));
    assert_eq!(errors(&r), vec![text::ADDRESS_CODE_OWN]);
    // Eşleşme yok.
    let mut r = Rig::new(Arc::new(MemoryStore::new()));
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A])));
    r.cmd(SessionCommand::CreateAddressCode);
    assert_eq!(errors(&r), vec![text::NOT_PAIRED, text::NOT_PAIRED]);
    assert!(
        !r.actions
            .iter()
            .any(|a| matches!(a, NetAction::AddressCode))
    );
}

/// Yeni kod öncekinin yerini alır.
#[test]
fn new_code_replaces_the_previous_one() {
    let mut r = Rig::new(paired_no_addrs());
    r.cmd(SessionCommand::UseAddressCode(code(&[NEW_A, NEW_PRIV])));
    r.cmd(SessionCommand::UseAddressCode(code(&[PUB_B])));
    assert_eq!(r.s.address_code_pending(), 1);
    r.cmd(SessionCommand::CallPairedPeer);
    assert_eq!(dials(&r)[0], vec![sock(PUB_B)]);
}

/// "Adres kodu oluştur": sürücüye tek istek (süren üretim varken yinelenmez); sonuç kod +
/// adres notu uyarısı; aday yoksa hata.
#[test]
fn create_address_code_flow_and_notes() {
    let mut r = Rig::new(paired_no_addrs());
    r.cmd(SessionCommand::CreateAddressCode);
    r.cmd(SessionCommand::CreateAddressCode);
    let n = r
        .actions
        .iter()
        .filter(|a| matches!(a, NetAction::AddressCode))
        .count();
    assert_eq!(n, 1);
    r.s.address_code_created(
        Some(code(&[NEW_PRIV])),
        CodeNote {
            lan_only: true,
            stun: StunOutcome::Off,
        },
    );
    r.pump();
    assert!(
        r.events
            .iter()
            .any(|e| matches!(e, SessionEvent::AddressCodeReady(_)))
    );
    assert!(r.texts().contains(&text::ADDRESS_CODE_LAN_ONLY));
    r.cmd(SessionCommand::CreateAddressCode);
    r.s.address_code_created(
        Some(code(&[NEW_PRIV])),
        CodeNote {
            lan_only: true,
            stun: StunOutcome::Failed,
        },
    );
    r.pump();
    assert!(r.texts().contains(&text::ADDRESS_CODE_STUN_FAILED));
    r.cmd(SessionCommand::CreateAddressCode);
    r.s.address_code_created(None, CodeNote::default());
    r.pump();
    assert_eq!(errors(&r), vec![text::ADDRESS_CODE_FAILED]);
    let dbg = format!("{:?}", r.events);
    assert!(!dbg.contains("192.168"), "olay Debug'ında adres");
    assert!(dbg.contains("AddressCodeReady([REDACTED])"));
}

/// İnceleme LOW-1: karışık kodda (kendi adresimiz + yabancı adres) kendi adresimiz süzülür —
/// hiçbir turda aranmaz, bekleyen sayıya girmez; yabancı adres aranır.
#[test]
fn own_address_in_mixed_code_is_never_dialed() {
    let mut r = Rig::new(paired_no_addrs());
    r.s.set_local_candidates(vec![sock(NEW_A), sock(NEW_PRIV)]);
    r.cmd(SessionCommand::UseAddressCode(code(&[
        NEW_A, PUB_B, NEW_PRIV,
    ])));
    assert!(errors(&r).is_empty(), "{:?}", errors(&r));
    assert!(r.texts().contains(&text::ADDRESS_CODE_ACCEPTED));
    assert_eq!(r.s.address_code_pending(), 1);
    r.cmd(SessionCommand::CallPairedPeer);
    let mut done = None;
    for _ in 0..30 {
        if r.s.state() != SessionState::Connecting {
            break;
        }
        fail_new_dial(&mut r, &mut done);
        r.advance(Duration::from_secs(1));
    }
    let d = dials(&r);
    assert!(!d.is_empty());
    for round in &d {
        assert_eq!(round, &vec![sock(PUB_B)], "kendi adresimiz arandı: {d:?}");
    }
}
