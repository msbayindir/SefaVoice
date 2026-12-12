//! Davet kipi: Auth, tek kullanım, yarış, süre/iptal/yeniden başlatma, tekrar oynatma,
//! Auth öncesi datagram, Auth yuvaları, SAS, katılımcı tarafı hata ayrımı (TEST_PLAN §7).
//! Yalnızca loopback. Kapı kaynak öneki başına 1 bekleyen el sıkışma / 1 Auth adayı
//! tuttuğundan eşzamanlı katılımcılar farklı 127.0.0.x adreslerinden bağlanır.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use sv_core::net::CloseCode;
use sv_core::net::control::{
    AuthResultCode, Candidate, CandidateList, ControlMessage, MAX_BODY_LEN,
};
use sv_core::net::transport::{Transport, TransportEvent};
use sv_core::redact::{AuthTag, PublicKey};
use sv_net::auth::{compute_tag, pair_key};
use sv_net::error::NetError;
use sv_net::identity::Identity;
use sv_net::invite::{HostInvite, InviteCode};
use sv_net::limits::{EVICT_MIN_AGE, INVITE_AUTH_DEADLINE};
use sv_net::tls;
use sv_net::transport::{ConnMode, SvEndpoint, read_msg, write_msg};

const T5: Duration = Duration::from_secs(5);
const TTL: Duration = Duration::from_secs(300);

fn cands(addr: SocketAddr) -> CandidateList {
    let mut l = CandidateList::new();
    l.push(Candidate::new(addr).unwrap()).unwrap();
    l
}

fn host() -> (SvEndpoint, InviteCode, SocketAddr) {
    let (h, code, addr, _inv) = host_with_invite();
    (h, code, addr)
}

fn host_with_invite() -> (SvEndpoint, InviteCode, SocketAddr, Arc<HostInvite>) {
    let h = endpoint(ident());
    let addr = h.local_addr().unwrap();
    let (inv, code) = h.host_invite(cands(addr), TTL).unwrap();
    // Paylaşılan metin üzerinden geçir (gerçek akış).
    let text = code.encode();
    let decoded = InviteCode::decode(text.expose()).unwrap();
    (h, decoded, addr, inv)
}

/// Ham katılımcı: TLS (host anahtarı sabit), Hello, Auth (etiket verilmezse doğru etiket),
/// Hello ve AuthResult okur.
async fn raw_join_from(
    from: SocketAddr,
    addr: SocketAddr,
    code: &InviteCode,
    joiner: &Identity,
    tag: Option<AuthTag>,
) -> Result<(quinn::Endpoint, quinn::Connection, AuthResultCode), &'static str> {
    let ep = raw_client(from);
    let crypto = tls::client_crypto(joiner, code.host_public_key()).unwrap();
    let conn = raw_connect(&ep, crypto, addr).await.ok_or("tls")?;
    let (mut send, mut recv) = conn.open_bi().await.map_err(|_| "open_bi")?;
    write_msg(&mut send, &hello()).await.map_err(|_| "hello")?;
    let tag = match tag {
        Some(t) => t,
        None => {
            let k = pair_key(&conn, code.session_id()).unwrap();
            compute_tag(
                code.secret(),
                &code.host_public_key(),
                &joiner.public_key(),
                code.session_id(),
                &k,
            )
        }
    };
    write_msg(&mut send, &ControlMessage::Auth { tag })
        .await
        .map_err(|_| "auth")?;
    let mut buf = [0u8; MAX_BODY_LEN];
    match tokio::time::timeout(T5, read_msg(&mut recv, &mut buf)).await {
        Ok(Ok(ControlMessage::Hello { .. })) => {}
        _ => return Err("no hello"),
    }
    match tokio::time::timeout(T5, read_msg(&mut recv, &mut buf)).await {
        Ok(Ok(ControlMessage::AuthResult { code })) => Ok((ep, conn, code)),
        _ => Err("no auth result"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invite_success_sas_matches_and_is_per_connection() {
    let (h, code, addr) = host();
    let j = endpoint(ident());
    let (tj, acc) = tokio::join!(j.dial_invite(addr, &code), async {
        tokio::time::timeout(T5, h.accept()).await
    });
    let tj = tj.unwrap();
    let th = acc.unwrap().unwrap().transport;
    assert_eq!(
        th.mode(),
        ConnMode::Invited {
            session_id: *code.session_id(),
            first_use: true
        }
    );
    assert!(same(&th.peer_public_key().unwrap(), &j.public_key()));
    assert!(same(&tj.peer_public_key().unwrap(), &h.public_key()));
    let (sj, sh) = (tj.sas().unwrap(), th.sas().unwrap());
    assert_eq!(sj, sh, "iki taraf aynı SAS'ı görmeli");
    assert!(sj.expose().iter().all(|i| *i < 2048));

    // Aynı anahtarın ikinci bacağı (yeniden bağlanma penceresi): kabul, first_use=false,
    // farklı exporter → farklı SAS (bir aracı iki ayrı TLS oturumu kurarsa SAS'lar ayrışır).
    let (tj2, acc2) = tokio::join!(j.dial_invite(addr, &code), async {
        tokio::time::timeout(T5, h.accept()).await
    });
    let tj2 = tj2.unwrap();
    let th2 = acc2.unwrap().unwrap().transport;
    assert!(matches!(
        th2.mode(),
        ConnMode::Invited {
            first_use: false,
            ..
        }
    ));
    assert_eq!(tj2.sas().unwrap(), th2.sas().unwrap());
    assert_ne!(tj2.sas().unwrap(), sj);
    assert_ne!(tj2.leg_id().unwrap(), tj.leg_id().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn used_invite_rejects_second_key() {
    let (h, code, addr) = host();
    let j = endpoint(ident());
    let _t = j.dial_invite(addr, &code).await.unwrap();
    let _a = tokio::time::timeout(T5, h.accept()).await.unwrap().unwrap();
    let k = endpoint(ident());
    let r = k.dial_invite(addr, &code).await;
    assert!(
        matches!(
            r,
            Err(NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed))
        ),
        "{r:?}"
    );
    assert!(
        wait_until(T5, || h.accept_stats().auth_failed.load(Ordering::Relaxed)
            >= 1)
        .await
    );
    assert_eq!(h.accept_stats().delivered.load(Ordering::Relaxed), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_joiners_exactly_one_wins() {
    for round in 0..10 {
        let (h, code, addr) = host();
        let j1 = endpoint_at(lo_ip(2), ident());
        let j2 = endpoint_at(lo_ip(3), ident());
        let (r1, r2) = tokio::join!(j1.dial_invite(addr, &code), j2.dial_invite(addr, &code));
        let ok = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        assert_eq!(ok, 1, "tur {round}: {r1:?} / {r2:?}");
        let loser = if r1.is_ok() { r2 } else { r1 };
        assert!(
            matches!(
                loser,
                Err(NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed))
            ),
            "tur {round}: {loser:?}"
        );
        let _a = tokio::time::timeout(T5, h.accept()).await.unwrap().unwrap();
        assert_eq!(h.accept_stats().delivered.load(Ordering::Relaxed), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expired_revoked_and_restarted_host_reject() {
    // Süresi dolmuş (host saatine göre): TLS'te bilinmeyen anahtar reddedilir.
    let h = endpoint(ident());
    let addr = h.local_addr().unwrap();
    let (_i, code) = h.host_invite(cands(addr), Duration::from_secs(1)).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let r = endpoint(ident()).dial_invite(addr, &code).await;
    assert!(matches!(r, Err(NetError::RejectedByPeer)), "{r:?}");

    // İptal: TLS düzeyinde ret; süre dolmasından ayırt edilemez (D3, belgelenmiş).
    let (h, code, addr) = host();
    h.revoke_invite();
    let r = endpoint(ident()).dial_invite(addr, &code).await;
    assert!(matches!(r, Err(NetError::RejectedByPeer)), "{r:?}");

    // Host yeniden başladı (aynı kimlik, bellekte davet yok).
    let seed = Identity::from_seed(sv_core::redact::SecretBytes::new([7; 32])).unwrap();
    let h1 = endpoint(seed);
    let addr1 = h1.local_addr().unwrap();
    let (_i, code1) = h1.host_invite(cands(addr1), TTL).unwrap();
    drop(h1);
    // quinn sürücü görevi soketi kısa süre daha tutabilir: aynı porta yeniden bağlanmayı dene.
    let mut h2 = None;
    for _ in 0..200 {
        let id = Identity::from_seed(sv_core::redact::SecretBytes::new([7; 32])).unwrap();
        match SvEndpoint::bind(addr1, id, sv_net::transport::EndpointOptions::default()) {
            Ok(e) => {
                h2 = Some(e);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    let h2 = h2.expect("aynı porta yeniden bağlanılamadı");
    h2.set_listening(true);
    let r = endpoint(ident()).dial_invite(addr1, &code1).await;
    assert!(matches!(r, Err(NetError::RejectedByPeer)), "{r:?}");
    assert_eq!(h2.accept_stats().delivered.load(Ordering::Relaxed), 0);
}

/// D3: katılımcı tarafı ret nedenleri ayrışır: adreste başka anahtar, yanıt yok, host meşgul,
/// Auth süresi, davet kullanılmış (host değerlendirdi), yerel süre dolmuş.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn joiner_errors_are_distinguished() {
    let (h, code, addr) = host();

    // Adreste başka anahtarlı (dinleyen) uç nokta → PeerKeyMismatch.
    let other = endpoint(ident());
    other.set_listening(true);
    let r = endpoint(ident())
        .dial_invite(other.local_addr().unwrap(), &code)
        .await;
    assert!(matches!(r, Err(NetError::PeerKeyMismatch)), "{r:?}");

    // Yanıt vermeyen adres (bağlı ama okunmayan UDP soketi) → Timeout.
    let silent = std::net::UdpSocket::bind(lo()).unwrap();
    let t0 = Instant::now();
    let r = endpoint(ident())
        .dial_invite(silent.local_addr().unwrap(), &code)
        .await;
    assert!(matches!(r, Err(NetError::Timeout)), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(7));
    drop(silent);

    // Host meşgul: aynı önekten Auth bekleyen aday varken ikinci aday → AuthRejected(Busy).
    let holder = ident();
    let ep_hold = raw_client(lo_ip(4));
    let c_hold = raw_connect(
        &ep_hold,
        tls::client_crypto(&holder, code.host_public_key()).unwrap(),
        addr,
    )
    .await
    .unwrap();
    let (mut s_hold, _r_hold) = c_hold.open_bi().await.unwrap();
    write_msg(&mut s_hold, &hello()).await.unwrap();
    assert!(wait_until(T5, || h.gate_stats().max_awaiting_auth >= 1).await);
    let r = endpoint_at(lo_ip(4), ident())
        .dial_invite(addr, &code)
        .await;
    assert!(
        matches!(r, Err(NetError::AuthRejected(AuthResultCode::Busy))),
        "{r:?}"
    );
    // Auth göndermeyen aday → host AuthTimeout ile kapatır (ham istemci kodu görür).
    assert_eq!(
        app_close_code(&c_hold, Duration::from_secs(8)).await,
        Some(u64::from(CloseCode::AuthTimeout.code()))
    );

    // Davet kullanıldı → host değerlendirir → InviteAlreadyUsed (TLS reddinden ayrı).
    let j = endpoint_at(lo_ip(5), ident());
    let _tj = j.dial_invite(addr, &code).await.unwrap();
    let _a = tokio::time::timeout(T5, h.accept()).await.unwrap().unwrap();
    let r = endpoint_at(lo_ip(6), ident())
        .dial_invite(addr, &code)
        .await;
    assert!(
        matches!(
            r,
            Err(NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed))
        ),
        "{r:?}"
    );
    // Yerel saatle süresi dolmuş davet ağa çıkmadan `InviteExpired` döner: birim testi
    // `src/invite.rs` (`check_expiry`).
}

/// O4: hatalı etiket daveti yakmaz. Bir yabancının 20 hatalı denemesinden (her biri ayrı
/// bağlantı; bağlantı başına tek Auth, hatalı etiket bağlantıyı kapatır ve sayılır) sonra
/// meşru katılımcı yine girer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_bad_attempts_do_not_lock_out_legit_joiner() {
    let (h, code, addr, inv) = host_with_invite();
    let stranger = ident();
    let mut done = 0u32;
    let t0 = Instant::now();
    while done < 20 {
        assert!(t0.elapsed() < Duration::from_secs(30), "denemeler bitmedi");
        let tag = AuthTag::from_bytes([u8::try_from(done).unwrap(); 32]);
        match raw_join_from(lo_ip(2), addr, &code, &stranger, Some(tag)).await {
            Ok((_ep, conn, res)) => {
                assert_eq!(res, AuthResultCode::AuthFailed, "deneme {done}");
                // Bağlantı başına tek deneme: aynı bağlantıda ikinci Auth yok, host kapatır.
                conn.close(0u32.into(), b"");
                done += 1;
            }
            // Önceki bağlantının yuvası henüz bırakılmadıysa (önek başına 1) ya da kova
            // boşsa: kısa bekle, yeniden dene.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(inv.failures(), 20);
    assert!(h.accept_stats().auth_failed.load(Ordering::Relaxed) >= 20);
    assert_eq!(h.accept_stats().delivered.load(Ordering::Relaxed), 0);
    // Davet hâlâ açık: meşru katılımcı girer.
    let j = endpoint_at(lo_ip(3), ident());
    let (tj, acc) = tokio::join!(j.dial_invite(addr, &code), async {
        tokio::time::timeout(T5, h.accept()).await
    });
    assert!(tj.is_ok(), "{tj:?}");
    let th = acc.unwrap().unwrap().transport;
    assert!(matches!(
        th.mode(),
        ConnMode::Invited {
            first_use: true,
            ..
        }
    ));
    assert_eq!(inv.failures(), 20);
}

/// Bir bağlantıdan alınan etiket başka bağlantıda geçmez (TLS exporter bağlaması).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_tag_replay_on_other_connection_fails() {
    let (h, code, addr) = host();
    let joiner = ident();
    // Bağlantı 1: doğru etiketi hesapla ama gönderme. Her bağlantı ayrı kaynak adresten
    // (önek başına tek Auth adayı; kapanış host'a ulaşmadan sonraki bağlantı `Busy` almasın).
    let ep1 = raw_client(lo_ip(2));
    let c1 = raw_connect(
        &ep1,
        tls::client_crypto(&joiner, code.host_public_key()).unwrap(),
        addr,
    )
    .await
    .unwrap();
    let k1 = pair_key(&c1, code.session_id()).unwrap();
    let tag1 = compute_tag(
        code.secret(),
        &code.host_public_key(),
        &joiner.public_key(),
        code.session_id(),
        &k1,
    );
    // Bağlantı 1'i kapat (Auth yuvası bırakılsın; aynı anda en çok 2 aday).
    c1.close(0u32.into(), b"");
    // Bağlantı 2: aynı anahtar, aynı davet, bağlantı 1'in etiketi → ret.
    let (_ep2, c2, res) = raw_join_from(lo_ip(3), addr, &code, &joiner, Some(tag1))
        .await
        .unwrap();
    assert_eq!(res, AuthResultCode::AuthFailed);
    c2.close(0u32.into(), b"");
    // Bağlantı 3: kendi exporter'ıyla doğru etiket → kabul (hatalı deneme daveti yakmaz).
    let (_ep3, _c3, res) = raw_join_from(lo_ip(4), addr, &code, &joiner, None)
        .await
        .unwrap();
    assert_eq!(res, AuthResultCode::Accepted);
    let _a = tokio::time::timeout(T5, h.accept()).await.unwrap().unwrap();
}

/// Auth öncesi gelen ses datagramları atılır; Auth + medya kapısı sonrası teslim edilir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn datagrams_before_auth_are_dropped() {
    let (h, code, addr) = host();
    let joiner = ident();
    let ep = raw_client(lo());
    let conn = raw_connect(
        &ep,
        tls::client_crypto(&joiner, code.host_public_key()).unwrap(),
        addr,
    )
    .await
    .unwrap();
    for i in 0..5u16 {
        conn.send_datagram(audio(i, u32::from(i) * 960, 3, 30).into())
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_msg(&mut send, &hello()).await.unwrap();
    let k = pair_key(&conn, code.session_id()).unwrap();
    let tag = compute_tag(
        code.secret(),
        &code.host_public_key(),
        &joiner.public_key(),
        code.session_id(),
        &k,
    );
    write_msg(&mut send, &ControlMessage::Auth { tag })
        .await
        .unwrap();
    let mut buf = [0u8; MAX_BODY_LEN];
    assert!(matches!(
        read_msg(&mut recv, &mut buf).await,
        Ok(ControlMessage::Hello { .. })
    ));
    assert!(matches!(
        read_msg(&mut recv, &mut buf).await,
        Ok(ControlMessage::AuthResult {
            code: AuthResultCode::Accepted
        })
    ));
    let mut th = tokio::time::timeout(T5, h.accept())
        .await
        .unwrap()
        .unwrap()
        .transport;
    assert!(
        wait_until(T5, || th.counters().rx_media_off.load(Ordering::Relaxed)
            == 5)
        .await
    );
    assert_eq!(th.counters().rx_delivered.load(Ordering::Relaxed), 0);
    let mut ch = th.take_datagram_channels().unwrap();
    let mut out = [0u8; sv_core::net::datagram::MAX_DATAGRAM_LEN];
    assert_eq!(ch.receiver.try_recv(&mut out), None);
    // Oturum katmanı medyayı açar.
    th.set_media_enabled(true);
    conn.send_datagram(audio(9, 9 * 960, 4, 30).into()).unwrap();
    assert!(wait_until(T5, || ch.receiver.try_recv(&mut out).is_some()).await);
    assert_eq!(th.counters().rx_delivered.load(Ordering::Relaxed), 1);
    drop(send);
}

/// Auth göndermeyen aday [`INVITE_AUTH_DEADLINE`] (2 s) sonra `AuthTimeout` ile kapatılır
/// (dış 5 s değil); aynı anda en çok 2 aday ve önek başına 1 aday Auth bekler
/// (.2, .2 → ikincisi Busy; .3 → yuva; .4 → toplam sınır). .4 geldiğinde .2 normalde
/// [`EVICT_MIN_AGE`]'den gençtir → Busy; yük altında bağlantılar yavaşlar ve .2 yaşlanmışsa
/// .4 onu çıkarır (N-1): o dal da kabul edilir ve sayaçlarla tutarlı olmalıdır.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_timeout_and_auth_slots() {
    let (h, code, addr) = host();
    let mut conns = Vec::new();
    let mut eps = Vec::new();
    let mut slot3_at = None;
    for ip in [2u8, 2, 3, 4] {
        if ip == 3 {
            slot3_at = Some(Instant::now());
        }
        let joiner = ident();
        let ep = raw_client(lo_ip(ip));
        let conn = raw_connect(
            &ep,
            tls::client_crypto(&joiner, code.host_public_key()).unwrap(),
            addr,
        )
        .await
        .unwrap();
        // Fazla aday TLS'ten hemen sonra `Busy` ile kapatılabilir: stream hatası beklenir.
        let send = match conn.open_bi().await {
            Ok((mut send, recv)) => {
                let _ = write_msg(&mut send, &hello()).await;
                Some((send, recv))
            }
            Err(_) => None,
        };
        conns.push((conn, send));
        eps.push(ep);
        // Kapının önek başına bekleyen el sıkışma sınırını (1) aşmamak için sırayla.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut codes = Vec::new();
    for (c, _) in &conns {
        codes.push(app_close_code(c, Duration::from_secs(8)).await);
    }
    let busy = codes
        .iter()
        .filter(|c| **c == Some(u64::from(CloseCode::Busy.code())))
        .count();
    let timeout = codes
        .iter()
        .filter(|c| **c == Some(u64::from(CloseCode::AuthTimeout.code())))
        .count();
    // .3'ün yuvası 2 s Auth süresiyle kapanır (5 s'lik dış süre değil).
    let slot3_closed = slot3_at.unwrap().elapsed();
    let s = h.gate_stats();
    let at = Some(u64::from(CloseCode::AuthTimeout.code()));
    let bz = Some(u64::from(CloseCode::Busy.code()));
    if s.auth_evicted == 0 {
        assert_eq!(codes, vec![at, bz, at, bz]);
        assert_eq!((busy, timeout), (2, 2), "{codes:?}");
        assert_eq!(s.auth_slots_exhausted, 2);
    } else {
        // Yük altında: .4, yaşlanmış .2'yi çıkardı (o da AuthTimeout ile kapanır).
        assert_eq!(s.auth_evicted, 1, "{s:?}");
        assert_eq!(codes, vec![at, bz, at, at]);
        assert_eq!(s.auth_slots_exhausted, 1);
    }
    assert!(
        slot3_closed < INVITE_AUTH_DEADLINE + Duration::from_millis(1500),
        "Auth alt süresi uygulanmadı: {slot3_closed:?}"
    );
    assert_eq!(s.max_awaiting_auth, 2);
    assert_eq!(s.awaiting_auth, 0, "yuva sızıntısı: {s:?}");
    // Yuvalar bırakıldı: meşru katılımcı geçer.
    let j = endpoint(ident());
    let r = j.dial_invite(addr, &code).await;
    assert!(r.is_ok(), "{r:?}");
}

/// Davet kipinde ilk `SasConfirmed` olay olarak gelir; ikincisi ihlaldir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_sas_confirmed_is_violation() {
    let (h, code, addr) = host();
    let j = endpoint(ident());
    let (tj, acc) = tokio::join!(j.dial_invite(addr, &code), async {
        tokio::time::timeout(T5, h.accept()).await
    });
    let mut tj = tj.unwrap();
    let mut th = acc.unwrap().unwrap().transport;
    tj.send_control(&ControlMessage::SasConfirmed).unwrap();
    assert!(matches!(
        next_event(&mut th, T5).await,
        Some(TransportEvent::Control(ControlMessage::SasConfirmed))
    ));
    tj.send_control(&ControlMessage::SasConfirmed).unwrap();
    let (code, by_peer) = wait_closed(&mut th, T5).await.unwrap();
    assert_eq!(code, Some(CloseCode::ProtocolViolation));
    assert!(!by_peer);
    let (code, by_peer) = wait_closed(&mut tj, T5).await.unwrap();
    assert_eq!(code, Some(CloseCode::ProtocolViolation));
    assert!(by_peer);
}

/// Davet açıkken bile Auth'u geçmemiş bağlantı kontrol olayı üretmez ve teslim edilmez.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unauthenticated_candidate_cannot_send_other_messages() {
    let (h, code, addr) = host();
    let joiner = ident();
    let ep = raw_client(lo());
    let conn = raw_connect(
        &ep,
        tls::client_crypto(&joiner, code.host_public_key()).unwrap(),
        addr,
    )
    .await
    .unwrap();
    let (mut send, _recv) = conn.open_bi().await.unwrap();
    write_msg(&mut send, &hello()).await.unwrap();
    // Auth yerine başka mesaj.
    write_msg(
        &mut send,
        &ControlMessage::MediaState {
            muted: false,
            deafened: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        app_close_code(&conn, T5).await,
        Some(u64::from(CloseCode::ProtocolViolation.code()))
    );
    assert_eq!(h.accept_stats().delivered.load(Ordering::Relaxed), 0);
    let _ = PublicKey::from_bytes([0; 32]);
}

/// Saldırgan: verilen önekten, yabancı anahtarla (davet açıkken TLS geçer) bağlanır, Hello
/// gönderir, Auth **göndermez** ve bağlantı kapanana kadar yuvayı tutar; kapanınca hemen
/// yeniden bağlanır (sürekli Auth-yuvası işgali).
fn occupy_auth_slot(
    from: SocketAddr,
    addr: SocketAddr,
    host_pk: PublicKey,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let ep = raw_client(from);
        let stranger = ident();
        loop {
            let crypto = tls::client_crypto(&stranger, host_pk).unwrap();
            let Some(conn) = raw_connect(&ep, crypto, addr).await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            if let Ok((mut send, _recv)) = conn.open_bi().await {
                let _ = write_msg(&mut send, &hello()).await;
                let reason = conn.closed().await;
                // Busy (kapı/önek sınırı) → kova hızına saygı için kısa bekleme.
                if matches!(&reason, quinn::ConnectionError::ApplicationClosed(ac)
                    if ac.error_code.into_inner() == u64::from(CloseCode::Busy.code()))
                {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    })
}

struct AbortOnDrop(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

/// Sürekli işgalde meşru katılımcının sınırı.
const AUTH_OCCUPY_LEGIT_BOUND: Duration = Duration::from_secs(2);

/// N-1: 2 ve 3 önekten **sürekli** Auth-yuvası işgali (TLS geçer, Auth gönderilmez, kapanınca
/// yeniden bağlanılır) altında meşru katılımcı başka bir önekten [`AUTH_OCCUPY_LEGIT_BOUND`]
/// (2 s) içinde `first_use = true` ile girer: kapı, [`EVICT_MIN_AGE`]'den yaşlı en eski Auth
/// bekleyeni çıkarır. Çıkarma kaldırılırsa saldırganlar yuvaları 2 s'lik Auth süresi boyunca
/// tutar ve hemen geri alır; meşru katılımcı `Busy` alır ve test düşer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn continuous_auth_slot_occupation_does_not_block_legit_joiner() {
    let mut evicted_total = 0u64;
    for prefixes in [2u8, 3] {
        for round in 0..3 {
            let (h, code, addr) = host();
            let attackers = AbortOnDrop(
                (0..prefixes)
                    .map(|i| occupy_auth_slot(lo_ip(20 + i), addr, code.host_public_key()))
                    .collect(),
            );
            // İşgal kuruldu: iki Auth yuvası da dolu.
            assert!(
                wait_until(T5, || h.gate_stats().awaiting_auth == 2).await,
                "işgal kurulamadı: {:?}",
                h.gate_stats()
            );
            // Yuvalar yaşlanabilsin ve saldırganlar yeniden bağlanma döngüsüne girsin.
            tokio::time::sleep(EVICT_MIN_AGE + Duration::from_millis(100)).await;

            let j = endpoint_at(lo_ip(9), ident());
            let t0 = Instant::now();
            let mut attempts = 0u32;
            let tj = loop {
                attempts += 1;
                match j.dial_invite(addr, &code).await {
                    Ok(t) => break t,
                    Err(e) => {
                        assert!(
                            t0.elapsed() < AUTH_OCCUPY_LEGIT_BOUND,
                            "meşru katılımcı girmedi: {e:?} önek={prefixes} deneme={attempts} \
                             kapı={:?}",
                            h.gate_stats()
                        );
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            };
            let dt = t0.elapsed();
            assert!(dt <= AUTH_OCCUPY_LEGIT_BOUND, "{dt:?}");
            let th = tokio::time::timeout(T5, h.accept())
                .await
                .unwrap()
                .unwrap()
                .transport;
            assert_eq!(
                th.mode(),
                ConnMode::Invited {
                    session_id: *code.session_id(),
                    first_use: true
                }
            );
            assert!(same(&th.peer_public_key().unwrap(), &j.public_key()));
            let s = h.gate_stats();
            evicted_total += s.auth_evicted;
            log_uncaptured(&format!(
                "AUTHOCC prefixes={prefixes} round={round} legit={dt:?} attempts={attempts} \
                 auth_evicted={} exhausted={} max_awaiting={}",
                s.auth_evicted, s.auth_slots_exhausted, s.max_awaiting_auth
            ));
            // Sayaç tutarlılığı: hiçbir anda 2'den fazla Auth bekleyen yok.
            assert!(s.max_awaiting_auth <= 2, "{s:?}");
            drop(attackers);
            drop(tj);
        }
    }
    // Meşru girişler çıkarmayla oldu (işgal gerçekten sürekliydi).
    assert!(evicted_total > 0);
}
