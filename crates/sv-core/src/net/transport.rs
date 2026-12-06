//! `Transport` sözleşmesi (ADR-001, ADR-001 Ek A, ARCHITECTURE §2).
//!
//! quinn'in `Connection::send_datagram` çağrısı içeride kilit alır; bu yüzden TX sıcak
//! yolu `Transport`'a doğrudan dokunmaz. Sözleşme ikiye ayrılır:
//!
//! - **Sıcak yol uçları** ([`DatagramSender`], [`DatagramReceiver`]): TX/RX pipeline
//!   thread'lerinde çağrılır; önceden ayrılmış, sınırlı, kilitsiz kuyruklardır (SPSC,
//!   `rtrb`).
//! - **Bağlantı tutamacı** ([`Transport`]): motor/oturum thread'inden çağrılır; kontrol
//!   mesajları, olaylar, yol istatistikleri ve kapatma. Bloklamaz; ağ runtime'ı (tokio)
//!   arkada çalışır ve olay geldiğinde kayıtlı [`WakeSignal`]'i tetikler.
//!
//! ## Taşma sözleşmesi (iki yön için de)
//! - Kuyruk **sınırlıdır**; büyütülmez.
//! - **Birikme tüketici tarafında önlenir:** tüketici her çekişte kuyruk doluluğu hedefin
//!   üstündeyse fazlalığı **en eskiden** başlayarak atar ve sayar, sonra kalanı işler. TX
//!   yönünde tüketici ağ runtime'ıdır (hedef doluluk `sv-net`'te, T004; sayaç
//!   [`PathStats::datagrams_dropped_tx_queue`]); RX yönünde tüketici RX pipeline'ı /
//!   jitter buffer'dır (geç kalan paketi o atar ve sayar).
//! - **Üretici beklemez:** dolu kuyrukla karşılaşırsa (yalnızca tüketici durmuşsa olur) yeni
//!   öğeyi hemen atar ve sayar ([`SendOutcome::DroppedFull`]). SPSC üreticisi kuyruktaki
//!   eski öğeye dokunamaz; bu yüzden "en eskiyi at" tüketicinin işidir.
//! - Hiçbir tarafta bloklama ya da sınırsız birikme yoktur; eski ses yeniden gönderilmez.
//!
//! Dinleme/arama, kimlik ve davet API'si `sv-net`'in somut tipleridir (T004/T010);
//! bozma katmanı bu trait'leri sarmalar.
//!
//! ```
//! use sv_core::net::datagram::{encode_audio, AudioFlags, MAX_DATAGRAM_LEN};
//! use sv_core::net::transport::{DatagramReceiver, DatagramSender, SendOutcome};
//!
//! const SLOTS: usize = 4;
//!
//! /// Önceden ayrılmış, 4 yuvalı halka (tek thread'li model; gerçekte `rtrb` SPSC).
//! struct Ring {
//!     slots: [[u8; MAX_DATAGRAM_LEN]; SLOTS],
//!     lens: [usize; SLOTS],
//!     head: usize,
//!     len: usize,
//! }
//!
//! impl Ring {
//!     fn pop(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
//!         if self.len == 0 {
//!             return None;
//!         }
//!         let n = self.lens[self.head];
//!         out[..n].copy_from_slice(&self.slots[self.head][..n]);
//!         self.head = (self.head + 1) % SLOTS;
//!         self.len -= 1;
//!         Some(n)
//!     }
//! }
//!
//! // Üretici (TX pipeline): dolu kuyrukta yeni öğeyi beklemeden atar.
//! impl DatagramSender for Ring {
//!     fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
//!         if datagram.is_empty() || datagram.len() > MAX_DATAGRAM_LEN {
//!             return SendOutcome::Rejected;
//!         }
//!         if self.len == SLOTS {
//!             return SendOutcome::DroppedFull;
//!         }
//!         let tail = (self.head + self.len) % SLOTS;
//!         self.slots[tail][..datagram.len()].copy_from_slice(datagram);
//!         self.lens[tail] = datagram.len();
//!         self.len += 1;
//!         SendOutcome::Queued
//!     }
//! }
//!
//! impl DatagramReceiver for Ring {
//!     fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
//!         self.pop(out)
//!     }
//! }
//!
//! /// Tüketici (ağ runtime'ı): hedefin üstündeki en eski öğeleri atar ve sayar.
//! fn trim_to_target(ring: &mut Ring, target: usize, dropped: &mut u64) {
//!     let mut scratch = [0u8; MAX_DATAGRAM_LEN];
//!     while ring.len > target {
//!         ring.pop(&mut scratch);
//!         *dropped += 1;
//!     }
//! }
//!
//! let mut ring = Ring { slots: [[0; MAX_DATAGRAM_LEN]; SLOTS], lens: [0; SLOTS], head: 0, len: 0 };
//! let mut buf = [0u8; MAX_DATAGRAM_LEN];
//! // Tüketici durmuş: 5. datagram üreticide düşer (seq 4).
//! for seq in 0..5u16 {
//!     let n = encode_audio(AudioFlags::empty(), seq, 960 * u32::from(seq), &[0xF8], &mut buf)
//!         .unwrap();
//!     let expected = if seq < 4 { SendOutcome::Queued } else { SendOutcome::DroppedFull };
//!     assert_eq!(ring.try_send(&buf[..n]), expected);
//! }
//! // Tüketici uyanır: hedef 2 → en eski iki datagram (seq 0, 1) atılır.
//! let mut stale = 0u64;
//! trim_to_target(&mut ring, 2, &mut stale);
//! assert_eq!(stale, 2);
//! let n = ring.try_recv(&mut buf).unwrap();
//! assert_eq!(&buf[2..4], &2u16.to_be_bytes());
//! assert_eq!(n, 9);
//! ```

use std::sync::Arc;

use crate::error::TransportError;
use crate::net::CloseCode;
use crate::net::control::ControlMessage;
use crate::net::datagram::MAX_DATAGRAM_LEN;
use crate::redact::PublicKey;
use crate::signal::WakeSignal;

/// [`DatagramSender::try_send`] sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SendOutcome {
    /// Kuyruğa alındı.
    Queued,
    /// Kuyruk doluydu (tüketici durmuş): bu **yeni** datagram beklemeden atıldı. Çağıran
    /// sayar ([`crate::metrics::CallMetrics::tx_dropped_queue_full`]); yeniden denemez.
    DroppedFull,
    /// Reddedildi (boyut sınırı aşıldı ya da bağlantı kapalı); hiçbir şey kuyruğa alınmadı.
    Rejected,
}

/// TX sıcak yolu gönderim ucu (SPSC üretici).
///
/// **Gerçek zamanlı sözleşme:** `try_send` datagramı önceden ayrılmış bir yuvaya kopyalar;
/// allocation yapmaz, kilit almaz, bloklamaz, sistem çağrısı yapmaz. Kuyruk doluysa yeni
/// datagramı atar ve [`SendOutcome::DroppedFull`] döndürür (modül belgesindeki taşma
/// sözleşmesi). Tüketici ağ runtime'ındadır: hedef doluluğun üstündeki en eski datagramları
/// atar, kalanı quinn'e `send_datagram` ile verir.
pub trait DatagramSender: Send {
    /// Datagramı (başlık dahil, ≤ [`MAX_DATAGRAM_LEN`] B) kuyruğa kopyalar.
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome;
}

/// RX sıcak yolu alım ucu (SPSC tüketici). Üretici ağ runtime'ındadır.
///
/// **Gerçek zamanlı sözleşme:** `try_recv` allocation yapmaz, kilit almaz, bloklamaz.
/// `Bağlı` (ya da geçici bağlı) durumundan önce gelen datagramlar üretici tarafında atılır
/// ve bu uca hiç ulaşmaz (ARCHITECTURE §3). Üretici (ağ runtime'ı) kuyruğu dolu bulursa yeni
/// datagramı beklemeden atar ve [`PathStats::datagrams_dropped_rx`]'te sayar; geç kalan
/// eski paketleri tüketici (jitter buffer) atar.
pub trait DatagramReceiver: Send {
    /// Sıradaki datagramı `out`'a kopyalar ve uzunluğunu döndürür; yoksa `None`.
    fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize>;
}

/// Pipeline'a bir kez verilen sıcak yol uçları.
pub struct DatagramChannels {
    /// TX pipeline thread'inin gönderim ucu.
    pub sender: Box<dyn DatagramSender>,
    /// RX pipeline thread'inin alım ucu.
    pub receiver: Box<dyn DatagramReceiver>,
}

impl core::fmt::Debug for DatagramChannels {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("DatagramChannels")
    }
}

/// Bağlantı olayı.
#[derive(Debug, Clone, Copy)]
pub enum TransportEvent {
    /// Eşten kontrol mesajı geldi (çerçeve ve boyut denetimi yapılmış).
    Control(ControlMessage),
    /// Bağlantı kapandı.
    Closed {
        /// Biliniyorsa uygulama kapanış kodu.
        code: Option<CloseCode>,
        /// Kapanışı eş mi başlattı.
        by_peer: bool,
    },
}

/// Yol istatistikleri anlık görüntüsü (quinn `PathStats` + kuyruk sayaçları; T009 girdisi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PathStats {
    /// Düzgünleştirilmiş RTT (µs).
    pub rtt_us: u32,
    /// Gözlenen en küçük RTT (µs); `rtt_us - min_rtt_us` kuyruk gecikmesi sinyalidir.
    pub min_rtt_us: u32,
    /// Tıkanıklık penceresi (B).
    pub cwnd_bytes: u64,
    /// Gönderilen QUIC paketi.
    pub sent_packets: u64,
    /// Kayıp sayılan QUIC paketi.
    pub lost_packets: u64,
    /// Kayıp sayılan bayt.
    pub lost_bytes: u64,
    /// Tıkanıklık olayı sayısı.
    pub congestion_events: u64,
    /// Gönderilen UDP bayt (QUIC ek yükü dahil).
    pub udp_tx_bytes: u64,
    /// Alınan UDP bayt.
    pub udp_rx_bytes: u64,
    /// quinn gönderim tamponunda atılan datagram (pencere/pacer yüzünden).
    pub datagrams_dropped_send_buffer: u64,
    /// TX SPSC kuyruğunda tüketicinin (ağ runtime'ı) hedef doluluğun üstünde bulup attığı
    /// en eski datagram. Üreticinin dolu kuyrukta attığı yeni datagramlar ayrı sayılır
    /// ([`crate::metrics::CallMetrics::tx_dropped_queue_full`]).
    pub datagrams_dropped_tx_queue: u64,
    /// RX tarafında boyut/biçim denetiminden, `Bağlı` öncesi geldiği için ya da RX kuyruğu
    /// dolu olduğu için (üretici, yeni datagramı) atılan datagram.
    pub datagrams_dropped_rx: u64,
}

/// Kurulmuş bir eş bağlantısının tutamacı (motor/oturum thread'i).
///
/// Tüm yöntemler bloklamaz. Kontrol gönderim kuyruğu sınırlıdır; dolarsa
/// [`TransportError::ControlQueueFull`] döner (kuyruk büyütülmez).
///
/// Örnek: sahte bir tutamaç (gerçeği `sv-net`, T004). Kontrol kuyruğu sabit kapasitelidir.
///
/// ```
/// use std::sync::Arc;
/// use sv_core::error::TransportError;
/// use sv_core::net::CloseCode;
/// use sv_core::net::control::ControlMessage;
/// use sv_core::net::transport::*;
/// use sv_core::redact::PublicKey;
/// use sv_core::signal::WakeSignal;
///
/// struct Fake {
///     queued: [Option<ControlMessage>; 2],
///     closed: Option<CloseCode>,
///     signal: Option<Arc<dyn WakeSignal>>,
/// }
///
/// impl Transport for Fake {
///     fn take_datagram_channels(&mut self) -> Option<DatagramChannels> { None }
///     fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError> {
///         if self.closed.is_some() {
///             return Err(TransportError::Closed(self.closed));
///         }
///         let slot = self.queued.iter_mut().find(|s| s.is_none());
///         let slot = slot.ok_or(TransportError::ControlQueueFull)?;
///         *slot = Some(*message);
///         Ok(())
///     }
///     fn poll_event(&mut self) -> Option<TransportEvent> {
///         self.closed.take().map(|code| TransportEvent::Closed { code: Some(code), by_peer: false })
///     }
///     fn set_event_signal(&mut self, signal: Arc<dyn WakeSignal>) { self.signal = Some(signal); }
///     fn peer_public_key(&self) -> Option<PublicKey> { None }
///     fn path_stats(&self) -> PathStats { PathStats::default() }
///     fn close(&mut self, code: CloseCode) {
///         if self.closed.is_none() {
///             self.closed = Some(code);
///         }
///     }
/// }
///
/// let mut t = Fake { queued: [None, None], closed: None, signal: None };
/// let mute = ControlMessage::MediaState { muted: true, deafened: false };
/// assert!(t.send_control(&mute).is_ok());
/// assert!(t.send_control(&mute).is_ok());
/// // Kuyruk sınırlı: büyütülmez, hata döner.
/// assert!(matches!(t.send_control(&mute), Err(TransportError::ControlQueueFull)));
/// t.close(CloseCode::Normal);
/// assert!(matches!(t.poll_event(), Some(TransportEvent::Closed { code: Some(CloseCode::Normal), .. })));
/// ```
pub trait Transport: Send {
    /// Sıcak yol uçlarını bir kez verir; ikinci çağrı `None`.
    fn take_datagram_channels(&mut self) -> Option<DatagramChannels>;

    /// Kontrol mesajını sınırlı gönderim kuyruğuna koyar.
    fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError>;

    /// Sıradaki olayı döndürür; yoksa `None`.
    fn poll_event(&mut self) -> Option<TransportEvent>;

    /// Olay geldiğinde tetiklenecek sinyali kaydeder (öncekinin yerini alır).
    fn set_event_signal(&mut self, signal: Arc<dyn WakeSignal>);

    /// Eşin TLS oturumundan alınan kimlik anahtarı (asla `Auth` mesajından değil).
    fn peer_public_key(&self) -> Option<PublicKey>;

    /// Güncel yol istatistikleri.
    fn path_stats(&self) -> PathStats;

    /// Bağlantıyı verilen kodla kapatır. Tekrarlı çağrı etkisizdir.
    fn close(&mut self, code: CloseCode);
}
