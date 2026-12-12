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
    /// Yanıt kodu geçersiz: biçim, sağlama, oturum kimliği ya da MAC uymuyor (T010). Hangi
    /// denetimin kaldığı bilerek ayırt edilmez (sınama kâhini yok).
    #[error("net: invalid response code")]
    InvalidResponse,
    /// STUN kapalı: dış adres sorgusu yapılmadı (varsayılan; T010). Hiçbir paket/DNS yok.
    #[error("net: stun disabled")]
    StunDisabled,
    /// STUN sorgusu sonuç vermedi (yanıt yok, geçersiz yanıt ya da çözümlenemeyen sunucu).
    /// Ayrıntı (sunucu adı/adresi) taşınmaz.
    #[error("net: stun query failed")]
    StunFailed,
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
            TransportError::PeerKeyMismatch => Self::PeerKeyMismatch,
            TransportError::RejectedByPeer => Self::RejectedByPeer,
            _ => Self::ConnectFailed,
        }
    }
}

/// `sv-net` hatasının çekirdek sözleşmedeki karşılığı. Kimlik reddi ayrımı
/// ([`NetError::PeerKeyMismatch`] / [`NetError::RejectedByPeer`]) korunur; kapanış ve tel
/// hataları aynen taşınır. Bağlantı kurulamamasına yol açan diğer hatalar
/// [`TransportError::NotConnected`] olur (ayrıntı `NetError`'da kalır).
impl From<NetError> for TransportError {
    fn from(e: NetError) -> Self {
        match e {
            NetError::PeerKeyMismatch => Self::PeerKeyMismatch,
            NetError::RejectedByPeer => Self::RejectedByPeer,
            NetError::Closed(code) => Self::Closed(code),
            NetError::Wire(w) => Self::Wire(w),
            NetError::EndpointClosed => Self::Closed(None),
            NetError::Crypto
            | NetError::Config
            | NetError::Io(_)
            | NetError::ConnectFailed
            | NetError::Timeout
            | NetError::ProtocolViolation
            | NetError::VersionMismatch
            | NetError::AuthRejected(_)
            | NetError::InvalidInvite
            | NetError::InviteExpired
            | NetError::InvalidResponse
            | NetError::StunDisabled
            | NetError::StunFailed => Self::NotConnected,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// Kimlik reddi ayrımı çekirdek sözleşmeye gidip dönerken kaybolmaz.
    #[test]
    fn identity_rejections_round_trip_through_core() {
        for e in [NetError::PeerKeyMismatch, NetError::RejectedByPeer] {
            let core = TransportError::from(e);
            assert_eq!(NetError::from(core), e);
        }
        assert_eq!(
            TransportError::from(NetError::PeerKeyMismatch),
            TransportError::PeerKeyMismatch
        );
        assert_eq!(
            TransportError::from(NetError::RejectedByPeer),
            TransportError::RejectedByPeer
        );
        assert_ne!(
            TransportError::from(NetError::PeerKeyMismatch),
            TransportError::from(NetError::RejectedByPeer)
        );
    }

    #[test]
    fn close_and_wire_errors_are_carried_unchanged() {
        let c = Some(CloseCode::AuthTimeout);
        assert_eq!(
            TransportError::from(NetError::Closed(c)),
            TransportError::Closed(c)
        );
        assert_eq!(
            NetError::from(TransportError::Closed(c)),
            NetError::Closed(c)
        );
        let w = WireError::TrailingBytes;
        assert_eq!(
            TransportError::from(NetError::Wire(w)),
            TransportError::Wire(w)
        );
        assert_eq!(NetError::from(TransportError::Wire(w)), NetError::Wire(w));
        assert_eq!(
            TransportError::from(NetError::Timeout),
            TransportError::NotConnected
        );
    }
}
