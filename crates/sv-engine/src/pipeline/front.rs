//! Cihaz biçimi ↔ iç biçim (48 kHz mono, 10 ms blok) uçları.
//!
//! - [`CaptureFrontEnd`]: yakalama halkasının tüketicisi (TX). Birikme/yaş politikasını
//!   uygular ([`CaptureConsumer::discard_stale`]), mono'ya indirir, cihaz hızı 48 kHz değilse
//!   **tek** resampler'la (TX'in kendi resampler'ı) 48 kHz'e çevirir, 480 örneklik bloklar verir.
//! - [`RenderBackEnd`]: render halkasının üreticisi (RX). 48 kHz → cihaz hızı dönüşümünü ve
//!   kayma düzeltmesini **aynı tek** `rubato` örneği yapar (ADR-006: RX'te seri iki resampler
//!   yok; cihaz 48 kHz olsa da kayma için bu örnek kullanılır), sonra kanallara açar.
//! - [`WakingCaptureSink`]: yakalama callback'inde halkaya yazar ve TX thread'ini callback
//!   (periyot) başına bir kez uyandırır (CLAUDE.md'deki onaylı istisna).
//!
//! Kurulum (tampon ayırma, rubato tabloları) RT dışında yapılır; `next_block`/`push_block`
//! allocation, kilit ve sistem çağrısı yapmaz.

use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sv_audio_io::ring::{CaptureConsumer, CaptureProducer, RenderProducer};
use sv_core::audio::{BLOCK_10MS, CaptureInfo, CaptureSink, DeviceFormat, SAMPLE_RATE_HZ};
use sv_core::signal::WakeSignal;
use sv_dsp_core::downmix::{downmix_to_mono, upmix_mono};
use sv_dsp_core::resample::{
    FixedSide, MonoResampler, ResampleError, ResamplerConfig, StreamResampler,
};

use super::PipelineError;

/// Denormal süpürme eşiği: mutlak değeri bunun altındaki örnek tam `0.0` yapılır
/// ([`flush_denormals`]).
pub const DENORMAL_FLUSH_THRESHOLD: f32 = 1.0e-20;

/// Denormal süpürme (REVIEW T005-N1): `|x| < 1e-20` olan örnekleri `+0.0` yapar, süpürülen
/// (sıfırlar dahil) örnek sayısını döndürür. NaN'a dokunmaz.
///
/// Neden: Opus çözücü sayısal sessizlikte tam sıfır yerine ≈1e-34 düzeyinde değerler verir;
/// sinc resampler ve limiter bunları **subnormal** ara değerlere çevirir ve x86'da subnormal
/// işlem başına yüzlerce çevrim sürer (ölçüm: RX turu ≈ 22× yavaşladı). FTZ/DAZ (MXCSR)
/// `unsafe` gerektirdiğinden kullanılmaz; resampler/limiter girişleri bu süpürmeden geçer.
/// Sinc FIR olduğundan girişin temiz olması yeterlidir (iç durum yalnız girişten gelir).
///
/// Ses etkisi: 1e-20 ≈ −400 dBFS; 24 bit tam ölçek gürültü tabanı ≈ −144 dBFS'tir, değişim
/// duyulamaz ve hiçbir çıkış biçiminde temsil edilemez. RT güvenli (dalsız seçim, döngü).
#[inline]
pub fn flush_denormals(x: &mut [f32]) -> usize {
    let mut n = 0usize;
    for s in x {
        // `<` NaN'da yanlış döner: NaN korunur.
        let tiny = s.abs() < DENORMAL_FLUSH_THRESHOLD;
        n += usize::from(tiny);
        *s = if tiny { 0.0 } else { *s };
    }
    n
}

/// Yakalama callback'inde kullanılan halka ucu: yazar ve TX thread'ini uyandırır.
///
/// Dolu halka yüzünden atılan yeni örnekleri birikimli sayar
/// ([`CaptureFrontEnd::overrun_counter`]); TX zaman damgası bu süreyi de atlar, böylece
/// gerçek zamanla ilerler.
///
/// **Onaylı RT istisnası (CLAUDE.md):** callback başına en çok bir bloklamayan
/// [`WakeSignal::wake`] (`unpark`). Başka sistem çağrısı, allocation ya da kilit yok.
pub struct WakingCaptureSink {
    inner: CaptureProducer,
    wake: Arc<dyn WakeSignal>,
    overrun: Arc<AtomicU64>,
}

impl WakingCaptureSink {
    /// Sarmalar. `overrun`: eşlendiği [`CaptureFrontEnd::overrun_counter`].
    pub fn new(inner: CaptureProducer, wake: Arc<dyn WakeSignal>, overrun: Arc<AtomicU64>) -> Self {
        Self {
            inner,
            wake,
            overrun,
        }
    }
}

impl core::fmt::Debug for WakingCaptureSink {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("WakingCaptureSink")
    }
}

impl CaptureSink for WakingCaptureSink {
    fn push_interleaved(&mut self, samples: &[f32], info: CaptureInfo) -> usize {
        let dropped = self.inner.push_interleaved(samples, info);
        if dropped > 0 {
            self.overrun.fetch_add(dropped as u64, Ordering::Release);
        }
        if !samples.is_empty() {
            self.wake.wake();
        }
        dropped
    }
}

/// Yakalama ucu: cihaz biçimi → 48 kHz mono 10 ms bloklar.
pub struct CaptureFrontEnd {
    consumer: CaptureConsumer,
    channels: usize,
    rate_hz: u32,
    /// Halkadan çekme tamponu (aralıklı; ~10 ms).
    interleaved: Box<[f32]>,
    /// Cihaz hızında mono tampon.
    mono: Box<[f32]>,
    /// Cihaz hızı ≠ 48 kHz ise resampler (FIFO'lu, sabit 480 çıkış).
    resampler: Option<StreamResampler>,
    /// 48 kHz yolunda blok biriktirici.
    acc: Box<[f32]>,
    acc_len: usize,
    /// Atılan bayat yakalamanın 48 kHz karşılığı (henüz frame'e çevrilmemiş).
    stale_48k: u64,
    stale_samples_total: u64,
    resampler_dropped_total: u64,
    /// Üreticinin (dolu halka) attığı yeni örnekler (birikimli) ve işlenen kısmı.
    overrun: Arc<AtomicU64>,
    overrun_seen: u64,
}

impl core::fmt::Debug for CaptureFrontEnd {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CaptureFrontEnd")
            .field("channels", &self.channels)
            .field("rate_hz", &self.rate_hz)
            .field("resampling", &self.resampler.is_some())
            .finish_non_exhaustive()
    }
}

impl CaptureFrontEnd {
    /// Kurar (RT dışında).
    pub fn new(consumer: CaptureConsumer, format: DeviceFormat) -> Result<Self, PipelineError> {
        format
            .validate()
            .map_err(|_| PipelineError::FormatUnsupported)?;
        let channels = usize::from(format.channels);
        if consumer.channels() != channels {
            return Err(PipelineError::FormatUnsupported);
        }
        let pop_samples = format.interleaved_samples_for_ms(10).max(channels);
        let mono_len = pop_samples / channels;
        let resampler = if format.sample_rate_hz == SAMPLE_RATE_HZ {
            None
        } else {
            let cfg = ResamplerConfig::new(
                format.sample_rate_hz,
                SAMPLE_RATE_HZ,
                BLOCK_10MS,
                FixedSide::Output,
            );
            // FIFO: ~40 ms cihaz örneği; dolarsa en eski atılır (birikme yok).
            let fifo = mono_len.saturating_mul(4);
            Some(StreamResampler::new(cfg, fifo).map_err(PipelineError::Resample)?)
        };
        Ok(Self {
            consumer,
            channels,
            rate_hz: format.sample_rate_hz,
            interleaved: vec![0.0; pop_samples].into_boxed_slice(),
            mono: vec![0.0; mono_len].into_boxed_slice(),
            resampler,
            acc: vec![0.0; BLOCK_10MS].into_boxed_slice(),
            acc_len: 0,
            stale_48k: 0,
            stale_samples_total: 0,
            resampler_dropped_total: 0,
            overrun: Arc::new(AtomicU64::new(0)),
            overrun_seen: 0,
        })
    }

    /// Cihaz örnekleme hızı.
    pub const fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    /// Yakalama ucunun ([`WakingCaptureSink`]) dolu halkada attığı örnek sayacı.
    pub fn overrun_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.overrun)
    }

    /// Birikme/yaş politikasını uygular (her çekiş turundan önce). Tüketicinin attığı ve
    /// üreticinin dolu halkada attığı örneklerin toplamını döndürür; ikisi de atlanan süre
    /// olarak zaman damgasına eklenir. RT güvenli.
    pub fn discard_stale(&mut self) -> usize {
        let total = self.overrun.load(Ordering::Acquire);
        let produced_lost =
            usize::try_from(total.saturating_sub(self.overrun_seen)).unwrap_or(usize::MAX);
        self.overrun_seen = total;
        let d = self
            .consumer
            .discard_stale()
            .total()
            .saturating_add(produced_lost);
        if d > 0 {
            let frames = (d / self.channels) as u64;
            let in48 = frames.saturating_mul(u64::from(SAMPLE_RATE_HZ)) / u64::from(self.rate_hz);
            self.stale_48k = self.stale_48k.saturating_add(in48);
            self.stale_samples_total = self.stale_samples_total.saturating_add(d as u64);
        }
        d
    }

    /// Atılan bayat yakalamanın tam 20 ms frame karşılığını alır (kalan kesir saklanır).
    pub fn take_stale_frames(&mut self, frame_samples: u32) -> u32 {
        let fs = u64::from(frame_samples.max(1));
        let k = self.stale_48k / fs;
        self.stale_48k %= fs;
        u32::try_from(k).unwrap_or(u32::MAX)
    }

    /// Toplam atılan bayat örnek (aralıklı).
    pub const fn stale_samples_total(&self) -> u64 {
        self.stale_samples_total
    }

    /// Resampler FIFO'sunda taşmayla atılan toplam örnek.
    pub const fn resampler_dropped_total(&self) -> u64 {
        self.resampler_dropped_total
    }

    /// Sıradaki 10 ms 48 kHz mono bloğu `out`'a yazar; yeterli veri yoksa `false`.
    /// RT güvenli.
    pub fn next_block(&mut self, out: &mut [f32]) -> Result<bool, PipelineError> {
        let Some(out) = out.get_mut(..BLOCK_10MS) else {
            return Err(PipelineError::Internal);
        };
        if let Some(rs) = self.resampler.as_mut() {
            loop {
                if rs
                    .process_chunk(out)
                    .map_err(PipelineError::Resample)?
                    .is_some()
                {
                    return Ok(true);
                }
                let n = self.consumer.pop(&mut self.interleaved);
                if n == 0 {
                    return Ok(false);
                }
                let src = self.interleaved.get(..n).unwrap_or(&[]);
                let m = downmix_to_mono(src, self.channels, &mut self.mono);
                let mono = self.mono.get_mut(..m).unwrap_or(&mut []);
                // N1: yakalama sayısal sıfıra yakın değer verebilir; sinc resampler'da
                // subnormal ara değer olmasın.
                let _ = flush_denormals(mono);
                let dropped = rs.push(mono);
                self.resampler_dropped_total =
                    self.resampler_dropped_total.saturating_add(dropped as u64);
            }
        }
        loop {
            if self.acc_len >= BLOCK_10MS {
                out.copy_from_slice(&self.acc);
                self.acc_len = 0;
                return Ok(true);
            }
            let need = (BLOCK_10MS - self.acc_len)
                .saturating_mul(self.channels)
                .min(self.interleaved.len());
            let Some(dst) = self.interleaved.get_mut(..need) else {
                return Err(PipelineError::Internal);
            };
            let n = self.consumer.pop(dst);
            if n == 0 {
                return Ok(false);
            }
            let src = self.interleaved.get(..n).unwrap_or(&[]);
            let Some(acc) = self.acc.get_mut(self.acc_len..) else {
                return Err(PipelineError::Internal);
            };
            let m = downmix_to_mono(src, self.channels, acc);
            self.acc_len = self.acc_len.saturating_add(m);
        }
    }

    /// Halkada çekilmemiş yakalama var mı (susturma açılışında takılı yakalamanın tespiti;
    /// N4). RT güvenli.
    pub fn has_pending_input(&self) -> bool {
        self.consumer.available() > 0
    }

    /// Halkada ve iç tamponlarda bekleyen **tüm** yakalamayı atar (susturma açılışı, panik
    /// kurtarma). Atılan süre zaman damgası için bayat sayılır (gerçek zamanla ilerler).
    /// Atılan aralıklı örnek sayısını döndürür. RT güvenli.
    pub fn discard_all(&mut self) -> usize {
        // Üreticinin attıkları da sayılsın (zaman damgası sürekliliği).
        let stale = self.discard_stale();
        let n = self.consumer.available();
        self.consumer.clear();
        if n > 0 {
            let frames = (n / self.channels) as u64;
            let in48 = frames.saturating_mul(u64::from(SAMPLE_RATE_HZ)) / u64::from(self.rate_hz);
            self.stale_48k = self.stale_48k.saturating_add(in48);
        }
        // 48 kHz biriktiricideki yarım blok da susturma sırasında yakalanmış olabilir.
        self.stale_48k = self.stale_48k.saturating_add(self.acc_len as u64);
        self.reset();
        stale.saturating_add(n)
    }

    /// Tamponları sıfırlar (yeniden başlatma). Halka içeriği politikayla atılır.
    pub fn reset(&mut self) {
        self.acc_len = 0;
        if let Some(rs) = self.resampler.as_mut() {
            rs.reset();
        }
    }
}

/// Render ucu: 48 kHz mono bloklar → (tek resampler: hız + kayma) → cihaz biçimi → halka.
pub struct RenderBackEnd {
    producer: RenderProducer,
    channels: usize,
    rate_hz: u32,
    resampler: MonoResampler,
    rs_out: Box<[f32]>,
    interleaved: Box<[f32]>,
    target_level: usize,
    dropped_total: u64,
}

impl core::fmt::Debug for RenderBackEnd {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RenderBackEnd")
            .field("channels", &self.channels)
            .field("rate_hz", &self.rate_hz)
            .field("target_level", &self.target_level)
            .finish_non_exhaustive()
    }
}

impl RenderBackEnd {
    /// Kurar (RT dışında). `target_ms`: RX'in render halkasını doldurduğu düzey; render
    /// thread'i halka bunun altına inince RX'i uyandırır (`RenderWiring::wake_below_ms`).
    pub fn new(
        producer: RenderProducer,
        format: DeviceFormat,
        target_ms: u32,
        max_drift_ppm: u32,
    ) -> Result<Self, PipelineError> {
        format
            .validate()
            .map_err(|_| PipelineError::FormatUnsupported)?;
        let channels = usize::from(format.channels);
        if producer.channels() != channels {
            return Err(PipelineError::FormatUnsupported);
        }
        let target_level = format.interleaved_samples_for_ms(target_ms.max(1));
        if target_level >= producer.capacity() {
            return Err(PipelineError::Config("render target exceeds ring capacity"));
        }
        let mut cfg = ResamplerConfig::new(
            SAMPLE_RATE_HZ,
            format.sample_rate_hz,
            BLOCK_10MS,
            FixedSide::Input,
        );
        cfg.max_drift_ppm = max_drift_ppm.min(ResamplerConfig::MAX_DRIFT_PPM);
        let resampler = MonoResampler::new(cfg).map_err(PipelineError::Resample)?;
        let out_max = resampler.output_frames_max();
        Ok(Self {
            producer,
            channels,
            rate_hz: format.sample_rate_hz,
            rs_out: vec![0.0; out_max].into_boxed_slice(),
            interleaved: vec![0.0; out_max.saturating_mul(channels)].into_boxed_slice(),
            resampler,
            target_level,
            dropped_total: 0,
        })
    }

    /// Cihaz örnekleme hızı.
    pub const fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    /// Render halkası hedef düzeyin altında mı (RX üretmeli mi)?
    pub fn wants_more(&self) -> bool {
        self.producer.level() < self.target_level
    }

    /// Halkadaki (render'ın henüz çekmediği) örnek.
    pub fn level(&self) -> usize {
        self.producer.level()
    }

    /// Bir 10 ms 48 kHz mono bloğu çevirir ve halkaya yazar; dolu halka yüzünden atılan
    /// örnek sayısını döndürür. RT güvenli.
    pub fn push_block(&mut self, block: &[f32]) -> Result<usize, ResampleError> {
        let (_, produced) = self.resampler.process(block, &mut self.rs_out)?;
        let mono = self.rs_out.get(..produced).unwrap_or(&[]);
        let n = upmix_mono(mono, self.channels, &mut self.interleaved);
        let total = n.saturating_mul(self.channels);
        let dropped = self
            .producer
            .push_interleaved(self.interleaved.get(..total).unwrap_or(&[]));
        self.dropped_total = self.dropped_total.saturating_add(dropped as u64);
        Ok(dropped)
    }

    /// Kayma düzeltmesi: göreli oranı ayarlar (sınırlı, rampalı). Uygulanan değeri döndürür.
    pub fn set_relative_ratio(&mut self, ratio: f64) -> f64 {
        self.resampler.set_relative_ratio(ratio)
    }

    /// Etkin göreli oran.
    pub const fn relative_ratio(&self) -> f64 {
        self.resampler.relative_ratio()
    }

    /// Resampler'ın algoritmik gecikmesi (cihaz hızında örnek).
    pub fn resampler_delay(&self) -> usize {
        self.resampler.output_delay()
    }

    /// Dolu halka yüzünden atılan toplam örnek.
    pub const fn dropped_total(&self) -> u64 {
        self.dropped_total
    }

    /// Resampler'ı sıfırlar (yeniden başlatma).
    pub fn reset(&mut self) {
        self.resampler.reset();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_audio_io::ring::{CapturePolicy, capture_ring, render_ring};
    use sv_core::audio::{RenderSource, SampleFormat};

    fn fmt(rate: u32, ch: u16) -> DeviceFormat {
        DeviceFormat {
            sample_rate_hz: rate,
            channels: ch,
            sample_format: SampleFormat::F32,
        }
    }

    #[test]
    fn capture_48k_stereo_blocks_are_averaged() {
        let f = fmt(48_000, 2);
        let (mut p, c) = capture_ring(&f, 200, CapturePolicy::default()).unwrap();
        let mut fe = CaptureFrontEnd::new(c, f).unwrap();
        let mut out = [0f32; BLOCK_10MS];
        assert!(!fe.next_block(&mut out).unwrap());
        // 15 ms: L=0.2, R=0.4 → mono 0.3.
        let samples: Vec<f32> = (0..720).flat_map(|_| [0.2f32, 0.4]).collect();
        p.push_interleaved(&samples, CaptureInfo::default());
        assert!(fe.next_block(&mut out).unwrap());
        assert!(out.iter().all(|s| (s - 0.3).abs() < 1e-6));
        // Kalan 5 ms tek başına blok etmez.
        assert!(!fe.next_block(&mut out).unwrap());
        p.push_interleaved(&samples[..480], CaptureInfo::default());
        assert!(fe.next_block(&mut out).unwrap());
    }

    #[test]
    fn capture_44k1_is_resampled_to_480_blocks() {
        let f = fmt(44_100, 1);
        let (mut p, c) = capture_ring(&f, 200, CapturePolicy::default()).unwrap();
        let mut fe = CaptureFrontEnd::new(c, f).unwrap();
        let mut out = [0f32; BLOCK_10MS];
        let mut blocks = 0;
        for _ in 0..20 {
            p.push_interleaved(&[0.1f32; 441], CaptureInfo::default());
            while fe.next_block(&mut out).unwrap() {
                blocks += 1;
            }
        }
        // 200 ms → 20 blok, eksi resampler gecikmesi/FIFO artığı.
        assert!((17..=20).contains(&blocks), "{blocks}");
    }

    #[test]
    fn stale_capture_is_converted_to_whole_frames() {
        let f = fmt(48_000, 1);
        let (mut p, c) = capture_ring(&f, 200, CapturePolicy::default()).unwrap();
        let mut fe = CaptureFrontEnd::new(c, f).unwrap();
        // 200 ms doldur + 50 ms daha (üretici yeniyi atar, `stale_gap` = 50 ms). Yaş sınırı
        // 60 ms: halkada en çok 10 ms (yaşı 10 + 50 = 60 ms) kalır.
        for _ in 0..25 {
            p.push_interleaved(&[0.5f32; 480], CaptureInfo::default());
        }
        let d = fe.discard_stale();
        assert_eq!(d, 9_120);
        assert_eq!(fe.take_stale_frames(960), 9);
        assert_eq!(fe.take_stale_frames(960), 0);
        assert_eq!(fe.stale_samples_total(), 9_120);
    }

    #[test]
    fn render_back_end_fills_to_target() {
        let f = fmt(44_100, 2);
        let (p, mut c) = render_ring(&f, 200).unwrap();
        let mut be = RenderBackEnd::new(p, f, 20, 5_000).unwrap();
        let block = [0.25f32; BLOCK_10MS];
        let mut pushed = 0;
        while be.wants_more() {
            assert_eq!(be.push_block(&block).unwrap(), 0);
            pushed += 1;
            assert!(pushed < 10);
        }
        assert!(be.level() >= f.interleaved_samples_for_ms(20));
        let mut out = vec![0f32; c.available()];
        assert_eq!(c.pull_interleaved(&mut out), out.len());
        assert!((be.set_relative_ratio(1.001) - 1.001).abs() < 1e-9);
        assert!((be.set_relative_ratio(2.0) - 1.005).abs() < 1e-9);
        assert!(RenderBackEnd::new(render_ring(&f, 20).unwrap().0, f, 20, 5_000).is_err());
    }
}
