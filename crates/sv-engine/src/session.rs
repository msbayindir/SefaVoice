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
//! - Dinleme yalnız oda açıkken (`Listening`) ya da görüşme/eşleşmiş arama sırasında açıktır;
//!   T016-B: ayrıca **hazır bekleme** açıkken (kullanıcı ayarı, varsayılan kapalı) ve eşleşilmiş
//!   kişi varken `Boşta` durumunda — o zaman yalnız sabitlenmiş anahtar kabul edilir (TLS) ve
//!   gelen arama **çalar**: kullanıcı elle kabul edene kadar ses akmaz, mikrofon açılmaz.
//!
//! Bu modülde ses sıcak yolu yoktur: tümü kontrol thread'inde çalışır (allocation serbest).

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sv_core::engine::{ConnectionMode, EngineEvent, SessionCommand, SessionState, UserNotice};
use sv_core::net::CloseCode;
use sv_core::net::control::{
    AuthResultCode, ByeReason, Candidate, CandidateList, ControlMessage, MAX_CANDIDATES,
};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::limits::{
    INVITE_DEFAULT_TTL_SECS, KEEP_LEG_WINDOW_MS, RECONNECT_BACKOFF_MAX_MS,
    RECONNECT_BACKOFF_MIN_MS, RECONNECT_WINDOW_SECS,
};
use sv_core::net::transport::{DatagramChannels, Transport, TransportEvent};
use sv_core::pipeline::PttConfig;
use sv_core::redact::{LegId, PeerAddr, PublicKey, SasWords, SecretBytes, SecretString};
use sv_core::signal::WakeSignal;
use sv_net::discovery::stun::StunConfig;
use sv_net::error::NetError;
use sv_net::identity::Identity;
use sv_net::invite::{
    AddressCode, AddressCodeError, CodeKind, InviteCode, ResponseCode, code_kind,
};
use sv_net::punch::{LegInfo, select_leg, select_leg_invite};
use sv_net::transport::{
    ConnMode, EndpointOptions, Ipv6State, QuicTransport, SvEndpoint, unix_now,
};
use sv_net::verifier::keys_equal;
use sv_secrets::store::{MAX_PEER_ADDRS, PinPolicy, SecretRecord, SecretStore, SecretsError};

use crate::adapt::EncoderAdapter;
use crate::controller::{
    Controller, JitterPolicyFactory, MediaConfirmWatch, MediaIndicator, RxChainFactory,
    TxChainFactory, busy_retry_delay, describe_net_error,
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
    /// Bacak kimliği (ADR-002 Ek A; TLS exporter). `None`: `KeepLeg` yeteneğini iki ucun
    /// birlikte bildirmediği bağlantı (v1.0 eşi; testlerde sahte bağlantılar) —
    /// tekilleştirme turu atlanır, T006 tek bacak kuralı uygulanır.
    fn leg_id(&self) -> Option<LegId> {
        None
    }
    /// Davet kipinde bu uç davetin sahibi (host) mu. Tek yönlü davette host her zaman dinleyen
    /// taraftır; iki yönlü davette host katılımcıyı da arar (T010).
    fn is_invite_host(&self) -> bool {
        !self.locally_initiated()
    }
    /// T016-B: bu bağlantıda arama çalar mı (sabitlenmiş kip ve **iki uç da** `RING`
    /// yeteneğini bildirdi). `false` (v1.1 ve öncesi eş; testlerin varsayılan sahte bağlantısı):
    /// bugünkü kural — bağlantı kurulunca ses.
    fn rings(&self) -> bool {
        false
    }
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

    fn leg_id(&self) -> Option<LegId> {
        // Karışık sürüm (T010 inceleme ORTA-1): eş `KeepLeg` yeteneğini bildirmediyse (v1.0)
        // ya da biz bildirmiyorsak bacak kimliği kullanılmaz; iki uç da T006 tek bacak
        // kuralını uygular (aynı iki `Hello`'yu gördükleri için aynı kararı verirler).
        if !self.keeps_legs() {
            return None;
        }
        QuicTransport::leg_id(self).ok()
    }

    fn is_invite_host(&self) -> bool {
        QuicTransport::is_invite_host(self)
    }

    fn rings(&self) -> bool {
        QuicTransport::rings(self)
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
    /// T016-A: eşleşmiş aramada dış adresi yenile. Sürücü **yalnız STUN onayı açıksa** tek
    /// sorgu yapar (kapalıyken hiçbir şey; DNS/paket yok); bulunan adres görüşme içi aday
    /// güncellemesine girer.
    RefreshExternal,
    /// Dinlemeyi aç/kapat.
    SetListening(bool),
    /// Uç noktanın sabitlenmiş eşini ayarla.
    SetPinnedPeer(Option<PublicKey>),
    /// Davetle ara (adaylar [`DIAL_STAGGER`] arayla kademeli paralel; `AuthRejected(Busy)`
    /// için aday başına sınırlı bekleme; toplam [`INVITE_DIAL_BUDGET`]). Sonuç
    /// [`Session::dial_result`] ile `generation` taşıyarak bildirilir.
    DialInvite {
        /// Arama kuşağı (eski sonuçlar atılır).
        generation: u64,
        /// Davet.
        invite: Arc<InviteCode>,
        /// Denenecek adresler (süzülmüş).
        addrs: Vec<PeerAddr>,
    },
    /// Sabitlenmiş eşi ara: adresler [`DIAL_STAGGER`] arayla kademeli paralel denenir, ilk
    /// başarı kazanır (ORTA-2/D4). Yanlış anahtarlı adres [`Session::dial_addr_mismatch`] ile
    /// bildirilir; hiç başarı yoksa tek hata gelir.
    DialPinned {
        /// Arama kuşağı.
        generation: u64,
        /// Adresler (ilk: birincil hedef; en çok [`MAX_CANDIDATES`]).
        addrs: Vec<PeerAddr>,
        /// Beklenen anahtar.
        key: PublicKey,
    },
    /// Süren aramaları bırak (sonuçları gelirse kuşak uyuşmaz, kapatılır).
    CancelDials,
    /// T016-B hazır bekleme: her adrese QUIC soketinden tek, 20 baytlık yoklama (yanıt
    /// beklenmez). Yalnız hazır bekleme açık, eş eşleşmiş, durum `Boşta` ve adres son
    /// [`PROBE_MAX_AGE`] içinde el sıkışmasıyla kanıtlanmışsa.
    Probe {
        /// Yoklanacak adresler (en çok [`MAX_PEER_ADDRS`]).
        addrs: Vec<PeerAddr>,
    },
    /// İki yönlü davet, katılımcı: `Some` → uç nokta host'un aramasını kabul eder ve yanıt
    /// kodu üretilir (sonuç [`Session::response_created`]); `None` → katılımcı rolü biter.
    Joining(Option<Arc<InviteCode>>),
    /// İki yönlü davet, host: yanıt kodunu etkin davete karşı doğrula ve katılımcının
    /// adaylarını delme penceresi boyunca **paralel** ara. Her başarılı bacak
    /// [`Session::dial_result`] ile aynı kuşakla gelir; hiç başarı yoksa tek hata gelir.
    DialJoiner {
        /// Arama kuşağı.
        generation: u64,
        /// Yanıt kodu (MAC sürücüde, etkin davetle doğrulanır).
        response: Box<ResponseCode>,
        /// Aranacak adresler (politika süzgecinden geçmiş).
        addrs: Vec<PeerAddr>,
        /// Delme penceresi.
        window: Duration,
    },
    /// T016-C: adres kodu üret. Adaylar davet/yanıt koduyla aynı kaynaktan (elle girilenler,
    /// onay açıksa **tek** STUN sorgusu, yerel arayüzler); onay kapalıyken hiçbir dış istek
    /// yok. Sonuç [`Session::address_code_created`] ile gelir.
    AddressCode,
}

impl core::fmt::Debug for NetAction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HostInvite { ttl } => f.debug_struct("HostInvite").field("ttl", ttl).finish(),
            Self::RevokeInvite => f.write_str("RevokeInvite"),
            Self::RefreshExternal => f.write_str("RefreshExternal"),
            Self::SetListening(on) => f.debug_tuple("SetListening").field(on).finish(),
            Self::SetPinnedPeer(k) => f.debug_tuple("SetPinnedPeer").field(&k.is_some()).finish(),
            Self::DialInvite {
                generation, addrs, ..
            } => f
                .debug_struct("DialInvite")
                .field("generation", generation)
                .field("addrs", &addrs.len())
                .finish_non_exhaustive(),
            Self::DialPinned {
                generation, addrs, ..
            } => f
                .debug_struct("DialPinned")
                .field("generation", generation)
                .field("addrs", &addrs.len())
                .finish_non_exhaustive(),
            Self::CancelDials => f.write_str("CancelDials"),
            Self::Probe { addrs } => f
                .debug_struct("Probe")
                .field("addrs", &addrs.len())
                .finish(),
            Self::Joining(i) => f.debug_tuple("Joining").field(&i.is_some()).finish(),
            Self::DialJoiner {
                generation, addrs, ..
            } => f
                .debug_struct("DialJoiner")
                .field("generation", generation)
                .field("addrs", &addrs.len())
                .finish_non_exhaustive(),
            Self::AddressCode => f.write_str("AddressCode"),
        }
    }
}

/// UI'ya giden oturum olayı. `Debug` davet metni ve SAS kelimesi basmaz.
pub enum SessionEvent {
    /// Durum değişti.
    State(SessionState),
    /// Oda açıldı: paylaşılacak davet metni (kopyala düğmesi; loglanmaz).
    InviteReady(SecretString),
    /// İki yönlü davet, katılımcı: host'a geri gönderilecek yanıt kodu (kopyala düğmesi;
    /// IP içerir, loglanmaz).
    ResponseReady(SecretString),
    /// T016-C: eşleşilmiş kişiye gönderilecek adres kodu (kopyala düğmesi; IP içerir,
    /// loglanmaz).
    AddressCodeReady(SecretString),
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
            Self::ResponseReady(_) => f.write_str("ResponseReady([REDACTED])"),
            Self::AddressCodeReady(_) => f.write_str("AddressCodeReady([REDACTED])"),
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
    pub const INVITE_USED: &str = "Bu davet kodu zaten kullanılmış. Yeni bir davet iste.";
    /// Davet süresi dolmuş.
    pub const INVITE_EXPIRED: &str = "Davet kodunun süresi dolmuş. Yeni bir davet iste.";
    /// Davet host'ta artık açık değil. Süre yerelde denetlenip geçtiği için kalan nedenler
    /// kullanım ya da iptaldir (host yeniden başlaması da iptal sayılır); ayırt edilemez.
    pub const INVITE_NOT_OPEN: &str = "Bu davet zaten kullanılmış ya da iptal edilmiş. Sen kullanmadıysan başkası kullanmış olabilir; davet sahibine haber ver.";
    /// Anahtar uyuşmuyor.
    pub const KEY_MISMATCH: &str = "Karşı tarafın kimliği beklenenden farklı (anahtar uyuşmuyor). Güvenlik için bağlantı kurulmadı.";
    /// Güvenlik duvarı.
    pub const FIREWALL: &str = "Karşı tarafa ulaşılamadı. Güvenlik duvarı engelliyor olabilir; iki tarafta da uygulamanın açık olduğundan emin ol.";
    /// Kendi davetini yapıştırdı.
    pub const OWN_INVITE: &str = "Bu senin kendi davetin. Kodu karşı tarafa gönder.";
    /// Davette denenebilir adres yok.
    pub const NO_CANDIDATES: &str = "Davet kodunda kullanılabilir adres yok. Yeni bir davet iste.";
    /// Eşleşmiş kimse yok.
    pub const NOT_PAIRED: &str = "Henüz eşleşmiş kimse yok. Önce davetle eşleş.";
    /// Meşgul (başka işlem sürerken).
    pub const BUSY_LOCAL: &str = "Önce süren görüşmeyi bitir ya da daveti iptal et.";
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
    pub const PIN_FAILED: &str = "Eşleşme kaydedilemedi. Bağlantı kapatıldı; yeniden dene.";
    /// Görüşme olağan bitti.
    pub const HUNG_UP: &str = "Görüşme sona erdi.";
    /// Karşı taraf kapattı.
    pub const PEER_HUNG_UP: &str = "Karşı taraf görüşmeyi kapattı.";
    /// Karşı taraf eşleşmeyi sildi ya da kimliğini yeniledi.
    pub const PEER_UNPAIRED: &str = "Karşı taraf eşleşmeyi sildi ya da kimliğini yeniledi. Yeniden konuşmak için yeni davetle eşleş.";
    /// Bağlantı koptu.
    pub const LINK_LOST: &str = "Bağlantı koptu.";
    /// Davet süresi doldu (host).
    pub const ROOM_EXPIRED: &str = "Davetin süresi doldu; davet kapatıldı.";
    /// Yeniden bağlanma penceresi doldu.
    pub const NEW_INVITE_REQUIRED: &str =
        "Yeniden bağlanılamadı. Eşleşmiş kişiyi yeniden ara ya da yeni davet oluştur.";
    /// Eş unutuldu.
    pub const PEER_FORGOTTEN: &str = "Eşleşme silindi.";
    /// Kimlik yenilendi.
    pub const IDENTITY_RENEWED: &str =
        "Kimlik yenilendi ve eşleşme silindi. Geçerli olması için uygulamayı yeniden başlat.";
    /// Kimlik yenileme bekliyor.
    pub const RESTART_REQUIRED: &str = "Kimlik yenilendi; önce uygulamayı yeniden başlat.";
    /// Kayıt okunamadı/yazılamadı.
    pub const STORE_FAILED: &str = "Kayıt dosyası okunamadı ya da yazılamadı.";
    /// İşlem bu durumda yapılamaz.
    pub const UNSUPPORTED: &str = "Bu işlem bu sürümde desteklenmiyor.";
    /// Yanıt kodu çözülemedi ya da bu davete ait değil.
    pub const RESPONSE_INVALID: &str = "Yanıt kodu bu davete ait değil ya da hatalı kopyalanmış. Karşı taraftan yanıt kodunu yeniden iste.";
    /// Yanıt kodu yalnız oda açıkken girilir.
    pub const RESPONSE_NO_ROOM: &str = "Yanıt kodu yalnız açık bir davet varken girilebilir. Önce davet kodu oluştur ve arkadaşına gönder.";
    /// Yanıt kodu kabul edildi; katılımcı aranıyor.
    pub const RESPONSE_ACCEPTED: &str = "Yanıt kodu alındı; karşı taraf aranıyor.";
    /// Yanıt kodundaki adreslere ulaşılamadı; host beklemeye devam eder.
    pub const RESPONSE_UNREACHABLE: &str = "Yanıt kodundaki adreslere ulaşılamadı. Davetin açık; karşı tarafın bağlanmasını bekliyorsun.";
    /// Katılımcı: doğrudan ulaşılamadı, yanıt kodu bekleniyor.
    pub const WAITING_FOR_HOST: &str = "Karşı tarafa doğrudan ulaşılamadı. Yanıt kodunu karşı tarafa gönder; o yapıştırınca bağlantı iki yönden denenir.";
    /// Ses aygıtı açılamadı.
    pub const AUDIO_FAILED: &str = "Ses aygıtı açılamadı. Mikrofon/hoparlör bağlantısını ve Windows gizlilik ayarlarını kontrol et.";
    /// Eş adresi bilinmiyor.
    pub const WAITING_FOR_PEER: &str = "Karşı tarafın aramasını bekliyorsun. Karşı tarafın adresini biliyorsan girip aramayı başlatabilirsin.";
    /// Yalnız eşleşmiş eş kabul edilir.
    pub const PROTOCOL: &str = "Karşı taraftan beklenmeyen mesaj geldi; bağlantı kapatıldı.";
    /// Elle girilen internet adresi iç ağ aralığında (uyarı; reddedilmez).
    pub const INTERNAL_ADDRESS_WARNING: &str = "Bu bir iç ağ adresi gibi görünüyor; internet üzerinden çalışmaz. Modeminin dış IP adresini gir.";
    /// Adres çözümlenemedi.
    pub const ADDRESS_INVALID: &str = "İnternet adresi anlaşılamadı. Yalnız IP adresi gir, ör. 203.0.113.7 ya da 203.0.113.7:47820. Alan adı kullanılamaz.";
    /// IPv6 ayarı kapalıyken elle girilen IPv6 adresi (T024).
    pub const ADDRESS_IPV6_UNSUPPORTED: &str =
        "IPv6 kapalı. Ayarlar'dan açabilirsin ya da IPv4 adresi gir.";
    /// Kullanılamayan adres türü.
    pub const ADDRESS_UNUSABLE: &str = "Bu adres kullanılamaz (yerel döngü, 0.0.0.0, yayın ya da çok noktaya yayın adresi). Modeminin dış IP adresini gir.";
    /// Port 0.
    pub const ADDRESS_PORT_ZERO: &str =
        "Port 0 olamaz. Portu boş bırak ya da 1–65535 arasında bir değer gir.";
    /// T016-A, katılımcı: davette yalnız ev içi (özel/bağlantı-yerel) adres var ve ilk arama
    /// ulaşamadı ([`WAITING_FOR_HOST`] yerine; bekleme sürer).
    pub const PEER_INVITE_LAN_ONLY_WAIT: &str = "Karşı tarafın davet kodunda yalnız ev içi adres var; ayrı evlerdeyseniz doğrudan ulaşılamaz. Yanıt kodunu karşı tarafa gönder. Olmazsa karşı taraf \"Dış adresimi otomatik bul\"u açıp yeni bir davet oluştursun.";
    /// T016-A, katılımcı: aynı durumda bekleme bitti ([`FIREWALL`] yerine).
    pub const PEER_INVITE_LAN_ONLY: &str = "Karşı tarafa ulaşılamadı: davet kodunda yalnız ev içi adres var. Aynı evdeyseniz Windows güvenlik duvarı engelliyor olabilir. Ayrı evlerdeyseniz bu kodla bağlanılamaz; karşı taraf \"Dış adresimi otomatik bul\"u açıp yeni bir davet oluştursun.";
    /// T016-B: arayan tarafa — aranan taraf reddetti.
    pub const PEER_REJECTED_CALL: &str = "Karşı taraf aramayı kabul etmedi.";
    /// T016-B: arayan tarafa — 45 sn içinde yanıt yok.
    pub const NO_ANSWER: &str = "Karşı taraf aramayı yanıtlamadı.";
    /// T016-B: aranan tarafa — arayan vazgeçti ya da süre doldu; hazır beklemeye dönüldü.
    pub const MISSED_CALL: &str = "Cevapsız arama";
    /// T016-B: aranan taraf "Reddet"e bastı.
    pub const YOU_REJECTED: &str = "Aramayı reddettin.";
    /// T016-B: arayan taraf "Vazgeç"e bastı.
    pub const CALL_CANCELLED: &str = "Arama iptal edildi.";
    /// T016-C: adres kodu çözülemedi (biçim/sağlama/uzunluk).
    pub const ADDRESS_CODE_INVALID: &str = "Adres kodu anlaşılamadı ya da hatalı kopyalanmış. Karşı taraftan yeni bir adres kodu iste.";
    /// T016-C: adres kodu alanına davet kodu yapıştırıldı.
    pub const ADDRESS_CODE_IS_INVITE: &str = "Bu bir davet kodu, adres kodu değil. Davet kodunu \"Bana davet geldi\" adımındaki kutuya yapıştır.";
    /// T016-C: adres kodu alanına yanıt kodu yapıştırıldı.
    pub const ADDRESS_CODE_IS_RESPONSE: &str = "Bu bir yanıt kodu, adres kodu değil. Yanıt kodu, davetin açıkken \"Yanıt kodunu yapıştır\" düğmesiyle girilir.";
    /// T016-C: davet ya da yanıt kodu alanına adres kodu yapıştırıldı.
    pub const ADDRESS_CODE_WRONG_FIELD: &str = "Bu bir adres kodu, davet ya da yanıt kodu değil. Adres kodunu \"Arama ulaşmıyor mu?\" bölümündeki adres kodu kutusuna yapıştır.";
    /// T016-C: kullanıcı kendi adres kodunu yapıştırdı.
    pub const ADDRESS_CODE_OWN: &str = "Bu senin kendi adres kodun. Kodu eşleştiğin kişiye gönder.";
    /// T016-C: koddaki adreslerin hiçbiri kullanılamaz (süzgeçten geçen yok).
    pub const ADDRESS_CODE_NO_USABLE: &str =
        "Adres kodunda kullanılabilir adres yok. Karşı taraftan yeni bir adres kodu iste.";
    /// T016-C: adres kodu kabul edildi (sonraki aramada denenecek).
    pub const ADDRESS_CODE_ACCEPTED: &str = "Adres kodu alındı. Şimdi \"Ara\"ya bas: koddaki adresler yalnız bu aramada (10 dakika içinde) denenir.";
    /// T016-C: kendi adres kodumuzda yalnız ev içi adres var ve STUN kullanılmadı.
    pub const ADDRESS_CODE_LAN_ONLY: &str = "Adres kodunda yalnız ev içi adres var; ayrı evlerdeyseniz işe yaramaz. Ayarlar → Bağlantı'da \"Dış adresimi otomatik bul\"u açıp kodu yeniden oluştur.";
    /// T024: kendi kodumuzdaki (davet, yanıt, adres kodu) tek dış adres IPv6 ve STUN kullanılmadı.
    pub const OWN_CODE_V6_ONLY: &str = "Kodunda dış adres olarak yalnız IPv6 adresin var. Arkadaşının internetinde IPv6 yoksa ve ayrı evlerdeyseniz bağlantı kurulamaz. O durumda Ayarlar → Bağlantı'da \"Dış adresimi otomatik bul\"u açıp kodu yeniden oluştur.";
    /// T016-C: STUN açık ama dış adres bulunamadı.
    pub const ADDRESS_CODE_STUN_FAILED: &str = "Dış adresin bulunamadı; adres kodunda yalnız bu bilgisayarın yerel adresleri var. Biraz sonra kodu yeniden oluşturmayı dene.";
    /// T016-C: adres kodu üretilemedi.
    pub const ADDRESS_CODE_FAILED: &str =
        "Adres kodu oluşturulamadı: bu bilgisayarın ağ adresi bulunamadı.";
    /// T016-A, host: yanıt kodunda yalnız ev içi adres var ve ulaşılamadı
    /// ([`RESPONSE_UNREACHABLE`] yerine; oda açık kalır).
    pub const RESPONSE_LAN_ONLY: &str = "Yanıt kodundaki adreslere ulaşılamadı: kodda yalnız ev içi adres var. Davetin açık. Aynı evdeyseniz Windows güvenlik duvarı engelliyor olabilir. Ayrı evlerdeyseniz karşı taraf \"Dış adresimi otomatik bul\"u açıp davete yeniden katılsın ve yeni yanıt kodunu göndersin.";

    /// T019: every text above, so the app's translation table can be checked against it
    /// (the texts stay the stable keys; the engine knows no language). Completeness is checked
    /// against this module's source (`tests::text_all_is_complete`).
    pub const ALL: &[&str] = &[
        INVITE_USED,
        INVITE_EXPIRED,
        INVITE_NOT_OPEN,
        KEY_MISMATCH,
        FIREWALL,
        OWN_INVITE,
        NO_CANDIDATES,
        NOT_PAIRED,
        BUSY_LOCAL,
        PEER_REJECTED_SAS,
        LOCAL_REJECTED_SAS,
        PROVISIONAL_TIMEOUT,
        PROVISIONAL_CLOSED,
        PIN_FAILED,
        HUNG_UP,
        PEER_HUNG_UP,
        PEER_UNPAIRED,
        LINK_LOST,
        ROOM_EXPIRED,
        NEW_INVITE_REQUIRED,
        PEER_FORGOTTEN,
        IDENTITY_RENEWED,
        RESTART_REQUIRED,
        STORE_FAILED,
        UNSUPPORTED,
        RESPONSE_INVALID,
        RESPONSE_NO_ROOM,
        RESPONSE_ACCEPTED,
        RESPONSE_UNREACHABLE,
        WAITING_FOR_HOST,
        AUDIO_FAILED,
        WAITING_FOR_PEER,
        PROTOCOL,
        INTERNAL_ADDRESS_WARNING,
        ADDRESS_INVALID,
        ADDRESS_IPV6_UNSUPPORTED,
        ADDRESS_UNUSABLE,
        ADDRESS_PORT_ZERO,
        PEER_INVITE_LAN_ONLY_WAIT,
        PEER_INVITE_LAN_ONLY,
        PEER_REJECTED_CALL,
        NO_ANSWER,
        MISSED_CALL,
        YOU_REJECTED,
        CALL_CANCELLED,
        ADDRESS_CODE_INVALID,
        ADDRESS_CODE_IS_INVITE,
        ADDRESS_CODE_IS_RESPONSE,
        ADDRESS_CODE_WRONG_FIELD,
        ADDRESS_CODE_OWN,
        ADDRESS_CODE_NO_USABLE,
        ADDRESS_CODE_ACCEPTED,
        ADDRESS_CODE_LAN_ONLY,
        OWN_CODE_V6_ONLY,
        ADDRESS_CODE_STUN_FAILED,
        ADDRESS_CODE_FAILED,
        RESPONSE_LAN_ONLY,
    ];
}

// ---------------------------------------------------------------------------
// Adres sınıfı notları (T016-A; yalnız yerel bilgi, protokol değişmez)
// ---------------------------------------------------------------------------

/// Bir kod (davet/yanıt) üretilirken yapılan STUN sorgusunun sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StunOutcome {
    /// Sorgu yapılmadı (onay kapalı).
    #[default]
    Off,
    /// Dış adres bulundu.
    Found,
    /// Sunucu yanıt vermedi ya da yanıt kullanılamadı.
    Failed,
    /// Sorgu sürerken onay geri alındı (iptal; sonuç kullanılmadı).
    Cancelled,
    /// T024: sonuç kullanılmadı (kapalı ya da iptal) ve kendi kodumuzdaki tek dış adres türü
    /// IPv6 ([`v6_only_external`]).
    UnusedV6Only,
}

/// Kendi kodumuzun (davet ya da yanıt) adres notu: adres içermez.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodeNote {
    /// Koddaki adreslerin hepsi ev içi (özel ya da bağlantı-yerel; [`lan_only`]).
    pub lan_only: bool,
    /// Bu kod için STUN sorgusunun sonucu.
    pub stun: StunOutcome,
}

/// Kendi kodumuz için kullanıcıya gösterilecek uyarı (metinler `sv-app`'te).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnCodeWarning {
    /// Kodda yalnız ev içi adres var ve STUN kapalı.
    LanOnlyStunOff,
    /// STUN açık ama dış adres bulunamadı.
    StunFailed,
    /// T024: STUN kullanılmadı ve kodun tek dış adresi IPv6: karşı tarafta IPv6 yoksa ve ayrı
    /// evlerdelerse bağlanılamaz.
    V6OnlyStunOff,
}

impl CodeNote {
    /// Uyarı (yoksa `None`). STUN başarısızsa her durumda; yalnız ev içi adres ve STUN
    /// kullanılmadıysa (kapalı/iptal) "STUN kapalı" uyarısı.
    pub const fn warning(self) -> Option<OwnCodeWarning> {
        match self.stun {
            StunOutcome::Failed => Some(OwnCodeWarning::StunFailed),
            StunOutcome::Off | StunOutcome::Cancelled if self.lan_only => {
                Some(OwnCodeWarning::LanOnlyStunOff)
            }
            StunOutcome::UnusedV6Only => Some(OwnCodeWarning::V6OnlyStunOff),
            _ => None,
        }
    }
}

/// Adreslerin **hepsi** ev içi mi: boş olmayan liste ve her adres özel (RFC 1918, ULA) ya da
/// bağlantı-yerel. Genel, paylaşılan/overlay (100.64/10) ve geri döngü adresi bulunan liste
/// `false` (geri döngü yalnız testlerde aday olur; uyarı üretmez).
pub fn lan_only(addrs: impl IntoIterator<Item = SocketAddr>) -> bool {
    use sv_net::discovery::candidates::{AddrClass, classify_ip};
    let mut any = false;
    for a in addrs {
        any = true;
        if !matches!(
            classify_ip(a.ip()),
            AddrClass::Private | AddrClass::LinkLocal
        ) {
            return false;
        }
    }
    any
}

/// Listedeki tek dış adres türü genel IPv6 mı (T024): en az bir genel IPv6 var, öbürlerinin
/// hepsi ev içi. Yalnız **kendi** kodumuz için kullanılır (karşı tarafta IPv6 yoksa ve ayrı
/// evlerdelerse kod işe yaramaz); IPv6 soketi yokken kendi kodumuzda genel IPv6 bulunmaz.
pub fn v6_only_external(addrs: impl IntoIterator<Item = SocketAddr>) -> bool {
    use sv_net::discovery::candidates::{AddrClass, classify_ip};
    let mut v6 = false;
    for a in addrs {
        match classify_ip(a.ip()) {
            AddrClass::PublicV6 => v6 = true,
            AddrClass::Private | AddrClass::LinkLocal => {}
            _ => return false,
        }
    }
    v6
}

/// Gerçek IPv6 adresi mi (IPv4-eşlemeli değil).
fn is_v6(a: &PeerAddr) -> bool {
    a.expose().ip().to_canonical().is_ipv6()
}

/// Kayıt sırası için dış adres sınıfı mı (genel IPv4/IPv6 ya da paylaşılan/overlay).
fn is_external(a: &PeerAddr) -> bool {
    use sv_net::discovery::candidates::{AddrClass, classify_ip};
    matches!(
        classify_ip(a.expose().ip()),
        AddrClass::PublicV4 | AddrClass::PublicV6 | AddrClass::SharedOrOverlay
    )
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

    /// İç ağ aralığında mı (192.168/16, 10/8, 172.16/12, 100.64/10, bağlantı-yerel, IPv6 ULA).
    /// Reddedilmez; UI uyarı gösterir.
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
    /// Geçerli ama IPv6 (IPv4-eşlemeli değil) ve IPv6 ayarı kapalı (T024): uç nokta yalnız
    /// IPv4 dinler. Eşten gelen kodlardaki IPv6 adayları bundan etkilenmez (yalnız bu elle
    /// girdi ayrıştırıcısı).
    Ipv6Unsupported,
}

/// Hata → UI metni.
pub const fn address_input_error_text(e: AddressInputError) -> &'static str {
    match e {
        AddressInputError::Invalid => text::ADDRESS_INVALID,
        AddressInputError::Unusable => text::ADDRESS_UNUSABLE,
        AddressInputError::PortZero => text::ADDRESS_PORT_ZERO,
        AddressInputError::Ipv6Unsupported => text::ADDRESS_IPV6_UNSUPPORTED,
    }
}

/// IPv6 ayarı kapalıyken [`parse_internet_address_with`]: IPv6 her biçimde
/// [`AddressInputError::Ipv6Unsupported`]'tır.
pub fn parse_internet_address(input: &str) -> Result<Option<InternetAddress>, AddressInputError> {
    parse_internet_address_with(input, false)
}

/// Elle girilen internet adresini ayrıştırır: `IPv4`, `IPv4:port` (IPv4-eşlemeli IPv6 da) ve
/// `ipv6` (ayar açık; T024) ise `[IPv6]:port`, `[IPv6]`, `IPv6`. Ayar kapalıyken IPv6 tanınır ama
/// [`AddressInputError::Ipv6Unsupported`] ile reddedilir. IPv6 bağlantı-yerel adres başka
/// cihazda anlamsızdır: [`AddressInputError::Unusable`]. Alan adı çözümlenmez (dış ağ isteği
/// yok). Boş metin `Ok(None)`.
pub fn parse_internet_address_with(
    input: &str,
    ipv6: bool,
) -> Result<Option<InternetAddress>, AddressInputError> {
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
        IpAddr::V6(_) if !ipv6 => return Err(AddressInputError::Ipv6Unsupported),
        IpAddr::V6(v6) if v6.is_unicast_link_local() => return Err(AddressInputError::Unusable),
        IpAddr::V6(v6) => v6.is_unique_local(),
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
    /// Küçük anahtarlı taraf (karar veren) yalnız eşin başlattığı bacağı gördüyse ve kendi
    /// araması sürüyorsa kendi bacağını en çok bu kadar bekler (ADR-002 Ek A kural 1).
    pub leg_settle: Duration,
    /// Büyük anahtarlı taraf `KeepLeg` bildirimini bekacak bacağı en çok bu kadar tutar
    /// (ADR-002 Ek A: 3 s); karar veren taraf bu süreden önce gelen yeni bacağı çift sayar.
    pub keep_leg_window: Duration,
    /// İki yönlü davette host'un yanıt kodundaki adresleri arama (delme) penceresi.
    pub punch_window: Duration,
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
    /// Yalnız testler (T016-A DÜŞÜK-3): öğrenilen/kayıtlı adres süzgeci belgeleme ve kıyaslama
    /// bloklarını (192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24, 198.18.0.0/15, 2001:db8::/32)
    /// kabul etsin. Varsayılan kapalı; **sürüm derlemesinde etkisizdir** (`cfg!(debug_assertions)`).
    #[doc(hidden)]
    pub allow_reserved_test_addrs: bool,
    /// T016-B: hazır beklemede yoklama aralığı (varsayılan [`PROBE_INTERVAL`], 20 s).
    pub probe_interval: Duration,
    /// T016-B: çalan aramanın yanıtsız kalabileceği süre (varsayılan [`RING_TIMEOUT`], 45 s);
    /// dolunca iki tarafta da arama biter (arayanda "yanıtlamadı", arananda "Cevapsız arama").
    pub ring_timeout: Duration,
    /// Yalnız testler (T016-D9): öğrenilen adreslerin kalıcı yazım aralığı. **Sürüm
    /// derlemesinde etkisizdir** (her zaman [`LEARNED_PERSIST_MIN_INTERVAL`]).
    #[doc(hidden)]
    pub learned_persist_interval: Duration,
    /// Yalnız testler (T016-B DÜŞÜK-2): duvar saati kaynağı (Unix s). **Sürüm derlemesinde
    /// etkisizdir** (her zaman sistem saati, [`unix_now`]).
    #[doc(hidden)]
    pub wall_clock: fn() -> u64,
    /// T024: IPv6 soketi istensin mi (ayar `network.v6_enabled`; varsayılan kapalı). Kapalıyken
    /// IPv6 soketi hiç açılmaz ve hiçbir koda yerel IPv6 adayı girmez. Oturum başlarken okunur.
    pub ipv6_enabled: bool,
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
            // T010: iki taraf aynı anda arar (delik açma); tekilleştirme `KeepLeg` ile.
            dial_grace: Duration::ZERO,
            redial_interval: Duration::from_secs(2),
            leg_settle: Duration::from_millis(500),
            keep_leg_window: Duration::from_millis(u64::from(KEEP_LEG_WINDOW_MS)),
            punch_window: Duration::from_secs(15),
            reconnect_window: Duration::from_secs(u64::from(RECONNECT_WINDOW_SECS)),
            reconnect_probe: Duration::from_secs(2),
            bye_linger: Duration::from_millis(300),
            provisional_timeout: Duration::from_secs(120),
            allow_loopback_candidates: false,
            allow_reserved_test_addrs: false,
            probe_interval: PROBE_INTERVAL,
            ring_timeout: RING_TIMEOUT,
            learned_persist_interval: LEARNED_PERSIST_MIN_INTERVAL,
            wall_clock: unix_now,
            ipv6_enabled: false,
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
    /// Bu bağlantının SAS kelimeleri (T012 DÜŞÜK-1): `invited_up`'ta bir kez türetilir,
    /// bağlantıyla (`Active`) birlikte düşer; `Debug`'ı redaktedir.
    words: SasWords,
}

struct Active<L> {
    link: L,
    peer: PublicKey,
    pairing: Option<Pairing>,
    /// T016-B: çalan bağlantıda iki tarafın kabulü (yalnız `L::rings()` ve aramaya henüz iki
    /// taraf da onay vermemişken `Some`). `Some` iken ses kapalıdır, pipeline başlatılmaz.
    ring: Option<RingGate>,
}

/// T016-B çalma kapısı: ses yalnız iki kabul de gelince başlar.
#[derive(Debug, Clone, Copy)]
struct RingGate {
    /// Gelen arama (aranan taraf) mı: yerel kabul kullanıcıdan beklenir.
    incoming: bool,
    /// Yerel kabul (`CallAccepted` gönderildi).
    local: bool,
    /// Eşin `CallAccepted`'ı alındı.
    peer: bool,
    /// Yanıtsız kalma sınırı.
    deadline: Instant,
}

/// Süren eşleşmiş arama.
#[derive(Debug, Clone, Copy)]
struct CallAttempt {
    /// Pencere sonu.
    deadline: Instant,
    /// Sıradaki arama zamanı (adres biliniyorsa).
    dial_at: Option<Instant>,
}

/// Karar bekleyen bacak (ADR-002 Ek A): ses ve SAS yalnız tutulacak bacak seçildikten sonra.
struct PendingLeg<L> {
    link: L,
    peer: PublicKey,
    leg: LegId,
    since: Instant,
}

/// Aynı anda karar bekleyen en çok bacak sayısı (fazlası `Busy` ile kapanır).
pub const MAX_PENDING_LEGS: usize = 4;

/// Giden aday güncellemeleri arasındaki en kısa süre.
pub const CANDIDATE_UPDATE_MIN_INTERVAL: Duration = Duration::from_secs(5);
/// Gelen aday güncellemesi kovası: en çok bu kadar art arda kabul edilir…
pub const CANDIDATE_UPDATE_BURST: u32 = 3;
/// …ve kova bu aralıkla bir dolar (fazlası atılır).
pub const CANDIDATE_UPDATE_REFILL: Duration = Duration::from_secs(5);
/// Bellekte tutulan, eşin bildirdiği en çok adres.
pub const MAX_LEARNED_ADDRS: usize = MAX_CANDIDATES;
/// T016-A ORTA-2: kalıcı kayıtta (en çok [`MAX_PEER_ADDRS`]) eşin bildirdiği adreslerin
/// alabileceği en çok yuva; kalan yuvalar bağlı olunan ve önceden kayıtlı adreslere kalır.
pub const MAX_PERSISTED_LEARNED: usize = 2;
/// T024: kalıcı kayıtta en çok bu kadar IPv6 adresi. IPv6 geçici adresleri sık değişir; eskileri
/// IPv4 yuvalarını doldurmasın diye yeni adres öncekinin yerini alır.
pub const MAX_STORED_V6: usize = 1;
/// T016-A DÜŞÜK-2: eşin bildirdiği adreslerin kalıcı kayda yazımı görüşme sırasında en çok bu
/// aralıkla bir (eşin güdümündeki DPAPI yazımı sınırlı); görüşme bağlantısı kapanırken
/// (değişiklik varsa) bir son yazım.
pub const LEARNED_PERSIST_MIN_INTERVAL: Duration = Duration::from_secs(60);

/// T016-B: hazır beklemede yoklama aralığı (kullanıcı kararı 2026-12-14).
pub const PROBE_INTERVAL: Duration = Duration::from_secs(20);
/// T016-B: el sıkışmasıyla en son bu süreden önce kanıtlanmış adres yoklanmaz (entegratör
/// kararı 2026-12-14: 14 gün temassız adrese yoklama bırakılır).
pub const PROBE_MAX_AGE: Duration = Duration::from_secs(14 * 24 * 3600);
/// T016-B: çalan aramanın yanıtsız kalabileceği süre.
pub const RING_TIMEOUT: Duration = Duration::from_secs(45);
/// T016-B: reddedilen ya da yanıtsız kalan aramadan sonra aynı eşin yeniden çalabilmesi için
/// geçmesi gereken süre (motor tarafı sınır).
pub const RERING_BLOCK: Duration = Duration::from_secs(5);
/// T016-B: aynı adresin kanıt zamanı en çok bu aralıkla yeniden yazılır (her bağlantıda DPAPI
/// yazımı olmasın; zaman kabadır).
pub const PROOF_REFRESH: Duration = Duration::from_secs(3600);

/// T016-C: yapıştırılan adres kodunun adresleri en çok bu süre (ya da sonraki eşleşmiş arama
/// bitene kadar; hangisi önce dolarsa) tutulur.
pub const ADDRESS_CODE_TTL: Duration = Duration::from_secs(10 * 60);
/// T016-C: adres kodundan alınan en çok dış (genel IPv4/IPv6, paylaşılan/overlay) adres.
pub const MAX_CODE_PUBLIC: usize = 2;
/// T016-C: adres kodundan alınan en çok ev içi (özel/bağlantı-yerel) adres (aynı ev ağı).
pub const MAX_CODE_PRIVATE: usize = 2;
/// T016-C: koddaki adresler bir arama girişiminde en çok bu kadar arama turuna eklenir
/// (sahte kodun gönderdirebileceği QUIC Initial sayısı sınırlı).
pub const CODE_DIAL_ROUNDS: u32 = 4;
/// T016C (T016B-D1): kayıttaki kanıt zamanı "şimdi"den bu kadar ileri ise kanıtsız sayılır ve
/// kayıtta bir kez düzeltilir (saat sapması payı).
pub const PROOF_FUTURE_SKEW_SECS: u64 = 300;
/// T022: ilk eşleşmede pencere düğmesinin mikrofon kapısını **tek basışta** en çok açık
/// tuttuğu süre. Dolunca motor kapıyı kendisi kapatır (arayüz takılsa da mikrofon açık
/// kalmaz); yeniden açmak için düğme bırakılıp yeniden basılmalıdır.
pub const PROVISIONAL_TALK_MAX: Duration = Duration::from_secs(30);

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
    /// Encoder uyarlayıcısı (T009; [`ChainFactories::adapt`]). `None`: uyarlama kapalı, encoder
    /// başlangıç parametrelerinde kalır.
    adapter: Option<EncoderAdapter>,
    backend: Option<Box<dyn DeviceBackend>>,
    active: Option<Active<L>>,
    /// `Bye` gönderilmiş, kapanmayı bekleyen bağlantılar.
    closing: Vec<(L, Instant)>,
    room_expires: Option<Instant>,
    /// `BağlıGeçici` sona erme anı.
    provisional_deadline: Option<Instant>,
    /// T022: pencere düğmesinin açtığı mikrofon kapısının kendiliğinden kapanacağı an
    /// ([`PROVISIONAL_TALK_MAX`]). `None`: kapı kapalı ya da geçici durum yok.
    provisional_talk_until: Option<Instant>,
    /// T022 (review LOW-1): the 30 s cap closed the gate during this press; a new `true` is
    /// ignored until a `false` arrives (the button must really be released and pressed again).
    provisional_talk_capped: bool,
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
    /// Tekilleştirme turundaki bacaklar (en çok [`MAX_PENDING_LEGS`]).
    legs: Vec<PendingLeg<L>>,
    /// Son bacak kararı (karar veren tarafta geç gelen bacağı çift saymak için).
    decided_at: Option<Instant>,
    /// Etkin bağlantı kimliği (T012 ORTA-2): `active` her yeni bağlantıyla dolduğunda artar.
    /// Yalnız gözlem (istatistik penceresi bağlantı değişince sıfırlanır); davranışı etkilemez.
    link_seq: u64,
    /// Katılımcı: süren davet (yeniden arama için) ve bekleme sonu.
    join_invite: Option<Arc<InviteCode>>,
    join_deadline: Option<Instant>,
    join_redial_at: Option<Instant>,
    join_backoff: Duration,
    /// Host: yanıt kodu aramasının kuşağı.
    host_punch: Option<u64>,
    /// Yerel adaylar (sürücü verir; aday güncellemesi ve kendi adresimizi süzmek için).
    local_cands: Vec<SocketAddr>,
    /// Aday güncellemesi gönderilecek (hız sınırı: [`CANDIDATE_UPDATE_MIN_INTERVAL`]).
    cand_pending: bool,
    cand_sent_at: Option<Instant>,
    /// Eşin aday güncellemesiyle bildirdiği adresler (bellekte; kalıcı kayda yalnız
    /// [`Session::persist_learned`] ile, sınırlı ve hız sınırlı yazılır).
    learned: Vec<PeerAddr>,
    /// T016-A DÜŞÜK-2: yazılmamış öğrenilmiş adres değişikliği var.
    learned_dirty: bool,
    /// T016-A DÜŞÜK-2: öğrenilmiş adreslerin son kalıcı yazım denemesi.
    learned_saved_at: Option<Instant>,
    /// T016-A ORTA-2: bu bağlantıdaki ilk öğrenilmiş adres yazımından önceki kayıt (bağlantı
    /// kurulurken ulaşılan adresler). Aynı bağlantıdaki sonraki bildirimler eşin önceki
    /// bildirimlerini "kayıtlı" saymaz; bağlantı bırakılınca sıfırlanır.
    learned_base: Option<Vec<PeerAddr>>,
    /// Süren sabitlenmiş aramanın adresleri (yanlış anahtar sonucunda elenir; D1).
    dialing: Vec<PeerAddr>,
    /// Son sabitlenmiş arama (`DialPinned`) kuşağı: yanlış anahtar elemesi yalnız bu kuşağın
    /// sonuçlarına uygulanır (davet aramasının uyuşmazlığı eşin listesine dokunmaz; DÜŞÜK-C).
    pinned_dial_gen: Option<u64>,
    /// Bu süreçte başka anahtarla yanıt veren adresler: aramada atlanır, ama kayıttan
    /// **silinmez** (yalnız bellekte; DÜŞÜK-D). Sınırlı.
    bad_addrs: Vec<PeerAddr>,
    /// Bildirilen adres uyuşmazlığı sayısı (tanılama).
    addr_mismatches: u64,
    /// Gönderilen/alınan (geçerli) `KeepLeg` sayısı (tanılama; testler yolu doğrular).
    keep_legs_sent: u64,
    keep_legs_received: u64,
    /// Gelen aday güncellemesi kova sayacı ve son dolum.
    cand_tokens: u32,
    cand_refill_at: Option<Instant>,
    /// `YenidenBağlanıyor`da üstel geri çekilme (0,5 s → 8 s).
    reconnect_backoff: Duration,
    /// Etkin bağlantının modu (UI).
    mode: ConnectionMode,
    /// Karar anında hesaplanan mod (etkinleşince `mode` olur).
    pending_mode: ConnectionMode,
    identity_stale: bool,
    media_on: bool,
    /// T016-A: kendi kodumuzun (davet/yanıt) adres notu; kod yokken `None`.
    own_code: Option<CodeNote>,
    /// T016-A, katılımcı/host: eşin kodundaki adreslerin hepsi ev içi (yalnız metin seçimi).
    peer_code_lan_only: bool,
    /// T016-A: son STUN sorgusunda eşlenen dış port yerel porttan farklıydı (tanılama).
    stun_port_changed: bool,
    /// T016-B: bellekteki kanıt zamanı kayıttakinden yeni (sonraki adres yazımında yazılır).
    proven_dirty: bool,
    /// T016-B: kullanıcının "Hazır bekle" ayarı (varsayılan kapalı).
    standby: bool,
    /// T016-B: hazır bekleme etkin görüldü (başlangıçta tek STUN yenilemesi için).
    standby_started: bool,
    /// T016-B: sıradaki yoklama turu.
    probe_at: Option<Instant>,
    /// T016-B: gönderilen yoklama datagramı sayısı (tanılama/test; adres içermez).
    probes_sent: u64,
    /// T016-B: kayıtlı adreslerin kanıt zamanları (duvar saati, Unix s; yalnız bellekte
    /// kopya, kayıtla birlikte yazılır). En çok [`MAX_PEER_ADDRS`] + kısa süreli fazlası.
    proven: Vec<(PeerAddr, u64)>,
    /// T016-B: duvar saati tabanı (`Instant` ↔ Unix s); testlerin sahte saati de duvar saatini
    /// ilerletir. Uyku dönüşünde yeniden alınır.
    wall_base: (Instant, u64),
    /// T016-B: reddedilen/yanıtsız aramadan sonra bu ana kadar yeni çalma yok.
    ring_block_until: Option<Instant>,
    /// T016-C: yapıştırılan adres kodunun süzülmüş adresleri (yalnız bellekte; en çok
    /// [`MAX_CODE_PUBLIC`] + [`MAX_CODE_PRIVATE`]). Kaydedilmez, yoklanmaz.
    code_addrs: Vec<PeerAddr>,
    /// T016-C: kod adreslerinin son geçerlilik anı ([`ADDRESS_CODE_TTL`]).
    code_expires: Option<Instant>,
    /// T016-C: kod adresleri süren eşleşmiş arama girişimine bağlandı (girişim bitince düşer).
    code_armed: bool,
    /// T016-C: bu girişimde kod adreslerinin eklenebileceği kalan arama turu.
    code_rounds: u32,
    /// T016-C: koddan aranan adres sayısı (tanılama/test; adres içermez).
    code_dials: u64,
    /// T016-C: adres kodu üretimi sürüyor (yinelenen tıklama yeni STUN sorgusu açmaz).
    code_pending: bool,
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
        // T016-B: adres kanıt zamanları. v2 kayıttan gelen adresler korunur ama **kanıtsız**
        // v3 olarak yazılır (ORTA-2: yalnız gerçek el sıkışması kanıtlar; güncellemeden sonra
        // hazır bekleme ilk normal aramadan sonra çalışır — SECURITY §5 sürüm geri dönüşü
        // notu). Gelecekteki kanıt zamanı (saat ileri ayarlanmıştı): küçük sapma payı
        // ([`PROOF_FUTURE_SKEW_SECS`]) içindeyse "şimdi"ye kırpılır (DÜŞÜK-1); daha ilerideyse
        // **kanıtsız** sayılır ve kayıtta bir kez düzeltilir (T016B-D1: aksi halde her yeniden
        // başlatma 14 günlük yoklamayı yeniden kuruyordu).
        let now_unix = wall_clock(&cfg);
        let mut proven: Vec<(PeerAddr, u64)> = Vec::new();
        if let (Some(mut r), Some(_)) = (rec, pinned) {
            let mut dirty = r.migrate_legacy_proofs();
            let limit = now_unix.saturating_add(PROOF_FUTURE_SKEW_SECS);
            let all: Vec<(PeerAddr, u64)> = r.peer_addrs_proven().collect();
            if all.iter().any(|(_, t)| *t > limit) {
                let fixed: Vec<(PeerAddr, u64)> = all
                    .iter()
                    .map(|(a, t)| (*a, if *t > limit { 0 } else { *t }))
                    .collect();
                // Eş varken yazım hatası olmaz; olursa bellekteki düzeltme yine geçerlidir.
                dirty |= r.set_peer_addrs_proven(&fixed).unwrap_or(false);
            }
            if dirty && let Err(e) = store.save(&r) {
                tracing::warn!(error = %e, "session: address proof correction not stored");
            }
            proven = r
                .peer_addrs_proven()
                .map(|(a, t)| (normalized(&a), if t > limit { 0 } else { t.min(now_unix) }))
                .filter(|(a, t)| *t > 0 && stored_addrs.contains(a))
                .collect();
        }
        let peer_addr = stored_addrs.first().copied();
        Ok(Self {
            cfg,
            state: SessionState::Idle,
            me: LocalInfo { local: local_key },
            store,
            pinned,
            controller: Controller::new(),
            adapter: None,
            backend,
            active: None,
            closing: Vec::new(),
            room_expires: None,
            provisional_deadline: None,
            provisional_talk_until: None,
            provisional_talk_capped: false,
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
            legs: Vec::new(),
            decided_at: None,
            link_seq: 0,
            join_invite: None,
            join_deadline: None,
            join_redial_at: None,
            join_backoff: Duration::ZERO,
            host_punch: None,
            local_cands: Vec::new(),
            cand_pending: false,
            cand_sent_at: None,
            learned: Vec::new(),
            learned_dirty: false,
            learned_saved_at: None,
            learned_base: None,
            dialing: Vec::new(),
            pinned_dial_gen: None,
            bad_addrs: Vec::new(),
            addr_mismatches: 0,
            keep_legs_sent: 0,
            keep_legs_received: 0,
            cand_tokens: CANDIDATE_UPDATE_BURST,
            cand_refill_at: None,
            reconnect_backoff: Duration::ZERO,
            mode: ConnectionMode::Unknown,
            pending_mode: ConnectionMode::Unknown,
            identity_stale: false,
            media_on: false,
            own_code: None,
            peer_code_lan_only: false,
            stun_port_changed: false,
            proven_dirty: false,
            standby: false,
            standby_started: false,
            probe_at: None,
            probes_sent: 0,
            proven,
            wall_base: (Instant::now(), now_unix),
            ring_block_until: None,
            code_addrs: Vec::new(),
            code_expires: None,
            code_armed: false,
            code_rounds: 0,
            code_dials: 0,
            code_pending: false,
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

    /// T012 (T006-D3) gözlem: geçici bağlantının SAS kelimeleri ve eşleşme durumu. Yalnız
    /// `BağlıGeçici` durumunda ve etkin bağlantı eşleşme aşamasındaysa `Some`. Kelimeler
    /// etkin bağlantının `Pairing` kaydındadır (bağlantı kurulurken bir kez türetilir, her
    /// turda TLS exporter çağrılmaz — T012 DÜŞÜK-1); bağlantı düşünce onunla birlikte düşer,
    /// eski bağlantının kelimesi kalamaz. Salt okunur; durum değiştirmez.
    fn sas_parts(&self) -> Option<SasParts> {
        if self.state != SessionState::ConnectedProvisional {
            return None;
        }
        let a = self.active.as_ref()?;
        let p = a.pairing?;
        Some(SasParts {
            words: p.words,
            replaces_pinned: p.replaces_pinned,
            peer_confirmed: p.peer_confirmed,
            local: p.local,
        })
    }

    /// Denetleyici (medya durumu, metrikler).
    pub const fn controller(&self) -> &Controller {
        &self.controller
    }

    /// Encoder uyarlayıcısı (T009; gözlem). `None`: uyarlama kapalı.
    pub const fn encoder_adapter(&self) -> Option<&EncoderAdapter> {
        self.adapter.as_ref()
    }

    /// PTT kapısı (T011): [`Controller::set_ptt_gate`]'e iletilir. Pipeline yoksa yok sayılır.
    /// Bırakma kuyruğa giremezse denetleyici kendisi yeniden dener; basma denenmez
    /// (kapalı-güvenli). Susturma/sağırlık PTT'den önce gelir (TX çekirdeği).
    pub fn set_ptt_gate(&mut self, pressed: bool) {
        if let Err(e) = self.controller.set_ptt_gate(pressed) {
            tracing::warn!(error = %e, pressed, "session: ptt gate not applied");
        }
    }

    /// PTT yapılandırması (T011): [`Controller::set_ptt_config`]'e iletilir; sonraki pipeline
    /// başlangıcı da bunu kullanır.
    pub fn set_ptt_config(&mut self, cfg: PttConfig) {
        if let Err(e) = self.controller.set_ptt_config(cfg) {
            tracing::warn!(error = %e, "session: ptt config not applied");
        }
    }

    /// Etkin bağlantının sesi açıldı mı.
    pub const fn media_enabled(&self) -> bool {
        self.media_on
    }

    /// Etkin bağlantının modu (bağlantı yoksa `Unknown`).
    pub fn connection_mode(&self) -> ConnectionMode {
        if self.active.is_some() {
            self.mode
        } else {
            ConnectionMode::Unknown
        }
    }

    /// Eşin bilinen adresi var mı.
    pub const fn knows_peer_address(&self) -> bool {
        self.peer_addr.is_some()
    }

    /// Depoda (DPAPI kaydı) eşin kayıtlı adresi var mı. Adresin kendisi dışarı verilmez.
    pub fn has_stored_peer_address(&self) -> bool {
        !self.stored_addrs.is_empty()
    }

    // --- T016-B hazır bekleme ------------------------------------------------

    /// T016-B: "Hazır bekle" ayarı (kullanıcı; varsayılan kapalı). Açıkken ve eşleşilmiş kişi
    /// varken `Boşta`da yalnız sabitlenmiş anahtarı kabul eden dinleme açık kalır, kanıtlı
    /// adreslere [`PROBE_INTERVAL`]'da bir yoklama gider ve gelen arama çalar. Kapalıyken
    /// dinleme ve yoklama yoktur (bugünkü davranış).
    pub fn set_standby(&mut self, on: bool, now: Instant) {
        if self.standby == on {
            return;
        }
        self.standby = on;
        self.publish_listening();
        self.run_standby(now);
    }

    /// Hazır bekleme ayarı açık mı.
    pub const fn standby_enabled(&self) -> bool {
        self.standby
    }

    /// Hazır bekleme etkin mi: ayar açık, eşleşilmiş kişi var, kimlik geçerli.
    pub const fn standby_active(&self) -> bool {
        self.standby && self.pinned.is_some() && !self.identity_stale
    }

    /// Hazır beklemede boşta mı (dinleme + yoklama koşulu).
    fn standby_waiting(&self) -> bool {
        self.standby_active() && self.idle_like() && self.active.is_none() && self.legs.is_empty()
    }

    /// Gönderilen yoklama datagramı sayısı (T016-B; tanılama/test).
    pub const fn probes_sent(&self) -> u64 {
        self.probes_sent
    }

    /// Duvar saati (Unix s), sahte saatle tutarlı.
    fn wall_now(&self, now: Instant) -> u64 {
        let (at, unix) = self.wall_base;
        unix.saturating_add(now.saturating_duration_since(at).as_secs())
    }

    /// Duvar saati tabanını sistem saatinden yeniler (T016-B DÜŞÜK-2): macOS'ta `Instant`
    /// uykuda durur ve uyku dönüşü olayı yalnız Windows'ta gelir; tekdüze tahmin bu yüzden
    /// "uyanık süre" olabilir. Sistem saati ileri ise o alınır; **geri** gittiyse tekdüze
    /// tahmin korunur (saat geri alınarak kanıtın 14 günlük süresi uzatılamaz).
    fn rebase_wall(&mut self, now: Instant) {
        // Yalnız ileri düzeltme: taban her turda yeniden alınsaydı saniye altı kesirler
        // kaybolur, tekdüze tahmin ilerlemezdi.
        let sys = wall_clock(&self.cfg);
        if sys > self.wall_now(now) {
            self.wall_base = (now, sys);
        }
    }

    /// Adresin kanıt zamanı (Unix s; `0` kanıtsız).
    fn proof_of(&self, a: &PeerAddr) -> u64 {
        let a = normalized(a);
        self.proven
            .iter()
            .find_map(|(p, t)| (*p == a).then_some(*t))
            .unwrap_or(0)
    }

    /// Adres el sıkışmasıyla kanıtlandı (sabitlenmiş anahtar). Kanıt zamanı yalnız
    /// [`PROOF_REFRESH`]'ten eskiyse yenilenir (her bağlantıda yazım olmasın). `true`: değişti.
    fn mark_proven(&mut self, a: &PeerAddr, now: Instant) -> bool {
        let a = normalized(a);
        self.rebase_wall(now);
        let wall = self.wall_now(now);
        match self.proven.iter_mut().find(|(p, _)| *p == a) {
            Some((_, t)) if wall.saturating_sub(*t) < PROOF_REFRESH.as_secs() => false,
            Some((_, t)) => {
                *t = wall;
                true
            }
            None => {
                self.proven.push((a, wall));
                true
            }
        }
    }

    /// Yoklanabilir mi: son [`PROBE_MAX_AGE`] içinde kanıtlanmış, genel IPv4/IPv6 (testlerde
    /// hata ayıklama derlemesinde geri döngü de), politika süzgecinden geçen ve bu süreçte
    /// başka anahtarla yanıt vermemiş adres. Eşin yalnız duyurduğu adres hiç yoklanmaz.
    fn probe_eligible(&self, a: &PeerAddr, now: Instant) -> bool {
        use sv_net::discovery::candidates::{AddrClass, classify_ip};
        let wall = self.wall_now(now);
        // DÜŞÜK-1: gelecekteki kanıt zamanı "şimdi"den ileri sayılmaz (süre uzamaz).
        let t = self.proof_of(a).min(wall);
        if t == 0 || wall.saturating_sub(t) > PROBE_MAX_AGE.as_secs() {
            return false;
        }
        let class_ok = match classify_ip(a.expose().ip()) {
            AddrClass::PublicV4 | AddrClass::PublicV6 => true,
            AddrClass::Loopback => {
                test_ranges_allowed(&self.cfg) && self.cfg.allow_loopback_candidates
            }
            _ => false,
        };
        class_ok && storable_addr(&self.cfg, a) && !self.bad_addrs.contains(&normalized(a))
    }

    /// Hazır bekleme bakımı (her `tick`): etkinleşince tek STUN yenilemesi (sürücü yalnız
    /// onay açıksa sorar), boştayken yoklama turları. Koşullar bozulunca yoklama durur.
    fn run_standby(&mut self, now: Instant) {
        if self.standby_active() {
            self.rebase_wall(now);
        }
        if !self.standby_active() {
            self.standby_started = false;
        } else if !self.standby_started {
            self.standby_started = true;
            self.actions.push_back(NetAction::RefreshExternal);
        }
        if !self.standby_waiting() {
            self.probe_at = None;
            return;
        }
        if self.probe_at.is_some_and(|t| now < t) {
            return;
        }
        self.probe_at = Some(now + self.cfg.probe_interval);
        let addrs: Vec<PeerAddr> = self
            .stored_addrs
            .iter()
            .filter(|a| self.probe_eligible(a, now))
            .map(normalized)
            .take(MAX_PEER_ADDRS)
            .collect();
        if addrs.is_empty() {
            return;
        }
        self.probes_sent = self
            .probes_sent
            .saturating_add(u64::try_from(addrs.len()).unwrap_or(u64::MAX));
        self.actions.push_back(NetAction::Probe { addrs });
    }

    /// Gelen sabitlenmiş bağlantı hazır beklemede çalabilir mi (bağlantı çalıyor, yeniden
    /// çalma sınırı geçti).
    fn standby_accepts(&self, rings: bool, now: Instant) -> bool {
        self.standby_active() && rings && self.ring_unblocked(now)
    }

    /// Aynı eşin yeniden çalma sınırı ([`RERING_BLOCK`]) geçti mi (hazır bekleme ve açık oda).
    fn ring_unblocked(&self, now: Instant) -> bool {
        self.ring_block_until.is_none_or(|t| now >= t)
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
        let prev = self.state;
        self.go_inner(next);
        self.sync_provisional_gate(prev);
    }

    /// T022: geçici duruma her girişte mikrofon kapısı kapalı kurulur; çıkışta kapı kavramı
    /// kalkar (normal kurallar). `Bağlı` dışındaki bir duruma çıkışta (iptal, red, zaman aşımı,
    /// kopma) ses akmaz: pipeline bu yollarda zaten durdurulmuştur; savunma olarak burada da
    /// durdurulur (kapı kalkınca açılmış bir mikrofon kalmasın).
    fn sync_provisional_gate(&mut self, prev: SessionState) {
        let was = prev == SessionState::ConnectedProvisional;
        let now = self.state == SessionState::ConnectedProvisional;
        if was == now {
            return;
        }
        self.provisional_talk_until = None;
        self.provisional_talk_capped = false;
        if !now && self.state != SessionState::Connected {
            self.controller.stop_pipeline();
        }
        if let Err(e) = self.controller.set_provisional(now) {
            // Kirli kalır; `poll` yeniden dener (önce susturma).
            tracing::debug!(error = %e, "session: provisional gate pending");
        }
    }

    /// T022: pencere içindeki "basılı tut, konuş" düğmesi. Yalnız `BağlıGeçici`de etkilidir.
    /// Açık kapıya yeniden `true` süreyi uzatmaz ([`PROVISIONAL_TALK_MAX`] basıştan sayılır).
    fn set_provisional_talk(&mut self, talk: bool, now: Instant) {
        if self.state != SessionState::ConnectedProvisional {
            return;
        }
        if !talk {
            self.provisional_talk_capped = false;
        } else if self.provisional_talk_capped {
            // The cap fired during this press: not reopened until released.
            return;
        }
        let was_open = self.controller.provisional_gate() == Some(true);
        if talk == was_open {
            return;
        }
        if let Err(e) = self.controller.set_provisional_talk(talk) {
            tracing::debug!(error = %e, "session: provisional talk pending");
        }
        self.provisional_talk_until =
            (self.controller.provisional_gate() == Some(true)).then(|| now + PROVISIONAL_TALK_MAX);
    }

    fn go_inner(&mut self, next: SessionState) {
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

    /// Dinleme yalnız oda açıkken ya da görüşme/eşleşmiş arama sırasında; T016-B: ayrıca
    /// hazır bekleme etkinken boşta (yalnız sabitlenmiş anahtar; TLS) ve çalarken.
    fn publish_listening(&mut self) {
        let on = matches!(
            self.state,
            SessionState::Listening
                | SessionState::Connected
                | SessionState::Reconnecting
                | SessionState::Authenticating
                | SessionState::ConnectedProvisional
                | SessionState::Ringing { .. }
        ) || (self.state == SessionState::Connecting
            && (self.call.is_some() || self.joining))
            || (self.idle_like() && self.standby_active());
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
                } else if self.state == SessionState::Connecting && self.joining {
                    self.cancel_all();
                    self.go(SessionState::Idle);
                }
            }
            SessionCommand::JoinWithInvite(text) => self.join(&text, now),
            SessionCommand::CallPairedPeer => self.call_paired(now),
            SessionCommand::ConfirmSas(ok) => self.confirm_sas(ok, now),
            SessionCommand::ReconnectNow => {
                if self.state == SessionState::Reconnecting && self.active.is_none() {
                    // Asılı arama yeni aramayı bekletmez (T006-D1).
                    if self.dial_pending.is_some() {
                        self.cancel_dials();
                    }
                    // Çapraz bacak kuralı burada da: büyük anahtarlı taraf bekler.
                    self.schedule_redial(now, Duration::ZERO);
                    self.run_timers(now);
                }
            }
            SessionCommand::HangUp => {
                if self.state == (SessionState::Ringing { incoming: true }) {
                    self.reject_call(now);
                } else {
                    self.hang_up(now, ByeReason::Hangup);
                }
            }
            SessionCommand::AcceptCall => self.accept_call(now),
            SessionCommand::RejectCall => self.reject_call(now),
            SessionCommand::ForgetPeer => self.forget_peer(now),
            SessionCommand::RenewIdentity => self.renew_identity(now),
            SessionCommand::AcceptInviteResponse(text_in) => self.accept_response(&text_in),
            SessionCommand::CreateAddressCode => self.create_address_code(),
            SessionCommand::UseAddressCode(text_in) => self.use_address_code(&text_in, now),
            SessionCommand::SetProvisionalTalk(talk) => self.set_provisional_talk(talk, now),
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

    /// DSP zinciri kurucularını denetleyiciye kaydeder (T008); T009 jitter politikası
    /// kurucusunu ve encoder uyarlayıcısını kurar. Pipeline başladığında (ve yeniden
    /// başlatmada) zincirler/politika bunlarla kurulur. `None` alan değiştirilmez.
    pub fn set_chain_factories(&mut self, f: ChainFactories) {
        if let Some(tx) = f.tx
            && let Err(e) = self.controller.set_tx_chain_factory(tx)
        {
            // Kurucu kaydedildi; gönderilemeyen zincir `poll`da yeniden denenir.
            tracing::debug!(error = %e, "session: tx chain pending");
        }
        if let Some(rx) = f.rx
            && let Err(e) = self.controller.set_rx_chain_factory(rx)
        {
            tracing::debug!(error = %e, "session: rx chain pending");
        }
        if let Some(jitter) = f.jitter
            && let Err(e) = self.controller.set_jitter_policy_factory(jitter)
        {
            tracing::debug!(error = %e, "session: jitter policy pending");
        }
        if let Some(adapter) = f.adapt {
            self.adapter = Some(adapter);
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
        // Önceki odanın yanıt kodu adresleri bu odaya taşınmaz.
        self.invite_addrs.clear();
        self.own_code = None;
        self.peer_code_lan_only = false;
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

    fn join(&mut self, text_in: &SecretString, now: Instant) {
        if self.identity_stale {
            self.emit(SessionEvent::Error(text::RESTART_REQUIRED));
            return;
        }
        if !self.idle_like() {
            self.emit(SessionEvent::Error(text::BUSY_LOCAL));
            return;
        }
        if code_kind(text_in.expose()) == Some(CodeKind::Address) {
            self.emit(SessionEvent::Error(text::ADDRESS_CODE_WRONG_FIELD));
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
        self.own_code = None;
        // T016-A: davette yalnız ev içi adres varsa ulaşılamama metni bunu söyler.
        self.peer_code_lan_only = lan_only(addrs.iter().map(PeerAddr::expose));
        self.invite_addrs.clear();
        self.invite_addrs
            .extend(addrs.iter().copied().take(MAX_PEER_ADDRS));
        // Katılımcı davetin geçerlilik süresince (en çok oda ömrü kadar) bekler: host yanıt
        // kodunu yapıştırınca iki yönden aranır.
        let left = invite.expires_at_unix().saturating_sub(unix_now());
        let wait = Duration::from_secs(left).min(self.cfg.invite_ttl);
        self.join_deadline = Some(now + wait);
        self.join_redial_at = None;
        self.join_backoff = Duration::ZERO;
        let invite = Arc::new(invite);
        self.join_invite = Some(invite.clone());
        self.actions.push_back(NetAction::Joining(Some(invite)));
        self.dial_invite_now();
        self.go(SessionState::Connecting);
    }

    /// Katılımcı: davetteki adayları (yeniden) arar.
    fn dial_invite_now(&mut self) {
        let Some(invite) = self.join_invite.clone() else {
            return;
        };
        let addrs = self.filter_candidates(invite.candidates());
        let generation = self.next_generation();
        self.dial_pending = Some(generation);
        self.actions.push_back(NetAction::DialInvite {
            generation,
            invite,
            addrs,
        });
    }

    /// Sürücü: yanıt kodu üretimi (katılımcı).
    pub fn response_created(&mut self, result: Result<SecretString, NetError>) {
        if !(self.joining && self.state == SessionState::Connecting) {
            return;
        }
        match result {
            Ok(code) => self.emit(SessionEvent::ResponseReady(code)),
            // Yanıt kodu üretilemedi (aday yok): tek yönlü arama sürer.
            Err(e) => tracing::debug!(error = %e, "session: response code unavailable"),
        }
    }

    /// Sürücü (T016-A): [`Self::invite_created`] + kodun adres notu (adres taşımaz). Not
    /// yalnız davet bu odaya aitse ve üretildiyse tutulur.
    pub fn invite_created_noted(&mut self, result: Result<SecretString, NetError>, note: CodeNote) {
        let ok = result.is_ok();
        self.invite_created(result);
        if ok && self.state == SessionState::Listening {
            self.own_code = Some(note);
        }
    }

    /// Sürücü (T016-A): [`Self::response_created`] + kodun adres notu. Not yalnız katılımcı
    /// beklerken ve kod üretildiyse tutulur.
    pub fn response_created_noted(
        &mut self,
        result: Result<SecretString, NetError>,
        note: CodeNote,
    ) {
        let ok = result.is_ok();
        self.response_created(result);
        if ok && self.joining && self.state == SessionState::Connecting {
            self.own_code = Some(note);
        }
    }

    /// Sürücü (T016-A): STUN'un eşlediği dış port yerel porttan farklı mı (yalnız tanılama).
    pub fn set_stun_port_changed(&mut self, changed: bool) {
        self.stun_port_changed = changed;
    }

    /// Kendi kodumuz için gösterilecek uyarı (T016-A): yalnız kod kullanımdayken (oda açık ya
    /// da katılımcı bekliyor ve henüz bağlanılmadı).
    pub fn own_code_warning(&self) -> Option<OwnCodeWarning> {
        let in_use = self.active.is_none()
            && (self.state == SessionState::Listening
                || (self.joining && self.state == SessionState::Connecting));
        if in_use {
            self.own_code.and_then(CodeNote::warning)
        } else {
            None
        }
    }

    /// STUN'un gördüğü dış port yerel porttan farklıydı (tanılama; T016-A).
    pub const fn stun_port_changed(&self) -> bool {
        self.stun_port_changed
    }

    /// Host: katılımcının yanıt kodu (iki yönlü davet).
    fn accept_response(&mut self, text_in: &SecretString) {
        if self.state != SessionState::Listening || self.room_expires.is_none() {
            self.emit(SessionEvent::Error(text::RESPONSE_NO_ROOM));
            return;
        }
        if code_kind(text_in.expose()) == Some(CodeKind::Address) {
            self.emit(SessionEvent::Error(text::ADDRESS_CODE_WRONG_FIELD));
            return;
        }
        let Ok(response) = ResponseCode::decode(text_in.expose()) else {
            self.emit(SessionEvent::Error(text::RESPONSE_INVALID));
            return;
        };
        let addrs = self.filter_candidates(response.candidates());
        if addrs.is_empty() {
            self.emit(SessionEvent::Error(text::NO_CANDIDATES));
            return;
        }
        let generation = self.next_generation();
        self.host_punch = Some(generation);
        self.peer_code_lan_only = lan_only(addrs.iter().map(PeerAddr::expose));
        // Yanıt kodundaki adresler kararlı adreslerdir (eşleşmede kayda; ORTA-2/O3). Yanıt
        // yalnız bu katılımcının anahtarıyla bağlantıya izin verir, adresler ona aittir.
        self.invite_addrs.clone_from(&addrs);
        self.actions.push_back(NetAction::DialJoiner {
            generation,
            response: Box::new(response),
            addrs,
            window: self.cfg.punch_window,
        });
        self.emit(SessionEvent::Notice(text::RESPONSE_ACCEPTED));
    }

    /// Politika süzgeci (ARCHITECTURE §3: geri döngüyü politika katmanı süzer).
    fn filter_candidates(&self, list: &CandidateList) -> Vec<PeerAddr> {
        let mut out: Vec<PeerAddr> = Vec::with_capacity(MAX_CANDIDATES);
        for a in list.as_slice().iter().map(Candidate::socket_addr) {
            // Kanonik biçim (v4-eşlemeli IPv6 → IPv4) ve adres sınıfı süzgeci (T010).
            let Some(a) = sv_net::discovery::candidates::canonical(a) else {
                continue;
            };
            if !sv_net::discovery::candidates::acceptable_remote(
                a,
                self.cfg.allow_loopback_candidates,
            ) {
                continue;
            }
            let a = PeerAddr::new(a);
            if out.len() < MAX_CANDIDATES && !out.contains(&a) {
                out.push(a);
            }
        }
        out
    }

    // --- T016-C adres kodu ----------------------------------------------------

    /// "Adres kodu oluştur": sürücü adayları toplar (onay açıksa tek STUN sorgusu) ve kodu
    /// üretir. Yalnız eşleşmiş kişi varken; süren üretim varken yinelenen istek yok sayılır.
    fn create_address_code(&mut self) {
        if self.identity_stale {
            self.emit(SessionEvent::Error(text::RESTART_REQUIRED));
            return;
        }
        if self.pinned.is_none() {
            self.emit(SessionEvent::Error(text::NOT_PAIRED));
            return;
        }
        if self.code_pending {
            return;
        }
        self.code_pending = true;
        self.actions.push_back(NetAction::AddressCode);
    }

    /// Sürücü (T016-C): adres kodu üretimi sonucu (`None`: aday bulunamadı) ve adres notu
    /// (adres taşımaz). Kod yalnız hâlâ eşleşmiş kişi varken gösterilir.
    pub fn address_code_created(&mut self, code: Option<SecretString>, note: CodeNote) {
        self.code_pending = false;
        if self.pinned.is_none() || self.identity_stale {
            return;
        }
        let Some(code) = code else {
            self.emit(SessionEvent::Error(text::ADDRESS_CODE_FAILED));
            return;
        };
        self.emit(SessionEvent::AddressCodeReady(code));
        match note.warning() {
            Some(OwnCodeWarning::LanOnlyStunOff) => {
                self.emit(SessionEvent::Notice(text::ADDRESS_CODE_LAN_ONLY));
            }
            Some(OwnCodeWarning::StunFailed) => {
                self.emit(SessionEvent::Notice(text::ADDRESS_CODE_STUN_FAILED));
            }
            Some(OwnCodeWarning::V6OnlyStunOff) => {
                self.emit(SessionEvent::Notice(text::OWN_CODE_V6_ONLY));
            }
            None => {}
        }
    }

    /// Karşı tarafın adres kodu: çözülür (yanlış tür açık hata), adresler davet/aday
    /// güncellemesiyle aynı süzgeçten geçer (kanonik biçim, sınıf, kendi adreslerimiz,
    /// [`storable_addr`] — ayrılmış/belgeleme blokları ret) ve en çok [`MAX_CODE_PUBLIC`] dış +
    /// [`MAX_CODE_PRIVATE`] ev içi adres **yalnız bellekte** tutulur. Sonraki eşleşmiş arama
    /// girişiminde ek hedeftir; girişim bitince ya da [`ADDRESS_CODE_TTL`] dolunca düşer.
    /// Kaydedilmez, yoklanmaz; bir adres ancak sabitlenmiş anahtarla el sıkışması o adreste
    /// tamamlanınca (olağan kanıt kuralıyla) kayda girer. Yeni kod öncekinin yerini alır.
    fn use_address_code(&mut self, text_in: &SecretString, now: Instant) {
        if self.identity_stale {
            self.emit(SessionEvent::Error(text::RESTART_REQUIRED));
            return;
        }
        if self.pinned.is_none() {
            self.emit(SessionEvent::Error(text::NOT_PAIRED));
            return;
        }
        if !self.idle_like() {
            self.emit(SessionEvent::Error(text::BUSY_LOCAL));
            return;
        }
        let code = match AddressCode::decode(text_in.expose()) {
            Ok(c) => c,
            Err(e) => {
                self.emit(SessionEvent::Error(match e {
                    AddressCodeError::IsInvite => text::ADDRESS_CODE_IS_INVITE,
                    AddressCodeError::IsResponse => text::ADDRESS_CODE_IS_RESPONSE,
                    AddressCodeError::Invalid => text::ADDRESS_CODE_INVALID,
                }));
                return;
            }
        };
        let raw: Vec<SocketAddr> = code
            .candidates()
            .as_slice()
            .iter()
            .map(Candidate::socket_addr)
            .collect();
        let own = |a: &SocketAddr| {
            sv_net::discovery::candidates::canonical(*a)
                .is_some_and(|c| self.local_cands.contains(&c))
        };
        if !raw.is_empty() && raw.iter().all(own) {
            self.emit(SessionEvent::Error(text::ADDRESS_CODE_OWN));
            return;
        }
        let ok = sv_net::discovery::candidates::filter_remote(
            &raw,
            &self.local_cands,
            self.cfg.allow_loopback_candidates,
        );
        let (mut public, mut private) = (0usize, 0usize);
        let mut out: Vec<PeerAddr> = Vec::with_capacity(MAX_CODE_PUBLIC + MAX_CODE_PRIVATE);
        for a in ok {
            let a = normalized(&PeerAddr::new(a));
            if !storable_addr(&self.cfg, &a) || out.contains(&a) {
                continue;
            }
            let slot = if is_external(&a) {
                &mut public
            } else {
                &mut private
            };
            let cap = if is_external(&a) {
                MAX_CODE_PUBLIC
            } else {
                MAX_CODE_PRIVATE
            };
            if *slot >= cap {
                continue;
            }
            *slot += 1;
            out.push(a);
        }
        if out.is_empty() {
            self.emit(SessionEvent::Error(text::ADDRESS_CODE_NO_USABLE));
            return;
        }
        self.code_addrs = out;
        self.code_expires = Some(now + ADDRESS_CODE_TTL);
        self.code_armed = false;
        self.code_rounds = 0;
        self.emit(SessionEvent::Notice(text::ADDRESS_CODE_ACCEPTED));
    }

    /// Süren girişimde aranacak kod adresleri (bağlı değilse, girişim yoksa ya da turlar
    /// bittiyse boş). Bu süreçte başka anahtarla yanıt veren adres atlanır.
    fn code_dial_targets(&self) -> Vec<PeerAddr> {
        if !self.code_armed || self.call.is_none() || self.code_rounds == 0 {
            return Vec::new();
        }
        self.code_addrs
            .iter()
            .filter(|a| !self.bad_addrs.contains(a))
            .copied()
            .collect()
    }

    /// Kod adresleri: [`ADDRESS_CODE_TTL`] dolduysa ya da bağlandıkları girişim bittiyse düşer.
    fn expire_code(&mut self, now: Instant) {
        let expired = self.code_expires.is_some_and(|t| now >= t);
        let attempt_over = self.code_armed && self.call.is_none();
        if expired || attempt_over {
            self.clear_code();
        }
    }

    fn clear_code(&mut self) {
        self.code_addrs.clear();
        self.code_expires = None;
        self.code_armed = false;
        self.code_rounds = 0;
    }

    /// T016-C tanılama: bekleyen (yapıştırılmış, henüz düşmemiş) kod adresi sayısı. Adres
    /// dışarı verilmez.
    pub fn address_code_pending(&self) -> usize {
        self.code_addrs.len()
    }

    /// T016-C tanılama: koddan aranan adres sayısı (tüm girişimler; adres içermez).
    pub const fn address_code_dials(&self) -> u64 {
        self.code_dials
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
        if self.peer_addr.is_none() && !self.bad_addrs.is_empty() {
            // Kullanıcının yeniden denemesi niyet sinyalidir: bu süreçte yanlış anahtar yüzünden
            // elenen kayıtlı adresler yeniden denenir (T010-B DÜŞÜK-1). Otomatik yeniden
            // bağlanma turlarında temizleme yoktur.
            self.bad_addrs.clear();
            self.peer_addr = self.addr_ring().first().copied();
        }
        self.go(SessionState::Idle);
        if self.dial_pending.is_some() {
            // Asılı arama yeni aramayı bekletmez (T006-D1); iptal `Busy` ile kapanır.
            self.cancel_dials();
        }
        // T016-C: yapıştırılmış (süresi dolmamış) adres kodu **bu** girişime bağlanır; girişim
        // bitince düşer.
        self.expire_code(now);
        self.code_armed = !self.code_addrs.is_empty();
        self.code_rounds = if self.code_armed { CODE_DIAL_ROUNDS } else { 0 };
        let has_target = self.peer_addr.is_some() || self.code_armed;
        let dial_at = has_target.then(|| {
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
        // T016-A: dış adres yenilenir (sürücü yalnız STUN onayı açıksa sorgular); bulunan
        // adres bağlanınca görüşme içi aday güncellemesiyle eşe gider.
        self.actions.push_back(NetAction::RefreshExternal);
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
        let Some(key) = self.pinned else {
            return;
        };
        if self.dial_pending.is_some() {
            // Önceki arama sürüyor; sonucu gelince gerekirse yinelenir.
            return;
        }
        // T016-C: adres kodunun adresleri yalnız süren eşleşmiş arama girişiminde ve en çok
        // [`CODE_DIAL_ROUNDS`] turda, birincil hedeften hemen sonra denenir.
        let code = self.code_dial_targets();
        let base = self
            .peer_addr
            .map(|a| self.pinned_dial_addrs(a))
            .unwrap_or_default();
        let mut addrs: Vec<PeerAddr> = Vec::with_capacity(MAX_CANDIDATES);
        addrs.extend(base.first().copied());
        for a in code.iter().chain(base.iter().skip(1)) {
            if addrs.len() < MAX_CANDIDATES && !addrs.contains(a) {
                addrs.push(*a);
            }
        }
        if addrs.is_empty() {
            return;
        }
        let from_code = addrs.iter().filter(|a| code.contains(a)).count();
        if from_code > 0 {
            self.code_rounds = self.code_rounds.saturating_sub(1);
            self.code_dials = self
                .code_dials
                .saturating_add(u64::try_from(from_code).unwrap_or(u64::MAX));
        }
        let generation = self.next_generation();
        self.dial_pending = Some(generation);
        self.dialing.clone_from(&addrs);
        self.pinned_dial_gen = Some(generation);
        self.actions.push_back(NetAction::DialPinned {
            generation,
            addrs,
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
        // Eşleşme anındaki adresler (ORTA-2/O3: kararlı adresler önce): **bizim aradığımız**
        // bağlantının uzak adresi (başarıyla aranmış), davetin/yanıt kodunun adresleri, aynı
        // eş yeniden eşleşiyorsa eski kayıt; **gelen** bağlantının uzak adresi (NAT'ın geçici
        // kaynak eşlemesi olabilir) yalnız en sona, yer kalırsa. Sabitlemeyle tek yazımda.
        let remote = active.link.remote_addr();
        let dialed = active.link.locally_initiated();
        let same_peer = self.pinned.is_some_and(|k| keys_equal(&k, &key));
        if !same_peer {
            // Başka anahtarla yanıt verdiği için elenen adresler eski eşe göreydi; yeni eş
            // (ör. kimliğini yenilemiş aynı kişi) tam o adreste olabilir (T010-B ORTA-1).
            self.bad_addrs.clear();
            // Eski eşin adres kanıtları yeni eş için geçersiz (T016-B).
            self.proven.clear();
        }
        // T016-B: eşleşme bağlantısının uzak adresi bu anahtarla el sıkışmasını tamamladı.
        if let Some(r) = remote
            && storable_addr(&self.cfg, &r)
        {
            let _ = self.mark_proven(&r, now);
        }
        let invite: &[PeerAddr] = &self.invite_addrs;
        let base: &[PeerAddr] = if same_peer { &self.stored_addrs } else { &[] };
        let (front, back) = if dialed {
            (remote, None)
        } else {
            (None, remote)
        };
        let addrs = self.merged_addrs(front.iter().chain(invite).chain(base).chain(back.iter()));
        let addrs = self.proven_first(addrs);
        let with = self.with_proofs(&addrs);
        let saved = self.store.load().and_then(|rec| {
            let mut rec = rec.ok_or(SecretsError::Corrupt)?;
            rec.pin_peer(key, unix_now(), policy)?;
            let _ = rec.set_peer_addrs_proven(&with)?;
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
        self.proven_dirty = false;
        let kept = &self.stored_addrs;
        self.proven.retain(|(a, _)| kept.contains(a));
        self.invite_addrs.clear();
        if let Some(a) = self.active.as_mut() {
            a.pairing = None;
            // Sonraki arama hedefi: aradığımız adres; gelen bağlantıda listenin başı.
            let first = if dialed { remote } else { None };
            if let Some(r) = first.or_else(|| self.stored_addrs.first().copied()) {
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

    // --- T016-B çalma ---------------------------------------------------------

    /// Kullanıcı çalan gelen aramayı kabul etti: eşe `CallAccepted`; eşin kabulü (arayan
    /// aramayı başlatırken gönderir) geldiyse ses başlar.
    fn accept_call(&mut self, now: Instant) {
        if self.state != (SessionState::Ringing { incoming: true }) {
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(gate) = active.ring.as_mut() else {
            return;
        };
        if gate.local {
            return;
        }
        // Eski (RING'siz) eş `CallAccepted`'ı tanımaz: gönderilmez (kabulü örtük).
        if active.link.rings()
            && active
                .link
                .send_control(&ControlMessage::CallAccepted)
                .is_err()
        {
            // Bağlantı gitti: cevapsız arama gibi biter.
            self.ring_ended_locally(None, now);
            return;
        }
        gate.local = true;
        self.maybe_ring_complete(now);
    }

    /// Kullanıcı çalan gelen aramayı reddetti: `Bye { CallRejected }`, hiç ses akmadı.
    fn reject_call(&mut self, now: Instant) {
        if self.state != (SessionState::Ringing { incoming: true }) {
            return;
        }
        self.ring_ended_locally(Some(ByeReason::CallRejected), now);
        self.emit(SessionEvent::Notice(text::YOU_REJECTED));
    }

    /// Çalan gelen arama kabulsüz bitti (ret, süre, arayanın vazgeçmesi, bağlantı kopması):
    /// bağlantı kapanır, hazır beklemeye dönülür, aynı eş [`RERING_BLOCK`] boyunca yeniden
    /// çalamaz. `reason`: eşe gönderilecek `Bye` (yoksa yalnız kapanış).
    fn ring_ended_locally(&mut self, reason: Option<ByeReason>, now: Instant) {
        self.ring_block_until = Some(now + RERING_BLOCK);
        // Eski (RING'siz) eş yeni `Bye` kodlarını (5, 6) tanımaz: ona bugünkü `Hangup` gider.
        let old_peer = self.active.as_ref().is_some_and(|a| !a.link.rings());
        let reason = reason.map(|r| if old_peer { ByeReason::Hangup } else { r });
        if reason.is_some() {
            self.end_active(reason, now);
        } else {
            self.drop_active(CloseCode::Normal);
        }
        // T016-C (T016B-D3b): çalma açık odadan geldiyse ve oda süresi dolmadıysa oda ve davet
        // korunur, `Dinliyor`a dönülür.
        let room = self.room_expires.filter(|t| now < *t);
        if room.is_some() && self.state == (SessionState::Ringing { incoming: true }) {
            self.room_expires = None;
            self.cancel_all();
            self.room_expires = room;
            self.go(SessionState::Listening);
            return;
        }
        self.cancel_all();
        self.go(SessionState::Idle);
    }

    /// İki kabul de geldiyse çalma biter: `Bağlı` ve ses (ancak şimdi pipeline başlar).
    fn maybe_ring_complete(&mut self, now: Instant) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(gate) = active.ring else {
            return;
        };
        if !(gate.local && gate.peer) {
            return;
        }
        active.ring = None;
        // T016-C: açık odada çalan arama kabul edildi: oda (davet) artık kapanır.
        if self.room_expires.is_some() {
            self.close_room();
        }
        self.go(SessionState::Connected);
        self.start_media();
        let _ = now;
    }

    /// Eşin `CallAccepted`'ı (yalnız çalan bağlantıda anlamlı; tekrarı ve kapısız bağlantıda
    /// gelişi zararsızdır, yok sayılır).
    fn peer_accepted(&mut self, now: Instant) {
        if let Some(gate) = self.active.as_mut().and_then(|a| a.ring.as_mut()) {
            gate.peer = true;
            self.maybe_ring_complete(now);
        }
    }

    /// Çalan bağlantının süresi doldu mu (her `tick`).
    fn run_ring_timer(&mut self, now: Instant) {
        let Some(gate) = self.active.as_ref().and_then(|a| a.ring) else {
            return;
        };
        if now < gate.deadline {
            return;
        }
        if gate.incoming {
            self.ring_ended_locally(Some(ByeReason::NoAnswer), now);
            self.emit(SessionEvent::Notice(text::MISSED_CALL));
        } else {
            self.end_active(Some(ByeReason::Hangup), now);
            self.cancel_all();
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Ended(text::NO_ANSWER));
        }
    }

    fn hang_up(&mut self, now: Instant, reason: ByeReason) {
        let was_call = self.active.is_some();
        let cancelled = self.state == (SessionState::Ringing { incoming: false });
        self.cancel_all();
        if was_call {
            self.end_active(Some(reason), now);
        }
        if self.state != SessionState::Idle {
            self.go(SessionState::Idle);
            if was_call {
                self.emit(SessionEvent::Ended(if cancelled {
                    text::CALL_CANCELLED
                } else {
                    text::HUNG_UP
                }));
            }
        }
    }

    /// Oda, arama ve yeniden bağlanma zamanlayıcılarını bırakır.
    fn cancel_all(&mut self) {
        self.provisional_deadline = None;
        if self.room_expires.is_some() {
            self.close_room();
        }
        if self.joining || self.join_invite.is_some() {
            self.actions.push_back(NetAction::Joining(None));
        }
        self.joining = false;
        self.join_invite = None;
        self.join_deadline = None;
        self.join_redial_at = None;
        self.host_punch = None;
        self.call = None;
        self.reconnect_deadline = None;
        self.redial_at = None;
        self.reconnect_probe_at = None;
        self.cancel_dials();
        self.drop_legs(CloseCode::Busy);
    }

    /// Karar bekleyen tüm bacakları kapatır.
    fn drop_legs(&mut self, code: CloseCode) {
        for mut l in self.legs.drain(..) {
            l.link.close(code);
        }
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
        self.publish_listening();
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
        self.publish_listening();
        self.emit(SessionEvent::Notice(text::IDENTITY_RENEWED));
    }

    // --- ağ sonuçları -----------------------------------------------------

    /// Sürücü: arama sonucu.
    pub fn dial_result(&mut self, generation: u64, result: Result<L, NetError>, now: Instant) {
        if self.dial_pending == Some(generation) {
            self.dial_pending = None;
        }
        let host_punch = self.host_punch == Some(generation);
        if generation != self.generation && !host_punch {
            if let Ok(mut l) = result {
                // Geç gelen bacak yalnız süren bir görüşme/tekilleştirme turu ya da arama varken
                // tekilleştirme kuralından geçer (karşı taraf onu tutmuş olabilir; tutulmayan
                // bacak `DuplicateLeg` ile kapanır). Aksi halde (ör. bu arada oda açıldı) bayat
                // bacak kabul edilmez (T006-D1) ve `Busy` ile kapanır, asla `Normal` ile değil.
                let live = self.active.is_some()
                    || !self.legs.is_empty()
                    || self.call.is_some()
                    || self.joining
                    || self.state == SessionState::Reconnecting;
                // Bacak kimliği olmayan (eski kural) davet bacağı tekilleştirilemez.
                let legacy_invite = l.leg_id().is_none() && l.link_kind() == LinkKind::Invited;
                if live && !legacy_invite {
                    self.link_up(l, now);
                } else {
                    l.close(CloseCode::Busy);
                }
            }
            return;
        }
        match result {
            Ok(link) => self.link_up(link, now),
            Err(e) if host_punch => {
                self.host_punch = None;
                if self.state == SessionState::Listening && self.active.is_none() {
                    self.emit(SessionEvent::Error(match e {
                        NetError::InvalidResponse => text::RESPONSE_INVALID,
                        NetError::InviteExpired => text::ROOM_EXPIRED,
                        NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed) => {
                            text::INVITE_USED
                        }
                        _ if self.peer_code_lan_only => text::RESPONSE_LAN_ONLY,
                        _ => text::RESPONSE_UNREACHABLE,
                    }));
                }
            }
            Err(e) => self.dial_failed(generation, &e, now),
        }
    }

    fn dial_failed(&mut self, generation: u64, e: &NetError, now: Instant) {
        if self.joining && self.state == SessionState::Connecting {
            if self.active.is_some() || !self.legs.is_empty() {
                // Diğer yönden bağlantı kuruldu ya da tekilleştirme sürüyor.
                return;
            }
            // Host'un kararı ya da kimlik hatası: beklemenin anlamı yok.
            let fatal = matches!(
                e,
                NetError::AuthRejected(_)
                    | NetError::InviteExpired
                    | NetError::PeerKeyMismatch
                    | NetError::RejectedByPeer
                    | NetError::InvalidInvite
            );
            if fatal || self.join_deadline.is_none_or(|t| now >= t) {
                let lan_only = !fatal && self.peer_code_lan_only;
                self.cancel_all();
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Error(if lan_only {
                    text::PEER_INVITE_LAN_ONLY
                } else {
                    join_error_text(e)
                }));
                return;
            }
            // Ulaşılamadı: yanıt kodu host'a gidince host da arar; biz de geri çekilerek
            // yeniden deneriz (0,5 s → 8 s).
            if self.join_backoff.is_zero() {
                self.emit(SessionEvent::Notice(if self.peer_code_lan_only {
                    text::PEER_INVITE_LAN_ONLY_WAIT
                } else {
                    text::WAITING_FOR_HOST
                }));
            }
            self.join_backoff = next_backoff(self.join_backoff);
            self.join_redial_at = Some(now + self.join_backoff);
            return;
        }
        // ORTA-2/D1: yanlış anahtar adrese özgüdür. Hata `PeerKeyMismatch` ise bu turda aranan
        // **tüm** adresler başka anahtarla yanıt vermiştir (sürücü yalnız o zaman bu hatayı
        // verir): hepsi elenir; adres kalmadıysa (ya da adres elle girildiyse) ölümcül.
        // `RejectedByPeer` (eş bizi reddetti) her zaman ölümcüldür.
        let dialed = core::mem::take(&mut self.dialing);
        let pinned_dial = self.pinned_dial_gen == Some(generation);
        let fatal = match e {
            NetError::RejectedByPeer => true,
            NetError::PeerKeyMismatch if pinned_dial => {
                if !self.addr_manual {
                    for a in dialed {
                        self.mark_bad(a);
                    }
                }
                self.addr_manual || self.peer_addr.is_none()
            }
            NetError::PeerKeyMismatch => true,
            _ => false,
        };
        if !fatal && !matches!(e, NetError::PeerKeyMismatch) {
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
                // Üstel geri çekilme (ADR-002: 0,5 s → 8 s, toplam pencere 60 s).
                self.reconnect_backoff = next_backoff(self.reconnect_backoff);
                self.schedule_redial(now, self.reconnect_backoff);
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
        if let Some(leg) = link.leg_id() {
            self.leg_up(link, peer, leg, now);
            return;
        }
        // Bacak kimliği olmayan bağlantı (v1.0 eşi ya da testlerin sahte bağlantıları):
        // T006 tek bacak kuralı.
        match link.link_kind() {
            LinkKind::Invited => self.invited_up(link, peer, now),
            LinkKind::Pinned => self.pinned_up(link, peer, now),
        }
    }

    // --- çapraz bacak tekilleştirmesi (ADR-002 Ek A, T010) -------------------
    //
    // Her yeni bacak önce kabul denetiminden geçer, sonra tekilleştirme turuna girer. Karar
    // veren **küçük anahtarlı taraftır**: sabit kipte kendi başlattığı bacaklardan en küçük
    // `leg_id`'liyi (Ek A kural 1; kendi araması sürüyorsa `leg_settle` kadar bekler, sonra
    // tüm bacaklardan), davet kipinde tüm bacaklardan en küçüğünü (Ek B) seçer, seçtiği
    // bacakta `KeepLeg` gönderir ve diğerlerini `DuplicateLeg` ile kapatır. Büyük anahtarlı
    // taraf bacakları `keep_leg_window` (3 s) tutar ve yalnız `KeepLeg` gelen bacağı alır;
    // süre dolarsa bacağı `KeepLegTimeout` ile kapatır ve yeniden arar. Ses ve SAS yalnız
    // karar sonrası başlar. Karar sonrası gelen bacak: karar verende `keep_leg_window`
    // geçtiyse (eş yolu yeniledi) yeni bacak `KeepLeg` ile eskinin yerini alır (eski
    // `Replaced` ile kapanır), aksi halde `DuplicateLeg`; büyük tarafta yine `KeepLeg`
    // beklenir.

    fn is_leg_decider(&self, peer: &PublicKey) -> bool {
        sv_net::punch::sends_keep_leg(&self.me.local, peer)
    }

    /// Yeni bacağın kabul denetimi (tekilleştirmeden önce; etkin görüşme yokken).
    fn admit(&mut self, link: &L, peer: &PublicKey, now: Instant) -> Result<(), CloseCode> {
        match link.link_kind() {
            LinkKind::Invited => {
                let expected = if link.is_invite_host() {
                    self.state == SessionState::Listening
                } else {
                    self.joining && self.state == SessionState::Connecting
                };
                if expected {
                    Ok(())
                } else {
                    Err(CloseCode::Busy)
                }
            }
            LinkKind::Pinned => {
                if !self.pinned.is_some_and(|k| keys_equal(&k, peer)) {
                    // Savunma derinliği: TLS doğrulayıcı bunu zaten reddetmiş olmalı.
                    self.emit(SessionEvent::Error(text::KEY_MISMATCH));
                    return Err(CloseCode::AuthFailed);
                }
                let accept = match self.state {
                    SessionState::Connecting => self.call.is_some(),
                    SessionState::Reconnecting | SessionState::Connected => true,
                    // T016-B: açık odada da çalar (yeniden çalma sınırı burada da geçerli).
                    SessionState::Listening => self.ring_unblocked(now),
                    // T016-B: hazır beklemede yalnız çalabilen (RING) eşin bağlantısı.
                    SessionState::Idle | SessionState::NewInviteRequired => {
                        self.standby_accepts(link.rings(), now)
                    }
                    _ => false,
                };
                if accept { Ok(()) } else { Err(CloseCode::Busy) }
            }
        }
    }

    fn leg_up(&mut self, mut link: L, peer: PublicKey, leg: LegId, now: Instant) {
        if let Some(active) = self.active.as_ref() {
            let same = keys_equal(&active.peer, &peer);
            let pinned_active = active.pairing.is_none();
            if !same {
                link.close(CloseCode::Busy);
                return;
            }
            // T016-B: çalan bağlantı yenilenmez (kabul o bağlantıya bağlıdır).
            if link.link_kind() != LinkKind::Pinned || !pinned_active || active.ring.is_some() {
                link.close(CloseCode::DuplicateLeg);
                return;
            }
            if !self.pinned.is_some_and(|k| keys_equal(&k, &peer)) {
                link.close(CloseCode::AuthFailed);
                return;
            }
            if self.is_leg_decider(&peer) {
                let settled = self
                    .decided_at
                    .is_none_or(|t| now.saturating_duration_since(t) >= self.cfg.keep_leg_window);
                if settled {
                    // Eş yolu yeniledi (ör. adresi değişti): yeni bacak eskinin yerini alır.
                    if link.send_control(&ControlMessage::KeepLeg { leg }).is_err() {
                        link.close(CloseCode::DuplicateLeg);
                        return;
                    }
                    self.keep_legs_sent = self.keep_legs_sent.saturating_add(1);
                    self.decided_at = Some(now);
                    self.replace_active(link, peer, now);
                } else {
                    link.close(CloseCode::DuplicateLeg);
                }
            } else {
                self.push_leg(link, peer, leg, now);
            }
            return;
        }
        if let Err(code) = self.admit(&link, &peer, now) {
            link.close(code);
            return;
        }
        let mixed = self
            .legs
            .first()
            .is_some_and(|l| !keys_equal(&l.peer, &peer) || l.link.link_kind() != link.link_kind());
        if mixed {
            link.close(CloseCode::Busy);
            return;
        }
        self.push_leg(link, peer, leg, now);
        self.try_decide(now);
    }

    fn push_leg(&mut self, mut link: L, peer: PublicKey, leg: LegId, now: Instant) {
        if self.legs.len() >= MAX_PENDING_LEGS || self.legs.iter().any(|l| l.leg == leg) {
            link.close(CloseCode::Busy);
            return;
        }
        self.legs.push(PendingLeg {
            link,
            peer,
            leg,
            since: now,
        });
    }

    /// Karar veren taraf: tutulacak bacağı seçer (koşul oluştuysa).
    fn try_decide(&mut self, now: Instant) {
        if self.active.is_some() {
            return;
        }
        let Some(first) = self.legs.first() else {
            return;
        };
        let peer = first.peer;
        if !self.is_leg_decider(&peer) {
            return;
        }
        let kind = first.link.link_kind();
        let oldest = self.legs.iter().map(|l| l.since).min().unwrap_or(now);
        let infos: Vec<LegInfo> = self
            .legs
            .iter()
            .map(|l| LegInfo {
                id: l.leg,
                initiated_locally: l.link.locally_initiated(),
            })
            .collect();
        let idx = match kind {
            LinkKind::Invited => select_leg_invite(&infos),
            LinkKind::Pinned => select_leg(&self.me.local, &peer, &infos).or_else(|| {
                // Kendi bacağımız yok: aramamız sürüyorsa kısa süre bekle, sonra eşinkini al.
                let waited = now.saturating_duration_since(oldest) >= self.cfg.leg_settle;
                if waited || self.dial_pending.is_none() {
                    select_leg_invite(&infos)
                } else {
                    None
                }
            }),
        };
        let Some(idx) = idx else {
            return;
        };
        if idx >= self.legs.len() {
            return;
        }
        let multi = self.legs.len() > 1;
        let mut chosen = self.legs.remove(idx);
        self.drop_legs(CloseCode::DuplicateLeg);
        if chosen
            .link
            .send_control(&ControlMessage::KeepLeg { leg: chosen.leg })
            .is_err()
        {
            chosen.link.close(CloseCode::DuplicateLeg);
            self.legs_failed(now);
            return;
        }
        self.keep_legs_sent = self.keep_legs_sent.saturating_add(1);
        self.decided_at = Some(now);
        self.activate(chosen.link, chosen.peer, now, multi);
    }

    /// Bekleyen bacakların olayları: büyük tarafta `KeepLeg`, her iki tarafta kapanış ve
    /// süre aşımı. Olay sayısı bacak başına sınırlı.
    fn drain_legs(&mut self, now: Instant) {
        if self.legs.is_empty() {
            return;
        }
        let mut keep: Option<usize> = None;
        let mut i = 0;
        while i < self.legs.len() {
            let mut closed = false;
            if let Some(l) = self.legs.get_mut(i) {
                for _ in 0..16 {
                    match l.link.poll_event() {
                        None => break,
                        Some(TransportEvent::Control(ControlMessage::KeepLeg { leg })) => {
                            // Yalnız bu bacağın kendi kimliği geçerlidir; ardından gelen
                            // iletiler (medya durumu) etkin bağlantıda okunur.
                            if leg == l.leg {
                                keep = Some(i);
                                self.keep_legs_received = self.keep_legs_received.saturating_add(1);
                            }
                            break;
                        }
                        Some(TransportEvent::Closed { .. }) => {
                            closed = true;
                            break;
                        }
                        // Karar öncesi diğer iletiler atılır (karşı taraf da sesi ve SAS'ı
                        // karardan sonra başlatır).
                        Some(_) => {}
                    }
                }
            }
            if keep.is_some() {
                break;
            }
            let expired = self.legs.get(i).is_some_and(|l| {
                now.saturating_duration_since(l.since) >= self.cfg.keep_leg_window
            });
            if closed || expired {
                let mut l = self.legs.remove(i);
                if expired && !closed {
                    l.link.close(CloseCode::KeepLegTimeout);
                }
                if self.legs.is_empty() && self.active.is_none() {
                    self.legs_failed(now);
                }
                continue;
            }
            i += 1;
        }
        let ringing = self.active.as_ref().is_some_and(|a| a.ring.is_some());
        if let Some(k) = keep
            && k < self.legs.len()
            && !ringing
        {
            let multi = self.legs.len() > 1;
            let chosen = self.legs.remove(k);
            self.drop_legs(CloseCode::DuplicateLeg);
            self.decided_at = Some(now);
            if self.active.is_some() {
                self.replace_active(chosen.link, chosen.peer, now);
            } else {
                self.activate(chosen.link, chosen.peer, now, multi);
            }
        }
    }

    /// Tekilleştirme turu bağlantısız bitti: aramayı sürdür.
    fn legs_failed(&mut self, now: Instant) {
        if let Some(call) = self.call.as_mut() {
            call.dial_at = Some(now);
        } else if self.state == SessionState::Reconnecting {
            self.schedule_redial(now, Duration::ZERO);
        } else if self.joining && self.state == SessionState::Connecting {
            self.join_redial_at = Some(now);
        }
    }

    /// Karar sonrası: bacağı etkin görüşme yapar.
    fn activate(&mut self, link: L, peer: PublicKey, now: Instant, multi: bool) {
        // İki yönden de arama sürüyordu (birden çok bacak, süren kendi aramamız, host'un
        // yanıt kodu araması ya da katılımcıya host'tan gelen bacak).
        let simultaneous = multi
            || self.dial_pending.is_some()
            || self.host_punch.is_some()
            || (self.joining && self.join_invite.is_some() && !link.locally_initiated());
        self.pending_mode = connection_mode(link.remote_addr(), simultaneous);
        match link.link_kind() {
            LinkKind::Invited => self.invited_up(link, peer, now),
            LinkKind::Pinned => self.pinned_up(link, peer, now),
        }
    }

    /// Sabit kipte etkin bacağı yenisiyle değiştirir (eski `Replaced` ile kapanır).
    fn replace_active(&mut self, link: L, peer: PublicKey, now: Instant) {
        self.drop_active(CloseCode::Replaced);
        self.pinned_up(link, peer, now);
    }

    fn invited_up(&mut self, mut link: L, peer: PublicKey, now: Instant) {
        let expected = if link.is_invite_host() {
            self.state == SessionState::Listening
        } else {
            self.joining && self.state == SessionState::Connecting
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
        if self.joining {
            self.actions.push_back(NetAction::Joining(None));
        }
        self.joining = false;
        self.join_invite = None;
        self.join_deadline = None;
        self.join_redial_at = None;
        self.host_punch = None;
        // Host'ta `invite_addrs` yalnız kabul edilen yanıt kodunun adresleridir (yoksa boş);
        // katılımcıda davetin adayları. İkisi de eşleşmede kararlı adres olarak kaydedilir.
        if self.room_expires.is_some() {
            // Davet tek kullanımlık: geçici bağlantı kurulunca oda kapanır.
            self.close_room();
        }
        self.go(SessionState::Authenticating);
        let replaces_pinned = self.pinned.is_some_and(|k| !keys_equal(&k, &peer));
        self.link_seq = self.link_seq.wrapping_add(1);
        self.active = Some(Active {
            link,
            peer,
            pairing: Some(Pairing {
                local: None,
                peer_confirmed: false,
                replaces_pinned,
                words,
            }),
            ring: None,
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
                && active.ring.is_none()
                && self.is_preferred_leg(&link, &peer)
                && !self.is_preferred_leg(&active.link, &active.peer);
            if keep_new {
                self.drop_active(CloseCode::DuplicateLeg);
            } else {
                link.close(CloseCode::DuplicateLeg);
                return;
            }
        }
        let prev = self.state;
        let rings = link.rings();
        let accept = match prev {
            SessionState::Connecting => self.call.is_some(),
            SessionState::Reconnecting | SessionState::Connected => true,
            // Oda açıkken eşleşmiş kişi ararsa: arama **her eşte** çalar (T016-B ORTA-1:
            // otomatik kabul yok), kabul edilmeden ses yok. Yeniden çalma sınırı geçerli.
            SessionState::Listening => self.ring_unblocked(now),
            // T016-B: hazır beklemede yalnız çalabilen eş (eski eş bugünkü gibi reddedilir).
            SessionState::Idle | SessionState::NewInviteRequired => {
                self.standby_accepts(rings, now)
            }
            _ => false,
        };
        if !accept {
            // `Normal` değil: karşı tarafa "kapattı" dedirtmez; arayan yeniden dener.
            link.close(CloseCode::Busy);
            return;
        }
        // T016-B çalma kapısı (görüşme sürerken yenilenen bacak hariç). Yerel onay: aramayı
        // biz başlattıysak var (iki taraf da bastı = kabul, bugünkü gibi). Boşta/açık odada
        // gelen sabitlenmiş arama **eşin yeteneğinden bağımsız** yerelde çalar ve ses yerel
        // kabule kadar başlamaz (ORTA-1). Çalabilen eşte eşin kabulü `CallAccepted` ile gelir;
        // RING bildirmeyen (eski) eş kendini zaten bağlı sayar: kabulü örtüktür, ona
        // `CallAccepted` gönderilmez ve kabulümüze kadar gönderdiği ses kapıda atılır.
        let consent = !matches!(
            prev,
            SessionState::Idle | SessionState::NewInviteRequired | SessionState::Listening
        );
        let gate = (rings || !consent)
            && !matches!(prev, SessionState::Reconnecting | SessionState::Connected);
        if rings && consent && link.send_control(&ControlMessage::CallAccepted).is_err() {
            link.close(CloseCode::Normal);
            return;
        }
        // T016-C (T016B-D3b): açık odada çalan gelen arama odayı ve daveti **korur** (ret ya
        // da cevapsız kalırsa `Dinliyor`a dönülür; çalarken davetle gelen `Busy` alır). Oda
        // yalnız arama kabul edilince kapanır (`maybe_ring_complete`).
        let keep_room = gate && !consent && prev == SessionState::Listening;
        if self.room_expires.is_some() && !keep_room {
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
        // ORTA-2/O3: yalnız **bizim aradığımız** adres sonraki aramanın hedefi olur ve kaydın
        // başına geçer. Gelen bağlantının kaynak adresi (NAT'ın geçici eşlemesi olabilir)
        // kararlı adreslerin önüne geçmez: hedef yoksa hedef olur, kayda en sona eklenir.
        let dialed = link.locally_initiated();
        if dialed && let Some(r) = remote {
            // Eşimiz bu adreste yanıt verdi: artık atlanmaz.
            let r = normalized(&r);
            self.bad_addrs.retain(|b| *b != r);
        }
        if let Some(r) = remote
            && (dialed || self.peer_addr.is_none())
        {
            self.peer_addr = Some(r);
            if dialed {
                self.addr_manual = false;
            }
        }
        self.link_seq = self.link_seq.wrapping_add(1);
        self.active = Some(Active {
            link,
            peer,
            pairing: None,
            ring: gate.then_some(RingGate {
                incoming: !consent,
                local: consent,
                // Eski (RING'siz) eşin kabulü örtüktür.
                peer: !rings,
                deadline: now + self.cfg.ring_timeout,
            }),
        });
        self.cand_pending = true;
        self.reconnect_backoff = Duration::ZERO;
        // Sabitlenmiş anahtarla el sıkışma bu adreste tamamlandı: adres kanıtlı (T016-B) ve
        // depoya (değiştiyse) yazılır. Kabul beklenmez (ret de adresi kanıtlar).
        if let Some(r) = remote {
            self.remember_peer_addr(r, peer, dialed, now);
        }
        if gate {
            // Ses yok, mikrofon açılmaz: yalnız iki kabulden sonra (`maybe_ring_complete`).
            if consent {
                if self.state != SessionState::Authenticating {
                    self.go(SessionState::Authenticating);
                }
                self.go(SessionState::Ringing { incoming: false });
            } else {
                self.go(SessionState::Ringing { incoming: true });
            }
            return;
        }
        if self.state != SessionState::Reconnecting && self.state != SessionState::Connected {
            self.go(SessionState::Authenticating);
        }
        self.go(SessionState::Connected);
        self.start_media();
    }

    /// Adres listesi: verilen sırayla, politika süzgecinden geçen, yinelenmeyen, en çok
    /// [`MAX_PEER_ADDRS`] adres (IPv6 akış etiketi atılır; kayıt biçimiyle aynı) ve en çok
    /// [`MAX_STORED_V6`] IPv6 adresi (T024: sırada ilk gelen kalır).
    fn merged_addrs<'a>(&self, it: impl Iterator<Item = &'a PeerAddr>) -> Vec<PeerAddr> {
        let mut out: Vec<PeerAddr> = Vec::with_capacity(MAX_PEER_ADDRS);
        for a in it {
            if out.len() >= MAX_PEER_ADDRS {
                break;
            }
            let a = normalized(a);
            if is_v6(&a) && out.iter().filter(|o| is_v6(o)).count() >= MAX_STORED_V6 {
                continue;
            }
            if storable_addr(&self.cfg, &a) && !out.contains(&a) {
                out.push(a);
            }
        }
        // Bu süreçte başka anahtarla yanıt veren adresler korunur ama sona düşer (DÜŞÜK-D).
        let (mut good, bad): (Vec<PeerAddr>, Vec<PeerAddr>) =
            out.into_iter().partition(|a| !self.bad_addrs.contains(a));
        good.extend(bad);
        good
    }

    /// Sabitlenmiş eşle bağlanılan adresi kaydeder: **aradığımız** adres (`dialed`) listenin
    /// başına, gelen bağlantının kaynak adresi listenin sonuna (yer varsa; kararlı adresler
    /// yerinden çıkmaz). Liste değişmediyse depoya dokunulmaz (her bağlantıda DPAPI
    /// okuma/yazma yok). Yazım hatası görüşmeyi bozmaz.
    fn remember_peer_addr(&mut self, addr: PeerAddr, peer: PublicKey, dialed: bool, now: Instant) {
        if !self.pinned.is_some_and(|k| keys_equal(&k, &peer)) {
            return;
        }
        // T016-B: el sıkışması bu adreste tamamlandı (kanıt; kaba, saatte en çok bir yenileme).
        let proof_changed = storable_addr(&self.cfg, &addr) && self.mark_proven(&addr, now);
        if proof_changed {
            self.proven_dirty = true;
        }
        let list = if dialed {
            self.merged_addrs(core::iter::once(&addr).chain(self.stored_addrs.iter()))
        } else {
            // T024: IPv6'da NAT eşlemesi yoktur, gelen kaynak adresi eşin şu anki adresidir;
            // eskimiş (geçici) IPv6 kaydının yerini alır.
            let fresh = is_v6(&addr) && storable_addr(&self.cfg, &addr);
            self.merged_addrs(
                self.stored_addrs
                    .iter()
                    .filter(|a| !(fresh && is_v6(a)))
                    .chain(core::iter::once(&addr)),
            )
        };
        self.store_peer_addrs(list, peer);
    }

    /// Adres listesini (değiştiyse) sabitlenmiş eşin kaydına yazar; yazım hatası görüşmeyi
    /// bozmaz, adres loglanmaz.
    fn store_peer_addrs(&mut self, list: Vec<PeerAddr>, peer: PublicKey) {
        let list = self.proven_first(list);
        if list == self.stored_addrs && !self.proven_dirty {
            return;
        }
        let with = self.with_proofs(&list);
        let r = self.store.load().and_then(|rec| {
            let mut rec = rec.ok_or(SecretsError::Corrupt)?;
            if !rec.peer().is_some_and(|p| keys_equal(&p.public_key, &peer)) {
                return Err(SecretsError::NoPinnedPeer);
            }
            if rec.set_peer_addrs_proven(&with)? {
                self.store.save(&rec)?;
            }
            Ok(())
        });
        match r {
            Ok(()) => {
                self.stored_addrs = list;
                self.proven_dirty = false;
                // Kayıtta olmayan adresin kanıtı bellekte de tutulmaz.
                let kept = &self.stored_addrs;
                self.proven.retain(|(a, _)| kept.contains(a));
            }
            // Adres yazılmaz; yalnız hata türü.
            Err(e) => tracing::warn!(error = %e, "session: peer address not stored"),
        }
    }

    /// T016-B (T016-D3 kalanı): kayıt listesinin başında yalnız el sıkışmasıyla kanıtlanmış
    /// adres durabilir. Baştaki kanıtsızsa ilk kanıtlı (ve bu süreçte elenmemiş) adres başa
    /// alınır; kalan sıra korunur. Kanıtlı adres yoksa liste değişmez.
    fn proven_first(&self, mut list: Vec<PeerAddr>) -> Vec<PeerAddr> {
        if list.first().is_none_or(|a| self.proof_of(a) > 0) {
            return list;
        }
        if let Some(i) = list
            .iter()
            .position(|a| self.proof_of(a) > 0 && !self.bad_addrs.contains(&normalized(a)))
        {
            let a = list.remove(i);
            list.insert(0, a);
        }
        list
    }

    /// Listeyi kayıt biçimine (adres, kanıt zamanı) çevirir.
    fn with_proofs(&self, list: &[PeerAddr]) -> Vec<(PeerAddr, u64)> {
        list.iter().map(|a| (*a, self.proof_of(a))).collect()
    }

    /// Adres halkası: depodaki adresler, sonra eşin bu görüşmede bildirdiği adresler (T010).
    fn addr_ring(&self) -> Vec<PeerAddr> {
        let mut ring: Vec<PeerAddr> = Vec::with_capacity(self.stored_addrs.len());
        for a in self.stored_addrs.iter().chain(&self.learned) {
            let a = normalized(a);
            // Bu süreçte başka anahtarla yanıt veren adres atlanır (DÜŞÜK-D).
            if !ring.contains(&a) && !self.bad_addrs.contains(&a) {
                ring.push(a);
            }
        }
        ring
    }

    /// Sabitlenmiş aramanın adres listesi: birincil hedef (`peer_addr`) önce, sonra halkanın
    /// geri kalanı sırayla (kademeli paralel denenir; ORTA-2/D4). Elle girilen adres tek başına.
    fn pinned_dial_addrs(&self, first: PeerAddr) -> Vec<PeerAddr> {
        let mut out = vec![first];
        if self.addr_manual {
            return out;
        }
        let first = normalized(&first);
        let ring = self.addr_ring();
        let n = ring.len();
        let start = ring.iter().position(|s| *s == first).map_or(0, |i| i + 1);
        for i in 0..n {
            if let Some(a) = ring.get((start + i) % n)
                && *a != first
                && !out.contains(a)
                && out.len() < MAX_CANDIDATES
            {
                out.push(*a);
            }
        }
        out
    }

    /// Gönderilen ve alınan (geçerli) `KeepLeg` sayısı: çapraz bacak tekilleştirmesinin
    /// `KeepLeg` yolundan geçtiğinin tanılaması (adres/anahtar içermez).
    pub fn keep_leg_counts(&self) -> (u64, u64) {
        (self.keep_legs_sent, self.keep_legs_received)
    }

    /// Sürücü: kademeli aramada bu adres **başka anahtarla** yanıt verdi (ORTA-2/D1).
    ///
    /// Yalnız sabitlenmiş arama kuşağında (`generation`) uygulanır; davet aramasındaki
    /// uyuşmazlık eşin adres listesine dokunmaz (DÜŞÜK-C). Adres bu süreçte aramada atlanır;
    /// kayıttan **silinmez**: sonraki başarılı bağlantının yazımında korunur (sona düşer;
    /// DÜŞÜK-D). Elle girilen adres atlanmaz: kullanıcının verdiği adres yanlış anahtar
    /// verirse arama ölümcül hatayla biter.
    pub fn dial_addr_mismatch(&mut self, generation: u64, addr: PeerAddr) {
        if self.pinned_dial_gen != Some(generation) {
            return;
        }
        self.addr_mismatches = self.addr_mismatches.saturating_add(1);
        self.mark_bad(addr);
    }

    /// Adresi bu süreçte aramadan çıkarır (kayıt değişmez). Liste en çok [`MAX_BAD_ADDRS`]
    /// adres tutar; doluyken yeni eleme **en eskisini** düşürür (o adres yeniden aranabilir).
    fn mark_bad(&mut self, addr: PeerAddr) {
        let a = normalized(&addr);
        if self.addr_manual && self.peer_addr.is_some_and(|p| normalized(&p) == a) {
            return;
        }
        if !self.bad_addrs.contains(&a) {
            if self.bad_addrs.len() >= MAX_BAD_ADDRS {
                self.bad_addrs.remove(0);
            }
            self.bad_addrs.push(a);
        }
        if self.peer_addr.is_some_and(|p| normalized(&p) == a) {
            self.peer_addr = self.addr_ring().first().copied();
        }
    }

    /// Bildirilen adres uyuşmazlığı sayısı (tanılama; testler).
    pub fn addr_mismatch_count(&self) -> u64 {
        self.addr_mismatches
    }

    /// Bu süreçte aramada atlanan (yanlış anahtar yüzünden elenen) adres sayısı (tanılama;
    /// adres içermez).
    pub fn skipped_addr_count(&self) -> usize {
        self.bad_addrs.len()
    }

    /// Başarısız aramadan sonra depodaki bir sonraki adres (döngüsel). Elle girilen adres
    /// ya da tek adres varsa değişmez.
    fn rotate_stored_addr(&mut self) {
        let ring = self.addr_ring();
        let n = ring.len();
        if self.addr_manual || n < 2 {
            return;
        }
        let next = self
            .peer_addr
            .and_then(|a| {
                let a = normalized(&a);
                ring.iter().position(|s| *s == a)
            })
            .map_or(0, |i| (i + 1) % n);
        self.peer_addr = ring.get(next).copied();
    }

    /// Eş unutulunca/kimlik yenilenince bellekteki tüm eş adresleri silinir.
    fn clear_addrs(&mut self) {
        self.peer_addr = None;
        self.addr_manual = false;
        self.stored_addrs.clear();
        self.invite_addrs.clear();
        self.learned.clear();
        self.learned_dirty = false;
        self.learned_base = None;
        self.bad_addrs.clear();
        self.proven.clear();
        self.proven_dirty = false;
        self.clear_code();
    }

    fn is_preferred_leg(&self, link: &L, peer: &PublicKey) -> bool {
        link.locally_initiated() == self.local_is_smaller(peer)
    }

    fn start_media(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        self.mode = match self.pending_mode {
            ConnectionMode::Unknown => connection_mode(active.link.remote_addr(), false),
            m => m,
        };
        self.pending_mode = ConnectionMode::Unknown;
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
                // Yeni görüşme: önceki görüşmenin uyarlama durumu taşınmaz (encoder varsayılan
                // parametrelerle başladı).
                if let Some(adapter) = self.adapter.as_mut() {
                    adapter.reset();
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "session: pipeline start failed");
                self.emit(SessionEvent::Error(text::AUDIO_FAILED));
            }
        }
    }

    /// Etkin bağlantıyı `Bye` ile bitirir (kapanış `bye_linger` sonra). Depoya dokunmaz.
    fn end_active(&mut self, reason: Option<ByeReason>, now: Instant) {
        self.flush_learned();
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
        self.flush_learned();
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
                // Yerel adaylar sürücüde yenilenir; değişmediyse de bir kez bildirilir.
                self.cand_pending = true;
                if ev == EngineEvent::ResumedFromSleep {
                    // Uykuda `Instant` durabilir: duvar saati tabanı yeniden alınır (geri
                    // gitmez; DÜŞÜK-2).
                    self.rebase_wall(now);
                }
                if self.standby_active() {
                    // T016-B: yeni ağda dış adres (onay varsa tek sorgu) ve hemen yoklama.
                    self.actions.push_back(NetAction::RefreshExternal);
                    self.probe_at = None;
                }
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
        self.reconnect_backoff = Duration::ZERO;
        self.go(SessionState::Reconnecting);
    }

    // --- aday güncellemeleri (T010) -------------------------------------------

    /// Sürücü: yerel adaylar (başlangıçta ve ağ değişiminde). Sabit kipte görüşme varsa
    /// karşıya bildirilir (hız sınırlı). Adresler loglanmaz.
    pub fn set_local_candidates(&mut self, list: Vec<SocketAddr>) {
        let list: Vec<SocketAddr> = list.into_iter().take(MAX_CANDIDATES).collect();
        if list != self.local_cands {
            self.local_cands = list;
            self.cand_pending = true;
        }
    }

    /// Bekleyen aday güncellemesini (hız sınırına uyarak) gönderir.
    fn maybe_send_candidates(&mut self, now: Instant) {
        if !self.cand_pending || self.local_cands.is_empty() {
            return;
        }
        if self
            .cand_sent_at
            .is_some_and(|t| now.saturating_duration_since(t) < CANDIDATE_UPDATE_MIN_INTERVAL)
        {
            return;
        }
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.pairing.is_some() || self.state != SessionState::Connected {
            // Geçici (eşleşmemiş) eşe adres bildirilmez.
            return;
        }
        let mut list = CandidateList::new();
        for a in &self.local_cands {
            if let Ok(c) = Candidate::new(*a) {
                let _ = list.push(c);
            }
        }
        if list.is_empty() {
            self.cand_pending = false;
            return;
        }
        if active
            .link
            .send_control(&ControlMessage::CandidateUpdate { candidates: list })
            .is_ok()
        {
            self.cand_sent_at = Some(now);
            self.cand_pending = false;
        }
    }

    /// Eşten gelen aday güncellemesi: yalnız sabitlenmiş eşle `Bağlı`yken; kova ile hız
    /// sınırlı; kanonik biçim + adres sınıfı süzgeci + kendi adreslerimiz atılır (yansıtma
    /// koruması). Sonuç yalnız bellekte tutulur ve yeniden bağlanmada aranır.
    fn peer_candidates(&mut self, list: &CandidateList, now: Instant) {
        let pinned_active = self.active.as_ref().is_some_and(|a| a.pairing.is_none());
        if !pinned_active {
            return;
        }
        match self.cand_refill_at {
            None => self.cand_refill_at = Some(now),
            Some(t) => {
                let gained = now.saturating_duration_since(t).as_millis()
                    / CANDIDATE_UPDATE_REFILL.as_millis().max(1);
                if gained > 0 {
                    let g = u32::try_from(gained).unwrap_or(u32::MAX);
                    self.cand_tokens = self
                        .cand_tokens
                        .saturating_add(g)
                        .min(CANDIDATE_UPDATE_BURST);
                    self.cand_refill_at = Some(now);
                }
            }
        }
        if self.cand_tokens == 0 {
            tracing::debug!("session: candidate update rate-limited");
            return;
        }
        self.cand_tokens -= 1;
        let raw: Vec<SocketAddr> = list.as_slice().iter().map(Candidate::socket_addr).collect();
        let ok = sv_net::discovery::candidates::filter_remote(
            &raw,
            &self.local_cands,
            self.cfg.allow_loopback_candidates,
        );
        // Kalıcı kayıt/arama süzgeci (T016-A DÜŞÜK-3: ayrılmış/belgeleme blokları atılır).
        let learned: Vec<PeerAddr> = ok
            .into_iter()
            .map(PeerAddr::new)
            .filter(|a| storable_addr(&self.cfg, a))
            .take(MAX_LEARNED_ADDRS)
            .collect();
        if learned != self.learned {
            self.learned = learned;
            self.learned_dirty = true;
        }
        self.maybe_persist_learned(now);
    }

    /// T016-A DÜŞÜK-2: öğrenilmiş adresler değiştiyse kalıcı kayda en çok
    /// [`LEARNED_PERSIST_MIN_INTERVAL`]'da bir yazılır (ilk değişiklik hemen); kalan değişiklik
    /// süre dolunca `tick`'te, ya da bağlantı kapanırken [`Self::flush_learned`] ile yazılır.
    fn maybe_persist_learned(&mut self, now: Instant) {
        if !self.learned_dirty {
            return;
        }
        let interval = if cfg!(debug_assertions) {
            self.cfg.learned_persist_interval
        } else {
            LEARNED_PERSIST_MIN_INTERVAL
        };
        if self
            .learned_saved_at
            .is_some_and(|t| now.saturating_duration_since(t) < interval)
        {
            return;
        }
        self.learned_saved_at = Some(now);
        self.learned_dirty = false;
        self.persist_learned();
    }

    /// Görüşme bağlantısı bırakılmadan hemen önce: yazılmamış öğrenilmiş adres değişikliği
    /// varsa son kez yazılır (hız sınırı beklenmez; bağlantı başına en çok bir).
    fn flush_learned(&mut self) {
        if self.learned_dirty {
            self.learned_dirty = false;
            self.persist_learned();
        }
        self.learned_base = None;
    }

    /// T016-A: eşin bildirdiği adresler kalıcı kayda yazılır; böylece her görüşme iki tarafın
    /// kaydını tazeler. Sıra: şu an bağlı olunan adres (aradığımız ya da gelen bağlantının
    /// kaynağı; kayıtta yeri neresi olursa olsun, ORTA-2), sonra eşin bildirdiği dış adresler
    /// (genel IPv4/IPv6, paylaşılan/overlay), sonra depodaki öteki adresler, en son eşin
    /// bildirdiği ev içi adresler. Eşin bildirdikleri toplam **en çok
    /// [`MAX_PERSISTED_LEARNED`]** yuva alır; böylece eşin bildirimi çalışan adresi ve (varsa)
    /// önceden kayıtlı bir adresi kayıttan atamaz. T024: IPv6'dan en çok [`MAX_STORED_V6`]
    /// tutulur; şu an bağlı olunan, yoksa eşin şimdi bildirdiği IPv6 adresi kayıttaki eski IPv6
    /// adresinin yerini alır (IPv4 kayıtlarına dokunmaz). En çok
    /// [`MAX_PEER_ADDRS`], politika süzgeci ve "yanlış anahtar sona" kuralı
    /// [`Self::merged_addrs`]'tan. Yansıtma süzgeci girişte uygulandı. Liste değişmediyse
    /// depoya dokunulmaz.
    fn persist_learned(&mut self) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        if active.pairing.is_some() {
            return;
        }
        let peer = active.peer;
        if !self.pinned.is_some_and(|k| keys_equal(&k, &peer)) {
            return;
        }
        // Bağlı olunan adres (saklanabilirse). T016-D8: yalnız **bizim aradığımız** adres başa
        // geçer; gelen bağlantının kaynağı (NAT'ın her aramada değişebilen eşlemesi)
        // `remember_peer_addr`'ın verdiği yerde kalır, kararlı adresleri itmez.
        let dialed = active.link.locally_initiated();
        let current: Option<PeerAddr> = active
            .link
            .remote_addr()
            .map(|a| normalized(&a))
            .filter(|a| storable_addr(&self.cfg, a));
        // Eşin bildirdikleri: önce dış, sonra ev içi; toplam en çok `MAX_PERSISTED_LEARNED`.
        let mut announced: Vec<PeerAddr> = Vec::with_capacity(MAX_PERSISTED_LEARNED);
        let external = self.learned.iter().filter(|a| is_external(a));
        let lan = self.learned.iter().filter(|a| !is_external(a));
        for a in external.chain(lan) {
            if announced.len() >= MAX_PERSISTED_LEARNED {
                break;
            }
            let a = normalized(a);
            if is_v6(&a) && current.iter().chain(&announced).any(is_v6) {
                continue;
            }
            if storable_addr(&self.cfg, &a) && Some(a) != current && !announced.contains(&a) {
                announced.push(a);
            }
        }
        let fresh_v6 = current.iter().chain(&announced).any(is_v6);
        // Dış bildirilenler kayıttaki adreslerin önüne, ev içi bildirilenler arkasına.
        let (ext, lan): (Vec<PeerAddr>, Vec<PeerAddr>) =
            announced.into_iter().partition(is_external);
        let mut base = self
            .learned_base
            .get_or_insert_with(|| self.stored_addrs.clone())
            .clone();
        base.retain(|a| !(fresh_v6 && is_v6(a)));
        let list = if dialed {
            self.merged_addrs(
                current
                    .iter()
                    .chain(ext.iter())
                    .chain(base.iter())
                    .chain(lan.iter()),
            )
        } else {
            // Gelen bağlantı: kayıttakiler (çalışan kaynak dahil, yeri korunur) önce; eşin
            // duyurdukları yalnız boş yuvalara.
            self.merged_addrs(
                base.iter()
                    .chain(current.iter())
                    .chain(ext.iter())
                    .chain(lan.iter()),
            )
        };
        self.store_peer_addrs(list, peer);
    }

    // --- periyodik ----------------------------------------------------------

    /// Periyodik bakım (kontrol thread'i, ~20–100 ms): bağlantı olayları, denetleyici,
    /// alıcı raporu, zamanlayıcılar.
    pub fn tick(&mut self, now: Instant) {
        self.expire_code(now);
        self.drain_legs(now);
        self.try_decide(now);
        self.drain_link(now);
        self.controller.poll();
        if let Some(adapter) = self.adapter.as_mut() {
            // T009: RT dışı karar; pipeline'a yalnız `Copy` bir komut gider. Bağlantı yoksa
            // (görüşme dışı) yol istatistiği yok ve uyarlayıcı kendini sıfırlar.
            let path = if adapter.is_due(now) {
                self.active.as_ref().map(|a| a.link.path_stats())
            } else {
                None
            };
            adapter.tick(now, &mut self.controller, path);
        }
        if let Some(a) = self.active.as_mut()
            && let Some((seq, r)) = self.controller.receiver_report(now)
        {
            a.link.send_report(seq, &r);
        }
        while let Some(ev) = self.controller.next_event() {
            self.emit(SessionEvent::Engine(ev));
        }
        self.run_timers(now);
        self.run_standby(now);
        self.maybe_send_candidates(now);
        self.maybe_persist_learned(now);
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
                TransportEvent::Control(ControlMessage::CandidateUpdate { candidates }) => {
                    self.peer_candidates(&candidates, now);
                }
                TransportEvent::Control(ControlMessage::CallAccepted) => self.peer_accepted(now),
                TransportEvent::Control(_) => {
                    // BitrateHint (T009); karar sonrası KeepLeg yinelemesi zararsız.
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
        let ringing = self.active.as_ref().and_then(|a| a.ring);
        if ringing.is_some_and(|g| g.incoming) {
            // T016-B: arayan vazgeçti (ya da süre doldu): cevapsız arama, hazır beklemeye dön.
            self.ring_ended_locally(None, now);
            self.emit(
                if matches!(
                    reason,
                    ByeReason::PeerForgotten | ByeReason::IdentityRenewed
                ) {
                    SessionEvent::Ended(text::PEER_UNPAIRED)
                } else {
                    SessionEvent::Notice(text::MISSED_CALL)
                },
            );
            return;
        }
        self.end_active(None, now);
        self.cancel_all();
        self.go(SessionState::Idle);
        self.emit(SessionEvent::Ended(match reason {
            ByeReason::SasRejected => text::PEER_REJECTED_SAS,
            _ if provisional => text::PROVISIONAL_CLOSED,
            ByeReason::PeerForgotten | ByeReason::IdentityRenewed => text::PEER_UNPAIRED,
            ByeReason::CallRejected => text::PEER_REJECTED_CALL,
            ByeReason::NoAnswer => text::NO_ANSWER,
            _ => text::PEER_HUNG_UP,
        }));
    }

    fn link_closed(&mut self, code: Option<CloseCode>, by_peer: bool, now: Instant) {
        let provisional = self.active.as_ref().is_some_and(|a| a.pairing.is_some());
        if self
            .active
            .as_ref()
            .and_then(|a| a.ring)
            .is_some_and(|g| g.incoming)
        {
            // T016-B: çalarken bağlantı koptu: cevapsız arama (yeniden bağlanma yok).
            self.ring_ended_locally(None, now);
            self.emit(SessionEvent::Notice(text::MISSED_CALL));
            return;
        }
        self.drop_active(CloseCode::Normal);
        if provisional {
            // Geçici eş: yeniden bağlanma ve kayıt yok (iz bırakmaz).
            self.cancel_all();
            self.go(SessionState::Idle);
            self.emit(SessionEvent::Ended(text::PROVISIONAL_CLOSED));
            return;
        }
        let orderly = by_peer && matches!(code, Some(CloseCode::Normal));
        // Çapraz bacak kararıyla kapanan bacak: tutulan bacak gelmek üzeredir.
        let duplicate = matches!(
            code,
            Some(CloseCode::DuplicateLeg | CloseCode::Replaced | CloseCode::KeepLegTimeout)
        );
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
                self.cfg.keep_leg_window.max(self.cfg.dial_grace)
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
        self.run_ring_timer(now);
        if let Some(t) = self.provisional_talk_until
            && now >= t
        {
            // T022: tek basışta en çok `PROVISIONAL_TALK_MAX`; yeniden basmak gerekir.
            self.provisional_talk_until = None;
            self.provisional_talk_capped = true;
            if let Err(e) = self.controller.set_provisional_talk(false) {
                tracing::debug!(error = %e, "session: provisional talk close pending");
            }
        }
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
                && self.legs.is_empty()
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
                && self.legs.is_empty()
                && self.dial_pending.is_none()
            {
                self.redial_at = None;
                self.dial_pinned_now();
            }
        }
        if self.joining && self.state == SessionState::Connecting && self.active.is_none() {
            if self.join_deadline.is_some_and(|t| now >= t) {
                // Davet süresi içinde iki yönden de bağlanılamadı.
                let lan_only = self.peer_code_lan_only;
                self.cancel_all();
                self.go(SessionState::Idle);
                self.emit(SessionEvent::Error(if lan_only {
                    text::PEER_INVITE_LAN_ONLY
                } else {
                    text::FIREWALL
                }));
                self.emit(SessionEvent::Engine(EngineEvent::Notice(
                    UserNotice::FirewallMayBlock,
                )));
            } else if let Some(at) = self.join_redial_at
                && now >= at
                && self.legs.is_empty()
                && self.dial_pending.is_none()
            {
                self.join_redial_at = None;
                self.dial_invite_now();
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

/// Bağlantı modu: uzak adresin sınıfından; genel IPv4'te `simultaneous` (iki taraf aynı anda
/// arıyordu) → delinmiş, değilse doğrudan.
fn connection_mode(remote: Option<PeerAddr>, simultaneous: bool) -> ConnectionMode {
    use sv_net::discovery::candidates::{AddrClass, classify_ip};
    let Some(r) = remote else {
        return ConnectionMode::Unknown;
    };
    match classify_ip(r.expose().ip()) {
        AddrClass::Loopback | AddrClass::LinkLocal | AddrClass::Private => ConnectionMode::Lan,
        AddrClass::SharedOrOverlay => ConnectionMode::Overlay,
        AddrClass::PublicV6 => ConnectionMode::Ipv6,
        AddrClass::PublicV4 if simultaneous => ConnectionMode::Punched,
        AddrClass::PublicV4 => ConnectionMode::DirectV4,
        AddrClass::Unusable => ConnectionMode::Unknown,
    }
}

/// UI metni: bağlantı modu satırı (sade Türkçe; adres içermez).
pub const fn connection_mode_text(mode: ConnectionMode) -> &'static str {
    match mode {
        ConnectionMode::Lan => "Bağlantı: yerel ağ",
        ConnectionMode::DirectV4 => "Bağlantı: doğrudan (IPv4)",
        ConnectionMode::Ipv6 => "Bağlantı: doğrudan (IPv6)",
        ConnectionMode::Punched => "Bağlantı: doğrudan (NAT delindi)",
        ConnectionMode::Overlay => "Bağlantı: sanal ağ (ör. Tailscale)",
        _ => "Bağlantı: —",
    }
}

/// Üstel geri çekilme: 0 → 0,5 s → 1 → 2 → 4 → 8 s (üst sınır; ADR-002).
fn next_backoff(prev: Duration) -> Duration {
    let min = Duration::from_millis(u64::from(RECONNECT_BACKOFF_MIN_MS));
    let max = Duration::from_millis(u64::from(RECONNECT_BACKOFF_MAX_MS));
    if prev.is_zero() {
        min
    } else {
        prev.saturating_mul(2).min(max)
    }
}

/// Eş adresi depoya yazılabilir/depodan aranabilir mi: aranabilir (kapı ≠ 0, belirtilmemiş
/// ya da çok noktaya yayın değil), geri döngü politikasına uygun ve ayrılmış/belgeleme
/// bloğunda değil (T016-A DÜŞÜK-3; [`reserved_ip`]). Öğrenilen (eşin bildirdiği) ve kalıcı
/// kayıttaki adreslerin tek süzgeci.
fn storable_addr(cfg: &SessionConfig, a: &PeerAddr) -> bool {
    let a = a.expose();
    a.port() != 0
        && !a.ip().is_unspecified()
        && !a.ip().is_multicast()
        && (cfg.allow_loopback_candidates || !a.ip().is_loopback())
        && (test_ranges_allowed(cfg) || !reserved_ip(a.ip()))
}

/// Ayrılmış belgeleme/kıyaslama blokları testlerde kabul edilir mi: yalnız hata ayıklama
/// derlemesinde **ve** yapılandırma açıkça isterse. Sürüm derlemesinde `cfg!(debug_assertions)`
/// derleme zamanında `false`'tur: yapılandırma ne derse desin süzgeç her zaman etkindir.
const fn test_ranges_allowed(cfg: &SessionConfig) -> bool {
    cfg!(debug_assertions) && cfg.allow_reserved_test_addrs
}

/// Kullanılamayacak ya da gerçek bir eşe ait olamayacak blok (T016-A DÜŞÜK-3): 0.0.0.0/8,
/// 240.0.0.0/4 (yayın dahil), 198.18.0.0/15 (kıyaslama), belgeleme blokları 192.0.2.0/24,
/// 198.51.100.0/24, 203.0.113.0/24 ve IPv6 belgeleme 2001:db8::/32 (IPv4-eşlemeli biçim de).
fn reserved_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            a == 0
                || a >= 240
                || (a == 198 && (b & 0xFE) == 18)
                || (a, b, c) == (192, 0, 2)
                || (a, b, c) == (198, 51, 100)
                || (a, b, c) == (203, 0, 113)
        }
        IpAddr::V6(v6) => {
            let [s0, s1, ..] = v6.segments();
            s0 == 0x2001 && s1 == 0x0db8
        }
    }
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
    mode: AtomicU8,
    keep_legs_sent: AtomicU64,
    keep_legs_received: AtomicU64,
    addr_mismatches: AtomicU64,
    /// TX'in uyguladığı PTT kapısı (T011, tanılama).
    ptt_applied: AtomicBool,
    /// T022: ilk eşleşmede pencere düğmesinin mikrofon kapısı açık.
    provisional_talk: AtomicBool,
    /// Encoder uyarlaması (T009, tanılama): [`AdaptView`] alanları.
    adapt_enabled: AtomicBool,
    adapt_bitrate_bps: AtomicU32,
    adapt_fec: AtomicBool,
    adapt_changes: AtomicU64,
    encoder_bitrate_bps: AtomicU32,
    /// T012 (T006-D3): SAS isteminin bağlantıya bağlı anlık görüntüsü ([`SasView`]).
    sas: SasCell,
    /// T012: görüşme istatistikleri ([`CallStatsView`]; en çok [`STATS_INTERVAL`]'da bir).
    stats: StatsCell,
    /// T012: sabitlenmiş eşin açık anahtarı (parmak izi gösterimi; loglanmaz).
    pinned_key: KeyCell,
    /// T016-A: kendi kodumuzun uyarısı (0 yok, 1 yalnız ev içi + STUN kapalı, 2 STUN yanıtsız).
    own_code_warning: AtomicU8,
    /// T016-A: STUN'un gördüğü dış port yerel porttan farklı (tanılama).
    stun_port_changed: AtomicBool,
    /// T016-A: uç noktanın gönderdiği ham (QUIC dışı) datagram sayısı ve yapılan STUN
    /// sorgusu sayısı (onay kapalıyken 0 kalmalı; testler ve tanılama).
    raw_datagrams_sent: AtomicU64,
    stun_queries: AtomicU64,
    /// T016-B: hazır bekleme etkin (ayar açık + eşleşilmiş kişi) ve gönderilen yoklama sayısı.
    standby: AtomicBool,
    probes_sent: AtomicU64,
}

/// Encoder uyarlamasının anlık görüntüsü (T009, tanılama/test; UI'da gösterilmez).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdaptView {
    /// Uyarlayıcı kurulu (uyarlama açık).
    pub enabled: bool,
    /// Uyarlayıcının istediği (son gönderdiği) bitrate (bps; kapalıyken 0).
    pub bitrate_bps: u32,
    /// Uyarlayıcı FEC istiyor (`Dayanıklı`).
    pub fec: bool,
    /// Bu görüşmede gönderilen parametre değişikliği.
    pub changes: u64,
    /// TX'in uyguladığı bitrate (bps; pipeline metriği). 0: pipeline yok.
    pub encoder_bitrate_bps: u32,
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
    /// Etkin bağlantının modu (T010).
    pub mode: ConnectionMode,
    /// T016-A: kendi kodumuz (davet/yanıt) için uyarı; yalnız kod kullanımdayken.
    pub own_code_warning: Option<OwnCodeWarning>,
    /// T016-A: STUN'un gördüğü dış port yerel porttan farklı (yalnız tanılama bilgisi).
    pub stun_port_changed: bool,
    /// T016-B: hazır bekleme etkin (ayar açık ve eşleşilmiş kişi var).
    pub standby: bool,
    /// T022: ilk eşleşmede (`BağlıGeçici`) pencere düğmesinin mikrofon kapısı motor tarafında
    /// açık. Gönderimin gerçekten sürdüğü ayrıca `confirmed` ve susturma/sağırlıkla okunur.
    pub provisional_talk: bool,
}

const ALL_MODES: [ConnectionMode; 6] = [
    ConnectionMode::Unknown,
    ConnectionMode::Lan,
    ConnectionMode::DirectV4,
    ConnectionMode::Ipv6,
    ConnectionMode::Punched,
    ConnectionMode::Overlay,
];

const ALL_STATES: [SessionState; 10] = [
    SessionState::Idle,
    SessionState::Listening,
    SessionState::Connecting,
    SessionState::Authenticating,
    SessionState::ConnectedProvisional,
    SessionState::Connected,
    SessionState::Reconnecting,
    SessionState::NewInviteRequired,
    SessionState::Ringing { incoming: true },
    SessionState::Ringing { incoming: false },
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
            mode: ALL_MODES
                .get(usize::from(self.mode.load(Ordering::Acquire)))
                .copied()
                .unwrap_or_default(),
            own_code_warning: match self.own_code_warning.load(Ordering::Acquire) {
                1 => Some(OwnCodeWarning::LanOnlyStunOff),
                2 => Some(OwnCodeWarning::StunFailed),
                3 => Some(OwnCodeWarning::V6OnlyStunOff),
                _ => None,
            },
            stun_port_changed: r(&self.stun_port_changed),
            standby: r(&self.standby),
            provisional_talk: r(&self.provisional_talk),
        }
    }

    /// Gönderilen hazır bekleme yoklaması sayısı (T016-B; [`Session::probes_sent`]).
    pub fn probes_sent(&self) -> u64 {
        self.probes_sent.load(Ordering::Acquire)
    }

    /// Uç noktanın gönderdiği ham (QUIC dışı) datagram sayısı (T016-A).
    pub fn raw_datagrams_sent(&self) -> u64 {
        self.raw_datagrams_sent.load(Ordering::Acquire)
    }

    /// Sürücünün yaptığı STUN sorgusu sayısı (T016-A; onay kapalıyken 0).
    pub fn stun_queries(&self) -> u64 {
        self.stun_queries.load(Ordering::Acquire)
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
        let mode = s.connection_mode();
        let code = ALL_MODES
            .iter()
            .position(|m| *m == mode)
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(0);
        self.mode.store(code, Ordering::Release);
        self.own_code_warning.store(
            match s.own_code_warning() {
                None => 0,
                Some(OwnCodeWarning::LanOnlyStunOff) => 1,
                Some(OwnCodeWarning::StunFailed) => 2,
                Some(OwnCodeWarning::V6OnlyStunOff) => 3,
            },
            Ordering::Release,
        );
        w(&self.stun_port_changed, s.stun_port_changed());
        w(&self.standby, s.standby_active());
        self.probes_sent.store(s.probes_sent(), Ordering::Release);
        let (ks, kr) = s.keep_leg_counts();
        self.keep_legs_sent.store(ks, Ordering::Release);
        self.keep_legs_received.store(kr, Ordering::Release);
        self.addr_mismatches
            .store(s.addr_mismatch_count(), Ordering::Release);
        w(&self.ptt_applied, m.applied.ptt_pressed);
        w(
            &self.provisional_talk,
            s.controller.provisional_gate() == Some(true),
        );
        let ad = s.adapter.as_ref().map(EncoderAdapter::controller);
        w(&self.adapt_enabled, ad.is_some());
        self.adapt_bitrate_bps
            .store(ad.map_or(0, |c| c.current().bitrate_bps), Ordering::Release);
        w(&self.adapt_fec, ad.is_some_and(|c| c.current().fec));
        self.adapt_changes
            .store(ad.map_or(0, |c| c.stats().changes), Ordering::Release);
        self.encoder_bitrate_bps.store(
            s.controller.pipeline().map_or(0, |p| {
                p.metrics().encoder_bitrate_bps.load(Ordering::Relaxed)
            }),
            Ordering::Release,
        );
        // T012 gözlem erişimcileri (yalnız okuma; oturum davranışı değişmez).
        self.sas.publish(s.sas_parts());
        self.stats.publish(s, Instant::now());
        self.pinned_key.publish(s.pinned_peer());
    }

    /// SAS isteminin anlık görüntüsü (T012, T006-D3).
    pub fn sas_view(&self) -> SasView {
        self.sas.view()
    }

    /// Görüşme istatistikleri (T012). `None`: etkin bağlantı yok ya da kilit o an meşgul
    /// (çağıran son değeri tutar; hiçbir zaman bekleme yok).
    pub fn call_stats(&self) -> Option<Option<CallStatsView>> {
        self.stats.view()
    }

    /// Sabitlenmiş eşin anahtarı (T012). Dış `None`: kilit o an meşgul.
    pub fn pinned_key(&self) -> Option<Option<PublicKey>> {
        self.pinned_key.view()
    }

    /// Encoder uyarlaması (T009, tanılama).
    pub fn adapt_view(&self) -> AdaptView {
        AdaptView {
            enabled: self.adapt_enabled.load(Ordering::Acquire),
            bitrate_bps: self.adapt_bitrate_bps.load(Ordering::Acquire),
            fec: self.adapt_fec.load(Ordering::Acquire),
            changes: self.adapt_changes.load(Ordering::Acquire),
            encoder_bitrate_bps: self.encoder_bitrate_bps.load(Ordering::Acquire),
        }
    }

    /// TX'in uyguladığı PTT kapısı (basılı) ([`Session::set_ptt_gate`]).
    pub fn ptt_applied(&self) -> bool {
        self.ptt_applied.load(Ordering::Acquire)
    }

    /// Bildirilen adres uyuşmazlığı sayısı ([`Session::addr_mismatch_count`]).
    pub fn addr_mismatch_count(&self) -> u64 {
        self.addr_mismatches.load(Ordering::Acquire)
    }

    /// Gönderilen ve alınan `KeepLeg` sayısı ([`Session::keep_leg_counts`]).
    pub fn keep_leg_counts(&self) -> (u64, u64) {
        (
            self.keep_legs_sent.load(Ordering::Acquire),
            self.keep_legs_received.load(Ordering::Acquire),
        )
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

// ---------------------------------------------------------------------------
// T012 gözlem erişimcileri (yalnız okuma; durum makinesi ve olay akışı değişmez)
// ---------------------------------------------------------------------------

/// [`Session::sas_parts`] sonucu (oturum thread'i içinde kalır).
#[derive(Clone, Copy)]
struct SasParts {
    words: SasWords,
    replaces_pinned: bool,
    peer_confirmed: bool,
    local: Option<bool>,
}

const SAS_WORD_BITS: u32 = 11;
const SAS_WORD_MASK: u64 = (1 << SAS_WORD_BITS) - 1;
const SAS_REPLACES_BIT: u64 = 1 << 44;
const SAS_PEER_BIT: u64 = 1 << 45;
const SAS_LOCAL_SHIFT: u32 = 46;
const SAS_VALID_BIT: u64 = 1 << 48;
const SAS_EPOCH_SHIFT: u32 = 49;
const SAS_EPOCH_MASK: u64 = (1 << 15) - 1;
/// Kelimeler + "yerini alır" bayrağı: bağlantıyı tanımlayan kısım.
const SAS_KEY_MASK: u64 = SAS_REPLACES_BIT | ((1 << 44) - 1);

/// SAS isteminin anlık görüntüsü (T012, REVIEW T006-D3). Her oturum turunda **etkin
/// bağlantının kendisinden** yeniden yayımlanır; olay kuyruğu dolsa da kaybolmaz. `epoch`
/// kelimeler (ya da "yerini alır" bayrağı) her değiştiğinde ve her yeni geçici bağlantıda
/// artar: UI onay düğmesini bu sayıya bağlar, eski kelime yeni bağlantıda onaylanamaz.
/// `Debug` kelime basmaz.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct SasView {
    /// Geçici bağlantı var ve kelimeler okunabiliyor.
    pub active: bool,
    /// Bağlantı nesli (15 bit, sarar). Etkin değilken son değer kalır.
    pub epoch: u16,
    words: [u16; SasWords::COUNT],
    /// Onaylanırsa **başka** bir sabitlenmiş eşin yerini alacak.
    pub replaces_pinned: bool,
    /// Eş kelimeleri onayladı.
    pub peer_confirmed: bool,
    /// Yerel karar (`None`: bekleniyor).
    pub local: Option<bool>,
}

impl core::fmt::Debug for SasView {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SasView")
            .field("active", &self.active)
            .field("epoch", &self.epoch)
            .field("words", &"[REDACTED]")
            .field("replaces_pinned", &self.replaces_pinned)
            .field("peer_confirmed", &self.peer_confirmed)
            .field("local", &self.local)
            .finish()
    }
}

impl SasView {
    /// Gösterilecek kelimeler (etkin değilse `None`). Dönen metin loglanmamalıdır.
    pub fn words_text(&self) -> Option<[String; SasWords::COUNT]> {
        if !self.active {
            return None;
        }
        Some(core::array::from_fn(|k| {
            self.words
                .get(k)
                .and_then(|i| sas_word(*i))
                .unwrap_or_else(|| String::from("?"))
        }))
    }

    /// Yalnız testler (ör. `sv-app` görünüm-modeli testleri): elle görüntü. Ürün (release)
    /// derlemesinde yoktur (`set_invite_extra_candidates_unchecked` ile aynı kural).
    #[cfg(any(debug_assertions, feature = "test-util"))]
    #[doc(hidden)]
    pub fn for_tests(
        active: bool,
        epoch: u16,
        words: [u16; SasWords::COUNT],
        local: Option<bool>,
    ) -> Self {
        Self {
            active,
            epoch,
            words: if active { words } else { [0; SasWords::COUNT] },
            replaces_pinned: false,
            peer_confirmed: false,
            local,
        }
    }

    fn unpack(v: u64) -> Self {
        let local = match (v >> SAS_LOCAL_SHIFT) & 3 {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        };
        Self {
            active: v & SAS_VALID_BIT != 0,
            epoch: u16::try_from((v >> SAS_EPOCH_SHIFT) & SAS_EPOCH_MASK).unwrap_or(0),
            words: core::array::from_fn(|k| {
                let shift = SAS_WORD_BITS * u32::try_from(k).unwrap_or(0);
                u16::try_from((v >> shift) & SAS_WORD_MASK).unwrap_or(0)
            }),
            replaces_pinned: v & SAS_REPLACES_BIT != 0,
            peer_confirmed: v & SAS_PEER_BIT != 0,
            local,
        }
    }
}

/// Yeni paketlenmiş değer: `prev`'in nesli, bağlantıyı tanımlayan kısım değiştiyse ya da
/// önceden etkin değilse artar.
fn pack_sas(parts: Option<SasParts>, prev: u64) -> u64 {
    let prev_epoch = (prev >> SAS_EPOCH_SHIFT) & SAS_EPOCH_MASK;
    let Some(p) = parts else {
        return prev_epoch << SAS_EPOCH_SHIFT;
    };
    let mut key = 0u64;
    for (k, w) in p.words.expose().iter().enumerate() {
        let shift = SAS_WORD_BITS * u32::try_from(k).unwrap_or(0);
        key |= (u64::from(*w) & SAS_WORD_MASK) << shift;
    }
    if p.replaces_pinned {
        key |= SAS_REPLACES_BIT;
    }
    let same = prev & SAS_VALID_BIT != 0 && prev & SAS_KEY_MASK == key;
    let epoch = if same {
        prev_epoch
    } else {
        (prev_epoch + 1) & SAS_EPOCH_MASK
    };
    let local = match p.local {
        None => 0u64,
        Some(true) => 1,
        Some(false) => 2,
    };
    let mut v = key | SAS_VALID_BIT | (local << SAS_LOCAL_SHIFT) | (epoch << SAS_EPOCH_SHIFT);
    if p.peer_confirmed {
        v |= SAS_PEER_BIT;
    }
    v
}

/// Tek atomikte SAS görüntüsü (kilitsiz, yırtılmaz). `Debug` içerik basmaz.
#[derive(Default)]
struct SasCell(AtomicU64);

impl core::fmt::Debug for SasCell {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SasCell([REDACTED])")
    }
}

impl SasCell {
    fn publish(&self, parts: Option<SasParts>) {
        // Tek yazıcı (oturum thread'i): yükle–hesapla–yaz yarışsızdır.
        let prev = self.0.load(Ordering::Acquire);
        self.0.store(pack_sas(parts, prev), Ordering::Release);
    }

    fn view(&self) -> SasView {
        SasView::unpack(self.0.load(Ordering::Acquire))
    }
}

/// İstatistiklerin yenilenme aralığı (bitrate penceresi).
pub const STATS_INTERVAL: Duration = Duration::from_millis(500);

/// Görüşme istatistikleri (T012). **Yalnız motorun gerçekten ölçtüğü değerler**; ölçülemeyen
/// alan `None`'dır (UI "—" gösterir). Sayaçlar bu görüşmenin pipeline'ına aittir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CallStatsView {
    /// QUIC'in düzleştirilmiş gidiş-dönüş süresi (µs). Yalnız ağ yolu; ağızdan-kulağa
    /// gecikme **değildir**.
    pub rtt_us: Option<u32>,
    /// Gelen paketlerin varış titreşimi (µs; RX ölçümü). Frame gelmeden `None`.
    pub jitter_us: Option<u32>,
    /// Jitter buffer derinliği (ms).
    pub jitter_depth_ms: Option<u32>,
    /// Jitter buffer hedefi (ms).
    pub jitter_target_ms: Option<u32>,
    /// Oynatılan frame (gerçek + gizlenmiş).
    pub rx_frames: u64,
    /// Kayıp sayılan frame (PLC + FEC; `Controller::call_metrics` tanımı).
    pub rx_lost: u64,
    /// PLC ile gizlenen frame.
    pub rx_concealed: u64,
    /// Geç gelip atılan paket.
    pub rx_late: u64,
    /// TX frame deadline aşımı.
    pub tx_deadline_misses: u64,
    /// RX frame deadline aşımı.
    pub rx_deadline_misses: u64,
    /// Pipeline yeniden başlatma (bu görüşme).
    pub pipeline_restarts: u32,
    /// TX'in uyguladığı encoder bitrate'i (bps).
    pub encoder_bitrate_bps: Option<u32>,
    /// Ağa giden UDP yükü (bps; QUIC dahil, IP/UDP başlıkları hariç), son aralık.
    pub wire_tx_bps: Option<u32>,
    /// Ağdan gelen UDP yükü (bps), son aralık.
    pub wire_rx_bps: Option<u32>,
    /// Karşı tarafın son alıcı raporu: (beklenen, alınan) paket (giden yönün kaybı).
    pub peer_report: Option<(u16, u16)>,
    /// Dolu gönderim kuyruğunda atılan datagram.
    pub tx_dropped_queue_full: u64,
    /// Pipeline sayaçları ölçüldü (T012 ORTA-1): `false` iken pipeline'dan gelen bütün alanlar
    /// (`rx_*`, `tx_deadline_misses`, `rx_deadline_misses`, `pipeline_restarts`,
    /// `tx_dropped_queue_full`, jitter, encoder, karşı rapor) **ölçülmemiştir** — sıfırları
    /// gerçek değer değildir, UI "—" gösterir. Yalnız pipeline anlık görüntüsü varken `true`.
    pub pipeline_measured: bool,
}

#[derive(Debug, Default)]
struct StatsSlot {
    view: Option<CallStatsView>,
    last: Option<Instant>,
    /// Önceki örnek: (bağlantı kimliği, zaman, giden UDP bayt, gelen UDP bayt).
    prev: Option<WireSample>,
}

/// Tel bitrate'i için bir örnek: (bağlantı kimliği [`Session::link_seq`], zaman, giden UDP
/// bayt, gelen UDP bayt).
type WireSample = (u64, Instant, u64, u64);

/// Son aralığın tel bitrate'i. Önceki örnek **aynı bağlantıya** ait değilse (ilk örnek ya da
/// bağlantı değişti — yeni sayaçlar eskilerden büyük olsa bile) ya da sayaç geri gittiyse
/// ölçüm yok (`None`; T012 ORTA-2).
fn wire_rates(prev: Option<WireSample>, cur: WireSample) -> (Option<u32>, Option<u32>) {
    let (link, now, tx_b, rx_b) = cur;
    match prev {
        Some((l0, t0, tx0, rx0)) if l0 == link && tx_b >= tx0 && rx_b >= rx0 => {
            let dt = now.duration_since(t0);
            (bps(tx_b - tx0, dt), bps(rx_b - rx0, dt))
        }
        _ => (None, None),
    }
}

#[derive(Debug, Default)]
struct StatsCell(std::sync::Mutex<StatsSlot>);

fn bps(bytes: u64, dt: Duration) -> Option<u32> {
    let us = u64::try_from(dt.as_micros()).ok().filter(|u| *u > 0)?;
    let v = u128::from(bytes) * 8 * 1_000_000 / u128::from(us);
    Some(u32::try_from(v).unwrap_or(u32::MAX))
}

impl StatsCell {
    /// Oturum thread'i; kilit meşgulse bu tur atlanır (bekleme yok).
    fn publish<L: PeerLink>(&self, s: &Session<L>, now: Instant) {
        let Ok(mut slot) = self.0.try_lock() else {
            return;
        };
        if slot
            .last
            .is_some_and(|t| now.duration_since(t) < STATS_INTERVAL)
        {
            return;
        }
        slot.last = Some(now);
        let Some(a) = s.active.as_ref() else {
            slot.view = None;
            slot.prev = None;
            return;
        };
        let path = a.link.path_stats();
        let cur = (s.link_seq, now, path.udp_tx_bytes, path.udp_rx_bytes);
        let (wire_tx_bps, wire_rx_bps) = wire_rates(slot.prev, cur);
        slot.prev = Some(cur);
        let snap = s
            .controller
            .pipeline()
            .map(crate::pipeline::Pipeline::snapshot);
        let mut v = CallStatsView {
            rtt_us: Some(path.rtt_us),
            wire_tx_bps,
            wire_rx_bps,
            ..CallStatsView::default()
        };
        if let Some(p) = snap {
            let got_frames = p.rx_frames > 0;
            v.jitter_us = got_frames.then_some(p.jitter_us);
            v.jitter_depth_ms = got_frames.then_some(p.jitter_depth_ms);
            v.jitter_target_ms = Some(p.jitter_target_ms);
            v.rx_frames = p.rx_frames;
            v.rx_lost = p.rx_concealed.saturating_add(p.rx_fec_recovered);
            v.rx_concealed = p.rx_concealed;
            v.rx_late = p.rx_late;
            v.tx_deadline_misses = p.tx_hist.deadline_misses;
            v.rx_deadline_misses = p.rx_hist.deadline_misses;
            v.pipeline_restarts = p.tx_restarts.saturating_add(p.rx_restarts);
            v.encoder_bitrate_bps = (p.encoder_bitrate_bps > 0).then_some(p.encoder_bitrate_bps);
            v.peer_report = p.peer_report.map(|r| (r.expected, r.received));
            v.tx_dropped_queue_full = p.tx_dropped_queue_full;
            v.pipeline_measured = true;
        }
        slot.view = Some(v);
    }

    /// UI thread'i: dış `None` = kilit o an meşgul (bekleme yok).
    fn view(&self) -> Option<Option<CallStatsView>> {
        self.0.try_lock().ok().map(|g| g.view)
    }
}

/// Sabitlenmiş eşin anahtarı (her turda 32 B kopya). `PublicKey`'in `Debug`'ı redaktedir.
#[derive(Debug, Default)]
struct KeyCell(std::sync::Mutex<Option<PublicKey>>);

impl KeyCell {
    /// Oturum thread'i; kilit meşgulse bu tur atlanır (bekleme yok).
    fn publish(&self, k: Option<PublicKey>) {
        if let Ok(mut g) = self.0.try_lock() {
            *g = k;
        }
    }

    fn view(&self) -> Option<Option<PublicKey>> {
        self.0.try_lock().ok().map(|g| *g)
    }
}

/// Ses arka ucu kurucusu (motor thread'inde çağrılır; arka uç `Send` olmak zorunda değil).
pub type BackendFactory = Box<dyn FnOnce() -> Option<Box<dyn DeviceBackend>> + Send>;

/// UI'nın yeni olay geldiğinde uyandırılması (ör. `egui::Context::request_repaint`).
pub type Notifier = Arc<dyn Fn() + Send + Sync>;

/// DSP zinciri kurucuları (T008) ve uyarlama parçaları (T009; [`Session::set_chain_factories`]).
#[derive(Default)]
pub struct ChainFactories {
    /// Giden zincir kurucusu.
    pub tx: Option<TxChainFactory>,
    /// Gelen zincir kurucusu.
    pub rx: Option<RxChainFactory>,
    /// Jitter politikası kurucusu (T009; [`crate::adapt::AdaptSettings::jitter_policy_factory`]).
    /// `None`: denetleyicinin varsayılanı (T003 sabit politika).
    pub jitter: Option<JitterPolicyFactory>,
    /// Encoder uyarlayıcısı (T009; [`crate::adapt::AdaptSettings::encoder_adapter`]). `None`:
    /// encoder başlangıç parametrelerinde kalır.
    pub adapt: Option<EncoderAdapter>,
}

impl core::fmt::Debug for ChainFactories {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChainFactories")
            .field("tx", &self.tx.is_some())
            .field("rx", &self.rx.is_some())
            .field("jitter", &self.jitter.is_some())
            .field("adapt", &self.adapt.is_some())
            .finish()
    }
}

/// [`ChainFactories`] üreticisi: oturum thread'inde bir kez çağrılır. `Arc` olduğu için
/// başlatma yeniden denenirken (ör. port doluysa) aynı üretici yeniden verilebilir.
pub type ChainFactoryMaker = Arc<dyn Fn() -> ChainFactories + Send + Sync>;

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
    /// "Dış adresimi otomatik bul" (STUN) onayı (T016-A: uygulama kalıcı saklar; sürücü
    /// yalnız uygular). Kapatmak bekleyen sorguyu iptal eder ve bulunan adresi unutur.
    Stun(StunConfig),
    /// PTT kapısı (T011).
    PttGate(bool),
    /// PTT yapılandırması (T011).
    PttConfig(PttConfig),
    /// T016-B "Hazır bekle" ayarı (uygulama kalıcı saklar; oturum kapalı başlar).
    Standby(bool),
    /// Ağ kuyruğunda yeni girdi var (yalnız uyandırma; dolu kuyrukta atlanabilir).
    Wake,
}

/// Ağ sürücüsünden gelen girdi.
enum Net {
    Invite(Result<SecretString, NetError>, CodeNote, Option<StunHit>),
    Response(Result<SecretString, NetError>, CodeNote, Option<StunHit>),
    /// T016-C: adres kodu (`None`: aday yok).
    AddressCode(Option<SecretString>, CodeNote, Option<StunHit>),
    /// `RefreshExternal` sonucu (yalnız bulunduysa).
    Stun(StunHit),
    Accepted(QuicTransport),
    Dialed(u64, Result<QuicTransport, NetError>),
    /// Kademeli aramada bu adres başka anahtarla yanıt verdi (ORTA-2/D1).
    AddrMismatch(u64, PeerAddr),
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
    /// T012: yerel kimliğin açık anahtarı (parmak izi gösterimi; oturum boyunca sabit —
    /// kimlik yenileme yeniden başlatınca geçerli olur). Loglanmaz.
    local_key: PublicKey,
    /// T024: IPv6 soketinin durumu (oturum boyunca sabit; adres taşımaz).
    ipv6_state: Ipv6State,
    /// T012 (T006-D3): dolu olay kuyruğu yüzünden atılan son kullanıcı iletisi (hata, bitiş,
    /// bilgi). UI bir kez gösterir.
    dropped_notice: Arc<std::sync::Mutex<Option<DroppedNotice>>>,
    /// T012 (ORTA-3): dolu olay kuyruğu yüzünden atılan son davet/yanıt kodu.
    dropped_code: Arc<std::sync::Mutex<Option<DroppedCode>>>,
}

/// Dolu olay kuyruğunda atılan davet ya da yanıt kodu (T012 ORTA-3). Kod [`SecretString`]
/// olarak kalır: `Debug` içerik basmaz, düşünce sıfırlanır (normal yoldaki gibi). Yuvada en çok
/// bir kod durur; yenisi gelince ya da aynı türden kod kuyruktan normal yolla geçince eskisi
/// düşer.
pub enum DroppedCode {
    /// `SessionEvent::InviteReady`'nin kodu.
    Invite(SecretString),
    /// `SessionEvent::ResponseReady`'nin kodu.
    Response(SecretString),
    /// T016-C: `SessionEvent::AddressCodeReady`'nin kodu.
    Address(SecretString),
}

impl core::fmt::Debug for DroppedCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Invite(_) => "DroppedCode::Invite([REDACTED])",
            Self::Response(_) => "DroppedCode::Response([REDACTED])",
            Self::Address(_) => "DroppedCode::Address([REDACTED])",
        })
    }
}

/// Dolu olay kuyruğunda atılan kullanıcı iletisi (T012; sade Türkçe sabit metin).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DroppedNotice {
    /// Metin (adres/anahtar/davet içermez).
    pub text: &'static str,
    /// Hata mı (`SessionEvent::Error`).
    pub is_error: bool,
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
        // Tüm yerel arayüzler (varsayılan rota önce; çok kartlı/VPN/overlay; T006-D6).
        CandidateSource::Auto => sv_net::discovery::candidates::local_interface_ips(false)
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect(),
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

/// IPv6 soketi açıkken [`invite_candidates`] (T024): aynı IPv4 listesi, artı IPv6 adresleri.
///
/// Sıra: IPv4 dış adresleri (elle girilenler, STUN, genel/paylaşılan yerel) → IPv6 (elle
/// girilenler, sonra en çok **bir** yerel genel adres) → ev içi IPv4. Eski sürüm eşler IPv6'yı
/// arayamaz; IPv4 dış adresini yine önce görür. IPv6'nın yeri ayrılmıştır: [`MAX_CANDIDATES`]
/// aşılırsa en sondaki ev içi IPv4 adayı, ev içi yoksa en sondaki IPv4 dış adresi düşer. Port 0 → ailesinin soketinin portu. Adresler
/// loglanmaz.
pub fn invite_candidates_with_v6(
    src: &CandidateSource,
    extra: &[PeerAddr],
    port: u16,
    v6_port: u16,
) -> Result<CandidateList, NetError> {
    let local: Vec<SocketAddr> = match src {
        CandidateSource::Fixed(v) => v.clone(),
        CandidateSource::Auto => sv_net::discovery::candidates::local_interface_ips(true)
            .into_iter()
            .map(|ip| SocketAddr::new(ip, 0))
            .collect(),
    };
    // (adres, düşürülemez/önde mi)
    let mut v4: Vec<(SocketAddr, bool)> = Vec::with_capacity(MAX_CANDIDATES);
    let mut v6: Vec<SocketAddr> = Vec::with_capacity(MAX_EXTRA_CANDIDATES + 1);
    let mut have_local_v6 = false;
    let all = extra
        .iter()
        .take(MAX_EXTRA_CANDIDATES)
        .map(|a| (a.expose(), true))
        .chain(local.into_iter().map(|a| (a, false)));
    for (a, manual) in all {
        let Some(mut a) = sv_net::discovery::candidates::canonical(a) else {
            continue;
        };
        if a.port() == 0 {
            a.set_port(if a.is_ipv6() { v6_port } else { port });
        }
        if a.ip().is_unspecified() || a.ip().is_multicast() || a.port() == 0 {
            continue;
        }
        if a.is_ipv6() {
            if !manual && core::mem::replace(&mut have_local_v6, true) {
                continue;
            }
            if !v6.contains(&a) {
                v6.push(a);
            }
        } else if v4.len() < MAX_CANDIDATES && !v4.iter().any(|(b, _)| *b == a) {
            v4.push((a, manual || is_external(&PeerAddr::new(a))));
        }
    }
    while v4.len() + v6.len() > MAX_CANDIDATES {
        match v4.iter().rposition(|(_, keep)| !keep) {
            Some(i) => {
                v4.remove(i);
            }
            None if v4.pop().is_none() => break,
            None => {}
        }
    }
    let at = v4.iter().rposition(|(_, keep)| *keep).map_or(0, |i| i + 1);
    let (front, back) = v4.split_at(at);
    let mut list = CandidateList::new();
    for a in front
        .iter()
        .map(|(a, _)| *a)
        .chain(v6)
        .chain(back.iter().map(|(a, _)| *a))
    {
        if let Ok(c) = Candidate::new(a) {
            let _ = list.push(c);
        }
    }
    if list.as_slice().is_empty() {
        return Err(NetError::Io(std::io::ErrorKind::AddrNotAvailable));
    }
    Ok(list)
}

/// Uç noktanın adayları: IPv6 soketi yoksa (kapalı ya da açılamadı) [`invite_candidates`]'ın
/// aynısı; elle girilmiş IPv6 adresi o zaman düşer (dinleyen soket yok, kod yanlış adres
/// taşımasın).
fn endpoint_candidates(
    ep: &SvEndpoint,
    src: &CandidateSource,
    extra: &[PeerAddr],
) -> Result<CandidateList, NetError> {
    let port = ep.local_addr().map(|a| a.port()).unwrap_or(0);
    match ep.ipv6_port() {
        Some(v6_port) => invite_candidates_with_v6(src, extra, port, v6_port),
        None => {
            let v4: Vec<PeerAddr> = extra.iter().filter(|a| !is_v6(a)).copied().collect();
            invite_candidates(src, &v4, port)
        }
    }
}

/// Davetle katılmada ve sabitlenmiş aramada bir arama turunun toplam süre sınırı. Adaylar
/// kademeli paralel denendiği için ([`DIAL_STAGGER`]) tur normalde çok daha kısa sürer
/// (ulaşılamayan aday ~5 s sv-net bağlantı süresi + başlatma kademesi).
pub const INVITE_DIAL_BUDGET: Duration = Duration::from_secs(20);

/// Kademeli paralel aramada iki adayın başlatılması arasındaki süre (ORTA-2/D4). Bir aday
/// hatayla biterse sıradaki beklemeden başlar.
pub const DIAL_STAGGER: Duration = Duration::from_millis(300);

/// Bu süreçte atlanan (başka anahtarla yanıt veren) adreslerin üst sınırı.
const MAX_BAD_ADDRS: usize = 16;

/// Davet adayını arar; host meşgulse (`AuthRejected(Busy)`) sınırlı bekleyip yineler (T004-D11).
async fn dial_invite_one(
    ep: Arc<SvEndpoint>,
    invite: Arc<InviteCode>,
    addr: PeerAddr,
) -> Result<QuicTransport, NetError> {
    let mut attempt = 0u32;
    loop {
        match ep.dial_invite(addr.expose(), &invite).await {
            Err(e @ NetError::AuthRejected(AuthResultCode::Busy)) => {
                // 300 ms … 3 s.
                let Some(d) = busy_retry_delay(attempt) else {
                    return Err(e);
                };
                tokio::time::sleep(d).await;
                attempt = attempt.saturating_add(1);
            }
            r => return r,
        }
    }
}

/// Kademeli paralel arama (ORTA-2/D4): `addrs[i]`, bir öncekinden [`DIAL_STAGGER`] sonra (ya
/// da öncekilerden biri hatayla bitince hemen) başlar; toplam süre `budget`.
///
/// - **Başarı:** her başarılı bacak `Net::Dialed(generation, Ok)` ile bildirilir; yeni aday
///   başlatılmaz. İki uç `KeepLeg` destekliyorsa (bacak tekilleştirmesi) uçuştaki aramalar
///   tamamlanır ve bacakları tekilleştirmeye verilir — yarıda kesilen bir bacak karşı tarafın
///   seçtiği bacak olabilir. Desteklemiyorsa (v1.0 eşi) uçuştaki aramalar iptal edilir.
/// - **Yanlış anahtar:** adres `Net::AddrMismatch` ile bildirilir, diğerleri sürer.
/// - **`fatal` hata** (karşı tarafın kararı): yeni aday başlatılmaz, uçuştakiler beklenir.
/// - Hiç başarı yoksa tek hata gelir: ölümcül > diğer > (yalnız hepsi yanlış anahtarsa)
///   `PeerKeyMismatch`.
#[allow(clippy::too_many_arguments)]
async fn dial_staggered<F, Fut>(
    addrs: Vec<PeerAddr>,
    budget: Duration,
    dial: F,
    fatal: fn(&NetError) -> bool,
    generation: u64,
    tx: tokio::sync::mpsc::Sender<Net>,
    wake: mpsc::SyncSender<Ctl>,
) where
    F: Fn(PeerAddr) -> Fut,
    Fut: core::future::Future<Output = Result<QuicTransport, NetError>> + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + budget;
    let mut set: tokio::task::JoinSet<(PeerAddr, Result<QuicTransport, NetError>)> =
        tokio::task::JoinSet::new();
    let mut pending = addrs.into_iter();
    let mut next = pending.next();
    let mut next_at = tokio::time::Instant::now();
    let mut any = false;
    let mut stop = false;
    let (mut fatal_err, mut other_err, mut mismatch) = (None, None, false);
    loop {
        let launch = !stop && !any && next.is_some();
        if !launch && set.is_empty() {
            break;
        }
        tokio::select! {
            () = tokio::time::sleep_until(next_at), if launch => {
                if let Some(a) = next.take() {
                    let fut = dial(a);
                    set.spawn(async move { (a, fut.await) });
                }
                next = pending.next();
                next_at = tokio::time::Instant::now() + DIAL_STAGGER;
            }
            Some(r) = set.join_next(), if !set.is_empty() => match r {
                Ok((_, Ok(t))) => {
                    let keeps_legs = t.keeps_legs();
                    any = true;
                    if !send_net(&tx, &wake, Net::Dialed(generation, Ok(t))).await {
                        return;
                    }
                    if !keeps_legs {
                        set.abort_all();
                    }
                }
                Ok((a, Err(NetError::PeerKeyMismatch))) => {
                    mismatch = true;
                    next_at = tokio::time::Instant::now();
                    if !send_net(&tx, &wake, Net::AddrMismatch(generation, a)).await {
                        return;
                    }
                }
                Ok((_, Err(e))) if fatal(&e) => {
                    stop = true;
                    fatal_err = Some(e);
                }
                Ok((_, Err(e))) => {
                    other_err = Some(e);
                    next_at = tokio::time::Instant::now();
                }
                Err(_) => {}
            },
            () = tokio::time::sleep_until(deadline) => {
                other_err.get_or_insert(NetError::Timeout);
                break;
            }
        }
    }
    // Bütçe dolduysa uçuştaki aramalar düşer (yarıda kalan bağlantı `Busy` ile kapanır).
    drop(set);
    if !any {
        let e = fatal_err
            .or(other_err)
            .or(mismatch.then_some(NetError::PeerKeyMismatch))
            .unwrap_or(NetError::ConnectFailed);
        send_net(&tx, &wake, Net::Dialed(generation, Err(e))).await;
    }
}

/// STUN'un bulduğu dış adres (T016-A). `Debug` yok: adres loglanmaz.
struct StunHit {
    /// Sorgu başlarken onay çağı; çağ değiştiyse (onay geri alındı) sonuç atılır.
    epoch: u64,
    /// T016-D7: sorgu başlarken ağ kuşağı; arada ağ değiştiyse (eski ağın dış adresi) sonuç
    /// atılır. Onay çağından ayrıdır: ağ değişimi süren davet/yanıt üretimini iptal etmez.
    net_gen: u64,
    addr: SocketAddr,
    /// Eşlenen dış port yerel porttan farklı (yalnız tanılama).
    port_changed: bool,
}

/// Görev başlatılırken (`exec`) yakalanan onay çağı ve onun izleyicisi (T016-A ORTA-1).
struct StunEpoch {
    /// Görevin başlatıldığı andaki çağ (ilk yoklamadaki değil).
    at_spawn: u64,
    rx: tokio::sync::watch::Receiver<u64>,
    /// T016-D7: görevin başlatıldığı andaki ağ kuşağı.
    net_gen: u64,
}

/// Duvar saati (Unix s): sistem saati; hata ayıklama derlemesinde testin verdiği kaynak.
fn wall_clock(cfg: &SessionConfig) -> u64 {
    if cfg!(debug_assertions) {
        (cfg.wall_clock)()
    } else {
        unix_now()
    }
}

/// Tek STUN sorgusu (T016-A). Onay kapalıysa hiçbir şey yapılmaz (DNS/paket yok). Çağ görev
/// başlatılırken yakalanır: görev ilk kez çalışmadan önce onay geri alındıysa (çağ değişti)
/// DNS/paket olmadan `Cancelled` döner; sorgu sürerken değişirse sorgu bırakılır ve sonuç
/// kullanılmaz.
async fn query_stun(
    ep: &SvEndpoint,
    stun: &StunConfig,
    epoch: StunEpoch,
) -> (StunOutcome, Option<StunHit>) {
    if !stun.is_enabled() {
        return (StunOutcome::Off, None);
    }
    let StunEpoch {
        at_spawn: epoch,
        mut rx,
        net_gen,
    } = epoch;
    if *rx.borrow_and_update() != epoch {
        return (StunOutcome::Cancelled, None);
    }
    let r = tokio::select! {
        biased;
        _ = rx.wait_for(|e| *e != epoch) => None,
        r = ep.discover_external(stun) => Some(r),
    };
    match r {
        None => (StunOutcome::Cancelled, None),
        Some(Err(_)) => (StunOutcome::Failed, None),
        Some(Ok(addr)) => {
            let port = ep.local_addr().map(|a| a.port()).unwrap_or(0);
            let hit = StunHit {
                epoch,
                net_gen,
                addr,
                port_changed: addr.port() != port,
            };
            (StunOutcome::Found, Some(hit))
        }
    }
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
    /// STUN onayı: başlangıçta kapalı; uygulama kalıcı onayı açılışta bildirir (T016-A).
    /// Açılışta sorgu yapılmaz.
    stun: StunConfig,
    /// T016-A: son STUN sorgusunun bulduğu dış adres (yalnız bellekte; görüşme içi aday
    /// güncellemesine girer). Onay kapanınca silinir.
    stun_addr: Option<SocketAddr>,
    /// T016-A: onay çağı; her `Ctl::Stun`'da artar, süren sorguları iptal eder.
    stun_epoch: tokio::sync::watch::Sender<u64>,
    /// T016-A: başlatılan STUN sorgusu sayısı (tanılama/test; onay kapalıyken 0).
    stun_queries: u64,
    /// T016-D7: ağ kuşağı; her ağ değişimi/uyku dönüşünde artar. Önceki kuşakta başlayan
    /// STUN sorgusunun sonucu atılır.
    net_gen: u64,
    /// Arama görevleri (`CancelDials` yalnız bunları iptal eder).
    dials: Vec<tokio::task::JoinHandle<()>>,
    /// Davet/yanıt kodu üretimi (STUN sorgusu dahil): aramalar iptal edilince sürer
    /// (DÜŞÜK-7); sonucu oturum durumuna göre yok sayılabilir.
    aux: Vec<tokio::task::JoinHandle<()>>,
}

/// Davet/yanıt adayları: elle girilenler, (STUN açıksa) dış adres, yerel arayüzler.
/// STUN kapalıyken hiçbir DNS/ağ isteği yapılmaz.
async fn gather_candidates(
    ep: &SvEndpoint,
    src: &CandidateSource,
    extra: &[PeerAddr],
    stun: &StunConfig,
    epoch: StunEpoch,
) -> (Result<CandidateList, NetError>, CodeNote, Option<StunHit>) {
    let mut all: Vec<PeerAddr> = extra.iter().take(MAX_EXTRA_CANDIDATES).copied().collect();
    let (outcome, hit) = query_stun(ep, stun, epoch).await;
    if let Some(h) = &hit {
        let a = PeerAddr::new(h.addr);
        if !all.contains(&a) && all.len() < MAX_EXTRA_CANDIDATES {
            all.push(a);
        }
    }
    let list = endpoint_candidates(ep, src, &all);
    let note = code_note(&list, outcome);
    (list, note, hit)
}

/// Kodun adres notu (adres taşımaz).
fn code_note(list: &Result<CandidateList, NetError>, stun: StunOutcome) -> CodeNote {
    let addrs = || {
        list.iter()
            .flat_map(|l| l.as_slice().iter().map(Candidate::socket_addr))
    };
    let stun = match stun {
        StunOutcome::Off | StunOutcome::Cancelled if v6_only_external(addrs()) => {
            StunOutcome::UnusedV6Only
        }
        other => other,
    };
    CodeNote {
        lan_only: lan_only(addrs()),
        stun,
    }
}

/// Host: yanıt kodundaki adresleri delme penceresi boyunca paralel arar (0,5 s → 8 s geri
/// çekilmeli turlar). Her başarılı bacak ayrı bildirilir (tekilleştirme oturumda); hiç başarı
/// yoksa son hata bildirilir.
async fn punch_joiner(
    ep: Arc<SvEndpoint>,
    joiner: PublicKey,
    addrs: Vec<PeerAddr>,
    window: Duration,
    generation: u64,
    tx: tokio::sync::mpsc::Sender<Net>,
    wake: mpsc::SyncSender<Ctl>,
) {
    let deadline = tokio::time::Instant::now() + window;
    let mut backoff = Duration::ZERO;
    let mut last = NetError::Timeout;
    let mut any = false;
    loop {
        let mut set = tokio::task::JoinSet::new();
        for a in &addrs {
            let (ep, a) = (ep.clone(), a.expose());
            set.spawn(async move { ep.dial_joiner(a, joiner).await });
        }
        while let Some(r) = set.join_next().await {
            match r {
                Ok(Ok(t)) => {
                    any = true;
                    if !send_net(&tx, &wake, Net::Dialed(generation, Ok(t))).await {
                        return;
                    }
                }
                Ok(Err(e)) => last = e,
                Err(_) => {}
            }
        }
        // Host'un kendi kararı (yanıt geçersiz, davet kapandı): yinelemenin anlamı yok.
        let fatal = matches!(
            last,
            NetError::InvalidResponse | NetError::InviteExpired | NetError::AuthRejected(_)
        );
        backoff = next_backoff(backoff);
        if any || fatal || tokio::time::Instant::now() + backoff >= deadline {
            break;
        }
        tokio::time::sleep(backoff).await;
    }
    if !any {
        send_net(&tx, &wake, Net::Dialed(generation, Err(last))).await;
    }
}

impl Driver {
    /// Yerel adaylar (elle girilenler + son STUN'un bulduğu dış adres + yerel arayüzler; STUN
    /// sorgusu **yapılmaz**). Adresler loglanmaz.
    fn local_candidates(&self) -> Vec<SocketAddr> {
        let mut extra: Vec<PeerAddr> = self
            .extra
            .iter()
            .take(MAX_EXTRA_CANDIDATES)
            .copied()
            .collect();
        if let Some(a) = self.stun_addr.map(PeerAddr::new)
            && !extra.contains(&a)
            && extra.len() < MAX_EXTRA_CANDIDATES
        {
            extra.push(a);
        }
        endpoint_candidates(&self.ep, &self.candidates, &extra)
            .map(|l| l.as_slice().iter().map(Candidate::socket_addr).collect())
            .unwrap_or_default()
    }

    /// Ağ değişimi / uyku dönüşü (T016-A): eski ağın dış adresi unutulur ve artık bildirilmez
    /// (yeniden sorgu yok; yalnız sonraki oda/katılma/eşleşmiş aramada, onay varsa). Yeni yerel
    /// aday listesini döndürür.
    fn network_changed(&mut self) -> Vec<SocketAddr> {
        self.stun_addr = None;
        // T016-D7: yolda olan sorgunun (eski ağın) sonucu artık kabul edilmez.
        self.net_gen = self.net_gen.wrapping_add(1);
        self.local_candidates()
    }

    /// Geçerli onay çağı.
    fn stun_epoch_now(&self) -> u64 {
        *self.stun_epoch.borrow()
    }

    /// Görev başlatılırken onay çağı (ORTA-1): görev ilk kez çalışmadan önce onay geri
    /// alınırsa görev bunu görür (ilk yoklamada okunan çağ geri almayı kaçırırdı).
    fn stun_epoch_at_spawn(&self) -> StunEpoch {
        let rx = self.stun_epoch.subscribe();
        let at_spawn = *rx.borrow();
        StunEpoch {
            at_spawn,
            rx,
            net_gen: self.net_gen,
        }
    }

    /// STUN onayını uygular (T016-A). Her değişiklik çağı artırır (süren sorgu iptal); kapatma
    /// bulunan adresi de unutur. `true`: onay kapandı (çağıran aday listesini yeniler).
    fn set_stun(&mut self, cfg: StunConfig) -> bool {
        if cfg == self.stun {
            return false;
        }
        self.stun = cfg;
        self.stun_epoch.send_modify(|e| *e = e.wrapping_add(1));
        if self.stun.is_enabled() {
            return false;
        }
        self.stun_addr = None;
        true
    }

    /// STUN sonucunu alır: onay hâlâ açık ve çağ değişmediyse adres önbelleğe girer ve
    /// `Some(port_changed)` döner (çağıran aday listesini yeniler); aksi halde atılır.
    fn take_stun_hit(&mut self, hit: Option<StunHit>) -> Option<bool> {
        let hit = hit?;
        if hit.epoch != self.stun_epoch_now()
            || hit.net_gen != self.net_gen
            || !self.stun.is_enabled()
        {
            return None;
        }
        self.stun_addr = Some(hit.addr);
        Some(hit.port_changed)
    }

    /// STUN sorgusu sayacı (yalnız onay açıkken artar).
    fn count_stun_query(&mut self) {
        if self.stun.is_enabled() {
            self.stun_queries = self.stun_queries.saturating_add(1);
        }
    }

    fn exec(&mut self, a: NetAction) {
        match a {
            NetAction::HostInvite { ttl } => {
                if self.stun.is_enabled() {
                    // Dış adres sorgusu (oda açarken tek sorgu) ağ görevinde.
                    self.count_stun_query();
                    let ep = self.ep.clone();
                    let (src, extra, stun) = (
                        self.candidates.clone(),
                        self.extra.clone(),
                        self.stun.clone(),
                    );
                    let epoch = self.stun_epoch_at_spawn();
                    let (tx, wake) = (self.tx.clone(), self.wake.clone());
                    self.aux.push(self.rt.spawn(async move {
                        let (c, note, hit) =
                            gather_candidates(&ep, &src, &extra, &stun, epoch).await;
                        let r = c
                            .and_then(|c| ep.host_invite(c, ttl))
                            .map(|(_host, code)| code.encode());
                        send_net(&tx, &wake, Net::Invite(r, note, hit)).await;
                    }));
                } else {
                    let c = endpoint_candidates(&self.ep, &self.candidates, &self.extra);
                    let note = code_note(&c, StunOutcome::Off);
                    let r = c
                        .and_then(|c| self.ep.host_invite(c, ttl))
                        .map(|(_host, code)| code.encode());
                    self.local.push_back(Net::Invite(r, note, None));
                }
            }
            NetAction::Joining(None) => self.ep.set_joining(None),
            NetAction::Joining(Some(invite)) => {
                self.ep.set_joining(Some(invite.clone()));
                self.count_stun_query();
                let ep = self.ep.clone();
                let (src, extra, stun) = (
                    self.candidates.clone(),
                    self.extra.clone(),
                    self.stun.clone(),
                );
                let epoch = self.stun_epoch_at_spawn();
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                self.aux.push(self.rt.spawn(async move {
                    let (c, note, hit) = gather_candidates(&ep, &src, &extra, &stun, epoch).await;
                    let r = c.and_then(|c| ResponseCode::create(&invite, ep.public_key(), &c));
                    send_net(&tx, &wake, Net::Response(r, note, hit)).await;
                }));
            }
            NetAction::AddressCode => {
                // T016-C: davetle aynı aday kümesi; onay açıksa tek STUN sorgusu (sayılır),
                // kapalıysa hiçbir DNS/ağ isteği yok.
                let finish = |c: Result<CandidateList, NetError>| {
                    c.ok().and_then(|c| AddressCode::create(&c).ok())
                };
                if self.stun.is_enabled() {
                    self.count_stun_query();
                    let ep = self.ep.clone();
                    let (src, extra, stun) = (
                        self.candidates.clone(),
                        self.extra.clone(),
                        self.stun.clone(),
                    );
                    let epoch = self.stun_epoch_at_spawn();
                    let (tx, wake) = (self.tx.clone(), self.wake.clone());
                    self.aux.push(self.rt.spawn(async move {
                        let (c, note, hit) =
                            gather_candidates(&ep, &src, &extra, &stun, epoch).await;
                        send_net(&tx, &wake, Net::AddressCode(finish(c), note, hit)).await;
                    }));
                } else {
                    let c = endpoint_candidates(&self.ep, &self.candidates, &self.extra);
                    let note = code_note(&c, StunOutcome::Off);
                    self.local
                        .push_back(Net::AddressCode(finish(c), note, None));
                }
            }
            NetAction::RefreshExternal => {
                // Onay kapalıyken hiçbir şey (DNS/paket yok).
                if self.stun.is_enabled() {
                    self.count_stun_query();
                    let ep = self.ep.clone();
                    let stun = self.stun.clone();
                    let epoch = self.stun_epoch_at_spawn();
                    let (tx, wake) = (self.tx.clone(), self.wake.clone());
                    self.aux.push(self.rt.spawn(async move {
                        if let (_, Some(hit)) = query_stun(&ep, &stun, epoch).await {
                            send_net(&tx, &wake, Net::Stun(hit)).await;
                        }
                    }));
                }
            }
            NetAction::DialJoiner {
                generation,
                response,
                addrs,
                window,
            } => match self.ep.accept_response(&response) {
                Ok((joiner, _)) => {
                    let ep = self.ep.clone();
                    let (tx, wake) = (self.tx.clone(), self.wake.clone());
                    self.dials.push(self.rt.spawn(punch_joiner(
                        ep, joiner, addrs, window, generation, tx, wake,
                    )));
                }
                Err(e) => self.local.push_back(Net::Dialed(generation, Err(e))),
            },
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
                // Host'un kararı (ret, süre doldu, meşgul yinelemeleri tükendi): yeni aday yok.
                fn fatal(e: &NetError) -> bool {
                    matches!(e, NetError::AuthRejected(_) | NetError::InviteExpired)
                }
                self.dials.push(self.rt.spawn(dial_staggered(
                    addrs,
                    INVITE_DIAL_BUDGET,
                    move |a| dial_invite_one(ep.clone(), invite.clone(), a),
                    fatal,
                    generation,
                    tx,
                    wake,
                )));
            }
            NetAction::DialPinned {
                generation,
                addrs,
                key,
            } => {
                let ep = self.ep.clone();
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                fn fatal(e: &NetError) -> bool {
                    matches!(e, NetError::RejectedByPeer)
                }
                self.dials.push(self.rt.spawn(dial_staggered(
                    addrs,
                    INVITE_DIAL_BUDGET,
                    move |a| {
                        let ep = ep.clone();
                        async move { ep.dial_pinned(a.expose(), key).await }
                    },
                    fatal,
                    generation,
                    tx,
                    wake,
                )));
            }
            NetAction::CancelDials => {
                for d in self.dials.drain(..) {
                    d.abort();
                }
            }
            NetAction::Probe { addrs } => {
                // T016-B: hazır bekleme yoklaması (yanıt beklenmez); adres loglanmaz.
                let ep = self.ep.clone();
                self.aux.push(self.rt.spawn(async move {
                    for a in addrs {
                        let _ = ep.probe(a.expose()).await;
                    }
                }));
            }
        }
        self.dials.retain(|d| !d.is_finished());
        self.aux.retain(|d| !d.is_finished());
    }
}

impl SessionHandle {
    /// Oturumu başlatır: kimliği yükler/üretir, uç noktayı bağlar (dinleme kapalı), kontrol
    /// thread'ini başlatır. DSP zinciri kurulmaz ([`Self::start_with_chains`]).
    pub fn start(
        cfg: RuntimeConfig,
        store: Arc<dyn SecretStore>,
        backend: Option<BackendFactory>,
        notify: Option<Notifier>,
    ) -> Result<Self, SessionError> {
        Self::start_with_chains(cfg, store, backend, notify, None)
    }

    /// [`Self::start`] + DSP zinciri kurucuları (T008): oturum thread'inde, oturum kurulur
    /// kurulmaz `chains` çağrılır ve sonuç denetleyiciye kaydedilir.
    pub fn start_with_chains(
        cfg: RuntimeConfig,
        store: Arc<dyn SecretStore>,
        backend: Option<BackendFactory>,
        notify: Option<Notifier>,
        chains: Option<ChainFactoryMaker>,
    ) -> Result<Self, SessionError> {
        let (bind, ipv6) = (cfg.bind, cfg.session.ipv6_enabled);
        Self::start_on(cfg, store, backend, notify, chains, |identity, opts| {
            // T024: ayar kapalıyken bugünkü tek soketli yol; IPv6 soketi hiç denenmez.
            if ipv6 {
                SvEndpoint::bind_with_ipv6(bind, identity, opts)
            } else {
                SvEndpoint::bind(bind, identity, opts)
            }
        })
    }

    /// Yalnız testler (T024): uç noktayı çağıran kurar (süreç içi sanal ağ; IPv6'sız makinede
    /// IPv6 yolları böyle sınanır). `cfg.bind` ve `cfg.session.ipv6_enabled` kullanılmaz. Ürün
    /// (release) derlemesinde yoktur.
    #[cfg(any(debug_assertions, feature = "test-util"))]
    #[doc(hidden)]
    pub fn start_with_endpoint_for_tests(
        cfg: RuntimeConfig,
        store: Arc<dyn SecretStore>,
        make: impl FnOnce(Identity, EndpointOptions) -> Result<SvEndpoint, NetError>,
    ) -> Result<Self, SessionError> {
        Self::start_on(cfg, store, None, None, None, make)
    }

    fn start_on(
        cfg: RuntimeConfig,
        store: Arc<dyn SecretStore>,
        backend: Option<BackendFactory>,
        notify: Option<Notifier>,
        chains: Option<ChainFactoryMaker>,
        make: impl FnOnce(Identity, EndpointOptions) -> Result<SvEndpoint, NetError>,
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
            make(identity, cfg.session.endpoint).map_err(SessionError::Net)?
        };
        let ipv6_state = ep.ipv6_state();
        ep.set_listening(false);
        // Yalnız testler (geri döngü adayları açık yapılandırma, hata ayıklama derlemesi):
        // yerel sahte STUN sunucusunun geri döngü eşlemesi kabul edilir (T016-A testleri).
        #[cfg(debug_assertions)]
        if cfg.session.allow_loopback_candidates {
            ep.allow_loopback_stun_for_tests();
        }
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
        let dropped_notice = Arc::new(std::sync::Mutex::new(None));
        let dropped_code = Arc::new(std::sync::Mutex::new(None));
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
        let notice_t = dropped_notice.clone();
        let code_t = dropped_code.clone();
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
                if let Some(make) = chains {
                    session.set_chain_factories(make());
                }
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
                    stun: StunConfig::disabled(),
                    stun_addr: None,
                    stun_epoch: tokio::sync::watch::Sender::new(0),
                    stun_queries: 0,
                    net_gen: 0,
                    dials: Vec::new(),
                    aux: Vec::new(),
                };
                session.set_local_candidates(driver.local_candidates());
                let mut io = LoopIo {
                    ctl: rx,
                    net: nrx,
                    events: etx,
                    stop: stop_t,
                    dropped_events: dropped_t,
                    dropped_notice: notice_t,
                    dropped_code: code_t,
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
            local_key,
            ipv6_state,
            dropped_notice,
            dropped_code,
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

    /// "Dış adresimi otomatik bul" anahtarı (STUN). `None` kapatır; `Some(sunucu)` açar (boş
    /// metin önerilen varsayılan sunucu). Oturum her açılışta kapalı başlar; kalıcı onayı
    /// uygulama saklar ve açılışta bildirir (T016-A). Açıkken yalnız oda açarken, katılırken ve
    /// eşleşmiş arkadaşı ararken tek sorgu yapılır (açılışta sorgu yok); kapalıyken hiçbir DNS
    /// ya da ağ isteği yoktur. Kapatmak süren sorguyu iptal eder ve bulunan adresi unutur.
    /// `Err`: sunucu metni geçersiz; `Ok(false)`: kuyruk dolu (çağıran yeniden göndermeli).
    pub fn set_stun(&self, server: Option<&str>) -> Result<bool, NetError> {
        let cfg = match server {
            None => StunConfig::disabled(),
            Some(s) => StunConfig::enabled(s)?,
        };
        Ok(self.tx.try_send(Ctl::Stun(cfg)).is_ok())
    }

    /// T016-B "Hazır bekle" ayarı. Oturum her açılışta kapalı başlar; kalıcı ayarı uygulama
    /// saklar ve açılışta bildirir. Açıkken (eşleşilmiş kişi varken) boşta yalnız sabitlenmiş
    /// anahtarı kabul eden dinleme açık kalır, [`PROBE_INTERVAL`]'da bir kanıtlı adreslere
    /// yoklama gider ve (STUN onayı da açıksa) başlangıçta ve ağ değişiminde dış adres sorulur.
    /// `false`: kuyruk dolu (çağıran yeniden göndermeli).
    #[must_use = "dolu kuyrukta ayar reddedilir"]
    pub fn set_standby(&self, on: bool) -> bool {
        self.tx.try_send(Ctl::Standby(on)).is_ok()
    }

    /// Gönderilen hazır bekleme yoklaması sayısı (T016-B; tanılama/test).
    pub fn probes_sent(&self) -> u64 {
        self.status.probes_sent()
    }

    /// Platform olayı (T011 yayıcıları). `false`: reddedildi (bkz. [`Self::command`]).
    pub fn engine_event(&self, ev: EngineEvent) -> bool {
        self.tx.try_send(Ctl::Engine(ev)).is_ok()
    }

    /// PTT kapısı (T011; `Controller::set_ptt_gate`). Bloke etmez. `false`: kuyruk dolu ya da
    /// oturum kapanmış (reddedildi). Çağıran reddedilen **bırakmayı** yeniden göndermelidir;
    /// reddedilen basma yeniden gönderilmez (kapalı-güvenli). Susturma/sağırlık her zaman
    /// önceliklidir: susturulmuşken basılı PTT hiçbir şey göndermez.
    #[must_use = "dolu kuyrukta PTT reddedilir"]
    pub fn set_ptt_gate(&self, pressed: bool) -> bool {
        self.tx.try_send(Ctl::PttGate(pressed)).is_ok()
    }

    /// [`Self::set_ptt_gate`], telling "queue full" (retry a release) from "session thread gone"
    /// (nothing transmits; do not retry) (T011 L3; used by `events::PttForwarder`).
    pub fn try_set_ptt_gate(&self, pressed: bool) -> crate::events::GateSend {
        match self.tx.try_send(Ctl::PttGate(pressed)) {
            Ok(()) => crate::events::GateSend::Accepted,
            Err(mpsc::TrySendError::Full(_)) => crate::events::GateSend::Full,
            Err(mpsc::TrySendError::Disconnected(_)) => crate::events::GateSend::Closed,
        }
    }

    /// PTT yapılandırması (T011; `Controller::set_ptt_config`). `enabled = false` açık
    /// mikrofondur (varsayılan). `false`: reddedildi (bkz. [`Self::command`]).
    #[must_use = "dolu kuyrukta yapılandırma reddedilir"]
    pub fn set_ptt_config(&self, cfg: PttConfig) -> bool {
        self.tx.try_send(Ctl::PttConfig(cfg)).is_ok()
    }

    /// TX'in uyguladığı PTT kapısı (tanılama; oturum thread'i bir tur sonra yayımlar).
    pub fn ptt_applied(&self) -> bool {
        self.status.ptt_applied()
    }

    /// Encoder uyarlaması (T009, tanılama; oturum thread'i her turda yayımlar).
    pub fn adapt_view(&self) -> AdaptView {
        self.status.adapt_view()
    }

    /// Dolu olay kuyruğu yüzünden atılan UI olayı sayısı.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Acquire)
    }

    /// SAS isteminin bağlantıya bağlı anlık görüntüsü (T012, T006-D3; kilitsiz). Olay
    /// kuyruğu dolup `SasPrompt` atılsa da kelimeler buradan okunur; bağlantı değişince
    /// `epoch` artar.
    pub fn sas_view(&self) -> SasView {
        self.status.sas_view()
    }

    /// Görüşme istatistikleri (T012; yalnız ölçülen değerler). Dış `None`: o an okunamadı
    /// (kilit meşgul; bekleme yok) — çağıran son değeri tutar. İç `None`: etkin bağlantı yok.
    pub fn call_stats(&self) -> Option<Option<CallStatsView>> {
        self.status.call_stats()
    }

    /// Sabitlenmiş eşin açık anahtarı (T012; parmak izi gösterimi). Dış `None`: o an
    /// okunamadı (bekleme yok).
    pub fn pinned_peer_key(&self) -> Option<Option<PublicKey>> {
        self.status.pinned_key()
    }

    /// Yerel kimliğin açık anahtarı (T012; parmak izi gösterimi).
    pub const fn local_key(&self) -> PublicKey {
        self.local_key
    }

    /// Dolu olay kuyruğu yüzünden atılan son kullanıcı iletisini alır (T012; bloke etmez;
    /// kilit meşgulse `None`, sonraki çağrıda yeniden denenir).
    pub fn take_dropped_notice(&self) -> Option<DroppedNotice> {
        self.dropped_notice
            .try_lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// Dolu olay kuyruğu yüzünden atılan son davet/yanıt kodunu alır (T012 ORTA-3; bloke
    /// etmez; kilit meşgulse `None`). Çağıran kodu yalnız durum hâlâ uygunsa göstermelidir
    /// (davet: oda açık; yanıt: bağlanıyor) — yuva durumu bilmez.
    pub fn take_dropped_code(&self) -> Option<DroppedCode> {
        self.dropped_code.try_lock().ok().and_then(|mut g| g.take())
    }

    /// Sıradaki UI olayı (bloke etmez).
    pub fn try_event(&self) -> Option<SessionEvent> {
        self.events.try_recv().ok()
    }

    /// T024: IPv6 soketinin durumu (kapalı / açılamadı / açık; adres taşımaz).
    pub const fn ipv6_state(&self) -> Ipv6State {
        self.ipv6_state
    }

    /// Atomik durum.
    pub fn status(&self) -> StatusView {
        self.status.view()
    }

    /// Gönderilen ve alınan `KeepLeg` sayısı (tanılama; testler çapraz bacak yolunu doğrular).
    pub fn keep_leg_counts(&self) -> (u64, u64) {
        self.status.keep_leg_counts()
    }

    /// Uç noktanın gönderdiği ham (QUIC dışı, STUN) datagram sayısı (T016-A; oturum thread'i
    /// her turda yayımlar). STUN onayı kapalıyken 0 kalır.
    pub fn raw_datagrams_sent(&self) -> u64 {
        self.status.raw_datagrams_sent()
    }

    /// Başlatılan STUN sorgusu sayısı (T016-A; onay kapalıyken 0).
    pub fn stun_queries(&self) -> u64 {
        self.status.stun_queries()
    }

    /// Sabitlenmiş aramada başka anahtarla yanıt veren adres bildirimi sayısı (tanılama).
    pub fn addr_mismatch_count(&self) -> u64 {
        self.status.addr_mismatch_count()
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
    /// T012: atılan son kullanıcı iletisi ([`SessionHandle::take_dropped_notice`]).
    dropped_notice: Arc<std::sync::Mutex<Option<DroppedNotice>>>,
    /// T012 (ORTA-3): atılan son davet/yanıt kodu ([`SessionHandle::take_dropped_code`]).
    dropped_code: Arc<std::sync::Mutex<Option<DroppedCode>>>,
}

/// STUN sonucu (T016-A): kabul edilirse yerel adaylar (görüşme içi aday güncellemesi) ve
/// tanılama bilgisi yenilenir.
fn apply_stun_hit(session: &mut Session<QuicTransport>, driver: &mut Driver, hit: Option<StunHit>) {
    if let Some(port_changed) = driver.take_stun_hit(hit) {
        session.set_stun_port_changed(port_changed);
        session.set_local_candidates(driver.local_candidates());
    }
}

fn apply_net(session: &mut Session<QuicTransport>, driver: &mut Driver, n: Net, now: Instant) {
    match n {
        Net::Invite(r, note, hit) => {
            apply_stun_hit(session, driver, hit);
            session.invite_created_noted(r, note);
        }
        Net::Response(r, note, hit) => {
            apply_stun_hit(session, driver, hit);
            session.response_created_noted(r, note);
        }
        Net::AddressCode(code, note, hit) => {
            apply_stun_hit(session, driver, hit);
            session.address_code_created(code, note);
        }
        Net::Stun(hit) => apply_stun_hit(session, driver, Some(hit)),
        Net::Accepted(t) => session.incoming(t, now),
        Net::Dialed(g, r) => session.dial_result(g, r, now),
        Net::AddrMismatch(g, a) => session.dial_addr_mismatch(g, a),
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
                Ctl::Engine(e) => {
                    if matches!(
                        e,
                        EngineEvent::NetworkChanged | EngineEvent::ResumedFromSleep
                    ) {
                        session.set_local_candidates(driver.network_changed());
                    }
                    session.engine_event(e, now);
                }
                Ctl::InviteExtra(v) => driver.extra = v,
                Ctl::Stun(c) => {
                    if driver.set_stun(c) {
                        session.set_stun_port_changed(false);
                        session.set_local_candidates(driver.local_candidates());
                    }
                }
                Ctl::PttGate(p) => session.set_ptt_gate(p),
                Ctl::Standby(on) => session.set_standby(on, now),
                Ctl::PttConfig(c) => session.set_ptt_config(c),
                Ctl::Wake => {}
            }
            next = io.ctl.try_recv().ok();
        }
        for _ in 0..NET_QUEUE {
            let Ok(n) = io.net.try_recv() else {
                break;
            };
            apply_net(session, driver, n, Instant::now());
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
            apply_net(session, driver, n, Instant::now());
        }
        // Durum olaylardan önce yayımlanır: olayı alan UI tutarlı durumu okur.
        status.publish(session);
        status
            .raw_datagrams_sent
            .store(driver.ep.raw_datagrams_sent(), Ordering::Release);
        status
            .stun_queries
            .store(driver.stun_queries, Ordering::Release);
        let mut any = false;
        while let Some(e) = session.next_event() {
            // T012 ORTA-3: atılmış bir kod yalnız üretildiği durum sürerken geçerlidir. Her
            // durum geçişi ve her yeni kod (gitsin ya da atılsın) yuvadaki eski kodu düşürür
            // (sıfırlanır). Kilit meşgulse UI o an yuvayı alıyordur; UI ayrıca durumu denetler.
            if matches!(
                e,
                SessionEvent::State(_)
                    | SessionEvent::InviteReady(_)
                    | SessionEvent::ResponseReady(_)
                    | SessionEvent::AddressCodeReady(_)
            ) && let Ok(mut slot) = io.dropped_code.try_lock()
            {
                *slot = None;
            }
            match io.events.try_send(e) {
                Ok(()) => any = true,
                Err(mpsc::TrySendError::Full(e)) => {
                    // UI boşaltmıyor: en yeni olay atılır (durum atomiklerdedir).
                    io.dropped_events.fetch_add(1, Ordering::AcqRel);
                    // T012 (T006-D3): kullanıcı iletisi kaybolmasın; son ileti ayrı yuvada
                    // tutulur (SAS istemi `SharedStatus::sas_view`'dan okunur). Kilit yalnız
                    // UI'nin kısa okumasıyla paylaşılır; meşgulse ileti yine sayılmıştır.
                    let notice = match e {
                        SessionEvent::Error(text) => Some(DroppedNotice {
                            text,
                            is_error: true,
                        }),
                        SessionEvent::Ended(text) | SessionEvent::Notice(text) => {
                            Some(DroppedNotice {
                                text,
                                is_error: false,
                            })
                        }
                        _ => None,
                    };
                    if let Some(n) = notice
                        && let Ok(mut slot) = io.dropped_notice.try_lock()
                    {
                        *slot = Some(n);
                    }
                    // T012 ORTA-3: atılan davet/yanıt kodu da kaybolmasın (UI "Davet
                    // hazırlanıyor…"da takılmasın). Kod `SecretString` kalır; kilit meşgulse
                    // burada düşer (sıfırlanır), sayılmıştır.
                    let code = match e {
                        SessionEvent::InviteReady(c) => Some(DroppedCode::Invite(c)),
                        SessionEvent::ResponseReady(c) => Some(DroppedCode::Response(c)),
                        SessionEvent::AddressCodeReady(c) => Some(DroppedCode::Address(c)),
                        _ => None,
                    };
                    if let Some(c) = code
                        && let Ok(mut slot) = io.dropped_code.try_lock()
                    {
                        *slot = Some(c);
                    }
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

    /// The `pub const` names of the `text` module and the names listed in its `ALL`, read
    /// from source. The checkout may use CRLF (Windows CI runner, no `.gitattributes`), so
    /// line endings are normalised first.
    fn text_module_names(src: &str) -> (Vec<String>, Vec<String>) {
        let src = src.replace("\r\n", "\n");
        let start = src.find("\npub mod text {\n").unwrap();
        let body = &src[start..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let consts = body
            .lines()
            .filter_map(|l| l.trim_start().strip_prefix("pub const "))
            .filter_map(|l| l.split_once(": &str"))
            .map(|(name, _)| name.trim().to_owned())
            .collect();
        let list = &body[body.find("pub const ALL: &[&str] = &[").unwrap()..];
        let list = &list[list.find('[').unwrap() + 1..];
        let list = &list[list.find('[').unwrap() + 1..list.find("];").unwrap()];
        let listed = list
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
        (consts, listed)
    }

    /// T019: `text::ALL` names exactly the `pub const …: &str` items of the `text` module
    /// (read from this file's source), each once, and holds no duplicate or empty text.
    #[test]
    fn text_all_is_complete() {
        let (consts, listed) = text_module_names(include_str!("session.rs"));
        assert!(consts.len() > 50, "{consts:?}");
        assert_eq!(consts.len(), text::ALL.len(), "text::ALL is not complete");
        let mut a = consts.clone();
        let mut b = listed.clone();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b, "text::ALL names differ from the module's constants");
        let distinct: HashSet<&str> = text::ALL.iter().copied().collect();
        assert_eq!(distinct.len(), text::ALL.len(), "duplicate text");
        assert!(text::ALL.iter().all(|t| !t.trim().is_empty()));
    }

    /// The source scan above gives the same answer on a CRLF checkout.
    #[test]
    fn text_module_scan_works_on_crlf_checkouts() {
        let src = include_str!("session.rs").replace("\r\n", "\n");
        let crlf = src.replace('\n', "\r\n");
        assert_eq!(text_module_names(&crlf), text_module_names(&src));
        assert_eq!(text_module_names(&crlf).0.len(), text::ALL.len());
    }

    /// T010-B DÜŞÜK-E (DÜŞÜK-7 kanıtı): `CancelDials` yalnız arama görevlerini iptal eder;
    /// davet üretimi (burada yanıtsız yerel STUN sunucusu yüzünden ~3,5 s süren) sürer ve
    /// sonucu gelir. İptal edilen aramanın sonucu ise hiç gelmez. Yalnız geri döngü.
    #[test]
    fn cancel_dials_keeps_invite_generation_running() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let lo = |p: u16| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), p);
        let ep = {
            let _g = rt.enter();
            SvEndpoint::bind(
                lo(0),
                Identity::generate().unwrap(),
                EndpointOptions::default(),
            )
            .unwrap()
        };
        // Yanıtsız STUN sunucusu ve yanıtsız arama hedefi (paketler sessizce düşer).
        let stun_silent = UdpSocket::bind(lo(0)).unwrap();
        let dial_silent = UdpSocket::bind(lo(0)).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Net>(NET_QUEUE);
        let (wake, _wake_rx) = mpsc::sync_channel::<Ctl>(CONTROL_QUEUE);
        let mut d = Driver {
            rt,
            ep: Arc::new(ep),
            tx,
            wake,
            local: VecDeque::new(),
            candidates: CandidateSource::Fixed(vec![lo(0)]),
            extra: Vec::new(),
            stun: StunConfig::enabled(&stun_silent.local_addr().unwrap().to_string()).unwrap(),
            stun_addr: None,
            stun_epoch: tokio::sync::watch::Sender::new(0),
            stun_queries: 0,
            net_gen: 0,
            dials: Vec::new(),
            aux: Vec::new(),
        };
        d.exec(NetAction::HostInvite {
            ttl: Duration::from_secs(60),
        });
        d.exec(NetAction::DialPinned {
            generation: 7,
            addrs: vec![PeerAddr::new(dial_silent.local_addr().unwrap())],
            key: Identity::generate().unwrap().public_key(),
        });
        assert_eq!((d.aux.len(), d.dials.len()), (1, 1));
        d.exec(NetAction::CancelDials);
        assert!(d.dials.is_empty());
        assert_eq!(d.aux.len(), 1, "davet üretimi iptal edildi");
        let got =
            d.rt.block_on(async { tokio::time::timeout(Duration::from_secs(10), rx.recv()).await });
        match got {
            Ok(Some(Net::Invite(r, note, hit))) => {
                assert!(r.is_ok(), "davet üretilemedi");
                // T016-A uyarı (b): STUN açık ama yanıt yok → kodun notu "bulunamadı".
                assert_eq!(note.stun, StunOutcome::Failed);
                assert_eq!(note.warning(), Some(OwnCodeWarning::StunFailed));
                assert!(hit.is_none());
            }
            Ok(Some(Net::Dialed(..))) => panic!("iptal edilen aramanın sonucu geldi"),
            _ => panic!("davet sonucu gelmedi"),
        }
        drop(stun_silent);
        drop(dial_silent);
    }

    /// T016-A sürücü düzeneği: geri döngüde uç nokta + sürücü (STUN `stun` ile).
    fn t016_driver(
        stun: StunConfig,
    ) -> (
        Driver,
        tokio::sync::mpsc::Receiver<Net>,
        mpsc::Receiver<Ctl>,
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let lo = |p: u16| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), p);
        let ep = {
            let _g = rt.enter();
            SvEndpoint::bind(
                lo(0),
                Identity::generate().unwrap(),
                EndpointOptions::default(),
            )
            .unwrap()
        };
        let (tx, rx) = tokio::sync::mpsc::channel::<Net>(NET_QUEUE);
        let (wake, wake_rx) = mpsc::sync_channel::<Ctl>(CONTROL_QUEUE);
        let d = Driver {
            rt,
            ep: Arc::new(ep),
            tx,
            wake,
            local: VecDeque::new(),
            candidates: CandidateSource::Fixed(vec![lo(0)]),
            extra: Vec::new(),
            stun,
            stun_addr: None,
            stun_epoch: tokio::sync::watch::Sender::new(0),
            stun_queries: 0,
            net_gen: 0,
            dials: Vec::new(),
            aux: Vec::new(),
        };
        (d, rx, wake_rx)
    }

    /// Yerel sahte STUN sunucusu: her isteğe `mapped` ile yanıt verir (yalnız geri döngü).
    fn fake_stun(rt: &tokio::runtime::Runtime, mapped: SocketAddr) -> (SocketAddr, Arc<AtomicU64>) {
        use sv_net::discovery::stun::{
            MAX_STUN_MESSAGE_LEN, encode_binding_success, looks_like_stun, transaction_id,
        };
        let sock = {
            let _g = rt.enter();
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.set_nonblocking(true).unwrap();
            tokio::net::UdpSocket::from_std(s).unwrap()
        };
        let addr = sock.local_addr().unwrap();
        let seen = Arc::new(AtomicU64::new(0));
        let seen_t = seen.clone();
        rt.spawn(async move {
            let mut buf = [0u8; 1500];
            while let Ok((n, from)) = sock.recv_from(&mut buf).await {
                let req = &buf[..n];
                if !looks_like_stun(req) {
                    continue;
                }
                seen_t.fetch_add(1, Ordering::AcqRel);
                let txid = transaction_id(req).unwrap();
                let mut out = [0u8; MAX_STUN_MESSAGE_LEN];
                let len = encode_binding_success(&txid, mapped, &[], &mut out).unwrap();
                let _ = sock.send_to(&out[..len], from).await;
            }
        });
        (addr, seen)
    }

    /// T016-A: onay kapalıyken eşleşmiş arama dış adresi sormaz: görev yok, sayaç 0, ham
    /// datagram 0.
    #[test]
    fn refresh_external_without_consent_sends_nothing() {
        let (mut d, mut rx, _w) = t016_driver(StunConfig::disabled());
        d.exec(NetAction::RefreshExternal);
        assert!(d.aux.is_empty());
        assert_eq!(d.stun_queries, 0);
        // Katılımcı yanıt kodu da (onay kapalı) sorgu yapmaz.
        let got = d.rt.block_on(async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            rx.try_recv().is_ok()
        });
        assert!(!got, "onay kapalıyken STUN sonucu geldi");
        assert_eq!(d.ep.raw_datagrams_sent(), 0);
    }

    /// T016-A: onay açıkken eşleşmiş arama tek sorgu yapar; bulunan dış adres yerel adaylara
    /// (görüşme içi aday güncellemesi) girer; eşlenen port farklıysa tanılama bayrağı.
    #[test]
    fn refresh_external_with_consent_adds_found_address() {
        let (mut d, mut rx, _w) = t016_driver(StunConfig::disabled());
        // Belgeleme bloğu (TEST-NET-3): yalnız aday listesine girer, hiçbir paket gönderilmez.
        let mapped: SocketAddr = "203.0.113.9:4000".parse().unwrap();
        let (server, seen) = fake_stun(&d.rt, mapped);
        assert!(!d.set_stun(StunConfig::enabled(&server.to_string()).unwrap()));
        assert!(!d.local_candidates().contains(&mapped));
        d.exec(NetAction::RefreshExternal);
        assert_eq!(d.stun_queries, 1);
        let got =
            d.rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await });
        let Ok(Some(Net::Stun(hit))) = got else {
            panic!("STUN sonucu gelmedi");
        };
        assert_eq!(hit.addr, mapped);
        assert!(hit.port_changed);
        assert_eq!(d.take_stun_hit(Some(hit)), Some(true));
        assert!(d.local_candidates().contains(&mapped));
        assert_eq!(seen.load(Ordering::Acquire), 1);
        assert_eq!(d.ep.raw_datagrams_sent(), 1);
        // Onay geri alınır: bulunan adres unutulur.
        assert!(d.set_stun(StunConfig::disabled()));
        assert!(!d.local_candidates().contains(&mapped));
    }

    /// T016-A: onay sorgu sürerken geri alınırsa sorgu iptal edilir (sonuç gelmez, yeniden
    /// gönderim yapılmaz) ve geç gelen sonuç (eski çağ) kabul edilmez.
    #[test]
    fn revoking_consent_cancels_pending_stun_query() {
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let cfg = StunConfig::enabled(&silent.local_addr().unwrap().to_string()).unwrap();
        let (mut d, mut rx, _w) = t016_driver(cfg);
        d.exec(NetAction::RefreshExternal);
        assert_eq!(d.aux.len(), 1);
        let t0 = Instant::now();
        d.rt.block_on(async { tokio::time::sleep(Duration::from_millis(100)).await });
        assert!(d.set_stun(StunConfig::disabled()));
        // Sorgu görevi (yanıtsız sunucuda ~3,5 s sürerdi) hemen biter.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !d.aux.iter().all(tokio::task::JoinHandle::is_finished) {
            assert!(Instant::now() < deadline, "STUN sorgusu iptal edilmedi");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert!(rx.try_recv().is_err(), "iptal edilen sorgunun sonucu geldi");
        // İptalden sonra yeniden gönderim yok: ilk istekten fazlası gitmedi.
        let sent = d.ep.raw_datagrams_sent();
        d.rt.block_on(async { tokio::time::sleep(Duration::from_millis(800)).await });
        assert_eq!(d.ep.raw_datagrams_sent(), sent);
        assert!(sent <= 1, "{sent}");
        // Eski çağın sonucu atılır (onay yeniden açılsa bile).
        let stale = StunHit {
            epoch: 0,
            net_gen: 0,
            addr: "203.0.113.9:4000".parse().unwrap(),
            port_changed: true,
        };
        let cfg = StunConfig::enabled(&silent.local_addr().unwrap().to_string()).unwrap();
        assert!(!d.set_stun(cfg));
        assert_eq!(d.take_stun_hit(Some(stale)), None);
        assert!(d.stun_addr.is_none());
        drop(silent);
    }

    /// Tek tokio işçisini kilitler (görevler ilk kez yoklanamaz); bırakıcıyı döndürür.
    fn block_single_worker(rt: &tokio::runtime::Runtime) -> mpsc::Sender<()> {
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        rt.spawn(async move {
            let _ = started_tx.send(());
            // Bilerek bloklayan bekleme: işçi bu sürede başka görev yoklamaz.
            let _ = release_rx.recv();
        });
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("işçi kilitlenmedi");
        release_tx
    }

    /// Görevler bitene kadar bekler (en çok 5 s).
    fn wait_aux_done(d: &Driver) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !d.aux.iter().all(tokio::task::JoinHandle::is_finished) {
            assert!(Instant::now() < deadline, "STUN görevi bitmedi");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// T016-A ORTA-1: görev başlatıldıktan sonra ama **ilk yoklamadan önce** onay geri alınırsa
    /// (tek işçi kilitli) görev başlatıldığı andaki çağı kullanır: DNS/paket yok, sonuç yok.
    /// Eşleşmiş aramadaki yenileme (`RefreshExternal`) yolu.
    #[test]
    fn revoke_before_first_poll_sends_nothing_refresh() {
        let mapped: SocketAddr = "203.0.113.9:4000".parse().unwrap();
        let (mut d, mut rx, _w) = t016_driver(StunConfig::disabled());
        let (server, seen) = fake_stun(&d.rt, mapped);
        assert!(!d.set_stun(StunConfig::enabled(&server.to_string()).unwrap()));
        // Sunucu görevi bir kez çalışsın (soketi dinliyor).
        d.rt.block_on(async { tokio::time::sleep(Duration::from_millis(50)).await });
        let release = block_single_worker(&d.rt);
        d.exec(NetAction::RefreshExternal);
        assert_eq!(d.aux.len(), 1);
        assert!(d.set_stun(StunConfig::disabled()));
        release.send(()).unwrap();
        wait_aux_done(&d);
        d.rt.block_on(async { tokio::time::sleep(Duration::from_millis(300)).await });
        assert_eq!(d.ep.raw_datagrams_sent(), 0);
        assert_eq!(seen.load(Ordering::Acquire), 0);
        assert!(
            rx.try_recv().is_err(),
            "geri alınan onayla STUN sonucu geldi"
        );
    }

    /// T016-A ORTA-1: aynı yarış oda açarken (`HostInvite`) ve katılırken (`Joining`): kod yine
    /// üretilir ama STUN sorgusu yapılmaz (not `Cancelled`, sonuç yok).
    #[test]
    fn revoke_before_first_poll_sends_nothing_invite_and_join() {
        let mapped: SocketAddr = "203.0.113.9:4000".parse().unwrap();
        for join in [false, true] {
            let (mut d, mut rx, _w) = t016_driver(StunConfig::disabled());
            let (server, seen) = fake_stun(&d.rt, mapped);
            assert!(!d.set_stun(StunConfig::enabled(&server.to_string()).unwrap()));
            d.rt.block_on(async { tokio::time::sleep(Duration::from_millis(50)).await });
            let invite = if join {
                // Karşı tarafın daveti (yalnız geri döngü adayı; paket gönderilmez).
                let other = {
                    let _g = d.rt.enter();
                    SvEndpoint::bind(
                        "127.0.0.1:0".parse().unwrap(),
                        Identity::generate().unwrap(),
                        EndpointOptions::default(),
                    )
                    .unwrap()
                };
                let c = invite_candidates(
                    &CandidateSource::Fixed(vec!["127.0.0.1:0".parse().unwrap()]),
                    &[],
                    other.local_addr().unwrap().port(),
                )
                .unwrap();
                let (_host, code) = other.host_invite(c, Duration::from_secs(60)).unwrap();
                Some(Arc::new(code))
            } else {
                None
            };
            let release = block_single_worker(&d.rt);
            match invite {
                Some(code) => d.exec(NetAction::Joining(Some(code))),
                None => d.exec(NetAction::HostInvite {
                    ttl: Duration::from_secs(60),
                }),
            }
            assert_eq!(d.aux.len(), 1, "join={join}");
            assert!(d.set_stun(StunConfig::disabled()));
            release.send(()).unwrap();
            wait_aux_done(&d);
            let got = d
                .rt
                .block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await });
            let (ok, note, hit) = match got {
                Ok(Some(Net::Invite(r, note, hit))) if !join => (r.is_ok(), note, hit),
                Ok(Some(Net::Response(r, note, hit))) if join => (r.is_ok(), note, hit),
                _ => panic!("kod sonucu gelmedi (join={join})"),
            };
            assert!(ok, "kod üretilemedi (join={join})");
            assert_eq!(note.stun, StunOutcome::Cancelled, "join={join}");
            assert!(hit.is_none());
            d.rt.block_on(async { tokio::time::sleep(Duration::from_millis(300)).await });
            assert_eq!(d.ep.raw_datagrams_sent(), 0, "join={join}");
            assert_eq!(seen.load(Ordering::Acquire), 0, "join={join}");
        }
    }

    /// T016-A DÜŞÜK-4: ağ değişince STUN'un eski ağda bulduğu dış adres yerel adaylardan
    /// (görüşme içi aday güncellemesi) çıkar.
    #[test]
    fn network_change_forgets_stun_address() {
        let mapped: SocketAddr = "203.0.113.9:4000".parse().unwrap();
        let (mut d, mut rx, _w) = t016_driver(StunConfig::disabled());
        let (server, _seen) = fake_stun(&d.rt, mapped);
        assert!(!d.set_stun(StunConfig::enabled(&server.to_string()).unwrap()));
        d.exec(NetAction::RefreshExternal);
        let got =
            d.rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await });
        let Ok(Some(Net::Stun(hit))) = got else {
            panic!("STUN sonucu gelmedi");
        };
        assert!(d.take_stun_hit(Some(hit)).is_some());
        assert!(d.local_candidates().contains(&mapped));
        let after = d.network_changed();
        assert!(!after.contains(&mapped), "eski dış adres bildirilecek");
        assert!(!d.local_candidates().contains(&mapped));
        assert!(d.stun_addr.is_none());
        // Onay açık kalır (yalnız adres unutulur).
        assert!(d.stun.is_enabled());
    }

    /// T016-D7: ağ değişimi sırasında yolda olan STUN sonucu (eski ağın dış adresi) atılır;
    /// onay çağı değişmez (süren davet/yanıt üretimi iptal edilmez), yeni ağdaki sorgunun
    /// sonucu kabul edilir.
    #[test]
    fn stun_result_in_flight_across_network_change_is_discarded() {
        let mapped: SocketAddr = "203.0.113.9:4000".parse().unwrap();
        let (mut d, mut rx, _w) = t016_driver(StunConfig::disabled());
        let (server, _seen) = fake_stun(&d.rt, mapped);
        assert!(!d.set_stun(StunConfig::enabled(&server.to_string()).unwrap()));
        d.exec(NetAction::RefreshExternal);
        let got =
            d.rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await });
        let Ok(Some(Net::Stun(hit))) = got else {
            panic!("STUN sonucu gelmedi");
        };
        // Sonuç kontrol thread'ine ulaşmadan ağ değişti.
        let epoch = d.stun_epoch_now();
        let _ = d.network_changed();
        assert_eq!(d.stun_epoch_now(), epoch, "onay çağı değişmemeli");
        assert_eq!(
            d.take_stun_hit(Some(hit)),
            None,
            "eski ağın sonucu kabul edildi"
        );
        assert!(d.stun_addr.is_none());
        assert!(!d.local_candidates().contains(&mapped));
        // Yeni ağda başlayan sorgunun sonucu kabul edilir.
        d.exec(NetAction::RefreshExternal);
        let got =
            d.rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await });
        let Ok(Some(Net::Stun(hit))) = got else {
            panic!("STUN sonucu gelmedi");
        };
        assert!(d.take_stun_hit(Some(hit)).is_some());
        assert!(d.local_candidates().contains(&mapped));
    }

    /// T016-A: kod notu ve uyarı seçimi.
    #[test]
    fn code_note_warnings() {
        let lan: SocketAddr = "192.168.1.5:47820".parse().unwrap();
        let ll: SocketAddr = "[fe80::1]:47820".parse().unwrap();
        let ula: SocketAddr = "[fd00::5]:47820".parse().unwrap();
        let public: SocketAddr = "203.0.113.9:47820".parse().unwrap();
        let cgnat: SocketAddr = "100.64.1.2:47820".parse().unwrap();
        let lo: SocketAddr = "127.0.0.1:47820".parse().unwrap();
        assert!(lan_only([lan]));
        assert!(lan_only([lan, ll, ula]));
        assert!(!lan_only([lan, public]));
        assert!(!lan_only([lan, cgnat]));
        assert!(!lan_only([lo]));
        assert!(!lan_only([lan, lo]));
        assert!(!lan_only(core::iter::empty()));
        // T024: genel IPv6 dış adrestir; "yalnız ev içi" denmez.
        let public6: SocketAddr = "[2a02:e0::5]:47820".parse().unwrap();
        assert!(!lan_only([public6, lan]));
        assert!(!lan_only([public6]));
        // Tek dış adres türü IPv6 mı (kendi kodumuz).
        assert!(v6_only_external([public6, lan, ll, ula]));
        assert!(v6_only_external([public6]));
        for l in [
            vec![],
            vec![lan],
            vec![public],
            vec![public6, public],
            vec![public6, cgnat],
            vec![public6, lo],
        ] {
            assert!(!v6_only_external(l.iter().copied()), "{l:?}");
        }
        // Üretilen koddan uyarıya.
        let warn = |addrs: &[SocketAddr], stun| {
            let mut l = CandidateList::new();
            for a in addrs {
                l.push(Candidate::new(*a).unwrap()).unwrap();
            }
            code_note(&Ok(l), stun).warning()
        };
        for stun in [StunOutcome::Off, StunOutcome::Cancelled] {
            let v6 = Some(OwnCodeWarning::V6OnlyStunOff);
            assert_eq!(warn(&[public6, lan], stun), v6);
            assert_eq!(warn(&[lan], stun), Some(OwnCodeWarning::LanOnlyStunOff));
            assert_eq!(warn(&[public, public6, lan], stun), None);
            assert_eq!(warn(&[public, lan], stun), None);
        }
        assert_eq!(warn(&[public, public6, lan], StunOutcome::Found), None);
        assert_eq!(
            warn(&[public6, lan], StunOutcome::Failed),
            Some(OwnCodeWarning::StunFailed)
        );
        let none = Err(NetError::Io(std::io::ErrorKind::AddrNotAvailable));
        assert_eq!(code_note(&none, StunOutcome::Off).warning(), None);
        let n = |lan_only, stun| CodeNote { lan_only, stun };
        assert_eq!(
            n(true, StunOutcome::Off).warning(),
            Some(OwnCodeWarning::LanOnlyStunOff)
        );
        assert_eq!(
            n(true, StunOutcome::Cancelled).warning(),
            Some(OwnCodeWarning::LanOnlyStunOff)
        );
        assert_eq!(n(false, StunOutcome::Off).warning(), None);
        assert_eq!(n(true, StunOutcome::Found).warning(), None);
        assert_eq!(
            n(false, StunOutcome::Failed).warning(),
            Some(OwnCodeWarning::StunFailed)
        );
        assert_eq!(
            n(true, StunOutcome::Failed).warning(),
            Some(OwnCodeWarning::StunFailed)
        );
        // Durum atomiği gidiş-dönüş.
        let st = SharedStatus::default();
        for (code, w) in [
            (0, None),
            (1, Some(OwnCodeWarning::LanOnlyStunOff)),
            (2, Some(OwnCodeWarning::StunFailed)),
            (3, Some(OwnCodeWarning::V6OnlyStunOff)),
            (9, None),
        ] {
            st.own_code_warning.store(code, Ordering::Release);
            assert_eq!(st.view().own_code_warning, w);
        }
    }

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
        // T016-A ORTA-4: yalnız ev içi adresli kod metinleri aynı ev için güvenlik duvarı
        // ipucunu ve ayrı evler için seçeneği (arayüzdeki adıyla) birlikte söyler.
        for t in [text::PEER_INVITE_LAN_ONLY, text::RESPONSE_LAN_ONLY] {
            assert!(t.contains("Aynı evdeyseniz Windows güvenlik duvarı engelliyor olabilir"));
            assert!(t.contains("Ayrı evlerdeyseniz"));
            assert!(t.contains("\"Dış adresimi otomatik bul\""));
        }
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
        // IPv6 (çıplak, köşeli parantezli, köşeli parantez + port, genel ya da iç ağ):
        // tanınır ama IPv6 ayarı kapalıyken reddedilir — uç nokta yalnız IPv4 dinler.
        for v6 in [
            "2001:db8::7",
            "[2001:db8::7]",
            "[2001:db8::7]:47820",
            " 2001:db8::1 ",
            "fd12:3456::1",
            "fe80::1",
            "[fe80::1]:47820",
        ] {
            assert_eq!(
                parse_internet_address(v6),
                Err(AddressInputError::Ipv6Unsupported),
                "{v6}"
            );
        }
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
        ] {
            assert!(ok(internal).looks_internal(), "{internal}");
        }
        for public in ["172.32.0.1", "100.128.0.1", "100.63.255.255"] {
            assert!(!ok(public).looks_internal(), "{public}");
        }
        // Hata metinleri dolu ve adres içermez.
        for e in [
            AddressInputError::Invalid,
            AddressInputError::Unusable,
            AddressInputError::PortZero,
            AddressInputError::Ipv6Unsupported,
        ] {
            assert!(!address_input_error_text(e).is_empty());
        }
        assert_eq!(
            address_input_error_text(AddressInputError::Ipv6Unsupported),
            "IPv6 kapalı. Ayarlar'dan açabilirsin ya da IPv4 adresi gir."
        );
        // İpucu metni artık IPv6 örneği vermez.
        assert!(!text::ADDRESS_INVALID.contains("IPv6"));
    }

    /// T024: ayar açıkken elle IPv6 kabul edilir; IPv4 ve hata sonuçları ayardan bağımsızdır.
    #[test]
    fn internet_address_parsing_with_ipv6_enabled() {
        let ok = |s: &str| parse_internet_address_with(s, true).unwrap().unwrap();
        for (s, want, internal) in [
            ("[2001:db8::7]:47820", "[2001:db8::7]:47820", false),
            (" [2001:db8::7] ", "[2001:db8::7]:0", false),
            ("2001:db8::7", "[2001:db8::7]:0", false),
            ("[fd12:3456::1]:5000", "[fd12:3456::1]:5000", true),
        ] {
            assert_eq!(ok(s).peer_addr().expose(), sa(want), "{s}");
            assert_eq!(ok(s).looks_internal(), internal, "{s}");
        }
        for (s, e) in [
            ("[2001:db8::7]:0", AddressInputError::PortZero),
            ("[fe80::1]:47820", AddressInputError::Unusable),
            ("[fe80::1%3]:47820", AddressInputError::Unusable),
            ("fe80::1", AddressInputError::Unusable),
            ("[::1]:5000", AddressInputError::Unusable),
            ("[::]:5000", AddressInputError::Unusable),
            ("ff02::1", AddressInputError::Unusable),
            ("[2001:db8::7", AddressInputError::Invalid),
            ("[2001:db8::7]:70000", AddressInputError::Invalid),
            ("[example.com]:5000", AddressInputError::Invalid),
        ] {
            assert_eq!(parse_internet_address_with(s, true), Err(e), "{s}");
        }
        for s in [
            "",
            "203.0.113.7",
            "203.0.113.7:47820",
            "203.0.113.7:0",
            "192.168.1.20",
            "[::ffff:203.0.113.9]:5",
            "modem.example.com",
            "::1",
        ] {
            assert_eq!(
                parse_internet_address_with(s, true),
                parse_internet_address(s),
                "{s}"
            );
        }
    }

    fn with_v6(local: &[&str], extra: &[&str]) -> Vec<SocketAddr> {
        let src = CandidateSource::Fixed(local.iter().map(|s| sa(s)).collect());
        let extra: Vec<PeerAddr> = extra.iter().map(|s| PeerAddr::new(sa(s))).collect();
        invite_candidates_with_v6(&src, &extra, 47820, 47821)
            .unwrap()
            .as_slice()
            .iter()
            .map(Candidate::socket_addr)
            .collect()
    }

    /// T024 (f): sıra (IPv4 dış → IPv6 → ev içi IPv4), ayrılmış yer, 8 sınırı, tek yerel IPv6,
    /// aileye göre port.
    #[test]
    fn v6_candidate_order_reserved_slot_and_cap() {
        // STUN/elle IPv4, IPv6, LAN. Port 0 → ailesinin portu.
        assert_eq!(
            with_v6(
                &["192.168.1.5:0", "10.8.0.2:0", "[2a02:e0::5]:0"],
                &["203.0.113.7:0"]
            ),
            [
                "203.0.113.7:47820",
                "[2a02:e0::5]:47821",
                "192.168.1.5:47820",
                "10.8.0.2:47820"
            ]
            .map(sa)
        );
        // Dış adres yokken IPv6 başta; yerel genel IPv4 ve overlay da dış sayılır, IPv4'lerin
        // kendi sırası korunur.
        assert_eq!(
            with_v6(&["192.168.1.5:0", "[2a02:e0::5]:0"], &[]),
            ["[2a02:e0::5]:47821", "192.168.1.5:47820"].map(sa)
        );
        assert_eq!(
            with_v6(&["192.168.1.5:0", "100.64.0.9:0", "[2a02:e0::5]:0"], &[]),
            [
                "192.168.1.5:47820",
                "100.64.0.9:47820",
                "[2a02:e0::5]:47821"
            ]
            .map(sa)
        );
        // Elle IPv6 önce, yerel IPv6'dan en çok bir; IPv4 dış adresi hepsinden önce.
        assert_eq!(
            with_v6(
                &["[2a02:e0::5]:0", "[2a02:e0::6]:0", "192.168.1.5:0"],
                &["[2a02:e0::9]:5000", "203.0.113.7:6000"]
            ),
            [
                "203.0.113.7:6000",
                "[2a02:e0::9]:5000",
                "[2a02:e0::5]:47821",
                "192.168.1.5:47820"
            ]
            .map(sa)
        );
        // Dolu liste (4 elle + 5 yerel IPv4): IPv6 kesilmez, en sondaki ev içi IPv4 düşer;
        // IPv4 dış adresleri ve kalan sıra bugünkü listeyle aynıdır.
        let extra = [
            "203.0.113.1:1",
            "203.0.113.2:1",
            "203.0.113.3:1",
            "203.0.113.4:1",
        ];
        let v4_local = [
            "192.168.1.5:0",
            "10.8.0.2:0",
            "172.16.0.2:0",
            "192.168.9.9:0",
            "192.168.9.10:0",
        ];
        let mut local = v4_local.to_vec();
        local.push("[2a02:e0::5]:0");
        let got = with_v6(&local, &extra);
        assert_eq!(got.len(), MAX_CANDIDATES);
        assert_eq!(got[4], sa("[2a02:e0::5]:47821"));
        let today: Vec<SocketAddr> = invite_candidates(
            &CandidateSource::Fixed(v4_local.map(sa).to_vec()),
            &extra.map(|s| PeerAddr::new(sa(s))),
            47820,
        )
        .unwrap()
        .as_slice()
        .iter()
        .map(Candidate::socket_addr)
        .collect();
        let only_v4: Vec<SocketAddr> = got.iter().copied().filter(SocketAddr::is_ipv4).collect();
        assert_eq!(only_v4, today[..MAX_CANDIDATES - 1]);
        // 8 IPv4 dış adresi: düşürülecek ev içi aday yok; IPv6'nın yeri yine ayrılır ve **en
        // sondaki IPv4 dış adresi** düşer (bilinçli davranış).
        let public_local = [
            "203.0.113.5:0",
            "203.0.113.6:0",
            "203.0.113.7:0",
            "203.0.113.8:0",
            "[2a02:e0::5]:0",
        ];
        assert_eq!(
            with_v6(&public_local, &extra),
            [
                "203.0.113.1:1",
                "203.0.113.2:1",
                "203.0.113.3:1",
                "203.0.113.4:1",
                "203.0.113.5:47820",
                "203.0.113.6:47820",
                "203.0.113.7:47820",
                "[2a02:e0::5]:47821"
            ]
            .map(sa)
        );
        // IPv6 yoksa liste bugünkünün aynısı; hiç IPv4 yoksa yalnız IPv6.
        assert_eq!(with_v6(&v4_local, &extra), today);
        assert_eq!(
            with_v6(&["[2a02:e0::5]:0"], &[]),
            [sa("[2a02:e0::5]:47821")]
        );
        // Kapsam gerektiren IPv6 adresi hiç girmez.
        let none =
            invite_candidates_with_v6(&CandidateSource::Fixed(vec![sa("[fe80::1]:0")]), &[], 1, 1);
        assert!(none.is_err());
    }

    /// T024 M-2: elle girilmiş IPv6 adresi yalnız IPv6 soketi olan uçta koda girer; soket
    /// kapalıyken (yeniden başlatılmadı) ya da açılamadıysa düşer, IPv4 girdileri kalır.
    #[tokio::test]
    async fn manual_v6_needs_a_v6_socket() {
        use sv_net::limits::HandshakeGate;
        let net = sv_net::impair::simnet::SimNet::new();
        let id = || Identity::generate().unwrap();
        let (opts, gate) = (EndpointOptions::default(), || {
            HandshakeGate::new(Instant::now())
        });
        let s4 = |h: u8| net.bind(SocketAddr::from(([10, 0, 0, h], 47820)));
        let off = SvEndpoint::with_abstract_socket(s4(1), id(), opts, gate()).unwrap();
        let failed = SvEndpoint::with_abstract_sockets(s4(2), None, id(), opts, gate()).unwrap();
        let s6 = net.bind(sa("[2a02:e0::3]:47820"));
        let active =
            SvEndpoint::with_abstract_sockets(s4(3), Some(s6), id(), opts, gate()).unwrap();
        let src = CandidateSource::Fixed(vec![sa("192.168.1.5:47820")]);
        let extra = ["[2a02:e0::9]:57980", "203.0.113.7:6000"].map(|s| PeerAddr::new(sa(s)));
        let got = |ep: &SvEndpoint, extra: &[PeerAddr]| -> Vec<SocketAddr> {
            let l = endpoint_candidates(ep, &src, extra).unwrap();
            l.as_slice().iter().map(Candidate::socket_addr).collect()
        };
        for (ep, state) in [(&off, Ipv6State::Off), (&failed, Ipv6State::Unavailable)] {
            assert_eq!(ep.ipv6_state(), state);
            assert_eq!(got(ep, &extra[..1]), [sa("192.168.1.5:47820")], "{state:?}");
            assert_eq!(
                got(ep, &extra),
                ["203.0.113.7:6000", "192.168.1.5:47820"].map(sa),
                "{state:?}"
            );
        }
        assert_eq!(active.ipv6_state(), Ipv6State::Active);
        assert_eq!(
            got(&active, &extra[..1]),
            ["[2a02:e0::9]:57980", "192.168.1.5:47820"].map(sa)
        );
    }

    /// T024 (i): IPv6 kapalıyken yerel arayüzlerden toplanan liste hiç IPv6 taşımaz.
    #[test]
    fn auto_candidates_without_v6_socket_are_v4_only() {
        if let Ok(l) = invite_candidates(&CandidateSource::Auto, &[], 47820) {
            assert!(l.as_slice().iter().all(|c| c.socket_addr().is_ipv4()));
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
            // IPv6 aday (elle girilemez; kod/biçim katmanı yine taşır).
            PeerAddr::new(sa("[2001:db8::7]:5000")),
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

    // --- T012 gözlem erişimcileri -----------------------------------------------

    fn parts(words: [u16; 4], replaces: bool) -> SasParts {
        SasParts {
            words: SasWords::new(words).unwrap(),
            replaces_pinned: replaces,
            peer_confirmed: false,
            local: None,
        }
    }

    /// T006-D3: aynı bağlantı aynı nesli korur; kelime (ya da "yerini alır") değişince ve
    /// her yeni geçici bağlantıda (arada etkin değilken) nesil artar; etkin değilken
    /// kelimeler sıfırlanır ve `words_text` `None` döner.
    #[test]
    fn sas_epoch_follows_the_connection_not_the_event_queue() {
        let a = parts([1, 2, 3, 2047], false);
        let v0 = 0u64;
        let v1 = pack_sas(Some(a), v0);
        let s1 = SasView::unpack(v1);
        assert!(s1.active);
        assert_eq!(s1.epoch, 1);
        assert_eq!(s1.words, [1, 2, 3, 2047]);
        assert_eq!(s1.local, None);
        // Aynı bağlantı, onay ilerledi: nesil aynı.
        let mut a2 = a;
        a2.peer_confirmed = true;
        a2.local = Some(true);
        let s2 = SasView::unpack(pack_sas(Some(a2), v1));
        assert_eq!(s2.epoch, 1);
        assert!(s2.peer_confirmed);
        assert_eq!(s2.local, Some(true));
        // Başka kelimeler (yeni bağlantı, arada yayın kaçmış olsa da): yeni nesil.
        let v3 = pack_sas(Some(parts([1, 2, 3, 4], false)), v1);
        assert_eq!(SasView::unpack(v3).epoch, 2);
        // Yalnız "yerini alır" değişti: yeni nesil.
        let v4 = pack_sas(Some(parts([1, 2, 3, 4], true)), v3);
        assert_eq!(SasView::unpack(v4).epoch, 3);
        // Etkin değil: kelime yok, nesil kalır.
        let v5 = pack_sas(None, v4);
        let s5 = SasView::unpack(v5);
        assert!(!s5.active);
        assert_eq!(s5.epoch, 3);
        assert_eq!(s5.words, [0; 4]);
        assert!(s5.words_text().is_none());
        // Aynı kelimeler yeniden (yeni bağlantı): yine yeni nesil.
        let v6 = pack_sas(Some(parts([1, 2, 3, 4], true)), v5);
        assert_eq!(SasView::unpack(v6).epoch, 4);
        // Ret kararı ayrı kodlanır.
        let mut r = parts([5, 6, 7, 8], false);
        r.local = Some(false);
        assert_eq!(SasView::unpack(pack_sas(Some(r), v6)).local, Some(false));
        // Nesil 15 bitte sarar, diğer alanlara taşmaz.
        let top = SAS_EPOCH_MASK << SAS_EPOCH_SHIFT;
        let w = SasView::unpack(pack_sas(Some(parts([9, 9, 9, 9], false)), top));
        assert_eq!(w.epoch, 0);
        assert_eq!(w.words, [9; 4]);
    }

    /// Kelimeler `Debug`'da görünmez; metin `sas_word` ile aynıdır.
    #[test]
    fn sas_view_debug_is_redacted_and_text_matches_wordlist() {
        let v = SasView::unpack(pack_sas(Some(parts([0, 100, 1000, 2047], false)), 0));
        let words = v.words_text().unwrap();
        for (i, w) in [0u16, 100, 1000, 2047].iter().zip(words.iter()) {
            assert_eq!(sas_word(*i).as_deref(), Some(w.as_str()));
        }
        let dbg = format!("{v:?} {:?}", SasCell::default());
        for w in &words {
            assert!(!dbg.contains(w.as_str()), "{dbg}");
        }
        assert!(dbg.contains("REDACTED"), "{dbg}");
    }

    /// T012 ORTA-2: tel bitrate'i yalnız aynı bağlantının iki örneğinden hesaplanır. İlk örnek
    /// ve bağlantı değişiminden sonraki ilk örnek — yeni sayaçlar eskilerden büyük olsa bile —
    /// ölçüm değildir (`None`); sayaç geri giderse de `None`.
    #[test]
    fn wire_rate_needs_two_samples_of_the_same_link() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let t2 = t1 + Duration::from_secs(1);
        // İlk örnek.
        assert_eq!(wire_rates(None, (1, t0, 1_000, 2_000)), (None, None));
        // Aynı bağlantı: ölçülür.
        assert_eq!(
            wire_rates(Some((1, t0, 1_000, 2_000)), (1, t1, 2_000, 4_000)),
            (Some(8_000), Some(16_000))
        );
        // Bağlantı değişti, yeni sayaçlar eskilerden büyük: yine ilk örnek sayılır.
        assert_eq!(
            wire_rates(Some((1, t1, 2_000, 4_000)), (2, t2, 9_000, 9_000)),
            (None, None)
        );
        // Bağlantı değişti, sayaçlar küçük: `None` (eski davranış korunur).
        assert_eq!(
            wire_rates(Some((1, t1, 2_000, 4_000)), (2, t2, 10, 10)),
            (None, None)
        );
        // Aynı bağlantıda sayaç geri gitti: `None`.
        assert_eq!(
            wire_rates(Some((2, t1, 500, 500)), (2, t2, 400, 600)),
            (None, None)
        );
        // Yeni bağlantının ikinci örneği ölçülür.
        assert_eq!(
            wire_rates(Some((2, t1, 9_000, 9_000)), (2, t2, 10_000, 9_500)),
            (Some(8_000), Some(4_000))
        );
    }

    #[test]
    fn stats_bitrate_helper() {
        assert_eq!(bps(1_000, Duration::from_secs(1)), Some(8_000));
        assert_eq!(bps(500, Duration::from_millis(500)), Some(8_000));
        assert_eq!(bps(1, Duration::ZERO), None);
        assert_eq!(bps(u64::MAX, Duration::from_micros(1)), Some(u32::MAX));
    }

    fn t012_cfg() -> RuntimeConfig {
        let lo = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        RuntimeConfig {
            bind: lo,
            session: SessionConfig {
                allow_loopback_candidates: true,
                ..SessionConfig::default()
            },
            candidates: CandidateSource::Fixed(vec![lo]),
            tick: Duration::from_millis(10),
        }
    }

    fn t012_wait(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("beklenmedi: {what}");
    }

    /// Uçtan uca (yalnız loopback): geçici bağlantıda iki tarafın `sas_view`'ı etkin ve
    /// `SasPrompt` kelimeleriyle aynı; yerel onay görüntüye yansır; eşleşince etkinlik biter
    /// ve sabitlenmiş anahtar yayımlanır; görüşmede istatistik RTT ölçer (adres yok).
    #[test]
    fn sas_view_stats_and_keys_end_to_end_over_loopback() {
        use sv_secrets::memory::MemoryStore;
        let sa: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
        let sb: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
        let a = SessionHandle::start(t012_cfg(), sa, None, None).unwrap();
        let b = SessionHandle::start(t012_cfg(), sb, None, None).unwrap();
        assert!(!a.sas_view().active);
        t012_wait("eşleşme yok", || {
            matches!(a.pinned_peer_key(), Some(None))
        });
        assert!(a.command(SessionCommand::CreateRoom));
        let mut code = None;
        t012_wait("davet", || {
            while let Some(e) = a.try_event() {
                if let SessionEvent::InviteReady(c) = e {
                    code = Some(c);
                }
            }
            code.is_some()
        });
        assert!(b.command(SessionCommand::JoinWithInvite(code.take().unwrap())));
        let mut words_b = None;
        t012_wait("SAS istemi", || {
            while let Some(e) = b.try_event() {
                if let SessionEvent::SasPrompt { words, .. } = e {
                    words_b = Some(words);
                }
            }
            words_b.is_some() && a.sas_view().active && b.sas_view().active
        });
        let (va, vb) = (a.sas_view(), b.sas_view());
        assert_eq!(vb.words_text(), words_b);
        assert_eq!(
            va.words_text(),
            vb.words_text(),
            "iki uç aynı kelimeleri görür"
        );
        assert_eq!(va.local, None);
        let epoch = va.epoch;
        // Görüşme sürerken istatistik: RTT ölçülür (yalnız loopback, birkaç ms).
        t012_wait("istatistik", || {
            matches!(
                a.call_stats(),
                Some(Some(CallStatsView {
                    rtt_us: Some(_),
                    ..
                }))
            )
        });
        assert!(a.command(SessionCommand::ConfirmSas(true)));
        t012_wait("yerel onay görüntüde", || {
            a.sas_view().local == Some(true)
        });
        assert_eq!(a.sas_view().epoch, epoch, "aynı bağlantı, aynı nesil");
        t012_wait("eş onayı görüntüde", || b.sas_view().peer_confirmed);
        assert!(b.command(SessionCommand::ConfirmSas(true)));
        t012_wait("eşleşme", || {
            a.status().paired && b.status().paired && !a.sas_view().active
        });
        t012_wait("sabit anahtar", || {
            matches!(a.pinned_peer_key(), Some(Some(_)))
                && matches!(b.pinned_peer_key(), Some(Some(_)))
        });
        let ka = a.pinned_peer_key().flatten().unwrap();
        assert_eq!(ka.as_bytes(), b.local_key().as_bytes());
        assert!(a.take_dropped_notice().is_none());
        assert!(a.command(SessionCommand::HangUp));
        t012_wait("istatistik kalktı", || {
            matches!(a.call_stats(), Some(None))
        });
        a.shutdown();
        b.shutdown();
    }

    /// T012 ORTA-3 (T006-D3): olay kuyruğu ([`EVENT_QUEUE`]) dolu ve UI hiç boşaltmıyor.
    /// Atılan `Error` olayının iletisi `take_dropped_notice` ile alınır (bir kez), atılan olay
    /// sayacı artar; atılan `InviteReady`'nin kodu `take_dropped_code` ile alınır, `Debug`'ı
    /// redaktedir. Kuyruk gerçek `run_loop` üzerinden doldurulur (yalnız loopback).
    #[test]
    fn full_event_queue_keeps_error_notice_and_invite_code() {
        use sv_secrets::memory::MemoryStore;
        let st: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
        let a = SessionHandle::start(t012_cfg(), st, None, None).unwrap();
        let send = |c: fn() -> SessionCommand| {
            let end = Instant::now() + Duration::from_secs(10);
            while !a.command(c()) {
                assert!(Instant::now() < end, "komut kuyruğu boşalmadı");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        // Eşleşme yok: her `CallPairedPeer` bir `Error(NOT_PAIRED)` üretir. Kuyruk dolup ilk
        // olay atılana dek (UI hiç okumuyor).
        let mut sent = 0usize;
        while a.dropped_events() == 0 {
            send(|| SessionCommand::CallPairedPeer);
            sent += 1;
            assert!(sent < EVENT_QUEUE * 4, "kuyruk dolmadı");
            if sent >= EVENT_QUEUE {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(sent > EVENT_QUEUE - 8, "{sent}");
        // Kuyruk dolu kalır. Ayırt edici bir hata: bozuk davet.
        let want = join_error_text(&InviteCode::decode("bozuk").unwrap_err());
        assert_ne!(want, text::NOT_PAIRED);
        let before = a.dropped_events();
        send(|| SessionCommand::JoinWithInvite(SecretString::new("bozuk".into())));
        // Yuva son atılan iletiyi tutar; önce gelen dolgu iletileri (NOT_PAIRED) de hatadır.
        let mut got = None;
        t012_wait("atılan hata iletisi", || {
            match a.take_dropped_notice() {
                Some(n) if n.text == want => got = Some(n),
                Some(n) => assert_eq!(
                    n,
                    DroppedNotice {
                        text: text::NOT_PAIRED,
                        is_error: true
                    }
                ),
                None => {}
            }
            got.is_some()
        });
        assert_eq!(
            got,
            Some(DroppedNotice {
                text: want,
                is_error: true
            })
        );
        assert!(a.dropped_events() > before, "atılan olay sayılmadı");
        assert!(a.take_dropped_notice().is_none(), "ileti bir kez alınır");
        // Kuyruk hâlâ dolu: oda açılır, `State` ve `InviteReady` atılır. Oda kapanınca
        // (`State(Idle)` de atılır) yuvadaki eski kod düşer.
        assert!(a.take_dropped_code().is_none());
        let before = a.dropped_events();
        send(|| SessionCommand::CreateRoom);
        t012_wait("oda açık, davet atıldı", || {
            a.status().state == SessionState::Listening && a.dropped_events() >= before + 2
        });
        send(|| SessionCommand::CancelInvite);
        t012_wait("oda kapandı", || a.status().state == SessionState::Idle);
        assert!(
            a.take_dropped_code().is_none(),
            "kapanan odanın kodu yuvada kalmadı"
        );
        // Yeni oda: kod yuvadan alınır.
        let before = a.dropped_events();
        send(|| SessionCommand::CreateRoom);
        let mut code = None;
        t012_wait("atılan davet kodu", || {
            code = a.take_dropped_code();
            code.is_some()
        });
        assert_eq!(a.status().state, SessionState::Listening);
        assert!(
            a.dropped_events() >= before + 2,
            "State + InviteReady atıldı"
        );
        let Some(DroppedCode::Invite(c)) = code else {
            panic!("davet kodu beklenirdi");
        };
        assert!(InviteCode::decode(c.expose()).is_ok(), "geçerli davet kodu");
        let dbg = format!("{:?}", DroppedCode::Invite(c));
        assert_eq!(dbg, "DroppedCode::Invite([REDACTED])");
        assert!(a.take_dropped_code().is_none(), "kod bir kez alınır");
        a.shutdown();
    }
}
