//! quinn tabanlı `Transport`, datagram kuyrukları, kontrol stream'i. Sahibi: T004.
//!
//! ## Yapı
//! - [`SvEndpoint`]: tek UDP soketi; aynı anda sunucu (dinleme isteğe bağlı) ve istemci.
//!   T024: istenirse ([`SvEndpoint::bind_with_ipv6`]) yanında **yalnız-IPv6** ikinci soket ve
//!   ikinci `quinn` uç noktası; güven durumu, davet, kapı ve sayaçlar iki sokette ortaktır.
//!   İkinci soket yoksa her yol tek soketli davranışın aynısıdır.
//!   Dinlerken her `Incoming` [`HandshakeGate`]'ten geçer (doğrulanmamış adres → durumsuz
//!   Retry, kovadan bağımsız; doğrulanmış adres → token bucket, ≤4 bekleyen, kaynak öneki
//!   başına 1), TLS [`HANDSHAKE_DEADLINE`] içinde bitmelidir.
//! - Ön-yetki aşamasında bağlantı başına **thread ya da halka ayrılmaz** (D8): Hello [+ Auth]
//!   bitene kadar gelen datagramlar küçük bir boşaltma göreviyle sayılıp atılır; TX pompası
//!   ve SPSC halkaları yalnızca başarılı el sıkışmadan sonra kurulur.
//! - Arayan tarafta ret nedenleri ayrıştırılır (D3, [`classify_conn_error`]).
//! - TLS sonrası eşin anahtarı **yalnızca TLS oturumundan** alınır ve sınıflandırılır:
//!   sabitlenmiş → Hello; davet adayı → Hello + **Auth** (5 s, bağlantı başına tek deneme).
//! - [`QuicTransport`]: `sv_core::net::transport::Transport` uygulaması.
//!
//! ## Kontrol stream'i
//! Bağlantıyı başlatan taraf tek çift yönlü stream'i açar; iki taraf da önce `Hello` yollar
//! (sunucu, istemcinin `Hello`'sunu aldıktan sonra). TLS 1.3'te istemci, sunucunun istemci
//! sertifikasını reddetmesinden önce "bağlandı" görür (S1): bu yüzden **istemci, sunucunun
//! `Hello`'sunu (davet kipinde `AuthResult`'u) almadan bağlantıyı doğrulanmış saymaz**.
//! Çerçeve: 2 B uzunluk öneki + gövde (≤1 KiB); uzunluk **okumadan/bellek ayırmadan önce**
//! denetlenir; gövde sabit tampona okunur. El sıkışma sonrası `Hello`/`Auth`/`AuthResult`,
//! sabitlenmiş kipte ya da ikinci kez `SasConfirmed`, bilinmeyen tip → `ProtocolViolation`;
//! hız sınırı (20/s, patlama 40) aşımı → `RateLimited`.
//!
//! ## Ses datagramları (sıcak yol)
//! - TX: pipeline `try_send` → `rtrb` SPSC (önceden ayrılmış yuvalar; allocation/kilit/sistem
//!   çağrısı yok; dolu → yeni datagram `DroppedFull`). Tüketici ayrı bir OS thread'idir
//!   ("pompa"); her uyanışta kuyruğu boşaltır, [`TxQueuePolicy`] ile **doluluk ve yaşa göre
//!   en eskiyi atar** (T001-Y1), kalanı `Connection::send_datagram` ile verir (kilit ve
//!   `Bytes` ayırması pompa thread'inde, RT thread'inde değil). `send_datagram_wait`
//!   kullanılmaz. Pipeline (T005) frame başına en çok bir kez
//!   [`QuicTransport::tx_wake_signal`] (`unpark`) ile pompayı uyandırır: bu, CLAUDE.md
//!   "sıcak yolda sistem çağrısı yok" kuralına **kullanıcı onayıyla (2026-12-07) kabul edilen
//!   istisnadır** (ARCHITECTURE §2). Pompa ayrıca [`PUMP_POLL`] (2 ms) aralıkla yoklar
//!   (yedek yol).
//! - Yaş referansı (T001-Y1 / D6): üretici, kuyruk dolu olsa bile **denediği** son ses
//!   datagramının zaman damgasını bir atomiğe yazar; pompa yaşı bu değere göre de ölçer.
//!   Böylece pompa takılıp üretici `DroppedFull` alırken kuyrukta kalan eski frame'ler,
//!   pompa geri geldiğinde gönderilmez.
//! - RX: tokio görevi `read_datagram` → boyut/biçim denetimi → **medya kapısı kapalıysa at**
//!   (Auth/`Bağlı` öncesi) → `rtrb` SPSC (dolu → yeni datagram atılır, sayılır).

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bytes::Bytes;
use rustls::pki_types::CertificateDer;
use sv_core::error::TransportError;
use sv_core::net::control::{
    AuthResultCode, Capabilities, ControlMessage, FRAME_PREFIX_LEN, MAX_BODY_LEN, MAX_FRAME_LEN,
    body_len_from_prefix,
};
use sv_core::net::datagram::{
    DatagramHeader, DatagramKind, MAX_DATAGRAM_LEN, ReceiverReport, encode_receiver_report,
    parse_datagram,
};
use sv_core::net::transport::{
    DatagramChannels, DatagramReceiver, DatagramSender, PathStats, SendOutcome, Transport,
    TransportEvent,
};
use sv_core::net::{CloseCode, PROTOCOL_MAJOR, PROTOCOL_MINOR, limits};
use sv_core::redact::{LegId, PublicKey, SasWords, SessionId};
use sv_core::signal::WakeSignal;
use tokio::sync::mpsc;

use crate::auth::{compute_tag, pair_key};
use crate::error::NetError;
use crate::identity::{Identity, parse_ed25519_spki};
use crate::invite::{AuthDecision, HostInvite, InviteCode};

mod socket;
use crate::limits::{
    Admission, AuthSlot, GateStats, HANDSHAKE_DEADLINE, HandshakeGate, INVITE_AUTH_DEADLINE,
    control_rate_limiter,
};
pub use socket::DemuxSocket;

/// Arayan tarafın ret nedenlerini ayırır (D3). TLS düzeyindeki ret nedeni ayırt **edilemez**:
/// host bilinmeyen anahtarı daveti değerlendirmeden reddeder (bkz. [`NetError::RejectedByPeer`]).
///
/// | quinn | Sonuç |
/// |---|---|
/// | yerel TLS hatası (doğrulayıcımız host anahtarını reddetti) | [`NetError::PeerKeyMismatch`] |
/// | eşten TLS alarmı (`0x100..=0x1ff`) | [`NetError::RejectedByPeer`] |
/// | `CONNECTION_REFUSED` (bekleyen el sıkışma sınırı) | `AuthRejected(Busy)` |
/// | uygulama kapanışı `Busy` | `AuthRejected(Busy)` |
/// | uygulama kapanışı `AuthFailed` (TLS sonrası sınıflandırma reddi) | [`NetError::RejectedByPeer`] |
/// | uygulama kapanışı `AuthTimeout` vb. | `Closed(Some(kod))` |
/// | `TimedOut` (yanıt yok / ulaşılamıyor) | [`NetError::Timeout`] |
/// | QUIC sürüm uyuşmazlığı | [`NetError::VersionMismatch`] |
/// | diğer | [`NetError::ConnectFailed`] |
pub fn classify_conn_error(e: &quinn::ConnectionError) -> NetError {
    use quinn::ConnectionError as E;
    match e {
        E::ApplicationClosed(ac) => {
            let code = u32::try_from(ac.error_code.into_inner())
                .ok()
                .and_then(CloseCode::from_code);
            match code {
                Some(CloseCode::Busy) => NetError::AuthRejected(AuthResultCode::Busy),
                Some(CloseCode::AuthFailed) => NetError::RejectedByPeer,
                c => NetError::Closed(c),
            }
        }
        E::ConnectionClosed(cc) => {
            let c = u64::from(cc.error_code);
            if is_tls_alert(c) {
                NetError::RejectedByPeer
            } else if c == u64::from(quinn::TransportErrorCode::CONNECTION_REFUSED) {
                NetError::AuthRejected(AuthResultCode::Busy)
            } else {
                NetError::ConnectFailed
            }
        }
        E::TransportError(te) if is_tls_alert(u64::from(te.code)) => NetError::PeerKeyMismatch,
        E::TimedOut => NetError::Timeout,
        E::VersionMismatch => NetError::VersionMismatch,
        _ => NetError::ConnectFailed,
    }
}

/// QUIC'te TLS alarmları `0x100 + alarm` koduyla taşınır (RFC 9001 §4.8).
fn is_tls_alert(code: u64) -> bool {
    (0x100..=0x1ff).contains(&code)
}

/// El sıkışma sonrası genel hatayı (stream kapandı vb.) bağlantının kapanış nedeniyle
/// netleştirir. Yerel kapanıştan **önce** çağrılmalıdır.
fn refine_error(conn: &quinn::Connection, e: NetError) -> NetError {
    match e {
        NetError::Closed(None) | NetError::ConnectFailed => match conn.close_reason() {
            Some(r) => classify_conn_error(&r),
            None => e,
        },
        other => other,
    }
}

/// Arama türü.
#[derive(Clone, Copy)]
enum DialKind<'a> {
    /// Sabitlenmiş eş (Auth yok).
    Pinned,
    /// Davetle katılım: Auth'u biz göndeririz.
    Join(&'a InviteCode),
    /// İki yönlü davet, host → katılımcı: Auth'u katılımcı (sunucu rolünde) gönderir.
    HostToJoiner,
}

/// Arama yarıda bırakılırsa bağlantıyı `Busy` koduyla kapatır (quinn düşürmede 0 = `Normal`
/// kullanır; eş bunu "karşı taraf kapattı" sanardı — T006-D1).
struct CloseGuard(Option<quinn::Connection>);

impl CloseGuard {
    /// Arama sonuçlandı: kapanışı çağıran üstlenir.
    fn defuse(&mut self) {
        self.0 = None;
    }
}

impl Drop for CloseGuard {
    fn drop(&mut self) {
        if let Some(c) = self.0.take() {
            c.close(varint(CloseCode::Busy), b"");
        }
    }
}

/// Ön-yetki datagram boşaltıcısı (D8): halka/thread ayırmadan sayar ve atar.
struct PreAuthDrain {
    task: tokio::task::JoinHandle<()>,
    count: Arc<AtomicU64>,
}

impl PreAuthDrain {
    fn start(conn: &quinn::Connection) -> Self {
        let count = Arc::new(AtomicU64::new(0));
        let c = count.clone();
        let conn = conn.clone();
        let task = tokio::spawn(async move {
            while conn.read_datagram().await.is_ok() {
                c.fetch_add(1, Ordering::Relaxed);
            }
        });
        Self { task, count }
    }

    fn finish(self) -> u64 {
        self.task.abort();
        self.count.load(Ordering::Relaxed)
    }
}

impl Drop for PreAuthDrain {
    fn drop(&mut self) {
        self.task.abort();
    }
}
use crate::tls;
use crate::verifier::{PeerClass, ServerTrust, keys_equal};

/// TX kuyruğu politikası (tüketici tarafı; ARCHITECTURE §2 taşma sözleşmesi + T001-Y1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxQueuePolicy {
    /// SPSC kuyruk kapasitesi (yuva).
    pub capacity: usize,
    /// Tüketicinin bir uyanışta gönderdiği en çok datagram; fazlası **en eskiden** atılır.
    pub target_depth: usize,
    /// Kuyruktaki en yeni ses datagramından bu kadar (48 kHz örnek) eski olanlar atılır.
    pub max_age_samples: u32,
}

impl Default for TxQueuePolicy {
    fn default() -> Self {
        Self {
            capacity: 8,
            target_depth: 3,
            // 60 ms = 3 frame.
            max_age_samples: 48 * 60,
        }
    }
}

impl TxQueuePolicy {
    /// Bir uyanışta boşaltılan, eskiden yeniye sıralı `n` datagram için baştan atılacak sayı.
    /// `timestamps[i]` ses datagramının 48 kHz zaman damgası (ses değilse `None`).
    /// Yaş, kuyruktaki en yeni ses damgasına göre sarmalı (wrapping) farkla ölçülür; böylece
    /// RT üreticisi saat okumaz.
    pub fn drop_count(&self, timestamps: &[Option<u32>]) -> usize {
        self.drop_count_with_reference(timestamps, None)
    }

    /// [`Self::drop_count`]; `reference` üreticinin **denediği** son ses damgasıdır (kuyruk
    /// dolu olduğu için atılmış olsa da). Kuyruktakilerden daha yeniyse yaş ona göre ölçülür.
    /// Referans kuyruktaki en yeniden [`MAX_REFERENCE_LEAD_SAMPLES`]'ten (5 s) fazla öndeyse
    /// pompa o kadar süre durmuştur: kuyruktaki **her şey** bayattır ve tamamı atılır (N-2).
    /// Geride (sarmalı farkın i32 yorumu negatif) referans yok sayılır.
    pub fn drop_count_with_reference(
        &self,
        timestamps: &[Option<u32>],
        reference: Option<u32>,
    ) -> usize {
        let n = timestamps.len();
        let by_depth = n.saturating_sub(self.target_depth.max(1));
        let queued_newest = timestamps.iter().rev().find_map(|t| *t);
        let newest = match (queued_newest, reference) {
            (Some(q), Some(r)) => {
                let lead = r.wrapping_sub(q);
                if !i32::try_from(lead).is_ok_and(|l| l > 0) {
                    Some(q)
                } else if lead > MAX_REFERENCE_LEAD_SAMPLES {
                    // N-2: pompa > 5 s durdu; kuyruktaki bütün ses bayat.
                    return n;
                } else {
                    Some(r)
                }
            }
            (q, _) => q,
        };
        let by_age = match newest {
            None => 0,
            Some(newest) => timestamps
                .iter()
                .take_while(|t| match t {
                    // Sarmalı fark; i32 yorumu ±12 saatlik pencereyi doğru sıralar.
                    Some(ts) => {
                        let age = newest.wrapping_sub(*ts);
                        i32::try_from(age).is_ok_and(|a| a > 0) && age > self.max_age_samples
                    }
                    None => false,
                })
                .count(),
        };
        by_depth.max(by_age)
    }
}

/// Yaş referansının kuyruktaki en yeni damgadan en çok önde olabileceği süre (5 s, 48 kHz).
pub const MAX_REFERENCE_LEAD_SAMPLES: u32 = 48_000 * 5;

/// Uç nokta seçenekleri.
#[derive(Debug, Clone, Copy)]
pub struct EndpointOptions {
    /// Gönderim tamponu hesabında azami ses bitrate'i (bps).
    pub max_audio_bitrate_bps: u32,
    /// `Hello`'da bildirilen yetenekler.
    pub capabilities: Capabilities,
    /// TX kuyruğu politikası.
    pub tx_queue: TxQueuePolicy,
    /// RX kuyruğu kapasitesi (yuva).
    pub rx_queue_capacity: usize,
    /// QUIC keep-alive aralığı (varsayılan [`limits::KEEPALIVE_INTERVAL_MS`]). Yalnız testler
    /// kısaltır (yol ölümünü hızlı görmek için).
    pub keepalive: Duration,
    /// QUIC boşta zaman aşımı (varsayılan [`limits::IDLE_TIMEOUT_MS`]); `keepalive`'dan büyük
    /// olmalı.
    pub idle_timeout: Duration,
}

impl Default for EndpointOptions {
    fn default() -> Self {
        Self {
            max_audio_bitrate_bps: tls::DEFAULT_MAX_AUDIO_BITRATE_BPS,
            capabilities: Capabilities::RECEIVER_REPORT
                .union(Capabilities::KEEP_LEG)
                .union(Capabilities::RING),
            tx_queue: TxQueuePolicy::default(),
            rx_queue_capacity: 16,
            keepalive: Duration::from_millis(u64::from(limits::KEEPALIVE_INTERVAL_MS)),
            idle_timeout: Duration::from_millis(u64::from(limits::IDLE_TIMEOUT_MS)),
        }
    }
}

/// Kabul edilen bağlantının türü.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnMode {
    /// Sabitlenmiş eş (Auth yok).
    Pinned,
    /// Davet kipi: Auth geçti; eş **geçici** (SAS onayı T006).
    Invited {
        /// Oturum kimliği (SAS bağlamı).
        session_id: SessionId,
        /// Daveti bu bağlantı mı bağladı (aksi halde aynı anahtarın ikinci bacağı).
        first_use: bool,
    },
}

/// Dinleyen tarafta kabul edilen bağlantı.
#[derive(Debug)]
pub struct Accepted {
    /// Transport.
    pub transport: QuicTransport,
}

/// El sıkışma sonuçlarının tanılama sayaçları (adres içermez).
#[derive(Debug, Default)]
pub struct AcceptStats {
    /// TLS el sıkışması süresinde bitmedi ya da başarısız oldu.
    pub handshake_failed: AtomicU64,
    /// Hello/Auth aşaması başarısız (zaman aşımı, ihlal, ret).
    pub auth_failed: AtomicU64,
    /// Kabul edilip teslim edilen bağlantı.
    pub delivered: AtomicU64,
    /// Teslim kuyruğu dolu olduğu için `Busy` ile kapatılan.
    pub busy: AtomicU64,
}

struct EndpointShared {
    identity: Identity,
    trust: Arc<ServerTrust>,
    gate: HandshakeGate,
    transport_cfg: Arc<quinn::TransportConfig>,
    opts: EndpointOptions,
    stats: AcceptStats,
}

/// IPv6 soketinin durumu (T024; adres taşımaz).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Ipv6State {
    /// İstenmedi: IPv6 soketi açılmaya çalışılmadı.
    #[default]
    Off,
    /// İstendi ama açılamadı; IPv4 etkilenmeden sürer.
    Unavailable,
    /// Açık.
    Active,
}

/// Yalnız-IPv6 ikinci bacak (T024): kendi soketi, `quinn` uç noktası ve kabul döngüsü.
struct V6Leg {
    endpoint: quinn::Endpoint,
    demux: Arc<socket::DemuxSocket>,
    accept_task: tokio::task::JoinHandle<()>,
}

/// QUIC uç noktası: bir UDP soketi ve isteğe bağlı yalnız-IPv6 ikinci soket (T024).
pub struct SvEndpoint {
    endpoint: quinn::Endpoint,
    shared: Arc<EndpointShared>,
    server_config: quinn::ServerConfig,
    accepted: tokio::sync::Mutex<mpsc::Receiver<QuicTransport>>,
    accept_task: tokio::task::JoinHandle<()>,
    /// IPv6 bacağı eklenirken kullanılır; zayıf olduğu için kabul döngüleri bitince kuyruk
    /// eskisi gibi kapanır ([`NetError::EndpointClosed`]).
    accept_tx: mpsc::WeakSender<QuicTransport>,
    demux: Arc<socket::DemuxSocket>,
    /// T024: isteğe bağlı IPv6 bacağı.
    v6: Option<V6Leg>,
    ipv6_state: Ipv6State,
    /// Yalnız testler: STUN eşlemesi olarak geri döngü adresini kabul et (yerel sahte
    /// sunucu). Ürün yolunda her zaman `false`; ayarlayıcı yalnız `debug_assertions` ile
    /// derlenir.
    stun_allow_loopback: AtomicBool,
}

impl core::fmt::Debug for SvEndpoint {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SvEndpoint")
    }
}

impl Drop for SvEndpoint {
    fn drop(&mut self) {
        self.accept_task.abort();
        self.endpoint
            .close(quinn::VarInt::from_u32(CloseCode::Normal.code()), b"");
        if let Some(v6) = &self.v6 {
            v6.accept_task.abort();
            v6.endpoint
                .close(quinn::VarInt::from_u32(CloseCode::Normal.code()), b"");
        }
    }
}

fn io_err(e: &std::io::Error) -> NetError {
    NetError::Io(e.kind())
}

/// Yalnız-IPv6 (`IPV6_V6ONLY = 1`) UDP soketi: IPv4 trafiği hiç bu sokete düşmez ve aynı port
/// numarası IPv4 soketiyle çakışmaz (T024).
fn bind_v6_only(ip: Ipv6Addr, port: u16) -> std::io::Result<std::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_only_v6(true)?;
    s.bind(&SocketAddr::new(IpAddr::V6(ip), port).into())?;
    Ok(s.into())
}

/// IPv4 bağlama adresinin IPv6 karşılığı: belirtilmemiş → `::`, geri döngü → `::1`. Belirli bir
/// IPv4 arayüzüne bağlanıldıysa karşılığı yoktur (`None`): istenenden geniş dinlenmez.
fn v6_counterpart(v4: SocketAddr) -> Option<Ipv6Addr> {
    match v4.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Some(Ipv6Addr::UNSPECIFIED),
        IpAddr::V4(ip) if ip.is_loopback() => Some(Ipv6Addr::LOCALHOST),
        _ => None,
    }
}

/// Hedef gerçekten IPv6 mı (IPv4-eşlemeli değil).
fn is_native_v6(addr: SocketAddr) -> bool {
    matches!(addr, SocketAddr::V6(a) if a.ip().to_ipv4_mapped().is_none())
}

/// Soyut soketi [`socket::DemuxSocket`] ile sarıp `quinn` uç noktası kurar (dinlemez).
fn quinn_endpoint(
    inner: Arc<dyn quinn::AsyncUdpSocket>,
) -> Result<(quinn::Endpoint, Arc<socket::DemuxSocket>), NetError> {
    let demux = Arc::new(socket::DemuxSocket::new(inner));
    let endpoint = quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        None,
        demux.clone(),
        Arc::new(quinn::TokioRuntime),
    )
    .map_err(|e| io_err(&e))?;
    Ok((endpoint, demux))
}

fn varint(code: CloseCode) -> quinn::VarInt {
    quinn::VarInt::from_u32(code.code())
}

/// Eşin Ed25519 anahtarı — **yalnızca** TLS oturumundan (RFC 7250 SPKI).
pub fn peer_key_from_tls(conn: &quinn::Connection) -> Option<PublicKey> {
    let any = conn.peer_identity()?;
    let certs = any.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    parse_ed25519_spki(certs.first()?.as_ref())
}

impl SvEndpoint {
    /// Soketi bağlar (tokio çalışma zamanı içinde çağrılmalı). Başlangıçta **dinlemez**
    /// ([`Self::set_listening`]); kalıcı dinleyici yok (ADR-002).
    pub fn bind(
        addr: SocketAddr,
        identity: Identity,
        opts: EndpointOptions,
    ) -> Result<Self, NetError> {
        let socket = std::net::UdpSocket::bind(addr).map_err(|e| io_err(&e))?;
        Self::with_socket(socket, identity, opts, HandshakeGate::new(Instant::now()))
    }

    /// [`Self::bind`] + isteğe bağlı yalnız-IPv6 ikinci soket (T024). `addr` IPv4'tür ve
    /// [`Self::bind`] gibi bağlanır (hatası aynen döner). IPv6 soketi IPv4'ün aldığı **aynı port
    /// numarasında** açılmaya çalışılır; açılamazsa hata dönmez, IPv4 olduğu gibi sürer
    /// ([`Self::ipv6_state`] = [`Ipv6State::Unavailable`]).
    pub fn bind_with_ipv6(
        addr: SocketAddr,
        identity: Identity,
        opts: EndpointOptions,
    ) -> Result<Self, NetError> {
        let _ = tokio::runtime::Handle::try_current().map_err(|_| NetError::Config)?;
        let socket = std::net::UdpSocket::bind(addr).map_err(|e| io_err(&e))?;
        let local = socket.local_addr().map_err(|e| io_err(&e))?;
        let wrap = |s| quinn::Runtime::wrap_udp_socket(&quinn::TokioRuntime, s);
        let v4 = wrap(socket).map_err(|e| io_err(&e))?;
        let v6 =
            v6_counterpart(local).and_then(|ip| bind_v6_only(ip, local.port()).and_then(wrap).ok());
        Self::with_abstract_sockets(v4, v6, identity, opts, HandshakeGate::new(Instant::now()))
    }

    /// Verilen soket ve kapıyla (testler: farklı kapı hızı).
    pub fn with_socket(
        socket: std::net::UdpSocket,
        identity: Identity,
        opts: EndpointOptions,
        gate: HandshakeGate,
    ) -> Result<Self, NetError> {
        let _ = tokio::runtime::Handle::try_current().map_err(|_| NetError::Config)?;
        let wrapped = quinn::Runtime::wrap_udp_socket(&quinn::TokioRuntime, socket)
            .map_err(|e| io_err(&e))?;
        Self::with_abstract_socket(wrapped, identity, opts, gate)
    }

    /// Soyut soketle (testler: süreç içi sanal ağ [`crate::impair::simnet`]; ürün:
    /// [`Self::with_socket`]). Soket her durumda [`socket::DemuxSocket`] ile sarılır: STUN
    /// yanıtları (yalnız bekleyen bir sorgu varken) QUIC'ten ayrılır; böylece STUN sorgusu
    /// QUIC ile **aynı UDP soketinden** çıkar (NAT eşlemesi aynıdır).
    pub fn with_abstract_socket(
        inner: Arc<dyn quinn::AsyncUdpSocket>,
        identity: Identity,
        opts: EndpointOptions,
        gate: HandshakeGate,
    ) -> Result<Self, NetError> {
        Self::build(inner, identity, opts, gate)
    }

    /// [`Self::with_abstract_socket`] + IPv6 bacağı istenmiş uç nokta (T024). `v6 = None`: soket
    /// açılamadı ([`Ipv6State::Unavailable`]). IPv6 bacağının kurulamaması hata değildir.
    pub fn with_abstract_sockets(
        v4: Arc<dyn quinn::AsyncUdpSocket>,
        v6: Option<Arc<dyn quinn::AsyncUdpSocket>>,
        identity: Identity,
        opts: EndpointOptions,
        gate: HandshakeGate,
    ) -> Result<Self, NetError> {
        let mut ep = Self::build(v4, identity, opts, gate)?;
        ep.ipv6_state = Ipv6State::Unavailable;
        if let Some(s) = v6 {
            ep.attach_ipv6(s);
        }
        Ok(ep)
    }

    /// IPv6 bacağını ekler: aynı [`EndpointShared`] (güven, davet, kapı, sayaçlar) ve aynı kabul
    /// kuyruğu. Kurulamazsa uç nokta tek soketli kalır.
    fn attach_ipv6(&mut self, inner: Arc<dyn quinn::AsyncUdpSocket>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let Some(tx) = self.accept_tx.upgrade() else {
            return;
        };
        let Ok((endpoint, demux)) = quinn_endpoint(inner) else {
            return;
        };
        let accept_task = handle.spawn(accept_loop(endpoint.clone(), self.shared.clone(), tx));
        self.v6 = Some(V6Leg {
            endpoint,
            demux,
            accept_task,
        });
        self.ipv6_state = Ipv6State::Active;
    }

    fn build(
        inner: Arc<dyn quinn::AsyncUdpSocket>,
        identity: Identity,
        opts: EndpointOptions,
        gate: HandshakeGate,
    ) -> Result<Self, NetError> {
        let handle = tokio::runtime::Handle::try_current().map_err(|_| NetError::Config)?;
        let trust = Arc::new(ServerTrust::new());
        let transport_cfg = Arc::new(tls::transport_config_with(
            opts.max_audio_bitrate_bps,
            opts.keepalive,
            opts.idle_timeout,
        )?);
        let server_crypto = tls::server_crypto(&identity, trust.clone())?;
        let server_config = tls::quinn_server(server_crypto, transport_cfg.clone())?;
        let (endpoint, demux) = quinn_endpoint(inner)?;
        let shared = Arc::new(EndpointShared {
            identity,
            trust,
            gate,
            transport_cfg,
            opts,
            stats: AcceptStats::default(),
        });
        let (tx, rx) = mpsc::channel(4);
        let accept_tx = tx.downgrade();
        let accept_task = handle.spawn(accept_loop(endpoint.clone(), shared.clone(), tx));
        Ok(Self {
            endpoint,
            shared,
            server_config,
            accepted: tokio::sync::Mutex::new(rx),
            accept_task,
            accept_tx,
            demux,
            v6: None,
            ipv6_state: Ipv6State::Off,
            stun_allow_loopback: AtomicBool::new(false),
        })
    }

    /// Yalnız testler: yerel sahte STUN sunucusunun döndürdüğü geri döngü eşlemesini kabul et.
    /// Özel/bağlantı-yerel adresler yine reddedilir. Sürüm derlemesinde yoktur.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn allow_loopback_stun_for_tests(&self) {
        self.stun_allow_loopback.store(true, Ordering::Relaxed);
    }

    /// Yerel adres (yalnızca yerel kullanım; loglanmaz). IPv6 bacağı olsa da birincil (IPv4)
    /// soketinki; STUN bu sokette kalır.
    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.endpoint.local_addr().map_err(|e| io_err(&e))
    }

    /// IPv6 soketinin durumu (T024).
    pub const fn ipv6_state(&self) -> Ipv6State {
        self.ipv6_state
    }

    /// IPv6 soketi açık mı.
    pub const fn has_ipv6(&self) -> bool {
        self.v6.is_some()
    }

    /// IPv6 soketinin portu (soket yoksa `None`).
    pub fn ipv6_port(&self) -> Option<u16> {
        let v6 = self.v6.as_ref()?;
        v6.endpoint.local_addr().ok().map(|a| a.port())
    }

    /// `addr`'in gideceği uç nokta ve soket: gerçek IPv6 hedefi, bacak varsa IPv6 bacağından;
    /// kalan her şey birincil soketten (bacak yokken IPv6 hedefi `quinn` reddeder).
    fn route(&self, addr: SocketAddr) -> (&quinn::Endpoint, &socket::DemuxSocket) {
        match &self.v6 {
            Some(v6) if is_native_v6(addr) => (&v6.endpoint, &v6.demux),
            _ => (&self.endpoint, &self.demux),
        }
    }

    /// Yerel açık anahtar.
    pub fn public_key(&self) -> PublicKey {
        self.shared.identity.public_key()
    }

    /// Sunucu tarafı güven durumu (sabitlenmiş eş, etkin davet).
    pub fn trust(&self) -> &Arc<ServerTrust> {
        &self.shared.trust
    }

    /// Kapı istatistikleri.
    pub fn gate_stats(&self) -> GateStats {
        self.shared.gate.stats()
    }

    /// Kabul aşaması sayaçları.
    pub fn accept_stats(&self) -> &AcceptStats {
        &self.shared.stats
    }

    /// Açık QUIC bağlantısı sayısı (el sıkışmadakiler dahil).
    pub fn open_connections(&self) -> usize {
        let v6 = self
            .v6
            .as_ref()
            .map_or(0, |l| l.endpoint.open_connections());
        self.endpoint.open_connections().saturating_add(v6)
    }

    /// Dinlemeyi açar/kapatır (oda açıkken, görüşmede ya da yeniden bağlanma penceresinde).
    pub fn set_listening(&self, on: bool) {
        self.endpoint
            .set_server_config(on.then(|| self.server_config.clone()));
        if let Some(v6) = &self.v6 {
            v6.endpoint
                .set_server_config(on.then(|| self.server_config.clone()));
        }
    }

    /// Sabitlenmiş eşi ayarlar ("eşi unut" → `None`). Etkin görüşmeyi sonlandırmak oturum
    /// katmanının işidir.
    pub fn set_pinned_peer(&self, key: Option<PublicKey>) {
        self.shared.trust.set_pinned(key);
    }

    /// Yeni davetle hosting: davet oluşturur, bilinmeyen anahtarları (davet açıkken) kabul
    /// eder ve dinlemeyi açar. Önceki davetin yerini alır.
    pub fn host_invite(
        &self,
        candidates: sv_core::net::control::CandidateList,
        ttl: Duration,
    ) -> Result<(Arc<HostInvite>, InviteCode), NetError> {
        let now_unix = unix_now();
        let (host, code) =
            HostInvite::create(self.public_key(), candidates, ttl, now_unix, Instant::now())?;
        let host = Arc::new(host);
        self.shared.trust.set_invite(Some(host.clone()));
        self.set_listening(true);
        Ok((host, code))
    }

    /// Etkin daveti iptal eder.
    pub fn revoke_invite(&self) {
        if let Some(i) = self.shared.trust.invite() {
            i.revoke();
        }
        self.shared.trust.set_invite(None);
    }

    /// Sıradaki kabul edilmiş (TLS + Hello [+ Auth] geçmiş) bağlantı.
    pub async fn accept(&self) -> Result<Accepted, NetError> {
        let mut rx = self.accepted.lock().await;
        match rx.recv().await {
            Some(transport) => Ok(Accepted { transport }),
            None => Err(NetError::EndpointClosed),
        }
    }

    async fn connect(
        &self,
        addr: SocketAddr,
        expected: PublicKey,
    ) -> Result<quinn::Connection, NetError> {
        let crypto = tls::client_crypto(&self.shared.identity, expected)?;
        let cfg = tls::quinn_client(crypto, self.shared.transport_cfg.clone())?;
        let connecting = self
            .route(addr)
            .0
            .connect_with(cfg, addr, tls::SERVER_NAME)
            .map_err(|_| NetError::ConnectFailed)?;
        let conn = match tokio::time::timeout(
            Duration::from_millis(u64::from(limits::AUTH_TIMEOUT_MS)),
            connecting,
        )
        .await
        {
            Err(_) => return Err(NetError::Timeout),
            Ok(Err(e)) => return Err(classify_conn_error(&e)),
            Ok(Ok(c)) => c,
        };
        // Savunma derinliği: doğrulayıcı zaten sabitledi.
        match peer_key_from_tls(&conn) {
            Some(k) if keys_equal(&k, &expected) => Ok(conn),
            _ => {
                conn.close(varint(CloseCode::ProtocolViolation), b"");
                Err(NetError::PeerKeyMismatch)
            }
        }
    }

    /// Ortak arama: TLS → Hello [+ Auth] → (yalnızca başarıda) bağlantı çekirdeği.
    ///
    /// Arama görevi yarıda bırakılırsa (iptal) bağlantı [`CloseGuard`] ile `Busy` koduyla
    /// kapanır: quinn'in düşürmede kullandığı 0 kodu (`Normal`) eşte "karşı taraf kapattı"
    /// görünürdü (T006-D1).
    async fn dial(
        &self,
        addr: SocketAddr,
        peer: PublicKey,
        how: DialKind<'_>,
    ) -> Result<QuicTransport, NetError> {
        let conn = self.connect(addr, peer).await?;
        let mut guard = CloseGuard(Some(conn.clone()));
        let drain = PreAuthDrain::start(&conn);
        let hs =
            tokio::time::timeout(
                Duration::from_millis(u64::from(limits::AUTH_TIMEOUT_MS)),
                async {
                    match how {
                        DialKind::Pinned => client_handshake(&conn, &self.shared, None)
                            .await
                            .map(|(s, r, c)| (s, r, c, ConnMode::Pinned)),
                        DialKind::Join(i) => client_handshake(&conn, &self.shared, Some(i))
                            .await
                            .map(|(s, r, c)| {
                                let mode = ConnMode::Invited {
                                    session_id: *i.session_id(),
                                    first_use: true,
                                };
                                (s, r, c, mode)
                            }),
                        DialKind::HostToJoiner => {
                            client_handshake_host(&conn, &self.shared, &peer).await
                        }
                    }
                },
            )
            .await
            .map_err(|_| NetError::Timeout)
            .and_then(|r| r);
        guard.defuse();
        match hs {
            Ok((send, recv, caps, mode)) => {
                let pre = drain.finish();
                let core = match ConnCore::start(conn.clone(), &self.shared.opts, pre) {
                    Ok(c) => c,
                    Err(e) => {
                        conn.close(varint(CloseCode::ProtocolViolation), b"");
                        return Err(e);
                    }
                };
                let invite_host = matches!(how, DialKind::HostToJoiner);
                let local = self.shared.opts.capabilities;
                let mut t =
                    QuicTransport::finish(core, peer, mode, send, recv, (caps, local), true);
                t.invite_host = invite_host;
                Ok(t)
            }
            Err(e) => {
                drop(drain);
                // TLS 1.3'te istemci, host istemci anahtarını reddetmeden önce "bağlandı"
                // görebilir (S1); ret ilk stream işleminde görünür → kapanış nedeninden ayır.
                let e = refine_error(&conn, e);
                let code = match e {
                    NetError::AuthRejected(_) => CloseCode::AuthFailed,
                    NetError::VersionMismatch => CloseCode::VersionMismatch,
                    _ => CloseCode::ProtocolViolation,
                };
                conn.close(varint(code), b"");
                Err(e)
            }
        }
    }

    /// Sabitlenmiş eşi arar (Auth yok; iki yönde TLS sabitlemesi). Sunucunun `Hello`'su
    /// gelmeden başarılı sayılmaz.
    pub async fn dial_pinned(
        &self,
        addr: SocketAddr,
        peer: PublicKey,
    ) -> Result<QuicTransport, NetError> {
        self.dial(addr, peer, DialKind::Pinned).await
    }

    /// Davetle katılır: host anahtarı davetten sabitlenir, `Auth` gönderilir, `AuthResult`
    /// beklenir. Hatalar (D3):
    /// - yerel süre dolmuş → [`NetError::InviteExpired`] (ağa çıkılmaz);
    /// - adreste başka anahtar → [`NetError::PeerKeyMismatch`];
    /// - yanıt yok → [`NetError::Timeout`];
    /// - host meşgul (yuva/kuyruk dolu) → `AuthRejected(Busy)`;
    /// - Auth süresinde bitmedi → `Closed(Some(AuthTimeout))` ya da [`NetError::Timeout`];
    /// - host daveti değerlendirdi ve reddetti → `AuthRejected(InviteAlreadyUsed |
    ///   InviteExpired | InviteRevoked | AuthFailed)`;
    /// - host anahtarımızı TLS'te reddetti → [`NetError::RejectedByPeer`]: davet host'ta artık
    ///   açık değil; kullanılmış (+ pencere dolmuş) / süresi dolmuş / iptal / yeniden başlatma
    ///   **ayırt edilemez**.
    pub async fn dial_invite(
        &self,
        addr: SocketAddr,
        invite: &InviteCode,
    ) -> Result<QuicTransport, NetError> {
        invite.check_expiry(unix_now())?;
        self.dial(addr, invite.host_public_key(), DialKind::Join(invite))
            .await
    }

    /// İki yönlü davet, host tarafı: yanıt kodundaki katılımcıyı arar (T010). Katılımcının
    /// anahtarı istemci rolünde sabitlenir; katılımcı (sunucu rolünde) Auth'u gönderir, host
    /// etkin davetle doğrular ([`HostInvite::authorize`]: N7 bağlama burada da geçerli) ve
    /// `AuthResult` yazar. Etkin davet yoksa ya da yanıt kabul edilmemişse ağa çıkılmaz.
    pub async fn dial_joiner(
        &self,
        addr: SocketAddr,
        joiner: PublicKey,
    ) -> Result<QuicTransport, NetError> {
        match self.shared.trust.invite() {
            Some(i) if i.expected_joiner().is_some_and(|k| keys_equal(&k, &joiner)) => {}
            _ => return Err(NetError::InvalidResponse),
        }
        self.dial(addr, joiner, DialKind::HostToJoiner).await
    }

    /// İki yönlü davet: yanıt kodunu etkin davete karşı doğrular ve kabul eder. Başarıda
    /// katılımcının anahtarı ve adayları döner; bundan sonra sunucu rolünde yalnız o anahtar
    /// kabul edilir. Etkin davet yoksa [`NetError::InviteExpired`].
    pub fn accept_response(
        &self,
        resp: &crate::invite::ResponseCode,
    ) -> Result<(PublicKey, sv_core::net::control::CandidateList), NetError> {
        let Some(invite) = self.shared.trust.invite() else {
            return Err(NetError::InviteExpired);
        };
        invite.accept_response(resp, Instant::now())?;
        Ok((resp.joiner_public_key(), *resp.candidates()))
    }

    /// Katılımcı rolü (iki yönlü davet): host'un bu davetle bizi araması kabul edilir
    /// (sunucu rolünde yalnız davetteki host anahtarı). `None` rolü kapatır.
    pub fn set_joining(&self, invite: Option<Arc<InviteCode>>) {
        self.shared.trust.set_joining(invite);
    }

    /// QUIC dışı gönderilen datagram sayısı: STUN istekleri ve hazır bekleme yoklamaları
    /// (T016-B). STUN ve hazır bekleme kapalıyken 0 kalır (test kanıtı).
    pub fn raw_datagrams_sent(&self) -> u64 {
        let v6 = self.v6.as_ref().map_or(0, |l| l.demux.raw_sent());
        self.demux.raw_sent().saturating_add(v6)
    }

    /// T016-B hazır bekleme yoklaması: QUIC ile **aynı UDP soketinden** `addr`'e tek, 20 baytlık
    /// STUN Binding isteği biçiminde datagram (geçerli başlık, rastgele işlem kimliği, öznitelik
    /// yok; [`PROBE_LEN`]). Amaç yalnız kendi NAT eşlememizi eşe doğru açık tutmaktır; yanıt
    /// beklenmez ve işlenmez (işlem kaydı yapılmaz: gelen bir yanıt QUIC'e düşer ve atılır).
    /// Karşıdaki SefaVoice ucu bunu sessizce atar: quinn 20 baytlık, sabit biti sıfır kısa
    /// başlıklı paketi bilinmeyen bağlantı kimliği ile atar ve durumsuz sıfırlama için en az
    /// 22 bayt ister (`tests/probe.rs`). Adres loglanmaz. Sayaç: [`Self::raw_datagrams_sent`].
    pub fn send_probe(&self, addr: SocketAddr) -> Result<(), NetError> {
        use crate::discovery::stun::encode_binding_request;
        use ring::rand::SecureRandom;
        let mut txid = [0u8; 12];
        ring::rand::SystemRandom::new()
            .fill(&mut txid)
            .map_err(|_| NetError::Crypto)?;
        let req = encode_binding_request(&txid);
        self.route(addr)
            .1
            .send_raw(addr, &req)
            .map_err(|e| io_err(&e))
    }

    /// [`Self::send_probe`], soket o an yazılamıyorsa (`WouldBlock`: tokio soketin yazılabilir
    /// olduğunu henüz görmedi) 10 ms arayla en çok [`PROBE_SEND_ATTEMPTS`] kez dener (STUN
    /// sorgusunun gönderimiyle aynı yaklaşım). Ağ görevinde çalışır; ses yolunda değildir.
    pub async fn probe(&self, addr: SocketAddr) -> Result<(), NetError> {
        let mut last = NetError::Io(std::io::ErrorKind::WouldBlock);
        for _ in 0..PROBE_SEND_ATTEMPTS {
            match self.send_probe(addr) {
                Ok(()) => return Ok(()),
                Err(e @ NetError::Io(std::io::ErrorKind::WouldBlock)) => {
                    last = e;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }

    /// İsteğe bağlı dış adres keşfi (STUN; T010 "Devir ekleri" STUN kararı).
    ///
    /// `cfg` kapalıysa **hiçbir şey yapmaz**: DNS yok, paket yok, [`NetError::StunDisabled`].
    /// Açıksa sunucu adı (ses dışı, çalışma zamanının engelleyici havuzunda) çözülür, QUIC ile
    /// **aynı UDP soketinden** tek Binding isteği gönderilir (yanıt gelmezse aynı işlem
    /// kimliğiyle en çok [`STUN_ATTEMPTS`] kez, 0,5 s'den katlanarak) ve yanıttaki
    /// `XOR-MAPPED-ADDRESS` döner. Yanıt güvenilmeyen girdidir: kaynağı sunucu olmalı,
    /// ayrıştırıcı sınır denetimlidir, adres aday kurallarından geçmelidir. Hata ayrıntısı
    /// (sunucu adı/adresi) taşınmaz ve loglanmaz.
    pub async fn discover_external(
        &self,
        cfg: &crate::discovery::stun::StunConfig,
    ) -> Result<SocketAddr, NetError> {
        let Some(name) = cfg.server() else {
            return Err(NetError::StunDisabled);
        };
        let local = self.local_addr()?;
        let server = crate::discovery::stun::resolve_server(name, local.is_ipv6()).await?;
        self.stun_query(server).await
    }

    /// Verilen sunucu adresine STUN Binding sorgusu (çözümlenmiş; testler yerel sahte sunucu
    /// kullanır). Yalnız [`Self::discover_external`] (açık anahtar) ve testler çağırır.
    pub async fn stun_query(&self, server: SocketAddr) -> Result<SocketAddr, NetError> {
        use crate::discovery::stun::{encode_binding_request, parse_binding_response};
        use ring::rand::SecureRandom;
        let mut txid = [0u8; 12];
        ring::rand::SystemRandom::new()
            .fill(&mut txid)
            .map_err(|_| NetError::Crypto)?;
        let req = encode_binding_request(&txid);
        let mut rx = self.demux.register(txid, server);
        // Sorgu iptal edilse (görev düşürülse) bile yalnız kendi kaydımız silinir.
        let _reg = StunRegistration {
            demux: &self.demux,
            txid,
        };
        let allow_loopback = self.stun_allow_loopback.load(Ordering::Relaxed);
        let mut wait = STUN_FIRST_RTO;
        for _ in 0..STUN_ATTEMPTS {
            // Soket meşgulse kısa bekleyip bir kez daha dene (yalnız kontrol yolu).
            if self.demux.send_raw(server, &req).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let _ = self.demux.send_raw(server, &req);
            }
            match tokio::time::timeout(wait, &mut rx).await {
                Ok(Ok(reply)) => {
                    let bytes = reply.buf.get(..reply.len).unwrap_or(&[]);
                    return parse_binding_response(bytes, &txid)
                        .ok()
                        .and_then(crate::discovery::candidates::canonical)
                        .filter(|a| stun_mapping_acceptable(*a, allow_loopback))
                        .ok_or(NetError::StunFailed);
                }
                // Kaydımızın yerini başka sorgu aldı.
                Ok(Err(_)) => break,
                Err(_) => wait = wait.saturating_mul(2),
            }
        }
        Err(NetError::StunFailed)
    }

    /// Ham quinn uç noktası (yalnızca testler/tanılama).
    #[doc(hidden)]
    pub fn raw_endpoint(&self) -> &quinn::Endpoint {
        &self.endpoint
    }
}

/// STUN kaydını düşüşte (tamamlanma ya da iptal) siler; yalnız kendi işlem kimliğini.
struct StunRegistration<'a> {
    demux: &'a socket::DemuxSocket,
    txid: crate::discovery::stun::TransactionId,
}

impl Drop for StunRegistration<'_> {
    fn drop(&mut self) {
        self.demux.unregister(&self.txid);
    }
}

/// STUN sunucusunun bildirdiği dış adres kabul edilir mi (T010 inceleme DÜŞÜK-3): yalnız genel
/// IPv4/IPv6 ve paylaşılan/overlay (100.64/10) sınıfı ve port ≠ 0. Özel, bağlantı-yerel,
/// kullanılamaz adres ve (test izni yoksa) geri döngü reddedilir: davete ya da yanıt koduna
/// yerel ağ adresi "dış adres" diye girmez.
pub fn stun_mapping_acceptable(addr: SocketAddr, allow_loopback: bool) -> bool {
    use crate::discovery::candidates::{AddrClass, classify_ip};
    if addr.port() == 0 {
        return false;
    }
    match classify_ip(addr.ip()) {
        AddrClass::PublicV4 | AddrClass::PublicV6 | AddrClass::SharedOrOverlay => true,
        AddrClass::Loopback => allow_loopback,
        AddrClass::Private | AddrClass::LinkLocal | AddrClass::Unusable => false,
    }
}

/// T016-B hazır bekleme yoklamasının boyu (B): yalnız STUN başlığı.
pub const PROBE_LEN: usize = crate::discovery::stun::STUN_HEADER_LEN;

/// Yoklama gönderiminin soket meşgulken en çok deneme sayısı.
pub const PROBE_SEND_ATTEMPTS: u32 = 5;

/// STUN isteği en çok bu kadar gönderilir (aynı işlem kimliği).
pub const STUN_ATTEMPTS: u32 = 3;
/// İlk yeniden gönderim süresi; her denemede iki katına çıkar (toplam ≈ 3,5 s).
pub const STUN_FIRST_RTO: Duration = Duration::from_millis(500);

/// Unix saniye (sistem saati geri gitmişse 0).
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn accept_loop(
    endpoint: quinn::Endpoint,
    shared: Arc<EndpointShared>,
    tx: mpsc::Sender<QuicTransport>,
) {
    while let Some(incoming) = endpoint.accept().await {
        let ip = incoming.remote_address().ip();
        match shared
            .gate
            .admit(ip, incoming.remote_address_validated(), Instant::now())
        {
            Admission::Ignore => incoming.ignore(),
            Admission::Refuse => incoming.refuse(),
            Admission::Retry => {
                if incoming.may_retry() {
                    let _ = incoming.retry();
                } else {
                    incoming.refuse();
                }
            }
            Admission::Accept(slot) => {
                let shared = shared.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let hs = tokio::time::timeout(HANDSHAKE_DEADLINE, async {
                        let connecting = incoming.accept().map_err(|_| NetError::ConnectFailed)?;
                        connecting.await.map_err(|_| NetError::ConnectFailed)
                    });
                    // Kapı havuz doluyken bu (yaşlı) el sıkışmayı çıkarabilir: `Connecting`
                    // düşürülür, quinn bağlantıyı kapatır, yuva zaten yeni gelene verilmiştir.
                    let res = tokio::select! {
                        r = hs => r.ok(),
                        () = slot.evicted() => None,
                    };
                    drop(slot);
                    let conn = match res {
                        Some(Ok(conn)) => conn,
                        _ => {
                            shared
                                .stats
                                .handshake_failed
                                .fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                    };
                    match server_session(conn, &shared).await {
                        // O1: sayaç teslimden **önce** artar (alıcı `accept()` dönünce sayacı
                        // görür); teslim başarısızsa geri alınır.
                        Ok(transport) => {
                            shared.stats.delivered.fetch_add(1, Ordering::AcqRel);
                            if let Err(e) = tx.try_send(transport) {
                                shared.stats.delivered.fetch_sub(1, Ordering::AcqRel);
                                shared.stats.busy.fetch_add(1, Ordering::Relaxed);
                                let mut t = match e {
                                    mpsc::error::TrySendError::Full(t)
                                    | mpsc::error::TrySendError::Closed(t) => t,
                                };
                                Transport::close(&mut t, CloseCode::Busy);
                            }
                        }
                        Err(_) => {
                            shared.stats.auth_failed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
        }
    }
}

/// Sunucu: TLS sonrası sınıflandırma + Hello [+ Auth].
async fn server_session(
    conn: quinn::Connection,
    shared: &Arc<EndpointShared>,
) -> Result<QuicTransport, NetError> {
    let Some(peer) = peer_key_from_tls(&conn) else {
        conn.close(varint(CloseCode::ProtocolViolation), b"");
        return Err(NetError::ProtocolViolation);
    };
    let class = shared.trust.classify(&peer);
    let auth_slot = match class {
        PeerClass::Rejected => {
            conn.close(varint(CloseCode::AuthFailed), b"");
            return Err(NetError::ProtocolViolation);
        }
        // Bizi arayan host (katılımcı rolü): anahtar davettekine eşit; Auth'u biz göndeririz.
        PeerClass::Pinned | PeerClass::InviteHost => None,
        // Kaynak öneki yalnızca kapı sayacı için kullanılır; hiçbir yerde yazılmaz.
        PeerClass::InviteCandidate => match shared
            .gate
            .try_auth_slot(conn.remote_address().ip(), Instant::now())
        {
            Some(s) => Some(s),
            None => {
                conn.close(varint(CloseCode::Busy), b"");
                return Err(NetError::ProtocolViolation);
            }
        },
    };
    // D8: Auth öncesi halka/thread yok; gelen datagramlar sayılıp atılır.
    let drain = PreAuthDrain::start(&conn);
    // N-1: davet adayı Hello + Auth'u yuvayı aldıktan sonra INVITE_AUTH_DEADLINE içinde
    // göndermeli; yuva çıkarılırsa (kapı, havuz doluyken) aday `AuthTimeout` ile kapanır.
    let auth_deadline = auth_slot
        .as_ref()
        .and_then(|_| Instant::now().checked_add(INVITE_AUTH_DEADLINE));
    let fut = server_handshake(&conn, shared, &peer, class, auth_slot, auth_deadline);
    let res = tokio::time::timeout(
        Duration::from_millis(u64::from(limits::AUTH_TIMEOUT_MS)),
        fut,
    )
    .await
    .unwrap_or(Err(NetError::Timeout));
    match res {
        Ok((send, recv, caps, mode)) => {
            let pre = drain.finish();
            let core = match ConnCore::start(conn.clone(), &shared.opts, pre) {
                Ok(c) => c,
                Err(e) => {
                    conn.close(varint(CloseCode::Busy), b"");
                    return Err(e);
                }
            };
            let local = shared.opts.capabilities;
            let mut t = QuicTransport::finish(core, peer, mode, send, recv, (caps, local), false);
            // Gelen davet bacağında host biziz; katılımcı rolünde (`InviteHost`) değiliz.
            t.invite_host = class == PeerClass::InviteCandidate;
            Ok(t)
        }
        Err(e) => {
            drop(drain);
            let code = match e {
                NetError::Timeout => CloseCode::AuthTimeout,
                NetError::AuthRejected(_) => CloseCode::AuthFailed,
                NetError::VersionMismatch => CloseCode::VersionMismatch,
                _ => CloseCode::ProtocolViolation,
            };
            conn.close(varint(code), b"");
            Err(e)
        }
    }
}

type Handshaked = (quinn::SendStream, quinn::RecvStream, Capabilities);

/// Auth öncesi bir adımı davet adayının süresi ve çıkarılmasıyla sınırlar (sabitlenmiş eşte
/// yalnızca dış `AUTH_TIMEOUT_MS` geçerlidir). Çıkarma ve süre dolması `Timeout` döner.
async fn pre_auth_step<T>(
    fut: impl core::future::Future<Output = Result<T, NetError>>,
    slot: Option<&AuthSlot>,
    deadline: Option<Instant>,
) -> Result<T, NetError> {
    let bounded = async {
        match deadline {
            Some(d) => tokio::time::timeout_at(tokio::time::Instant::from_std(d), fut)
                .await
                .unwrap_or(Err(NetError::Timeout)),
            None => fut.await,
        }
    };
    match slot {
        Some(s) => tokio::select! {
            r = bounded => r,
            () = s.evicted() => Err(NetError::Timeout),
        },
        None => bounded.await,
    }
}

async fn server_handshake(
    conn: &quinn::Connection,
    shared: &EndpointShared,
    peer: &PublicKey,
    class: PeerClass,
    auth_slot: Option<AuthSlot>,
    auth_deadline: Option<Instant>,
) -> Result<(quinn::SendStream, quinn::RecvStream, Capabilities, ConnMode), NetError> {
    let slot = auth_slot.as_ref();
    let (mut send, mut recv) = pre_auth_step(
        async { conn.accept_bi().await.map_err(|_| NetError::ConnectFailed) },
        slot,
        auth_deadline,
    )
    .await?;
    let mut buf = [0u8; MAX_BODY_LEN];
    let first = pre_auth_step(read_msg(&mut recv, &mut buf), slot, auth_deadline).await?;
    let caps = match first {
        ControlMessage::Hello {
            major,
            capabilities,
            ..
        } => {
            if major != PROTOCOL_MAJOR {
                return Err(NetError::VersionMismatch);
            }
            capabilities
        }
        _ => return Err(NetError::ProtocolViolation),
    };
    write_msg(&mut send, &hello(&shared.opts)).await?;
    match class {
        PeerClass::Pinned => return Ok((send, recv, caps, ConnMode::Pinned)),
        PeerClass::InviteHost => {
            // İki yönlü davet, katılımcı rolü: Auth'u biz göndeririz, host'un kararını
            // bekleriz (ADR-002: Auth'u hangi bacak kalırsa kalsın katılımcı gönderir).
            let Some(invite) = shared.trust.joining() else {
                return Err(NetError::ProtocolViolation);
            };
            invite.check_expiry(unix_now())?;
            let k = pair_key(conn, invite.session_id())?;
            let tag = compute_tag(
                invite.secret(),
                peer,
                &shared.identity.public_key(),
                invite.session_id(),
                &k,
            );
            write_msg(&mut send, &ControlMessage::Auth { tag }).await?;
            return match read_msg(&mut recv, &mut buf).await? {
                ControlMessage::AuthResult {
                    code: AuthResultCode::Accepted,
                } => Ok((
                    send,
                    recv,
                    caps,
                    ConnMode::Invited {
                        session_id: *invite.session_id(),
                        first_use: true,
                    },
                )),
                ControlMessage::AuthResult { code } => Err(NetError::AuthRejected(code)),
                _ => Err(NetError::ProtocolViolation),
            };
        }
        PeerClass::InviteCandidate | PeerClass::Rejected => {}
    }
    // Davet kipi: tek Auth denemesi.
    let second = pre_auth_step(read_msg(&mut recv, &mut buf), slot, auth_deadline).await?;
    let tag = match second {
        ControlMessage::Auth { tag } => tag,
        _ => return Err(NetError::ProtocolViolation),
    };
    // Karar anında verilir: yuva burada bırakılır (ret yolundaki kapanış beklemesi yuvayı
    // tutmaz; karar sonrası çıkarma olmaz).
    drop(auth_slot);
    let decision = match shared.trust.invite() {
        None => AuthDecision::Rejected(AuthResultCode::InviteRevoked),
        Some(invite) => {
            let k = pair_key(conn, invite.session_id())?;
            let d = invite.authorize(peer, &k, &tag, Instant::now());
            if let AuthDecision::Accepted { first } = d {
                write_msg(
                    &mut send,
                    &ControlMessage::AuthResult {
                        code: AuthResultCode::Accepted,
                    },
                )
                .await?;
                let mode = ConnMode::Invited {
                    session_id: *invite.session_id(),
                    first_use: first,
                };
                return Ok((send, recv, caps, mode));
            }
            d
        }
    };
    let code = match decision {
        AuthDecision::Rejected(c) => c,
        AuthDecision::Accepted { .. } => AuthResultCode::AuthFailed,
    };
    write_msg(&mut send, &ControlMessage::AuthResult { code }).await?;
    let _ = send.finish();
    // Yanıt kaybolmasın (S1 dersi): eşin kapatmasını kısa süre bekle, sonra kapat.
    let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
    Err(NetError::AuthRejected(code))
}

async fn client_handshake(
    conn: &quinn::Connection,
    shared: &EndpointShared,
    invite: Option<&InviteCode>,
) -> Result<Handshaked, NetError> {
    let (mut send, mut recv) = conn.open_bi().await.map_err(|_| NetError::ConnectFailed)?;
    write_msg(&mut send, &hello(&shared.opts)).await?;
    if let Some(invite) = invite {
        // İki anahtar da TLS oturumundan: host = sunucunun sunduğu (sabitlenmiş), joiner = biz.
        let host = peer_key_from_tls(conn).ok_or(NetError::ProtocolViolation)?;
        let k = pair_key(conn, invite.session_id())?;
        let tag = compute_tag(
            invite.secret(),
            &host,
            &shared.identity.public_key(),
            invite.session_id(),
            &k,
        );
        write_msg(&mut send, &ControlMessage::Auth { tag }).await?;
    }
    let mut buf = [0u8; MAX_BODY_LEN];
    let caps = match read_msg(&mut recv, &mut buf).await? {
        ControlMessage::Hello {
            major,
            capabilities,
            ..
        } => {
            if major != PROTOCOL_MAJOR {
                return Err(NetError::VersionMismatch);
            }
            capabilities
        }
        _ => return Err(NetError::ProtocolViolation),
    };
    if invite.is_some() {
        match read_msg(&mut recv, &mut buf).await? {
            ControlMessage::AuthResult {
                code: AuthResultCode::Accepted,
            } => {}
            ControlMessage::AuthResult { code } => return Err(NetError::AuthRejected(code)),
            _ => return Err(NetError::ProtocolViolation),
        }
    }
    Ok((send, recv, caps))
}

/// İki yönlü davet, host istemci rolünde: Hello → Hello ← Auth ← (doğrula) AuthResult →.
/// Ret yolunda `AuthResult` yazılır ve eşin kapatması kısa süre beklenir (yanıt kaybolmasın).
async fn client_handshake_host(
    conn: &quinn::Connection,
    shared: &EndpointShared,
    joiner: &PublicKey,
) -> Result<(quinn::SendStream, quinn::RecvStream, Capabilities, ConnMode), NetError> {
    let (mut send, mut recv) = conn.open_bi().await.map_err(|_| NetError::ConnectFailed)?;
    write_msg(&mut send, &hello(&shared.opts)).await?;
    let mut buf = [0u8; MAX_BODY_LEN];
    let caps = match read_msg(&mut recv, &mut buf).await? {
        ControlMessage::Hello {
            major,
            capabilities,
            ..
        } => {
            if major != PROTOCOL_MAJOR {
                return Err(NetError::VersionMismatch);
            }
            capabilities
        }
        _ => return Err(NetError::ProtocolViolation),
    };
    let tag = match read_msg(&mut recv, &mut buf).await? {
        ControlMessage::Auth { tag } => tag,
        _ => return Err(NetError::ProtocolViolation),
    };
    // İki anahtar da TLS oturumundan: katılımcı = sunucunun sunduğu (sabitlenmiş).
    let tls_joiner = peer_key_from_tls(conn).ok_or(NetError::ProtocolViolation)?;
    if !keys_equal(&tls_joiner, joiner) {
        return Err(NetError::PeerKeyMismatch);
    }
    let decision = match shared.trust.invite() {
        None => AuthDecision::Rejected(AuthResultCode::InviteRevoked),
        Some(invite) => {
            let k = pair_key(conn, invite.session_id())?;
            match invite.authorize(&tls_joiner, &k, &tag, Instant::now()) {
                AuthDecision::Accepted { first } => {
                    write_msg(
                        &mut send,
                        &ControlMessage::AuthResult {
                            code: AuthResultCode::Accepted,
                        },
                    )
                    .await?;
                    return Ok((
                        send,
                        recv,
                        caps,
                        ConnMode::Invited {
                            session_id: *invite.session_id(),
                            first_use: first,
                        },
                    ));
                }
                d => d,
            }
        }
    };
    let code = match decision {
        AuthDecision::Rejected(c) => c,
        AuthDecision::Accepted { .. } => AuthResultCode::AuthFailed,
    };
    write_msg(&mut send, &ControlMessage::AuthResult { code }).await?;
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
    // Ret kararı host'undur; arayan (biz) bunu yerel hata olarak görür.
    Err(NetError::AuthRejected(code))
}

fn hello(opts: &EndpointOptions) -> ControlMessage {
    ControlMessage::Hello {
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        capabilities: opts.capabilities,
    }
}

/// Bir kontrol çerçevesi yazar.
pub async fn write_msg(send: &mut quinn::SendStream, msg: &ControlMessage) -> Result<(), NetError> {
    let mut frame = [0u8; MAX_FRAME_LEN];
    let n = msg.encode_frame(&mut frame)?;
    let bytes = frame.get(..n).ok_or(NetError::ProtocolViolation)?;
    send.write_all(bytes)
        .await
        .map_err(|_| NetError::Closed(None))
}

/// Bir kontrol çerçevesi okur: önek **önce** denetlenir, gövde sabit tampona okunur.
pub async fn read_msg(
    recv: &mut quinn::RecvStream,
    buf: &mut [u8; MAX_BODY_LEN],
) -> Result<ControlMessage, NetError> {
    let mut prefix = [0u8; FRAME_PREFIX_LEN];
    recv.read_exact(&mut prefix)
        .await
        .map_err(|_| NetError::Closed(None))?;
    let len = body_len_from_prefix(prefix)?;
    let body = buf.get_mut(..len).ok_or(NetError::ProtocolViolation)?;
    recv.read_exact(body)
        .await
        .map_err(|_| NetError::Closed(None))?;
    Ok(ControlMessage::decode_body(body)?)
}

// ---------------------------------------------------------------------------------------
// Bağlantı çekirdeği: paylaşılan durum, RX görevi, TX pompası, kapanış izleyici.
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Slot {
    len: u16,
    data: [u8; MAX_DATAGRAM_LEN],
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            len: 0,
            data: [0; MAX_DATAGRAM_LEN],
        }
    }
}

impl Slot {
    fn bytes(&self) -> &[u8] {
        self.data.get(..usize::from(self.len)).unwrap_or(&[])
    }
}

/// Transport sayaçları (adres/içerik yok).
#[derive(Debug, Default)]
pub struct Counters {
    /// quinn'e verilen datagram.
    pub tx_given: AtomicU64,
    /// TX kuyruğunda doluluk/yaş nedeniyle atılan (en eski).
    pub tx_queue_dropped: AtomicU64,
    /// Medya kapısı kapalıyken TX'te atılan.
    pub tx_media_off: AtomicU64,
    /// `send_datagram` hatası (boyut, bağlantı kapalı).
    pub tx_send_error: AtomicU64,
    /// RX'te atılan (biçim, medya kapısı, kuyruk dolu).
    pub rx_dropped: AtomicU64,
    /// RX'te medya kapısı kapalı olduğu için atılan (Auth/`Bağlı` öncesi).
    pub rx_media_off: AtomicU64,
    /// RX'te biçim/boyut denetiminden atılan.
    pub rx_malformed: AtomicU64,
    /// RX kuyruğu dolu olduğu için atılan (yeni datagram).
    pub rx_queue_full: AtomicU64,
    /// RX kuyruğuna verilen.
    pub rx_delivered: AtomicU64,
}

struct Shared {
    media_enabled: AtomicBool,
    stop: AtomicBool,
    counters: Counters,
    closed: Mutex<Option<(Option<CloseCode>, bool)>>,
    signal: Mutex<Option<Arc<dyn WakeSignal>>>,
}

impl Shared {
    fn wake(&self) {
        let s = self
            .signal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(s) = s {
            s.wake();
        }
    }

    fn set_closed(&self, code: Option<CloseCode>, by_peer: bool) {
        let mut g = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if g.is_none() {
            *g = Some((code, by_peer));
        }
    }

    fn closed(&self) -> Option<(Option<CloseCode>, bool)> {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct ConnCore {
    conn: quinn::Connection,
    shared: Arc<Shared>,
    channels: Option<DatagramChannels>,
    pump: Option<(JoinHandle<()>, std::thread::Thread)>,
    rx_task: tokio::task::JoinHandle<()>,
    watch_task: tokio::task::JoinHandle<()>,
}

impl ConnCore {
    /// `pre_auth_dropped`: el sıkışma sırasında boşaltıcının attığı datagramlar (sayaçlara
    /// medya kapısı kapalı ret olarak eklenir).
    fn start(
        conn: quinn::Connection,
        opts: &EndpointOptions,
        pre_auth_dropped: u64,
    ) -> Result<Self, NetError> {
        let counters = Counters::default();
        counters
            .rx_media_off
            .store(pre_auth_dropped, Ordering::Relaxed);
        counters
            .rx_dropped
            .store(pre_auth_dropped, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            media_enabled: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            counters,
            closed: Mutex::new(None),
            signal: Mutex::new(None),
        });
        let (rx_prod, rx_cons) = rtrb::RingBuffer::<Slot>::new(opts.rx_queue_capacity.max(1));
        let (tx_prod, tx_cons) = rtrb::RingBuffer::<Slot>::new(opts.tx_queue.capacity.max(1));
        let rx_task = tokio::spawn(rx_loop(conn.clone(), shared.clone(), rx_prod));
        let watch_task = tokio::spawn(watch_close(conn.clone(), shared.clone()));
        let pump_conn = conn.clone();
        let pump_shared = shared.clone();
        let policy = opts.tx_queue;
        let last_ts = Arc::new(AtomicU64::new(0));
        let pump_last = last_ts.clone();
        let spawned = std::thread::Builder::new()
            .name("sv-net-tx".into())
            .spawn(move || tx_pump(pump_conn, pump_shared, tx_cons, policy, pump_last));
        let handle = match spawned {
            Ok(h) => h,
            Err(e) => {
                rx_task.abort();
                watch_task.abort();
                return Err(io_err(&e));
            }
        };
        let thread = handle.thread().clone();
        let channels = DatagramChannels {
            sender: Box::new(TxProducer {
                prod: tx_prod,
                last_ts,
            }),
            receiver: Box::new(RxConsumer { cons: rx_cons }),
        };
        Ok(Self {
            conn,
            shared,
            channels: Some(channels),
            pump: Some((handle, thread)),
            rx_task,
            watch_task,
        })
    }

    fn close(&self, code: CloseCode) {
        self.shared.set_closed(Some(code), false);
        self.conn.close(varint(code), b"");
        self.shared.stop.store(true, Ordering::Release);
        if let Some((_, t)) = &self.pump {
            t.unpark();
        }
        self.shared.wake();
    }
}

impl Drop for ConnCore {
    fn drop(&mut self) {
        // Açıkça kapatılmadan düşürülen bağlantı (ör. iptal edilen arama görevinde kalan)
        // `Busy` ile kapanır: `Normal` eşte "karşı taraf kapattı" görünürdü (T006-D1).
        // Olağan bitiş her zaman açık `close`/`Bye` ile yapılır.
        if self.shared.closed().is_none() {
            self.close(CloseCode::Busy);
        }
        self.shared.stop.store(true, Ordering::Release);
        self.rx_task.abort();
        self.watch_task.abort();
        if let Some((h, t)) = self.pump.take() {
            t.unpark();
            let _ = h.join();
        }
    }
}

async fn watch_close(conn: quinn::Connection, shared: Arc<Shared>) {
    let err = conn.closed().await;
    let (code, by_peer) = match err {
        quinn::ConnectionError::ApplicationClosed(ac) => (
            u32::try_from(ac.error_code.into_inner())
                .ok()
                .and_then(CloseCode::from_code),
            true,
        ),
        quinn::ConnectionError::ConnectionClosed(_) | quinn::ConnectionError::Reset => (None, true),
        _ => (None, false),
    };
    shared.set_closed(code, by_peer);
    shared.stop.store(true, Ordering::Release);
    shared.wake();
}

async fn rx_loop(conn: quinn::Connection, shared: Arc<Shared>, mut prod: rtrb::Producer<Slot>) {
    let c = &shared.counters;
    while let Ok(d) = conn.read_datagram().await {
        let ok_shape = d.len() <= MAX_DATAGRAM_LEN && parse_datagram(&d).is_ok();
        if !ok_shape {
            c.rx_malformed.fetch_add(1, Ordering::Relaxed);
            c.rx_dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if !shared.media_enabled.load(Ordering::Acquire) {
            c.rx_media_off.fetch_add(1, Ordering::Relaxed);
            c.rx_dropped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let mut slot = Slot::default();
        let Some(dst) = slot.data.get_mut(..d.len()) else {
            continue;
        };
        dst.copy_from_slice(&d);
        slot.len = u16::try_from(d.len()).unwrap_or(0);
        if prod.push(slot).is_err() {
            c.rx_queue_full.fetch_add(1, Ordering::Relaxed);
            c.rx_dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            c.rx_delivered.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Pompa yoklama aralığı.
pub const PUMP_POLL: Duration = Duration::from_millis(2);

/// `last_ts` atomiğinde "geçerli" biti (alt 32 bit = 48 kHz zaman damgası).
const LAST_TS_VALID: u64 = 1 << 32;

fn audio_ts(bytes: &[u8]) -> Option<u32> {
    match DatagramHeader::decode(bytes) {
        Ok(h) if h.kind == DatagramKind::Audio => Some(h.timestamp),
        _ => None,
    }
}

/// Pompa çalışma alanı: pompa thread'inde bir kez ayrılır.
struct PumpBatch {
    slots: Vec<Slot>,
    stamps: Vec<Option<u32>>,
}

impl PumpBatch {
    fn new(cap: usize) -> Self {
        Self {
            slots: vec![Slot::default(); cap],
            stamps: vec![None; cap],
        }
    }
}

/// Pompanın bir uyanışı: kuyruğu boşaltır, doluluk/yaş politikasıyla en eskileri atar, kalanı
/// `send` ile verir (medya kapısı kapalıysa sayar ve atar). Gönderilen sayısını döndürür.
fn pump_once(
    cons: &mut rtrb::Consumer<Slot>,
    work: &mut PumpBatch,
    policy: &TxQueuePolicy,
    last_ts: &AtomicU64,
    counters: &Counters,
    media: bool,
    mut send: impl FnMut(&[u8]) -> bool,
) -> usize {
    let cap = work.slots.len().min(work.stamps.len());
    let mut n = 0usize;
    while n < cap {
        let Ok(slot) = cons.pop() else { break };
        let ts = audio_ts(slot.bytes());
        if let (Some(b), Some(s)) = (work.slots.get_mut(n), work.stamps.get_mut(n)) {
            *b = slot;
            *s = ts;
        }
        n = n.saturating_add(1);
    }
    if n == 0 {
        return 0;
    }
    let raw = last_ts.load(Ordering::Acquire);
    let reference =
        (raw & LAST_TS_VALID != 0).then(|| u32::try_from(raw & 0xFFFF_FFFF).unwrap_or(0));
    let drop_k = policy.drop_count_with_reference(work.stamps.get(..n).unwrap_or(&[]), reference);
    counters
        .tx_queue_dropped
        .fetch_add(u64::try_from(drop_k).unwrap_or(0), Ordering::Relaxed);
    let mut sent = 0usize;
    for slot in work.slots.get(drop_k..n).unwrap_or(&[]) {
        if !media {
            counters.tx_media_off.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if send(slot.bytes()) {
            counters.tx_given.fetch_add(1, Ordering::Relaxed);
            sent = sent.saturating_add(1);
        } else {
            counters.tx_send_error.fetch_add(1, Ordering::Relaxed);
        }
    }
    sent
}

fn tx_pump(
    conn: quinn::Connection,
    shared: Arc<Shared>,
    mut cons: rtrb::Consumer<Slot>,
    policy: TxQueuePolicy,
    last_ts: Arc<AtomicU64>,
) {
    let mut work = PumpBatch::new(policy.capacity.max(1));
    while !shared.stop.load(Ordering::Acquire) {
        std::thread::park_timeout(PUMP_POLL);
        let media = shared.media_enabled.load(Ordering::Acquire);
        pump_once(
            &mut cons,
            &mut work,
            &policy,
            &last_ts,
            &shared.counters,
            media,
            |b| conn.send_datagram(Bytes::copy_from_slice(b)).is_ok(),
        );
    }
}

struct TxProducer {
    prod: rtrb::Producer<Slot>,
    /// Denenen son ses datagramının damgası (D6); kuyruk dolu olsa da yazılır.
    last_ts: Arc<AtomicU64>,
}

impl DatagramSender for TxProducer {
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
        if datagram.is_empty() || datagram.len() > MAX_DATAGRAM_LEN || self.prod.is_abandoned() {
            return SendOutcome::Rejected;
        }
        // Ayırma/kilit yok: 8 baytlık başlık çözümü + atomik yazım.
        if let Some(ts) = audio_ts(datagram) {
            self.last_ts
                .store(LAST_TS_VALID | u64::from(ts), Ordering::Release);
        }
        let Ok(mut chunk) = self.prod.write_chunk(1) else {
            return SendOutcome::DroppedFull;
        };
        let (first, _) = chunk.as_mut_slices();
        let Some(slot) = first.first_mut() else {
            return SendOutcome::DroppedFull;
        };
        let Some(dst) = slot.data.get_mut(..datagram.len()) else {
            return SendOutcome::Rejected;
        };
        dst.copy_from_slice(datagram);
        slot.len = u16::try_from(datagram.len()).unwrap_or(0);
        chunk.commit_all();
        SendOutcome::Queued
    }
}

struct RxConsumer {
    cons: rtrb::Consumer<Slot>,
}

impl DatagramReceiver for RxConsumer {
    fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
        let Ok(chunk) = self.cons.read_chunk(1) else {
            return None;
        };
        let (first, _) = chunk.as_slices();
        let slot = first.first()?;
        let n = usize::from(slot.len);
        let src = slot.data.get(..n)?;
        out.get_mut(..n)?.copy_from_slice(src);
        chunk.commit_all();
        Some(n)
    }
}

struct ThreadWake(std::thread::Thread);

impl WakeSignal for ThreadWake {
    fn wake(&self) {
        self.0.unpark();
    }
}

// ---------------------------------------------------------------------------------------
// QuicTransport
// ---------------------------------------------------------------------------------------

/// Gönderilmeyi bekleyen kontrol çerçevesi (sabit boy).
struct Frame {
    len: usize,
    buf: [u8; MAX_FRAME_LEN],
}

/// Kontrol gönderim kuyruğu kapasitesi.
pub const CONTROL_SEND_QUEUE: usize = 16;
/// Olay kuyruğu kapasitesi. Hız sınırlayıcının patlama payından (40) büyüktür: tüketici
/// yavaş olsa bile taşkın, okuyucu geri basınçla durmadan önce `RateLimited` ile yakalanır.
/// Kuyruk dolarsa okuyucu bekler (stream akış denetimi eşi yavaşlatır); bellek sınırlıdır.
pub const EVENT_QUEUE: usize = 64;

/// Kurulmuş eş bağlantısı (`sv_core` `Transport`).
pub struct QuicTransport {
    core: ConnCore,
    peer: PublicKey,
    mode: ConnMode,
    peer_caps: Capabilities,
    /// Bu ucun `Hello`'da bildirdiği yetenekler.
    local_caps: Capabilities,
    initiated_locally: bool,
    events: mpsc::Receiver<ControlMessage>,
    ctrl_tx: mpsc::Sender<Frame>,
    closed_reported: bool,
    /// Davet kipinde bu uç host rolünde mi (bağlantıyı kim başlatmış olursa olsun).
    invite_host: bool,
    reader: tokio::task::JoinHandle<()>,
    writer: tokio::task::JoinHandle<()>,
}

impl core::fmt::Debug for QuicTransport {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("QuicTransport")
            .field("peer", &self.peer)
            .field("mode", &self.mode)
            .finish()
    }
}

impl Drop for QuicTransport {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

impl QuicTransport {
    fn finish(
        core: ConnCore,
        peer: PublicKey,
        mode: ConnMode,
        send: quinn::SendStream,
        recv: quinn::RecvStream,
        (peer_caps, local_caps): (Capabilities, Capabilities),
        initiated_locally: bool,
    ) -> Self {
        let (ev_tx, ev_rx) = mpsc::channel(EVENT_QUEUE);
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CONTROL_SEND_QUEUE);
        let invited = matches!(mode, ConnMode::Invited { .. });
        // T016-B: `CallAccepted` yalnız sabitlenmiş kipte ve iki uç da RING bildirdiyse.
        let rings = !invited
            && local_caps.contains(Capabilities::RING)
            && peer_caps.contains(Capabilities::RING);
        let reader = tokio::spawn(control_reader(
            core.conn.clone(),
            core.shared.clone(),
            recv,
            ev_tx,
            (invited, rings),
        ));
        let writer = tokio::spawn(control_writer(send, ctrl_rx));
        Self {
            core,
            peer,
            mode,
            peer_caps,
            local_caps,
            initiated_locally,
            events: ev_rx,
            ctrl_tx,
            closed_reported: false,
            invite_host: false,
            reader,
            writer,
        }
    }

    /// Davet kipinde bu uç host mu (iki yönlü davette host da arayabilir; bu yüzden
    /// [`Self::initiated_locally`]'den ayrıdır). Sabitlenmiş kipte `false`.
    pub fn is_invite_host(&self) -> bool {
        self.invite_host
    }

    /// Bağlantının yerel IP'si (platform destekliyorsa; loglanmaz).
    pub fn local_ip(&self) -> Option<std::net::IpAddr> {
        self.core.conn.local_ip()
    }

    /// Bağlantı türü.
    pub fn mode(&self) -> ConnMode {
        self.mode
    }

    /// Eşin `Hello`'da bildirdiği yetenekler.
    pub fn peer_capabilities(&self) -> Capabilities {
        self.peer_caps
    }

    /// Çapraz bacak tekilleştirmesi `KeepLeg` ile mi yapılır: **iki uç da**
    /// [`Capabilities::KEEP_LEG`] bildirdiyse. Aksi halde (v1.0 eşi) oturum tek bacak kuralını
    /// (T006) uygular; iki uç aynı kararı verir çünkü ikisi de aynı iki `Hello`'yu görür.
    pub fn keeps_legs(&self) -> bool {
        self.local_caps.contains(Capabilities::KEEP_LEG)
            && self.peer_caps.contains(Capabilities::KEEP_LEG)
    }

    /// T016-B: bu bağlantıda arama **çalar** mı: sabitlenmiş kip ve **iki uç da**
    /// [`Capabilities::RING`] bildirdi. O zaman ses iki taraf da `CallAccepted` gönderince
    /// başlar; aksi halde (v1.1 ve öncesi eş) bugünkü kural (oturum katmanı).
    pub fn rings(&self) -> bool {
        matches!(self.mode, ConnMode::Pinned)
            && self.local_caps.contains(Capabilities::RING)
            && self.peer_caps.contains(Capabilities::RING)
    }

    /// Bu bağlantıyı yerel taraf mı başlattı (istemci rolü)?
    pub fn initiated_locally(&self) -> bool {
        self.initiated_locally
    }

    /// Medya kapısı: kapalıyken gelen/giden ses datagramları atılır. Oturum katmanı
    /// `Bağlı`/`BağlıGeçici` (ve çapraz bağlantı tekilleştirmesi bitince) açar.
    pub fn set_media_enabled(&self, on: bool) {
        self.core.shared.media_enabled.store(on, Ordering::Release);
    }

    /// TX pompasını hemen uyandıran sinyal (`unpark`).
    ///
    /// **Kural istisnası, kullanıcı onayı 2026-12-07:** `unpark` CLAUDE.md "sıcak yolda sistem
    /// çağrısı yok" kuralına kabul edilen istisnadır (ARCHITECTURE §2); sınır, frame başına en
    /// çok bir bloklamayan çağrıdır. Pipeline (T005) bunu kullanır; pompa ayrıca [`PUMP_POLL`]
    /// aralıkla yoklar (yedek yol). Ölçüm (kuyruğa giriş → alıcı, wake'li/wake'siz):
    /// `tests/media.rs::tx_latency_histogram_with_and_without_wake`.
    pub fn tx_wake_signal(&self) -> Option<Arc<dyn WakeSignal>> {
        self.core
            .pump
            .as_ref()
            .map(|(_, t)| Arc::new(ThreadWake(t.clone())) as Arc<dyn WakeSignal>)
    }

    /// Alıcı raporu datagramı gönderir (motor thread'i; medya kapısı açıkken).
    pub fn send_receiver_report(&self, seq: u16, report: &ReceiverReport) -> Result<(), NetError> {
        if !self.core.shared.media_enabled.load(Ordering::Acquire) {
            return Err(NetError::ProtocolViolation);
        }
        let mut buf = [0u8; MAX_DATAGRAM_LEN];
        let n = encode_receiver_report(seq, report, &mut buf)?;
        let bytes = buf.get(..n).ok_or(NetError::ProtocolViolation)?;
        self.core
            .conn
            .send_datagram(Bytes::copy_from_slice(bytes))
            .map_err(|_| NetError::Closed(None))
    }

    /// Bacak kimliği (ADR-002 Ek A).
    pub fn leg_id(&self) -> Result<LegId, NetError> {
        crate::punch::leg_id(&self.core.conn)
    }

    /// Davet kipinde SAS kelimeleri (sabitlenmiş kipte `None`).
    pub fn sas(&self) -> Option<SasWords> {
        match self.mode {
            ConnMode::Invited { session_id, .. } => {
                crate::sas::derive_sas(&self.core.conn, &session_id).ok()
            }
            ConnMode::Pinned => None,
        }
    }

    /// Transport sayaçları.
    pub fn counters(&self) -> &Counters {
        &self.core.shared.counters
    }

    /// Ham quinn bağlantısı (testler/tanılama).
    #[doc(hidden)]
    pub fn raw_connection(&self) -> &quinn::Connection {
        &self.core.conn
    }
}

async fn control_writer(mut send: quinn::SendStream, mut rx: mpsc::Receiver<Frame>) {
    while let Some(f) = rx.recv().await {
        let Some(bytes) = f.buf.get(..f.len) else {
            continue;
        };
        if send.write_all(bytes).await.is_err() {
            break;
        }
    }
}

async fn control_reader(
    conn: quinn::Connection,
    shared: Arc<Shared>,
    mut recv: quinn::RecvStream,
    events: mpsc::Sender<ControlMessage>,
    (invited, rings): (bool, bool),
) {
    let mut buf = [0u8; MAX_BODY_LEN];
    let mut bucket = control_rate_limiter(Instant::now());
    let mut sas_seen = false;
    let violation = |code: CloseCode| {
        shared.set_closed(Some(code), false);
        conn.close(varint(code), b"");
        shared.wake();
    };
    loop {
        let msg = match read_msg(&mut recv, &mut buf).await {
            Ok(m) => m,
            Err(NetError::Closed(_)) => break,
            Err(_) => {
                violation(CloseCode::ProtocolViolation);
                break;
            }
        };
        if !bucket.try_take(Instant::now()) {
            violation(CloseCode::RateLimited);
            break;
        }
        let allowed = match msg {
            ControlMessage::Hello { .. }
            | ControlMessage::Auth { .. }
            | ControlMessage::AuthResult { .. } => false,
            ControlMessage::SasConfirmed => {
                let ok = invited && !sas_seen;
                sas_seen = true;
                ok
            }
            // T016-B: yalnız çalan (iki uç RING, sabitlenmiş) bağlantıda; tekrarı zararsız.
            ControlMessage::CallAccepted => rings,
            _ => true,
        };
        if !allowed {
            violation(CloseCode::ProtocolViolation);
            break;
        }
        if events.send(msg).await.is_err() {
            break;
        }
        shared.wake();
    }
}

impl Transport for QuicTransport {
    fn take_datagram_channels(&mut self) -> Option<DatagramChannels> {
        self.core.channels.take()
    }

    fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError> {
        if let Some((code, _)) = self.core.shared.closed() {
            return Err(TransportError::Closed(code));
        }
        let mut frame = Frame {
            len: 0,
            buf: [0u8; MAX_FRAME_LEN],
        };
        if matches!(message, ControlMessage::CallAccepted) && !self.rings() {
            // Eşin tanımadığı ileti gönderilmez (eski eş bağlantıyı tel ihlaliyle kapatırdı).
            return Err(TransportError::Wire(
                sv_core::error::WireError::UnknownKind(ControlMessage::CallAccepted.kind_code()),
            ));
        }
        frame.len = message.encode_frame(&mut frame.buf)?;
        self.ctrl_tx.try_send(frame).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => TransportError::ControlQueueFull,
            mpsc::error::TrySendError::Closed(_) => TransportError::Closed(None),
        })
    }

    fn poll_event(&mut self) -> Option<TransportEvent> {
        if let Ok(m) = self.events.try_recv() {
            return Some(TransportEvent::Control(m));
        }
        if !self.closed_reported
            && let Some((code, by_peer)) = self.core.shared.closed()
        {
            self.closed_reported = true;
            return Some(TransportEvent::Closed { code, by_peer });
        }
        None
    }

    fn set_event_signal(&mut self, signal: Arc<dyn WakeSignal>) {
        *self
            .core
            .shared
            .signal
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(signal);
    }

    fn peer_public_key(&self) -> Option<PublicKey> {
        Some(self.peer)
    }

    fn path_stats(&self) -> PathStats {
        let s = self.core.conn.stats();
        let c = &self.core.shared.counters;
        let given = c.tx_given.load(Ordering::Relaxed);
        PathStats {
            rtt_us: u32::try_from(s.path.rtt.as_micros()).unwrap_or(u32::MAX),
            min_rtt_us: u32::try_from(s.path.min_rtt.as_micros()).unwrap_or(u32::MAX),
            cwnd_bytes: s.path.cwnd,
            sent_packets: s.path.sent_packets,
            lost_packets: s.path.lost_packets,
            lost_bytes: s.path.lost_bytes,
            congestion_events: s.path.congestion_events,
            udp_tx_bytes: s.udp_tx.bytes,
            udp_rx_bytes: s.udp_rx.bytes,
            // Tamponda hâlâ bekleyen (≤ N) datagramlar da bu farka girer.
            datagrams_dropped_send_buffer: given.saturating_sub(s.frame_tx.datagram),
            datagrams_dropped_tx_queue: c.tx_queue_dropped.load(Ordering::Relaxed),
            datagrams_dropped_rx: c.rx_dropped.load(Ordering::Relaxed),
        }
    }

    fn close(&mut self, code: CloseCode) {
        if self.core.shared.closed().is_none() {
            self.core.close(code);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// T024: IPv6 soketi istenen IPv4 adresinden geniş dinlemez: belirli bir arayüze bağlanan
    /// uçta hiç açılmaz.
    #[test]
    fn v6_counterpart_never_widens_the_bind() {
        let v6 = |s: &str| v6_counterpart(SocketAddr::new(s.parse().unwrap(), 47_820));
        assert_eq!(v6("0.0.0.0"), Some(Ipv6Addr::UNSPECIFIED));
        assert_eq!(v6("127.0.0.1"), Some(Ipv6Addr::LOCALHOST));
        for specific in ["192.168.1.5", "10.0.0.1", "100.64.0.9", "203.0.113.7"] {
            assert_eq!(v6(specific), None, "{specific}");
        }
    }

    #[test]
    fn tx_policy_depth_and_age() {
        let p = TxQueuePolicy::default();
        // Normal: 1–3 taze datagram → hiçbiri atılmaz.
        assert_eq!(p.drop_count(&[Some(0)]), 0);
        assert_eq!(p.drop_count(&[Some(0), Some(960), Some(1920)]), 0);
        // Doluluk: 8 ardışık → hedef 3, en eski 5 atılır.
        let ts: Vec<Option<u32>> = (0..8).map(|i| Some(i * 960)).collect();
        assert_eq!(p.drop_count(&ts), 5);
        // Yaş: 3 datagram ama en eskisi 100 ms geride → atılır.
        assert_eq!(p.drop_count(&[Some(0), Some(4800 - 960), Some(4800)]), 1);
        // Sarmalı zaman damgası.
        let base = u32::MAX - 960;
        assert_eq!(
            p.drop_count(&[
                Some(base),
                Some(base.wrapping_add(960)),
                Some(base.wrapping_add(1920))
            ]),
            0
        );
        // Ses olmayan öğeler yaşla atılmaz.
        assert_eq!(p.drop_count(&[None, None]), 0);
        assert_eq!(p.drop_count(&[]), 0);
    }

    fn audio_dg(seq: u16, ts: u32) -> Vec<u8> {
        let mut out = [0u8; MAX_DATAGRAM_LEN];
        let n = sv_core::net::datagram::encode_audio(
            sv_core::net::datagram::AudioFlags::empty(),
            seq,
            ts,
            &[7u8; 40],
            &mut out,
        )
        .unwrap();
        out[..n].to_vec()
    }

    #[test]
    fn tx_policy_reference_lead_is_bounded() {
        let p = TxQueuePolicy::default();
        let q = [Some(0), Some(960), Some(1920)];
        // Referans yoksa/geride ise kuyruk kendi içinde ölçülür.
        assert_eq!(p.drop_count_with_reference(&q, None), 0);
        assert_eq!(p.drop_count_with_reference(&q, Some(0)), 0);
        // Referans 100 ms önde → üçü de 60 ms'den eski.
        assert_eq!(p.drop_count_with_reference(&q, Some(1920 + 4800)), 3);
        // Referans 40 ms önde → yalnızca en eski (ts 0, 80 ms) atılır.
        assert_eq!(p.drop_count_with_reference(&q, Some(1920 + 1920)), 1);
        // Tam 5 s önde: referans geçerli, üçü de eski.
        assert_eq!(
            p.drop_count_with_reference(&q, Some(1920 + MAX_REFERENCE_LEAD_SAMPLES)),
            3
        );
    }

    /// N-2: pompa > 5 s durduktan sonra (referans sınırın ötesinde önde) kuyruktaki **bütün**
    /// ses frame'leri bayattır; `target_depth` kadarı bile gönderilmez. Sarmalı damga ve
    /// derin kuyrukta da geçerli; geride kalan referans hâlâ yok sayılır.
    #[test]
    fn pump_stalled_beyond_reference_bound_drops_whole_queue() {
        let p = TxQueuePolicy::default();
        let q = [Some(0), Some(960), Some(1920)];
        assert_eq!(
            p.drop_count_with_reference(&q, Some(1920 + MAX_REFERENCE_LEAD_SAMPLES + 1)),
            q.len()
        );
        // Derinlik ve yaştan bağımsız: genç ama sınırdan çok gerideki kuyruk tamamen gider.
        let deep: Vec<Option<u32>> = (0..p.capacity as u32).map(|i| Some(i * 960)).collect();
        let newest = deep.last().copied().flatten().unwrap_or(0);
        assert_eq!(
            p.drop_count_with_reference(&deep, Some(newest.wrapping_add(10 * 48_000))),
            deep.len()
        );
        // u32 sarmalı etrafında da.
        let wrap = [Some(u32::MAX - 959), Some(u32::MAX)];
        assert_eq!(
            p.drop_count_with_reference(&wrap, Some(u32::MAX.wrapping_add(6 * 48_000))),
            2
        );
        // Geride kalan referans (sarmalı fark negatif) yok sayılır → derinlik politikası.
        assert_eq!(
            p.drop_count_with_reference(&q, Some(0u32.wrapping_sub(1))),
            0
        );
        // Damgasız (yalnız None) kuyrukta referans yaşa katkı vermez.
        assert_eq!(
            p.drop_count_with_reference(&[None, None], Some(1_000_000)),
            0
        );
    }

    /// D6: pompa takılıyken üretici `DroppedFull` alır; pompa geri geldiğinde kuyrukta kalan
    /// eski frame'ler gönderilmez (yaş, denenen son damgaya göre ölçülür).
    #[test]
    fn stuck_pump_does_not_send_stale_frames_after_dropped_full() {
        let policy = TxQueuePolicy::default();
        let (prod, mut cons) = rtrb::RingBuffer::<Slot>::new(policy.capacity);
        let last_ts = Arc::new(AtomicU64::new(0));
        let mut tx = TxProducer {
            prod,
            last_ts: last_ts.clone(),
        };
        let counters = Counters::default();
        let mut work = PumpBatch::new(policy.capacity);
        // Pompa takılı: 20 ms aralıklı 30 frame üretilir; ilk 8'i kuyruğa girer, gerisi düşer.
        let mut outcomes = Vec::new();
        for i in 0..30u16 {
            outcomes.push(tx.try_send(&audio_dg(i, u32::from(i) * 960)));
        }
        assert!(outcomes[..8].iter().all(|o| *o == SendOutcome::Queued));
        assert!(outcomes[8..].iter().all(|o| *o == SendOutcome::DroppedFull));
        // Pompa geri gelir: kuyruktaki 8 frame (≥ 420 ms eski) gönderilmez.
        let mut sent = Vec::new();
        let n = pump_once(
            &mut cons,
            &mut work,
            &policy,
            &last_ts,
            &counters,
            true,
            |b| {
                sent.push(DatagramHeader::decode(b).unwrap().seq);
                true
            },
        );
        assert_eq!(n, 0, "bayat frame gönderildi: {sent:?}");
        assert_eq!(counters.tx_queue_dropped.load(Ordering::Relaxed), 8);
        // Sonraki taze frame normal gider.
        assert_eq!(tx.try_send(&audio_dg(30, 30 * 960)), SendOutcome::Queued);
        let n = pump_once(
            &mut cons,
            &mut work,
            &policy,
            &last_ts,
            &counters,
            true,
            |b| {
                sent.push(DatagramHeader::decode(b).unwrap().seq);
                true
            },
        );
        assert_eq!(n, 1);
        assert_eq!(sent, vec![30]);
        // Referanssız (eski davranış) olsaydı derinlik sınırı en yeni 3 bayat frame'i gönderirdi.
        let stale: Vec<Option<u32>> = (0..8).map(|i| Some(i * 960)).collect();
        assert_eq!(policy.drop_count(&stale), 5);
    }

    #[test]
    fn tx_producer_drops_new_when_full_and_rejects_bad_sizes() {
        let (prod, mut cons) = rtrb::RingBuffer::<Slot>::new(4);
        let mut tx = TxProducer {
            prod,
            last_ts: Arc::new(AtomicU64::new(0)),
        };
        assert_eq!(tx.try_send(&[]), SendOutcome::Rejected);
        assert_eq!(
            tx.try_send(&[0u8; MAX_DATAGRAM_LEN + 1]),
            SendOutcome::Rejected
        );
        for i in 0..4u8 {
            assert_eq!(tx.try_send(&[i; 10]), SendOutcome::Queued);
        }
        assert_eq!(tx.try_send(&[9; 10]), SendOutcome::DroppedFull);
        // Kuyrukta en eski dördü var (yeni düştü); tüketici sırayla görür.
        for i in 0..4u8 {
            let s = cons.pop().unwrap();
            assert_eq!(s.bytes(), &[i; 10]);
        }
        assert!(cons.pop().is_err());
    }

    #[test]
    fn rx_consumer_copies_exact_length() {
        let (mut prod, cons) = rtrb::RingBuffer::<Slot>::new(2);
        let mut rx = RxConsumer { cons };
        let mut out = [0u8; MAX_DATAGRAM_LEN];
        assert_eq!(rx.try_recv(&mut out), None);
        let mut s = Slot::default();
        s.data[..3].copy_from_slice(&[1, 2, 3]);
        s.len = 3;
        prod.push(s).unwrap();
        assert_eq!(rx.try_recv(&mut out), Some(3));
        assert_eq!(&out[..3], &[1, 2, 3]);
    }
}
