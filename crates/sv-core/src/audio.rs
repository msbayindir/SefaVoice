//! Ses sözleşmeleri: frame tipi, cihaz biçimi ve uzlaşması, `AudioBackend` (ADR-003, ADR-006).
//!
//! **İç biçim:** 48 kHz, mono, `f32`. Pipeline aşamaları 10 ms'lik bloklarla
//! ([`BLOCK_10MS`]) çalışır; Opus frame'i 20 ms'dir ([`FRAME_20MS`]).
//!
//! **Biçim uzlaşması (ADR-003):** cihazın karışım biçimi (ör. 44.1 kHz, stereo, i16)
//! kabul edilir ve [`AudioStream::format`] ile bildirilir. Arka uç, örnekleri cihaz hızında
//! ve kanal sayısında, **aralıklı (interleaved) `f32`**'ye çevirerek verir/alır; mono
//! indirme ve 48 kHz'e çevirme pipeline'ın işidir. Biçim değişirse akış yeniden açılır.
//! Exclusive mode kullanılmaz.

use core::fmt;
use std::sync::Arc;

use crate::error::AudioError;
use crate::redact::Redacted;
use crate::signal::WakeSignal;

/// İç örnekleme hızı (Hz).
pub const SAMPLE_RATE_HZ: u32 = 48_000;

/// İç hızda milisaniye başına örnek.
pub const SAMPLES_PER_MS: usize = 48;

/// 10 ms blok (480 örnek): pipeline aşamalarının çağrı birimi.
pub const BLOCK_10MS: usize = 10 * SAMPLES_PER_MS;

/// 20 ms Opus frame'i (960 örnek).
pub const FRAME_20MS: usize = 20 * SAMPLES_PER_MS;

/// [`AudioFrame`] kapasitesi (örnek).
pub const MAX_FRAME_SAMPLES: usize = FRAME_20MS;

/// Geçersiz frame uzunluğu (kapasiteyi aşıyor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLenError {
    /// İstenen uzunluk.
    pub requested: usize,
}

impl fmt::Display for FrameLenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "audio frame length {} exceeds capacity {MAX_FRAME_SAMPLES}",
            self.requested
        )
    }
}

impl std::error::Error for FrameLenError {}

/// 48 kHz mono `f32` ses frame'i; sabit kapasiteli ([`MAX_FRAME_SAMPLES`]), allocation yok.
///
/// Kopyalanabilir (`Clone`) ama `Copy` değildir: büyük (≈ 3.8 KiB) bir değerin farkında
/// olmadan kopyalanmaması için. `Debug` ses içeriğini **basmaz** (ses kaydı yok kuralı).
#[derive(Clone)]
pub struct AudioFrame {
    samples: [f32; MAX_FRAME_SAMPLES],
    len: usize,
    timestamp: u32,
}

impl AudioFrame {
    /// Boş (uzunluğu 0) frame.
    pub const fn empty() -> Self {
        Self {
            samples: [0.0; MAX_FRAME_SAMPLES],
            len: 0,
            timestamp: 0,
        }
    }

    /// `len` örneklik sessiz frame; `len` kapasiteyi aşarsa hata.
    pub const fn silence(len: usize) -> Result<Self, FrameLenError> {
        if len > MAX_FRAME_SAMPLES {
            return Err(FrameLenError { requested: len });
        }
        Ok(Self {
            samples: [0.0; MAX_FRAME_SAMPLES],
            len,
            timestamp: 0,
        })
    }

    /// Kapasite (örnek).
    pub const fn capacity(&self) -> usize {
        MAX_FRAME_SAMPLES
    }

    /// Geçerli örnek sayısı.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Frame boş mu.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Geçerli örnekler.
    pub fn as_slice(&self) -> &[f32] {
        self.samples.get(..self.len).unwrap_or(&[])
    }

    /// Geçerli örnekler (değiştirilebilir).
    pub fn as_mut_slice(&mut self) -> &mut [f32] {
        self.samples.get_mut(..self.len).unwrap_or(&mut [])
    }

    /// Uzunluğu değiştirir; yeni örneklerin içeriği belirsizdir (önceki değerler kalır).
    pub fn set_len(&mut self, len: usize) -> Result<(), FrameLenError> {
        if len > MAX_FRAME_SAMPLES {
            return Err(FrameLenError { requested: len });
        }
        self.len = len;
        Ok(())
    }

    /// `src`'yi kopyalar ve uzunluğu `src.len()` yapar.
    pub fn copy_from(&mut self, src: &[f32]) -> Result<(), FrameLenError> {
        let Some(dst) = self.samples.get_mut(..src.len()) else {
            return Err(FrameLenError {
                requested: src.len(),
            });
        };
        dst.copy_from_slice(src);
        self.len = src.len();
        Ok(())
    }

    /// Geçerli örnekleri sıfırlar (uzunluk korunur).
    pub fn fill_silence(&mut self) {
        self.as_mut_slice().fill(0.0);
    }

    /// İlk örneğin 48 kHz zaman damgası (sarmalı).
    pub const fn timestamp(&self) -> u32 {
        self.timestamp
    }

    /// Zaman damgasını ayarlar.
    pub fn set_timestamp(&mut self, timestamp: u32) {
        self.timestamp = timestamp;
    }
}

impl Default for AudioFrame {
    fn default() -> Self {
        Self::empty()
    }
}

impl fmt::Debug for AudioFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioFrame")
            .field("len", &self.len)
            .field("timestamp", &self.timestamp)
            .finish_non_exhaustive()
    }
}

/// Akış yönü.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Mikrofon (yakalama).
    Capture,
    /// Hoparlör/kulaklık (oynatma).
    Render,
}

/// Cihazın karışım biçimindeki örnek türü.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    /// 32-bit kayan nokta.
    F32,
    /// 16-bit tamsayı.
    I16,
    /// 24-bit tamsayı, 3 baytlık paket.
    I24Packed,
    /// 24-bit tamsayı, 32-bit kap içinde.
    I24In32,
    /// 32-bit tamsayı.
    I32,
}

/// Cihazın uzlaşılmış karışım biçimi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceFormat {
    /// Örnekleme hızı (Hz).
    pub sample_rate_hz: u32,
    /// Kanal sayısı.
    pub channels: u16,
    /// Cihazdaki örnek türü (arka uç `f32`'ye çevirir).
    pub sample_format: SampleFormat,
}

impl DeviceFormat {
    /// Kabul edilen en düşük hız (Hz).
    pub const MIN_SAMPLE_RATE_HZ: u32 = 8_000;
    /// Kabul edilen en yüksek hız (Hz).
    pub const MAX_SAMPLE_RATE_HZ: u32 = 384_000;
    /// Kabul edilen en fazla kanal.
    pub const MAX_CHANNELS: u16 = 32;

    /// Biçimin desteklenen aralıkta olduğunu denetler.
    pub fn validate(&self) -> Result<(), AudioError> {
        let rate_ok =
            (Self::MIN_SAMPLE_RATE_HZ..=Self::MAX_SAMPLE_RATE_HZ).contains(&self.sample_rate_hz);
        let channels_ok = (1..=Self::MAX_CHANNELS).contains(&self.channels);
        if rate_ok && channels_ok {
            Ok(())
        } else {
            Err(AudioError::FormatUnsupported)
        }
    }

    /// Verilen süredeki aralıklı örnek sayısı (kanal × kare), yukarı yuvarlanmış.
    pub fn interleaved_samples_for_ms(&self, ms: u32) -> usize {
        let frames = u64::from(self.sample_rate_hz)
            .saturating_mul(u64::from(ms))
            .div_ceil(1000);
        let total = frames.saturating_mul(u64::from(self.channels));
        usize::try_from(total).unwrap_or(usize::MAX)
    }
}

/// Cihaz kimliği (WASAPI uç nokta kimliği). Kişisel veri sayılır: `Debug` içerik basmaz.
#[derive(Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceId(String);

impl DeviceId {
    /// Kimliği sarmalar.
    pub const fn new(id: String) -> Self {
        Self(id)
    }

    /// Kimliğe açık erişim (arka uç çağrıları için). Dönen değer loglanmamalıdır.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceId([REDACTED])")
    }
}

/// Listelenen bir cihaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Kimlik.
    pub id: DeviceId,
    /// Kullanıcıya gösterilecek ad (loglanmaz).
    pub name: Redacted<String>,
    /// Yön.
    pub direction: Direction,
    /// Bu yön için Windows varsayılan cihazı mı.
    pub is_default: bool,
    /// Uç nokta Bluetooth gibi görünüyor mu (HFP kalite uyarısı için; bilinmiyorsa `false`).
    pub likely_bluetooth: bool,
}

/// Açılacak cihazın seçimi.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DeviceSelector {
    /// Windows varsayılan (konsol/multimedya) cihazı.
    #[default]
    Default,
    /// Windows varsayılan iletişim cihazı.
    Communications,
    /// Kimliği verilen cihaz.
    Id(DeviceId),
}

/// WASAPI akış kategorisi (`AUDIO_STREAM_CATEGORY` alt kümesi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StreamCategory {
    /// `AudioCategory_Other`.
    #[default]
    Other,
    /// `AudioCategory_Communications` (Windows ducking tetikleyebilir).
    Communications,
    /// `AudioCategory_GameChat`.
    GameChat,
}

/// Akış açma seçenekleri. Varsayılanlar S6 gerçek cihaz ölçümüyle T002'de kesinleşir
/// (ADR-003 Ek A); buradakiler başlangıç değerleridir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOptions {
    /// Cihaz seçimi.
    pub device: DeviceSelector,
    /// İstenen periyot (ms). Başlangıç 10 ms.
    pub period_ms: u32,
    /// Akış kategorisi.
    pub category: StreamCategory,
    /// RAW (sinyal işleme atlamalı) kip istensin mi.
    pub raw: bool,
    /// `SetDuckingPreference(TRUE)` ile Windows ducking'inden çıkılsın mı.
    pub opt_out_of_ducking: bool,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            device: DeviceSelector::Default,
            period_ms: 10,
            category: StreamCategory::Other,
            raw: false,
            opt_out_of_ducking: true,
        }
    }
}

/// Yakalama paketiyle gelen zaman bilgisi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaptureInfo {
    /// Cihaz konumu QPC zamanı (100 ns birim); bilinmiyorsa 0.
    pub qpc_position_100ns: u64,
    /// WASAPI `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` bayrağı.
    pub discontinuity: bool,
}

/// Yakalama callback'inin yazdığı hedef (ör. `rtrb` SPSC üreticisi; T002).
///
/// **Gerçek zamanlı sözleşme:** allocation, kilit, log, sistem çağrısı yok.
///
/// **Taşma sözleşmesi:** halka sınırlıdır. Birikme **tüketici** (TX pipeline) tarafında
/// önlenir: tüketici her çekişte doluluk hedefin üstündeyse fazlalığı **en eskiden**
/// başlayarak atar ve sayar ([`crate::metrics::CallMetrics::capture_stale_samples_dropped`]).
/// Üretici (bu uç) beklemez: halka doluysa (yalnızca tüketici durmuşsa olur) sığmayan **yeni**
/// örnekleri hemen atar ve sayısını döndürür ([`AudioStreamCounters::overrun_samples`]).
/// Hiçbir tarafta bloklama ya da sınırsız birikme yoktur.
pub trait CaptureSink: Send {
    /// Cihaz biçiminde aralıklı `f32` örnekleri iletir.
    fn push_interleaved(&mut self, samples: &[f32], info: CaptureInfo) -> usize;
}

/// Render callback'inin okuduğu kaynak (RX pipeline'ının doldurduğu halka; T002/T005).
///
/// **Gerçek zamanlı sözleşme:** allocation, kilit, log, sistem çağrısı yok.
pub trait RenderSource: Send {
    /// `out`'a cihaz biçiminde aralıklı `f32` örnek yazar ve yazılan sayıyı döndürür.
    /// Kalan kısmı arka uç sessizlikle doldurur ve underrun sayar.
    fn pull_interleaved(&mut self, out: &mut [f32]) -> usize;
    /// Halkada hazır bekleyen aralıklı örnek sayısı (alt eşik denetimi için).
    fn available(&self) -> usize;
}

/// Render thread'inin cihaza yazdığı örneklerin kopyası (AEC referansı; varsayılan kapalı).
///
/// **Gerçek zamanlı sözleşme:** allocation, kilit, log, sistem çağrısı yok; yer yoksa atar.
pub trait ReferenceSink: Send {
    /// Cihaza yazılan aralıklı `f32` örnekleri, yazıldıkları QPC zamanıyla (100 ns) iletir.
    fn push_reference(&mut self, samples: &[f32], qpc_100ns: u64);
}

/// Yakalama akışına bağlanacak uçlar.
pub struct CaptureWiring {
    /// Örneklerin yazılacağı hedef.
    pub sink: Box<dyn CaptureSink>,
}

/// Render akışına bağlanacak uçlar (ADR-006 RX saat sözleşmesi).
pub struct RenderWiring {
    /// Örneklerin okunacağı kaynak.
    pub source: Box<dyn RenderSource>,
    /// Halka alt eşiğin altına inince RX pipeline'ını uyandıran sinyal.
    pub wake: Arc<dyn WakeSignal>,
    /// Alt eşik (ms): `source.available()` bunun altına inince `wake` çağrılır.
    pub wake_below_ms: u32,
    /// İsteğe bağlı AEC referans hedefi.
    pub reference: Option<Box<dyn ReferenceSink>>,
}

impl fmt::Debug for CaptureWiring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CaptureWiring")
    }
}

impl fmt::Debug for RenderWiring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderWiring")
            .field("wake_below_ms", &self.wake_below_ms)
            .field("reference", &self.reference.is_some())
            .finish_non_exhaustive()
    }
}

/// Akış sayaçları anlık görüntüsü.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioStreamCounters {
    /// Callback (paket) sayısı.
    pub callbacks: u64,
    /// Render: halka boşken sessizlik yazılan callback.
    pub underruns: u64,
    /// Yakalama: halka doluyken (tüketici durmuş) üreticinin attığı yeni örnek.
    pub overrun_samples: u64,
    /// `DATA_DISCONTINUITY` bayrağı sayısı.
    pub discontinuities: u64,
    /// Callback süresi periyodu aştığı durum sayısı.
    pub deadline_misses: u64,
}

/// Açık bir ses akışı. `Drop` akışı durdurur.
pub trait AudioStream: Send {
    /// Uzlaşılmış cihaz biçimi.
    fn format(&self) -> DeviceFormat;
    /// Akış yönü.
    fn direction(&self) -> Direction;
    /// Sayaçların anlık görüntüsü (kilitsiz okunur).
    fn counters(&self) -> AudioStreamCounters;
    /// Akışı durdurur; tekrarlı çağrı [`AudioError::StreamStopped`] döndürebilir.
    fn stop(&mut self) -> Result<(), AudioError>;
}

/// Ses G/Ç arka ucu (wasapi; sahte cihaz; cpal fallback'i). Sahibi T002.
///
/// Yöntemler RT thread'inde çağrılmaz. Arka uç, capture/render thread'lerini kendisi
/// başlatır, MMCSS'e **thread başlatılırken** kaydeder (ADR-003 Ek A) ve callback'lerde
/// yalnızca verilen uçları çağırır.
///
/// Örnek: tek frame'lik sahte bir arka uç (gerçek arka uç callback'i kendi thread'inde
/// çağırır; burada eşzamanlı gösterilir). Callback'ler yalnızca önceden ayrılmış
/// tamponlara dokunur.
///
/// ```
/// use sv_core::audio::*;
/// use sv_core::error::AudioError;
/// use sv_core::redact::Redacted;
///
/// /// Sabit kapasiteli hedef (üretici): dolunca sığmayan yeni örnekleri beklemeden atar
/// /// ve sayısını bildirir. En eskiyi atmak tüketicinin (TX pipeline) işidir.
/// struct Sink { buf: [f32; 480], len: usize }
/// impl CaptureSink for Sink {
///     fn push_interleaved(&mut self, samples: &[f32], _info: CaptureInfo) -> usize {
///         let room = self.buf.len() - self.len;
///         let n = samples.len().min(room);
///         self.buf[self.len..self.len + n].copy_from_slice(&samples[..n]);
///         self.len += n;
///         samples.len() - n
///     }
/// }
///
/// struct Stream { format: DeviceFormat, direction: Direction, counters: AudioStreamCounters }
/// impl AudioStream for Stream {
///     fn format(&self) -> DeviceFormat { self.format }
///     fn direction(&self) -> Direction { self.direction }
///     fn counters(&self) -> AudioStreamCounters { self.counters }
///     fn stop(&mut self) -> Result<(), AudioError> { Ok(()) }
/// }
///
/// struct FakeBackend { format: DeviceFormat }
/// impl AudioBackend for FakeBackend {
///     fn list_devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
///         Ok(vec![DeviceInfo {
///             id: DeviceId::new("fake".into()),
///             name: Redacted::new("Sahte".into()),
///             direction,
///             is_default: true,
///             likely_bluetooth: false,
///         }])
///     }
///     fn open_capture(
///         &mut self,
///         options: &StreamOptions,
///         mut wiring: CaptureWiring,
///     ) -> Result<Box<dyn AudioStream>, AudioError> {
///         self.format.validate()?;
///         // "Callback": cihaz biçiminde bir periyotluk sessizlik.
///         let period = [0.0f32; 960];
///         let n = self.format.interleaved_samples_for_ms(options.period_ms);
///         let dropped = wiring.sink.push_interleaved(&period[..n], CaptureInfo::default());
///         let counters = AudioStreamCounters {
///             callbacks: 1,
///             overrun_samples: dropped as u64,
///             ..Default::default()
///         };
///         Ok(Box::new(Stream { format: self.format, direction: Direction::Capture, counters }))
///     }
///     fn open_render(
///         &mut self,
///         _options: &StreamOptions,
///         _wiring: RenderWiring,
///     ) -> Result<Box<dyn AudioStream>, AudioError> {
///         Err(AudioError::DeviceNotFound)
///     }
/// }
///
/// // 44.1 kHz stereo i16 cihaz: arka uç aralıklı f32 verir; mono/48 kHz pipeline'ın işi.
/// let format = DeviceFormat { sample_rate_hz: 44_100, channels: 2, sample_format: SampleFormat::I16 };
/// let mut backend = FakeBackend { format };
/// assert_eq!(backend.list_devices(Direction::Capture).unwrap().len(), 1);
/// let wiring = CaptureWiring { sink: Box::new(Sink { buf: [0.0; 480], len: 0 }) };
/// let stream = backend.open_capture(&StreamOptions::default(), wiring).unwrap();
/// assert_eq!(stream.format(), format);
/// // 10 ms × 44.1 kHz × 2 kanal = 882 örnek; 480'lik halka (tüketici durmuş) sığmayan
/// // 402 yeni örneği atar ve sayar; beklemez, biriktirmez.
/// assert_eq!(stream.counters().overrun_samples, 402);
/// ```
pub trait AudioBackend {
    /// Yöndeki cihazları listeler.
    fn list_devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, AudioError>;

    /// Yakalama akışı açar.
    fn open_capture(
        &mut self,
        options: &StreamOptions,
        wiring: CaptureWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError>;

    /// Render akışı açar.
    fn open_render(
        &mut self,
        options: &StreamOptions,
        wiring: RenderWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn frame_constants() {
        assert_eq!(BLOCK_10MS, 480);
        assert_eq!(FRAME_20MS, 960);
        assert_eq!(AudioFrame::empty().capacity(), 960);
    }

    #[test]
    fn frame_length_is_bounded() {
        assert!(AudioFrame::silence(MAX_FRAME_SAMPLES + 1).is_err());
        let mut f = AudioFrame::silence(BLOCK_10MS).unwrap();
        assert_eq!(f.len(), BLOCK_10MS);
        assert!(f.as_slice().iter().all(|s| *s == 0.0));
        assert_eq!(
            f.set_len(MAX_FRAME_SAMPLES + 1),
            Err(FrameLenError {
                requested: MAX_FRAME_SAMPLES + 1
            })
        );
        assert_eq!(f.len(), BLOCK_10MS);
        let src = [0.25f32; FRAME_20MS + 1];
        assert!(f.copy_from(&src).is_err());
        f.copy_from(&src[..FRAME_20MS]).unwrap();
        assert_eq!(f.len(), FRAME_20MS);
        assert!(f.as_slice().iter().all(|s| *s == 0.25));
        f.fill_silence();
        assert!(f.as_slice().iter().all(|s| *s == 0.0));
        f.set_len(0).unwrap();
        assert!(f.is_empty());
        assert!(f.as_mut_slice().is_empty());
    }

    #[test]
    fn frame_debug_does_not_print_samples() {
        let mut f = AudioFrame::silence(4).unwrap();
        f.as_mut_slice().fill(0.123_456);
        f.set_timestamp(77);
        let dbg = format!("{f:?}");
        assert!(!dbg.contains("0.123"), "{dbg}");
        assert!(dbg.contains("77"));
    }

    #[test]
    fn device_format_validation_and_sizes() {
        let f = DeviceFormat {
            sample_rate_hz: 44_100,
            channels: 2,
            sample_format: SampleFormat::I16,
        };
        assert!(f.validate().is_ok());
        assert_eq!(f.interleaved_samples_for_ms(10), 882);
        assert_eq!(f.interleaved_samples_for_ms(1), 90); // 44.1 → 45 kare × 2
        // Aralık dışı/uç girdide bile taşma paniği yok (doğrulanmamış biçim de çağrılabilir).
        let huge = DeviceFormat {
            sample_rate_hz: u32::MAX,
            channels: u16::MAX,
            sample_format: SampleFormat::F32,
        };
        let _ = huge.interleaved_samples_for_ms(u32::MAX);
        let bad_rate = DeviceFormat {
            sample_rate_hz: 4_000,
            ..f
        };
        let bad_ch = DeviceFormat { channels: 0, ..f };
        assert_eq!(bad_rate.validate(), Err(AudioError::FormatUnsupported));
        assert_eq!(bad_ch.validate(), Err(AudioError::FormatUnsupported));
    }

    #[test]
    fn device_identity_is_redacted() {
        let info = DeviceInfo {
            id: DeviceId::new("{0.0.1.00000000}.{abcdef-SECRET-GUID}".to_owned()),
            name: Redacted::new("Kulaklik (Ahmet'in AirPods)".to_owned()),
            direction: Direction::Capture,
            is_default: true,
            likely_bluetooth: true,
        };
        let dbg = format!("{info:?}");
        assert!(!dbg.contains("SECRET"), "{dbg}");
        assert!(!dbg.contains("AirPods"), "{dbg}");
        assert_eq!(info.id.expose(), "{0.0.1.00000000}.{abcdef-SECRET-GUID}");
        let sel = DeviceSelector::Id(info.id.clone());
        assert!(!format!("{sel:?}").contains("SECRET"));
    }
}
