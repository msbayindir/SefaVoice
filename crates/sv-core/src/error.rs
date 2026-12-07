//! Crate'ler arası yapılandırılmış hata tipleri (ADR-010).
//!
//! Hiçbir hata metni ağdan gelen içeriği, sırrı, anahtarı ya da IP adresini taşımaz;
//! yalnızca sabit kod ve sayısal sınır bilgisi içerir.

use core::fmt;

use crate::net::CloseCode;

/// Tel biçimi (datagram başlığı, kontrol mesajı) kodlama/çözme hatası.
///
/// Ayrıştırıcılar panik üretmez; her geçersiz girdi bu tiplerden biriyle reddedilir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WireError {
    /// Girdi, beklenen asgari uzunluktan kısa.
    TooShort,
    /// Girdi ya da alan, izin verilen azami uzunluğu aşıyor.
    TooLong,
    /// Desteklenmeyen tel biçimi sürümü (değer yalnızca sürüm numarasıdır).
    UnsupportedVersion(u8),
    /// Bilinmeyen datagram ya da kontrol mesajı tipi.
    UnknownKind(u8),
    /// Ayrılmış (tanımsız) bayrak bitleri sıfır değil.
    ReservedBitsSet,
    /// Bir alan izin verilen aralığın dışında.
    InvalidField,
    /// Mesaj gövdesinden sonra fazladan bayt var.
    TrailingBytes,
    /// Kodlama için verilen çıktı tamponu yetersiz.
    BufferTooSmall,
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => f.write_str("wire: input too short"),
            Self::TooLong => f.write_str("wire: input too long"),
            Self::UnsupportedVersion(v) => write!(f, "wire: unsupported version {v}"),
            Self::UnknownKind(k) => write!(f, "wire: unknown kind {k}"),
            Self::ReservedBitsSet => f.write_str("wire: reserved bits set"),
            Self::InvalidField => f.write_str("wire: field out of range"),
            Self::TrailingBytes => f.write_str("wire: trailing bytes"),
            Self::BufferTooSmall => f.write_str("wire: output buffer too small"),
        }
    }
}

impl std::error::Error for WireError {}

/// Ses G/Ç hatası (`AudioBackend`, `AudioStream`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AudioError {
    /// İstenen cihaz bulunamadı.
    DeviceNotFound,
    /// Cihaz kayboldu ya da geçersizleşti (ör. çıkarıldı); akış yeniden açılmalı.
    DeviceLost,
    /// Cihazın karışım biçimi desteklenmiyor.
    FormatUnsupported,
    /// Cihaz başka bir uygulama tarafından kullanılıyor.
    DeviceBusy,
    /// Akış zaten durdurulmuş.
    StreamStopped,
    /// Arka uç (COM/WASAPI) hata kodu; ham `HRESULT` değeri.
    Backend(i32),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceNotFound => f.write_str("audio: device not found"),
            Self::DeviceLost => f.write_str("audio: device lost"),
            Self::FormatUnsupported => f.write_str("audio: device format unsupported"),
            Self::DeviceBusy => f.write_str("audio: device busy"),
            Self::StreamStopped => f.write_str("audio: stream stopped"),
            Self::Backend(code) => write!(f, "audio: backend error 0x{code:08X}"),
        }
    }
}

impl std::error::Error for AudioError {}

/// Codec hatası (`EncoderControl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CodecError {
    /// Bitrate izin verilen aralığın dışında.
    BitrateOutOfRange,
    /// `packet_loss_perc` 0..=100 dışında.
    LossPercentOutOfRange,
    /// FEC açık ama `packet_loss_perc` sıfır: libopus 1.6.1 hiç LBRR üretmez (ADR-004 Ek A).
    FecWithoutLossEstimate,
    /// Paket uzunluğu sınır dışı (Opus yükü ≤ 1275 B).
    PacketTooLarge,
    /// Arka uç (libopus) hata kodu.
    Backend(i32),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BitrateOutOfRange => f.write_str("codec: bitrate out of range"),
            Self::LossPercentOutOfRange => f.write_str("codec: packet loss percent out of range"),
            Self::FecWithoutLossEstimate => {
                f.write_str("codec: FEC enabled with zero packet loss estimate")
            }
            Self::PacketTooLarge => f.write_str("codec: packet too large"),
            Self::Backend(code) => write!(f, "codec: backend error {code}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// `Transport` hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TransportError {
    /// Bağlantı henüz kurulmadı ya da doğrulanmadı.
    NotConnected,
    /// Bağlantı kapandı; biliniyorsa kapanış kodu.
    Closed(Option<CloseCode>),
    /// Sınırlı kontrol gönderim kuyruğu dolu (asla büyütülmez).
    ControlQueueFull,
    /// Mesaj tel biçimi sınırını aşıyor ya da kodlanamıyor.
    Wire(WireError),
    /// Karşı uç beklenen (sabitlenmiş ya da davetteki host) anahtarı sunmadı; **yerel**
    /// doğrulama reddetti (yanlış adres, başka uygulama ya da araya giren). Hangi anahtarın
    /// geldiği taşınmaz.
    PeerKeyMismatch,
    /// Eş **bizim** anahtarımızı reddetti (davet kipinde: davet artık açık değil; sabitlenmiş
    /// kipte: eş bizi sabitlememiş/unutmuş). Nedenler ayırt edilemez; ayrıntı taşınmaz.
    RejectedByPeer,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => f.write_str("transport: not connected"),
            Self::Closed(Some(code)) => write!(f, "transport: closed ({})", code.code()),
            Self::Closed(None) => f.write_str("transport: closed"),
            Self::ControlQueueFull => f.write_str("transport: control queue full"),
            Self::Wire(e) => write!(f, "transport: {e}"),
            Self::PeerKeyMismatch => f.write_str("transport: peer key mismatch"),
            Self::RejectedByPeer => f.write_str("transport: rejected by peer"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<WireError> for TransportError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}

/// Ayar dosyası hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SettingsError {
    /// Dosya bu sürümden daha yeni bir şema sürümüyle yazılmış (değer: dosyadaki sürüm).
    UnsupportedVersion(u32),
    /// Bir alan geçersiz (değer: alan adı; içerik değil).
    InvalidField(&'static str),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "settings: unsupported version {v}"),
            Self::InvalidField(name) => write!(f, "settings: invalid field `{name}`"),
        }
    }
}

impl std::error::Error for SettingsError {}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// Kimlik reddi ayrımı sabit metinlerdir: anahtar, adres ya da sayı taşımaz.
    #[test]
    fn transport_identity_errors_are_fixed_text() {
        let cases = [
            (
                TransportError::PeerKeyMismatch,
                "transport: peer key mismatch",
            ),
            (
                TransportError::RejectedByPeer,
                "transport: rejected by peer",
            ),
        ];
        for (e, text) in cases {
            assert_eq!(e.to_string(), text);
            let dbg = format!("{e:?}");
            assert!(!dbg.chars().any(|c| c.is_ascii_digit()), "{dbg}");
        }
        assert_ne!(
            TransportError::PeerKeyMismatch,
            TransportError::RejectedByPeer
        );
    }
}
