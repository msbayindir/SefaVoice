//! Kontrol stream'i mesajları (ARCHITECTURE §3, ADR-002 Ek A).
//!
//! **Çerçeve:** 2 B büyük endian uzunluk öneki + gövde. Gövde 1..=[`MAX_BODY_LEN`] B'tır;
//! uzunluk **bellek ayırmadan önce** [`body_len_from_prefix`] ile denetlenir, aşım
//! bağlantıyı kapatır ([`super::CloseCode::ProtocolViolation`]). Mesaj hızı
//! [`super::limits::CONTROL_MESSAGES_PER_SEC`] ile sınırlıdır (uygulama: T004).
//!
//! **Gövde:** ilk bayt mesaj tipi, ardından sabit düzenli alanlar (büyük endian).
//! Bilinmeyen tip, ayrılmış bit, aralık dışı alan ve fazladan bayt reddedilir.
//!
//! **Bilinmeyen tip ve ileri uyumluluk:** ayrıştırıcı bilinmeyen tipi
//! [`WireError::UnknownKind`] ile reddeder; oturum katmanı bunu tel ihlali sayar ve
//! bağlantıyı [`super::CloseCode::ProtocolViolation`] ile kapatır (yok sayma yoktur). Bu
//! yüzden protokol v1'e sonradan eklenen her yeni tip **yalnızca** eş `Hello`'da ilgili
//! [`Capabilities`] bitini bildirdiyse gönderilir; biti bildirmeyen eşe asla gönderilmez.
//! Aşağıdaki tablo v1 taban kümesidir ve yetenek biti gerektirmez; tek istisna kullanım
//! kuralıdır: `KeepLeg` ile tekilleştirme yalnız iki uç da [`Capabilities::KEEP_LEG`]
//! bildirdiyse uygulanır (v1.0 eşi ayrıştırır ama göndermez/beklemez).
//!
//! | Tip | Mesaj | Gövde (tip baytından sonra) |
//! |---|---|---|
//! | 0x01 | `Hello` | ana sürüm u8, ikincil sürüm u8, yetenekler u32 |
//! | 0x02 | `Auth` | HMAC-SHA256 etiketi 32 B |
//! | 0x03 | `AuthResult` (Auth yanıtı) | kod u8 ([`AuthResultCode`]) |
//! | 0x04 | `MediaState` (mute/deafen) | bit0 susturuldu, bit1 sağırlaştırıldı |
//! | 0x05 | `NsState` (NS bayrağı) | bit0 NS uygulanıyor |
//! | 0x06 | `CandidateUpdate` | sayı u8 (≤ [`MAX_CANDIDATES`]) + adaylar (aile 4/6, adres 4/16 B, port u16 ≠ 0; bkz. [`Candidate::new`]) |
//! | 0x07 | `BitrateHint` | azami bitrate u32 (bps) |
//! | 0x08 | `KeepLeg` | bağlantı kimliği 16 B |
//! | 0x09 | `Bye` | neden u8 ([`ByeReason`]) |
//! | 0x0A | `SasConfirmed` | gövde yok |
//! | 0x0B | `CallAccepted` | gövde yok (v1.2; yalnız iki uç da [`Capabilities::RING`] bildirdiyse) |
//!
//! İki yönlü davet akışındaki **yanıt kodu** (kullanıcının host'a ilettiği kısa metin)
//! bu tabloda yoktur ve kontrol stream'inde taşınmaz: kullanıcıdan kullanıcıya metindir
//! (`SVR1` + base32; biçim `sv_net::invite::ResponseCode`, T010). Host yanıt kodunu kabul
//! edince katılımcıyı arar; o bağlantıda katılımcı (sunucu rolünde) `Auth` gönderir, host
//! `AuthResult` yazar — tel iletileri değişmez. `AuthResult` yalnızca host'un Auth kararını
//! taşır.
//!
//! Alıcı raporu kontrol mesajı değil, datagramdır (bkz. [`super::datagram`]).
//!
//! ```
//! use sv_core::net::control::{body_len_from_prefix, ControlMessage, MAX_FRAME_LEN};
//!
//! let msg = ControlMessage::MediaState { muted: true, deafened: false };
//! let mut frame = [0u8; MAX_FRAME_LEN];
//! let n = msg.encode_frame(&mut frame).unwrap();
//! let body_len = body_len_from_prefix([frame[0], frame[1]]).unwrap();
//! assert_eq!(body_len + 2, n);
//! let back = ControlMessage::decode_body(&frame[2..n]).unwrap();
//! assert!(matches!(back, ControlMessage::MediaState { muted: true, deafened: false }));
//! ```

// Tel ayrıştırıcısı: dizin/aritmetik panik yolu yok (D11).
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use core::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::error::WireError;
use crate::net::{AUTH_TAG_LEN, LEG_ID_LEN};
use crate::pipeline::EncoderParams;
use crate::redact::{AuthTag, LegId, PeerAddr};

/// Uzunluk önekinin boyu (B).
pub const FRAME_PREFIX_LEN: usize = 2;

/// Gövdenin azami boyu (B): ≤ 1 KiB/mesaj.
pub const MAX_BODY_LEN: usize = 1024;

/// Önek dahil azami çerçeve boyu (B).
pub const MAX_FRAME_LEN: usize = FRAME_PREFIX_LEN + MAX_BODY_LEN;

/// `CandidateUpdate` içindeki azami aday sayısı.
pub const MAX_CANDIDATES: usize = 8;

/// Uzunluk önekini çözer ve sınırı denetler. Okuyucu bu değerden önce bellek ayırmaz.
pub fn body_len_from_prefix(prefix: [u8; FRAME_PREFIX_LEN]) -> Result<usize, WireError> {
    let len = usize::from(u16::from_be_bytes(prefix));
    if len == 0 {
        Err(WireError::TooShort)
    } else if len > MAX_BODY_LEN {
        Err(WireError::TooLong)
    } else {
        Ok(len)
    }
}

/// `Hello` yetenek bitleri. Bilinmeyen bitler korunur ve yok sayılır (ileri uyumluluk);
/// uyumsuzluk yalnızca ana sürümle ifade edilir.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Capabilities(u32);

impl Capabilities {
    /// Alıcı raporu datagramı gönderir/anlar.
    pub const RECEIVER_REPORT: Self = Self(1);
    /// Opus FEC gönderebilir.
    pub const FEC: Self = Self(1 << 1);
    /// Opus DTX gönderebilir.
    pub const DTX: Self = Self(1 << 2);
    /// Çapraz bacak tekilleştirmesini `KeepLeg` ile yapar (ADR-002 Ek A; v1.1, T010).
    /// Biti bildirmeyen eş (v1.0) `KeepLeg` göndermez ve beklemez: iki uç da biti
    /// bildirmedikçe oturum tek bacak kuralına (T006) düşer. Eski eşler bilinmeyen biti
    /// korur ve yok sayar; tel biçimi değişmez.
    pub const KEEP_LEG: Self = Self(1 << 3);
    /// Arama çalar (T016-B; v1.2): sabitlenmiş eşle kurulan bağlantıda ses, iki taraf da
    /// [`ControlMessage::CallAccepted`] gönderene kadar başlamaz. Biti bildirmeyen eş (v1.1
    /// ve öncesi) `CallAccepted` almaz ve göndermez: iki uç da biti bildirmedikçe bugünkü
    /// kural (bağlantı kurulunca ses) geçerlidir.
    pub const RING: Self = Self(1 << 4);
    /// Bu sürümün tanıdığı tüm bitler.
    pub const KNOWN: Self = Self(0b1_1111);

    /// Ham değerden oluşturur (tüm bitler korunur).
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Ham değer.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// `other`'daki tüm bitler mevcut mu.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// İki kümenin birleşimi.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl fmt::Debug for Capabilities {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Capabilities({:#x})", self.0)
    }
}

/// `AuthResult` mesajının (Auth yanıtı) kodu: host'un Auth kararı. İki yönlü davet
/// akışının "yanıt kodu" bu tip değildir (T010). Katılımcı, TLS el sıkışmasının
/// bitmesini doğrulama saymaz; bu yanıtı bekler (ADR-001 Ek A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuthResultCode {
    /// Auth kabul edildi; eş geçici (SAS onayı bekleniyor).
    Accepted,
    /// Davet başka bir katılımcı anahtarına bağlanmış ("davet zaten kullanılmış").
    InviteAlreadyUsed,
    /// Davet süresi dolmuş.
    InviteExpired,
    /// Davet artık geçerli değil: host iptal etmiş ya da host'ta etkin davet kalmamış
    /// (kaldırılmış/tüketilmiş). Süre dolması [`AuthResultCode::InviteExpired`], başka
    /// anahtara bağlanmış olması [`AuthResultCode::InviteAlreadyUsed`] ile ayrı bildirilir.
    /// Hatalı Auth denemeleri daveti **yakmaz**; hata sayısıyla iptal yoktur (SECURITY §4).
    InviteRevoked,
    /// MAC doğrulanamadı.
    AuthFailed,
    /// Ana protokol sürümü uyuşmuyor.
    VersionMismatch,
    /// Host meşgul (etkin görüşme var).
    Busy,
}

impl AuthResultCode {
    /// Tel üzerindeki kod.
    pub const fn code(self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::InviteAlreadyUsed => 1,
            Self::InviteExpired => 2,
            Self::InviteRevoked => 3,
            Self::AuthFailed => 4,
            Self::VersionMismatch => 5,
            Self::Busy => 6,
        }
    }

    /// Koddan çözer; bilinmeyen kod `None`.
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Accepted,
            1 => Self::InviteAlreadyUsed,
            2 => Self::InviteExpired,
            3 => Self::InviteRevoked,
            4 => Self::AuthFailed,
            5 => Self::VersionMismatch,
            6 => Self::Busy,
            _ => return None,
        })
    }
}

/// `Bye` nedeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByeReason {
    /// Kullanıcı görüşmeyi kapattı.
    Hangup,
    /// Uygulama kapanıyor.
    Shutdown,
    /// Kullanıcı "Eşi unut" dedi.
    PeerForgotten,
    /// Kullanıcı "Kimliğimi yenile" dedi.
    IdentityRenewed,
    /// Kullanıcı SAS kelimelerini reddetti ("kelimeler farklı"); geçici bağlantı iz
    /// bırakmadan kapanır (ARCHITECTURE §4 "Eşleşme", T006). Karşı taraf UI'da
    /// "kardeşin kelimeleri onaylamadı" gösterebilir.
    SasRejected,
    /// T016-B: aranan taraf çalan aramayı reddetti. Yalnız [`Capabilities::RING`] bildiren
    /// eşe gönderilir.
    CallRejected,
    /// T016-B: çalan arama süresinde (45 s) yanıtlanmadı. Yalnız [`Capabilities::RING`]
    /// bildiren eşe gönderilir.
    NoAnswer,
}

impl ByeReason {
    /// Tel üzerindeki kod.
    pub const fn code(self) -> u8 {
        match self {
            Self::Hangup => 0,
            Self::Shutdown => 1,
            Self::PeerForgotten => 2,
            Self::IdentityRenewed => 3,
            Self::SasRejected => 4,
            Self::CallRejected => 5,
            Self::NoAnswer => 6,
        }
    }

    /// Koddan çözer; bilinmeyen kod `None`.
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Hangup,
            1 => Self::Shutdown,
            2 => Self::PeerForgotten,
            3 => Self::IdentityRenewed,
            4 => Self::SasRejected,
            5 => Self::CallRejected,
            6 => Self::NoAnswer,
            _ => return None,
        })
    }
}

/// Tek bir adres adayı (IPv4 ya da IPv6 + port). Sıkıştırılmış saklanır; `Debug` IP basmaz.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Candidate {
    octets: [u8; 16],
    port: u16,
    v6: bool,
}

impl Candidate {
    /// Adresten oluşturur. Tel ayrıştırıcısı da bunu kullanır; reddedilenler
    /// ([`WireError::InvalidField`]):
    /// - port 0;
    /// - belirtilmemiş adres (`0.0.0.0`, `::`);
    /// - çok noktaya yayın (IPv4 `224.0.0.0/4`, IPv6 `ff00::/8`) ve IPv4 yayın
    ///   (`255.255.255.255`);
    /// - IPv4-eşlemeli IPv6 (`::ffff:a.b.c.d`): IPv4 adres yalnızca 4 ailesiyle taşınır,
    ///   böylece aynı uç noktanın tek bir tel biçimi olur.
    ///
    /// Geri döngü (loopback), özel ve bağlantı-yerel adresler **burada kabul edilir**: hangi
    /// adayın denenebileceği ayrıştırıcının değil, politika katmanının (T006/T010) kararıdır;
    /// o katman örneğin karşıdan gelen geri döngü adayını süzer.
    pub fn new(addr: SocketAddr) -> Result<Self, WireError> {
        if addr.port() == 0 || !Self::is_acceptable_ip(addr.ip()) {
            return Err(WireError::InvalidField);
        }
        let mut octets = [0u8; 16];
        let v6 = match addr.ip() {
            IpAddr::V4(ip) => {
                let (head, _) = octets.split_at_mut(4);
                head.copy_from_slice(&ip.octets());
                false
            }
            IpAddr::V6(ip) => {
                octets = ip.octets();
                true
            }
        };
        Ok(Self {
            octets,
            port: addr.port(),
            v6,
        })
    }

    /// Soket adresi. Dönen değer loglanmamalıdır.
    pub fn socket_addr(&self) -> SocketAddr {
        let ip = if self.v6 {
            IpAddr::V6(Ipv6Addr::from(self.octets))
        } else {
            let [a, b, c, d, ..] = self.octets;
            IpAddr::V4(Ipv4Addr::new(a, b, c, d))
        };
        SocketAddr::new(ip, self.port)
    }

    /// Redakte eden sarmalayıcıyla adres.
    pub fn peer_addr(&self) -> PeerAddr {
        PeerAddr::new(self.socket_addr())
    }

    /// IPv6 adayı mı.
    pub const fn is_ipv6(&self) -> bool {
        self.v6
    }

    fn is_acceptable_ip(ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => !(v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast()),
            IpAddr::V6(v6) => {
                !(v6.is_unspecified() || v6.is_multicast() || v6.to_ipv4_mapped().is_some())
            }
        }
    }

    const EMPTY: Self = Self {
        octets: [0u8; 16],
        port: 0,
        v6: false,
    };
}

impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.v6 {
            f.write_str("Candidate(v6, [REDACTED])")
        } else {
            f.write_str("Candidate(v4, [REDACTED])")
        }
    }
}

/// Sabit kapasiteli aday listesi (allocation yok).
#[derive(Clone, Copy)]
pub struct CandidateList {
    items: [Candidate; MAX_CANDIDATES],
    len: usize,
}

impl CandidateList {
    /// Boş liste.
    pub const fn new() -> Self {
        Self {
            items: [Candidate::EMPTY; MAX_CANDIDATES],
            len: 0,
        }
    }

    /// Aday ekler; liste doluysa [`WireError::TooLong`].
    pub fn push(&mut self, candidate: Candidate) -> Result<(), WireError> {
        let Some(slot) = self.items.get_mut(self.len) else {
            return Err(WireError::TooLong);
        };
        *slot = candidate;
        // `get_mut` başarılı → len < MAX_CANDIDATES; taşma yok.
        self.len = self.len.saturating_add(1);
        Ok(())
    }

    /// Adaylar.
    pub fn as_slice(&self) -> &[Candidate] {
        self.items.get(..self.len).unwrap_or(&[])
    }

    /// Aday sayısı.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Liste boş mu.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for CandidateList {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for CandidateList {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Eq for CandidateList {}

impl fmt::Debug for CandidateList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}

/// Kontrol mesajı. `Debug` hiçbir sır, anahtar ya da IP basmaz.
#[derive(Debug, Clone, Copy)]
pub enum ControlMessage {
    /// Bağlantının ilk mesajı (iki yönde): sürüm ve yetenekler.
    Hello {
        /// Ana sürüm ([`super::PROTOCOL_MAJOR`]); eşleşmezse bağlantı reddedilir.
        major: u8,
        /// İkincil sürüm.
        minor: u8,
        /// Yetenek bitleri.
        capabilities: Capabilities,
    },
    /// Davet kipinde katılımcının yetki kanıtı (ARCHITECTURE §4). Eşin anahtarı asla
    /// bu mesajdan değil, TLS oturumundan alınır.
    Auth {
        /// `HMAC-SHA256(davet_sırrı, …)` etiketi.
        tag: AuthTag,
    },
    /// Host'un Auth kararı (Auth yanıtı).
    AuthResult {
        /// Karar.
        code: AuthResultCode,
    },
    /// Mute/deafen durumu (ARCHITECTURE §6).
    MediaState {
        /// Gönderen susturuldu.
        muted: bool,
        /// Gönderen sağırlaştırıldı (karşı taraf göndermeyi durdurabilir).
        deafened: bool,
    },
    /// Gönderen gürültü bastırma uyguluyor mu (çift bastırma önleme, ADR-005).
    NsState {
        /// NS uygulanıyor.
        applied: bool,
    },
    /// Güncel adres adayları (ADR-002 yeniden bağlanma).
    CandidateUpdate {
        /// Adaylar (≤ [`MAX_CANDIDATES`]).
        candidates: CandidateList,
    },
    /// Alıcının, gönderenden istediği azami ses bitrate'i (T009).
    BitrateHint {
        /// Azami bitrate (bps), [`EncoderParams::MIN_BITRATE_BPS`]..=[`EncoderParams::MAX_BITRATE_BPS`].
        max_bitrate_bps: u32,
    },
    /// Çapraz bağlantıda tutulacak bacak (ADR-002 Ek A); yalnızca küçük anahtarlı taraf gönderir.
    KeepLeg {
        /// Tutulacak bağlantının kimliği.
        leg: LegId,
    },
    /// Olağan kapanış.
    Bye {
        /// Neden.
        reason: ByeReason,
    },
    /// Yerel kullanıcı SAS kelimelerini onayladı ("kelimeler aynı / bu benim kardeşim";
    /// ARCHITECTURE §4 "Eşleşme", T006). Gövdesizdir; yalnızca `BağlıGeçici` durumunda ve
    /// bağlantı başına en çok bir kez gönderilir. Eşin anahtarı **ancak iki taraf da**
    /// onaylayınca (yerel onay + eşten bu mesaj) sabitlenir ve oturum `Bağlı` olur.
    /// Başka durumda gelirse ya da tekrarlanırsa oturum katmanı bunu tel ihlali sayar.
    /// Kullanıcı reddederse onay gönderilmez; bağlantı `Bye` ile kapanır, iz kalmaz.
    SasConfirmed,
    /// T016-B (v1.2): gönderen taraf bu sabitlenmiş aramayı kabul etti (arayan: aramayı
    /// başlatmak kabuldür; aranan: kullanıcı "Kabul et"e bastı). Gövdesizdir. Yalnız iki uç da
    /// [`Capabilities::RING`] bildirdiyse ve sabitlenmiş kipte gönderilir; ses iki taraf da
    /// kabul edince başlar. Tekrarı zararsızdır (yok sayılır).
    CallAccepted,
}

const KIND_HELLO: u8 = 0x01;
const KIND_AUTH: u8 = 0x02;
const KIND_AUTH_RESULT: u8 = 0x03;
const KIND_MEDIA_STATE: u8 = 0x04;
const KIND_NS_STATE: u8 = 0x05;
const KIND_CANDIDATE_UPDATE: u8 = 0x06;
const KIND_BITRATE_HINT: u8 = 0x07;
const KIND_KEEP_LEG: u8 = 0x08;
const KIND_BYE: u8 = 0x09;
const KIND_SAS_CONFIRMED: u8 = 0x0A;
const KIND_CALL_ACCEPTED: u8 = 0x0B;

const FAMILY_V4: u8 = 4;
const FAMILY_V6: u8 = 6;

impl ControlMessage {
    /// Gövdenin ilk baytı olan tip kodu.
    pub const fn kind_code(&self) -> u8 {
        match self {
            Self::Hello { .. } => KIND_HELLO,
            Self::Auth { .. } => KIND_AUTH,
            Self::AuthResult { .. } => KIND_AUTH_RESULT,
            Self::MediaState { .. } => KIND_MEDIA_STATE,
            Self::NsState { .. } => KIND_NS_STATE,
            Self::CandidateUpdate { .. } => KIND_CANDIDATE_UPDATE,
            Self::BitrateHint { .. } => KIND_BITRATE_HINT,
            Self::KeepLeg { .. } => KIND_KEEP_LEG,
            Self::Bye { .. } => KIND_BYE,
            Self::SasConfirmed => KIND_SAS_CONFIRMED,
            Self::CallAccepted => KIND_CALL_ACCEPTED,
        }
    }

    /// Gövdeyi (önek olmadan) `out`'a kodlar; yazılan bayt sayısını döndürür.
    pub fn encode_body(&self, out: &mut [u8]) -> Result<usize, WireError> {
        let mut w = Writer::new(out);
        w.put_u8(self.kind_code())?;
        match self {
            Self::Hello {
                major,
                minor,
                capabilities,
            } => {
                w.put_u8(*major)?;
                w.put_u8(*minor)?;
                w.put(&capabilities.bits().to_be_bytes())?;
            }
            Self::Auth { tag } => w.put(tag.as_bytes())?,
            Self::AuthResult { code } => w.put_u8(code.code())?,
            Self::MediaState { muted, deafened } => {
                w.put_u8(u8::from(*muted) | (u8::from(*deafened) << 1))?;
            }
            Self::NsState { applied } => w.put_u8(u8::from(*applied))?,
            Self::CandidateUpdate { candidates } => {
                let count = u8::try_from(candidates.len()).map_err(|_| WireError::TooLong)?;
                w.put_u8(count)?;
                for c in candidates.as_slice() {
                    if c.v6 {
                        w.put_u8(FAMILY_V6)?;
                        w.put(&c.octets)?;
                    } else {
                        w.put_u8(FAMILY_V4)?;
                        w.put(c.octets.get(..4).unwrap_or(&[]))?;
                    }
                    w.put(&c.port.to_be_bytes())?;
                }
            }
            Self::BitrateHint { max_bitrate_bps } => {
                if !EncoderParams::BITRATE_RANGE_BPS.contains(max_bitrate_bps) {
                    return Err(WireError::InvalidField);
                }
                w.put(&max_bitrate_bps.to_be_bytes())?;
            }
            Self::KeepLeg { leg } => w.put(leg.as_bytes())?,
            Self::Bye { reason } => w.put_u8(reason.code())?,
            Self::SasConfirmed | Self::CallAccepted => {}
        }
        let len = w.position();
        if len > MAX_BODY_LEN {
            return Err(WireError::TooLong);
        }
        Ok(len)
    }

    /// Uzunluk öneki + gövdeyi `out`'a kodlar; yazılan toplam bayt sayısını döndürür.
    pub fn encode_frame(&self, out: &mut [u8]) -> Result<usize, WireError> {
        let Some((prefix, body)) = out.split_first_chunk_mut::<FRAME_PREFIX_LEN>() else {
            return Err(WireError::BufferTooSmall);
        };
        let body_len = self.encode_body(body)?;
        let len16 = u16::try_from(body_len).map_err(|_| WireError::TooLong)?;
        *prefix = len16.to_be_bytes();
        Ok(FRAME_PREFIX_LEN.saturating_add(body_len))
    }

    /// Önekten arındırılmış gövdeyi çözer. Allocation yapmaz, panik üretmez.
    pub fn decode_body(body: &[u8]) -> Result<Self, WireError> {
        if body.len() > MAX_BODY_LEN {
            return Err(WireError::TooLong);
        }
        let mut r = Reader::new(body);
        let kind = r.u8()?;
        let msg = match kind {
            KIND_HELLO => {
                let major = r.u8()?;
                let minor = r.u8()?;
                let capabilities = Capabilities::from_bits(u32::from_be_bytes(r.array()?));
                Self::Hello {
                    major,
                    minor,
                    capabilities,
                }
            }
            KIND_AUTH => Self::Auth {
                tag: AuthTag::from_bytes(r.array::<AUTH_TAG_LEN>()?),
            },
            KIND_AUTH_RESULT => {
                let Some(code) = AuthResultCode::from_code(r.u8()?) else {
                    return Err(WireError::InvalidField);
                };
                Self::AuthResult { code }
            }
            KIND_MEDIA_STATE => {
                let bits = r.u8()?;
                if (bits & !0b11) != 0 {
                    return Err(WireError::ReservedBitsSet);
                }
                Self::MediaState {
                    muted: (bits & 0b01) != 0,
                    deafened: (bits & 0b10) != 0,
                }
            }
            KIND_NS_STATE => {
                let bits = r.u8()?;
                if (bits & !0b1) != 0 {
                    return Err(WireError::ReservedBitsSet);
                }
                Self::NsState { applied: bits == 1 }
            }
            KIND_CANDIDATE_UPDATE => {
                let count = usize::from(r.u8()?);
                if count > MAX_CANDIDATES {
                    return Err(WireError::TooLong);
                }
                let mut candidates = CandidateList::new();
                for _ in 0..count {
                    let ip = match r.u8()? {
                        FAMILY_V4 => IpAddr::V4(Ipv4Addr::from(r.array::<4>()?)),
                        FAMILY_V6 => IpAddr::V6(Ipv6Addr::from(r.array::<16>()?)),
                        _ => return Err(WireError::InvalidField),
                    };
                    let port = u16::from_be_bytes(r.array()?);
                    candidates.push(Candidate::new(SocketAddr::new(ip, port))?)?;
                }
                Self::CandidateUpdate { candidates }
            }
            KIND_BITRATE_HINT => {
                let max_bitrate_bps = u32::from_be_bytes(r.array()?);
                if !EncoderParams::BITRATE_RANGE_BPS.contains(&max_bitrate_bps) {
                    return Err(WireError::InvalidField);
                }
                Self::BitrateHint { max_bitrate_bps }
            }
            KIND_KEEP_LEG => Self::KeepLeg {
                leg: LegId::from_bytes(r.array::<LEG_ID_LEN>()?),
            },
            KIND_BYE => {
                let Some(reason) = ByeReason::from_code(r.u8()?) else {
                    return Err(WireError::InvalidField);
                };
                Self::Bye { reason }
            }
            KIND_SAS_CONFIRMED => Self::SasConfirmed,
            KIND_CALL_ACCEPTED => Self::CallAccepted,
            other => return Err(WireError::UnknownKind(other)),
        };
        r.finish()?;
        Ok(msg)
    }
}

/// Taşmasız yazıcı.
struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn put(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        let end = self
            .pos
            .checked_add(bytes.len())
            .ok_or(WireError::BufferTooSmall)?;
        let Some(dst) = self.buf.get_mut(self.pos..end) else {
            return Err(WireError::BufferTooSmall);
        };
        dst.copy_from_slice(bytes);
        self.pos = end;
        Ok(())
    }

    fn put_u8(&mut self, value: u8) -> Result<(), WireError> {
        self.put(&[value])
    }

    fn position(&self) -> usize {
        self.pos
    }
}

/// Taşmasız okuyucu.
struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let Some((head, tail)) = self.rest.split_first_chunk::<N>() else {
            return Err(WireError::TooShort);
        };
        self.rest = tail;
        Ok(*head)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        let [b] = self.array::<1>()?;
        Ok(b)
    }

    fn finish(&self) -> Result<(), WireError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(WireError::TrailingBytes)
        }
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
    use crate::net::{PROTOCOL_MAJOR, PROTOCOL_MINOR};

    fn candidates() -> CandidateList {
        let mut list = CandidateList::new();
        list.push(Candidate::new("198.51.100.23:40001".parse().unwrap()).unwrap())
            .unwrap();
        list.push(Candidate::new("[2001:db8::42]:40002".parse().unwrap()).unwrap())
            .unwrap();
        list
    }

    fn all_messages() -> Vec<ControlMessage> {
        vec![
            ControlMessage::Hello {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR,
                capabilities: Capabilities::KNOWN,
            },
            ControlMessage::Auth {
                tag: AuthTag::from_bytes([0xA5; AUTH_TAG_LEN]),
            },
            ControlMessage::AuthResult {
                code: AuthResultCode::InviteAlreadyUsed,
            },
            ControlMessage::MediaState {
                muted: true,
                deafened: true,
            },
            ControlMessage::MediaState {
                muted: false,
                deafened: true,
            },
            ControlMessage::NsState { applied: true },
            ControlMessage::NsState { applied: false },
            ControlMessage::CandidateUpdate {
                candidates: candidates(),
            },
            ControlMessage::CandidateUpdate {
                candidates: CandidateList::new(),
            },
            ControlMessage::BitrateHint {
                max_bitrate_bps: 32_000,
            },
            ControlMessage::KeepLeg {
                leg: LegId::from_bytes([0x3C; LEG_ID_LEN]),
            },
            ControlMessage::Bye {
                reason: ByeReason::PeerForgotten,
            },
            ControlMessage::SasConfirmed,
            ControlMessage::CallAccepted,
        ]
    }

    fn encode(msg: &ControlMessage) -> Vec<u8> {
        let mut buf = [0u8; MAX_BODY_LEN];
        let n = msg.encode_body(&mut buf).unwrap();
        buf[..n].to_vec()
    }

    #[test]
    fn every_message_roundtrips() {
        for msg in all_messages() {
            let body = encode(&msg);
            let back = ControlMessage::decode_body(&body).unwrap();
            assert_eq!(encode(&back), body, "{msg:?}");
            assert_eq!(back.kind_code(), msg.kind_code());
        }
    }

    /// `AuthResult` kodlarının tel değerleri sabittir (belge değişikliği baytı değiştirmez).
    #[test]
    fn auth_result_codes_are_pinned() {
        let pinned = [
            (AuthResultCode::Accepted, 0u8),
            (AuthResultCode::InviteAlreadyUsed, 1),
            (AuthResultCode::InviteExpired, 2),
            (AuthResultCode::InviteRevoked, 3),
            (AuthResultCode::AuthFailed, 4),
            (AuthResultCode::VersionMismatch, 5),
            (AuthResultCode::Busy, 6),
        ];
        for (code, byte) in pinned {
            assert_eq!(code.code(), byte);
            assert_eq!(AuthResultCode::from_code(byte), Some(code));
            let body = encode(&ControlMessage::AuthResult { code });
            assert_eq!(body.last().copied(), Some(byte), "{code:?}");
        }
        assert_eq!(AuthResultCode::from_code(7), None);
    }

    /// `Bye` neden kodlarının tel değerleri sabittir; `SasRejected` (T006) yeni koddur ve
    /// var olan kodların baytları değişmez.
    #[test]
    fn bye_reason_codes_are_pinned() {
        let pinned = [
            (ByeReason::Hangup, 0u8),
            (ByeReason::Shutdown, 1),
            (ByeReason::PeerForgotten, 2),
            (ByeReason::IdentityRenewed, 3),
            (ByeReason::SasRejected, 4),
            (ByeReason::CallRejected, 5),
            (ByeReason::NoAnswer, 6),
        ];
        for (reason, byte) in pinned {
            assert_eq!(reason.code(), byte);
            assert_eq!(ByeReason::from_code(byte), Some(reason));
            let body = encode(&ControlMessage::Bye { reason });
            assert_eq!(body, vec![KIND_BYE, byte], "{reason:?}");
        }
        assert_eq!(ByeReason::from_code(7), None);
        assert_eq!(ByeReason::from_code(0xFF), None);
    }

    #[test]
    fn candidate_content_survives_roundtrip() {
        let body = encode(&ControlMessage::CandidateUpdate {
            candidates: candidates(),
        });
        let ControlMessage::CandidateUpdate { candidates: back } =
            ControlMessage::decode_body(&body).unwrap()
        else {
            panic!("wrong kind");
        };
        assert_eq!(back, candidates());
        let addrs: Vec<SocketAddr> = back.as_slice().iter().map(Candidate::socket_addr).collect();
        assert_eq!(
            addrs[0],
            "198.51.100.23:40001".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            addrs[1],
            "[2001:db8::42]:40002".parse::<SocketAddr>().unwrap()
        );
        assert!(!back.as_slice()[0].is_ipv6());
        assert!(back.as_slice()[1].is_ipv6());
    }

    #[test]
    fn frame_prefix_matches_body() {
        for msg in all_messages() {
            let mut frame = [0u8; MAX_FRAME_LEN];
            let n = msg.encode_frame(&mut frame).unwrap();
            let len = body_len_from_prefix([frame[0], frame[1]]).unwrap();
            assert_eq!(len + FRAME_PREFIX_LEN, n);
            assert!(ControlMessage::decode_body(&frame[FRAME_PREFIX_LEN..n]).is_ok());
        }
        let mut tiny = [0u8; 1];
        assert_eq!(
            ControlMessage::NsState { applied: true }.encode_frame(&mut tiny),
            Err(WireError::BufferTooSmall)
        );
    }

    #[test]
    fn prefix_limits_checked_before_allocation() {
        assert_eq!(body_len_from_prefix([0, 0]), Err(WireError::TooShort));
        assert_eq!(body_len_from_prefix([0, 1]), Ok(1));
        assert_eq!(body_len_from_prefix([0x04, 0x00]), Ok(MAX_BODY_LEN));
        assert_eq!(body_len_from_prefix([0x04, 0x01]), Err(WireError::TooLong));
        assert_eq!(body_len_from_prefix([0xFF, 0xFF]), Err(WireError::TooLong));
        let big = [0u8; MAX_BODY_LEN + 1];
        // `ControlMessage` bilerek `PartialEq` uygulamaz (AuthTag); tip koduyla karşılaştırılır.
        assert_eq!(kind_of(&big), Err(WireError::TooLong));
    }

    fn kind_of(body: &[u8]) -> Result<u8, WireError> {
        ControlMessage::decode_body(body).map(|m| m.kind_code())
    }

    fn hint(bps: u32) -> Result<u8, WireError> {
        let mut b = vec![KIND_BITRATE_HINT];
        b.extend_from_slice(&bps.to_be_bytes());
        kind_of(&b)
    }

    #[test]
    fn every_truncation_and_extension_is_rejected() {
        for msg in all_messages() {
            let body = encode(&msg);
            for len in 0..body.len() {
                assert!(
                    ControlMessage::decode_body(&body[..len]).is_err(),
                    "truncated {msg:?} at {len}"
                );
            }
            let mut longer = body.clone();
            longer.push(0);
            assert_eq!(
                ControlMessage::decode_body(&longer).map(|m| m.kind_code()),
                Err(WireError::TrailingBytes),
                "{msg:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_kinds_and_bad_fields() {
        assert_eq!(kind_of(&[0x00]), Err(WireError::UnknownKind(0)));
        assert_eq!(kind_of(&[0x0C]), Err(WireError::UnknownKind(0x0C)));
        assert_eq!(kind_of(&[0xFF]), Err(WireError::UnknownKind(0xFF)));
        assert_eq!(kind_of(&[]), Err(WireError::TooShort));
        // Ayrılmış bitler.
        assert_eq!(
            kind_of(&[KIND_MEDIA_STATE, 0b100]),
            Err(WireError::ReservedBitsSet)
        );
        assert_eq!(
            kind_of(&[KIND_NS_STATE, 2]),
            Err(WireError::ReservedBitsSet)
        );
        // Bilinmeyen kodlar.
        assert_eq!(
            kind_of(&[KIND_AUTH_RESULT, 7]),
            Err(WireError::InvalidField)
        );
        assert_eq!(kind_of(&[KIND_BYE, 7]), Err(WireError::InvalidField));
        // Aday: fazla sayı, bilinmeyen aile, port 0.
        assert_eq!(
            kind_of(&[KIND_CANDIDATE_UPDATE, (MAX_CANDIDATES + 1) as u8]),
            Err(WireError::TooLong)
        );
        assert_eq!(
            kind_of(&[KIND_CANDIDATE_UPDATE, 1, 5, 1, 2, 3, 4, 0, 80]),
            Err(WireError::InvalidField)
        );
        assert_eq!(
            kind_of(&[KIND_CANDIDATE_UPDATE, 1, FAMILY_V4, 1, 2, 3, 4, 0, 0]),
            Err(WireError::InvalidField)
        );
        assert_eq!(
            kind_of(&[KIND_CANDIDATE_UPDATE, 1, FAMILY_V4, 1, 2, 3, 4, 0, 80]),
            Ok(KIND_CANDIDATE_UPDATE)
        );
        // Bitrate sınırları.
        assert_eq!(
            hint(EncoderParams::MIN_BITRATE_BPS - 1),
            Err(WireError::InvalidField)
        );
        assert_eq!(
            hint(EncoderParams::MAX_BITRATE_BPS + 1),
            Err(WireError::InvalidField)
        );
        assert_eq!(hint(EncoderParams::MIN_BITRATE_BPS), Ok(KIND_BITRATE_HINT));
        assert_eq!(hint(EncoderParams::MAX_BITRATE_BPS), Ok(KIND_BITRATE_HINT));
        let mut buf = [0u8; 16];
        assert_eq!(
            ControlMessage::BitrateHint { max_bitrate_bps: 1 }.encode_body(&mut buf),
            Err(WireError::InvalidField)
        );
    }

    #[test]
    fn sas_confirmed_is_bodyless() {
        assert_eq!(
            encode(&ControlMessage::SasConfirmed),
            vec![KIND_SAS_CONFIRMED]
        );
        assert_eq!(kind_of(&[KIND_SAS_CONFIRMED]), Ok(KIND_SAS_CONFIRMED));
        assert_eq!(
            kind_of(&[KIND_SAS_CONFIRMED, 0]),
            Err(WireError::TrailingBytes)
        );
        assert_eq!(
            kind_of(&[KIND_SAS_CONFIRMED, 1]),
            Err(WireError::TrailingBytes)
        );
    }

    /// T016-B: `CallAccepted` (0x0B) gövdesizdir; fazladan bayt reddedilir, tip kodu sabittir.
    #[test]
    fn call_accepted_is_bodyless_and_pinned_to_0x0b() {
        assert_eq!(KIND_CALL_ACCEPTED, 0x0B);
        assert_eq!(encode(&ControlMessage::CallAccepted), vec![0x0B]);
        assert_eq!(kind_of(&[0x0B]), Ok(KIND_CALL_ACCEPTED));
        for tail in [0u8, 1, 0xFF] {
            assert_eq!(kind_of(&[0x0B, tail]), Err(WireError::TrailingBytes));
        }
        assert_eq!(kind_of(&[0x0B, 0, 0]), Err(WireError::TrailingBytes));
        let mut frame = [0u8; MAX_FRAME_LEN];
        let n = ControlMessage::CallAccepted
            .encode_frame(&mut frame)
            .unwrap();
        assert_eq!(&frame[..n], &[0, 1, 0x0B]);
        // Yetenek biti: RING bilinir, eski bitlerle çakışmaz.
        assert_eq!(Capabilities::RING.bits(), 1 << 4);
        assert!(Capabilities::KNOWN.contains(Capabilities::RING));
        assert!(Capabilities::KNOWN.contains(Capabilities::KEEP_LEG));
        assert!(!Capabilities::KEEP_LEG.contains(Capabilities::RING));
    }

    #[test]
    fn candidate_rejects_unroutable_addresses() {
        for bad in [
            "0.0.0.0:9",
            "[::]:9",
            "224.0.0.251:5353",
            "239.255.255.250:1900",
            "255.255.255.255:9",
            "[ff02::fb]:5353",
            "[ff0e::1]:9",
            "[::ffff:192.0.2.1]:9",
            "[2001:db8::1]:0",
        ] {
            let addr: SocketAddr = bad.parse().unwrap();
            assert_eq!(Candidate::new(addr), Err(WireError::InvalidField), "{bad}");
        }
        for good in [
            "127.0.0.1:9",
            "[::1]:9",
            "192.168.1.20:40000",
            "10.0.0.1:9",
            "[fe80::1]:9",
            "198.51.100.23:1",
            "223.255.255.255:9",
            "255.255.255.254:9",
        ] {
            let addr: SocketAddr = good.parse().unwrap();
            assert_eq!(Candidate::new(addr).unwrap().socket_addr(), addr, "{good}");
        }
        // Tel üzerinden de aynı kural: 0.0.0.0, çok noktaya yayın, eşlemeli IPv6.
        assert_eq!(
            kind_of(&[KIND_CANDIDATE_UPDATE, 1, FAMILY_V4, 0, 0, 0, 0, 0, 80]),
            Err(WireError::InvalidField)
        );
        assert_eq!(
            kind_of(&[KIND_CANDIDATE_UPDATE, 1, FAMILY_V4, 224, 0, 0, 1, 0, 80]),
            Err(WireError::InvalidField)
        );
        let mut mapped = vec![KIND_CANDIDATE_UPDATE, 1, FAMILY_V6];
        mapped.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 192, 0, 2, 1]);
        mapped.extend_from_slice(&[0, 80]);
        assert_eq!(kind_of(&mapped), Err(WireError::InvalidField));
    }

    #[test]
    fn hello_preserves_unknown_capability_bits() {
        let body = [KIND_HELLO, 9, 3, 0x80, 0, 0, 0x01];
        let msg = ControlMessage::decode_body(&body).unwrap();
        let ControlMessage::Hello {
            major,
            minor,
            capabilities,
        } = msg
        else {
            panic!("wrong kind");
        };
        // Ayrıştırıcı sürümü reddetmez; ana sürüm kararı oturum katmanındadır.
        assert_eq!((major, minor), (9, 3));
        assert_eq!(capabilities.bits(), 0x8000_0001);
        assert!(capabilities.contains(Capabilities::RECEIVER_REPORT));
        assert!(!capabilities.contains(Capabilities::FEC));
    }

    #[test]
    fn candidate_rejects_port_zero_and_list_is_bounded() {
        assert_eq!(
            Candidate::new("192.0.2.1:0".parse().unwrap()),
            Err(WireError::InvalidField)
        );
        let c = Candidate::new("192.0.2.1:9".parse().unwrap()).unwrap();
        let mut list = CandidateList::new();
        for _ in 0..MAX_CANDIDATES {
            list.push(c).unwrap();
        }
        assert_eq!(list.push(c), Err(WireError::TooLong));
        assert_eq!(list.len(), MAX_CANDIDATES);
        assert!(!list.is_empty());
    }

    #[test]
    fn debug_output_has_no_addresses_or_tags() {
        let msgs = all_messages();
        let out = format!("{msgs:?} {msgs:#?}");
        for needle in [
            "198", "51.100", "2001", "db8", "40001", "40002", "165", "a5", "A5", "60",
        ] {
            assert!(!out.contains(needle), "leaked {needle}: {out}");
        }
    }

    #[test]
    fn pseudo_random_bodies_never_panic() {
        let mut state = 0xD1B5_4A32_D192_ED03u64;
        let mut buf = [0u8; MAX_BODY_LEN + 4];
        for _ in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % 64) as usize;
            for (i, b) in buf.iter_mut().take(len).enumerate() {
                *b = (state.rotate_left((i % 64) as u32) & 0xFF) as u8;
            }
            buf[0] = (state & 0x0F) as u8;
            let _ = ControlMessage::decode_body(&buf[..len]);
        }
    }
}
