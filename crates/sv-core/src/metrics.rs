//! Metrik tipleri: RT güvenli süre histogramı ve görüşme metrikleri anlık görüntüsü.
//!
//! CLAUDE.md: "her frame için süre histogramı ve deadline-miss sayacı". RT thread'i
//! [`DurationHistogram::record`]'u çağırır (yalnızca `Relaxed` atomik; allocation, kilit,
//! sistem çağrısı yok); UI/denetleyici [`DurationHistogram::snapshot`] ile okur.
//!
//! ```
//! use sv_core::metrics::DurationHistogram;
//!
//! let h = DurationHistogram::new(20_000); // 20 ms deadline
//! for us in [50, 300, 900, 25_000] {
//!     h.record(us);
//! }
//! let snap = h.snapshot();
//! assert_eq!(snap.count(), 4);
//! assert_eq!(snap.deadline_misses, 1);
//! assert_eq!(snap.percentile_upper_bound_us(500), Some(512)); // p50 ≤ 512 µs
//! ```

use core::sync::atomic::{AtomicU64, Ordering};

use crate::audio::AudioStreamCounters;
use crate::net::transport::PathStats;

/// Histogram kova sayısı. Kova `i` (0 < i < 15) `[64·2^(i-1), 64·2^i)` µs aralığıdır;
/// kova 0 `< 64 µs`, kova 15 `≥ 1 048 576 µs`'dir.
pub const HISTOGRAM_BUCKETS: usize = 16;

const FIRST_BUCKET_UPPER_US: u32 = 64;

/// Süreyi (µs) kova indeksine çevirir.
pub fn bucket_index(elapsed_us: u32) -> usize {
    if elapsed_us < FIRST_BUCKET_UPPER_US {
        return 0;
    }
    // 64 → ilog2 = 6 → kova 1.
    let idx = elapsed_us.ilog2() - (FIRST_BUCKET_UPPER_US.ilog2() - 1);
    usize::try_from(idx)
        .unwrap_or(HISTOGRAM_BUCKETS - 1)
        .min(HISTOGRAM_BUCKETS - 1)
}

/// Kovanın (dışlayıcı) üst sınırı (µs); son (taşma) kova için `None`.
pub fn bucket_upper_bound_us(index: usize) -> Option<u32> {
    if index >= HISTOGRAM_BUCKETS - 1 {
        return None;
    }
    let shift = u32::try_from(index).ok()?;
    FIRST_BUCKET_UPPER_US.checked_shl(shift)
}

/// Kilitsiz, sabit kovalı süre histogramı + deadline-miss sayacı.
#[derive(Debug)]
pub struct DurationHistogram {
    buckets: [AtomicU64; HISTOGRAM_BUCKETS],
    deadline_misses: AtomicU64,
    max_us: AtomicU64,
    deadline_us: u32,
}

impl DurationHistogram {
    /// `deadline_us`'u aşan her kayıt deadline-miss sayılır.
    pub fn new(deadline_us: u32) -> Self {
        Self {
            buckets: core::array::from_fn(|_| AtomicU64::new(0)),
            deadline_misses: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
            deadline_us,
        }
    }

    /// Bir süre kaydeder. RT güvenli: yalnızca `Relaxed` atomik işlemler.
    pub fn record(&self, elapsed_us: u32) {
        if let Some(bucket) = self.buckets.get(bucket_index(elapsed_us)) {
            bucket.fetch_add(1, Ordering::Relaxed);
        }
        if elapsed_us > self.deadline_us {
            self.deadline_misses.fetch_add(1, Ordering::Relaxed);
        }
        self.max_us
            .fetch_max(u64::from(elapsed_us), Ordering::Relaxed);
    }

    /// Deadline (µs).
    pub const fn deadline_us(&self) -> u32 {
        self.deadline_us
    }

    /// Anlık görüntü (kovalar ayrı ayrı okunur; tutarlılık yaklaşık).
    pub fn snapshot(&self) -> HistogramSnapshot {
        let mut buckets = [0u64; HISTOGRAM_BUCKETS];
        for (dst, src) in buckets.iter_mut().zip(self.buckets.iter()) {
            *dst = src.load(Ordering::Relaxed);
        }
        HistogramSnapshot {
            buckets,
            deadline_misses: self.deadline_misses.load(Ordering::Relaxed),
            max_us: self.max_us.load(Ordering::Relaxed),
        }
    }

    /// Sayaçları sıfırlar (RT dışı).
    pub fn reset(&self) {
        for b in &self.buckets {
            b.store(0, Ordering::Relaxed);
        }
        self.deadline_misses.store(0, Ordering::Relaxed);
        self.max_us.store(0, Ordering::Relaxed);
    }
}

/// Histogram anlık görüntüsü.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HistogramSnapshot {
    /// Kova sayaçları.
    pub buckets: [u64; HISTOGRAM_BUCKETS],
    /// Deadline'ı aşan kayıt sayısı.
    pub deadline_misses: u64,
    /// Gözlenen en büyük süre (µs).
    pub max_us: u64,
}

impl HistogramSnapshot {
    /// Toplam kayıt sayısı.
    pub fn count(&self) -> u64 {
        self.buckets.iter().fold(0u64, |a, b| a.saturating_add(*b))
    }

    /// Binde `permille` yüzdeliğinin üst sınırı (µs), kova çözünürlüğünde.
    /// Kayıt yoksa `None`; taşma kovasına düşerse `Some(u32::MAX)`.
    pub fn percentile_upper_bound_us(&self, permille: u16) -> Option<u32> {
        let count = self.count();
        if count == 0 {
            return None;
        }
        let permille = u128::from(permille.min(1000));
        let target = (u128::from(count) * permille).div_ceil(1000).max(1);
        let mut cumulative: u128 = 0;
        for (i, n) in self.buckets.iter().enumerate() {
            cumulative += u128::from(*n);
            if cumulative >= target {
                return Some(bucket_upper_bound_us(i).unwrap_or(u32::MAX));
            }
        }
        Some(u32::MAX)
    }
}

/// Görüşme metrikleri anlık görüntüsü (T005 yayımlar; UI ve T009 okur).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CallMetrics {
    /// Kodlanıp gönderilen frame.
    pub tx_frames: u64,
    /// Oynatılan frame (gerçek + gizlenmiş).
    pub rx_frames: u64,
    /// Kayıp sayılan frame (susturma/DTX boşluğu hariç).
    pub rx_lost: u64,
    /// Geç gelip atılan paket.
    pub rx_late: u64,
    /// PLC ile gizlenen frame.
    pub rx_concealed: u64,
    /// FEC ile kurtarılan frame.
    pub rx_fec_recovered: u64,
    /// Jitter buffer hedefi (ms).
    pub jitter_target_ms: u32,
    /// Jitter buffer derinliği (ms).
    pub jitter_depth_ms: u32,
    /// Etkin encoder bitrate'i (bps).
    pub encoder_bitrate_bps: u32,
    /// TX üreticisinin dolu gönderim kuyruğunda attığı yeni datagram
    /// ([`crate::net::transport::SendOutcome::DroppedFull`]; ağ tüketicisi durmuş demektir).
    pub tx_dropped_queue_full: u64,
    /// TX pipeline'ının (yakalama halkasının tüketicisi) hedef doluluğun üstünde bulup attığı
    /// en eski yakalama örnekleri (birikmeyi önleme; [`crate::audio::CaptureSink`]).
    pub capture_stale_samples_dropped: u64,
    /// TX frame deadline aşımı.
    pub tx_deadline_misses: u64,
    /// RX frame deadline aşımı.
    pub rx_deadline_misses: u64,
    /// Bu görüşmede pipeline yeniden başlatma sayısı.
    pub pipeline_restarts: u32,
    /// Yakalama akışı sayaçları.
    pub capture: AudioStreamCounters,
    /// Render akışı sayaçları.
    pub render: AudioStreamCounters,
    /// Yol istatistikleri.
    pub path: PathStats,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn bucket_boundaries() {
        assert_eq!(bucket_index(0), 0);
        assert_eq!(bucket_index(63), 0);
        assert_eq!(bucket_index(64), 1);
        assert_eq!(bucket_index(127), 1);
        assert_eq!(bucket_index(128), 2);
        assert_eq!(bucket_index(1_048_575), 14);
        assert_eq!(bucket_index(1_048_576), 15);
        assert_eq!(bucket_index(u32::MAX), 15);
        assert_eq!(bucket_upper_bound_us(0), Some(64));
        assert_eq!(bucket_upper_bound_us(1), Some(128));
        assert_eq!(bucket_upper_bound_us(14), Some(1_048_576));
        assert_eq!(bucket_upper_bound_us(15), None);
        assert_eq!(bucket_upper_bound_us(usize::MAX), None);
        for us in [0u32, 1, 63, 64, 100, 5_000, 999_999] {
            let i = bucket_index(us);
            assert!(us < bucket_upper_bound_us(i).unwrap(), "{us} in {i}");
        }
    }

    #[test]
    fn percentiles_and_misses() {
        let h = DurationHistogram::new(1_000);
        assert_eq!(h.snapshot().percentile_upper_bound_us(990), None);
        for _ in 0..99 {
            h.record(100);
        }
        h.record(5_000_000);
        let s = h.snapshot();
        assert_eq!(s.count(), 100);
        assert_eq!(s.deadline_misses, 1);
        assert_eq!(s.max_us, 5_000_000);
        assert_eq!(s.percentile_upper_bound_us(500), Some(128));
        assert_eq!(s.percentile_upper_bound_us(990), Some(128));
        assert_eq!(s.percentile_upper_bound_us(1000), Some(u32::MAX));
        assert_eq!(h.deadline_us(), 1_000);
        h.reset();
        assert_eq!(h.snapshot(), HistogramSnapshot::default());
    }
}
