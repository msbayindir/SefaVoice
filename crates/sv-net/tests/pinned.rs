//! Sabitlenmiş kip: TLS kimlik doğrulaması, ALPN, 0-RTT, medya kapısı, kontrol stream'i
//! sınırları (TEST_PLAN §7). Yalnızca loopback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::*;
use rustls::client::{ClientSessionMemoryCache, ClientSessionStore, Resumption};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::sign::CertifiedKey;
use sv_core::net::control::{Capabilities, ControlMessage, MAX_FRAME_LEN};
use sv_core::net::datagram::MAX_DATAGRAM_LEN;
use sv_core::net::transport::{SendOutcome, Transport, TransportEvent};
use sv_core::net::{ALPN, CloseCode, PROTOCOL_MINOR};
use sv_net::error::NetError;
use sv_net::transport::{ConnMode, write_msg};
use sv_net::verifier::ServerTrust;
use sv_net::{tls, transport};

const T5: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pinned_both_roles_control_and_media_gate() {
    let mut p = pinned_pair().await;
    assert_eq!(p.ta.mode(), ConnMode::Pinned);
    assert_eq!(p.tb.mode(), ConnMode::Pinned);
    assert!(p.ta.initiated_locally());
    assert!(!p.tb.initiated_locally());
    assert!(same(&p.ta.peer_public_key().unwrap(), &p.b.public_key()));
    assert!(same(&p.tb.peer_public_key().unwrap(), &p.a.public_key()));
    assert!(
        p.ta.peer_capabilities()
            .contains(Capabilities::RECEIVER_REPORT)
    );
    // Pinned kipte SAS yok.
    assert!(p.ta.sas().is_none());
    // İki taraf aynı bacak kimliğini hesaplar.
    assert_eq!(p.ta.leg_id().unwrap(), p.tb.leg_id().unwrap());

    // Kontrol: A → B.
    p.ta.send_control(&ControlMessage::MediaState {
        muted: true,
        deafened: false,
    })
    .unwrap();
    match next_event(&mut p.tb, T5).await {
        Some(TransportEvent::Control(ControlMessage::MediaState { muted: true, .. })) => {}
        other => panic!("beklenmeyen olay: {other:?}"),
    }

    let mut ca = p.ta.take_datagram_channels().unwrap();
    let mut cb = p.tb.take_datagram_channels().unwrap();
    assert!(p.ta.take_datagram_channels().is_none());
    let mut buf = [0u8; MAX_DATAGRAM_LEN];

    // Medya kapısı: gönderen açık, alıcı kapalı → alıcıda atılır.
    p.ta.set_media_enabled(true);
    for i in 0..3u16 {
        assert_eq!(
            ca.sender.try_send(&audio(i, u32::from(i) * 960, 1, 40)),
            SendOutcome::Queued
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        wait_until(T5, || p.tb.counters().rx_media_off.load(Ordering::Relaxed)
            >= 3)
        .await,
        "alıcı medya kapısı kapalıyken datagram atılmalı"
    );
    assert_eq!(cb.receiver.try_recv(&mut buf), None);

    // Alıcı açınca teslim.
    p.tb.set_media_enabled(true);
    assert_eq!(
        ca.sender.try_send(&audio(10, 9600, 7, 40)),
        SendOutcome::Queued
    );
    let mut got = None;
    assert!(
        wait_until(T5, || {
            got = cb.receiver.try_recv(&mut buf);
            got.is_some()
        })
        .await
    );
    assert_eq!(&buf[..got.unwrap()], &audio(10, 9600, 7, 40)[..]);

    // Ters yön.
    assert_eq!(
        cb.sender.try_send(&audio(1, 960, 9, 20)),
        SendOutcome::Queued
    );
    assert!(wait_until(T5, || ca.receiver.try_recv(&mut buf).is_some()).await);

    // Kapanış eşe kodla bildirilir.
    p.ta.close(CloseCode::Normal);
    let (code, by_peer) = wait_closed(&mut p.tb, T5).await.unwrap();
    assert_eq!(code, Some(CloseCode::Normal));
    assert!(by_peer);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sender_media_gate_drops_before_enable() {
    let mut p = pinned_pair().await;
    let mut ca = p.ta.take_datagram_channels().unwrap();
    for i in 0..3u16 {
        assert_eq!(
            ca.sender.try_send(&audio(i, u32::from(i) * 960, 1, 40)),
            SendOutcome::Queued
        );
    }
    assert!(
        wait_until(T5, || p.ta.counters().tx_media_off.load(Ordering::Relaxed)
            == 3)
        .await
    );
    assert_eq!(p.ta.counters().tx_given.load(Ordering::Relaxed), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alpn_mismatch_is_rejected() {
    let a = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let ep = raw_client(lo());
    let crypto =
        tls::client_crypto_with_key(certified(&a), b.public_key(), b"sefavoice/2").unwrap();
    assert!(
        raw_connect(&ep, crypto, b.local_addr().unwrap())
            .await
            .is_none()
    );
    // Başarısız el sıkışmanın kapı yuvası sınırlı sürede bırakılmalı; aynı önekten hemen
    // gelen ikinci girişim yoksa önek başına 1 sınırıyla `refuse` alır (T004-D3).
    assert!(wait_gate_idle(&b, T5).await, "{:?}", b.gate_stats());
    // Doğru ALPN ile aynı istemci geçer (kontrol).
    let crypto = tls::client_crypto_with_key(certified(&a), b.public_key(), ALPN).unwrap();
    let conn = raw_connect(&ep, crypto, b.local_addr().unwrap())
        .await
        .unwrap();
    assert!(raw_pinned_handshake(&conn).await.is_some());
    assert!(
        wait_until(T5, || b.accept_stats().delivered.load(Ordering::Relaxed)
            == 1)
        .await
    );
    assert!(b.accept_stats().handshake_failed.load(Ordering::Relaxed) >= 1);
    assert_eq!(b.gate_stats().refused, 0);
}

/// Doğru (sabitlenmiş) SPKI, başka anahtarla imza: CertificateVerify sahiplik kanıtı tutmaz.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_with_pinned_spki_but_wrong_private_key_is_rejected() {
    let a = ident();
    let mallory = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let forged = Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(a.spki().to_vec())],
        mallory.signing_key().unwrap(),
    ));
    let ep = raw_client(lo());
    let crypto = tls::client_crypto_with_key(forged, b.public_key(), ALPN).unwrap();
    // TLS 1.3'te istemci, sunucunun reddinden önce "bağlandı" görebilir (S1).
    if let Some(conn) = raw_connect(&ep, crypto, b.local_addr().unwrap()).await {
        assert!(raw_pinned_handshake(&conn).await.is_none());
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.accept_stats().delivered.load(Ordering::Relaxed), 0);
    assert!(b.accept_stats().handshake_failed.load(Ordering::Relaxed) >= 1);
}

/// Sunucu kimliğine bürünme: B'nin SPKI'si, başka imza anahtarı → istemci reddeder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_impersonation_and_wrong_server_key_are_rejected() {
    let a = endpoint(ident());
    let b = ident();
    let mallory = ident();
    a.set_pinned_peer(Some(b.public_key()));

    let trust = Arc::new(ServerTrust::new());
    trust.set_pinned(Some(a.public_key()));
    let forged = Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(b.spki().to_vec())],
        mallory.signing_key().unwrap(),
    ));
    let t = Arc::new(tls::transport_config(tls::DEFAULT_MAX_AUDIO_BITRATE_BPS).unwrap());
    let fake_cfg = tls::quinn_server(
        tls::server_crypto_with_key(forged, trust.clone(), ALPN).unwrap(),
        t.clone(),
    )
    .unwrap();
    let fake = quinn::Endpoint::server(fake_cfg, lo()).unwrap();
    let fake_addr = fake.local_addr().unwrap();
    let fake_task = tokio::spawn({
        let fake = fake.clone();
        async move {
            while let Some(inc) = fake.accept().await {
                if let Ok(c) = inc.accept() {
                    let _ = c.await;
                }
            }
        }
    });
    let r = a.dial_pinned(fake_addr, b.public_key()).await;
    assert!(matches!(r, Err(NetError::PeerKeyMismatch)), "{r:?}");

    // Dürüst ama başka anahtarlı sunucu (M kendi anahtarıyla) → beklenen B değil → ret.
    let honest_m = endpoint(mallory);
    honest_m.set_pinned_peer(Some(a.public_key()));
    honest_m.set_listening(true);
    let r = a
        .dial_pinned(honest_m.local_addr().unwrap(), b.public_key())
        .await;
    assert!(matches!(r, Err(NetError::PeerKeyMismatch)), "{r:?}");
    assert_eq!(honest_m.accept_stats().delivered.load(Ordering::Relaxed), 0);
    fake_task.abort();
}

/// Ed25519 olmayan istemci anahtarı (ECDSA P-256) reddedilir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_ed25519_client_key_is_rejected() {
    use ring::signature::KeyPair;
    let rng = ring::rand::SystemRandom::new();
    let alg = &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING;
    let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    let kp = ring::signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
    // SubjectPublicKeyInfo: id-ecPublicKey + prime256v1 + 65 B sıkıştırılmamış nokta.
    let mut spki = vec![
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let der = rustls::pki_types::PrivateKeyDer::Pkcs8(pkcs8.as_ref().to_vec().into());
    let signer = rustls::crypto::ring::sign::any_ecdsa_type(&der).unwrap();
    let key = Arc::new(CertifiedKey::new(vec![CertificateDer::from(spki)], signer));

    let b = endpoint(ident());
    b.set_pinned_peer(Some(ident().public_key()));
    b.set_listening(true);
    let ep = raw_client(lo());
    let crypto = tls::client_crypto_with_key(key, b.public_key(), ALPN).unwrap();
    if let Some(conn) = raw_connect(&ep, crypto, b.local_addr().unwrap()).await {
        assert!(raw_pinned_handshake(&conn).await.is_none());
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.accept_stats().delivered.load(Ordering::Relaxed), 0);
}

#[derive(Debug)]
struct CountingStore {
    inner: ClientSessionMemoryCache,
    tickets: AtomicU64,
}

impl ClientSessionStore for CountingStore {
    fn set_kx_hint(&self, n: ServerName<'static>, g: rustls::NamedGroup) {
        self.inner.set_kx_hint(n, g);
    }
    fn kx_hint(&self, n: &ServerName<'_>) -> Option<rustls::NamedGroup> {
        self.inner.kx_hint(n)
    }
    fn set_tls12_session(
        &self,
        n: ServerName<'static>,
        v: rustls::client::Tls12ClientSessionValue,
    ) {
        self.inner.set_tls12_session(n, v);
    }
    fn tls12_session(&self, n: &ServerName<'_>) -> Option<rustls::client::Tls12ClientSessionValue> {
        self.inner.tls12_session(n)
    }
    fn remove_tls12_session(&self, n: &ServerName<'static>) {
        self.inner.remove_tls12_session(n);
    }
    fn insert_tls13_ticket(
        &self,
        n: ServerName<'static>,
        v: rustls::client::Tls13ClientSessionValue,
    ) {
        self.tickets.fetch_add(1, Ordering::Relaxed);
        self.inner.insert_tls13_ticket(n, v);
    }
    fn take_tls13_ticket(
        &self,
        n: &ServerName<'static>,
    ) -> Option<rustls::client::Tls13ClientSessionValue> {
        self.inner.take_tls13_ticket(n)
    }
}

/// Sunucu oturum bileti göndermez; 0-RTT girişimi mümkün değildir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_sends_no_tickets_and_zero_rtt_is_impossible() {
    let a = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let store = Arc::new(CountingStore {
        inner: ClientSessionMemoryCache::new(8),
        tickets: AtomicU64::new(0),
    });
    let ep = raw_client(lo());
    for round in 0..2 {
        let mut crypto = tls::client_crypto_with_key(certified(&a), b.public_key(), ALPN).unwrap();
        crypto.resumption = Resumption::store(store.clone());
        crypto.enable_early_data = true;
        let connecting = ep
            .connect_with(
                client_cfg(crypto),
                b.local_addr().unwrap(),
                tls::SERVER_NAME,
            )
            .unwrap();
        let conn = match connecting.into_0rtt() {
            Ok(_) => panic!("0-RTT mümkün olmamalı (tur {round})"),
            Err(c) => tokio::time::timeout(T5, c).await.unwrap().unwrap(),
        };
        assert!(raw_pinned_handshake(&conn).await.is_some());
        // Bilet NewSessionTicket ile el sıkışmadan sonra gelirdi: biraz bekle.
        tokio::time::sleep(Duration::from_millis(200)).await;
        conn.close(0u32.into(), b"");
    }
    assert_eq!(store.tickets.load(Ordering::Relaxed), 0);
}

/// Görüşme sürerken yabancı anahtar TLS'te reddedilir; görüşme etkilenmez.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stranger_rejected_while_call_active() {
    let mut p = pinned_pair().await;
    let stranger = ident();
    let ep = raw_client(lo());
    let crypto = tls::client_crypto(&stranger, p.b.public_key()).unwrap();
    if let Some(conn) = raw_connect(&ep, crypto, p.b.local_addr().unwrap()).await {
        assert!(raw_pinned_handshake(&conn).await.is_none());
    }
    // Görüşme sürüyor.
    p.ta.send_control(&ControlMessage::NsState { applied: true })
        .unwrap();
    assert!(matches!(
        next_event(&mut p.tb, T5).await,
        Some(TransportEvent::Control(ControlMessage::NsState {
            applied: true
        }))
    ));
    assert!(p.tb.poll_event().is_none());
    assert_eq!(p.b.accept_stats().delivered.load(Ordering::Relaxed), 1);
}

/// "Eşi unut" ve "kimliği yenile" sonrası eski anahtar reddedilir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forget_peer_and_renewed_identity() {
    let a_id = ident();
    let a_seed = sv_core::redact::SecretBytes::new(*a_id.seed().expose());
    let a = endpoint(a_id);
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let addr = b.local_addr().unwrap();
    let t = a.dial_pinned(addr, b.public_key()).await.unwrap();
    let _acc = tokio::time::timeout(T5, b.accept()).await.unwrap().unwrap();
    drop(t);

    // Tüm istemciler 127.0.0.1'den (aynı kaynak öneki) gelir: her girişimden önce önceki
    // (başarısız) el sıkışmanın kapı yuvasının bırakılması beklenir; yoksa ret, anahtar
    // reddi yerine önek başına 1 sınırından (`refuse` → `Busy`) gelebilir (T004-D3).
    assert!(wait_gate_idle(&b, T5).await, "{:?}", b.gate_stats());
    // Eşi unut.
    b.set_pinned_peer(None);
    let r = a.dial_pinned(addr, b.public_key()).await;
    assert!(matches!(r, Err(NetError::RejectedByPeer)), "{r:?}");

    // A kimliğini yeniledi; B yeni anahtarı sabitledi → eski anahtar reddedilir.
    let a_new = endpoint(ident());
    b.set_pinned_peer(Some(a_new.public_key()));
    let old_again = endpoint(sv_net::identity::Identity::from_seed(a_seed).unwrap());
    assert!(wait_gate_idle(&b, T5).await, "{:?}", b.gate_stats());
    let r = old_again.dial_pinned(addr, b.public_key()).await;
    assert!(matches!(r, Err(NetError::RejectedByPeer)), "{r:?}");
    assert!(wait_gate_idle(&b, T5).await, "{:?}", b.gate_stats());
    let t2 = a_new.dial_pinned(addr, b.public_key()).await;
    assert!(t2.is_ok(), "{t2:?}");
    assert_eq!(b.gate_stats().refused, 0);
}

async fn raw_pinned_to(
    b: &sv_net::transport::SvEndpoint,
    a: &sv_net::identity::Identity,
) -> (
    quinn::Endpoint,
    quinn::Connection,
    quinn::SendStream,
    quinn::RecvStream,
) {
    let ep = raw_client(lo());
    let crypto = tls::client_crypto(a, b.public_key()).unwrap();
    let conn = raw_connect(&ep, crypto, b.local_addr().unwrap())
        .await
        .unwrap();
    let (send, recv) = raw_pinned_handshake(&conn).await.unwrap();
    (ep, conn, send, recv)
}

async fn violation_case(bytes: Vec<u8>, expect: CloseCode) {
    let a = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let (_ep, conn, mut send, _recv) = raw_pinned_to(&b, &a).await;
    let mut tb = tokio::time::timeout(T5, b.accept())
        .await
        .unwrap()
        .unwrap()
        .transport;
    send.write_all(&bytes).await.unwrap();
    assert_eq!(
        app_close_code(&conn, T5).await,
        Some(u64::from(expect.code()))
    );
    let (code, by_peer) = wait_closed(&mut tb, T5).await.unwrap();
    assert_eq!(code, Some(expect));
    assert!(!by_peer);
}

fn frame(msg: &ControlMessage) -> Vec<u8> {
    let mut f = [0u8; MAX_FRAME_LEN];
    let n = msg.encode_frame(&mut f).unwrap();
    f[..n].to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn control_oversized_prefix_closes() {
    // 0x0401 = 1025 > 1024: gövde okunmadan ihlal.
    violation_case(vec![0x04, 0x01], CloseCode::ProtocolViolation).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn control_zero_length_and_unknown_type_close() {
    violation_case(vec![0x00, 0x00], CloseCode::ProtocolViolation).await;
    violation_case(vec![0x00, 0x01, 0x7f], CloseCode::ProtocolViolation).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn control_hello_auth_after_handshake_and_sas_in_pinned_close() {
    violation_case(frame(&hello()), CloseCode::ProtocolViolation).await;
    violation_case(
        frame(&ControlMessage::Auth {
            tag: sv_core::redact::AuthTag::from_bytes([0; 32]),
        }),
        CloseCode::ProtocolViolation,
    )
    .await;
    violation_case(
        frame(&ControlMessage::SasConfirmed),
        CloseCode::ProtocolViolation,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn control_rate_flood_closes_rate_limited() {
    let m = frame(&ControlMessage::MediaState {
        muted: false,
        deafened: false,
    });
    let mut flood = Vec::new();
    for _ in 0..100 {
        flood.extend_from_slice(&m);
    }
    violation_case(flood, CloseCode::RateLimited).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn version_mismatch_closes() {
    let a = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let ep = raw_client(lo());
    let conn = raw_connect(
        &ep,
        tls::client_crypto(&a, b.public_key()).unwrap(),
        b.local_addr().unwrap(),
    )
    .await
    .unwrap();
    let (mut send, _recv) = conn.open_bi().await.unwrap();
    write_msg(
        &mut send,
        &ControlMessage::Hello {
            major: 2,
            minor: PROTOCOL_MINOR,
            capabilities: Capabilities::RECEIVER_REPORT,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        app_close_code(&conn, T5).await,
        Some(u64::from(CloseCode::VersionMismatch.code()))
    );
    assert_eq!(b.accept_stats().delivered.load(Ordering::Relaxed), 0);
}

/// Pinned eş Hello göndermezse 5 s sonra `AuthTimeout`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silent_peer_times_out() {
    let a = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let ep = raw_client(lo());
    let conn = raw_connect(
        &ep,
        tls::client_crypto(&a, b.public_key()).unwrap(),
        b.local_addr().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        app_close_code(&conn, Duration::from_secs(8)).await,
        Some(u64::from(CloseCode::AuthTimeout.code()))
    );
}

/// Ek stream açılamaz (bidi = 1, uni = 0); datagram boyut sınırı.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn extra_streams_are_flow_blocked_and_bad_datagrams_dropped() {
    let a = ident();
    let b = endpoint(ident());
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let (_ep, conn, _send, _recv) = raw_pinned_to(&b, &a).await;
    let tb = tokio::time::timeout(T5, b.accept())
        .await
        .unwrap()
        .unwrap()
        .transport;
    tb.set_media_enabled(true);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), conn.open_bi())
            .await
            .is_err(),
        "ikinci bidi stream'e kredi verilmemeli"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), conn.open_uni())
            .await
            .is_err(),
        "uni stream'e kredi verilmemeli"
    );
    // Biçimsiz datagramlar sayılıp atılır.
    conn.send_datagram(bytes::Bytes::from_static(&[0xff; 4]))
        .unwrap();
    conn.send_datagram(bytes::Bytes::from_static(&[0x10; 3]))
        .unwrap();
    assert!(
        wait_until(T5, || tb.counters().rx_malformed.load(Ordering::Relaxed)
            == 2)
        .await
    );
    // Bağlantı ayakta.
    assert!(conn.close_reason().is_none());
    let _ = transport::PUMP_POLL;
}

/// T016-B (inceleme DÜŞÜK-4): `CallAccepted` yalnız iki uç da RING bildiren sabitlenmiş
/// bağlantıda okunur. RING bildirmeyen (eski) eşten gelirse tel ihlalidir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn call_accepted_from_peer_without_ring_is_a_violation() {
    // Ham istemcinin `Hello`'su yalnız RECEIVER_REPORT bildirir (RING yok).
    assert!(!matches!(
        hello(),
        ControlMessage::Hello { capabilities, .. } if capabilities.contains(Capabilities::RING)
    ));
    violation_case(
        frame(&ControlMessage::CallAccepted),
        CloseCode::ProtocolViolation,
    )
    .await;
}

/// İki uç da RING bildirince `CallAccepted` iletilir (tekrarı da); gönderim yolu açıktır.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn call_accepted_flows_on_ringing_link_and_repeats_are_harmless() {
    let mut p = pinned_pair().await;
    assert!(p.ta.rings() && p.tb.rings());
    for _ in 0..2 {
        p.ta.send_control(&ControlMessage::CallAccepted).unwrap();
        match next_event(&mut p.tb, T5).await {
            Some(TransportEvent::Control(ControlMessage::CallAccepted)) => {}
            other => panic!("beklenmeyen olay: {other:?}"),
        }
    }
    // Bağlantı açık kalır.
    p.ta.send_control(&ControlMessage::MediaState {
        muted: true,
        deafened: false,
    })
    .unwrap();
    match next_event(&mut p.tb, T5).await {
        Some(TransportEvent::Control(ControlMessage::MediaState { muted: true, .. })) => {}
        other => panic!("beklenmeyen olay: {other:?}"),
    }
}

/// Gönderim koruması: RING'siz bağlantıda `CallAccepted` gönderilmez (eski eş bağlantıyı tel
/// ihlaliyle kapatırdı); bağlantı açık kalır, eşe hiçbir şey gitmez.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn call_accepted_is_never_sent_to_a_peer_without_ring() {
    let old = transport::EndpointOptions {
        capabilities: Capabilities::RECEIVER_REPORT.union(Capabilities::KEEP_LEG),
        ..transport::EndpointOptions::default()
    };
    let a = transport::SvEndpoint::bind(lo(), ident(), old).unwrap();
    let b = endpoint(ident());
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let addr = b.local_addr().unwrap();
    let (ta, acc) = tokio::join!(a.dial_pinned(addr, b.public_key()), async {
        tokio::time::timeout(T5, b.accept()).await
    });
    let mut ta = ta.unwrap();
    let mut tb = acc.unwrap().unwrap().transport;
    assert!(!ta.rings() && !tb.rings(), "biri RING bildirmedi");
    for t in [&mut ta, &mut tb] {
        assert!(matches!(
            t.send_control(&ControlMessage::CallAccepted),
            Err(sv_core::error::TransportError::Wire(
                sv_core::error::WireError::UnknownKind(0x0B)
            ))
        ));
    }
    // Bağlantı sağlam: sonraki ileti gider, iki taraf da açık.
    ta.send_control(&ControlMessage::MediaState {
        muted: false,
        deafened: false,
    })
    .unwrap();
    match next_event(&mut tb, T5).await {
        Some(TransportEvent::Control(ControlMessage::MediaState { .. })) => {}
        other => panic!("beklenmeyen olay: {other:?}"),
    }
    assert!(ta.poll_event().is_none());
}
