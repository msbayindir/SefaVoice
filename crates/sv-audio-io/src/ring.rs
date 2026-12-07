//! Ses thread'leri ile pipeline arasındaki sınırlı `rtrb` SPSC halkaları (ARCHITECTURE §2).
//!
//! Platformdan bağımsızdır; Linux'ta test edilir. Tüm halkalar **aralıklı `f32`, cihaz
//! biçiminde** taşır ve yalnızca **tam kare** (tüm kanallar) yazar/okur/atar; böylece kanal
//! hizası hiçbir yolda bozulmaz.
//!
//! # Taşma sözleşmesi (T001; REVIEW T001-Y1)
//! - **Üretici** (ses callback'i) asla beklemez: halka doluysa sığmayan **yeni** örnekleri
//!   atar ve sayısını döndürür ([`sv_core::audio::CaptureSink`] sözleşmesi).
//! - Birikmeyi **tüketici** önler ([`CaptureConsumer::discard_stale`]): çekmeden önce
//!   1. doluluk hedefin (`target`) üstündeyse fazlayı **en eskiden** başlayarak atar;
//!   2. **ek olarak yaşa göre** atar: halkadaki en eski örneğin yaşı `max_age`'i aşıyorsa,
//!      yaşı sınırın altına inene kadar en eskiden atar.
//!
//! Yaş, cihazın kendi örnek saatiyle ölçülür (sistem çağrısı/duvar saati yok): üretici,
//! halkaya giren son örnekten **sonra** düşürmek zorunda kaldığı yeni örnek sayısını
//! (`stale_gap`) tek bir atomikte yayımlar. Halkadaki en eski örneğin yaşı
//! `stale_gap + doluluk` örnektir. Tüketici durup halka dolunca üretici yeniyi atar,
//! `stale_gap` büyür; tüketici uyanınca halkadaki **tüm** içerik bayatsa hepsini atar
//! (T001-Y1: "tüketici uyanınca hedef kadar bayat ses bir kez işlenebilir" kapanır).
//!
//! Okuma sırası (önce doluluk, sonra `stale_gap`) yarışta yaşı yalnızca **eksik**
//! tahmin edebilir (en çok bir üretici itmesi kadar); yani taze ses yanlışlıkla atılmaz.
//!
//! # Boyutlar
//! Kapasiteler ms cinsinden verilir ve [`MAX_RING_MS`] ile sınırlıdır; örnek sayısı cihaz
//! biçiminden hesaplanır (en kötü geçerli biçimde 384 kHz × 32 kanal × 2 s ≈ 94 MiB değil,
//! pratikte 48 kHz stereo × 200 ms = 19 200 `f32` ≈ 75 KiB). Önerilen değerler
//! [`DEFAULT_CAPTURE_RING_MS`], [`DEFAULT_RENDER_RING_MS`] ve [`CapturePolicy::default`]'tadır.

use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rtrb::RingBuffer;
use sv_core::audio::{CaptureInfo, CaptureSink, DeviceFormat, ReferenceSink, RenderSource};
use sv_core::error::AudioError;

/// Halka kapasitesinin üst sınırı (ms).
pub const MAX_RING_MS: u32 = 2_000;

/// Yakalama halkası varsayılan kapasitesi (ms). Gerekçe: hedef doluluğun (40 ms) beş katı;
/// TX pipeline'ının ~150 ms'lik bir takılmasını yeni örnek düşürmeden karşılar, takılma
/// bitince tüketici politikası fazlayı en eskiden atar.
pub const DEFAULT_CAPTURE_RING_MS: u32 = 200;

/// Render halkası varsayılan kapasitesi (ms). RX render talebiyle sürülür (ADR-006) ve
/// halkayı yalnızca alt eşiğin biraz üstüne doldurur; 200 ms yalnızca güvenlik payıdır.
pub const DEFAULT_RENDER_RING_MS: u32 = 200;

fn ring_samples(format: &DeviceFormat, ms: u32) -> Result<usize, AudioError> {
    format.validate()?;
    if ms == 0 || ms > MAX_RING_MS {
        return Err(AudioError::FormatUnsupported);
    }
    Ok(format.interleaved_samples_for_ms(ms))
}

#[inline]
fn floor_frames(n: usize, channels: usize) -> usize {
    n - n % channels
}

#[inline]
fn ceil_frames(n: usize, channels: usize) -> usize {
    n.div_ceil(channels).saturating_mul(channels)
}

// ---------------------------------------------------------------------------
// Yakalama halkası
// ---------------------------------------------------------------------------

/// Yakalama tüketicisinin birikme politikası.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturePolicy {
    /// Hedef doluluk (ms): çekmeden önce bunun üstü en eskiden atılır.
    pub target_ms: u32,
    /// Halkadaki en eski örneğin en büyük yaşı (ms).
    pub max_age_ms: u32,
}

impl Default for CapturePolicy {
    /// Hedef 40 ms (ARCHITECTURE §2: 2 × 20 ms frame), yaş sınırı 60 ms. Normal akışta
    /// (`stale_gap = 0`) yaş ≤ doluluk ≤ hedef olduğundan yaş kuralı yalnızca tüketici
    /// durup üretici yeni örnek atmaya başladığında devreye girer.
    fn default() -> Self {
        Self {
            target_ms: 40,
            max_age_ms: 60,
        }
    }
}

#[derive(Debug)]
struct CaptureShared {
    /// Halkadaki en yeni örnekten sonra üreticinin düşürdüğü örnek sayısı.
    stale_gap: AtomicU64,
}

/// Yakalama halkası oluşturur: üretici ses thread'ine ([`sv_core::audio::CaptureWiring`]),
/// tüketici TX pipeline'ına verilir.
pub fn capture_ring(
    format: &DeviceFormat,
    capacity_ms: u32,
    policy: CapturePolicy,
) -> Result<(CaptureProducer, CaptureConsumer), AudioError> {
    let capacity = ring_samples(format, capacity_ms)?;
    if policy.target_ms == 0 || policy.target_ms > capacity_ms {
        return Err(AudioError::FormatUnsupported);
    }
    let channels = usize::from(format.channels);
    let (p, c) = RingBuffer::new(capacity);
    let shared = Arc::new(CaptureShared {
        stale_gap: AtomicU64::new(0),
    });
    let target = format.interleaved_samples_for_ms(policy.target_ms);
    let max_age = format.interleaved_samples_for_ms(policy.max_age_ms.max(1));
    Ok((
        CaptureProducer {
            inner: p,
            channels,
            shared: Arc::clone(&shared),
        },
        CaptureConsumer {
            inner: c,
            channels,
            target,
            max_age: u64::try_from(max_age).unwrap_or(u64::MAX),
            shared,
            stale_dropped: 0,
        },
    ))
}

/// Yakalama halkasının üretici ucu ([`CaptureSink`]). Ses callback'inde çalışır.
#[derive(Debug)]
pub struct CaptureProducer {
    inner: rtrb::Producer<f32>,
    channels: usize,
    shared: Arc<CaptureShared>,
}

impl CaptureSink for CaptureProducer {
    /// RT güvenli: kopyalama + iki atomik. Sığmayan yeni örnekleri (ve kare hizasına
    /// uymayan kuyruğu) atar, sayısını döndürür.
    fn push_interleaved(&mut self, samples: &[f32], _info: CaptureInfo) -> usize {
        let whole = floor_frames(samples.len(), self.channels);
        let room = floor_frames(self.inner.slots(), self.channels);
        let mut n = whole.min(room);
        if n > 0 {
            let src = samples.get(..n).unwrap_or(&[]);
            if self.inner.push_entire_slice(src).is_err() {
                n = 0;
            }
        }
        let dropped = samples.len() - n;
        let gap = if n == 0 {
            self.shared
                .stale_gap
                .load(Ordering::Relaxed)
                .saturating_add(dropped as u64)
        } else {
            dropped as u64
        };
        self.shared.stale_gap.store(gap, Ordering::Release);
        dropped
    }
}

/// [`CaptureConsumer::discard_stale`] sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StaleDiscard {
    /// Hedef doluluk kuralıyla atılan örnek.
    pub by_target: usize,
    /// Yalnızca yaş kuralı yüzünden (hedefe ek olarak) atılan örnek.
    pub by_age: usize,
}

impl StaleDiscard {
    /// Toplam atılan örnek.
    pub const fn total(&self) -> usize {
        self.by_target + self.by_age
    }
}

/// Yakalama halkasının tüketici ucu (TX pipeline).
#[derive(Debug)]
pub struct CaptureConsumer {
    inner: rtrb::Consumer<f32>,
    channels: usize,
    target: usize,
    max_age: u64,
    shared: Arc<CaptureShared>,
    stale_dropped: u64,
}

impl CaptureConsumer {
    /// Okunabilir örnek (tam kare).
    pub fn available(&self) -> usize {
        floor_frames(self.inner.slots(), self.channels)
    }

    /// Kanal sayısı.
    pub const fn channels(&self) -> usize {
        self.channels
    }

    /// Hedef doluluk (örnek).
    pub const fn target_samples(&self) -> usize {
        self.target
    }

    /// Halkadaki en eski örneğin tahmini yaşı (örnek, cihaz saatinde).
    pub fn oldest_age_samples(&self) -> u64 {
        let occ = self.available() as u64;
        occ.saturating_add(self.shared.stale_gap.load(Ordering::Acquire))
    }

    /// Politikayı uygular: hedefin üstündeki ve yaş sınırını aşan en eski örnekleri atar.
    /// Her çekişten önce çağrılır. RT güvenli (allocation yok).
    pub fn discard_stale(&mut self) -> StaleDiscard {
        // Sıra önemli: önce doluluk, sonra gap (bkz. modül belgesi).
        let occ = self.available();
        let gap = self.shared.stale_gap.load(Ordering::Acquire);
        let by_target = occ.saturating_sub(self.target);
        let age = (occ as u64).saturating_add(gap);
        let by_age_total = usize::try_from(age.saturating_sub(self.max_age)).unwrap_or(usize::MAX);
        let k = ceil_frames(by_target.max(by_age_total), self.channels).min(occ);
        if k == 0 {
            return StaleDiscard::default();
        }
        let k = match self.inner.read_chunk(k) {
            Ok(chunk) => {
                chunk.commit_all();
                k
            }
            Err(_) => 0,
        };
        self.stale_dropped = self.stale_dropped.saturating_add(k as u64);
        let by_target = by_target.min(k);
        StaleDiscard {
            by_target,
            by_age: k - by_target,
        }
    }

    /// `out`'a en fazla `out.len()` (tam kare) örnek kopyalar; okunan sayıyı döndürür.
    /// Politika uygulamaz; önce [`Self::discard_stale`] çağrılmalıdır. RT güvenli.
    pub fn pop(&mut self, out: &mut [f32]) -> usize {
        let n = floor_frames(out.len().min(self.inner.slots()), self.channels);
        let Some(dst) = out.get_mut(..n) else {
            return 0;
        };
        match self.inner.pop_entire_slice(dst) {
            Ok(()) => n,
            Err(_) => 0,
        }
    }

    /// Bu tüketicinin şimdiye kadar attığı bayat örnek toplamı
    /// (`CallMetrics::capture_stale_samples_dropped`).
    pub const fn stale_samples_dropped(&self) -> u64 {
        self.stale_dropped
    }

    /// Halkadaki her şeyi atar (ör. biçim uyuşmazlığında yeniden açmadan önce). Sayılmaz.
    pub fn clear(&mut self) {
        let n = self.inner.slots();
        if let Ok(chunk) = self.inner.read_chunk(n) {
            chunk.commit_all();
        }
    }
}

// ---------------------------------------------------------------------------
// Render halkası
// ---------------------------------------------------------------------------

/// Render halkası oluşturur: üretici RX pipeline'ına, tüketici ([`RenderSource`]) render
/// akışına ([`sv_core::audio::RenderWiring`]) verilir.
pub fn render_ring(
    format: &DeviceFormat,
    capacity_ms: u32,
) -> Result<(RenderProducer, RenderConsumer), AudioError> {
    let capacity = ring_samples(format, capacity_ms)?;
    let channels = usize::from(format.channels);
    let (p, c) = RingBuffer::new(capacity);
    Ok((
        RenderProducer {
            inner: p,
            channels,
            capacity,
            dropped: 0,
        },
        RenderConsumer { inner: c, channels },
    ))
}

/// Render halkasının üretici ucu (RX pipeline).
#[derive(Debug)]
pub struct RenderProducer {
    inner: rtrb::Producer<f32>,
    channels: usize,
    capacity: usize,
    dropped: u64,
}

impl RenderProducer {
    /// Tam kareleri yazar; sığmayan **yeni** örnekleri atar (beklemez) ve sayısını döndürür.
    /// RT güvenli.
    pub fn push_interleaved(&mut self, samples: &[f32]) -> usize {
        let whole = floor_frames(samples.len(), self.channels);
        let room = floor_frames(self.inner.slots(), self.channels);
        let mut n = whole.min(room);
        if n > 0 {
            let src = samples.get(..n).unwrap_or(&[]);
            if self.inner.push_entire_slice(src).is_err() {
                n = 0;
            }
        }
        let dropped = samples.len() - n;
        self.dropped = self.dropped.saturating_add(dropped as u64);
        dropped
    }

    /// Halkadaki örnek (render tarafının henüz çekmediği).
    pub fn level(&self) -> usize {
        self.capacity - self.inner.slots()
    }

    /// Boş yer (tam kare).
    pub fn free(&self) -> usize {
        floor_frames(self.inner.slots(), self.channels)
    }

    /// Kapasite (örnek).
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Kanal sayısı.
    pub const fn channels(&self) -> usize {
        self.channels
    }

    /// Dolu halka yüzünden atılan örnek toplamı.
    pub const fn dropped_samples(&self) -> u64 {
        self.dropped
    }
}

/// Render halkasının tüketici ucu; render callback'i çeker.
#[derive(Debug)]
pub struct RenderConsumer {
    inner: rtrb::Consumer<f32>,
    channels: usize,
}

impl RenderSource for RenderConsumer {
    fn pull_interleaved(&mut self, out: &mut [f32]) -> usize {
        let n = floor_frames(out.len().min(self.inner.slots()), self.channels);
        let Some(dst) = out.get_mut(..n) else {
            return 0;
        };
        match self.inner.pop_entire_slice(dst) {
            Ok(()) => n,
            Err(_) => 0,
        }
    }

    fn available(&self) -> usize {
        floor_frames(self.inner.slots(), self.channels)
    }
}

// ---------------------------------------------------------------------------
// AEC referans halkası (varsayılan kapalı)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
struct RefMark {
    qpc_100ns: u64,
    len: usize,
}

/// AEC referans halkası oluşturur (render → TX; ADR-006, T008 tüketir).
/// `max_blocks`: kuyrukta bekleyebilecek en fazla render bloğu (zaman damgası) sayısı.
pub fn reference_ring(
    format: &DeviceFormat,
    capacity_ms: u32,
    max_blocks: usize,
) -> Result<(ReferenceProducer, ReferenceConsumer), AudioError> {
    let capacity = ring_samples(format, capacity_ms)?;
    if max_blocks == 0 || max_blocks > 4_096 {
        return Err(AudioError::FormatUnsupported);
    }
    let (sp, sc) = RingBuffer::new(capacity);
    let (mp, mc) = RingBuffer::new(max_blocks);
    let dropped = Arc::new(AtomicU64::new(0));
    Ok((
        ReferenceProducer {
            samples: sp,
            marks: mp,
            dropped_blocks: Arc::clone(&dropped),
        },
        ReferenceConsumer {
            samples: sc,
            marks: mc,
            dropped_blocks: dropped,
        },
    ))
}

/// AEC referans halkasının üretici ucu ([`ReferenceSink`]); render callback'inde çalışır.
#[derive(Debug)]
pub struct ReferenceProducer {
    samples: rtrb::Producer<f32>,
    marks: rtrb::Producer<RefMark>,
    dropped_blocks: Arc<AtomicU64>,
}

impl ReferenceSink for ReferenceProducer {
    /// Bloğun tamamına yer yoksa bloğu atar (sayılır); parça yazmaz. RT güvenli.
    fn push_reference(&mut self, samples: &[f32], qpc_100ns: u64) {
        if samples.is_empty() {
            return;
        }
        if self.samples.slots() < samples.len() || self.marks.is_full() {
            self.dropped_blocks.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // Önce örnekler, sonra işaret: tüketici işareti görünce örneklerin hazır olduğunu bilir.
        if self.samples.push_entire_slice(samples).is_err()
            || self
                .marks
                .push(RefMark {
                    qpc_100ns,
                    len: samples.len(),
                })
                .is_err()
        {
            self.dropped_blocks.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Okunan referans bloğu bilgisi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferenceBlock {
    /// Bloğun cihaza yazıldığı QPC zamanı (100 ns).
    pub qpc_100ns: u64,
    /// `out`'a kopyalanan örnek.
    pub copied: usize,
    /// `out` kısa olduğu için atılan örnek.
    pub truncated: usize,
}

/// AEC referans halkasının tüketici ucu.
#[derive(Debug)]
pub struct ReferenceConsumer {
    samples: rtrb::Consumer<f32>,
    marks: rtrb::Consumer<RefMark>,
    dropped_blocks: Arc<AtomicU64>,
}

impl ReferenceConsumer {
    /// Sıradaki bloğu `out`'a kopyalar; blok yoksa `None`. RT güvenli.
    pub fn pop_block(&mut self, out: &mut [f32]) -> Option<ReferenceBlock> {
        let mark = self.marks.pop().ok()?;
        let len = mark.len.min(self.samples.slots());
        let copied = len.min(out.len());
        if let Some(dst) = out.get_mut(..copied)
            && self.samples.pop_entire_slice(dst).is_err()
        {
            return None;
        }
        let truncated = len - copied;
        if truncated > 0
            && let Ok(chunk) = self.samples.read_chunk(truncated)
        {
            chunk.commit_all();
        }
        Some(ReferenceBlock {
            qpc_100ns: mark.qpc_100ns,
            copied,
            truncated,
        })
    }

    /// Yer olmadığı için atılan blok sayısı.
    pub fn dropped_blocks(&self) -> u64 {
        self.dropped_blocks.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_core::audio::SampleFormat;

    fn fmt(rate: u32, ch: u16) -> DeviceFormat {
        DeviceFormat {
            sample_rate_hz: rate,
            channels: ch,
            sample_format: SampleFormat::F32,
        }
    }

    /// En düşük geçerli hız, mono: 1 ms = 8 örnek.
    fn khz_mono() -> DeviceFormat {
        fmt(8_000, 1)
    }

    #[test]
    fn config_validation() {
        let f = fmt(48_000, 2);
        assert!(capture_ring(&f, 0, CapturePolicy::default()).is_err());
        assert!(capture_ring(&f, MAX_RING_MS + 1, CapturePolicy::default()).is_err());
        let p = CapturePolicy {
            target_ms: 300,
            max_age_ms: 400,
        };
        assert!(capture_ring(&f, 200, p).is_err());
        let p0 = CapturePolicy {
            target_ms: 0,
            max_age_ms: 10,
        };
        assert!(capture_ring(&f, 200, p0).is_err());
        let bad = DeviceFormat { channels: 0, ..f };
        assert!(render_ring(&bad, 100).is_err());
        assert!(reference_ring(&f, 100, 0).is_err());
        let (_p, c) = capture_ring(&f, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default()).unwrap();
        assert_eq!(c.target_samples(), 40 * 48 * 2);
        assert_eq!(c.channels(), 2);
    }

    #[test]
    fn producer_keeps_frame_alignment_and_drops_newest() {
        // 8 kHz stereo, 1 ms = 16 örnek kapasite.
        let f = fmt(8_000, 2);
        let (mut p, mut c) = capture_ring(
            &f,
            1,
            CapturePolicy {
                target_ms: 1,
                max_age_ms: 1,
            },
        )
        .unwrap();
        let data: Vec<f32> = (0..21).map(|i| i as f32).collect();
        // 21 örnek: 10 tam kare = 20 örnek; kapasite 16 → 16 yazılır, 5 atılır.
        let dropped = p.push_interleaved(&data, CaptureInfo::default());
        assert_eq!(dropped, 5);
        let mut out = [0f32; 32];
        assert_eq!(c.pop(&mut out), 16);
        // Atılanlar en yenilerdir: yazılan ilk 16 örnek sırayla gelir.
        assert_eq!(&out[..16], &data[..16]);
        // Tek kanallı olmayan çıktı tamponu da kare hizalı okunur.
        p.push_interleaved(&data[..6], CaptureInfo::default());
        assert_eq!(c.pop(&mut out[..5]), 4);
        assert_eq!(&out[..4], &data[..4]);
    }

    #[test]
    fn consumer_discards_oldest_above_target() {
        let f = khz_mono();
        // kapasite 100 ms = 800 örnek @8 kHz. Hedef 10 ms = 80, yaş 100 ms.
        let (mut p, mut c) = capture_ring(
            &f,
            100,
            CapturePolicy {
                target_ms: 10,
                max_age_ms: 100,
            },
        )
        .unwrap();
        let data: Vec<f32> = (0..300).map(|i| i as f32).collect();
        assert_eq!(p.push_interleaved(&data, CaptureInfo::default()), 0);
        let d = c.discard_stale();
        assert_eq!(
            d,
            StaleDiscard {
                by_target: 220,
                by_age: 0
            }
        );
        let mut out = vec![0f32; 300];
        assert_eq!(c.pop(&mut out), 80);
        // Kalanlar en yeni 80 örnek: en eskiler atıldı.
        assert_eq!(&out[..80], &data[220..]);
        assert_eq!(c.stale_samples_dropped(), 220);
    }

    /// T001-Y1: tüketici durur, halka dolar, üretici yeniyi atmaya devam eder. Uyanan tüketici
    /// yalnızca doluluk kuralıyla hedef kadar (bayat) ses işlerdi; yaş kuralı hepsini atar.
    #[test]
    fn consumer_discards_by_age_after_stall_y1() {
        let f = khz_mono(); // 8 örnek/ms
        let (mut p, mut c) = capture_ring(
            &f,
            100, // 800 örnek
            CapturePolicy {
                target_ms: 40,  // 320
                max_age_ms: 60, // 480
            },
        )
        .unwrap();
        let period = [0.5f32; 80]; // 10 ms
        // Tüketici 300 ms durur: ilk 100 ms halkayı doldurur, sonraki 200 ms atılır.
        let mut dropped = 0;
        for _ in 0..30 {
            dropped += p.push_interleaved(&period, CaptureInfo::default());
        }
        assert_eq!(dropped, 1600);
        assert_eq!(c.available(), 800);
        // En eski örneğin yaşı: 800 (halka) + 1600 (sonradan atılan) = 2400 örnek = 300 ms.
        assert_eq!(c.oldest_age_samples(), 2400);
        let d = c.discard_stale();
        // Hedef kuralı tek başına 480 atar ve 320 bayat örnek (≥ 200 ms yaşında) bırakırdı;
        // yaş kuralı kalan 320'yi de atar.
        assert_eq!(
            d,
            StaleDiscard {
                by_target: 480,
                by_age: 320
            }
        );
        assert_eq!(c.available(), 0);
        // Üretici yeniden yazar; taze veride yaş kuralı tetiklenmez.
        assert_eq!(p.push_interleaved(&period, CaptureInfo::default()), 0);
        assert_eq!(c.oldest_age_samples(), 80);
        assert_eq!(c.discard_stale(), StaleDiscard::default());
        assert_eq!(c.available(), 80);
    }

    /// Kısa takılma (halka dolmadan): içerik taze olduğundan yalnızca hedef kuralı çalışır ve
    /// en yeni `target` kadar ses korunur.
    #[test]
    fn short_stall_keeps_newest_target() {
        let f = khz_mono();
        let (mut p, mut c) = capture_ring(&f, 100, CapturePolicy::default()).unwrap();
        for i in 0..6 {
            p.push_interleaved(&[i as f32; 80], CaptureInfo::default());
        }
        let d = c.discard_stale();
        assert_eq!(
            d,
            StaleDiscard {
                by_target: 160,
                by_age: 0
            }
        );
        let mut out = [0f32; 400];
        assert_eq!(c.pop(&mut out), 320);
        assert_eq!(out[0], 2.0);
        assert_eq!(out[319], 5.0);
    }

    /// Kısmi itme: halkaya girenlerden sonra atılan yeni örnekler `stale_gap` olur.
    #[test]
    fn partial_push_sets_gap_to_dropped_tail() {
        let f = khz_mono();
        let (mut p, mut c) = capture_ring(
            &f,
            10, // 80
            CapturePolicy {
                target_ms: 10,
                max_age_ms: 10,
            },
        )
        .unwrap();
        assert_eq!(p.push_interleaved(&[1.0; 60], CaptureInfo::default()), 0);
        assert_eq!(p.push_interleaved(&[2.0; 40], CaptureInfo::default()), 20);
        assert_eq!(c.oldest_age_samples(), 100);
        // Yaş sınırı 80: en eski 20 örnek yaş kuralıyla atılır.
        assert_eq!(
            c.discard_stale(),
            StaleDiscard {
                by_target: 0,
                by_age: 20
            }
        );
        let mut out = [0f32; 80];
        assert_eq!(c.pop(&mut out), 60);
        assert_eq!(out[0], 1.0);
        assert_eq!(out[59], 2.0);
    }

    #[test]
    fn age_discard_is_frame_aligned() {
        let f = fmt(8_000, 2); // 16 örnek/ms
        let (mut p, mut c) = capture_ring(
            &f,
            10,
            CapturePolicy {
                target_ms: 10,
                max_age_ms: 5,
            },
        )
        .unwrap();
        // 7 kare (14 örnek)
        p.push_interleaved(&[0.0; 14], CaptureInfo::default());
        // 151 örnek: 146'sı sığar, 5'i (biri kare hizasız kuyruk) atılır → gap 5 (tek sayı).
        assert_eq!(p.push_interleaved(&[0.0; 151], CaptureInfo::default()), 5);
        let d = c.discard_stale();
        // Yaş 160 + 5 = 165, sınır 80 → 85 örnek; tam kareye yukarı yuvarlanır → 86.
        assert_eq!(d.total(), 86);
        assert_eq!(c.available() % 2, 0);
    }

    #[test]
    fn render_ring_pull_and_wake_level() {
        let f = fmt(8_000, 2);
        let (mut p, mut c) = render_ring(&f, 10).unwrap(); // 160 örnek
        assert_eq!(c.available(), 0);
        let mut out = [9f32; 32];
        assert_eq!(c.pull_interleaved(&mut out), 0);
        let data: Vec<f32> = (0..200).map(|i| i as f32).collect();
        assert_eq!(p.push_interleaved(&data), 40);
        assert_eq!(p.dropped_samples(), 40);
        assert_eq!(p.level(), 160);
        assert_eq!(p.free(), 0);
        assert_eq!(c.available(), 160);
        assert_eq!(c.pull_interleaved(&mut out), 32);
        assert_eq!(&out[..], &data[..32]);
        assert_eq!(p.level(), 128);
        // Hizasız çıktı tamponu: 5 → 4.
        assert_eq!(c.pull_interleaved(&mut out[..5]), 4);
        assert_eq!(p.capacity(), 160);
        assert_eq!(p.channels(), 2);
    }

    #[test]
    fn reference_ring_blocks_with_timestamps() {
        let f = fmt(8_000, 1);
        let (mut p, mut c) = reference_ring(&f, 10, 2).unwrap(); // 80 örnek, 2 blok
        p.push_reference(&[1.0; 30], 1_000);
        p.push_reference(&[2.0; 30], 2_000);
        // İşaret kuyruğu dolu → atılır.
        p.push_reference(&[3.0; 10], 3_000);
        assert_eq!(c.dropped_blocks(), 1);
        let mut out = [0f32; 20];
        let b = c.pop_block(&mut out).unwrap();
        assert_eq!(
            b,
            ReferenceBlock {
                qpc_100ns: 1_000,
                copied: 20,
                truncated: 10
            }
        );
        assert!(out.iter().all(|s| *s == 1.0));
        let mut out = [0f32; 40];
        let b = c.pop_block(&mut out).unwrap();
        assert_eq!((b.qpc_100ns, b.copied, b.truncated), (2_000, 30, 0));
        assert!(out[..30].iter().all(|s| *s == 2.0));
        assert!(c.pop_block(&mut out).is_none());
        // Örnek halkası yetmezse blok atılır, parça yazılmaz.
        p.push_reference(&[4.0; 81], 4_000);
        assert_eq!(c.dropped_blocks(), 2);
        assert!(c.pop_block(&mut out).is_none());
        p.push_reference(&[], 5_000);
        assert!(c.pop_block(&mut out).is_none());
    }

    #[test]
    fn clear_empties_without_counting() {
        let f = khz_mono();
        let (mut p, mut c) = capture_ring(
            &f,
            10,
            CapturePolicy {
                target_ms: 10,
                max_age_ms: 20,
            },
        )
        .unwrap();
        p.push_interleaved(&[0.0; 50], CaptureInfo::default());
        c.clear();
        assert_eq!(c.available(), 0);
        assert_eq!(c.stale_samples_dropped(), 0);
    }
}
