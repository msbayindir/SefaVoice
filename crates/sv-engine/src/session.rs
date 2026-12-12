//! Oturum durum makinesi. Sahibi: T006 (iskelet), T006 kabulünden sonra T010.
//!
//! İki katman:
//! - [`Session`]: G/Ç'siz durum makinesi (ARCHITECTURE §5). Girdileri UI komutları
//!   ([`SessionCommand`]), ağ sonuçları (kabul edilen/aranan bağlantı, davet) ve saattir
//!   (`now` parametresi; testlerde sahte saat). Çıktıları ağ sürücüsüne eylemler
//!   ([`NetAction`]) ve UI'ya olaylardır ([`SessionEvent`]). Bağlantı [`PeerLink`] trait'i
//!   üzerinden görülür: gerçek [`QuicTransport`] ya da testlerde sahte bağlantı.
//! - [`SessionHandle`]: gerçek sürücü. Kendi thread'inde `Session`'ı, tokio çalışma
//!   zamanında `sv-net` uç noktasını sürer. UI yalnız kanal ([`SessionHandle::command`],
//!   [`SessionHandle::try_event`]) ve atomik durum ([`SessionHandle::status`]) üzerinden
//!   konuşur; ses yolunda değildir ve motoru bloke edemez.
//!
//! Güvenlik kuralları (SECURITY, ADR-008):
//! - Eşin anahtarı **yalnız iki taraf da SAS'ı onaylayınca** (`ConfirmSas(true)` + eşten
//!   `SasConfirmed`) `sv-secrets`'e yazılır. Onaysız kapanış depoya dokunmaz.
//! - Farklı bir eş zaten sabitliyse SAS istemi bunu bildirir (`replaces_pinned`); yalnız bu
//!   durumda ve kullanıcı onaylarsa [`PinPolicy::ReplaceConfirmed`] kullanılır.
//! - Geçici (davetle bağlı, onaysız) eşe otomatik yeniden bağlanma yoktur.
//! - Davet metni, anahtar, SAS kelimeleri ve IP hiçbir düzeyde loglanmaz; olay tiplerinin
//!   `Debug`'ı bunları basmaz.
//! - Dinleme yalnız oda açıkken (`Listening`) ya da görüşme/eşleşmiş arama sırasında açıktır.
//!
//! Bu modülde ses sıcak yolu yoktur: tümü kontrol thread'inde çalışır (allocation serbest).

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sv_core::engine::{EngineEvent, SessionCommand, SessionState, UserNotice};
use sv_core::net::CloseCode;
use sv_core::net::control::{
    AuthResultCode, ByeReason, Candidate, CandidateList, ControlMessage, MAX_CANDIDATES,
};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::limits::{INVITE_DEFAULT_TTL_SECS, RECONNECT_WINDOW_SECS};
use sv_core::net::transport::{DatagramChannels, Transport, TransportEvent};
use sv_core::redact::{PeerAddr, PublicKey, SasWords, SecretBytes, SecretString};
use sv_core::signal::WakeSignal;
use sv_net::error::NetError;
use sv_net::identity::Identity;
use sv_net::invite::InviteCode;
use sv_net::transport::{ConnMode, EndpointOptions, QuicTransport, SvEndpoint, unix_now};
use sv_net::verifier::keys_equal;
use sv_secrets::store::{MAX_PEER_ADDRS, PinPolicy, SecretRecord, SecretStore, SecretsError};

use crate::controller::{
    Controller, MediaConfirmWatch, MediaIndicator, busy_retry_delay, describe_net_error,
};
use crate::pipeline::{DeviceBackend, PipelineConfig};

// ---------------------------------------------------------------------------
// SAS kelime listesi
// ---------------------------------------------------------------------------

/// Ünsüzler (16; yalnız ASCII, sesli okunuşta karışmayanlar).
const SAS_CONSONANTS: [char; 16] = [
    'b', 'c', 'd', 'f', 'g', 'h', 'k', 'l', 'm', 'n', 'p', 'r', 's', 't', 'v', 'z',
];
/// Türkçe ünlüler (8).
const SAS_VOWELS: [char; 8] = ['a', 'e', 'ı', 'i', 'o', 'ö', 'u', 'ü'];
/// Kelime listesi uzunluğu (11 bit; `sv-core` `SasWords` indeks sınırıyla aynı).
pub const SAS_WORDLIST_LEN: usize = 1 << 11;

// Derleme zamanı eşitlik denetimi (REVIEW T006 DÜŞÜK-8): liste, sv-core'un SAS indeks
// sınırını ve ünsüz–ünlü–ünsüz düzeninin ürettiği kelime sayısını tam kapsar.
const _: () = assert!(SAS_WORDLIST_LEN == sv_core::net::SAS_WORDLIST_LEN);
const _: () =
    assert!(SAS_CONSONANTS.len() * SAS_VOWELS.len() * SAS_CONSONANTS.len() == SAS_WORDLIST_LEN);

/// SAS kelimesi (indeks `0..2048`): ünsüz–ünlü–ünsüz–ünlü (16 × 8 × 16 = 2048, birebir
/// eşleme). Son ünlü büyük ünlü uyumuyla `a`/`e`'dir; kelimeler Türkçe okunan
/// sözde-kelimelerdir (ör. "baza", "köme"). Dört kelime × 11 bit = 44 bit (sv-net SAS).
/// `None`: indeks aralık dışı.
pub fn sas_word(index: u16) -> Option<String> {
    let i = usize::from(index);
    if i >= SAS_WORDLIST_LEN {
        return None;
    }
    let c1 = *SAS_CONSONANTS.get(i >> 7)?;
    let v1 = *SAS_VOWELS.get((i >> 4) & 7)?;
    let c2 = *SAS_CONSONANTS.get(i & 15)?;
    let v2 = if matches!(v1, 'a' | 'ı' | 'o' | 'u') {
        'a'
    } else {
        'e'
    };
    Some([c1, v1, c2, v2].iter().collect())
}

/// SAS kelimeleri, gösterim sırasıyla. Dönen metin loglanmamalıdır.
pub fn sas_words_text(words: &SasWords) -> [String; SasWords::COUNT] {
    let idx = words.expose();
    core::array::from_fn(|k| {
        idx.get(k)
            .and_then(|i| sas_word(*i))
            .unwrap_or_else(|| String::from("?"))
    })
}

// ---------------------------------------------------------------------------
// Bağlantı soyutlaması
// ---------------------------------------------------------------------------

/// Bağlantının türü (oturum katmanının gördüğü kadarıyla).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// Sabitlenmiş eş: iki yönde TLS sabitlemesi, Auth yok.
    Pinned,
    /// Davet kipi: Auth geçti; eş geçicidir (SAS onayı bekler).
    Invited,
}

/// Ses için bağlantıdan alınan uçlar.
pub struct MediaParts {
    /// Datagram uçları (pipeline'a verilir).
    pub channels: DatagramChannels,
    /// TX'in ağ pompasını uyandırma sinyali.
    pub net_wake: Option<Arc<dyn WakeSignal>>,
}

impl core::fmt::Debug for MediaParts {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MediaParts")
            .field("net_wake", &self.net_wake.is_some())
            .finish_non_exhaustive()
    }
}

/// Oturumun bir eş bağlantısından beklediği işlemler. [`QuicTransport`] uygular; testler
/// sahte bağlantı kullanır.
pub trait PeerLink: Transport {
    /// Bağlantı türü.
    fn link_kind(&self) -> LinkKind;
    /// SAS kelimeleri (yalnız davet kipinde).
    fn sas_words(&self) -> Option<SasWords>;
    /// Bağlantıyı bu uç mu başlattı (çapraz bağlantıda bacak seçimi).
    fn locally_initiated(&self) -> bool;
    /// Eşin adresi (yalnız bellekte tutulur; loglanmaz).
    fn remote_addr(&self) -> Option<PeerAddr>;
    /// Sesi açar ve datagram uçlarını verir (bir kez).
    fn enable_media(&mut self) -> Option<MediaParts>;
    /// Alıcı raporu gönderir (en iyi çaba).
    fn send_report(&mut self, seq: u16, report: &ReceiverReport);
}

impl PeerLink for QuicTransport {
    fn link_kind(&self) -> LinkKind {
        match self.mode() {
            ConnMode::Pinned => LinkKind::Pinned,
            ConnMode::Invited { .. } => LinkKind::Invited,
        }
    }

    fn sas_words(&self) -> Option<SasWords> {
        self.sas()
    }

    fn locally_initiated(&self) -> bool {
        self.initiated_locally()
    }

    fn remote_addr(&self) -> Option<PeerAddr> {
        Some(PeerAddr::new(self.raw_connection().remote_address()))
    }

    fn enable_media(&mut self) -> Option<MediaParts> {
        self.set_media_enabled(true);
        let channels = self.take_datagram_channels()?;
        Some(MediaParts {
            channels,
            net_wake: self.tx_wake_signal(),
        })
    }

    fn send_report(&mut self, seq: u16, report: &ReceiverReport) {
        let _ = self.send_receiver_report(seq, report);
    }
}

// ---------------------------------------------------------------------------
// Eylemler ve olaylar
// ---------------------------------------------------------------------------

/// Durum makinesinin ağ sürücüsünden istediği iş.
pub enum NetAction {
    /// Davet oluştur ve dinle; sonucu [`Session::invite_created`] ile bildir.
    HostInvite {
        /// Davet ömrü.
        ttl: Duration,
    },
    /// Etkin daveti iptal et.
    RevokeInvite,
    /// Dinlemeyi aç/kapat.
    SetListening(bool),
    /// Uç noktanın sabitlenmiş eşini ayarla.
    SetPinnedPeer(Option<PublicKey>),
    /// Davetle ara (adaylar sırayla; `AuthRejected(Busy)` için sınırlı bekleme). Sonuç
    /// [`Session::dial_result`] ile `generation` taşıyarak bildirilir.
    DialInvite {
        /// Arama kuşağı (eski sonuçlar atılır).
        generation: u64,
        /// Davet.
        invite: Box<InviteCode>,
        /// Denenecek adresler (süzülmüş).
        addrs: Vec<PeerAddr>,
    },
    /// Sabitlenmiş eşi ara.
    DialPinned {
        /// Arama kuşağı.
        generation: u64,
        /// Adres.
        addr: PeerAddr,
        /// Beklenen anahtar.
        key: PublicKey,
    },
    /// Süren aramaları bırak (sonuçları gelirse kuşak uyuşmaz, kapatılır).
    CancelDials,
}

impl core::fmt::Debug for NetAction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HostInvite { ttl } => f.debug_struct("HostInvite").field("ttl", ttl).finish(),
            Self::RevokeInvite => f.write_str("RevokeInvite"),
            Self::SetListening(on) => f.debug_tuple("SetListening").field(on).finish(),
            Self::SetPinnedPeer(k) => f.debug_tuple("SetPinnedPeer").field(&k.is_some()).finish(),
            Self::DialInvite {
                generation, addrs, ..
            } => f
                .debug_struct("DialInvite")
                .field("generation", generation)
                .field("addrs", &addrs.len())
                .finish_non_exhaustive(),
            Self::DialPinned { generation, .. } => f
                .debug_struct("DialPinned")
                .field("generation", generation)
                .finish_non_exhaustive(),
            Self::CancelDials => f.write_str("CancelDials"),
        }
    }
}

/// UI'ya giden oturum olayı. `Debug` davet metni ve SAS kelimesi basmaz.
pub enum SessionEvent {
    /// Durum değişti.
    State(SessionState),
    /// Oda açıldı: paylaşılacak davet metni (kopyala düğmesi; loglanmaz).
    InviteReady(SecretString),
    /// SAS kelimelerini karşılaştır ve onayla.
    SasPrompt {
        /// Kelimeler.
        words: [String; SasWords::COUNT],
        /// Onaylanırsa **başka** bir sabitlenmiş eşin yerini alacak.
        replaces_pinned: bool,
    },
    /// Eş kelimeleri onayladı (yerel onay bekleniyor olabilir).
    PeerConfirmedSas,
    /// Eşleşme tamamlandı; eş kalıcı olarak kaydedildi.
    Paired,
    /// Görüşme bitti; neden (sade Türkçe).
    Ended(&'static str),
    /// Hata (sade Türkçe; adres/anahtar/davet içermez).
    Error(&'static str),
    /// Bilgi.
    Notice(&'static str),
    /// Denetleyiciden gelen motor olayı (eşin medya durumu, cihaz durumu…).
    Engine(EngineEvent),
}

impl core::fmt::Debug for SessionEvent {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::State(s) => f.debug_tuple("State").field(s).finish(),
            Self::InviteReady(_) => f.write_str("InviteReady([REDACTED])"),
            Self::SasPrompt {
                replaces_pinned, ..
            } => f
                .debug_struct("SasPrompt")
                .field("words", &"[REDACTED]")
                .field("replaces_pinned", replaces_pinned)
                .finish(),
            Self::PeerConfirmedSas => f.write_str("PeerConfirmedSas"),
            Self::Paired => f.write_str("Paired"),
            Self::Ended(m) => f.debug_tuple("Ended").field(m).finish(),
            Self::Error(m) => f.debug_tuple("Error").field(m).finish(),
            Self::Notice(m) => f.debug_tuple("Notice").field(m).finish(),
            Self::Engine(e) => f.debug_tuple("Engine").field(e).finish(),
        }
    }
}

// ---------------------------------------------------------------------------
// Kullanıcı metinleri
// ---------------------------------------------------------------------------

/// Kullanıcı metinleri (UI ve testler aynı sabitleri kullanır).
pub mod text {
    /// Davet zaten kullanılmış.
    pub const INVITE_USED: &str = "Bu davet kodu zaten kullanılmış. Yeni bir davet isteyin.";
    /// Davet süresi dolmuş.
    pub const INVITE_EXPIRED: &str = "Davet kodunun süresi dolmuş. Yeni bir davet isteyin.";
    /// Davet host'ta artık açık değil. Süre yerelde denetlenip geçtiği için kalan nedenler
    /// kullanım ya da iptaldir (host yeniden başlaması da iptal sayılır); ayırt edilemez.
    pub const INVITE_NOT_OPEN: &str = "Bu davet zaten kullanılmış ya da iptal edilmiş. Siz kullanmadıysanız başkası kullanmış olabilir; davet sahibine haber verin.";
    /// Anahtar uyuşmuyor.
    pub const KEY_MISMATCH: &str = "Karşı tarafın kimliği beklenenden farklı (anahtar uyuşmuyor). Güvenlik için bağlantı kurulmadı.";
    /// Güvenlik duvarı.
    pub const FIREWALL: &str = "Karşı tarafa ulaşılamadı. Güvenlik duvarı engelliyor olabilir; iki tarafta da uygulamanın açık olduğundan emin olun.";
    /// Kendi davetini yapıştırdı.
    pub const OWN_INVITE: &str = "Bu sizin kendi davetiniz. Kodu karşı tarafa gönderin.";
    /// Davette denenebilir adres yok.
    pub const NO_CANDIDATES: &str =
        "Davet kodunda kullanılabilir adres yok. Yeni bir davet isteyin.";
    /// Eşleşmiş kimse yok.
    pub const NOT_PAIRED: &str = "Henüz eşleşmiş kimse yok. Önce davetle eşleşin.";
    /// Meşgul (başka işlem sürerken).
    pub const BUSY_LOCAL: &str = "Önce süren görüşmeyi ya da odayı kapatın.";
    /// Eş SAS'ı reddetti.
    pub const PEER_REJECTED_SAS: &str =
        "Karşı taraf güvenlik kelimelerini onaylamadı. Eşleşme yapılmadı, hiçbir şey kaydedilmedi.";
    /// Yerel ret.
    pub const LOCAL_REJECTED_SAS: &str =
        "Kelimeler onaylanmadı. Eşleşme yapılmadı, hiçbir şey kaydedilmedi.";
    /// Geçici bağlantı onaysız kapandı.
    /// Geçici bağlantıda onay süresi doldu.
    pub const PROVISIONAL_TIMEOUT: &str = "Güvenlik kelimeleri 2 dakika içinde iki tarafça onaylanmadı; bağlantı kapatıldı. Hiçbir şey kaydedilmedi.";
    pub const PROVISIONAL_CLOSED: &str =
        "Bağlantı eşleşme tamamlanmadan kapandı. Hiçbir şey kaydedilmedi.";
    /// Eşleşme kaydedilemedi.
    pub const PIN_FAILED: &str = "Eşleşme kaydedilemedi. Bağlantı kapatıldı; yeniden deneyin.";
    /// Görüşme olağan bitti.
    pub const HUNG_UP: &str = "Görüşme sona erdi.";
    /// Karşı taraf kapattı.
    pub const PEER_HUNG_UP: &str = "Karşı taraf görüşmeyi kapattı.";
    /// Karşı taraf eşleşmeyi sildi ya da kimliğini yeniledi.
    pub const PEER_UNPAIRED: &str = "Karşı taraf eşleşmeyi sildi ya da kimliğini yeniledi. Yeniden konuşmak için yeni davetle eşleşin.";
    /// Bağlantı koptu.
    pub const LINK_LOST: &str = "Bağlantı koptu.";
    /// Davet süresi doldu (host).
    pub const ROOM_EXPIRED: &str = "Davetin süresi doldu; oda kapatıldı.";
    /// Yeniden bağlanma penceresi doldu.
    pub const NEW_INVITE_REQUIRED: &str =
        "Yeniden bağlanılamadı. Eşleşmiş kişiyi yeniden arayın ya da yeni davet oluşturun.";
    /// Eş unutuldu.
    pub const PEER_FORGOTTEN: &str = "Eşleşme silindi.";
    /// Kimlik yenilendi.
    pub const IDENTITY_RENEWED: &str =
        "Kimlik yenilendi ve eşleşme silindi. Geçerli olması için uygulamayı yeniden başlatın.";
    /// Kimlik yenileme bekliyor.
    pub const RESTART_REQUIRED: &str = "Kimlik yenilendi; önce uygulamayı yeniden başlatın.";
    /// Kayıt okunamadı/yazılamadı.
    pub const STORE_FAILED: &str = "Kayıt dosyası okunamadı ya da yazılamadı.";
    /// İki yönlü davet T010'da.
    pub const UNSUPPORTED: &str = "Bu işlem bu sürümde desteklenmiyor.";
    /// Ses aygıtı açılamadı.
    pub const AUDIO_FAILED: &str = "Ses aygıtı açılamadı. Mikrofon/hoparlör bağlantısını ve Windows gizlilik ayarlarını kontrol edin.";
    /// Eş adresi bilinmiyor.
    pub const WAITING_FOR_PEER: &str = "Karşı tarafın aramasını bekliyorsunuz. Karşı tarafın adresini biliyorsanız girip aramayı başlatabilirsiniz.";
    /// Yalnız eşleşmiş eş kabul edilir.
    pub const PROTOCOL: &str = "Karşı taraftan beklenmeyen mesaj geldi; bağlantı kapatıldı.";
    /// Elle girilen internet adresi iç ağ aralığında (uyarı; reddedilmez).
    pub const INTERNAL_ADDRESS_WARNING: &str = "Bu bir iç ağ adresi gibi görünüyor; internet üzerinden çalışmaz. Modeminizin dış IP adresini girin.";
    /// Adres çözümlenemedi.
    pub const ADDRESS_INVALID: &str = "İnternet adresi anlaşılamadı. Yalnız IP adresi girin, ör. 203.0.113.7 ya da 203.0.113.7:47820 (IPv6: [2001:db8::7]:47820). Alan adı kullanılamaz.";
    /// Kullanılamayan adres türü.
    pub const ADDRESS_UNUSABLE: &str = "Bu adres kullanılamaz (yerel döngü, 0.0.0.0, yayın ya da çok noktaya yayın adresi). Modeminizin dış IP adresini girin.";
    /// Port 0.
    pub const ADDRESS_PORT_ZERO: &str =
        "Port 0 olamaz. Portu boş bırakın ya da 1–65535 arasında bir değer girin.";
}

// ---------------------------------------------------------------------------
// Elle girilen internet adresi (davetin ek adayı; T007 hazırlığı)
// ---------------------------------------------------------------------------

/// Elle girilen adres metninin üst sınırı (girdi denetimi; en uzun IPv6 + port sığar).
pub const INTERNET_ADDRESS_MAX_LEN: usize = 64;

/// Davete eklenebilecek en çok elle aday (kalan yer LAN adaylarınındır).
pub const MAX_EXTRA_CANDIDATES: usize = 4;

/// Ayrıştırılmış internet adresi. Adres yalnız bellekte tutulur; `Debug` adresi yazmaz
/// ([`PeerAddr`] redakte eder). Port 0: uç noktanın portu kullanılır.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct InternetAddress {
    addr: PeerAddr,
    internal: bool,
}

impl core::fmt::Debug for InternetAddress {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InternetAddress")
            .field("addr", &self.addr)
            .field("internal", &self.internal)
            .finish()
    }
}

impl InternetAddress {
    /// Davet adayı (port 0 ise uç noktanın portu sonra konur).
    pub const fn peer_addr(&self) -> PeerAddr {
        self.addr
    }

    /// İç ağ aralığında mı (192.168/16, 10/8, 172.16/12, 100.64/10, bağlantı-yerel, IPv6
    /// ULA/bağlantı-yerel). Reddedilmez; UI uyarı gösterir.
    pub const fn looks_internal(&self) -> bool {
        self.internal
    }
}

/// Ayrıştırma hatası (adres içermez).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressInputError {
    /// IP ya da `IP:port` değil (alan adı desteklenmez).
    Invalid,
    /// Yerel döngü, belirtilmemiş, yayın ya da çok noktaya yayın.
    Unusable,
    /// Açıkça port 0.
    PortZero,
}

/// Hata → UI metni.
pub const fn address_input_error_text(e: AddressInputError) -> &'static str {
    match e {
        AddressInputError::Invalid => text::ADDRESS_INVALID,
        AddressInputError::Unusable => text::ADDRESS_UNUSABLE,
        AddressInputError::PortZero => text::ADDRESS_PORT_ZERO,
    }
}

/// Elle girilen internet adresini ayrıştırır: `IPv4`, `IPv6`, `[IPv6]`, `IPv4:port`,
/// `[IPv6]:port`. Alan adı çözümlenmez (dış ağ isteği yok). Boş metin `Ok(None)`.
pub fn parse_internet_address(input: &str) -> Result<Option<InternetAddress>, AddressInputError> {
    let t = input.trim();
    if t.is_empty() {
        return Ok(None);
    }
    if t.len() > INTERNET_ADDRESS_MAX_LEN {
        return Err(AddressInputError::Invalid);
    }
    let sa = if let Ok(sa) = t.parse::<SocketAddr>() {
        if sa.port() == 0 {
            return Err(AddressInputError::PortZero);
        }
        sa
    } else if let Ok(ip) = t.parse::<IpAddr>() {
        SocketAddr::new(ip, 0)
    } else if let Some(inner) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        let ip = inner
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| AddressInputError::Invalid)?;
        SocketAddr::new(IpAddr::V6(ip), 0)
    } else {
        return Err(AddressInputError::Invalid);
    };
    let ip = sa.ip().to_canonical();
    let unusable = ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || matches!(ip, IpAddr::V4(v4) if v4.is_broadcast());
    if unusable {
        return Err(AddressInputError::Unusable);
    }
    let internal = match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            v4.is_private() || v4.is_link_local() || (a == 100 && (b & 0xC0) == 64)
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.octets();
            (a & 0xFE) == 0xFC || (a == 0xFE && (b & 0xC0) == 0x80)
        }
    };
    Ok(Some(InternetAddress {
        addr: PeerAddr::new(SocketAddr::new(ip, sa.port())),
        internal,
    }))
}

/// `NetError` → UI metni. Görev dosyasındaki dört ileti ([`text`]) burada sabitlenir;
/// diğerleri denetleyicinin [`describe_net_error`]'ından gelir.
pub fn net_error_text(e: &NetError) -> &'static str {
    match e {
        NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed) => text::INVITE_USED,
        NetError::AuthRejected(AuthResultCode::InviteExpired) | NetError::InviteExpired => {
            text::INVITE_EXPIRED
        }
        NetError::PeerKeyMismatch => text::KEY_MISMATCH,
        NetError::ConnectFailed | NetError::Timeout => text::FIREWALL,
        other => describe_net_error(other),
    }
}

/// Davetle katılma bağlamında `NetError` → UI metni. Host anahtarımızı TLS'te reddettiyse
/// ([`NetError::RejectedByPeer`]) davet host'ta artık açık değildir. Arama yalnız yerel süre
/// denetimi geçince yapılır; bu yüzden kalan nedenler kullanım ya da iptaldir (sv-net
/// bunları ayırt edemez) ve metin başkasının kullanmış olabileceğini söyler.
pub fn join_error_text(e: &NetError) -> &'static str {
    match e {
        NetError::RejectedByPeer => text::INVITE_NOT_OPEN,
        other => net_error_text(other),
    }
}

// ---------------------------------------------------------------------------
// Durum makinesi
// ---------------------------------------------------------------------------

/// Oturum yapılandırması.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Davet ömrü (oda bu sürede kapanır).
    pub invite_ttl: Duration,
    /// Eşleşmiş arama penceresi: bu sürede bağlantı yoksa "güvenlik duvarı" iletisi.
    pub call_window: Duration,
    /// Eşleşmiş aramada büyük anahtarlı tarafın (adres biliyorsa) kendisi aramadan önce
    /// beklediği süre (küçük anahtarlı taraf hemen arar; ADR-002 çapraz bağlantı kuralı).
    pub dial_grace: Duration,
    /// Aynı tarafın başarısız aramayı yineleme aralığı.
    pub redial_interval: Duration,
    /// `YenidenBağlanıyor` penceresi (ADR-002: 60 s).
    pub reconnect_window: Duration,
    /// Uyku/ağ değişiminden sonra bağlantı hâlâ açıksa `Bağlı`ya dönmeden önceki yoklama.
    pub reconnect_probe: Duration,
    /// `Bye` gönderildikten sonra bağlantıyı kapatmadan önce tanınan süre (mesajın gitmesi
    /// için).
    pub bye_linger: Duration,
    /// `BağlıGeçici` (SAS onayı bekleniyor) için üst süre: dolunca bağlantı iz bırakmadan
    /// kapanır.
    pub provisional_timeout: Duration,
    /// Davetteki geri döngü (loopback) adaylarını dene (yalnız testler; varsayılan kapalı).
    pub allow_loopback_candidates: bool,
    /// Pipeline yapılandırması (`for_transport` ile kuyruk politikası uç noktadan alınmış).
    pub pipeline: PipelineConfig,
    /// Uç nokta seçenekleri (kuyruk politikasının tek kaynağı; `check_transport`).
    pub endpoint: EndpointOptions,
}

impl Default for SessionConfig {
    fn default() -> Self {
        let endpoint = EndpointOptions::default();
        Self {
            invite_ttl: Duration::from_secs(u64::from(INVITE_DEFAULT_TTL_SECS)),
            call_window: Duration::from_secs(60),
            dial_grace: Duration::from_secs(3),
            redial_interval: Duration::from_secs(2),
            reconnect_window: Duration::from_secs(u64::from(RECONNECT_WINDOW_SECS)),
            reconnect_probe: Duration::from_secs(2),
            bye_linger: Duration::from_millis(300),
            provisional_timeout: Duration::from_secs(120),
            allow_loopback_candidates: false,
            pipeline: PipelineConfig::default().for_transport(&endpoint),
            endpoint,
        }
    }
}

/// Oturum kurulum hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SessionError {
    /// Kayıt deposu.
    #[error("session: secrets store ({0})")]
    Store(SecretsError),
    /// Ağ.
    #[error("session: {0}")]
    Net(NetError),
    /// Pipeline yapılandırması uç noktayla uyuşmuyor.
    #[error("session: pipeline config does not match endpoint options")]
    Config,
    /// Thread ya da çalışma zamanı kurulamadı.
    #[error("session: runtime could not be started")]
    Runtime,
}

/// SAS eşleşme durumu (geçici bağlantı).
#[derive(Debug, Clone, Copy)]
struct Pairing {
    /// Yerel karar (`None`: bekleniyor).
    local: Option<bool>,
    /// Eş `SasConfirmed` gönderdi.
    peer_confirmed: bool,
    /// Onaylanırsa başka bir sabitlenmiş eşin yerini alır.
    replaces_pinned: bool,
}

struct Active<L> {
    link: L,
    peer: PublicKey,
    pairing: Option<Pairing>,
}

/// Süren eşleşmiş arama.
#[derive(Debug, Clone, Copy)]
struct CallAttempt {
    /// Pencere sonu.
    deadline: Instant,
    /// Sıradaki arama zamanı (adres biliniyorsa).
    dial_at: Option<Instant>,
}

/// Dönüşte kullanılan yerel/sabit bilgiler.
struct LocalInfo {
    local: PublicKey,
}

/// G/Ç'siz oturum durum makinesi (ARCHITECTURE §5). Tek thread'den sürülür.
pub struct Session<L: PeerLink> {
    cfg: SessionConfig,
    state: SessionState,
    me: LocalInfo,
    store: Arc<dyn SecretStore>,
    pinned: Option<PublicKey>,
    controller: Controller,
    backend: Option<Box<dyn DeviceBackend>>,
    active: Option<Active<L>>,
    /// `Bye` gönderilmiş, kapanmayı bekleyen bağlantılar.
    closing: Vec<(L, Instant)>,
    room_expires: Option<Instant>,
    /// `BağlıGeçici` sona erme anı.
    provisional_deadline: Option<Instant>,
    joining: bool,
    call: Option<CallAttempt>,
    reconnect_deadline: Option<Instant>,
    reconnect_probe_at: Option<Instant>,
    /// `YenidenBağlanıyor`da sıradaki arama.
    redial_at: Option<Instant>,
    /// Aranacak eş adresi: elle girilen, son bağlanılan ya da depodaki (T006-O3).
    peer_addr: Option<PeerAddr>,
    /// `peer_addr` kullanıcı tarafından girildi: depodaki adreslerden önceliklidir,
    /// başarısız aramada depodakiyle değiştirilmez.
    addr_manual: bool,
    /// Depodaki (DPAPI kaydı) eş adreslerinin bellekteki kopyası, en son bağlanılan önce;
    /// en çok [`MAX_PEER_ADDRS`]. Yalnız sabitlenmiş eş varken dolu.
    stored_addrs: Vec<PeerAddr>,
    /// Katılımcı: süren davet aramasının adayları. Yalnız eşleşme iki taraflı onaylanırsa
    /// depoya yazılır; geçici eşin adresi hiçbir zaman yazılmaz.
    invite_addrs: Vec<PeerAddr>,
    generation: u64,
    /// Sonucu henüz gelmemiş sabit-kip aramanın kuşağı. Aynı anda en çok bir sabit-kip
    /// arama: küçük anahtarlı taraf iki bacak açarsa iki uç farklı bacağı tutabilirdi.
    dial_pending: Option<u64>,
    identity_stale: bool,
    media_on: bool,
    actions: VecDeque<NetAction>,
    events: VecDeque<SessionEvent>,
}

impl<L: PeerLink> core::fmt::Debug for Session<L> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Session")
            .field("state", &self.state)
            .field("paired", &self.pinned.is_some())
            .field("active", &self.active.is_some())
            .finish_non_exhaustive()
    }
}

impl<L: PeerLink> Session<L> {
    /// Yeni oturum. Sabitlenmiş eş depodan okunur. `backend` yoksa (testler) pipeline
    /// başlatılmaz; bağlantının sesi yine açılır.
    pub fn new(
        cfg: SessionConfig,
        store: Arc<dyn SecretStore>,
        local_key: PublicKey,
        backend: Option<Box<dyn DeviceBackend>>,
    ) -> Result<Self, SessionError> {
        cfg.pipeline
            .check_transport(&cfg.endpoint)
            .map_err(|_| SessionError::Config)?;
        let rec = store.load().map_err(SessionError::Store)?;
        let pinned = rec.as_ref().and_then(|r| r.peer().map(|p| p.public_key));
        // Depodaki adresler arama adayıdır; politika süzgecinden geçer (geri döngü).
        let stored_addrs: Vec<PeerAddr> = match (&rec, pinned) {
            (Some(r), Some(_)) => r
                .peer_addrs()
                .filter(|a| storable_addr(&cfg, a))
                .take(MAX_PEER_ADDRS)
                .collect(),
            _ => Vec::new(),
        };
        drop(rec);
        let peer_addr = stored_addrs.first().copied();
        Ok(Self {
            cfg,
            state: SessionState::Idle,
            me: LocalInfo { local: local_key },
            store,
            pinned,
            controller: Controller::new(),
            backend,
            active: None,
            closing: Vec::new(),
            room_expires: None,
            provisional_deadline: None,
            joining: false,
            call: None,
            reconnect_deadline: None,
            reconnect_probe_at: None,
            redial_at: None,
            peer_addr,
            addr_manual: false,
            stored_addrs,
            invite_addrs: Vec::new(),
            generation: 0,
            dial_pending: None,
            identity_stale: false,
            media_on: false,
            actions: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    /// Güncel durum.
    pub const fn state(&self) -> SessionState {
        self.state
    }

    /// Eşleşmiş (sabitlenmiş) eş var mı.
    pub const fn is_paired(&self) -> bool {
        self.pinned.is_some()
    }

    /// Sabitlenmiş eşin anahtarı (uç nokta kurulumu için).
    pub const fn pinned_peer(&self) -> Option<PublicKey> {
        self.pinned
    }

    /// Denetleyici (medya durumu, metrikler).
    pub const fn controller(&self) -> &Controller {
        &self.controller
    }

    /// Etkin bağlantının sesi açıldı mı.
    pub const fn media_enabled(&self) -> bool {
        self.media_on
    }

    /// Eşin bilinen adresi var mı.
    pub const fn knows_peer_address(&self) -> bool {
        self.peer_addr.is_some()
    }

    /// Depoda (DPAPI kaydı) eşin kayıtlı adresi var mı. Adresin kendisi dışarı verilmez.
    pub fn has_stored_peer_address(&self) -> bool {
        !self.stored_addrs.is_empty()
    }

    /// Ağ sürücüsüne sıradaki eylem.
    pub fn next_action(&mut self) -> Option<NetAction> {
        self.actions.pop_front()
    }

    /// UI'ya sıradaki olay.
    pub fn next_event(&mut self) -> Option<SessionEvent> {
        self.events.pop_front()
    }

    fn emit(&mut self, ev: SessionEvent) {
        self.events.push_back(ev);
    }

    /// Durum geçişi. Yalnız [`SessionState::can_transition_to`]'nun izin verdiği kenarlar
    /// kullanılır; izin verilmeyen istek `Idle` üzerinden yapılır (ulaşılamayan durum yok).
    fn go(&mut self, next: SessionState) {
        if self.state == next {
            return;
        }
        if !self.state.can_transition_to(next) {
            tracing::warn!(from = ?self.state, to = ?next, "session: indirect transition via Idle");
            self.state = SessionState::Idle;
            self.emit(SessionEvent::State(SessionState::Idle));
            if next == SessionState::Idle || !SessionState::Idle.can_transition_to(next) {
                return;
            }
        }
        self.state = next;
        self.emit(SessionEvent::State(next));
        self.publish_listening();
    }

    /// Dinleme yalnız oda açıkken ya da görüşme/eşleşmiş arama sırasında.
    fn publish_listening(&mut self) {
        let on = matches!(
            self.state,
            SessionState::Listening
                | SessionState::Connected
                | SessionState::Reconnecting
                | SessionState::Authenticating
                | SessionState::ConnectedProvisional
        ) || (self.state == SessionState::Connecting && self.call.is_some());
        self.actions.push_back(NetAction::SetListening(on));
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    // --- UI komutları -----------------------------------------------------

    /// UI komutu.
    pub fn command(&mut self, cmd: SessionCommand, now: Instant) {
        match cmd {
            SessionCommand::CreateRoom => self.create_room(now),
            SessionCommand::CancelInvite => {
                if self.state == SessionState::Listening {
                    self.close_room();
                    self.go(SessionState::Idle);
                }
            }
            SessionCommand::JoinWithInvite(text) => self.join(&text),
            SessionCommand::CallPairedPeer => self.call_paired(now),
            SessionCommand::ConfirmSas(ok) => self.confirm_sas(ok, now),
            SessionCommand::ReconnectNow => {
                if self.state == SessionState::Reconnecting && self.active.is_none() {
                    // Çapraz bacak kuralı burada da: büyük anahtarlı taraf bekler.
                    self.schedule_redial(now, Duration::ZERO);
                    self.run_timers(now);
                }
            }
            SessionCommand::HangUp => self.hang_up(now, ByeReason::Hangup),
            SessionCommand::ForgetPeer => self.forget_peer(now),
            SessionCommand::RenewIdentity => self.renew_identity(now),
            SessionCommand::AcceptInviteResponse(_) => {
                self.emit(SessionEvent::Error(text::UNSUPPORTED))
            }
            media @ (SessionCommand::SetMuted(_)
            | SessionCommand::SetDeafened(_)
            | SessionCommand::SetNsMode(_)) => {
                let t = self
                    .active
                    .as_mut()
                    .map(|a| &mut a.link as &mut dyn Transport);
                if let Err(e) = self.controller.handle_session(media, t) {
                    // Pipeline'a ulaşmayan komut kirli kalır, `poll` yeniden dener; UI
                    // göstergesi `confirmed` olmadan "uygulandı" demez.
                    tracing::debug!(error = %e, "session: media command pending");
                }
            }
            other => {
                tracing::debug!(?other, "session: unhandled command");
            }
        }
    }

    /// Kullanıcının girdiği eş adresi (bellekte; depodaki adreslerden önceliklidir). Depoya
    /// yalnız sabitlenmiş eşe bu adresle bağlanılınca (bağlantının uzak adresi olarak)
    /// yazılır. Eşleşmiş arama sürüyorsa hemen aranır.
    pub fn set_peer_address(&mut self, addr: PeerAddr) {
        self.peer_addr = Some(addr);
        self.addr_manual = true;
        if self.state == SessionState::Connecting && self.active.is_none() {
            let smaller = self.pinned.is_some_and(|p| self.local_is_smaller(&p));
            let (window, grace) = (self.cfg.call_window, self.cfg.dial_grace);
            let Some(call) = self.call.as_mut() else {
                return;
            };
            if smaller {
                call.dial_at = None;
                self.dial_pinned_now();
            } else if call.dial_at.is_none() {
                // Büyük anahtarlı taraf: aramanın başlangıcından `dial_grace` sonra.
                call.dial_at =
                    Some(call.deadline.checked_sub(window).unwrap_or(call.deadline) + grace);
            }
        }
    }

    fn idle_like(&self) -> bool {
        matches!(
            self.state,
            SessionState::Idle | SessionState::NewInviteRequired
        )
    }

    fn create_room(&mut self, now: Instant) {
        if self.identity_stale {
            self.emit(SessionEvent::Error(text::RESTART_REQUIRED));
            return;
        }
        if !self.idle_like() {
            self.emit(SessionEvent::Error(text::BUSY_LOCAL));
            return;
        }
        self.go(SessionState::Idle);
        self.room_expires = Some(now + self.cfg.invite_ttl);
        self.actions.push_back(NetAction::HostInvite {
            ttl: self.cfg.invite_ttl,
        });
        self.go(SessionState::Listening);
    }

    /// Sürücü: davet oluşturma sonucu.
    pub fn invite_created(&mut self, result: Result<SecretString, NetError>) {
        if self.state != SessionState::Listening {
            // Oda bu arada kapatıldı.
            self.actions.push_back(NetAction::RevokeInvite);
            return;
        }
        match result {
            Ok(code) => self.emit(SessionEvent::InviteReady(code)),
            Err(e) => {
                self.room_expires = None;
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Error(net_error_text(&e)));
            }
        }
    }

    fn close_room(&mut self) {
        self.room_expires = None;
        self.actions.push_back(NetAction::RevokeInvite);
    }

    fn join(&mut self, text_in: &SecretString) {
        if self.identity_stale {
            self.emit(SessionEvent::Error(text::RESTART_REQUIRED));
            return;
        }
        if !self.idle_like() {
            self.emit(SessionEvent::Error(text::BUSY_LOCAL));
            return;
        }
        let invite = match InviteCode::decode(text_in.expose()) {
            Ok(i) => i,
            Err(e) => {
                self.emit(SessionEvent::Error(join_error_text(&e)));
                return;
            }
        };
        if let Err(e) = invite.check_expiry(unix_now()) {
            self.emit(SessionEvent::Error(join_error_text(&e)));
            return;
        }
        if keys_equal(&invite.host_public_key(), &self.me.local) {
            self.emit(SessionEvent::Error(text::OWN_INVITE));
            return;
        }
        let addrs = self.filter_candidates(invite.candidates());
        if addrs.is_empty() {
            self.emit(SessionEvent::Error(text::NO_CANDIDATES));
            return;
        }
        self.go(SessionState::Idle);
        self.joining = true;
        self.invite_addrs.clear();
        self.invite_addrs
            .extend(addrs.iter().copied().take(MAX_PEER_ADDRS));
        let generation = self.next_generation();
        self.actions.push_back(NetAction::DialInvite {
            generation,
            invite: Box::new(invite),
            addrs,
        });
        self.go(SessionState::Connecting);
    }

    /// Politika süzgeci (ARCHITECTURE §3: geri döngüyü politika katmanı süzer).
    fn filter_candidates(&self, list: &CandidateList) -> Vec<PeerAddr> {
        list.as_slice()
            .iter()
            .map(Candidate::socket_addr)
            .filter(|a| self.cfg.allow_loopback_candidates || !a.ip().is_loopback())
            .take(MAX_CANDIDATES)
            .map(PeerAddr::new)
            .collect()
    }

    fn call_paired(&mut self, now: Instant) {
        if self.identity_stale {
            self.emit(SessionEvent::Error(text::RESTART_REQUIRED));
            return;
        }
        let Some(peer) = self.pinned else {
            self.emit(SessionEvent::Error(text::NOT_PAIRED));
            return;
        };
        if !self.idle_like() {
            self.emit(SessionEvent::Error(text::BUSY_LOCAL));
            return;
        }
        self.go(SessionState::Idle);
        let dial_at = self.peer_addr.map(|_| {
            if self.local_is_smaller(&peer) {
                now
            } else {
                now + self.cfg.dial_grace
            }
        });
        self.call = Some(CallAttempt {
            deadline: now + self.cfg.call_window,
            dial_at,
        });
        self.actions.push_back(NetAction::SetPinnedPeer(Some(peer)));
        self.go(SessionState::Connecting);
        if dial_at.is_none() {
            self.emit(SessionEvent::Notice(text::WAITING_FOR_PEER));
        }
        self.run_timers(now);
    }

    fn local_is_smaller(&self, peer: &PublicKey) -> bool {
        self.me.local.cmp_lexicographic(peer) == core::cmp::Ordering::Less
    }

    /// Çapraz bacak kuralı (ADR-002 Ek A): küçük anahtarlı taraf `base` sonra arar, büyük
    /// anahtarlı taraf ayrıca `dial_grace` bekler (karşı tarafın bacağı önce gelsin). Her
    /// arama yolu (ilk arama, yineleme, `YenidenBağlanıyor`, `ReconnectNow`) buradan geçer.
    fn dial_delay(&self, base: Duration) -> Duration {
        match self.pinned {
            Some(peer) if !self.local_is_smaller(&peer) => base + self.cfg.dial_grace,
            _ => base,
        }
    }

    /// `YenidenBağlanıyor`da sıradaki aramayı kurallı gecikmeyle planlar (daha erken bir
    /// plan varsa korunur).
    fn schedule_redial(&mut self, now: Instant, base: Duration) {
        let at = now + self.dial_delay(base);
        self.redial_at = Some(self.redial_at.map_or(at, |t| t.min(at)));
    }

    /// Bekleyen aramaları iptal eder; sonuçları artık gelmez.
    fn cancel_dials(&mut self) {
        self.actions.push_back(NetAction::CancelDials);
        self.dial_pending = None;
        let _ = self.next_generation();
    }

    fn dial_pinned_now(&mut self) {
        let (Some(addr), Some(key)) = (self.peer_addr, self.pinned) else {
            return;
        };
        if self.dial_pending.is_some() {
            // Önceki arama sürüyor; sonucu gelince gerekirse yinelenir.
            return;
        }
        let generation = self.next_generation();
        self.dial_pending = Some(generation);
        self.actions.push_back(NetAction::DialPinned {
            generation,
            addr,
            key,
        });
    }

    fn confirm_sas(&mut self, ok: bool, now: Instant) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(p) = active.pairing.as_mut() else {
            return;
        };
        if p.local.is_some() {
            return;
        }
        p.local = Some(ok);
        if !ok {
            self.end_active(Some(ByeReason::SasRejected), now);
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Ended(text::LOCAL_REJECTED_SAS));
            return;
        }
        if active
            .link
            .send_control(&ControlMessage::SasConfirmed)
            .is_err()
        {
            self.drop_active(CloseCode::Normal);
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Ended(text::PROVISIONAL_CLOSED));
            return;
        }
        self.try_pin(now);
    }

    /// İki onay da geldiyse eşi sabitler ve `Bağlı`ya geçer.
    fn try_pin(&mut self, now: Instant) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let Some(p) = active.pairing else {
            return;
        };
        if p.local != Some(true) || !p.peer_confirmed {
            return;
        }
        let key = active.peer;
        let policy = if p.replaces_pinned {
            PinPolicy::ReplaceConfirmed
        } else {
            PinPolicy::OnlyIfEmpty
        };
        // Eşleşme anındaki adresler: bağlanılan uzak adres, katılımcıysak davetin adayları;
        // aynı eş yeniden eşleşiyorsa eski adresleri sonra gelir. Sabitlemeyle tek yazımda.
        let remote = active.link.remote_addr();
        let same_peer = self.pinned.is_some_and(|k| keys_equal(&k, &key));
        let invite: &[PeerAddr] = if active.link.locally_initiated() {
            &self.invite_addrs
        } else {
            &[]
        };
        let base: &[PeerAddr] = if same_peer { &self.stored_addrs } else { &[] };
        let addrs = self.merged_addrs(remote.iter().chain(invite).chain(base));
        let saved = self.store.load().and_then(|rec| {
            let mut rec = rec.ok_or(SecretsError::Corrupt)?;
            rec.pin_peer(key, unix_now(), policy)?;
            let _ = rec.set_peer_addrs(&addrs)?;
            self.store.save(&rec)
        });
        if let Err(e) = saved {
            tracing::error!(error = %e, "session: pairing could not be stored");
            self.end_active(Some(ByeReason::Hangup), now);
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Error(text::PIN_FAILED));
            return;
        }
        self.pinned = Some(key);
        self.stored_addrs = addrs;
        self.invite_addrs.clear();
        if let Some(a) = self.active.as_mut() {
            a.pairing = None;
            if let Some(r) = a.link.remote_addr() {
                self.peer_addr = Some(r);
                self.addr_manual = false;
            } else if !same_peer {
                // Eski eşin adresi yeni eş için aranmaz.
                self.peer_addr = self.stored_addrs.first().copied();
                self.addr_manual = false;
            }
        }
        self.actions.push_back(NetAction::SetPinnedPeer(Some(key)));
        self.go(SessionState::Connected);
        self.emit(SessionEvent::Paired);
    }

    fn hang_up(&mut self, now: Instant, reason: ByeReason) {
        let was_call = self.active.is_some();
        self.cancel_all();
        if was_call {
            self.end_active(Some(reason), now);
        }
        if self.state != SessionState::Idle {
            self.go(SessionState::Idle);
            if was_call {
                self.emit(SessionEvent::Ended(text::HUNG_UP));
            }
        }
    }

    /// Oda, arama ve yeniden bağlanma zamanlayıcılarını bırakır.
    fn cancel_all(&mut self) {
        self.provisional_deadline = None;
        if self.room_expires.is_some() {
            self.close_room();
        }
        self.joining = false;
        self.call = None;
        self.reconnect_deadline = None;
        self.redial_at = None;
        self.reconnect_probe_at = None;
        self.cancel_dials();
    }

    fn forget_peer(&mut self, now: Instant) {
        let pinned_call = self.active.as_ref().is_some_and(|a| a.pairing.is_none());
        if pinned_call
            || matches!(
                self.state,
                SessionState::Reconnecting | SessionState::Connecting
            )
        {
            self.hang_up(now, ByeReason::PeerForgotten);
        }
        let r = self.store.load().and_then(|rec| match rec {
            Some(mut rec) => {
                if rec.forget_peer() {
                    self.store.save(&rec)
                } else {
                    Ok(())
                }
            }
            None => Ok(()),
        });
        if r.is_err() {
            self.emit(SessionEvent::Error(text::STORE_FAILED));
            return;
        }
        self.pinned = None;
        self.clear_addrs();
        self.actions.push_back(NetAction::SetPinnedPeer(None));
        self.emit(SessionEvent::Notice(text::PEER_FORGOTTEN));
    }

    fn renew_identity(&mut self, now: Instant) {
        if self.state != SessionState::Idle {
            self.hang_up(now, ByeReason::IdentityRenewed);
        }
        let seed = match Identity::generate() {
            Ok(id) => SecretBytes::new(*id.seed().expose()),
            Err(e) => {
                self.emit(SessionEvent::Error(net_error_text(&e)));
                return;
            }
        };
        let r = self.store.load().and_then(|rec| {
            let mut rec = rec.ok_or(SecretsError::Corrupt)?;
            rec.renew_identity(seed);
            self.store.save(&rec)
        });
        if r.is_err() {
            self.emit(SessionEvent::Error(text::STORE_FAILED));
            return;
        }
        self.pinned = None;
        self.clear_addrs();
        self.identity_stale = true;
        self.actions.push_back(NetAction::SetPinnedPeer(None));
        self.emit(SessionEvent::Notice(text::IDENTITY_RENEWED));
    }

    // --- ağ sonuçları -----------------------------------------------------

    /// Sürücü: arama sonucu.
    pub fn dial_result(&mut self, generation: u64, result: Result<L, NetError>, now: Instant) {
        if self.dial_pending == Some(generation) {
            self.dial_pending = None;
        }
        if generation != self.generation {
            if let Ok(mut l) = result {
                if l.link_kind() == LinkKind::Pinned {
                    // Çapraz bağlantıda geç gelen bacak: karşı taraf onu tutmuş olabilir.
                    // Tekilleştirme kuralından geçer (tutulmayan bacak `DuplicateLeg` ile
                    // kapanır, asla `Normal` ile değil).
                    self.link_up(l, now);
                } else {
                    l.close(CloseCode::Normal);
                }
            }
            return;
        }
        match result {
            Ok(link) => self.link_up(link, now),
            Err(e) => self.dial_failed(&e, now),
        }
    }

    fn dial_failed(&mut self, e: &NetError, now: Instant) {
        if self.joining && self.state == SessionState::Connecting {
            self.joining = false;
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Error(join_error_text(e)));
            return;
        }
        let fatal = matches!(e, NetError::PeerKeyMismatch | NetError::RejectedByPeer);
        if !fatal {
            // Sıradaki deneme depodaki bir sonraki adrese (elle girilen adres korunur).
            self.rotate_stored_addr();
        }
        // Eş de bizi arayabilir; pencere içinde yeniden dene (büyük anahtarlı taraf ayrıca
        // bekler).
        let retry_at = now + self.dial_delay(self.cfg.redial_interval);
        if let Some(call) = self.call.as_mut() {
            if fatal {
                self.call = None;
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Error(net_error_text(e)));
            } else {
                call.dial_at = Some(retry_at);
            }
            return;
        }
        if self.state == SessionState::Reconnecting {
            if fatal {
                self.reconnect_deadline = None;
                self.redial_at = None;
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Error(net_error_text(e)));
            } else if self.active.is_none() {
                // Pencere içinde yeniden dene (tam üstel geri çekilme T010).
                self.schedule_redial(now, self.cfg.redial_interval);
            }
        }
    }

    /// Sürücü: dinleyen uçta kabul edilen bağlantı.
    pub fn incoming(&mut self, link: L, now: Instant) {
        self.link_up(link, now);
    }

    fn link_up(&mut self, mut link: L, now: Instant) {
        let Some(peer) = link.peer_public_key() else {
            link.close(CloseCode::ProtocolViolation);
            return;
        };
        match link.link_kind() {
            LinkKind::Invited => self.invited_up(link, peer, now),
            LinkKind::Pinned => self.pinned_up(link, peer, now),
        }
    }

    fn invited_up(&mut self, mut link: L, peer: PublicKey, now: Instant) {
        let expected = if link.locally_initiated() {
            self.joining && self.state == SessionState::Connecting
        } else {
            self.state == SessionState::Listening
        };
        if !expected || self.active.is_some() {
            link.close(CloseCode::Busy);
            return;
        }
        let Some(words) = link.sas_words() else {
            link.close(CloseCode::ProtocolViolation);
            self.joining = false;
            self.close_room();
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Error(text::PROTOCOL));
            return;
        };
        self.joining = false;
        if !link.locally_initiated() {
            // Host: eşin adresi yalnız bağlantının uzak adresidir (iki onaydan sonra).
            self.invite_addrs.clear();
        }
        if self.room_expires.is_some() {
            // Davet tek kullanımlık: geçici bağlantı kurulunca oda kapanır.
            self.close_room();
        }
        self.go(SessionState::Authenticating);
        let replaces_pinned = self.pinned.is_some_and(|k| !keys_equal(&k, &peer));
        self.active = Some(Active {
            link,
            peer,
            pairing: Some(Pairing {
                local: None,
                peer_confirmed: false,
                replaces_pinned,
            }),
        });
        self.provisional_deadline = Some(now + self.cfg.provisional_timeout);
        self.go(SessionState::ConnectedProvisional);
        self.emit(SessionEvent::SasPrompt {
            words: sas_words_text(&words),
            replaces_pinned,
        });
        self.start_media();
    }

    fn pinned_up(&mut self, mut link: L, peer: PublicKey, now: Instant) {
        let Some(pinned) = self.pinned else {
            link.close(CloseCode::AuthFailed);
            return;
        };
        if !keys_equal(&pinned, &peer) {
            // Savunma derinliği: TLS doğrulayıcı bunu zaten reddetmiş olmalı.
            link.close(CloseCode::AuthFailed);
            self.emit(SessionEvent::Error(text::KEY_MISMATCH));
            return;
        }
        if let Some(active) = self.active.as_ref() {
            // Çapraz bağlantı: iki taraf da aynı bacağı tutar (küçük anahtarın başlattığı).
            let keep_new = active.pairing.is_none()
                && self.is_preferred_leg(&link, &peer)
                && !self.is_preferred_leg(&active.link, &active.peer);
            if keep_new {
                self.drop_active(CloseCode::DuplicateLeg);
            } else {
                link.close(CloseCode::DuplicateLeg);
                return;
            }
        }
        let accept = match self.state {
            SessionState::Connecting => self.call.is_some(),
            SessionState::Reconnecting | SessionState::Connected => true,
            // Oda açıkken eşleşmiş kişi ararsa: görüşme olarak kabul edilir, oda kapanır.
            SessionState::Listening => true,
            _ => false,
        };
        if !accept {
            // `Normal` değil: karşı tarafa "kapattı" dedirtmez; arayan yeniden dener.
            link.close(CloseCode::Busy);
            return;
        }
        if self.room_expires.is_some() {
            self.close_room();
        }
        self.call = None;
        self.reconnect_deadline = None;
        self.redial_at = None;
        self.reconnect_probe_at = None;
        // Süren aramalar iptal edilmez (yarıda kesilen bir bağlantı karşı tarafta `Normal`
        // kapanış gibi görünebilir); kuşak ilerler, geç gelen bacak tekilleştirilir.
        let _ = self.next_generation();
        let remote = link.remote_addr();
        if let Some(r) = remote {
            self.peer_addr = Some(r);
            self.addr_manual = false;
        }
        self.active = Some(Active {
            link,
            peer,
            pairing: None,
        });
        if self.state != SessionState::Reconnecting && self.state != SessionState::Connected {
            self.go(SessionState::Authenticating);
        }
        self.go(SessionState::Connected);
        // Yalnız sabitlenmiş eşle `Bağlı`: gerçekten bağlanılan adres depoya (değiştiyse).
        if let Some(r) = remote {
            self.remember_peer_addr(r, peer);
        }
        self.start_media();
        let _ = now;
    }

    /// Adres listesi: verilen sırayla, politika süzgecinden geçen, yinelenmeyen, en çok
    /// [`MAX_PEER_ADDRS`] adres (IPv6 akış etiketi atılır; kayıt biçimiyle aynı).
    fn merged_addrs<'a>(&self, it: impl Iterator<Item = &'a PeerAddr>) -> Vec<PeerAddr> {
        let mut out = Vec::with_capacity(MAX_PEER_ADDRS);
        for a in it {
            if out.len() >= MAX_PEER_ADDRS {
                break;
            }
            let a = normalized(a);
            if storable_addr(&self.cfg, &a) && !out.contains(&a) {
                out.push(a);
            }
        }
        out
    }

    /// Sabitlenmiş eşle bağlanılan adresi listenin başına koyar. Liste değişmediyse depoya
    /// dokunulmaz (her bağlantıda DPAPI okuma/yazma yok). Yazım hatası görüşmeyi bozmaz.
    fn remember_peer_addr(&mut self, addr: PeerAddr, peer: PublicKey) {
        if !self.pinned.is_some_and(|k| keys_equal(&k, &peer)) {
            return;
        }
        let list = self.merged_addrs(core::iter::once(&addr).chain(self.stored_addrs.iter()));
        if list == self.stored_addrs {
            return;
        }
        let r = self.store.load().and_then(|rec| {
            let mut rec = rec.ok_or(SecretsError::Corrupt)?;
            if !rec.peer().is_some_and(|p| keys_equal(&p.public_key, &peer)) {
                return Err(SecretsError::NoPinnedPeer);
            }
            if rec.set_peer_addrs(&list)? {
                self.store.save(&rec)?;
            }
            Ok(())
        });
        match r {
            Ok(()) => self.stored_addrs = list,
            // Adres yazılmaz; yalnız hata türü.
            Err(e) => tracing::warn!(error = %e, "session: peer address not stored"),
        }
    }

    /// Başarısız aramadan sonra depodaki bir sonraki adres (döngüsel). Elle girilen adres
    /// ya da tek adres varsa değişmez.
    fn rotate_stored_addr(&mut self) {
        let n = self.stored_addrs.len();
        if self.addr_manual || n < 2 {
            return;
        }
        let next = self
            .peer_addr
            .and_then(|a| {
                let a = normalized(&a);
                self.stored_addrs.iter().position(|s| *s == a)
            })
            .map_or(0, |i| (i + 1) % n);
        self.peer_addr = self.stored_addrs.get(next).copied();
    }

    /// Eş unutulunca/kimlik yenilenince bellekteki tüm eş adresleri silinir.
    fn clear_addrs(&mut self) {
        self.peer_addr = None;
        self.addr_manual = false;
        self.stored_addrs.clear();
        self.invite_addrs.clear();
    }

    fn is_preferred_leg(&self, link: &L, peer: &PublicKey) -> bool {
        link.locally_initiated() == self.local_is_smaller(peer)
    }

    fn start_media(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let parts = active.link.enable_media();
        self.media_on = parts.is_some();
        let (Some(parts), Some(backend)) = (parts, self.backend.as_mut()) else {
            return;
        };
        let started = self.controller.start_pipeline(
            backend.as_mut(),
            parts.channels,
            parts.net_wake,
            self.cfg.pipeline.clone(),
        );
        match started {
            Ok(()) => {
                let _ = self.controller.announce_media_state(&mut active.link);
            }
            Err(e) => {
                tracing::error!(error = %e, "session: pipeline start failed");
                self.emit(SessionEvent::Error(text::AUDIO_FAILED));
            }
        }
    }

    /// Etkin bağlantıyı `Bye` ile bitirir (kapanış `bye_linger` sonra). Depoya dokunmaz.
    fn end_active(&mut self, reason: Option<ByeReason>, now: Instant) {
        self.controller.stop_pipeline();
        self.media_on = false;
        if let Some(mut a) = self.active.take() {
            if let Some(reason) = reason {
                let _ = a.link.send_control(&ControlMessage::Bye { reason });
            }
            self.closing.push((a.link, now + self.cfg.bye_linger));
        }
    }

    /// Etkin bağlantıyı hemen kapatır.
    fn drop_active(&mut self, code: CloseCode) {
        self.controller.stop_pipeline();
        self.media_on = false;
        if let Some(mut a) = self.active.take() {
            a.link.close(code);
        }
    }

    // --- motor olayları (iskelet; tam yeniden bağlanma T010) --------------

    /// Platform/cihaz olayı. Uyku dönüşü ya da ağ değişimi `Bağlı` görüşmeyi
    /// `YenidenBağlanıyor`'a alır (bağlantı hâlâ açıksa kısa yoklamadan sonra geri döner).
    pub fn engine_event(&mut self, ev: EngineEvent, now: Instant) {
        match ev {
            EngineEvent::ResumedFromSleep | EngineEvent::NetworkChanged => {
                if self.state == SessionState::Connected {
                    self.enter_reconnecting(now);
                    self.reconnect_probe_at = Some(now + self.cfg.reconnect_probe);
                }
                self.emit(SessionEvent::Engine(ev));
            }
            other => {
                let backend = self
                    .backend
                    .as_mut()
                    .map(|b| &mut **b as &mut dyn DeviceBackend);
                if let Err(e) = self.controller.handle_engine(other, backend) {
                    tracing::warn!(error = %e, "session: device event handling failed");
                }
            }
        }
    }

    fn enter_reconnecting(&mut self, now: Instant) {
        self.reconnect_deadline = Some(now + self.cfg.reconnect_window);
        self.go(SessionState::Reconnecting);
    }

    // --- periyodik ----------------------------------------------------------

    /// Periyodik bakım (kontrol thread'i, ~20–100 ms): bağlantı olayları, denetleyici,
    /// alıcı raporu, zamanlayıcılar.
    pub fn tick(&mut self, now: Instant) {
        self.drain_link(now);
        self.controller.poll();
        if let Some(a) = self.active.as_mut()
            && let Some((seq, r)) = self.controller.receiver_report(now)
        {
            a.link.send_report(seq, &r);
        }
        while let Some(ev) = self.controller.next_event() {
            self.emit(SessionEvent::Engine(ev));
        }
        self.run_timers(now);
        let mut i = 0;
        while i < self.closing.len() {
            let due = self.closing.get(i).is_some_and(|(_, t)| now >= *t);
            if due {
                let (mut l, _) = self.closing.swap_remove(i);
                l.close(CloseCode::Normal);
            } else {
                i += 1;
            }
        }
    }

    fn drain_link(&mut self, now: Instant) {
        // Olay sayısı sınırlı: kontrol stream'i sv-net'te hız sınırlıdır.
        for _ in 0..64 {
            let Some(active) = self.active.as_mut() else {
                return;
            };
            let Some(ev) = active.link.poll_event() else {
                return;
            };
            let Some(ev) = self.controller.handle_transport(ev) else {
                continue;
            };
            match ev {
                TransportEvent::Control(ControlMessage::SasConfirmed) => self.peer_confirmed(now),
                TransportEvent::Control(ControlMessage::Bye { reason }) => {
                    self.peer_bye(reason, now);
                }
                TransportEvent::Control(_) => {
                    // CandidateUpdate / BitrateHint / KeepLeg: T009/T010.
                }
                TransportEvent::Closed { code, by_peer } => self.link_closed(code, by_peer, now),
            }
        }
    }

    fn peer_confirmed(&mut self, now: Instant) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        match active.pairing.as_mut() {
            Some(p) if !p.peer_confirmed => {
                p.peer_confirmed = true;
                self.emit(SessionEvent::PeerConfirmedSas);
                self.try_pin(now);
            }
            _ => {
                // Sabitlenmiş kipte ya da tekrar: tel ihlali (sv-net de kapatır).
                let provisional = active.pairing.is_some();
                self.drop_active(CloseCode::ProtocolViolation);
                self.cancel_all();
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Error(if provisional {
                    text::PROVISIONAL_CLOSED
                } else {
                    text::PROTOCOL
                }));
            }
        }
    }

    fn peer_bye(&mut self, reason: ByeReason, now: Instant) {
        let provisional = self.active.as_ref().is_some_and(|a| a.pairing.is_some());
        self.end_active(None, now);
        self.cancel_all();
        self.go(SessionState::Idle);
        self.emit(SessionEvent::Ended(match reason {
            ByeReason::SasRejected => text::PEER_REJECTED_SAS,
            _ if provisional => text::PROVISIONAL_CLOSED,
            ByeReason::PeerForgotten | ByeReason::IdentityRenewed => text::PEER_UNPAIRED,
            _ => text::PEER_HUNG_UP,
        }));
    }

    fn link_closed(&mut self, code: Option<CloseCode>, by_peer: bool, now: Instant) {
        let provisional = self.active.as_ref().is_some_and(|a| a.pairing.is_some());
        self.drop_active(CloseCode::Normal);
        if provisional {
            // Geçici eş: yeniden bağlanma ve kayıt yok (iz bırakmaz).
            self.cancel_all();
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Ended(text::PROVISIONAL_CLOSED));
            return;
        }
        let orderly = by_peer && matches!(code, Some(CloseCode::Normal));
        let duplicate = matches!(code, Some(CloseCode::DuplicateLeg));
        if matches!(
            self.state,
            SessionState::Connected | SessionState::Reconnecting
        ) && !orderly
            && self.pinned.is_some()
        {
            if self.state == SessionState::Connected {
                self.enter_reconnecting(now);
            }
            self.reconnect_probe_at = None;
            // Çapraz bağlantıda karşı taraf bu bacağı kapattıysa diğeri gelmek üzeredir;
            // gelmezse bekleme sonunda aranır. Aksi halde (adres biliniyorsa) küçük
            // anahtarlı taraf hemen, büyük olan `dial_grace` sonra arar.
            let base = if duplicate {
                self.cfg.dial_grace
            } else {
                Duration::ZERO
            };
            self.schedule_redial(now, base);
            self.run_timers(now);
            return;
        }
        self.cancel_all();
        self.go(SessionState::Idle);
        self.emit(SessionEvent::Ended(if orderly {
            text::PEER_HUNG_UP
        } else {
            text::LINK_LOST
        }));
    }

    fn run_timers(&mut self, now: Instant) {
        if let Some(t) = self.provisional_deadline
            && now >= t
        {
            self.provisional_deadline = None;
            if self.state == SessionState::ConnectedProvisional {
                // Onaysız: depoya dokunulmaz, yeniden bağlanma yok.
                self.end_active(Some(ByeReason::Hangup), now);
                self.cancel_all();
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Ended(text::PROVISIONAL_TIMEOUT));
            }
        }
        if let Some(t) = self.room_expires
            && now >= t
            && self.state == SessionState::Listening
        {
            self.close_room();
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Notice(text::ROOM_EXPIRED));
        }
        if let Some(call) = self.call {
            if now >= call.deadline {
                self.call = None;
                self.cancel_dials();
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Notice(text::FIREWALL));
                self.emit(SessionEvent::Engine(EngineEvent::Notice(
                    UserNotice::FirewallMayBlock,
                )));
            } else if let Some(at) = call.dial_at
                && now >= at
                && self.active.is_none()
                && self.dial_pending.is_none()
            {
                if let Some(c) = self.call.as_mut() {
                    c.dial_at = None;
                }
                self.dial_pinned_now();
            }
        }
        if self.state == SessionState::Reconnecting {
            if let Some(at) = self.reconnect_probe_at
                && now >= at
                && self.active.is_some()
            {
                // Bağlantı uyku/ağ değişiminden sağ çıktı.
                self.reconnect_probe_at = None;
                self.reconnect_deadline = None;
                self.go(SessionState::Connected);
            } else if let Some(t) = self.reconnect_deadline
                && now >= t
            {
                self.reconnect_deadline = None;
                self.reconnect_probe_at = None;
                self.drop_active(CloseCode::Normal);
                self.cancel_dials();
                self.go(SessionState::NewInviteRequired);
                self.emit(SessionEvent::Ended(text::NEW_INVITE_REQUIRED));
            } else if let Some(at) = self.redial_at
                && now >= at
                && self.active.is_none()
                && self.dial_pending.is_none()
            {
                self.redial_at = None;
                self.dial_pinned_now();
            }
        }
    }

    /// Kapanış: görüşmeyi `Bye` ile bitirir, bağlantıları kapatır.
    pub fn shutdown(&mut self, now: Instant) {
        self.hang_up(now, ByeReason::Shutdown);
        for (mut l, _) in self.closing.drain(..) {
            l.close(CloseCode::Normal);
        }
    }
}

// ---------------------------------------------------------------------------
// Gerçek sürücü
// ---------------------------------------------------------------------------

/// Eş adresi depoya yazılabilir/depodan aranabilir mi: aranabilir (kapı ≠ 0, belirtilmemiş
/// ya da çok noktaya yayın değil) ve geri döngü politikasına uygun.
fn storable_addr(cfg: &SessionConfig, a: &PeerAddr) -> bool {
    let a = a.expose();
    a.port() != 0
        && !a.ip().is_unspecified()
        && !a.ip().is_multicast()
        && (cfg.allow_loopback_candidates || !a.ip().is_loopback())
}

/// Kayıt biçimiyle aynı biçim: IPv6 akış etiketi saklanmaz (karşılaştırma tutarlı olsun).
fn normalized(a: &PeerAddr) -> PeerAddr {
    match a.expose() {
        SocketAddr::V6(mut v6) => {
            v6.set_flowinfo(0);
            PeerAddr::new(SocketAddr::V6(v6))
        }
        v4 @ SocketAddr::V4(_) => PeerAddr::new(v4),
    }
}

/// UI için atomik durum (kilitsiz okuma).
#[derive(Debug, Default)]
pub struct SharedStatus {
    state: AtomicU8,
    paired: AtomicBool,
    media_on: AtomicBool,
    pipeline_running: AtomicBool,
    user_muted: AtomicBool,
    user_deafened: AtomicBool,
    confirmed: AtomicBool,
    peer_muted: AtomicBool,
    peer_deafened: AtomicBool,
    knows_peer_address: AtomicBool,
    has_stored_peer_address: AtomicBool,
    local_port: AtomicU16,
}

/// [`SharedStatus`]'un anlık görüntüsü.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatusView {
    /// Oturum durumu.
    pub state: SessionState,
    /// Eşleşmiş eş var.
    pub paired: bool,
    /// Etkin bağlantının sesi açık.
    pub media_on: bool,
    /// Ses pipeline'ı çalışıyor.
    pub pipeline_running: bool,
    /// Kullanıcı susturma istedi.
    pub user_muted: bool,
    /// Kullanıcı sağırlaştırma istedi.
    pub user_deafened: bool,
    /// Pipeline istenen medya durumunu uyguladı (`media_status().confirmed`).
    pub confirmed: bool,
    /// Eş susturdu.
    pub peer_muted: bool,
    /// Eş sağırlaştı.
    pub peer_deafened: bool,
    /// Eşin adresi bu çalışmada biliniyor.
    pub knows_peer_address: bool,
    /// Depoda eşin kayıtlı adresi var (adresin kendisi UI'ya verilmez).
    pub has_stored_peer_address: bool,
    /// Yerel UDP portu.
    pub local_port: u16,
}

const ALL_STATES: [SessionState; 8] = [
    SessionState::Idle,
    SessionState::Listening,
    SessionState::Connecting,
    SessionState::Authenticating,
    SessionState::ConnectedProvisional,
    SessionState::Connected,
    SessionState::Reconnecting,
    SessionState::NewInviteRequired,
];

fn state_code(s: SessionState) -> u8 {
    ALL_STATES
        .iter()
        .position(|x| *x == s)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(0)
}

impl SharedStatus {
    /// Okur.
    pub fn view(&self) -> StatusView {
        let r = |a: &AtomicBool| a.load(Ordering::Acquire);
        StatusView {
            state: ALL_STATES
                .get(usize::from(self.state.load(Ordering::Acquire)))
                .copied()
                .unwrap_or_default(),
            paired: r(&self.paired),
            media_on: r(&self.media_on),
            pipeline_running: r(&self.pipeline_running),
            user_muted: r(&self.user_muted),
            user_deafened: r(&self.user_deafened),
            confirmed: r(&self.confirmed),
            peer_muted: r(&self.peer_muted),
            peer_deafened: r(&self.peer_deafened),
            knows_peer_address: r(&self.knows_peer_address),
            has_stored_peer_address: r(&self.has_stored_peer_address),
            local_port: self.local_port.load(Ordering::Acquire),
        }
    }

    fn publish<L: PeerLink>(&self, s: &Session<L>) {
        let w = |a: &AtomicBool, v: bool| a.store(v, Ordering::Release);
        let m = s.controller.media_status();
        let (pm, pd) = s.controller.peer_media();
        self.state.store(state_code(s.state), Ordering::Release);
        w(&self.paired, s.is_paired());
        w(&self.media_on, s.media_on);
        w(&self.pipeline_running, s.controller.pipeline().is_some());
        w(&self.user_muted, m.user_muted);
        w(&self.user_deafened, m.user_deafened);
        w(&self.confirmed, m.confirmed);
        w(&self.peer_muted, pm);
        w(&self.peer_deafened, pd);
        w(&self.knows_peer_address, s.knows_peer_address());
        w(&self.has_stored_peer_address, s.has_stored_peer_address());
    }
}

/// UI göstergesi: istenen susturma durumu ve onayı (T005-D4). `MediaConfirmWatch` UI
/// thread'inde tutulur.
pub fn media_indicator(
    view: &StatusView,
    watch: &mut MediaConfirmWatch,
    now: Instant,
) -> MediaIndicator {
    // Pipeline yokken (görüşme dışı) istenen durum bir sonraki başlangıçta uygulanır;
    // gösterge "uygulandı" der (başlangıç durumu denetleyiciden gelir, T005-N6).
    watch.observe(view.confirmed || !view.media_on, now)
}

/// Ses arka ucu kurucusu (motor thread'inde çağrılır; arka uç `Send` olmak zorunda değil).
pub type BackendFactory = Box<dyn FnOnce() -> Option<Box<dyn DeviceBackend>> + Send>;

/// UI'nın yeni olay geldiğinde uyandırılması (ör. `egui::Context::request_repaint`).
pub type Notifier = Arc<dyn Fn() + Send + Sync>;

/// Davet adayları kaynağı.
#[derive(Debug, Clone)]
pub enum CandidateSource {
    /// Birincil LAN adresi (varsayılan rota arayüzü; paket gönderilmez) + uç nokta portu.
    Auto,
    /// Sabit adresler (testler: loopback). Port 0 → uç noktanın portu.
    Fixed(Vec<SocketAddr>),
}

/// Gerçek sürücü yapılandırması.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// Bağlanılacak yerel adres (ör. `0.0.0.0:port`).
    pub bind: SocketAddr,
    /// Oturum.
    pub session: SessionConfig,
    /// Davet adayları.
    pub candidates: CandidateSource,
    /// Kontrol thread'i periyodu.
    pub tick: Duration,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            session: SessionConfig::default(),
            candidates: CandidateSource::Auto,
            tick: Duration::from_millis(20),
        }
    }
}

/// UI → kontrol thread'i kuyruğunun kapasitesi. Doluysa komut **reddedilir** (çağıran
/// `false` alır); UI hiçbir zaman bloke olmaz (REVIEW T006 DÜŞÜK-9).
pub const CONTROL_QUEUE: usize = 64;
/// Ağ sonuçları (gelen bağlantı, arama sonucu) kuyruğunun kapasitesi. Doluysa gönderen
/// tokio görevi **async** bekler (thread bloklanmaz); bağlantı düşürülmez. Bekleyen görev
/// sayısı süren arama sayısıyla ve sv-net'in kabul sınırlarıyla sınırlıdır.
pub const NET_QUEUE: usize = 16;
/// Kontrol thread'i → UI olay kuyruğunun kapasitesi. Doluysa **en yeni olay atılır** ve
/// sayılır ([`SessionHandle::dropped_events`]); durum atomiklerden okunduğu için UI durumu
/// yine doğrudur.
pub const EVENT_QUEUE: usize = 256;

/// UI'dan gelen girdi.
enum Ctl {
    Command(SessionCommand),
    PeerAddress(SocketAddr),
    Engine(EngineEvent),
    /// Davetin elle internet adayları (sonraki davetten itibaren geçerli).
    InviteExtra(Vec<PeerAddr>),
    /// Ağ kuyruğunda yeni girdi var (yalnız uyandırma; dolu kuyrukta atlanabilir).
    Wake,
}

/// Ağ sürücüsünden gelen girdi.
enum Net {
    Invite(Result<SecretString, NetError>),
    Accepted(QuicTransport),
    Dialed(u64, Result<QuicTransport, NetError>),
}

/// Ağ girdisini kuyruğa koyar (kapasite yoksa async bekler) ve kontrol thread'ini uyandırır.
async fn send_net(
    tx: &tokio::sync::mpsc::Sender<Net>,
    wake: &mpsc::SyncSender<Ctl>,
    n: Net,
) -> bool {
    if tx.send(n).await.is_err() {
        return false;
    }
    let _ = wake.try_send(Ctl::Wake);
    true
}

/// Çalışan oturum: kontrol thread'i + tokio çalışma zamanı. UI yalnız bunun üzerinden
/// konuşur (sınırlı kanal + atomik); hiçbir çağrı bloke etmez.
pub struct SessionHandle {
    tx: mpsc::SyncSender<Ctl>,
    events: mpsc::Receiver<SessionEvent>,
    status: Arc<SharedStatus>,
    stop: Arc<AtomicBool>,
    dropped_events: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl core::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SessionHandle").finish_non_exhaustive()
    }
}

/// Kimliği depodan yükler; kayıt yoksa üretir ve kaydeder. Bozuk kayıt **üzerine yazılmaz**
/// (hata döner).
pub fn load_or_create_identity(store: &dyn SecretStore) -> Result<Identity, SessionError> {
    match store.load().map_err(SessionError::Store)? {
        Some(rec) => Identity::from_seed(SecretBytes::new(*rec.identity_seed().expose()))
            .map_err(SessionError::Net),
        None => {
            let id = Identity::generate().map_err(SessionError::Net)?;
            let rec = SecretRecord::new(SecretBytes::new(*id.seed().expose()));
            store.save(&rec).map_err(SessionError::Store)?;
            Ok(id)
        }
    }
}

/// Varsayılan rotanın yerel arayüz adresi. UDP `connect` yalnız rota seçer, **paket
/// göndermez**; hedef belgelendirme adresidir (TEST-NET-1).
pub fn primary_lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)).ok()?;
    s.connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 9))
        .ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// Davet adayları: önce elle girilen internet adresleri (en çok [`MAX_EXTRA_CANDIDATES`],
/// girildiği sırayla), sonra LAN adresleri ([`CandidateSource`]). Port 0 → uç noktanın
/// portu. Yinelenen adres bir kez yazılır; en çok [`MAX_CANDIDATES`] aday. Adresler loglanmaz.
pub fn invite_candidates(
    src: &CandidateSource,
    extra: &[PeerAddr],
    port: u16,
) -> Result<CandidateList, NetError> {
    let lan: Vec<SocketAddr> = match src {
        CandidateSource::Fixed(v) => v.clone(),
        CandidateSource::Auto => primary_lan_ip()
            .map(|ip| vec![SocketAddr::new(ip, port)])
            .unwrap_or_default(),
    };
    let mut list = CandidateList::new();
    let ordered = extra
        .iter()
        .take(MAX_EXTRA_CANDIDATES)
        .map(PeerAddr::expose)
        .chain(lan);
    for mut a in ordered {
        if a.port() == 0 {
            a.set_port(port);
        }
        let ip = a.ip();
        if ip.is_unspecified() || ip.is_multicast() {
            continue;
        }
        if list.as_slice().iter().any(|c| c.socket_addr() == a) {
            continue;
        }
        if let Ok(c) = Candidate::new(a) {
            let _ = list.push(c);
        }
    }
    if list.as_slice().is_empty() {
        return Err(NetError::Io(std::io::ErrorKind::AddrNotAvailable));
    }
    Ok(list)
}

/// Davetle katılmada tüm adayların toplam deneme süresi (sırayla; ulaşılamayan aday başına
/// sv-net bağlantı süresi ~5 s).
pub const INVITE_DIAL_BUDGET: Duration = Duration::from_secs(20);

async fn dial_invite_all(
    ep: Arc<SvEndpoint>,
    invite: Box<InviteCode>,
    addrs: Vec<PeerAddr>,
) -> Result<QuicTransport, NetError> {
    let mut last = NetError::ConnectFailed;
    for addr in addrs {
        let mut attempt = 0u32;
        loop {
            match ep.dial_invite(addr.expose(), &invite).await {
                Ok(t) => return Ok(t),
                Err(e @ NetError::AuthRejected(AuthResultCode::Busy)) => {
                    // T004-D11: sınırlı bekleme (300 ms … 3 s).
                    let Some(d) = busy_retry_delay(attempt) else {
                        return Err(e);
                    };
                    tokio::time::sleep(d).await;
                    attempt = attempt.saturating_add(1);
                }
                // Host'un kararı: başka adayı denemenin anlamı yok.
                Err(e @ (NetError::AuthRejected(_) | NetError::InviteExpired)) => return Err(e),
                Err(e) => {
                    last = e;
                    break;
                }
            }
        }
    }
    Err(last)
}

struct Driver {
    rt: tokio::runtime::Runtime,
    ep: Arc<SvEndpoint>,
    tx: tokio::sync::mpsc::Sender<Net>,
    wake: mpsc::SyncSender<Ctl>,
    /// Kontrol thread'inin kendi ürettiği sonuç (davet); kanaldan geçmez (kendine yazıp
    /// dolu kuyrukta takılma olmaz). Eylem başına en çok bir.
    local: VecDeque<Net>,
    candidates: CandidateSource,
    /// Elle girilen internet adresleri (yalnız bellekte; davette LAN adaylarından önce).
    extra: Vec<PeerAddr>,
    dials: Vec<tokio::task::JoinHandle<()>>,
}

impl Driver {
    fn exec(&mut self, a: NetAction) {
        match a {
            NetAction::HostInvite { ttl } => {
                let port = self.ep.local_addr().map(|a| a.port()).unwrap_or(0);
                let r = invite_candidates(&self.candidates, &self.extra, port)
                    .and_then(|c| self.ep.host_invite(c, ttl))
                    .map(|(_host, code)| code.encode());
                self.local.push_back(Net::Invite(r));
            }
            NetAction::RevokeInvite => self.ep.revoke_invite(),
            NetAction::SetListening(on) => self.ep.set_listening(on),
            NetAction::SetPinnedPeer(k) => self.ep.set_pinned_peer(k),
            NetAction::DialInvite {
                generation,
                invite,
                addrs,
            } => {
                let ep = self.ep.clone();
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                self.dials.push(self.rt.spawn(async move {
                    // Adaylar sırayla denenir; toplam süre sınırlı (ulaşılamayan aday başına
                    // en çok ~5 s bağlantı süresi).
                    let r = tokio::time::timeout(
                        INVITE_DIAL_BUDGET,
                        dial_invite_all(ep, invite, addrs),
                    )
                    .await
                    .unwrap_or(Err(NetError::Timeout));
                    send_net(&tx, &wake, Net::Dialed(generation, r)).await;
                }));
            }
            NetAction::DialPinned {
                generation,
                addr,
                key,
            } => {
                let ep = self.ep.clone();
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                self.dials.push(self.rt.spawn(async move {
                    let r = ep.dial_pinned(addr.expose(), key).await;
                    send_net(&tx, &wake, Net::Dialed(generation, r)).await;
                }));
            }
            NetAction::CancelDials => {
                for d in self.dials.drain(..) {
                    d.abort();
                }
            }
        }
        self.dials.retain(|d| !d.is_finished());
    }
}

impl SessionHandle {
    /// Oturumu başlatır: kimliği yükler/üretir, uç noktayı bağlar (dinleme kapalı), kontrol
    /// thread'ini başlatır.
    pub fn start(
        cfg: RuntimeConfig,
        store: Arc<dyn SecretStore>,
        backend: Option<BackendFactory>,
        notify: Option<Notifier>,
    ) -> Result<Self, SessionError> {
        cfg.session
            .pipeline
            .check_transport(&cfg.session.endpoint)
            .map_err(|_| SessionError::Config)?;
        let identity = load_or_create_identity(store.as_ref())?;
        let local_key = identity.public_key();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("sv-net")
            .enable_all()
            .build()
            .map_err(|_| SessionError::Runtime)?;
        let ep = {
            let _g = rt.enter();
            SvEndpoint::bind(cfg.bind, identity, cfg.session.endpoint).map_err(SessionError::Net)?
        };
        ep.set_listening(false);
        let ep = Arc::new(ep);
        let status = Arc::new(SharedStatus::default());
        status.local_port.store(
            ep.local_addr().map(|a| a.port()).unwrap_or(0),
            Ordering::Release,
        );
        let (tx, rx) = mpsc::sync_channel::<Ctl>(CONTROL_QUEUE);
        let (ntx, nrx) = tokio::sync::mpsc::channel::<Net>(NET_QUEUE);
        let (etx, erx) = mpsc::sync_channel::<SessionEvent>(EVENT_QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let dropped_events = Arc::new(AtomicU64::new(0));
        // Kabul döngüsü: kuyruk doluysa kabul async bekler (fazlasını sv-net sınırlar).
        {
            let ep = ep.clone();
            let (ntx, wake) = (ntx.clone(), tx.clone());
            rt.spawn(async move {
                while let Ok(a) = ep.accept().await {
                    if !send_net(&ntx, &wake, Net::Accepted(a.transport)).await {
                        break;
                    }
                }
            });
        }
        let st = status.clone();
        let wake = tx.clone();
        let stop_t = stop.clone();
        let dropped_t = dropped_events.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), SessionError>>();
        let thread = std::thread::Builder::new()
            .name("sv-session".into())
            .spawn(move || {
                let backend = backend.and_then(|f| f());
                let mut session =
                    match Session::<QuicTransport>::new(cfg.session, store, local_key, backend) {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::error!(error = %e, "session: init failed");
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                ep.set_pinned_peer(session.pinned_peer());
                st.publish(&session);
                let _ = ready_tx.send(Ok(()));
                let mut driver = Driver {
                    rt,
                    ep,
                    tx: ntx,
                    wake,
                    local: VecDeque::new(),
                    candidates: cfg.candidates,
                    extra: Vec::new(),
                    dials: Vec::new(),
                };
                let mut io = LoopIo {
                    ctl: rx,
                    net: nrx,
                    events: etx,
                    stop: stop_t,
                    dropped_events: dropped_t,
                };
                run_loop(
                    &mut session,
                    &mut driver,
                    &mut io,
                    &st,
                    notify.as_ref(),
                    cfg.tick,
                );
                // Kuyrukta kalan bağlantılar `Busy` ile kapanır (karşıya "kapattı" denmez).
                io.net.close();
                while let Ok(n) = io.net.try_recv() {
                    match n {
                        Net::Accepted(mut t) | Net::Dialed(_, Ok(mut t)) => {
                            t.close(CloseCode::Busy);
                        }
                        _ => {}
                    }
                }
                session.shutdown(Instant::now());
                while let Some(a) = session.next_action() {
                    driver.exec(a);
                }
                driver.ep.set_listening(false);
                // `Bye`'ın gitmesi için kısa süre; çalışma zamanı sonra kapanır.
                std::thread::sleep(Duration::from_millis(100));
                let Driver { rt, .. } = driver;
                rt.shutdown_timeout(Duration::from_millis(500));
            })
            .map_err(|_| SessionError::Runtime)?;
        let mut handle = Self {
            tx,
            events: erx,
            status,
            stop,
            dropped_events,
            thread: Some(thread),
        };
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(handle),
            Ok(Err(e)) => {
                handle.stop();
                Err(e)
            }
            Err(_) => {
                handle.stop();
                Err(SessionError::Runtime)
            }
        }
    }

    /// UI komutu (bloke etmez). `false`: kuyruk dolu ([`CONTROL_QUEUE`]) ya da oturum
    /// kapanmış; komut **atıldı**, UI kullanıcıya bildirir.
    #[must_use = "dolu kuyrukta komut reddedilir"]
    pub fn command(&self, cmd: SessionCommand) -> bool {
        self.tx.try_send(Ctl::Command(cmd)).is_ok()
    }

    /// Eşin adresi (kullanıcı girdi; yalnız bellekte). `false`: reddedildi (bkz.
    /// [`Self::command`]).
    #[must_use = "dolu kuyrukta adres reddedilir"]
    pub fn set_peer_address(&self, addr: SocketAddr) -> bool {
        self.tx.try_send(Ctl::PeerAddress(addr)).is_ok()
    }

    /// Davete elle eklenecek internet adresleri (ör. modemin dış IP'si); sonraki
    /// `CreateRoom`'dan itibaren LAN adaylarından **önce** yazılır. Boş liste temizler. En çok
    /// [`MAX_EXTRA_CANDIDATES`] kullanılır. Yalnız bellekte; loglanmaz. `false`: reddedildi
    /// (bkz. [`Self::command`]).
    #[must_use = "dolu kuyrukta adres reddedilir"]
    pub fn set_invite_extra_candidates(&self, addrs: &[InternetAddress]) -> bool {
        let v = addrs
            .iter()
            .take(MAX_EXTRA_CANDIDATES)
            .map(InternetAddress::peer_addr)
            .collect();
        self.tx.try_send(Ctl::InviteExtra(v)).is_ok()
    }

    /// Yalnız testler: doğrulamasız ham aday (ör. geri döngü). Ürün kodu
    /// [`Self::set_invite_extra_candidates`] kullanır. Ürün (release) derlemesinde yoktur:
    /// yalnız `debug_assertions` açık derlemede (`cargo test` varsayılanı) ya da
    /// `test-util` özelliğiyle derlenir; ürün kodu bunu çağırırsa `cargo build --release`
    /// derlenmez.
    #[cfg(any(debug_assertions, feature = "test-util"))]
    #[doc(hidden)]
    #[must_use]
    pub fn set_invite_extra_candidates_unchecked(&self, addrs: Vec<PeerAddr>) -> bool {
        self.tx.try_send(Ctl::InviteExtra(addrs)).is_ok()
    }

    /// Platform olayı (T011 yayıcıları). `false`: reddedildi (bkz. [`Self::command`]).
    pub fn engine_event(&self, ev: EngineEvent) -> bool {
        self.tx.try_send(Ctl::Engine(ev)).is_ok()
    }

    /// Dolu olay kuyruğu yüzünden atılan UI olayı sayısı.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Acquire)
    }

    /// Sıradaki UI olayı (bloke etmez).
    pub fn try_event(&self) -> Option<SessionEvent> {
        self.events.try_recv().ok()
    }

    /// Atomik durum.
    pub fn status(&self) -> StatusView {
        self.status.view()
    }

    /// Kapatır: görüşmeyi `Bye` ile bitirir ve thread'i bekler.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        // Bayrak kuyruk dolu olsa da görülür (en geç bir tick sonra); uyandırma isteğe bağlı.
        self.stop.store(true, Ordering::Release);
        let _ = self.tx.try_send(Ctl::Wake);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Kontrol thread'inin kanal uçları.
struct LoopIo {
    ctl: mpsc::Receiver<Ctl>,
    net: tokio::sync::mpsc::Receiver<Net>,
    events: mpsc::SyncSender<SessionEvent>,
    stop: Arc<AtomicBool>,
    dropped_events: Arc<AtomicU64>,
}

fn apply_net(session: &mut Session<QuicTransport>, n: Net, now: Instant) {
    match n {
        Net::Invite(r) => session.invite_created(r),
        Net::Accepted(t) => session.incoming(t, now),
        Net::Dialed(g, r) => session.dial_result(g, r, now),
    }
}

fn run_loop(
    session: &mut Session<QuicTransport>,
    driver: &mut Driver,
    io: &mut LoopIo,
    status: &SharedStatus,
    notify: Option<&Notifier>,
    tick: Duration,
) {
    loop {
        let mut next = match io.ctl.recv_timeout(tick) {
            Ok(i) => Some(i),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if io.stop.load(Ordering::Acquire) {
            return;
        }
        // Tur başına sınırlı girdi: zamanlayıcılar aç kalmaz.
        for _ in 0..CONTROL_QUEUE {
            let Some(input) = next.take() else {
                break;
            };
            let now = Instant::now();
            match input {
                Ctl::Command(c) => session.command(c, now),
                Ctl::PeerAddress(a) => session.set_peer_address(PeerAddr::new(a)),
                Ctl::Engine(e) => session.engine_event(e, now),
                Ctl::InviteExtra(v) => driver.extra = v,
                Ctl::Wake => {}
            }
            next = io.ctl.try_recv().ok();
        }
        for _ in 0..NET_QUEUE {
            let Ok(n) = io.net.try_recv() else {
                break;
            };
            apply_net(session, n, Instant::now());
        }
        session.tick(Instant::now());
        // Eylemler ve kontrol thread'inin kendi sonuçları (davet) sınırlı turda işlenir.
        for _ in 0..4 {
            while let Some(a) = session.next_action() {
                driver.exec(a);
            }
            let Some(n) = driver.local.pop_front() else {
                break;
            };
            apply_net(session, n, Instant::now());
        }
        // Durum olaylardan önce yayımlanır: olayı alan UI tutarlı durumu okur.
        status.publish(session);
        let mut any = false;
        while let Some(e) = session.next_event() {
            match io.events.try_send(e) {
                Ok(()) => any = true,
                Err(mpsc::TrySendError::Full(_)) => {
                    // UI boşaltmıyor: en yeni olay atılır (durum atomiklerdedir).
                    io.dropped_events.fetch_add(1, Ordering::AcqRel);
                }
                Err(mpsc::TrySendError::Disconnected(_)) => return,
            }
        }
        if any && let Some(n) = notify {
            n();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn sas_wordlist_is_unique_and_complete() {
        let mut seen = HashSet::new();
        for i in 0..u16::try_from(SAS_WORDLIST_LEN).unwrap() {
            let w = sas_word(i).unwrap();
            assert_eq!(w.chars().count(), 4, "{i}");
            assert!(seen.insert(w), "tekrar eden kelime: {i}");
        }
        assert_eq!(seen.len(), 2048);
        assert!(sas_word(2048).is_none());
        assert!(sas_word(u16::MAX).is_none());
    }

    #[test]
    fn sas_words_follow_vowel_harmony() {
        for i in 0..2048u16 {
            let w: Vec<char> = sas_word(i).unwrap().chars().collect();
            let back = matches!(w[1], 'a' | 'ı' | 'o' | 'u');
            assert_eq!(w[3], if back { 'a' } else { 'e' });
        }
    }

    #[test]
    fn state_codes_roundtrip() {
        for s in ALL_STATES {
            let st = SharedStatus::default();
            st.state.store(state_code(s), Ordering::Release);
            assert_eq!(st.view().state, s);
        }
    }

    #[test]
    fn required_error_texts_are_produced_from_net_error() {
        assert_eq!(
            net_error_text(&NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed)),
            text::INVITE_USED
        );
        assert_eq!(
            net_error_text(&NetError::InviteExpired),
            text::INVITE_EXPIRED
        );
        assert_eq!(
            net_error_text(&NetError::AuthRejected(AuthResultCode::InviteExpired)),
            text::INVITE_EXPIRED
        );
        assert_eq!(
            net_error_text(&NetError::PeerKeyMismatch),
            text::KEY_MISMATCH
        );
        assert_eq!(net_error_text(&NetError::Timeout), text::FIREWALL);
        assert!(
            text::FIREWALL.contains("güvenlik duvarı engelliyor olabilir")
                || text::FIREWALL.contains("Güvenlik duvarı engelliyor olabilir")
        );
        assert!(text::INVITE_USED.contains("zaten kullanılmış"));
        assert!(text::INVITE_EXPIRED.contains("süresi dolmuş"));
        assert!(text::KEY_MISMATCH.contains("anahtar uyuşmuyor"));
    }

    #[test]
    fn candidates_for_fixed_and_rejects_empty() {
        let a: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let l = invite_candidates(&CandidateSource::Fixed(vec![a]), &[], 0).unwrap();
        assert_eq!(l.as_slice().len(), 1);
        assert!(invite_candidates(&CandidateSource::Fixed(vec![]), &[], 0).is_err());
        // Port 0 → uç noktanın portu; o da 0 ise geçersiz aday.
        let z: SocketAddr = "127.0.0.1:0".parse().unwrap();
        assert!(invite_candidates(&CandidateSource::Fixed(vec![z]), &[], 0).is_err());
        let l = invite_candidates(&CandidateSource::Fixed(vec![z]), &[], 4242).unwrap();
        assert_eq!(l.as_slice()[0].socket_addr().port(), 4242);
    }

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn internet_address_parsing() {
        let ok = |s: &str| parse_internet_address(s).unwrap().unwrap();
        // Port yok → 0 (uç noktanın portu sonra konur).
        let a = ok(" 203.0.113.7 ");
        assert_eq!(a.peer_addr().expose(), sa("203.0.113.7:0"));
        assert!(!a.looks_internal());
        assert_eq!(
            ok("203.0.113.7:47820").peer_addr().expose(),
            sa("203.0.113.7:47820")
        );
        // IPv6: çıplak, köşeli parantezli, köşeli parantez + port.
        assert_eq!(
            ok("2001:db8::7").peer_addr().expose(),
            sa("[2001:db8::7]:0")
        );
        assert_eq!(
            ok("[2001:db8::7]").peer_addr().expose(),
            sa("[2001:db8::7]:0")
        );
        assert_eq!(
            ok("[2001:db8::7]:47820").peer_addr().expose(),
            sa("[2001:db8::7]:47820")
        );
        // IPv4 eşlemeli IPv6 → IPv4.
        assert_eq!(
            ok("::ffff:203.0.113.9").peer_addr().expose(),
            sa("203.0.113.9:0")
        );
        // Boş → yok.
        assert_eq!(parse_internet_address("   "), Ok(None));
        // Geçersiz: alan adı, çöp, köşeli parantezsiz IPv6+port, port taşması, çok uzun.
        for bad in [
            "modem.example.com",
            "example.com:47820",
            "1.2.3",
            "1.2.3.4:",
            "1.2.3.4:70000",
            "2001:db8::7:47820:x",
            "[1.2.3.4]",
            "[2001:db8::7",
            "abc",
        ] {
            assert_eq!(
                parse_internet_address(bad),
                Err(AddressInputError::Invalid),
                "{bad}"
            );
        }
        let long = "1".repeat(INTERNET_ADDRESS_MAX_LEN + 1);
        assert_eq!(
            parse_internet_address(&long),
            Err(AddressInputError::Invalid)
        );
        assert_eq!(
            parse_internet_address("203.0.113.7:0"),
            Err(AddressInputError::PortZero)
        );
        // Kullanılamaz: loopback, 0.0.0.0, çok noktaya yayın, yayın (IPv4/IPv6).
        for bad in [
            "127.0.0.1",
            "127.1.2.3:5000",
            "0.0.0.0",
            "224.0.0.1",
            "239.1.2.3:5000",
            "255.255.255.255",
            "::1",
            "[::1]:5000",
            "::",
            "ff02::1",
            "::ffff:127.0.0.1",
        ] {
            assert_eq!(
                parse_internet_address(bad),
                Err(AddressInputError::Unusable),
                "{bad}"
            );
        }
        // İç ağ: kabul edilir ama işaretlenir.
        for internal in [
            "192.168.1.20",
            "10.0.0.5:47820",
            "172.16.0.1",
            "172.31.255.254",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.1.1",
            "fd12:3456::1",
            "fe80::1",
        ] {
            assert!(ok(internal).looks_internal(), "{internal}");
        }
        for public in ["172.32.0.1", "100.128.0.1", "100.63.255.255", "2001:db8::1"] {
            assert!(!ok(public).looks_internal(), "{public}");
        }
        // Hata metinleri dolu ve adres içermez.
        for e in [
            AddressInputError::Invalid,
            AddressInputError::Unusable,
            AddressInputError::PortZero,
        ] {
            assert!(!address_input_error_text(e).is_empty());
        }
    }

    #[test]
    fn internet_address_debug_does_not_leak() {
        let a = parse_internet_address("203.0.113.77:47820")
            .unwrap()
            .unwrap();
        let d = format!("{a:?}");
        assert!(!d.contains("203.0.113") && !d.contains("47820"), "{d}");
        let e = parse_internet_address("bad.203.0.113.77").unwrap_err();
        assert!(!format!("{e:?}").contains("203"));
    }

    #[test]
    fn extra_candidates_come_first_then_lan() {
        let ext = [
            parse_internet_address("203.0.113.7")
                .unwrap()
                .unwrap()
                .peer_addr(),
            parse_internet_address("[2001:db8::7]:5000")
                .unwrap()
                .unwrap()
                .peer_addr(),
        ];
        let lan = CandidateSource::Fixed(vec![sa("192.168.1.20:0"), sa("203.0.113.7:0")]);
        let l = invite_candidates(&lan, &ext, 47820).unwrap();
        let got: Vec<SocketAddr> = l.as_slice().iter().map(Candidate::socket_addr).collect();
        assert_eq!(
            got,
            vec![
                sa("203.0.113.7:47820"),
                sa("[2001:db8::7]:5000"),
                sa("192.168.1.20:47820"),
            ],
            "elle aday önce, port 0 → uç nokta portu, yinelenen bir kez"
        );
        // En çok MAX_EXTRA_CANDIDATES elle aday; LAN'a yer kalır.
        let many: Vec<PeerAddr> = (1..=8u8)
            .map(|i| {
                PeerAddr::new(SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::new(198, 51, 100, i)),
                    1,
                ))
            })
            .collect();
        let l = invite_candidates(
            &CandidateSource::Fixed(vec![sa("192.168.1.20:9")]),
            &many,
            1,
        )
        .unwrap();
        assert_eq!(l.as_slice().len(), MAX_EXTRA_CANDIDATES + 1);
        assert_eq!(
            l.as_slice().last().map(Candidate::socket_addr),
            Some(sa("192.168.1.20:9"))
        );
        // Boş elle liste: bugünkü davranış.
        let l =
            invite_candidates(&CandidateSource::Fixed(vec![sa("192.168.1.20:9")]), &[], 1).unwrap();
        assert_eq!(l.as_slice().len(), 1);
    }
}
