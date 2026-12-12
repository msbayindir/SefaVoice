//! rustls yapılandırması: TLS 1.3, ALPN, 0-RTT/bilet kapalı, açık `CryptoProvider`. Sahibi: T004.
//!
//! - **Sağlayıcı (ADR-001 Ek A kararı):** tek yardımcıda ([`crypto_provider`]) gerekçeli
//!   `#[allow(deprecated)]` ile ring `default_provider()` alınır, ardından şifre takımları
//!   yalnızca TLS 1.3'e, anahtar değişimi yalnızca X25519'a, imza doğrulama yalnızca
//!   Ed25519'a daraltılır ve `builder_with_provider` ile açıkça verilir.
//! - Yalnızca TLS 1.3; ALPN `sefavoice/1` zorunlu; RFC 7250 ham açık anahtar.
//! - **Sunucu:** `max_early_data_size = 0`, `send_tls13_tickets = 0`, oturum depolama yok.
//!   quinn'in hazır `ServerConfig::with_single_cert` yolu kullanılmaz (0-RTT açık gelir).
//! - **İstemci:** `enable_early_data = false`, `Resumption::disabled()`.
//! - quinn `TransportConfig`: keep-alive 5 s, boşta 15 s, `max_concurrent_bidi_streams = 1`,
//!   uni = 0, küçük pencereler, küçük datagram alım tamponu, gönderim tamponu
//!   `N × (yük + 32 B)`, ses için tabanı olan tıkanıklık denetleyicisi.

use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::CertificateDer;
use rustls::sign::CertifiedKey;
use rustls::{SignatureScheme, SupportedCipherSuite};
use sv_core::net::datagram::{HEADER_LEN, MAX_DATAGRAM_LEN};
use sv_core::net::{ALPN, limits};
use sv_core::redact::PublicKey;

use crate::congestion::AudioFloorFactory;
use crate::error::NetError;
use crate::identity::Identity;
use crate::verifier::{PeerVerifier, ServerTrust};

/// TLS'te kullanılan sabit sunucu adı (doğrulayıcı adı yok sayar; SNI olarak gider).
pub const SERVER_NAME: &str = "sefavoice";

/// İmza doğrulama: yalnızca Ed25519 (rustls-webpki ring algoritması).
pub const ED25519_ONLY: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[webpki::ring::ED25519],
    mapping: &[(SignatureScheme::ED25519, &[webpki::ring::ED25519])],
};

/// quinn datagram tamponu muhasebesinde datagram başına ek yük (B), `size_of::<Datagram>()`
/// (ADR-001 Ek A, S2'de çalışma zamanında ölçüldü).
pub const DATAGRAM_BUFFER_OVERHEAD: usize = 32;

/// Gönderim tamponu hesabında varsayılan azami ses bitrate'i (Kalite profili, ADR-004).
pub const DEFAULT_MAX_AUDIO_BITRATE_BPS: u32 = 64_000;

/// Kontrol stream'i alım penceresi (B): birkaç tam kontrol çerçevesi.
pub const STREAM_RECEIVE_WINDOW: u32 = 8 * 1024;
/// Bağlantı alım penceresi (B).
pub const CONNECTION_RECEIVE_WINDOW: u32 = 16 * 1024;
/// Bağlantı gönderim penceresi (B).
pub const CONNECTION_SEND_WINDOW: u64 = 16 * 1024;
/// Datagram alım tamponu (B): ~12 azami boy datagram.
pub const DATAGRAM_RECEIVE_BUFFER: usize = 16 * 1024;
/// quinn'in bekletebileceği doğrulanmamış `Incoming` sayısı.
pub const SERVER_MAX_INCOMING: usize = 16;
/// `Incoming` başına tamponlanan bayt.
pub const SERVER_INCOMING_BUFFER: u64 = 8 * 1024;
/// Tüm `Incoming`'ler için toplam tampon (B).
pub const SERVER_INCOMING_BUFFER_TOTAL: u64 = 64 * 1024;

/// Ring sağlayıcısının daraltılmış kopyası: TLS 1.3 takımları, X25519, Ed25519 doğrulama.
///
/// **Gerekçeli `#[allow(deprecated)]` (ADR-001 Ek A kararı):** rustls 0.23.48
/// `crypto::ring::default_provider`'ı "post-quantum desteği yok" diye deprecated işaretledi.
/// `aws-lc-rs`'e geçilmez (cmake/NASM derleme yükü); ring'in `SecureRandom`/`KeyProvider`
/// tipleri özel olduğundan sağlayıcıyı sıfırdan kurmak yapıştırıcı kod gerektirir. Uyarı
/// yalnızca bu tek çağrıda bastırılır; ardından sağlayıcı daraltılır.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    #[allow(deprecated)]
    let base = rustls::crypto::ring::default_provider();
    let cipher_suites: Vec<SupportedCipherSuite> = base
        .cipher_suites
        .into_iter()
        .filter(|s| matches!(s, SupportedCipherSuite::Tls13(_)))
        .collect();
    Arc::new(CryptoProvider {
        cipher_suites,
        kx_groups: vec![rustls::crypto::ring::kx_group::X25519],
        signature_verification_algorithms: ED25519_ONLY,
        ..base
    })
}

fn certified_key(identity: &Identity) -> Result<Arc<CertifiedKey>, NetError> {
    Ok(Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(identity.spki().to_vec())],
        identity.signing_key()?,
    )))
}

/// Sunucu (dinleyen) rustls yapılandırması.
pub fn server_crypto(
    identity: &Identity,
    trust: Arc<ServerTrust>,
) -> Result<rustls::ServerConfig, NetError> {
    server_crypto_with_key(certified_key(identity)?, trust, ALPN)
}

/// Sunucu yapılandırması, verilen sertifikalı anahtarla (testlerde kurcalanmış anahtar için).
pub fn server_crypto_with_key(
    key: Arc<CertifiedKey>,
    trust: Arc<ServerTrust>,
    alpn: &[u8],
) -> Result<rustls::ServerConfig, NetError> {
    let mut cfg = rustls::ServerConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| NetError::Config)?
        .with_client_cert_verifier(Arc::new(PeerVerifier::server(trust)))
        .with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(key),
        ));
    cfg.alpn_protocols = vec![alpn.to_vec()];
    cfg.max_early_data_size = 0;
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    cfg.ignore_client_order = false;
    Ok(cfg)
}

/// İstemci (arayan) rustls yapılandırması: sunucu anahtarı `expected_server`'a sabitli.
pub fn client_crypto(
    identity: &Identity,
    expected_server: PublicKey,
) -> Result<rustls::ClientConfig, NetError> {
    client_crypto_with_key(certified_key(identity)?, expected_server, ALPN)
}

/// İstemci yapılandırması, verilen sertifikalı anahtar ve ALPN ile (negatif testler için).
pub fn client_crypto_with_key(
    key: Arc<CertifiedKey>,
    expected_server: PublicKey,
    alpn: &[u8],
) -> Result<rustls::ClientConfig, NetError> {
    let mut cfg = rustls::ClientConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| NetError::Config)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PeerVerifier::client(expected_server)))
        .with_client_cert_resolver(Arc::new(
            rustls::client::AlwaysResolvesClientRawPublicKeys::new(key),
        ));
    cfg.alpn_protocols = vec![alpn.to_vec()];
    cfg.enable_early_data = false;
    cfg.resumption = rustls::client::Resumption::disabled();
    cfg.enable_sni = false;
    Ok(cfg)
}

/// Ses datagramı gönderim tamponu (B): `frames × (yük + 32 B)`, yük = azami bitrate'teki
/// 20 ms Opus paketi + 8 B başlık (ADR-001 Ek A). Çok yüksek bitrate'te azami datagrama sığar.
pub fn datagram_send_buffer_bytes(frames: u32, max_audio_bitrate_bps: u32) -> usize {
    let payload = usize::try_from(max_audio_bitrate_bps / 8 / 50).unwrap_or(MAX_DATAGRAM_LEN);
    let datagram = payload.saturating_add(HEADER_LEN).min(MAX_DATAGRAM_LEN);
    let frames = usize::try_from(frames.max(1)).unwrap_or(1);
    frames.saturating_mul(datagram.saturating_add(DATAGRAM_BUFFER_OVERHEAD))
}

/// Ürün `TransportConfig`'i.
pub fn transport_config(max_audio_bitrate_bps: u32) -> Result<quinn::TransportConfig, NetError> {
    transport_config_with(
        max_audio_bitrate_bps,
        Duration::from_millis(u64::from(limits::KEEPALIVE_INTERVAL_MS)),
        Duration::from_millis(u64::from(limits::IDLE_TIMEOUT_MS)),
    )
}

/// `TransportConfig`, keep-alive ve boşta zaman aşımı verilerek (testler kısaltır).
/// `keepalive >= idle` ise [`NetError::Config`].
pub fn transport_config_with(
    max_audio_bitrate_bps: u32,
    keepalive: Duration,
    idle: Duration,
) -> Result<quinn::TransportConfig, NetError> {
    if keepalive >= idle {
        return Err(NetError::Config);
    }
    let mut t = quinn::TransportConfig::default();
    t.max_concurrent_bidi_streams(quinn::VarInt::from_u32(1))
        .max_concurrent_uni_streams(quinn::VarInt::from_u32(0))
        .stream_receive_window(quinn::VarInt::from_u32(STREAM_RECEIVE_WINDOW))
        .receive_window(quinn::VarInt::from_u32(CONNECTION_RECEIVE_WINDOW))
        .send_window(CONNECTION_SEND_WINDOW)
        .keep_alive_interval(Some(keepalive))
        .max_idle_timeout(Some(
            quinn::IdleTimeout::try_from(idle).map_err(|_| NetError::Config)?,
        ))
        .datagram_receive_buffer_size(Some(DATAGRAM_RECEIVE_BUFFER))
        .datagram_send_buffer_size(datagram_send_buffer_bytes(
            limits::DATAGRAM_SEND_BUFFER_FRAMES,
            max_audio_bitrate_bps,
        ))
        .congestion_controller_factory(Arc::new(AudioFloorFactory::default()));
    Ok(t)
}

/// quinn sunucu yapılandırması (ön-yetki sınırlarıyla).
pub fn quinn_server(
    crypto: rustls::ServerConfig,
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ServerConfig, NetError> {
    let q =
        quinn::crypto::rustls::QuicServerConfig::try_from(crypto).map_err(|_| NetError::Config)?;
    let mut s = quinn::ServerConfig::with_crypto(Arc::new(q));
    s.transport_config(transport)
        .max_incoming(SERVER_MAX_INCOMING)
        .incoming_buffer_size(SERVER_INCOMING_BUFFER)
        .incoming_buffer_size_total(SERVER_INCOMING_BUFFER_TOTAL)
        .retry_token_lifetime(Duration::from_secs(15));
    Ok(s)
}

/// quinn istemci yapılandırması.
pub fn quinn_client(
    crypto: rustls::ClientConfig,
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ClientConfig, NetError> {
    let q =
        quinn::crypto::rustls::QuicClientConfig::try_from(crypto).map_err(|_| NetError::Config)?;
    let mut c = quinn::ClientConfig::new(Arc::new(q));
    c.transport_config(transport);
    Ok(c)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn provider_is_narrowed() {
        let p = crypto_provider();
        assert!(!p.cipher_suites.is_empty());
        assert!(
            p.cipher_suites
                .iter()
                .all(|s| matches!(s, SupportedCipherSuite::Tls13(_)))
        );
        assert_eq!(p.kx_groups.len(), 1);
        assert_eq!(p.kx_groups[0].name(), rustls::NamedGroup::X25519);
        assert_eq!(p.signature_verification_algorithms.all.len(), 1);
        assert_eq!(
            p.signature_verification_algorithms.mapping[0].0,
            SignatureScheme::ED25519
        );
    }

    #[test]
    fn hardened_configs() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let s = server_crypto(&a, Arc::new(ServerTrust::new())).unwrap();
        assert_eq!(s.max_early_data_size, 0);
        assert_eq!(s.send_tls13_tickets, 0);
        assert_eq!(s.alpn_protocols, vec![ALPN.to_vec()]);
        let c = client_crypto(&b, a.public_key()).unwrap();
        assert!(!c.enable_early_data);
        assert_eq!(c.alpn_protocols, vec![ALPN.to_vec()]);
        let t = Arc::new(transport_config(DEFAULT_MAX_AUDIO_BITRATE_BPS).unwrap());
        quinn_server(s, t.clone()).unwrap();
        quinn_client(c, t).unwrap();
    }

    #[test]
    fn send_buffer_sizing() {
        // 64 kbps: 160 B yük + 8 B başlık = 168 B; 4 frame × (168 + 32) = 800 B.
        assert_eq!(datagram_send_buffer_bytes(4, 64_000), 800);
        assert_eq!(datagram_send_buffer_bytes(3, 32_000), 3 * (80 + 8 + 32));
        // Azami bitrate: datagram sınırına kırpılır.
        assert_eq!(
            datagram_send_buffer_bytes(4, 510_000),
            4 * (1275 + 8 + 32).min(MAX_DATAGRAM_LEN + 32)
        );
        assert_eq!(datagram_send_buffer_bytes(0, 64_000), 200);
    }
}
