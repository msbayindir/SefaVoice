//! Akış başına kilitsiz sayaçlar ve callback süre histogramı.
//!
//! Ses thread'i yalnızca `Relaxed` atomik işlemler yapar (allocation, kilit, sistem çağrısı
//! yok); okuyucu (UI/denetleyici/araç) [`StreamMetrics::counters`] ve
//! [`StreamMetrics::histogram`] ile anlık görüntü alır. Deadline-miss sayısının tek kaynağı
//! histogramdır (`deadline_us` = akış periyodu).

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};

use sv_core::audio::AudioStreamCounters;
use sv_core::metrics::{DurationHistogram, HistogramSnapshot};

/// MMCSS kaydının durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MmcssState {
    /// Henüz denenmedi ya da arka uç MMCSS kullanmıyor (sahte cihaz).
    NotApplicable,
    /// Thread MMCSS görevine kaydedildi.
    Registered,
    /// Kayıt başarısız (ör. MMCSS servisi kapalı); akış normal öncelikle sürer.
    Failed,
}

/// Bir akışın RT sayaçları.
#[derive(Debug)]
pub struct StreamMetrics {
    callbacks: AtomicU64,
    packets: AtomicU64,
    frames: AtomicU64,
    underruns: AtomicU64,
    overrun_samples: AtomicU64,
    discontinuities: AtomicU64,
    device_errors: AtomicU64,
    event_timeouts: AtomicU64,
    last_error_hr: AtomicI32,
    mmcss_registered: AtomicBool,
    mmcss_failed: AtomicBool,
    histogram: DurationHistogram,
}

impl StreamMetrics {
    /// `deadline_us`: callback süresinin aşmaması gereken üst sınır (akış periyodu).
    pub fn new(deadline_us: u32) -> Self {
        Self {
            callbacks: AtomicU64::new(0),
            packets: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            overrun_samples: AtomicU64::new(0),
            discontinuities: AtomicU64::new(0),
            device_errors: AtomicU64::new(0),
            event_timeouts: AtomicU64::new(0),
            last_error_hr: AtomicI32::new(0),
            mmcss_registered: AtomicBool::new(false),
            mmcss_failed: AtomicBool::new(false),
            histogram: DurationHistogram::new(deadline_us),
        }
    }

    /// Bir callback (cihaz olayı) tamamlandı; süresi µs. RT güvenli.
    #[inline]
    pub fn record_callback(&self, elapsed_us: u32) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        self.histogram.record(elapsed_us);
    }

    /// Bir cihaz paketi işlendi. RT güvenli.
    #[inline]
    pub fn add_packet(&self, frames: u64) {
        self.packets.fetch_add(1, Ordering::Relaxed);
        self.frames.fetch_add(frames, Ordering::Relaxed);
    }

    /// Render underrun. RT güvenli.
    #[inline]
    pub fn add_underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    /// Yakalama: halka doluyken atılan yeni örnekler. RT güvenli.
    #[inline]
    pub fn add_overrun_samples(&self, n: u64) {
        if n > 0 {
            self.overrun_samples.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// `DATA_DISCONTINUITY`. RT güvenli.
    #[inline]
    pub fn add_discontinuity(&self) {
        self.discontinuities.fetch_add(1, Ordering::Relaxed);
    }

    /// Cihaz çağrısı hatası (ham `HRESULT`). RT güvenli.
    #[inline]
    pub fn add_device_error(&self, hr: i32) {
        self.device_errors.fetch_add(1, Ordering::Relaxed);
        self.last_error_hr.store(hr, Ordering::Relaxed);
    }

    /// Cihaz olayı beklenen sürede gelmedi (akış takıldı). RT güvenli.
    #[inline]
    pub fn add_event_timeout(&self) {
        self.event_timeouts.fetch_add(1, Ordering::Relaxed);
    }

    /// Cihaz olayı zaman aşımı sayısı.
    pub fn event_timeouts(&self) -> u64 {
        self.event_timeouts.load(Ordering::Relaxed)
    }

    /// MMCSS sonucunu kaydeder (thread başlangıcında, RT döngüsünden önce).
    pub fn set_mmcss(&self, registered: bool) {
        self.mmcss_registered.store(registered, Ordering::Relaxed);
        self.mmcss_failed.store(!registered, Ordering::Relaxed);
    }

    /// MMCSS durumu.
    pub fn mmcss(&self) -> MmcssState {
        if self.mmcss_registered.load(Ordering::Relaxed) {
            MmcssState::Registered
        } else if self.mmcss_failed.load(Ordering::Relaxed) {
            MmcssState::Failed
        } else {
            MmcssState::NotApplicable
        }
    }

    /// `sv-core` sözleşmesindeki sayaçlar.
    pub fn counters(&self) -> AudioStreamCounters {
        AudioStreamCounters {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            underruns: self.underruns.load(Ordering::Relaxed),
            overrun_samples: self.overrun_samples.load(Ordering::Relaxed),
            discontinuities: self.discontinuities.load(Ordering::Relaxed),
            deadline_misses: self.histogram.snapshot().deadline_misses,
        }
    }

    /// Callback süre histogramı.
    pub fn histogram(&self) -> HistogramSnapshot {
        self.histogram.snapshot()
    }

    /// Histogram deadline'ı (µs).
    pub fn deadline_us(&self) -> u32 {
        self.histogram.deadline_us()
    }

    /// İşlenen cihaz paketi sayısı.
    pub fn packets(&self) -> u64 {
        self.packets.load(Ordering::Relaxed)
    }

    /// İşlenen cihaz karesi (frame) sayısı.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// Cihaz çağrısı hata sayısı ve son ham `HRESULT` (0 = yok).
    pub fn device_errors(&self) -> (u64, i32) {
        (
            self.device_errors.load(Ordering::Relaxed),
            self.last_error_hr.load(Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn counters_snapshot() {
        let m = StreamMetrics::new(10_000);
        assert_eq!(m.mmcss(), MmcssState::NotApplicable);
        m.record_callback(100);
        m.record_callback(12_000);
        m.add_packet(480);
        m.add_underrun();
        m.add_overrun_samples(0);
        m.add_overrun_samples(7);
        m.add_discontinuity();
        m.add_device_error(-5);
        m.add_event_timeout();
        assert_eq!(m.event_timeouts(), 1);
        m.set_mmcss(false);
        let c = m.counters();
        assert_eq!(c.callbacks, 2);
        assert_eq!(c.underruns, 1);
        assert_eq!(c.overrun_samples, 7);
        assert_eq!(c.discontinuities, 1);
        assert_eq!(c.deadline_misses, 1);
        assert_eq!(m.histogram().count(), 2);
        assert_eq!((m.packets(), m.frames()), (1, 480));
        assert_eq!(m.device_errors(), (1, -5));
        assert_eq!(m.mmcss(), MmcssState::Failed);
        m.set_mmcss(true);
        assert_eq!(m.mmcss(), MmcssState::Registered);
        assert_eq!(m.deadline_us(), 10_000);
    }
}
