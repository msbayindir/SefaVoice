//! Davet kipi: Auth, tek kullanım, yarış, süre/iptal/yeniden başlatma, tekrar oynatma,
//! Auth öncesi datagram, Auth yuvaları, SAS (TEST_PLAN §7). Yalnızca loopback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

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
use sv_net::invite::InviteCode;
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
    let h = endpoint(ident());
    let addr = h.local_addr().unwrap();
    let (_inv, code) = h.host_invite(cands(addr), TTL).unwrap();
    // Paylaşılan metin üzerinden geçir (gerçek akış).
    let text = code.encode();
    let decoded = InviteCode::decode(text.expose()).unwrap();
    (h, decoded, addr)
}

/// Ham katılımcı: TLS (host anahtarı sabit), Hello, Auth (etiket verilmezse doğru etiket),
/// Hello ve AuthResult okur.
async fn raw_join(
    addr: SocketAddr,
    code: &InviteCode,
    joiner: &Identity,
    tag: Option<AuthTag>,
) -> Result<(quinn::Endpoint, quinn::Connection, AuthResultCode), &'static str> {
    let ep = raw_client(lo());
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
        let j1 = endpoint(ident());
        let j2 = endpoint(ident());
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
    assert!(matches!(r, Err(NetError::AuthRejected(_))), "{r:?}");

    // İptal.
    let (h, code, addr) = host();
    h.revoke_invite();
    let r = endpoint(ident()).dial_invite(addr, &code).await;
    assert!(
        matches!(
            r,
            Err(NetError::AuthRejected(AuthResultCode::InviteRevoked))
        ),
        "{r:?}"
    );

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
    assert!(
        matches!(
            r,
            Err(NetError::AuthRejected(AuthResultCode::InviteRevoked))
        ),
        "{r:?}"
    );
    assert_eq!(h2.accept_stats().delivered.load(Ordering::Relaxed), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_tags_burn_invite_after_five() {
    let (h, code, addr) = host();
    for i in 0..5u8 {
        let joiner = ident();
        let (_ep, conn, res) = raw_join(addr, &code, &joiner, Some(AuthTag::from_bytes([i; 32])))
            .await
            .unwrap();
        assert_eq!(res, AuthResultCode::AuthFailed, "deneme {i}");
        assert_eq!(
            app_close_code(&conn, T5).await,
            Some(u64::from(CloseCode::AuthFailed.code()))
        );
    }
    // Yakıldı: doğru etiketli katılımcı da reddedilir. (Kapı jeton kovası dolsun: her
    // bağlantı Retry + doğrulanmış Initial = 2 jeton harcar.)
    tokio::time::sleep(Duration::from_secs(1)).await;
    let r = endpoint(ident()).dial_invite(addr, &code).await;
    assert!(matches!(r, Err(NetError::AuthRejected(_))), "{r:?}");
    assert_eq!(h.accept_stats().delivered.load(Ordering::Relaxed), 0);
}

/// Bir bağlantıdan alınan etiket başka bağlantıda geçmez (TLS exporter bağlaması).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_tag_replay_on_other_connection_fails() {
    let (h, code, addr) = host();
    let joiner = ident();
    // Bağlantı 1: doğru etiketi hesapla ama gönderme.
    let ep1 = raw_client(lo());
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
    let (_ep2, c2, res) = raw_join(addr, &code, &joiner, Some(tag1)).await.unwrap();
    assert_eq!(res, AuthResultCode::AuthFailed);
    c2.close(0u32.into(), b"");
    // Bağlantı 3: kendi exporter'ıyla doğru etiket → kabul (1 hata < 5).
    let (_ep3, _c3, res) = raw_join(addr, &code, &joiner, None).await.unwrap();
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

/// Auth göndermeyen aday 5 s sonra kapatılır; aynı anda en çok 2 aday Auth bekler.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_timeout_and_auth_slots() {
    let (h, code, addr) = host();
    let mut conns = Vec::new();
    let mut eps = Vec::new();
    for _ in 0..3 {
        let joiner = ident();
        let ep = raw_client(lo());
        let conn = raw_connect(
            &ep,
            tls::client_crypto(&joiner, code.host_public_key()).unwrap(),
            addr,
        )
        .await
        .unwrap();
        // Üçüncü aday TLS'ten hemen sonra `Busy` ile kapatılabilir: stream hatası beklenir.
        let send = match conn.open_bi().await {
            Ok((mut send, recv)) => {
                let _ = write_msg(&mut send, &hello()).await;
                Some((send, recv))
            }
            Err(_) => None,
        };
        conns.push((conn, send));
        eps.push(ep);
        // Kapının IP başına bekleyen sınırını (2) aşmamak için sırayla.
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
    assert_eq!((busy, timeout), (1, 2), "{codes:?}");
    let s = h.gate_stats();
    assert_eq!(s.max_awaiting_auth, 2);
    assert_eq!(s.auth_slots_exhausted, 1);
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
