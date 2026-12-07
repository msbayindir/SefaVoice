//! AEC referans tesisatı (REVIEW T005-B5a; AEC'yi T008 yazar).
//!
//! Render thread'inin **cihaza yazdığı** örnekler (cihaz biçiminde, aralıklı), yazıldıkları
//! QPC zamanıyla (100 ns) sınırlı, kilitsiz bir SPSC halkasıyla TX tarafındaki aşamaya
//! ulaşır:
//!
//! ```text
//! render callback ─(RenderWiring::reference)─▶ AecReferenceTap ─[örnek + işaret SPSC]─▶
//!     AecReference (T008'in TX aşaması sahiplenir; TxChain kurucusuna verilir)
//! ```
//!
//! - **Varsayılan kapalı:** [`super::PipelineConfig::aec_reference`] `None` iken render
//!   bağlantısına referans ucu verilmez; maliyet sıfırdır.
//! - **Taşma:** birikme tüketici tarafında önlenir (yakalama halkasıyla aynı sözleşme):
//!   [`AecReference::pop_block`] önce birikim sınırını ([`AecReferenceConfig::max_backlog_ms`])
//!   aşan **en eski** blokları atar, sonra sıradaki bloğu verir. Üretici beklemez; halka
//!   tamamen doluysa (tüketici durmuş) gelen blok atılır ve sayılır; tüketici bunu görünce
//!   halkada kalan (taşmadan önceki, artık en eski) tüm blokları atar ve en yeni sesten
//!   sürer. Böylece durma sonrası eski ses AEC'ye verilmez.
//! - **Yenileme:** okuyucu TX zincirinin içinde yaşar; TX thread'i panikte zinciri düşürür.
//!   [`super::Pipeline::renew_aec_reference`] render akışını yeniden açmadan yeni bir halka
//!   kurar: yeni üretici ucu devir kuyruğuyla render thread'ine geçer (allocation yok), eskisi
//!   geri dönüş kuyruğuyla RT dışında düşürülür.
//!
//! Tüm sıcak yol (render callback'i ve `pop_block`) allocation, kilit ve sistem çağrısı
//! yapmaz.

use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sv_core::audio::{DeviceFormat, ReferenceSink};

use super::PipelineError;

/// AEC referans halkası ayarı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AecReferenceConfig {
    /// Örnek halkası kapasitesi (ms, cihaz biçiminde).
    pub ring_ms: u32,
    /// İşaret (blok) kuyruğu kapasitesi.
    pub max_blocks: usize,
    /// Tüketicinin tuttuğu en çok birikim (ms); fazlası en eskiden atılır.
    pub max_backlog_ms: u32,
}

impl Default for AecReferenceConfig {
    /// 200 ms halka, 128 blok, 60 ms birikim (AEC3 gecikme tahmincisinin aralığı için pay;
    /// T008 ayarlar).
    fn default() -> Self {
        Self {
            ring_ms: 200,
            max_blocks: 128,
            max_backlog_ms: 60,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Mark {
    qpc_100ns: u64,
    len: usize,
}

/// Bir referans halkasının üretici ucu.
struct RefProducer {
    samples: rtrb::Producer<f32>,
    marks: rtrb::Producer<Mark>,
    dropped_full: Arc<AtomicU64>,
}

impl RefProducer {
    fn push(&mut self, samples: &[f32], qpc_100ns: u64) {
        if samples.is_empty() {
            return;
        }
        if self.samples.slots() < samples.len() || self.marks.is_full() {
            self.dropped_full.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // Önce örnekler, sonra işaret: tüketici işareti görünce örnekler hazırdır.
        if self.samples.push_entire_slice(samples).is_err()
            || self
                .marks
                .push(Mark {
                    qpc_100ns,
                    len: samples.len(),
                })
                .is_err()
        {
            self.dropped_full.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Okunan referans bloğu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AecRefBlock {
    /// Bloğun cihaza yazıldığı QPC zamanı (100 ns).
    pub qpc_100ns: u64,
    /// `out`'a kopyalanan aralıklı örnek.
    pub copied: usize,
    /// `out` kısa olduğu için atılan örnek.
    pub truncated: usize,
}

/// Referans okuyucu (TX tarafı; T008'in AEC aşaması sahiplenir). `Send`, tek tüketici.
pub struct AecReference {
    samples: rtrb::Consumer<f32>,
    marks: rtrb::Consumer<Mark>,
    format: DeviceFormat,
    max_backlog_samples: usize,
    dropped_full: Arc<AtomicU64>,
    seen_full: u64,
    dropped_stale_blocks: u64,
}

impl core::fmt::Debug for AecReference {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AecReference")
            .field("format", &self.format)
            .field("pending_samples", &self.pending_samples())
            .finish_non_exhaustive()
    }
}

impl AecReference {
    /// Render cihazının biçimi (örnekler bu biçimde, aralıklı).
    pub const fn format(&self) -> DeviceFormat {
        self.format
    }

    /// Bekleyen (okunmamış) aralıklı örnek.
    pub fn pending_samples(&self) -> usize {
        self.samples.slots()
    }

    /// Bekleyen blok.
    pub fn pending_blocks(&self) -> usize {
        self.marks.slots()
    }

    /// Birikim sınırını aşan en eski blokları atar; atılan blok sayısını döndürür. RT güvenli.
    pub fn discard_stale(&mut self) -> usize {
        let mut n = 0usize;
        // Üretici taşma yüzünden yeni blok attıysa halkadakiler zaman çizgisinde boşluktan
        // önceki en eski seslerdir: hepsi atılır.
        let full = self.dropped_full.load(Ordering::Relaxed);
        let limit = if full == self.seen_full {
            self.max_backlog_samples
        } else {
            self.seen_full = full;
            0
        };
        while self.samples.slots() > limit {
            let Ok(mark) = self.marks.pop() else {
                break;
            };
            let len = mark.len.min(self.samples.slots());
            if let Ok(chunk) = self.samples.read_chunk(len) {
                chunk.commit_all();
            }
            n += 1;
        }
        self.dropped_stale_blocks = self.dropped_stale_blocks.saturating_add(n as u64);
        n
    }

    /// Birikimi sınıra indirir, sonra sıradaki (en eski kalan) bloğu `out`'a kopyalar.
    /// Blok yoksa `None`. RT güvenli.
    pub fn pop_block(&mut self, out: &mut [f32]) -> Option<AecRefBlock> {
        self.discard_stale();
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
        Some(AecRefBlock {
            qpc_100ns: mark.qpc_100ns,
            copied,
            truncated,
        })
    }

    /// Birikim sınırı ya da taşma sonrası temizlik yüzünden atılan (en eski) blok.
    pub const fn dropped_stale_blocks(&self) -> u64 {
        self.dropped_stale_blocks
    }

    /// Halka dolu olduğu için üreticinin attığı (yeni) blok.
    pub fn dropped_full_blocks(&self) -> u64 {
        self.dropped_full.load(Ordering::Relaxed)
    }
}

fn ref_ring(
    format: &DeviceFormat,
    cfg: &AecReferenceConfig,
) -> Result<(RefProducer, AecReference), PipelineError> {
    if cfg.ring_ms == 0
        || cfg.ring_ms > 2_000
        || cfg.max_blocks == 0
        || cfg.max_blocks > 4_096
        || cfg.max_backlog_ms == 0
        || cfg.max_backlog_ms > cfg.ring_ms
    {
        return Err(PipelineError::Config("aec reference ring"));
    }
    format
        .validate()
        .map_err(|_| PipelineError::FormatUnsupported)?;
    let capacity = format.interleaved_samples_for_ms(cfg.ring_ms).max(1);
    let backlog = format.interleaved_samples_for_ms(cfg.max_backlog_ms);
    let (sp, sc) = rtrb::RingBuffer::new(capacity);
    let (mp, mc) = rtrb::RingBuffer::new(cfg.max_blocks);
    let dropped = Arc::new(AtomicU64::new(0));
    Ok((
        RefProducer {
            samples: sp,
            marks: mp,
            dropped_full: Arc::clone(&dropped),
        },
        AecReference {
            samples: sc,
            marks: mc,
            format: *format,
            max_backlog_samples: backlog,
            dropped_full: dropped,
            seen_full: 0,
            dropped_stale_blocks: 0,
        },
    ))
}

/// Render tarafı uç ([`ReferenceSink`]): `RenderWiring::reference`'a verilir. Yeni halka
/// devir kuyruğuyla gelir; eskisi geri dönüş kuyruğuyla RT dışına gider.
pub struct AecReferenceTap {
    current: Option<RefProducer>,
    incoming: rtrb::Consumer<RefProducer>,
    retired: rtrb::Producer<RefProducer>,
}

impl ReferenceSink for AecReferenceTap {
    fn push_reference(&mut self, samples: &[f32], qpc_100ns: u64) {
        // Devir: yalnız eskiyi geri gönderecek yer varsa (RT thread'inde düşürülmez).
        if self.retired.slots() > 0
            && let Ok(new) = self.incoming.pop()
            && let Some(old) = self.current.replace(new)
        {
            let _ = self.retired.push(old);
        }
        if let Some(p) = self.current.as_mut() {
            p.push(samples, qpc_100ns);
        }
    }
}

/// Denetleyici tarafı (RT dışı): halka yenileme ve bekleyen okuyucu.
pub(crate) struct AecReferenceControl {
    cfg: AecReferenceConfig,
    format: DeviceFormat,
    incoming: rtrb::Producer<RefProducer>,
    retired: rtrb::Consumer<RefProducer>,
    reader: Option<AecReference>,
}

impl AecReferenceControl {
    /// Render akışı için uç ve denetimi kurar (RT dışında; tamponlar burada ayrılır).
    pub(crate) fn new(
        format: &DeviceFormat,
        cfg: AecReferenceConfig,
    ) -> Result<(AecReferenceTap, Self), PipelineError> {
        let (producer, reader) = ref_ring(format, &cfg)?;
        let (ip, ic) = rtrb::RingBuffer::new(2);
        let (rp, rc) = rtrb::RingBuffer::new(2);
        Ok((
            AecReferenceTap {
                current: Some(producer),
                incoming: ic,
                retired: rp,
            },
            Self {
                cfg,
                format: *format,
                incoming: ip,
                retired: rc,
                reader: Some(reader),
            },
        ))
    }

    /// Bekleyen okuyucuyu verir (bir kez).
    pub(crate) fn take_reader(&mut self) -> Option<AecReference> {
        self.reader.take()
    }

    /// Yeni halka kurar; üretici ucu render thread'ine devredilir, okuyucu bekletilir.
    pub(crate) fn renew(&mut self) -> Result<(), PipelineError> {
        self.collect();
        if self.incoming.is_full() {
            return Err(PipelineError::QueueFull);
        }
        let (producer, reader) = ref_ring(&self.format, &self.cfg)?;
        self.incoming
            .push(producer)
            .map_err(|_| PipelineError::QueueFull)?;
        self.reader = Some(reader);
        Ok(())
    }

    /// Geri dönen eski üretici uçlarını burada (RT dışı) düşürür.
    pub(crate) fn collect(&mut self) {
        while let Ok(old) = self.retired.pop() {
            drop(old);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_core::audio::SampleFormat;

    fn fmt() -> DeviceFormat {
        DeviceFormat {
            sample_rate_hz: 48_000,
            channels: 1,
            sample_format: SampleFormat::F32,
        }
    }

    #[test]
    fn oldest_blocks_dropped_beyond_backlog() {
        let cfg = AecReferenceConfig {
            ring_ms: 200,
            max_blocks: 64,
            max_backlog_ms: 30,
        };
        let (mut tap, mut ctl) = AecReferenceControl::new(&fmt(), cfg).unwrap();
        let mut r = ctl.take_reader().unwrap();
        assert!(ctl.take_reader().is_none());
        for i in 0..10u64 {
            tap.push_reference(&[i as f32; 480], i * 100_000);
        }
        let mut out = [0f32; 480];
        // 30 ms = 3 blok tutulur; en eski 7 blok atılır, sıra korunur.
        for want in 7..10u64 {
            let b = r.pop_block(&mut out).unwrap();
            assert_eq!(b.qpc_100ns, want * 100_000);
            assert_eq!(b.copied, 480);
            assert!(out.iter().all(|s| *s == want as f32));
        }
        assert!(r.pop_block(&mut out).is_none());
        assert_eq!(r.dropped_stale_blocks(), 7);
        assert_eq!(r.dropped_full_blocks(), 0);
    }

    #[test]
    fn full_ring_drops_new_and_renew_switches_producer() {
        let cfg = AecReferenceConfig {
            ring_ms: 20,
            max_blocks: 8,
            max_backlog_ms: 20,
        };
        let (mut tap, mut ctl) = AecReferenceControl::new(&fmt(), cfg).unwrap();
        let old = ctl.take_reader().unwrap();
        for i in 0..4u64 {
            tap.push_reference(&[1.0; 480], i);
        }
        assert_eq!(old.pending_blocks(), 2);
        assert_eq!(old.dropped_full_blocks(), 2);
        let mut old = old;
        let mut out = [0f32; 480];
        // Taşma görüldü: halkada kalan eski bloklar atılır, yeni ses beklenir.
        assert!(old.pop_block(&mut out).is_none());
        assert_eq!(old.dropped_stale_blocks(), 2);
        tap.push_reference(&[3.0; 480], 50);
        assert_eq!(old.pop_block(&mut out).unwrap().qpc_100ns, 50);
        drop(old); // TX zinciri panikte düştü
        ctl.renew().unwrap();
        let mut r = ctl.take_reader().unwrap();
        tap.push_reference(&[2.0; 480], 99);
        ctl.collect();
        let b = r.pop_block(&mut out).unwrap();
        assert_eq!(b.qpc_100ns, 99);
        assert!(out.iter().all(|s| *s == 2.0));
        assert!(
            AecReferenceControl::new(
                &fmt(),
                AecReferenceConfig {
                    max_backlog_ms: 500,
                    ..cfg
                }
            )
            .is_err()
        );
    }
}
