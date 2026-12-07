//! `sv-net` hata tipleri. Mesajlar adres, anahtar, sır ya da davet içeriği taşımaz.

use sv_core::error::{TransportError, WireError};
use sv_core::net::CloseCode;
use sv_core::net::control::AuthResultCode;

/// `sv-net` işlemlerinin hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NetError {
    /// Kriptografik ilkel başarısız oldu (RNG, anahtar yükleme, exporter).
    #[error("net: crypto failure")]
    Crypto,
    /// TLS/QUIC yapılandırması kurulamadı.
    #[error("net: configuration error")]
    Config,
    /// Soket hatası (yalnızca tür; adres yazılmaz).
    #[error("net: io error ({0:?})")]
    Io(std::io::ErrorKind),
    /// Bağlantı kurulamadı ya da el sıkışma başarısız (TLS reddi, zaman aşımı…).
    #[error("net: connect failed")]
    ConnectFailed,
    /// Bağlantı kapandı.
    #[error("net: connection closed")]
    Closed(Option<CloseCode>),
    /// Süre doldu (el sıkışma, Hello ya da Auth).
    #[error("net: timed out")]
    Timeout,
    /// Tel biçimi hatası.
    #[error("net: {0}")]
    Wire(WireError),
    /// Eş protokolü ihlal etti.
    #[error("net: protocol violation")]
    ProtocolViolation,
    /// Ana protokol sürümü uyuşmuyor.
    #[error("net: protocol version mismatch")]
    VersionMismatch,
    /// Host Auth'u reddetti (ör. davet zaten kullanılmış → UI'da açık hata).
    #[error("net: auth rejected ({0:?})")]
    AuthRejected(AuthResultCode),
    /// Davet metni geçersiz (biçim, sağlama, sürüm).
    #[error("net: invalid invite")]
    InvalidInvite,
    /// Davetin süresi dolmuş.
    #[error("net: invite expired")]
    InviteExpired,
    /// Endpoint kapalı.
    #[error("net: endpoint closed")]
    EndpointClosed,
    /// Karşı uç beklenen (sabitlenmiş ya da davetteki host) anahtarı sunmadı: **yerel**
    /// doğrulayıcı TLS'i reddetti. Yanlış adres, başka bir uygulama ya da araya giren.
    #[error("net: peer key mismatch")]
    PeerKeyMismatch,
    /// Eş **bizim** anahtarımızı TLS düzeyinde reddetti (ya da TLS sonrası sınıflandırmada
    /// tanımadı). Davet kipinde bu, davetin artık açık olmadığı anlamına gelir; host bu
    /// noktada daveti hiç değerlendirmediğinden şu nedenler **ayırt edilemez**: kullanılmış ve
    /// aynı-anahtar penceresi dolmuş, süresi dolmuş, iptal edilmiş, host uygulaması yeniden
    /// başlamış (davet yalnızca bellekte). Sabitlenmiş kipte: eş bizi sabitlememiş/unutmuş.
    #[error("net: rejected by peer")]
    RejectedByPeer,
}

impl From<WireError> for NetError {
    fn from(e: WireError) -> Self {
        Self::Wire(e)
    }
}

impl From<TransportError> for NetError {
    fn from(e: TransportError) -> Self {
        match e {
            TransportError::Closed(code) => Self::Closed(code),
            TransportError::Wire(w) => Self::Wire(w),
            _ => Self::ConnectFailed,
        }
    }
}
