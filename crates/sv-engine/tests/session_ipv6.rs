//! T024: oturum düzeyinde IPv6 (ayar, davet/aday listesi, bacak tekilleştirme, saklama).
//!
//! İki gerçek [`SessionHandle`] + gerçek `SvEndpoint` + gerçek QUIC, süreç içi sanal ağda
//! ([`SimNet`]): IPv6'sız makinede de IPv6 yolları gerçekten çalışır. Uç noktayı test kurar
//! (`SessionHandle::start_with_endpoint_for_tests`, yalnız hata ayıklama derlemesi). Gerçek
//! soketli testler yalnız geri döngüdedir. Dış ağ yok.
#![cfg(debug_assertions)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sv_core::engine::{ConnectionMode, SessionCommand, SessionState};
use sv_core::error::TransportError;
use sv_core::net::CloseCode;
use sv_core::net::control::{Candidate, CandidateList, ControlMessage};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{DatagramChannels, PathStats, Transport, TransportEvent};
use sv_core::redact::{PeerAddr, PublicKey, SasWords, SecretBytes, SecretString};
use sv_core::signal::WakeSignal;
use sv_engine::session::{
    CandidateSource, LinkKind, MediaParts, NetAction, PeerLink, RuntimeConfig, Session,
    SessionConfig, SessionEvent, SessionHandle,
};
use sv_net::impair::simnet::SimNet;
use sv_net::invite::InviteCode;
use sv_net::limits::HandshakeGate;
use sv_net::transport::{Ipv6State, SvEndpoint};
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::{PinPolicy, SecretRecord, SecretStore};

const T10: Duration = Duration::from_secs(10);
const PORT: u16 = 47_820;

fn v4(host: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 7, host)), PORT)
}

/// Belgeleme öneki, yalnız sanal ağda (`allow_reserved_test_addrs`). `tmp`: geçici adres.
fn v6(host: u8, tmp: u16) -> SocketAddr {
    let ip = Ipv6Addr::new(0x2001, 0xdb8, 0, u16::from(host), 0, 0, 0xbeef, tmp);
    SocketAddr::new(IpAddr::V6(ip), PORT)
}

// --- log yakalama ------------------------------------------------------------

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Süreç genelinde ürün süzgeci (kendi hedeflerimiz TRACE); her test açar.
fn logs() -> LogBuf {
    use tracing_subscriber::layer::SubscriberExt as _;
    static LOGS: OnceLock<LogBuf> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buf = LogBuf::default();
        let w = buf.clone();
        let fmt = tracing_subscriber::fmt::layer()
            .with_writer(move || w.clone())
            .with_ansi(false);
        let sub = tracing_subscriber::registry()
            .with(fmt)
            .with(sv_engine::logging::targets(
                tracing::level_filters::LevelFilter::TRACE,
            ));
        tracing::subscriber::set_global_default(sub).unwrap();
        tracing::info!(target: "sv_engine", "log-yakalama-kanaryasi");
        buf
    })
    .clone()
}

/// Bu ikilideki testlerin hiçbir adresi (IPv4/IPv6) hiçbir düzeyde loglanmadı.
fn assert_no_address_logged() {
    let text = String::from_utf8_lossy(&logs().0.lock().unwrap()).into_owned();
    assert!(
        text.contains("log-yakalama-kanaryasi"),
        "yakalama çalışmıyor"
    );
    for needle in ["2001:db8", "192.168.7.", "beef:", "::1"] {
        for line in text.lines() {
            assert!(!line.contains(needle), "logda adres: {line}");
        }
    }
}

// --- düzenek -------------------------------------------------------------------

fn cfg(addrs: Vec<SocketAddr>) -> RuntimeConfig {
    RuntimeConfig {
        bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        session: SessionConfig {
            allow_reserved_test_addrs: true,
            allow_loopback_candidates: true,
            call_window: Duration::from_secs(20),
            learned_persist_interval: Duration::from_millis(50),
            ..SessionConfig::default()
        },
        candidates: CandidateSource::Fixed(addrs),
        tick: Duration::from_millis(10),
    }
}

/// Sanal ağda oturum; `ip6 = None`: bugünkü tek soketli uç.
fn start(net: &SimNet, host: u8, ip6: Option<u16>, store: &Arc<MemoryStore>) -> SessionHandle {
    let _ = logs();
    let s: Arc<dyn SecretStore> = store.clone();
    let mut addrs = vec![v4(host)];
    addrs.extend(ip6.map(|t| v6(host, t)));
    let h = SessionHandle::start_with_endpoint_for_tests(cfg(addrs), s, |id, opts| {
        let gate = HandshakeGate::new(Instant::now());
        let s4 = net.bind(v4(host));
        match ip6 {
            Some(t) => {
                SvEndpoint::with_abstract_sockets(s4, Some(net.bind(v6(host, t))), id, opts, gate)
            }
            None => SvEndpoint::with_abstract_socket(s4, id, opts, gate),
        }
    })
    .unwrap();
    let want = if ip6.is_some() {
        Ipv6State::Active
    } else {
        Ipv6State::Off
    };
    assert_eq!(h.ipv6_state(), want);
    h
}

fn stored(store: &MemoryStore) -> Vec<SocketAddr> {
    let rec = store.load().unwrap().unwrap();
    rec.peer_addrs().map(|a| a.expose()).collect()
}

fn stored_v6(store: &MemoryStore) -> Vec<SocketAddr> {
    let mut l = stored(store);
    l.retain(SocketAddr::is_ipv6);
    l
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + T10;
    while !f() {
        assert!(Instant::now() < end, "beklenmedi: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_event(h: &SessionHandle, mut pred: impl FnMut(&SessionEvent) -> bool) -> SessionEvent {
    let mut got = None;
    wait("olay", || {
        while let Some(e) = h.try_event() {
            if pred(&e) {
                got = Some(e);
                return true;
            }
        }
        false
    });
    got.unwrap()
}

fn wait_both(a: &SessionHandle, b: &SessionHandle, want: SessionState) {
    wait(&format!("{want:?}"), || {
        a.status().state == want && b.status().state == want
    });
}

/// `host` davet açar, `joiner` katılır, iki taraf onaylar. Davetin adreslerini döndürür.
fn pair(host: &SessionHandle, joiner: &SessionHandle) -> Vec<SocketAddr> {
    assert!(host.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(host, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    let addrs = InviteCode::decode(code.expose())
        .unwrap()
        .candidates()
        .as_slice()
        .iter()
        .map(Candidate::socket_addr)
        .collect();
    assert!(
        joiner.command(SessionCommand::JoinWithInvite(SecretString::new(
            code.expose().to_owned()
        )))
    );
    wait_both(host, joiner, SessionState::ConnectedProvisional);
    assert!(host.command(SessionCommand::ConfirmSas(true)));
    assert!(joiner.command(SessionCommand::ConfirmSas(true)));
    wait_both(host, joiner, SessionState::Connected);
    addrs
}

fn hang_up(a: &SessionHandle, b: &SessionHandle) {
    assert!(a.command(SessionCommand::HangUp));
    wait_both(a, b, SessionState::Idle);
}

/// Aynı anda iki yönlü eşleşmiş arama.
fn call_both(a: &SessionHandle, b: &SessionHandle) {
    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_both(a, b, SessionState::Connected);
}

// --- testler -------------------------------------------------------------------

/// (a, f) İki tarafta IPv6: davet IPv6'yı taşır, katılan IPv6'dan bağlanır, eşleşme ve sonraki
/// eşleşmiş arama çalışır; hiçbir adres loglanmaz.
#[test]
fn pairing_and_paired_call_over_ipv6() {
    let net = SimNet::new();
    let (sa, sb) = (Arc::new(MemoryStore::new()), Arc::new(MemoryStore::new()));
    let a = start(&net, 1, Some(1), &sa);
    let b = start(&net, 2, Some(1), &sb);
    let invite = pair(&a, &b);
    assert_eq!(invite, [v6(1, 1), v4(1)], "IPv6, ev içi IPv4'ten önce");
    assert_eq!(b.status().mode, ConnectionMode::Ipv6);
    assert_eq!(a.status().mode, ConnectionMode::Ipv6);
    hang_up(&a, &b);
    call_both(&a, &b);
    assert_eq!(a.status().mode, b.status().mode, "iki uç aynı bacakta");
    hang_up(&a, &b);
    a.shutdown();
    b.shutdown();
    assert_no_address_logged();
}

/// Karışık: IPv6'sız (kapalı ya da eski) taraf, IPv6'lı tarafın davetine IPv4'ten katılır ve
/// IPv6'lı taraf onu arayabilir. IPv6'sız tarafın kendi daveti hiç IPv6 taşımaz.
#[test]
fn peer_without_ipv6_still_connects_over_ipv4() {
    let net = SimNet::new();
    for new_side_hosts in [true, false] {
        let (sa, sb) = (Arc::new(MemoryStore::new()), Arc::new(MemoryStore::new()));
        let new = start(&net, 1, Some(1), &sa);
        let old = start(&net, 2, None, &sb);
        let invite = if new_side_hosts {
            pair(&new, &old)
        } else {
            pair(&old, &new)
        };
        assert_eq!(
            invite.iter().any(SocketAddr::is_ipv6),
            new_side_hosts,
            "{invite:?}"
        );
        assert_eq!(new.status().mode, ConnectionMode::Lan);
        hang_up(&new, &old);
        call_both(&new, &old);
        assert_eq!(new.status().mode, ConnectionMode::Lan);
        assert_eq!(old.status().mode, ConnectionMode::Lan);
        hang_up(&new, &old);
        new.shutdown();
        old.shutdown();
    }
    assert_no_address_logged();
}

/// Kendi kodumuzun notu (davet ve adres kodu): tek dış adres IPv6 ise bunu söyleyen not çıkar,
/// "yalnız ev içi adres var" değil; IPv6 soketi yokken bugünkü not aynen kalır.
#[test]
fn own_code_note_tells_ipv6_only_from_lan_only() {
    use sv_engine::session::{OwnCodeWarning, text};
    let net = SimNet::new();
    let (sa, sb) = (Arc::new(MemoryStore::new()), Arc::new(MemoryStore::new()));
    let six = start(&net, 1, Some(1), &sa);
    let four = start(&net, 2, None, &sb);
    pair(&six, &four);
    hang_up(&six, &four);
    for (h, want) in [
        (&six, OwnCodeWarning::V6OnlyStunOff),
        (&four, OwnCodeWarning::LanOnlyStunOff),
    ] {
        assert!(h.command(SessionCommand::CreateRoom));
        wait("davet notu", || h.status().own_code_warning == Some(want));
        assert!(h.command(SessionCommand::HangUp));
        wait("boşta", || h.status().state == SessionState::Idle);
    }
    for (h, want) in [
        (&six, text::OWN_CODE_V6_ONLY),
        (&four, text::ADDRESS_CODE_LAN_ONLY),
    ] {
        assert!(h.command(SessionCommand::CreateAddressCode));
        wait_event(h, |e| matches!(e, SessionEvent::AddressCodeReady(_)));
        let SessionEvent::Notice(got) = wait_event(h, |e| matches!(e, SessionEvent::Notice(_)))
        else {
            unreachable!()
        };
        assert_eq!(got, want);
    }
    six.shutdown();
    four.shutdown();
    assert_no_address_logged();
}

/// (b) Çapraz bacaklar: A, B'yi yalnız IPv4'ten; B, A'yı yalnız IPv6'dan **aynı anda** arar.
/// İki uç tek bacakta yakınsar (aynı bağlantı modu), `KeepLeg` penceresinden (3 s) uzun kararlı
/// kalır.
#[test]
fn cross_family_legs_converge_to_one() {
    let net = SimNet::new();
    let (sa, sb) = (Arc::new(MemoryStore::new()), Arc::new(MemoryStore::new()));
    let a = start(&net, 1, Some(1), &sa);
    let b = start(&net, 2, Some(1), &sb);
    pair(&a, &b);
    hang_up(&a, &b);
    for round in 0..4 {
        // Elle verilen adres tek başına aranır: iki yön iki ayrı ailede.
        let (to_b, to_a) = if round % 2 == 0 {
            (v4(2), v6(1, 1))
        } else {
            (v6(2, 1), v4(1))
        };
        assert!(a.set_peer_address(to_b) && b.set_peer_address(to_a));
        std::thread::sleep(Duration::from_millis(50));
        let (s0, r0) = (a.keep_leg_counts(), b.keep_leg_counts());
        if round < 2 {
            call_both(&a, &b);
        } else {
            call_both(&b, &a);
        }
        let (s1, r1) = (a.keep_leg_counts(), b.keep_leg_counts());
        assert!(
            s1.0 + r1.0 > s0.0 + r0.0 && s1.1 + r1.1 > s0.1 + r0.1,
            "tur {round}: KeepLeg yolu kullanılmadı"
        );
        assert_eq!(a.status().mode, b.status().mode, "tur {round}");
        if round == 0 {
            std::thread::sleep(Duration::from_millis(3_500));
        }
        assert_eq!(a.status().state, SessionState::Connected, "tur {round}");
        assert_eq!(b.status().state, SessionState::Connected, "tur {round}");
        assert_eq!(a.status().mode, b.status().mode, "tur {round}");
        hang_up(&a, &b);
    }
    a.shutdown();
    b.shutdown();
    assert_no_address_logged();
}

/// (g) Geçici adres dönmesi: B her "günde" yeni IPv6 adresiyle açılır. A'nın kaydında her zaman
/// en çok bir IPv6 (en yenisi) vardır ve IPv4 adresi kayıttan düşmez; arayan taraf değişse de.
#[test]
fn stored_record_keeps_one_fresh_ipv6_address() {
    let net = SimNet::new();
    let (sa, sb) = (Arc::new(MemoryStore::new()), Arc::new(MemoryStore::new()));
    let a = start(&net, 1, Some(1), &sa);
    let mut b = start(&net, 2, Some(1), &sb);
    pair(&a, &b);
    assert!(a.set_standby(true), "yalnız B ararken A'da çalsın");
    // IPv4 adresi A'ya B'nin ilk aday güncellemesiyle gelir; döngü "bir daha düşmez" der.
    wait("ilk kayıt", || {
        stored_v6(&sa) == [v6(2, 1)] && stored(&sa).contains(&v4(2))
    });
    hang_up(&a, &b);
    for day in 2..=7u16 {
        b.shutdown();
        b = start(&net, 2, Some(day), &sb);
        // Üç yön: iki taraf birden, yalnız A (eski kayıtla), yalnız B (gelen bağlantı).
        match day % 3 {
            0 => call_both(&a, &b),
            1 => call_both(&b, &a),
            _ => {
                assert!(b.command(SessionCommand::CallPairedPeer));
                std::thread::sleep(Duration::from_millis(200));
                assert!(a.command(SessionCommand::AcceptCall));
                wait_both(&a, &b, SessionState::Connected);
            }
        }
        wait(&format!("gün {day}: güncel IPv6"), || {
            assert!(stored_v6(&sa).len() <= 1, "gün {day}");
            stored_v6(&sa) == [v6(2, day)]
        });
        assert!(stored(&sa).contains(&v4(2)), "gün {day}: IPv4 düştü");
        assert_eq!(stored_v6(&sb), [v6(1, 1)], "gün {day}: B'nin kaydı");
        hang_up(&a, &b);
    }
    a.shutdown();
    b.shutdown();
    assert_no_address_logged();
}

/// (i) Gerçek soketler, gerçek başlatma yolu: ayar kapalıyken (varsayılan) IPv6 soketi **hiç
/// denenmez** (`Off`; açılamadı değil). Açıkken denenir ve IPv6'sız makinede oturum IPv4 ile,
/// aynı portta sürer. Her yerde koşar.
#[test]
fn setting_off_never_tries_an_ipv6_socket() {
    let _ = logs();
    let store = || -> Arc<dyn SecretStore> { Arc::new(MemoryStore::new()) };
    assert!(!SessionConfig::default().ipv6_enabled);
    assert!(!sv_core::settings::Settings::default().network.v6_enabled);
    let lo = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let off = SessionHandle::start(cfg(vec![lo]), store(), None, None).unwrap();
    assert_eq!(off.ipv6_state(), Ipv6State::Off);
    // Boş port bul, sonra IPv6 açık olarak tam o portu iste.
    let port = std::net::UdpSocket::bind(lo)
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut on = cfg(vec![lo]);
    on.session.ipv6_enabled = true;
    on.bind.set_port(port);
    let on = SessionHandle::start(on, store(), None, None).unwrap();
    let have_v6 = std::net::UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).is_ok();
    let want = if have_v6 {
        Ipv6State::Active
    } else {
        Ipv6State::Unavailable
    };
    assert_eq!(on.ipv6_state(), want);
    assert_eq!(on.status().local_port, port, "port değişmedi");
    // Açık/açılamamış uçla kapalı uç IPv4'ten eşleşir; davette IPv6 yok (yerel aday listesi
    // sabit: yalnız 127.0.0.1).
    let invite = pair(&off, &on);
    assert!(invite.iter().all(SocketAddr::is_ipv4));
    hang_up(&off, &on);
    off.shutdown();
    on.shutdown();
}

// --- saklama kuralı: durum makinesi (sahte bağlantı, sahte saat) -------------------

struct Link {
    at: SocketAddr,
    dialed: bool,
    peer: PublicKey,
    events: VecDeque<TransportEvent>,
}

impl Transport for Link {
    fn take_datagram_channels(&mut self) -> Option<DatagramChannels> {
        None
    }
    fn send_control(&mut self, _: &ControlMessage) -> Result<(), TransportError> {
        Ok(())
    }
    fn poll_event(&mut self) -> Option<TransportEvent> {
        self.events.pop_front()
    }
    fn set_event_signal(&mut self, _: Arc<dyn WakeSignal>) {}
    fn peer_public_key(&self) -> Option<PublicKey> {
        Some(self.peer)
    }
    fn path_stats(&self) -> PathStats {
        PathStats::default()
    }
    fn close(&mut self, _: CloseCode) {}
}

impl PeerLink for Link {
    fn link_kind(&self) -> LinkKind {
        LinkKind::Pinned
    }
    fn sas_words(&self) -> Option<SasWords> {
        None
    }
    fn locally_initiated(&self) -> bool {
        self.dialed
    }
    fn remote_addr(&self) -> Option<PeerAddr> {
        Some(PeerAddr::new(self.at))
    }
    fn enable_media(&mut self) -> Option<MediaParts> {
        None
    }
    fn send_report(&mut self, _: u16, _: &ReceiverReport) {}
}

fn sa(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

/// `stored` kayıtlıyken `at` adresinden (aradığımız / gelen) bağlantı kurulur ve eş `announced`'ı
/// bildirir. (Bağlanınca, bildirimden sonra) sıralanmış kayıt.
fn record_after(
    stored_addrs: &[&str],
    at: &str,
    dialed: bool,
    announced: &[&str],
) -> (Vec<SocketAddr>, Vec<SocketAddr>) {
    let peer = PublicKey::from_bytes([0x90; 32]);
    let mut rec = SecretRecord::new(SecretBytes::new([7u8; 32]));
    rec.pin_peer(peer, 1, PinPolicy::OnlyIfEmpty).unwrap();
    let with: Vec<(PeerAddr, u64)> = stored_addrs
        .iter()
        .map(|s| (PeerAddr::new(sa(s)), 0))
        .collect();
    rec.set_peer_addrs_proven(&with).unwrap();
    let store = Arc::new(MemoryStore::new());
    store.save(&rec).unwrap();
    let cfg = SessionConfig {
        allow_reserved_test_addrs: true,
        ..SessionConfig::default()
    };
    let local = PublicKey::from_bytes([0x50; 32]);
    let mut s: Session<Link> = Session::new(cfg, store.clone(), local, None).unwrap();
    let now = Instant::now();
    s.command(SessionCommand::CallPairedPeer, now);
    let mut generation = None;
    while let Some(a) = s.next_action() {
        if let NetAction::DialPinned { generation: g, .. } = a {
            generation = Some(g);
        }
    }
    let mut candidates = CandidateList::new();
    for a in announced {
        candidates.push(Candidate::new(sa(a)).unwrap()).unwrap();
    }
    let link = Link {
        at: sa(at),
        dialed,
        peer,
        events: VecDeque::from([TransportEvent::Control(ControlMessage::CandidateUpdate {
            candidates,
        })]),
    };
    if dialed {
        s.dial_result(generation.unwrap(), Ok(link), now);
    } else {
        s.incoming(link, now);
    }
    let sorted = || {
        let mut l = stored(&store);
        l.sort();
        l
    };
    let connected = sorted();
    s.tick(now + Duration::from_millis(20));
    assert_eq!(s.state(), SessionState::Connected);
    (connected, sorted())
}

/// (g) Kayıtta en çok bir IPv6: bağlı olunan > eşin şimdi bildirdiği > eski kayıt. IPv4 kaydı
/// bundan etkilenmez.
#[test]
fn stored_v6_rule_is_exact() {
    const OLD6: &str = "[2001:db8::a]:47820";
    const NEW6: &str = "[2001:db8::b]:47820";
    const OTHER6: &str = "[2001:db8::c]:47820";
    const A4: &str = "198.51.100.7:47820";
    const B4: &str = "198.51.100.8:47820";
    const C4: &str = "198.51.100.9:47820";
    const D4: &str = "198.51.100.10:47820";
    const EXT4: &str = "203.0.113.9:47820";
    const LAN4: &str = "192.168.1.40:47820";
    let set = |l: &[&str]| {
        let mut v: Vec<SocketAddr> = l.iter().map(|s| sa(s)).collect();
        v.sort();
        v
    };
    let check = |what: &str,
                 got: (Vec<SocketAddr>, Vec<SocketAddr>),
                 connected: &[&str],
                 updated: &[&str]| {
        assert_eq!(got.0, set(connected), "{what}: bağlanınca");
        assert_eq!(got.1, set(updated), "{what}: bildirimden sonra");
    };
    check(
        "aradığımız yeni IPv6 eskisinin yerini alır",
        record_after(&[A4, OLD6, B4, C4], NEW6, true, &[NEW6]),
        &[NEW6, A4, B4, C4],
        &[NEW6, A4, B4, C4],
    );
    check(
        "gelen IPv6 kaynağı eskisinin yerini alır",
        record_after(&[A4, OLD6], NEW6, false, &[NEW6]),
        &[A4, NEW6],
        &[A4, NEW6],
    );
    check(
        "IPv4 aramada bildirilen IPv6 eskisinin yerini alır",
        record_after(&[A4, OLD6], A4, true, &[EXT4, NEW6]),
        &[A4, OLD6],
        &[A4, EXT4, NEW6],
    );
    check(
        "gelen IPv4'te bildirilen IPv6 eskisinin yerini alır",
        record_after(&[A4, OLD6], B4, false, &[NEW6]),
        &[A4, OLD6, B4],
        &[A4, B4, NEW6],
    );
    check(
        "eş iki IPv6 bildirse de biri alınır, ev içi adres yuvasını kaybetmez",
        record_after(&[A4], A4, true, &[NEW6, OTHER6, LAN4]),
        &[A4],
        &[A4, NEW6, LAN4],
    );
    check(
        "bağlı olunan IPv6, bildirilen başka IPv6'ya değişmez",
        record_after(&[A4], NEW6, true, &[OTHER6, LAN4]),
        &[A4, NEW6],
        &[A4, NEW6, LAN4],
    );
    check(
        "IPv6 bildirilmezse kayıttaki IPv6 kalır",
        record_after(&[A4, OLD6], A4, true, &[LAN4]),
        &[A4, OLD6],
        &[A4, OLD6, LAN4],
    );
    check(
        "gelen IPv6, dolu IPv4 kaydından yer almaz",
        record_after(&[A4, B4, C4, D4], NEW6, false, &[NEW6]),
        &[A4, B4, C4, D4],
        &[A4, B4, C4, D4],
    );
}
