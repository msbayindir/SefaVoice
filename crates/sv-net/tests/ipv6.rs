//! T024: isteğe bağlı yalnız-IPv6 ikinci soket (`SvEndpoint::bind_with_ipv6`).
//!
//! Belirlenimci testler süreç içi sanal ağda ([`SimNet`]) koşar: gerçek `SvEndpoint` + gerçek
//! QUIC, IPv4 ve IPv6 adresli iki sanal soket. Gerçek soketli testler yalnız geri döngüdedir
//! (127.0.0.1, ::1) ve makinede IPv6 yoksa **atlar**; atladığını stderr'e `ATLANDI` ile yazar
//! (atlanan test "geçti" sayılmaz). Dış ağ yok.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use sv_core::net::control::{AuthResultCode, Candidate, CandidateList};
use sv_core::net::datagram::MAX_DATAGRAM_LEN;
use sv_core::net::transport::{SendOutcome, Transport};
use sv_net::discovery::stun::{MAX_STUN_MESSAGE_LEN, encode_binding_success, transaction_id};
use sv_net::error::NetError;
use sv_net::impair::simnet::SimNet;
use sv_net::invite::InviteCode;
use sv_net::limits::HandshakeGate;
use sv_net::punch::{LegInfo, select_leg, select_leg_invite, sends_keep_leg};
use sv_net::transport::{EndpointOptions, Ipv6State, QuicTransport, SvEndpoint};

const T5: Duration = Duration::from_secs(5);

fn v4(host: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 7, host)), 47_820)
}

/// 2001:db8::/32 belgeleme öneki; yalnız sanal ağda.
fn v6(host: u16) -> SocketAddr {
    SocketAddr::new(
        IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, host, 0, 0, 0, 1)),
        47_820,
    )
}

/// Sanal ağda iki soketli uç.
fn dual(net: &SimNet, host: u8) -> SvEndpoint {
    let ep = SvEndpoint::with_abstract_sockets(
        net.bind(v4(host)),
        Some(net.bind(v6(u16::from(host)))),
        ident(),
        EndpointOptions::default(),
        HandshakeGate::new(Instant::now()),
    )
    .unwrap();
    assert!(ep.has_ipv6());
    assert_eq!(ep.ipv6_state(), Ipv6State::Active);
    ep
}

/// Sanal ağda bugünkü tek (IPv4) soketli uç.
fn single(net: &SimNet, host: u8) -> SvEndpoint {
    SvEndpoint::with_abstract_socket(
        net.bind(v4(host)),
        ident(),
        EndpointOptions::default(),
        HandshakeGate::new(Instant::now()),
    )
    .unwrap()
}

fn pin(a: &SvEndpoint, b: &SvEndpoint) {
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
}

fn cands(addrs: &[SocketAddr]) -> CandidateList {
    let mut l = CandidateList::new();
    for a in addrs {
        l.push(Candidate::new(*a).unwrap()).unwrap();
    }
    l
}

async fn call(a: &SvEndpoint, to: SocketAddr, b: &SvEndpoint) -> (QuicTransport, QuicTransport) {
    let (ta, tb) = tokio::join!(a.dial_pinned(to, b.public_key()), async {
        tokio::time::timeout(T5, b.accept()).await
    });
    (ta.unwrap(), tb.unwrap().unwrap().transport)
}

/// Bir ses datagramı `from` → `to` ulaşır.
async fn audio_flows(from: &mut QuicTransport, to: &mut QuicTransport, fill: u8) {
    from.set_media_enabled(true);
    to.set_media_enabled(true);
    let mut tx = from.take_datagram_channels().unwrap();
    let mut rx = to.take_datagram_channels().unwrap();
    let want = audio(1, 960, fill, 40);
    let mut out = [0u8; MAX_DATAGRAM_LEN];
    let end = Instant::now() + T5;
    loop {
        assert!(matches!(tx.sender.try_send(&want), SendOutcome::Queued));
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Some(n) = rx.receiver.try_recv(&mut out) {
            assert_eq!(&out[..n], want.as_slice());
            return;
        }
        assert!(Instant::now() < end, "ses gelmedi");
    }
}

/// (a) IPv6 üzerinden arama ve kabul; ses akar; aynı uçlar IPv4'ten de aranabilir.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pinned_call_over_ipv6_and_ipv4() {
    let net = SimNet::new();
    let (a, b) = (dual(&net, 1), dual(&net, 2));
    pin(&a, &b);
    b.set_listening(true);
    let (mut ta, mut tb) = call(&a, v6(2), &b).await;
    assert_eq!(ta.raw_connection().remote_address(), v6(2));
    assert_eq!(tb.raw_connection().remote_address(), v6(1));
    audio_flows(&mut ta, &mut tb, 0xA5).await;
    let (tc, td) = call(&a, v4(2), &b).await;
    assert_eq!(tc.raw_connection().remote_address(), v4(2));
    assert_eq!(td.raw_connection().remote_address(), v4(1));
    assert_eq!(b.open_connections(), 2, "sayaç iki soketi toplar");
    // STUN'un kullandığı adres IPv4 kalır; iki soket aynı port numarasında.
    assert_eq!(a.local_addr().unwrap(), v4(1));
    assert_eq!(a.ipv6_port(), Some(v4(1).port()));
}

/// (b) Aynı eşle IPv4 ve IPv6 bacağı birlikte kurulur; iki uç aynı kuralla **aynı** bacağı
/// seçer. (Oturum düzeyi: `sv-engine/tests/session_ipv6.rs`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v4_and_v6_legs_dedup_to_the_same_leg() {
    let net = SimNet::new();
    for _ in 0..4 {
        let (a, b) = (dual(&net, 1), dual(&net, 2));
        pin(&a, &b);
        b.set_listening(true);
        let (a4, b4) = call(&a, v4(2), &b).await;
        let (a6, b6) = call(&a, v6(2), &b).await;
        let info = |t: &QuicTransport| LegInfo {
            id: t.leg_id().unwrap(),
            initiated_locally: t.initiated_locally(),
        };
        let (la, lb) = ([info(&a4), info(&a6)], [info(&b4), info(&b6)]);
        assert!(la[0].id == lb[0].id && la[1].id == lb[1].id);
        assert!(la[0].id != la[1].id, "iki ayrı bacak");
        let (ka, kb) = (a.public_key(), b.public_key());
        // Seçim, küçük anahtarlı taraf aradıysa bir bacak; değilse iki uçta da "henüz yok".
        let kept = select_leg(&ka, &kb, &la);
        assert_eq!(kept, select_leg(&kb, &ka, &lb));
        assert_eq!(kept.is_some(), sends_keep_leg(&ka, &kb));
        // Davet kipinin kuralı başlatandan bağımsızdır: her zaman aynı tek bacak.
        let kept = select_leg_invite(&la);
        assert!(kept.is_some());
        assert_eq!(kept, select_leg_invite(&lb));
    }
}

/// (c) Davet iki sokette **birlikte** tek kullanımlıktır: iki yabancı aynı anda biri IPv4'ten
/// biri IPv6'dan dener; tam olarak biri kabul edilir. Kazananın soketinden bağımsız.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invite_is_single_use_across_both_sockets() {
    let net = SimNet::new();
    for round in 0..6u8 {
        let host = dual(&net, 1);
        let (j4, j6) = (dual(&net, 2), dual(&net, 3));
        let (_inv, code) = host
            .host_invite(cands(&[v4(1), v6(1)]), Duration::from_secs(300))
            .unwrap();
        let code = InviteCode::decode(code.encode().expose()).unwrap();
        // Çift turlarda yarış; tek turlarda IPv6 ya da IPv4 önce tamamlanır.
        let (r4, r6) = match round {
            1 | 5 => {
                let r6 = j6.dial_invite(v6(1), &code).await;
                assert!(r6.is_ok());
                (j4.dial_invite(v4(1), &code).await, r6)
            }
            3 => {
                let r4 = j4.dial_invite(v4(1), &code).await;
                assert!(r4.is_ok());
                (r4, j6.dial_invite(v6(1), &code).await)
            }
            _ => tokio::join!(j4.dial_invite(v4(1), &code), j6.dial_invite(v6(1), &code)),
        };
        assert_eq!(
            u8::from(r4.is_ok()) + u8::from(r6.is_ok()),
            1,
            "tur {round}: {:?} / {:?}",
            r4.as_ref().err(),
            r6.as_ref().err()
        );
        let lost = r4.err().or(r6.err()).unwrap();
        assert!(
            matches!(
                lost,
                NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed)
            ),
            "tur {round}: {lost:?}"
        );
        tokio::time::timeout(T5, host.accept())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(host.accept_stats().delivered.load(Ordering::Acquire), 1);
        // Kapı sayaçları iki soketi birlikte sayar.
        assert!(host.gate_stats().accepted >= 2, "tur {round}");
    }
}

/// (d) `set_listening(false)` iki soketi de kapatır; yeniden açınca ikisi de kabul eder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_listening_controls_both_sockets() {
    let net = SimNet::new();
    let (a, b) = (dual(&net, 1), dual(&net, 2));
    pin(&a, &b);
    let refused = |r: Result<QuicTransport, NetError>, what: &str| {
        assert!(r.is_err(), "{what}: dinlemeyen uç bağlantı kabul etti");
    };
    // Başlangıçta kalıcı dinleyici yok.
    refused(a.dial_pinned(v6(2), b.public_key()).await, "başlangıç v6");
    refused(a.dial_pinned(v4(2), b.public_key()).await, "başlangıç v4");
    b.set_listening(true);
    drop(call(&a, v4(2), &b).await);
    drop(call(&a, v6(2), &b).await);
    b.set_listening(false);
    refused(a.dial_pinned(v4(2), b.public_key()).await, "kapalı v4");
    refused(a.dial_pinned(v6(2), b.public_key()).await, "kapalı v6");
    assert_eq!(b.accept_stats().delivered.load(Ordering::Acquire), 2);
}

/// IPv6 bacağı olmayan uçta IPv6 hedefi hemen `ConnectFailed`dir (bugünkü davranış); uç
/// IPv4'ten çalışır. İki soketli eş, eski/tek soketli eşle IPv4'ten görüşür.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_v6_leg_ipv6_dial_fails_fast_and_v4_works() {
    let net = SimNet::new();
    let (old, new) = (single(&net, 1), dual(&net, 2));
    pin(&old, &new);
    assert_eq!(old.ipv6_state(), Ipv6State::Off);
    assert!(!old.has_ipv6() && old.ipv6_port().is_none());
    new.set_listening(true);
    old.set_listening(true);
    let t0 = Instant::now();
    let r = old.dial_pinned(v6(2), new.public_key()).await;
    assert!(matches!(r, Err(NetError::ConnectFailed)), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(1));
    drop(call(&old, v4(2), &new).await);
    drop(call(&new, v4(1), &old).await);
    // İstenmiş ama açılamamış IPv6: aynı davranış, yalnız durum farklı.
    let failed = SvEndpoint::with_abstract_sockets(
        net.bind(v4(3)),
        None,
        ident(),
        EndpointOptions::default(),
        HandshakeGate::new(Instant::now()),
    )
    .unwrap();
    assert_eq!(failed.ipv6_state(), Ipv6State::Unavailable);
    pin(&failed, &new);
    let r = failed.dial_pinned(v6(2), new.public_key()).await;
    assert!(matches!(r, Err(NetError::ConnectFailed)), "{r:?}");
    drop(call(&failed, v4(2), &new).await);
}

/// STUN IPv4 soketinde kalır; yoklama hedefin ailesinin soketinden çıkar; sayaç ikisini toplar.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stun_stays_on_v4_and_probe_follows_the_family() {
    let net = SimNet::new();
    let a = dual(&net, 1);
    let server = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 3478);
    let mapped = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5)), 4000);
    let sock = net.bind(server);
    let task = tokio::spawn(async move {
        let (req, from) = sock.recv_from().await;
        let mut out = [0u8; MAX_STUN_MESSAGE_LEN];
        let n =
            encode_binding_success(&transaction_id(&req).unwrap(), mapped, &[], &mut out).unwrap();
        sock.send_to(&out[..n], from);
        from
    });
    assert_eq!(a.stun_query(server).await.unwrap(), mapped);
    assert_eq!(task.await.unwrap(), v4(1));
    assert_eq!(a.raw_datagrams_sent(), 1);
    let (p4, p6) = (net.bind(v4(9)), net.bind(v6(9)));
    a.probe(v4(9)).await.unwrap();
    a.probe(v6(9)).await.unwrap();
    assert_eq!(p4.recv_from().await.1, v4(1));
    assert_eq!(p6.recv_from().await.1, v6(1));
    assert_eq!(a.raw_datagrams_sent(), 3);
}

/// Bırakılan uç iki soketteki bağlantıyı da kapatır.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drop_closes_both_legs() {
    let net = SimNet::new();
    let (a, b) = (dual(&net, 1), dual(&net, 2));
    pin(&a, &b);
    b.set_listening(true);
    let (_a4, mut b4) = call(&a, v4(2), &b).await;
    let (_a6, mut b6) = call(&a, v6(2), &b).await;
    drop(a);
    assert!(wait_closed(&mut b4, T5).await.is_some());
    assert!(wait_closed(&mut b6, T5).await.is_some());
}

// ---------------------------------------------------------------------------
// Gerçek soketler (yalnız geri döngü)
// ---------------------------------------------------------------------------

/// `::1` bağlanabiliyorsa `true`; değilse atlamayı yakalanmayan stderr'e yazar.
fn ipv6_or_skip(test: &str) -> bool {
    match UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)) {
        Ok(_) => {
            log_uncaptured(&format!("T024 {test}: IPv6 VAR, test KOŞTU"));
            true
        }
        Err(e) => {
            log_uncaptured(&format!(
                "T024 {test}: ATLANDI (::1 bağlanamadı: {:?})",
                e.kind()
            ));
            false
        }
    }
}

/// (e) IPv6 soketi açılamazsa IPv4 bozulmaz ve port değişmez. IPv6'sız makinede açılamama
/// kendiliğinden olur; IPv6'lı makinede aynı IPv6 portu önceden doldurulur. Her yerde koşar.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v6_socket_failure_keeps_v4_and_port() {
    // Boş bir IPv4 portu bul, IPv6 karşılığını (varsa) doldur.
    let (port, blocker) = {
        let probe = UdpSocket::bind(lo()).unwrap();
        let port = probe.local_addr().unwrap().port();
        (port, UdpSocket::bind((Ipv6Addr::LOCALHOST, port)))
    };
    log_uncaptured(&format!(
        "T024 v6_socket_failure_keeps_v4_and_port: neden = {}",
        if blocker.is_ok() {
            "port dolu"
        } else {
            "IPv6 yok"
        }
    ));
    let at = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let a = SvEndpoint::bind_with_ipv6(at, ident(), EndpointOptions::default()).unwrap();
    assert_eq!(a.ipv6_state(), Ipv6State::Unavailable);
    assert!(!a.has_ipv6());
    assert_eq!(a.local_addr().unwrap(), at, "port değişmedi");
    let b = endpoint(ident());
    pin(&a, &b);
    a.set_listening(true);
    b.set_listening(true);
    drop(call(&b, at, &a).await);
    drop(call(&a, b.local_addr().unwrap(), &b).await);
}

/// IPv4 portu doluysa hata [`SvEndpoint::bind`] ile aynıdır (uygulamanın port yedeği aynen
/// işler); belirli bir IPv4 arayüzüne bağlanınca IPv6 açılmaz.
#[tokio::test]
async fn v4_bind_error_is_unchanged() {
    let held = UdpSocket::bind(lo()).unwrap();
    let at = held.local_addr().unwrap();
    let plain = SvEndpoint::bind(at, ident(), EndpointOptions::default()).unwrap_err();
    let dual = SvEndpoint::bind_with_ipv6(at, ident(), EndpointOptions::default()).unwrap_err();
    assert_eq!(plain, dual);
    assert!(matches!(dual, NetError::Io(_)));
}

/// Gerçek soketler: IPv6 aynı port numarasında açılır, arama IPv6'dan ve IPv4'ten çalışır.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_ipv6_loopback_same_port_call() {
    if !ipv6_or_skip("real_ipv6_loopback_same_port_call") {
        return;
    }
    let mk = || SvEndpoint::bind_with_ipv6(lo(), ident(), EndpointOptions::default()).unwrap();
    let (a, b) = (mk(), mk());
    // IPv4'ün seçtiği portun IPv6'da başka süreçte dolu olması çok düşük olasılıktır.
    assert_eq!(a.ipv6_state(), Ipv6State::Active);
    let port = b.local_addr().unwrap().port();
    assert!(b.local_addr().unwrap().is_ipv4());
    assert_eq!(b.ipv6_port(), Some(port));
    pin(&a, &b);
    b.set_listening(true);
    let to6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port);
    let (mut ta, mut tb) = call(&a, to6, &b).await;
    assert!(ta.raw_connection().remote_address().is_ipv6());
    audio_flows(&mut ta, &mut tb, 0x5A).await;
    drop(call(&a, b.local_addr().unwrap(), &b).await);
    b.set_listening(false);
    assert!(a.dial_pinned(to6, b.public_key()).await.is_err());
}

/// Gerçek soketler, uygulamadaki biçim: `0.0.0.0:0` + `[::]` aynı port (yalnız-IPv6 olmasa
/// Linux'ta ikinci bağlama IPv4 ile çakışırdı). Paket gönderilmez.
#[tokio::test]
async fn real_unspecified_addresses_share_the_port() {
    if !ipv6_or_skip("real_unspecified_addresses_share_the_port") {
        return;
    }
    let any = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    let a = SvEndpoint::bind_with_ipv6(any, ident(), EndpointOptions::default()).unwrap();
    assert_eq!(a.ipv6_state(), Ipv6State::Active);
    assert_eq!(a.ipv6_port(), Some(a.local_addr().unwrap().port()));
}

/// Ailesine göre soket seçimi: birleşik testlerde kullanılan paylaşılan uç `Arc` ile de çalışır
/// (oturum sürücüsü böyle kullanır) ve eşzamanlı iki yönlü arama iki ailede de tamamlanır.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_cross_family_dials_both_complete() {
    let net = SimNet::new();
    let (a, b) = (Arc::new(dual(&net, 1)), Arc::new(dual(&net, 2)));
    pin(&a, &b);
    a.set_listening(true);
    b.set_listening(true);
    let (r1, r2, i1, i2) = tokio::join!(
        a.dial_pinned(v4(2), b.public_key()),
        b.dial_pinned(v6(1), a.public_key()),
        tokio::time::timeout(T5, b.accept()),
        tokio::time::timeout(T5, a.accept()),
    );
    assert!(r1.unwrap().raw_connection().remote_address().is_ipv4());
    assert!(r2.unwrap().raw_connection().remote_address().is_ipv6());
    let (at_b, at_a) = (i1.unwrap().unwrap(), i2.unwrap().unwrap());
    assert!(at_b.transport.raw_connection().remote_address().is_ipv4());
    assert!(at_a.transport.raw_connection().remote_address().is_ipv6());
}
