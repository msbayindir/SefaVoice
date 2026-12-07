//! Entegrasyon testi yardımcıları. Yalnızca loopback (127.0.0.0/8, ::1) kullanılır.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::CertificateDer;
use rustls::sign::CertifiedKey;
use sv_core::net::control::{Capabilities, ControlMessage, MAX_BODY_LEN};
use sv_core::net::datagram::{AudioFlags, MAX_DATAGRAM_LEN, encode_audio};
use sv_core::net::transport::{Transport, TransportEvent};
use sv_core::net::{CloseCode, PROTOCOL_MAJOR, PROTOCOL_MINOR};
use sv_core::redact::PublicKey;
use sv_net::identity::Identity;
use sv_net::tls;
use sv_net::transport::{EndpointOptions, QuicTransport, SvEndpoint, read_msg, write_msg};

/// 127.0.0.1:0.
pub fn lo() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

/// 127.0.0.x:0 (Linux'ta tüm 127/8 loopback'tir).
pub fn lo_ip(last: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), 0)
}

pub fn ident() -> Identity {
    Identity::generate().unwrap()
}

pub fn endpoint(id: Identity) -> SvEndpoint {
    SvEndpoint::bind(lo(), id, EndpointOptions::default()).unwrap()
}

pub fn endpoint_at(addr: SocketAddr, id: Identity) -> SvEndpoint {
    SvEndpoint::bind(addr, id, EndpointOptions::default()).unwrap()
}

pub fn certified(id: &Identity) -> Arc<CertifiedKey> {
    Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(id.spki().to_vec())],
        id.signing_key().unwrap(),
    ))
}

/// Ham quinn istemci uç noktası (saldırgan/özel istemci).
pub fn raw_client(addr: SocketAddr) -> quinn::Endpoint {
    quinn::Endpoint::client(addr).unwrap()
}

pub fn client_cfg(crypto: rustls::ClientConfig) -> quinn::ClientConfig {
    let t = Arc::new(tls::transport_config(tls::DEFAULT_MAX_AUDIO_BITRATE_BPS).unwrap());
    tls::quinn_client(crypto, t).unwrap()
}

/// Ham bağlantı; hata durumunda `None`. 5 s üst sınır.
pub async fn raw_connect(
    ep: &quinn::Endpoint,
    crypto: rustls::ClientConfig,
    to: SocketAddr,
) -> Option<quinn::Connection> {
    let connecting = ep
        .connect_with(client_cfg(crypto), to, tls::SERVER_NAME)
        .ok()?;
    tokio::time::timeout(Duration::from_secs(5), connecting)
        .await
        .ok()?
        .ok()
}

pub fn hello() -> ControlMessage {
    ControlMessage::Hello {
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        capabilities: Capabilities::RECEIVER_REPORT,
    }
}

/// Ham istemci için sabitlenmiş kip kontrol el sıkışması: Hello yaz, Hello oku.
pub async fn raw_pinned_handshake(
    conn: &quinn::Connection,
) -> Option<(quinn::SendStream, quinn::RecvStream)> {
    let (mut send, mut recv) = conn.open_bi().await.ok()?;
    write_msg(&mut send, &hello()).await.ok()?;
    let mut buf = [0u8; MAX_BODY_LEN];
    match tokio::time::timeout(Duration::from_secs(5), read_msg(&mut recv, &mut buf)).await {
        Ok(Ok(ControlMessage::Hello { .. })) => Some((send, recv)),
        _ => None,
    }
}

/// Ses datagramı (yük: `fill` baytı tekrarlı).
pub fn audio(seq: u16, ts: u32, fill: u8, len: usize) -> Vec<u8> {
    let payload = vec![fill; len];
    let mut out = [0u8; MAX_DATAGRAM_LEN];
    let n = encode_audio(AudioFlags::empty(), seq, ts, &payload, &mut out).unwrap();
    out[..n].to_vec()
}

/// Koşul gerçekleşene kadar 5 ms aralıkla bekler.
pub async fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Kapıda bekleyen el sıkışma kalmayana kadar bekler (sınırlı süre). Başarısız el sıkışmanın
/// yuvası sunucu görevinde, istemci hatayı gördükten **sonra** bırakılabilir; testlerdeki
/// tüm istemciler aynı kaynak önekinden (127.0.0.1) geldiği için arada beklenmezse sonraki
/// girişim önek başına 1 sınırıyla (`MAX_PENDING_PER_PREFIX`) `refuse` alabilir (T004-D3).
pub async fn wait_gate_idle(ep: &SvEndpoint, timeout: Duration) -> bool {
    wait_until(timeout, || ep.gate_stats().pending == 0).await
}

/// Sonraki transport olayını bekler.
pub async fn next_event<T: Transport>(t: &mut T, timeout: Duration) -> Option<TransportEvent> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(e) = t.poll_event() {
            return Some(e);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// `Closed` olayını bekler (kontrol olaylarını atlar).
pub async fn wait_closed<T: Transport>(
    t: &mut T,
    timeout: Duration,
) -> Option<(Option<CloseCode>, bool)> {
    let deadline = Instant::now() + timeout;
    loop {
        match t.poll_event() {
            Some(TransportEvent::Closed { code, by_peer }) => return Some((code, by_peer)),
            Some(_) => continue,
            None => {}
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Uygulama kapanış kodu (ham bağlantıda).
pub async fn app_close_code(conn: &quinn::Connection, timeout: Duration) -> Option<u64> {
    match tokio::time::timeout(timeout, conn.closed()).await {
        Ok(quinn::ConnectionError::ApplicationClosed(ac)) => Some(ac.error_code.into_inner()),
        _ => None,
    }
}

/// İki sabitlenmiş uç nokta ve kurulmuş bağlantı (A arar, B dinler).
pub struct PinnedPair {
    pub a: SvEndpoint,
    pub b: SvEndpoint,
    pub ta: QuicTransport,
    pub tb: QuicTransport,
}

pub async fn pinned_pair() -> PinnedPair {
    let a = endpoint(ident());
    let b = endpoint(ident());
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let addr = b.local_addr().unwrap();
    let (ta, acc) = tokio::join!(a.dial_pinned(addr, b.public_key()), async {
        tokio::time::timeout(Duration::from_secs(5), b.accept()).await
    });
    let ta = ta.unwrap();
    let tb = acc.unwrap().unwrap().transport;
    PinnedPair { a, b, ta, tb }
}

/// Sayıları test geçse de CI loguna yazar (libtest yalnızca `print!`/`eprint!` makrolarını
/// yakalar; doğrudan `io::stderr()` yazımı yakalanmaz).
pub fn log_uncaptured(line: &str) {
    use std::io::Write as _;
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(line.as_bytes());
    let _ = e.write_all(b"\n");
    let _ = e.flush();
}

/// Sıralı örneklerden yüzdelik (en yakın sıra).
pub fn percentile(sorted: &[Duration], q: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Anahtar eşitliği (test yardımcıları; ürün kodu `keys_equal` kullanır).
pub fn same(a: &PublicKey, b: &PublicKey) -> bool {
    a.as_bytes() == b.as_bytes()
}
