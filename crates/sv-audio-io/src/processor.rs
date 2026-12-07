//! Callback gövdeleri: cihaz baytları ↔ halka uçları (platformdan bağımsız).
//!
//! WASAPI arka ucu ve sahte cihaz aynı işlemcileri kullanır; böylece RT yolunun mantığı
//! (biçim dönüşümü, taşma/underrun sayımı, uyandırma sinyali, AEC referansı) Linux'ta da
//! test edilir. Tüm tamponlar kurulumda ayrılır; callback'te allocation, kilit, log ve
//! sistem çağrısı yoktur. İstisna: alt eşikte [`WakeSignal::wake`] (sözleşmede izin
//! verilen tek bloklamayan çekirdek çağrısı) ve saat okuma ([`RtClock`]).
//!
//! Debug derlemede her callback gövdesi [`rt_section`] (`assert_no_alloc`) içinde çalışır:
//! ikili `assert_no_alloc::AllocDisabler`'ı global ayırıcı yaptıysa gövdedeki her
//! allocation süreci durdurur (bu crate'in testleri ve `loopback` aracı yapar).

use std::sync::Arc;
use std::time::Instant;

use sv_core::audio::{
    CaptureInfo, CaptureSink, DeviceFormat, ReferenceSink, RenderSource, RenderWiring,
};
use sv_core::error::AudioError;
use sv_core::signal::WakeSignal;

use crate::convert::{bytes_per_frame, decode_interleaved, encode_interleaved};
use crate::stats::StreamMetrics;

/// Tek seferde işlenecek en büyük kare sayısı (tampon boyutu sınırı). 2 s @ 384 kHz.
pub const MAX_BLOCK_FRAMES: usize = 768_000;

/// RT bölgesi: debug derlemede `assert_no_alloc` ile allocation yasaklanır; release'de
/// (`assert_no_alloc` varsayılan `disable_release` özelliği) maliyetsizdir.
#[inline]
pub fn rt_section<T>(f: impl FnOnce() -> T) -> T {
    assert_no_alloc::assert_no_alloc(f)
}

/// RT thread'inde okunabilen monoton saat (100 ns birim).
pub trait RtClock: Send {
    /// Şimdiki zaman (100 ns). Allocation/kilit yok.
    fn now_100ns(&self) -> u64;
}

/// `std::time::Instant` tabanlı saat. Windows'ta `QueryPerformanceCounter`, Linux'ta
/// `clock_gettime(CLOCK_MONOTONIC)` (vDSO) okur; ikisi de çekirdeğe geçmeden çalışır
/// (Windows için DOĞRULANMADI: değişmez TSC'li sistemlerde QPC kullanıcı kipinde okunur).
#[derive(Debug, Clone, Copy)]
pub struct MonotonicClock {
    origin: Instant,
}

impl MonotonicClock {
    /// Başlangıcı şimdi olan saat.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl RtClock for MonotonicClock {
    fn now_100ns(&self) -> u64 {
        let d = self.origin.elapsed();
        let hns = d.as_nanos() / 100;
        u64::try_from(hns).unwrap_or(u64::MAX)
    }
}

/// İki saat okuması arasındaki süre (µs), doymalı.
#[inline]
pub fn elapsed_us(start_100ns: u64, end_100ns: u64) -> u32 {
    u32::try_from(end_100ns.saturating_sub(start_100ns) / 10).unwrap_or(u32::MAX)
}

fn checked_layout(format: &DeviceFormat, max_frames: usize) -> Result<(usize, usize), AudioError> {
    format.validate()?;
    if max_frames == 0 || max_frames > MAX_BLOCK_FRAMES {
        return Err(AudioError::FormatUnsupported);
    }
    let channels = usize::from(format.channels);
    let bpf = bytes_per_frame(format).ok_or(AudioError::FormatUnsupported)?;
    Ok((channels, bpf))
}

/// Yakalama callback gövdesi: cihaz paketi (bayt) → `f32` → [`CaptureSink`].
pub struct CaptureProcessor {
    format: DeviceFormat,
    seen_packet: bool,
    channels: usize,
    bytes_per_frame: usize,
    scratch: Box<[f32]>,
    sink: Box<dyn CaptureSink>,
    metrics: Arc<StreamMetrics>,
}

impl core::fmt::Debug for CaptureProcessor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CaptureProcessor")
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

impl CaptureProcessor {
    /// `max_frames`: bir parçada dönüştürülecek en fazla kare (tampon boyutu). Daha büyük
    /// paketler parça parça işlenir. Kurulumda (RT dışı) çağrılır.
    pub fn new(
        format: DeviceFormat,
        max_frames: usize,
        sink: Box<dyn CaptureSink>,
        metrics: Arc<StreamMetrics>,
    ) -> Result<Self, AudioError> {
        let (channels, bytes_per_frame) = checked_layout(&format, max_frames)?;
        let len = max_frames
            .checked_mul(channels)
            .ok_or(AudioError::FormatUnsupported)?;
        Ok(Self {
            format,
            seen_packet: false,
            channels,
            bytes_per_frame,
            scratch: vec![0.0; len].into_boxed_slice(),
            sink,
            metrics,
        })
    }

    /// Cihaz biçimi.
    pub const fn format(&self) -> DeviceFormat {
        self.format
    }

    /// Bir cihaz paketini işler. `bytes` tam kare içermelidir (fazla kuyruk yok sayılır).
    /// `DATA_DISCONTINUITY` akışın **ilk paketi hariç** sayılır: WASAPI akış başlarken ilk
    /// pakete bu bayrağı koyabilir (S6 spike'ı da ilk paketi saymıyordu; DOĞRULANMADI).
    /// RT güvenli.
    pub fn on_packet(&mut self, bytes: &[u8], info: CaptureInfo) {
        let frames = bytes.len() / self.bytes_per_frame;
        if info.discontinuity && self.seen_packet {
            self.metrics.add_discontinuity();
        }
        self.seen_packet = true;
        let chunk_frames = self.scratch.len() / self.channels;
        let chunk_bytes = chunk_frames * self.bytes_per_frame;
        let whole = bytes.get(..frames * self.bytes_per_frame).unwrap_or(&[]);
        let mut dropped = 0usize;
        for part in whole.chunks(chunk_bytes) {
            let n = decode_interleaved(self.format.sample_format, part, &mut self.scratch);
            let samples = self.scratch.get(..n).unwrap_or(&[]);
            dropped = dropped.saturating_add(self.sink.push_interleaved(samples, info));
        }
        self.metrics.add_overrun_samples(dropped as u64);
        self.metrics.add_packet(frames as u64);
    }
}

/// Render callback gövdesi: [`RenderSource`] → `f32` → cihaz baytları; underrun sayımı,
/// alt eşikte RX uyandırma (ADR-006) ve isteğe bağlı AEC referansı.
pub struct RenderProcessor {
    format: DeviceFormat,
    channels: usize,
    bytes_per_frame: usize,
    scratch: Box<[f32]>,
    source: Box<dyn RenderSource>,
    wake: Arc<dyn WakeSignal>,
    wake_below: usize,
    reference: Option<Box<dyn ReferenceSink>>,
    armed: bool,
    /// Son `render`'da kaynaktan çekilen örnek sayısı ve underrun sayılıp sayılmadığı
    /// ([`RenderProcessor::on_write_failed`] için).
    last_pulled: usize,
    last_underrun: bool,
    metrics: Arc<StreamMetrics>,
}

impl core::fmt::Debug for RenderProcessor {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RenderProcessor")
            .field("format", &self.format)
            .field("wake_below", &self.wake_below)
            .field("armed", &self.armed)
            .finish_non_exhaustive()
    }
}

impl RenderProcessor {
    /// Kurulumda (RT dışı) çağrılır.
    pub fn new(
        format: DeviceFormat,
        max_frames: usize,
        wiring: RenderWiring,
        metrics: Arc<StreamMetrics>,
    ) -> Result<Self, AudioError> {
        let (channels, bytes_per_frame) = checked_layout(&format, max_frames)?;
        let len = max_frames
            .checked_mul(channels)
            .ok_or(AudioError::FormatUnsupported)?;
        let wake_below = format.interleaved_samples_for_ms(wiring.wake_below_ms);
        Ok(Self {
            format,
            channels,
            bytes_per_frame,
            scratch: vec![0.0; len].into_boxed_slice(),
            source: wiring.source,
            wake: wiring.wake,
            wake_below,
            reference: wiring.reference,
            armed: false,
            last_pulled: 0,
            last_underrun: false,
            metrics,
        })
    }

    /// Cihaz biçimi.
    pub const fn format(&self) -> DeviceFormat {
        self.format
    }

    /// Kaynak ilk veriyi verdi mi (underrun sayımı bundan sonra başlar).
    pub const fn is_armed(&self) -> bool {
        self.armed
    }

    /// Son [`render`](Self::render) çıktısı cihaza yazılamadı (ör. `ReleaseBuffer` hatası):
    /// kaynaktan çekilmiş örnekler kayboldu. Bu kayıp bir underrun sayılır; aynı callback'te
    /// zaten underrun sayıldıysa ya da hiç örnek çekilmediyse tekrar sayılmaz. RT güvenli.
    pub fn on_write_failed(&mut self) {
        if self.last_pulled > 0 && !self.last_underrun {
            self.metrics.add_underrun();
        }
        self.last_pulled = 0;
        self.last_underrun = true;
    }

    /// `out`'u (tam kare bayt) doldurur. Kaynak yetmezse kalan sessizlikle doldurulur ve —
    /// kaynak en az bir kez veri verdiyse — callback başına bir underrun sayılır (başlangıçta
    /// RX henüz üretmeden yazılan sessizlik underrun değildir). Sonra halka alt eşiğin
    /// altındaysa RX uyandırılır. `qpc_100ns`: bloğun yazıldığı zaman (AEC referansı için).
    /// RT güvenli.
    pub fn render(&mut self, out: &mut [u8], qpc_100ns: u64) {
        let frames = out.len() / self.bytes_per_frame;
        let chunk_frames = self.scratch.len() / self.channels;
        let chunk_bytes = chunk_frames * self.bytes_per_frame;
        let was_armed = self.armed;
        let mut short = false;
        let mut pulled = 0usize;
        let mut chunk_qpc = qpc_100ns;
        let rate = u64::from(self.format.sample_rate_hz.max(1));
        let whole_len = frames * self.bytes_per_frame;
        let (whole, tail) = out.split_at_mut(whole_len.min(out.len()));
        tail.fill(0);
        for part in whole.chunks_mut(chunk_bytes) {
            let part_frames = part.len() / self.bytes_per_frame;
            let need = part_frames * self.channels;
            let Some(buf) = self.scratch.get_mut(..need) else {
                part.fill(0);
                continue;
            };
            let got = self.source.pull_interleaved(buf).min(need);
            if got < need {
                short = true;
                if let Some(rest) = buf.get_mut(got..) {
                    rest.fill(0.0);
                }
            }
            if got > 0 {
                self.armed = true;
                pulled += got;
            }
            encode_interleaved(self.format.sample_format, buf, part);
            if let Some(r) = self.reference.as_mut() {
                r.push_reference(buf, chunk_qpc);
            }
            chunk_qpc = chunk_qpc.saturating_add(part_frames as u64 * 10_000_000 / rate);
        }
        let underrun = short && was_armed;
        if underrun {
            self.metrics.add_underrun();
        }
        self.last_pulled = pulled;
        self.last_underrun = underrun;
        if self.source.available() < self.wake_below {
            self.wake.wake();
        }
        self.metrics.add_packet(frames as u64);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::ring::{CapturePolicy, capture_ring, reference_ring, render_ring};
    use core::sync::atomic::{AtomicU32, Ordering};
    use sv_core::audio::SampleFormat;

    /// Bu test ikilisinde global ayırıcı: `assert_no_alloc` bölgesinde allocation → abort.
    /// [`alloc_guard_is_armed`] bunun gerçekten etkin olduğunu kanıtlar.
    #[global_allocator]
    static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

    const CANARY_ENV: &str = "SV_AUDIO_IO_ALLOC_CANARY";

    /// Yalnızca [`alloc_guard_is_armed`] tarafından alt süreçte çalıştırılır.
    #[test]
    #[ignore = "alt süreç kanaryası; alloc_guard_is_armed çalıştırır"]
    fn alloc_canary() {
        if std::env::var_os(CANARY_ENV).is_some() {
            let v = rt_section(|| std::hint::black_box(vec![1u8; 64]));
            // Buraya ulaşılırsa koruma çalışmıyor demektir.
            println!("CANARY-SURVIVED {}", v.len());
        }
    }

    /// RT bölgesinde allocation gerçekten süreci durduruyor mu? (Kanıtın kendisinin kanıtı.)
    #[test]
    fn alloc_guard_is_armed() {
        if !cfg!(debug_assertions) {
            return; // release'de assert_no_alloc kapalıdır (disable_release).
        }
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(exe)
            .args([
                "--exact",
                "processor::tests::alloc_canary",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CANARY_ENV, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!out.status.success(), "kanarya hayatta kaldı: {stdout}");
        assert!(!stdout.contains("CANARY-SURVIVED"), "{stdout}");
    }

    fn fmt(rate: u32, ch: u16, sf: SampleFormat) -> DeviceFormat {
        DeviceFormat {
            sample_rate_hz: rate,
            channels: ch,
            sample_format: sf,
        }
    }

    struct CountWake(AtomicU32);
    impl WakeSignal for CountWake {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn capture_packet_converts_counts_and_chunks() {
        let f = fmt(48_000, 2, SampleFormat::I16);
        let (p, mut c) = capture_ring(&f, 100, CapturePolicy::default()).unwrap();
        let metrics = Arc::new(StreamMetrics::new(10_000));
        // Küçük tampon (16 kare) → 480 karelik paket 30 parçada işlenir.
        let mut proc_ = CaptureProcessor::new(f, 16, Box::new(p), Arc::clone(&metrics)).unwrap();
        let samples: Vec<f32> = (0..960).map(|i| (i as f32 / 960.0) - 0.5).collect();
        let mut bytes = vec![0u8; 960 * 2];
        encode_interleaved(SampleFormat::I16, &samples, &mut bytes);
        let info = CaptureInfo {
            qpc_position_100ns: 7,
            discontinuity: true,
        };
        // İlk paketteki bayrak sayılmaz (akış başlangıcı), sonrakiler sayılır.
        rt_section(|| proc_.on_packet(&bytes, info));
        assert_eq!(metrics.counters().discontinuities, 0);
        let mut out = vec![0f32; 2000];
        assert_eq!(c.pop(&mut out), 960);
        rt_section(|| proc_.on_packet(&bytes, info));
        assert_eq!(c.pop(&mut out), 960);
        for (a, b) in samples.iter().zip(&out) {
            assert!((a - b).abs() <= 1.0 / 32_768.0);
        }
        let k = metrics.counters();
        assert_eq!(k.discontinuities, 1);
        assert_eq!(k.overrun_samples, 0);
        assert_eq!((metrics.packets(), metrics.frames()), (2, 960));
        assert_eq!(proc_.format(), f);
    }

    #[test]
    fn capture_overrun_is_counted_when_consumer_stalls() {
        let f = fmt(8_000, 1, SampleFormat::F32);
        let (p, _c) = capture_ring(
            &f,
            10,
            CapturePolicy {
                target_ms: 10,
                max_age_ms: 20,
            },
        )
        .unwrap(); // 80 örnek
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let mut proc_ = CaptureProcessor::new(f, 80, Box::new(p), Arc::clone(&metrics)).unwrap();
        let bytes = vec![0u8; 80 * 4];
        for _ in 0..3 {
            rt_section(|| proc_.on_packet(&bytes, CaptureInfo::default()));
        }
        assert_eq!(metrics.counters().overrun_samples, 160);
    }

    fn render_setup(
        f: DeviceFormat,
        wake_below_ms: u32,
        with_ref: bool,
    ) -> (
        RenderProcessor,
        crate::ring::RenderProducer,
        Arc<CountWake>,
        Arc<StreamMetrics>,
        Option<crate::ring::ReferenceConsumer>,
    ) {
        let (rp, rc) = render_ring(&f, 100).unwrap();
        let wake = Arc::new(CountWake(AtomicU32::new(0)));
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let (reference, ref_c) = if with_ref {
            let (a, b) = reference_ring(&f, 100, 16).unwrap();
            (Some(Box::new(a) as Box<dyn ReferenceSink>), Some(b))
        } else {
            (None, None)
        };
        let wiring = RenderWiring {
            source: Box::new(rc),
            wake: Arc::clone(&wake) as Arc<dyn WakeSignal>,
            wake_below_ms,
            reference,
        };
        let p = RenderProcessor::new(f, 64, wiring, Arc::clone(&metrics)).unwrap();
        (p, rp, wake, metrics, ref_c)
    }

    #[test]
    fn render_underrun_wake_and_integrity() {
        let f = fmt(8_000, 2, SampleFormat::F32);
        // 10 ms periyot = 80 kare = 160 örnek; alt eşik 20 ms = 320 örnek.
        let (mut r, mut rp, wake, metrics, _) = render_setup(f, 20, false);
        let mut out = vec![0xAAu8; 80 * 8];
        // Başlangıç: halka boş → sessizlik, underrun SAYILMAZ (henüz veri gelmedi), uyandır.
        rt_section(|| r.render(&mut out, 0));
        assert!(out.iter().all(|b| *b == 0));
        assert_eq!(metrics.counters().underruns, 0);
        assert_eq!(wake.0.load(Ordering::Relaxed), 1);
        assert!(!r.is_armed());
        // RX 400 örnek yazar (eşiğin üstü).
        let data: Vec<f32> = (0..400).map(|i| (i as f32) / 1000.0).collect();
        assert_eq!(rp.push_interleaved(&data), 0);
        rt_section(|| r.render(&mut out, 0));
        assert!(r.is_armed());
        let mut dec = vec![0f32; 160];
        decode_interleaved(SampleFormat::F32, &out, &mut dec);
        assert_eq!(&dec[..], &data[..160]);
        // 240 kaldı < 320 → uyandırıldı.
        assert_eq!(wake.0.load(Ordering::Relaxed), 2);
        rt_section(|| r.render(&mut out, 0)); // 80 kaldı
        // Kısmi: 80 gerçek + 80 sessizlik → underrun 1.
        rt_section(|| r.render(&mut out, 0));
        decode_interleaved(SampleFormat::F32, &out, &mut dec);
        assert_eq!(&dec[..80], &data[320..]);
        assert!(dec[80..].iter().all(|s| *s == 0.0));
        assert_eq!(metrics.counters().underruns, 1);
        // Boş: underrun 2.
        rt_section(|| r.render(&mut out, 0));
        assert_eq!(metrics.counters().underruns, 2);
        assert_eq!(metrics.frames(), 5 * 80);
    }

    /// D4: cihaza yazılamayan (çekilmiş) örnekler underrun sayılır, çift sayım yok.
    #[test]
    fn render_write_failure_counts_lost_samples_once() {
        let f = fmt(8_000, 2, SampleFormat::F32);
        let (mut r, mut rp, _wake, metrics, _) = render_setup(f, 20, false);
        let mut out = vec![0u8; 80 * 8];
        // Hiç örnek çekilmedi → kayıp yok.
        rt_section(|| r.render(&mut out, 0));
        r.on_write_failed();
        assert_eq!(metrics.counters().underruns, 0);
        // Tam blok çekildi, yazılamadı → 1 underrun; ikinci çağrı tekrar saymaz.
        assert_eq!(rp.push_interleaved(&[0.1; 400]), 0);
        rt_section(|| r.render(&mut out, 0));
        assert_eq!(metrics.counters().underruns, 0);
        r.on_write_failed();
        r.on_write_failed();
        assert_eq!(metrics.counters().underruns, 1);
        // Kısmi blok: render underrun saydı; yazma hatası tekrar saymaz.
        rt_section(|| r.render(&mut out, 0));
        rt_section(|| r.render(&mut out, 0)); // 80 kalmıştı: kısmi → underrun 2
        assert_eq!(metrics.counters().underruns, 2);
        r.on_write_failed();
        assert_eq!(metrics.counters().underruns, 2);
    }

    #[test]
    fn render_no_wake_above_threshold() {
        let f = fmt(8_000, 1, SampleFormat::I16);
        let (mut r, mut rp, wake, _m, _) = render_setup(f, 5, false); // eşik 40 örnek
        rp.push_interleaved(&[0.25; 200]);
        let mut out = vec![0u8; 80 * 2];
        rt_section(|| r.render(&mut out, 0)); // 120 kaldı ≥ 40
        assert_eq!(wake.0.load(Ordering::Relaxed), 0);
        let mut dec = [0f32; 80];
        decode_interleaved(SampleFormat::I16, &out, &mut dec);
        assert!(dec.iter().all(|s| *s == 0.25));
    }

    #[test]
    fn render_reference_copy_with_timestamps() {
        let f = fmt(8_000, 1, SampleFormat::F32);
        let (mut r, mut rp, _w, _m, ref_c) = render_setup(f, 0, true);
        let mut ref_c = ref_c.unwrap();
        rp.push_interleaved(&[0.5; 100]);
        // 100 kare, işlemci tamponu 64 → iki parça: 64 + 36; ikinci parçanın zamanı
        // 64 kare @8 kHz = 8 ms = 80 000 × 100 ns sonra.
        let mut out = vec![0u8; 100 * 4];
        rt_section(|| r.render(&mut out, 1_000));
        let mut buf = [0f32; 128];
        let b1 = ref_c.pop_block(&mut buf).unwrap();
        assert_eq!((b1.qpc_100ns, b1.copied), (1_000, 64));
        let b2 = ref_c.pop_block(&mut buf).unwrap();
        assert_eq!((b2.qpc_100ns, b2.copied), (1_000 + 80_000, 36));
        assert!(buf[..36].iter().all(|s| *s == 0.5));
    }

    #[test]
    fn render_handles_misaligned_output_buffer() {
        let f = fmt(8_000, 2, SampleFormat::I16); // 4 bayt/kare
        let (mut r, mut rp, _w, _m, _) = render_setup(f, 0, false);
        rp.push_interleaved(&[0.5; 10]);
        let mut out = vec![0xFFu8; 11]; // 2 kare + 3 artık bayt
        rt_section(|| r.render(&mut out, 0));
        assert!(out[8..].iter().all(|b| *b == 0));
    }

    #[test]
    fn processor_rejects_bad_layout() {
        let f = fmt(48_000, 2, SampleFormat::F32);
        let (p, _c) = capture_ring(&f, 100, CapturePolicy::default()).unwrap();
        let m = Arc::new(StreamMetrics::new(1));
        assert!(CaptureProcessor::new(f, 0, Box::new(p), Arc::clone(&m)).is_err());
        let (p, _c) = capture_ring(&f, 100, CapturePolicy::default()).unwrap();
        assert!(CaptureProcessor::new(f, MAX_BLOCK_FRAMES + 1, Box::new(p), m).is_err());
    }

    #[test]
    fn clock_and_elapsed() {
        let c = MonotonicClock::new();
        let a = c.now_100ns();
        let b = c.now_100ns();
        assert!(b >= a);
        assert_eq!(elapsed_us(100, 50), 0);
        assert_eq!(elapsed_us(0, 10_000), 1_000);
        assert_eq!(elapsed_us(0, u64::MAX), u32::MAX);
    }
}
