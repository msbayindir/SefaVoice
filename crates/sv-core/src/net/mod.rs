//! Ağ sözleşmeleri: protokol sürümü, ALPN, exporter etiketleri, tel biçimleri,
//! kapanış kodları ve `Transport` trait'i (ADR-001, ADR-002, ARCHITECTURE §3–4).
//!
//! **Sürümleme:** davet sürümü + ALPN [`ALPN`] + `Hello` sürümü. Ana sürüm
//! ([`PROTOCOL_MAJOR`]) eşleşmezse bağlantı reddedilir; aşağı pazarlık yoktur.
//! Datagram başlığı kendi sürüm alanını taşır ([`datagram::DATAGRAM_VERSION`]);
//! bilinmeyen sürüm/tip ayrıştırıcıda reddedilir.

// Tel biçimleri: dizin/aritmetik panik yolu yok (D11). Alt modüllere de uygulanır.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

pub mod control;
pub mod datagram;
pub mod transport;

/// TLS ALPN tanımlayıcısı. Yalnızca TLS 1.3 ile kullanılır.
pub const ALPN: &[u8] = b"sefavoice/1";

/// Protokol ana sürümü. Eşleşmezse bağlantı reddedilir (aşağı pazarlık yok).
pub const PROTOCOL_MAJOR: u8 = 1;

/// Protokol ikincil sürümü. Yalnızca bilgi amaçlıdır; yetenekler `Hello` bayraklarıyla bildirilir.
/// 1: `KeepLeg` çapraz bacak tekilleştirmesi ([`control::Capabilities::KEEP_LEG`], T010).
/// 2: çalan arama, `CallAccepted` ([`control::Capabilities::RING`], T016-B).
pub const PROTOCOL_MINOR: u8 = 2;

/// Davet kipinde Auth anahtarı türetme etiketi: `K = exporter(label, context = oturum_kimliği, 32 B)`.
pub const EXPORTER_LABEL_PAIR: &[u8] = b"EXPORTER-SefaVoice-pair-v1";

/// SAS kelimeleri türetme etiketi (ARCHITECTURE §4 "Eşleşme").
pub const EXPORTER_LABEL_SAS: &[u8] = b"EXPORTER-SefaVoice-sas-v1";

/// Bağlantı (bacak) kimliği türetme etiketi (ADR-002 Ek A, `KeepLeg`).
pub const EXPORTER_LABEL_LEG: &[u8] = b"EXPORTER-SefaVoice-leg-v1";

/// [`EXPORTER_LABEL_PAIR`] ile türetilen anahtarın uzunluğu.
pub const EXPORTER_KEY_LEN: usize = 32;

/// Oturum kimliği uzunluğu.
pub const SESSION_ID_LEN: usize = 16;

/// Tek kullanımlık davet sırrı uzunluğu.
pub const INVITE_SECRET_LEN: usize = 16;

/// Ed25519 açık anahtar uzunluğu.
pub const PUBLIC_KEY_LEN: usize = 32;

/// HMAC-SHA256 Auth etiketi uzunluğu.
pub const AUTH_TAG_LEN: usize = 32;

/// Bağlantı kimliği uzunluğu (exporter çıktısının ilk baytları).
pub const LEG_ID_LEN: usize = 16;

/// SAS için asgari kelime sayısı.
pub const SAS_MIN_WORDS: usize = 4;

/// SAS kelime listesinin boyu (kelime başına 11 bit).
pub const SAS_WORDLIST_LEN: usize = 2048;

/// Zaman ve sayı sınırları. Değişiklik "sözleşme değişikliği isteği"dir.
pub mod limits {
    /// Davetin varsayılan ömrü (s).
    pub const INVITE_DEFAULT_TTL_SECS: u32 = 5 * 60;
    /// Davetin azami ömrü (s).
    pub const INVITE_MAX_TTL_SECS: u32 = 15 * 60;
    /// Bağlantı kurulduktan sonra Auth için süre (ms); dolunca bağlantı kapatılır.
    pub const AUTH_TIMEOUT_MS: u32 = 5_000;
    /// Kimliği doğrulanmamış, aynı anda bekleyen el sıkışma sayısı üst sınırı.
    pub const MAX_PENDING_HANDSHAKES: u32 = 4;
    /// `KeepLeg` bildirimi için bekleme penceresi (ms); dolunca tüm bacaklar kapatılır.
    pub const KEEP_LEG_WINDOW_MS: u32 = 3_000;
    /// Yol ölünce eşzamanlı arama penceresi (s); sonra "Yeni davet gerekli".
    pub const RECONNECT_WINDOW_SECS: u32 = 60;
    /// Yeniden aramada üstel geri çekilmenin başlangıcı (ms).
    pub const RECONNECT_BACKOFF_MIN_MS: u32 = 500;
    /// Yeniden aramada üstel geri çekilmenin tavanı (ms).
    pub const RECONNECT_BACKOFF_MAX_MS: u32 = 8_000;
    /// QUIC keep-alive aralığı (ms).
    pub const KEEPALIVE_INTERVAL_MS: u32 = 5_000;
    /// QUIC boşta zaman aşımı (ms).
    pub const IDLE_TIMEOUT_MS: u32 = 15_000;
    /// Alıcı raporu aralığı (ms): saniyede bir datagram.
    pub const RECEIVER_REPORT_INTERVAL_MS: u32 = 1_000;
    /// Kontrol stream'inde saniyede izin verilen ortalama mesaj sayısı (token bucket hızı).
    /// Aşım bağlantıyı kapatır ([`super::CloseCode::RateLimited`]).
    pub const CONTROL_MESSAGES_PER_SEC: u32 = 20;
    /// Kontrol stream'i token bucket kapasitesi (anlık patlama).
    pub const CONTROL_MESSAGE_BURST: u32 = 40;
    /// Ses gönderim tamponunun hedef derinliği (frame). quinn `datagram_send_buffer_size`
    /// `N × (yük + 32 B)` olarak ayarlanır (ADR-001 Ek A).
    pub const DATAGRAM_SEND_BUFFER_FRAMES: u32 = 4;
}

/// QUIC uygulama kapanış kodları (`CONNECTION_CLOSE` application error code).
///
/// Sayısal değerler tel sözleşmesidir; değiştirilmez, yalnızca eklenir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloseCode {
    /// Olağan kapanış (`Bye` sonrası).
    Normal,
    /// Çapraz bağlantıda tutulmayan bacak (ADR-002 Ek A).
    DuplicateLeg,
    /// Auth doğrulanamadı.
    AuthFailed,
    /// Auth süresinde gelmedi ([`limits::AUTH_TIMEOUT_MS`]).
    AuthTimeout,
    /// Tel biçimi ya da durum ihlali (bozuk mesaj, beklenmeyen mesaj).
    ProtocolViolation,
    /// Ana protokol sürümü uyuşmuyor.
    VersionMismatch,
    /// Kontrol mesajı hız sınırı aşıldı.
    RateLimited,
    /// Eş meşgul (zaten bir görüşme var; en çok 1 sabitlenmiş eş).
    Busy,
    /// Bu bağlantı, aynı eşle kurulan daha yeni bir bağlantıyla değiştirildi.
    Replaced,
    /// `KeepLeg` penceresi doldu; arama yeniden başlayacak.
    KeepLegTimeout,
}

impl CloseCode {
    /// Tel üzerindeki sayısal değer.
    pub const fn code(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::DuplicateLeg => 1,
            Self::AuthFailed => 2,
            Self::AuthTimeout => 3,
            Self::ProtocolViolation => 4,
            Self::VersionMismatch => 5,
            Self::RateLimited => 6,
            Self::Busy => 7,
            Self::Replaced => 8,
            Self::KeepLegTimeout => 9,
        }
    }

    /// Sayısal değerden çözer; bilinmeyen kod `None`.
    pub const fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            0 => Self::Normal,
            1 => Self::DuplicateLeg,
            2 => Self::AuthFailed,
            3 => Self::AuthTimeout,
            4 => Self::ProtocolViolation,
            5 => Self::VersionMismatch,
            6 => Self::RateLimited,
            7 => Self::Busy,
            8 => Self::Replaced,
            9 => Self::KeepLegTimeout,
            _ => return None,
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    #[test]
    fn close_code_roundtrip_and_unknown() {
        for code in 0..=9u32 {
            let c = CloseCode::from_code(code).unwrap();
            assert_eq!(c.code(), code);
        }
        assert_eq!(CloseCode::from_code(10), None);
        assert_eq!(CloseCode::from_code(u32::MAX), None);
    }

    #[test]
    fn exporter_labels_are_distinct_and_prefixed() {
        let labels = [EXPORTER_LABEL_PAIR, EXPORTER_LABEL_SAS, EXPORTER_LABEL_LEG];
        for (i, a) in labels.iter().enumerate() {
            assert!(a.starts_with(b"EXPORTER-SefaVoice-"));
            for b in labels.iter().skip(i + 1) {
                assert_ne!(a, b);
            }
        }
        assert_eq!(ALPN, b"sefavoice/1");
    }
}
