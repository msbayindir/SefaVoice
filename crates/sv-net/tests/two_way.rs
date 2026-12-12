//! İki yönlü davet (yanıt kodu), host'un katılımcıyı araması, eşzamanlı (çapraz) bacaklar ve
//! aynı soketten STUN (yerel sahte sunucu) — T010. Yalnızca loopback; gerçek STUN sunucusuna
//! istek yoktur.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use sv_core::net::control::{Candidate, CandidateList};
// Yalnız `debug_assertions` ile derlenen STUN testi kullanır (sürüm derlemesi uyarısız).
#[cfg(debug_assertions)]
use sv_core::net::transport::Transport;
use sv_net::discovery::stun::{
    MAX_STUN_MESSAGE_LEN, StunConfig, encode_binding_success, looks_like_stun, transaction_id,
};
use sv_net::error::NetError;
use sv_net::invite::{HostInvite, InviteCode, ResponseCode};
use sv_net::transport::{ConnMode, SvEndpoint};

const T5: Duration = Duration::from_secs(5);
const TTL: Duration = Duration::from_secs(300);

fn cands(addr: SocketAddr) -> CandidateList {
    let mut l = CandidateList::new();
    l.push(Candidate::new(addr).unwrap()).unwrap();
    l
}

struct TwoWay {
    host: SvEndpoint,
    joiner: SvEndpoint,
    host_addr: SocketAddr,
    joiner_addr: SocketAddr,
    code: Arc<InviteCode>,
    invite: Arc<HostInvite>,
}

/// Host davet açar; katılımcı daveti metinden çözer, katılımcı rolüne girer ve yanıt kodu
/// üretir; host yanıtı metinden çözüp kabul eder.
fn two_way() -> TwoWay {
    let host = endpoint_at(lo_ip(1), ident());
    let joiner = endpoint_at(lo_ip(2), ident());
    let host_addr = host.local_addr().unwrap();
    let joiner_addr = joiner.local_addr().unwrap();
    let (invite, code) = host.host_invite(cands(host_addr), TTL).unwrap();
    let code = Arc::new(InviteCode::decode(code.encode().expose()).unwrap());
    joiner.set_joining(Some(code.clone()));
    joiner.set_listening(true);
    let text = ResponseCode::create(&code, joiner.public_key(), &cands(joiner_addr)).unwrap();
    let resp = ResponseCode::decode(text.expose()).unwrap();
    let (pk, list) = host.accept_response(&resp).unwrap();
    assert_eq!(pk.as_bytes(), joiner.public_key().as_bytes());
    assert_eq!(list.as_slice(), cands(joiner_addr).as_slice());
    TwoWay {
        host,
        joiner,
        host_addr,
        joiner_addr,
        code,
        invite,
    }
}

#[tokio::test]
async fn host_dials_joiner_with_response_code() {
    let w = two_way();
    let (dialed, acc) = tokio::join!(
        w.host.dial_joiner(w.joiner_addr, w.joiner.public_key()),
        tokio::time::timeout(T5, w.joiner.accept())
    );
    let th = dialed.unwrap();
    let tj = acc.unwrap().unwrap().transport;
    // Host tarafı istemci ama davetin sahibi; katılımcı sunucu ama davet kipinde.
    assert!(th.initiated_locally() && th.is_invite_host());
    assert!(!tj.initiated_locally() && !tj.is_invite_host());
    match (th.mode(), tj.mode()) {
        (
            ConnMode::Invited {
                session_id: a,
                first_use: true,
            },
            ConnMode::Invited { session_id: b, .. },
        ) => {
            assert_eq!(a.as_bytes(), w.code.session_id().as_bytes());
            assert_eq!(b.as_bytes(), w.code.session_id().as_bytes());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(th.leg_id().unwrap(), tj.leg_id().unwrap());
    assert_eq!(th.sas(), tj.sas());
    assert!(th.sas().is_some());
    assert_eq!(
        w.invite.bound_key().map(|k| *k.as_bytes()),
        Some(*w.joiner.public_key().as_bytes())
    );
    assert_eq!(w.host.raw_datagrams_sent(), 0);
    assert_eq!(w.joiner.raw_datagrams_sent(), 0);
    let _ = w.host_addr;
}

/// İki taraf aynı anda arar (gerçek delik açma senaryosu): iki bacak da kurulur, ikinci Auth
/// aynı anahtardan kabul edilir; iki taraf da aynı tutulacak bacağı seçer (Ek B: en küçük
/// `leg_id`).
#[tokio::test]
async fn simultaneous_dial_produces_two_legs_and_agrees() {
    for _round in 0..5 {
        let w = two_way();
        let (h_out, j_out, h_in, j_in) = tokio::join!(
            w.host.dial_joiner(w.joiner_addr, w.joiner.public_key()),
            w.joiner.dial_invite(w.host_addr, &w.code),
            tokio::time::timeout(T5, w.host.accept()),
            tokio::time::timeout(T5, w.joiner.accept()),
        );
        let h_out = h_out.unwrap();
        let j_out = j_out.unwrap();
        let h_in = h_in.unwrap().unwrap().transport;
        let j_in = j_in.unwrap().unwrap().transport;
        // Bacak 1: host → katılımcı; bacak 2: katılımcı → host.
        assert_eq!(h_out.leg_id().unwrap(), j_in.leg_id().unwrap());
        assert_eq!(j_out.leg_id().unwrap(), h_in.leg_id().unwrap());
        assert_ne!(h_out.leg_id().unwrap(), j_out.leg_id().unwrap());
        // Biri ilk kullanım, diğeri aynı anahtarın ikinci bacağı.
        let firsts = [h_out.mode(), h_in.mode()]
            .iter()
            .filter(|m| {
                matches!(
                    m,
                    ConnMode::Invited {
                        first_use: true,
                        ..
                    }
                )
            })
            .count();
        assert!(firsts >= 1, "{:?} {:?}", h_out.mode(), h_in.mode());
        let host_legs = [
            sv_net::punch::LegInfo {
                id: h_out.leg_id().unwrap(),
                initiated_locally: true,
            },
            sv_net::punch::LegInfo {
                id: h_in.leg_id().unwrap(),
                initiated_locally: false,
            },
        ];
        let joiner_legs = [
            sv_net::punch::LegInfo {
                id: j_in.leg_id().unwrap(),
                initiated_locally: false,
            },
            sv_net::punch::LegInfo {
                id: j_out.leg_id().unwrap(),
                initiated_locally: true,
            },
        ];
        let hk = host_legs[sv_net::punch::select_leg_invite(&host_legs).unwrap()].id;
        let jk = joiner_legs[sv_net::punch::select_leg_invite(&joiner_legs).unwrap()].id;
        assert_eq!(hk, jk);
    }
}

/// Katılımcı rolündeki sunucu yalnız davetteki host anahtarını kabul eder.
#[tokio::test]
async fn joiner_server_rejects_other_keys() {
    let w = two_way();
    let stranger = endpoint_at(lo_ip(3), ident());
    stranger.set_pinned_peer(Some(w.joiner.public_key()));
    let r = stranger
        .dial_pinned(w.joiner_addr, w.joiner.public_key())
        .await;
    assert!(r.is_err(), "{r:?}");
    // Katılımcı rolü kapatılınca host da kabul edilmez.
    w.joiner.set_joining(None);
    let r = w
        .host
        .dial_joiner(w.joiner_addr, w.joiner.public_key())
        .await;
    assert!(r.is_err(), "{r:?}");
}

/// Yanıt kabul edilmeden host katılımcıyı aramaz (ağa çıkılmaz); yanıt kabul edildikten sonra
/// host'un sunucusu başka katılımcı anahtarını reddeder.
#[tokio::test]
async fn response_gates_dial_and_server() {
    let host = endpoint_at(lo_ip(4), ident());
    let host_addr = host.local_addr().unwrap();
    let (_inv, code) = host.host_invite(cands(host_addr), TTL).unwrap();
    let joiner = endpoint_at(lo_ip(5), ident());
    let r = host
        .dial_joiner(joiner.local_addr().unwrap(), joiner.public_key())
        .await;
    assert_eq!(r.err(), Some(NetError::InvalidResponse));
    assert_eq!(host.open_connections(), 0);

    let text = ResponseCode::create(
        &code,
        joiner.public_key(),
        &cands(joiner.local_addr().unwrap()),
    )
    .unwrap();
    host.accept_response(&ResponseCode::decode(text.expose()).unwrap())
        .unwrap();
    // Davet kodunu bilen ama yanıtta adı geçmeyen üçüncü anahtar: TLS'te reddedilir.
    let intruder = endpoint_at(lo_ip(6), ident());
    let r = intruder.dial_invite(host_addr, &code).await;
    assert!(r.is_err(), "{r:?}");
    // Yanıttaki katılımcı davet koduyla yine bağlanabilir (tek yönlü yol da açık).
    let (j, acc) = tokio::join!(joiner.dial_invite(host_addr, &code), async {
        tokio::time::timeout(T5, host.accept()).await
    });
    j.unwrap();
    acc.unwrap().unwrap();
}

/// Etkin davet yokken yanıt kabul edilmez.
#[tokio::test]
async fn response_without_invite_is_rejected() {
    let w = two_way();
    w.host.revoke_invite();
    let text = ResponseCode::create(&w.code, w.joiner.public_key(), &cands(w.joiner_addr)).unwrap();
    let r = w
        .host
        .accept_response(&ResponseCode::decode(text.expose()).unwrap());
    assert_eq!(r.err(), Some(NetError::InviteExpired));
}

// --- STUN (aynı soket, yerel sahte sunucu) ---

/// Sahte sunucu davranışı. Geri döngü eşlemesi döndüren davranışlar yalnız
/// `debug_assertions` ile derlenen testlerde kullanılır (test izni; bkz.
/// `stun_test_endpoint`), bu yüzden aynı koşulla kapılıdır.
#[derive(Clone, Copy)]
enum Fake {
    /// Doğru yanıt (gördüğü kaynak adresi).
    #[cfg(debug_assertions)]
    Honest,
    /// Başka porttan yanıt (kaynak doğrulaması).
    #[cfg(debug_assertions)]
    WrongSource,
    /// Yanlış işlem kimliği.
    #[cfg(debug_assertions)]
    WrongTxid,
    /// Hiç yanıt vermez.
    #[cfg(debug_assertions)]
    Silent,
    /// İlk isteği yutar, ikincisine yanıt verir (yeniden gönderim).
    #[cfg(debug_assertions)]
    DropFirst,
    /// Gördüğü kaynak yerine bu adresi "dış adres" diye döndürür.
    Mapped(SocketAddr),
}

/// İsteği değiştirir; `true`: yanıt verme.
#[cfg(debug_assertions)]
fn tweak(kind: Fake, seen: usize, txid: &mut [u8; 12]) -> bool {
    match kind {
        Fake::Silent => true,
        Fake::DropFirst => seen == 1,
        Fake::WrongTxid => {
            txid[0] ^= 0xFF;
            false
        }
        _ => false,
    }
}

#[cfg(not(debug_assertions))]
fn tweak(_: Fake, _: usize, _: &mut [u8; 12]) -> bool {
    false
}

#[cfg(debug_assertions)]
fn wrong_source(kind: Fake) -> bool {
    matches!(kind, Fake::WrongSource)
}

#[cfg(not(debug_assertions))]
fn wrong_source(_: Fake) -> bool {
    false
}

/// Yerel sahte STUN sunucusu; aldığı istek sayısını döndüren görev.
async fn fake_stun(kind: Fake) -> (SocketAddr, tokio::task::JoinHandle<usize>) {
    let sock = tokio::net::UdpSocket::bind(lo_ip(9)).await.unwrap();
    let other = tokio::net::UdpSocket::bind(lo_ip(9)).await.unwrap();
    let addr = sock.local_addr().unwrap();
    let h = tokio::spawn(async move {
        let mut buf = [0u8; 1500];
        let mut seen = 0usize;
        while let Ok(Ok((n, from))) =
            tokio::time::timeout(Duration::from_secs(6), sock.recv_from(&mut buf)).await
        {
            let req = &buf[..n];
            if !looks_like_stun(req) {
                continue;
            }
            seen += 1;
            let mut txid = transaction_id(req).unwrap();
            let mut out = [0u8; MAX_STUN_MESSAGE_LEN];
            if tweak(kind, seen, &mut txid) {
                continue;
            }
            let mapped = match kind {
                Fake::Mapped(a) => a,
                #[allow(unreachable_patterns)]
                _ => from,
            };
            let len = encode_binding_success(&txid, mapped, &[], &mut out).unwrap();
            let s = if wrong_source(kind) { &other } else { &sock };
            s.send_to(&out[..len], from).await.unwrap();
        }
        seen
    });
    (addr, h)
}

#[tokio::test]
async fn stun_disabled_makes_no_request() {
    let ep = endpoint(ident());
    let r = ep.discover_external(&StunConfig::disabled()).await;
    assert_eq!(r.err(), Some(NetError::StunDisabled));
    assert_eq!(ep.raw_datagrams_sent(), 0);
    assert!(!StunConfig::default().is_enabled());
}

/// Yerel sahte sunucu geri döngü eşlemesi döndürür: yalnız bu test ikilisinde, yalnız
/// `debug_assertions` ile derlenen dar izinle kabul edilir (ürün yolu geri döngüyü reddeder).
#[cfg(debug_assertions)]
fn stun_test_endpoint(last: u8) -> SvEndpoint {
    let ep = endpoint_at(lo_ip(last), ident());
    ep.allow_loopback_stun_for_tests();
    ep
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn stun_query_returns_mapping_of_the_quic_socket() {
    let ep = stun_test_endpoint(7);
    let (server, h) = fake_stun(Fake::Honest).await;
    let mapped = ep.stun_query(server).await.unwrap();
    assert_eq!(mapped, ep.local_addr().unwrap(), "same socket as QUIC");
    assert_eq!(ep.raw_datagrams_sent(), 1);
    // Açık ayarla (IP sabiti: DNS yok) aynı sonuç.
    let cfg = StunConfig::enabled(&server.to_string()).unwrap();
    assert_eq!(ep.discover_external(&cfg).await.unwrap(), mapped);
    h.abort();
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn stun_retransmits_after_loss() {
    let ep = stun_test_endpoint(7);
    let (server, h) = fake_stun(Fake::DropFirst).await;
    let mapped = ep.stun_query(server).await.unwrap();
    assert_eq!(mapped, ep.local_addr().unwrap());
    assert_eq!(ep.raw_datagrams_sent(), 2);
    h.abort();
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn stun_rejects_spoofed_or_mismatched_replies() {
    for kind in [Fake::WrongSource, Fake::WrongTxid, Fake::Silent] {
        let ep = stun_test_endpoint(8);
        let (server, h) = fake_stun(kind).await;
        let t0 = std::time::Instant::now();
        let r = ep.stun_query(server).await;
        assert_eq!(r.err(), Some(NetError::StunFailed));
        // 0,5 + 1 + 2 s = 3,5 s üst sınır (+ pay).
        assert!(t0.elapsed() < Duration::from_secs(6), "{:?}", t0.elapsed());
        assert_eq!(ep.raw_datagrams_sent(), 3);
        h.abort();
    }
}

/// QUIC görüşmesi sürerken aynı soketten STUN sorgusu: QUIC bozulmaz, STUN yanıtı QUIC'e
/// verilmez.
#[cfg(debug_assertions)]
#[tokio::test]
async fn stun_during_live_quic_connection() {
    let mut p = pinned_pair().await;
    p.a.allow_loopback_stun_for_tests();
    let (server, h) = fake_stun(Fake::Honest).await;
    let mapped = p.a.stun_query(server).await.unwrap();
    assert_eq!(mapped, p.a.local_addr().unwrap());
    // Bağlantı hâlâ çalışıyor: kontrol iletisi gidip geliyor.
    p.ta.send_control(&sv_core::net::control::ControlMessage::BitrateHint {
        max_bitrate_bps: 24_000,
    })
    .unwrap();
    let ok = wait_until(T5, || {
        matches!(
            p.tb.poll_event(),
            Some(sv_core::net::transport::TransportEvent::Control(
                sv_core::net::control::ControlMessage::BitrateHint {
                    max_bitrate_bps: 24_000
                }
            ))
        )
    })
    .await;
    assert!(ok);
    h.abort();
}

/// T010 inceleme DÜŞÜK-3: STUN sunucusu geri döngü, özel (10/8, 172.16/12, 192.168/16),
/// bağlantı-yerel ya da ULA adresi döndürürse sonuç reddedilir — ürün yolunda (test izni
/// yok) ve test izniyle de (izin yalnız geri döngüyü kapsar). Genel ve 100.64/10 kabul.
#[tokio::test]
async fn stun_rejects_non_public_mappings() {
    let rejected = [
        "127.0.0.9:4000",
        "10.1.2.3:4000",
        "172.16.5.4:4000",
        "192.168.1.20:4000",
        "169.254.3.3:4000",
        "[fd00::5]:4000",
        "[::1]:4000",
        "203.0.113.7:0",
    ];
    for m in rejected {
        let m: SocketAddr = m.parse().unwrap();
        for allow_loopback in [false, true] {
            let ep = endpoint_at(lo_ip(10), ident());
            #[cfg(debug_assertions)]
            if allow_loopback {
                ep.allow_loopback_stun_for_tests();
            }
            if allow_loopback && m.ip().is_loopback() {
                continue; // Test izni bunu kapsar (yukarıdaki testler).
            }
            let (server, h) = fake_stun(Fake::Mapped(m)).await;
            let r = ep.stun_query(server).await;
            assert_eq!(r.err(), Some(NetError::StunFailed), "{m} kabul edildi");
            // Yanıt geldi (yeniden gönderim yok), yalnız sınıfı reddedildi.
            assert_eq!(ep.raw_datagrams_sent(), 1, "{m}");
            h.abort();
        }
    }
    for m in ["203.0.113.7:4000", "100.64.1.2:4000", "[2001:db8::7]:4000"] {
        let m: SocketAddr = m.parse().unwrap();
        let ep = endpoint_at(lo_ip(10), ident());
        let (server, h) = fake_stun(Fake::Mapped(m)).await;
        assert_eq!(ep.stun_query(server).await.unwrap(), m);
        h.abort();
    }
}

/// DÜŞÜK-2: aynı uçta eşzamanlı iki sorgu: ikinci kayıt birincinin yerini alır, birinci
/// `StunFailed` ile biter, ikinci başarır ve birincinin bitişi ikincinin kaydını silmez.
#[cfg(debug_assertions)]
#[tokio::test]
async fn concurrent_stun_queries_do_not_steal_each_others_registration() {
    let ep = stun_test_endpoint(11);
    let (server, h) = fake_stun(Fake::Honest).await;
    let (slow, h2) = fake_stun(Fake::Silent).await;
    let first = ep.stun_query(slow);
    let second = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        ep.stun_query(server).await
    };
    let (a, b) = tokio::join!(first, second);
    assert_eq!(a.err(), Some(NetError::StunFailed));
    assert_eq!(b.unwrap(), ep.local_addr().unwrap());
    h.abort();
    h2.abort();
}

#[test]
fn stun_mapping_class_rule() {
    use sv_net::transport::stun_mapping_acceptable;
    let ok = |s: &str, l: bool| stun_mapping_acceptable(s.parse().unwrap(), l);
    assert!(ok("198.51.100.1:1", false));
    assert!(ok("100.100.1.1:1", false));
    assert!(!ok("127.0.0.1:1", false));
    assert!(ok("127.0.0.1:1", true));
    assert!(!ok("10.0.0.1:1", true));
    assert!(!ok("192.168.0.1:1", true));
    assert!(!ok("0.0.0.0:1", true));
    assert!(!ok("[fe80::1]:1", true));
}

#[test]
fn stun_config_validation() {
    assert!(StunConfig::enabled("").unwrap().is_enabled());
    assert_eq!(
        StunConfig::enabled("").unwrap().server(),
        Some(sv_net::discovery::stun::DEFAULT_STUN_SERVER)
    );
    assert!(StunConfig::enabled("stun.example.org:3478").is_ok());
    assert!(StunConfig::enabled("[2001:db8::1]:3478").is_ok());
    assert!(StunConfig::enabled("a b").is_err());
    assert!(StunConfig::enabled(&"a".repeat(300)).is_err());
    let dbg = format!("{:?}", StunConfig::enabled("198.51.100.1:3478").unwrap());
    assert!(!dbg.contains("198.51"), "{dbg}");
}
