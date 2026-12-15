//! T016-B hazır bekleme yoklaması (`SvEndpoint::send_probe`).
//!
//! - Yoklama 20 baytlık, geçerli başlıklı STUN Binding isteği biçimindedir (rastgele işlem
//!   kimliği, öznitelik yok) ve QUIC ile aynı soketten çıkar; ham datagram sayacına girer.
//! - Karşıdaki SefaVoice ucu (dinlerken de dinlemezken de) yoklamaya **hiç yanıt vermez**
//!   (yükseltme vektörü değil), bağlantı/el sıkışma durumu oluşturmaz ve hiçbir log satırı
//!   adres taşımaz (quinn dahil, TRACE düzeyi).
//! - NAT benzetimi (sanal saat): eşleme süresi dolunca arayanın Initial'ı aranan tarafın
//!   NAT'ında atılır; aranan taraf 20 sn'de bir yokladıysa içeri girer ve bağlantı kurulur.
//!
//! Yalnız loopback ve süreç içi sanal ağ; dış ağ yok.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use sv_net::discovery::stun::{STUN_MAGIC_COOKIE, looks_like_stun, transaction_id};
use sv_net::identity::Identity;
use sv_net::impair::simnet::{NatKind, SimNet};
use sv_net::limits::HandshakeGate;
use sv_net::transport::{EndpointOptions, PROBE_LEN, SvEndpoint};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<String>>);

struct V<'a>(&'a mut String);

impl Visit for V<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={:?}", field.name(), value);
    }
}

struct Capture {
    sink: Sink,
    next: AtomicU64,
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let mut s = self.sink.0.lock().unwrap();
        let m = span.metadata();
        let _ = write!(s, "\nSPAN {} {} {}", m.level(), m.target(), m.name());
        span.record(&mut V(&mut s));
        Id::from_u64(self.next.fetch_add(1, Ordering::Relaxed) + 1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut s = self.sink.0.lock().unwrap();
        values.record(&mut V(&mut s));
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut s = self.sink.0.lock().unwrap();
        let _ = write!(
            s,
            "\nEVENT {} {}",
            event.metadata().level(),
            event.metadata().target()
        );
        event.record(&mut V(&mut s));
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn recv_some(sock: &UdpSocket, wait: Duration) -> Option<(Vec<u8>, SocketAddr)> {
    sock.set_read_timeout(Some(wait)).unwrap();
    let mut buf = [0u8; 2048];
    match sock.recv_from(&mut buf) {
        Ok((n, from)) => Some((buf[..n].to_vec(), from)),
        Err(_) => None,
    }
}

/// Biçim + sessiz atma + yükseltme yok + log kanaryası (tek test: küresel abone).
#[test]
fn probe_is_a_bare_stun_header_and_peer_drops_it_silently() {
    let sink = Sink::default();
    tracing::subscriber::set_global_default(Capture {
        sink: sink.clone(),
        next: AtomicU64::new(0),
    })
    .unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut addr_canaries: Vec<String> = vec!["127.0.0.1".into(), "127, 0, 0, 1".into()];
    rt.block_on(async {
        let a = endpoint(ident());
        let b = endpoint(ident());
        // B hazır beklemedeki gibi: dinliyor, yalnız A'nın anahtarını kabul ediyor.
        b.set_pinned_peer(Some(a.public_key()));
        b.set_listening(true);
        let b_addr = b.local_addr().unwrap();
        let c = UdpSocket::bind(lo()).unwrap();
        let c_addr = c.local_addr().unwrap();
        for p in [a.local_addr().unwrap().port(), b_addr.port(), c_addr.port()] {
            addr_canaries.push(format!(":{p}"));
            addr_canaries.push(format!("{p}"));
        }

        // 1) Biçim: tam 20 bayt, Binding isteği, uzunluk 0, sihirli çerez; işlem kimliği her
        //    yoklamada farklı; ham datagram sayacı tam sayar.
        assert_eq!(a.raw_datagrams_sent(), 0);
        for _ in 0..2 {
            if let Err(e) = a.probe(c_addr).await {
                panic!("send_probe: {e:?}");
            }
        }
        assert_eq!(a.raw_datagrams_sent(), 2);
        let (p1, from) = recv_some(&c, Duration::from_secs(2)).expect("yoklama gelmeli");
        let (p2, _) = recv_some(&c, Duration::from_secs(2)).expect("yoklama gelmeli");
        assert_eq!(from, a.local_addr().unwrap(), "QUIC ile aynı soketten");
        assert_eq!(p1.len(), PROBE_LEN);
        assert_eq!(PROBE_LEN, 20);
        assert!(looks_like_stun(&p1));
        assert_eq!(
            &p1[..4],
            &[0x00, 0x01, 0x00, 0x00],
            "Binding isteği, öznitelik yok"
        );
        assert_eq!(
            u32::from_be_bytes(p1[4..8].try_into().unwrap()),
            STUN_MAGIC_COOKIE
        );
        assert_ne!(transaction_id(&p1), transaction_id(&p2));

        // 2) Karşı uç (dinlerken) yanıt vermez: C, A'nın yoklamasını B'ye 5 kez yollar; A da
        //    B'yi 3 kez yoklar. B hiçbir şey göndermez, bağlantı/el sıkışma durumu yoktur.
        for _ in 0..5 {
            c.send_to(&p1, b_addr).unwrap();
        }
        for _ in 0..3 {
            a.probe(b_addr).await.unwrap();
        }
        assert!(
            recv_some(&c, Duration::from_millis(700)).is_none(),
            "B yoklamaya yanıt verdi (yükseltme/yansıtma)"
        );
        // 3) Dinleme kapalıyken de aynı.
        b.set_listening(false);
        for _ in 0..5 {
            c.send_to(&p2, b_addr).unwrap();
        }
        assert!(recv_some(&c, Duration::from_millis(500)).is_none());
        assert_eq!(b.open_connections(), 0, "durum oluşmamalı");
        let st = b.accept_stats();
        assert_eq!(st.handshake_failed.load(Ordering::Relaxed), 0);
        assert_eq!(st.auth_failed.load(Ordering::Relaxed), 0);
        assert_eq!(st.delivered.load(Ordering::Relaxed), 0);
        assert_eq!(b.raw_datagrams_sent(), 0, "B ham datagram göndermedi");
        assert_eq!(a.raw_datagrams_sent(), 5);
        // Yoklamadan sonra gerçek bağlantı yine kurulur (yoklama soketi bozmaz).
        b.set_listening(true);
        let (t, acc) = tokio::join!(a.dial_pinned(b_addr, b.public_key()), b.accept());
        assert!(t.is_ok() && acc.is_ok(), "yoklamadan sonra arama kurulmalı");
        drop((t, acc));
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    drop(rt);
    let logs = sink.0.lock().unwrap().clone();
    eprintln!(
        "KANARYA: {} olay, {} B log",
        logs.matches("\nEVENT ").count(),
        logs.len()
    );
    // Adres taşıyan satır: sv_* hedeflerinde hiç; üçüncü taraf hedeflerde yalnız TRACE
    // (uygulama üçüncü taraf hedefleri en çok DEBUG'a sınırlar; `redaction.rs` ile aynı ölçüt).
    let mut leaks = Vec::new();
    let mut third_party_trace = 0usize;
    for c in &addr_canaries {
        for l in logs.lines().filter(|l| l.contains(c.as_str())) {
            let mut it = l.split_whitespace();
            let (_kind, level, target) = (it.next(), it.next(), it.next().unwrap_or(""));
            if target.starts_with("sv_") || level != Some("TRACE") {
                leaks.push(l.chars().take(160).collect::<String>());
            } else {
                third_party_trace += 1;
            }
        }
    }
    eprintln!("KANARYA: üçüncü taraf TRACE satırında adres/port: {third_party_trace}");
    assert!(leaks.is_empty(), "sızıntı:\n{}", leaks.join("\n"));
}

fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

fn sim_ep(net: &SimNet, at: SocketAddr, id: Identity) -> SvEndpoint {
    SvEndpoint::with_abstract_socket(
        net.bind(at),
        id,
        EndpointOptions::default(),
        HandshakeGate::new(Instant::now()),
    )
    .unwrap()
}

/// Sanal ağda: aranan B port kısıtlı NAT arkasında, arayan A genel adreste. Önce bir görüşme
/// (B, A'yı arar: NAT'ta A için izin açılır), sonra 60 sanal saniye. `probes`: B bu sürede
/// 20 sn'de bir A'yı yoklar. Dönüş: A'nın B'nin dış adresini araması başarılı mı.
async fn call_after_idle(probes: bool) -> bool {
    let net = SimNet::new();
    net.set_mapping_timeout(Some(Duration::from_secs(30)));
    let b_in = SocketAddr::new(ip(10, 0, 0, 2), 47820);
    net.add_nat(ip(198, 51, 100, 1), NatKind::PortRestricted, &[b_in.ip()]);
    let a_at = SocketAddr::new(ip(203, 0, 113, 5), 47820);
    let a = sim_ep(&net, a_at, Identity::generate().unwrap());
    let b = sim_ep(&net, b_in, Identity::generate().unwrap());
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
    a.set_listening(true);
    b.set_listening(true);
    // Önceki görüşme: B arar; A, B'nin dış adresini bağlantıdan öğrenir.
    let (t, acc) = tokio::join!(b.dial_pinned(a_at, a.public_key()), a.accept());
    let t = t.unwrap();
    let acc = acc.unwrap();
    let b_public = acc.transport.raw_connection().remote_address();
    assert_eq!(b_public.ip(), ip(198, 51, 100, 1));
    drop(t);
    drop(acc);
    tokio::time::sleep(Duration::from_millis(200)).await;
    for _ in 0..3 {
        net.advance(Duration::from_secs(20));
        if probes {
            b.probe(a_at).await.unwrap();
        }
    }
    let sent = b.raw_datagrams_sent();
    assert_eq!(sent, if probes { 3 } else { 0 });
    let (_, dropped_before) = net.counts();
    let (r, _acc) = tokio::join!(a.dial_pinned(b_public, b.public_key()), async {
        tokio::time::timeout(Duration::from_secs(8), b.accept()).await
    });
    let (_, dropped_after) = net.counts();
    if !probes {
        assert!(dropped_after > dropped_before, "Initial NAT'ta atılmalıydı");
    }
    r.is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_probes_expired_nat_mapping_drops_the_callers_initial() {
    assert!(!call_after_idle(false).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probes_every_20s_keep_the_nat_open_for_the_callers_initial() {
    assert!(call_after_idle(true).await);
}

/// Benzetim düzeneğinin kendisi: süre yokken (T010 varsayılanı) eşleme eskimez.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_mapping_timeout_nothing_expires() {
    let net = SimNet::new();
    let inside = SocketAddr::new(ip(10, 0, 0, 2), 5000);
    net.add_nat(ip(198, 51, 100, 1), NatKind::PortRestricted, &[inside.ip()]);
    let b = net.bind(inside);
    let a = net.bind(SocketAddr::new(ip(203, 0, 113, 5), 6000));
    b.send_to(b"x", SocketAddr::new(ip(203, 0, 113, 5), 6000));
    let (_, from) = a.recv_from().await;
    net.advance(Duration::from_secs(3600));
    a.send_to(b"y", from);
    let (d, _) = tokio::time::timeout(Duration::from_secs(1), b.recv_from())
        .await
        .unwrap();
    assert_eq!(d, b"y");
    // Süre açılınca aynı izin eskir.
    net.set_mapping_timeout(Some(Duration::from_secs(30)));
    net.advance(Duration::from_secs(31));
    let (_, dropped0) = net.counts();
    a.send_to(b"z", from);
    let (_, dropped1) = net.counts();
    assert_eq!(dropped1, dropped0 + 1);
}
