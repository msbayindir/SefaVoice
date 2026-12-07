//! `rubato` Async sarmalayıcı; allocation'sız `process_into_buffer`, çalışma zamanında oran. Sahibi: T003 (kayma: T009).
//!
//! - [`MonoResampler`]: tek kanal `rubato::Async<f32>` (sinc). Bir çağrıda tam bir chunk işler;
//!   [`MonoResampler::set_relative_ratio`] kayma düzeltmesini (ADR-006: tek resampler hem hız
//!   dönüşümü hem kayma) rampalı uygular, ±[`ResamplerConfig::max_drift_ppm`] ile sınırlıdır.
//! - [`StreamResampler`]: önceden ayrılmış girdi FIFO'su + [`MonoResampler`]. Cihaz
//!   periyotlarındaki değişken blokları alır, sabit chunk'lar üretir. FIFO taşarsa **en eski
//!   örnekler atılır** (birikme yok) ve sayılır.
//!
//! Kurulum RT dışındadır (rubato filtre tablolarını burada ayırır); `process*`/`push`
//! allocation yapmaz (`tests/no_alloc.rs`).
//!
//! ```
//! use sv_dsp_core::resample::{FixedSide, ResamplerConfig, StreamResampler};
//!
//! // Capture: 44.1 kHz cihaz → 48 kHz, 10 ms'lik (480 örnek) sabit çıkış blokları.
//! let cfg = ResamplerConfig::new(44_100, 48_000, 480, FixedSide::Output);
//! let mut rs = StreamResampler::new(cfg, 4_096).unwrap();
//! let period = [0.0f32; 441];
//! let mut out = [0.0f32; 480];
//! let mut blocks = 0;
//! for _ in 0..10 {
//!     rs.push(&period);
//!     while let Some(n) = rs.process_chunk(&mut out).unwrap() {
//!         assert_eq!(n, 480);
//!         blocks += 1;
//!     }
//! }
//! assert!(blocks >= 8);
//! ```

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Adjustable, Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};
use sv_core::audio::DeviceFormat;

/// Hangi tarafın chunk'ı sabit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixedSide {
    /// Girdi sabit, çıktı değişken.
    Input,
    /// Çıktı sabit, girdi değişken (cihaz bloklarından 10 ms'lik iç bloklar üretmek için).
    Output,
}

/// Resampler ayarları.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResamplerConfig {
    /// Girdi örnekleme hızı (Hz).
    pub input_rate_hz: u32,
    /// Çıktı örnekleme hızı (Hz).
    pub output_rate_hz: u32,
    /// Sabit tarafın chunk uzunluğu (frame).
    pub chunk_frames: usize,
    /// Sabit taraf.
    pub fixed: FixedSide,
    /// Kayma düzeltmesinin üst sınırı (ppm), ≤ [`Self::MAX_DRIFT_PPM`].
    pub max_drift_ppm: u32,
    /// Sinc filtre uzunluğu (8'in katına yuvarlanır); gecikme ≈ uzunluk / 2 çıkış örneği.
    pub sinc_len: usize,
}

impl ResamplerConfig {
    /// Kayma düzeltmesi üst sınırı (ppm): %0.5 (ADR-006).
    pub const MAX_DRIFT_PPM: u32 = 5_000;
    /// Chunk üst sınırı (frame).
    pub const MAX_CHUNK_FRAMES: usize = 8_192;
    /// Varsayılan sinc uzunluğu: 128 (≈ 64 örnek ≈ 1.3 ms @ 48 kHz gecikme).
    pub const DEFAULT_SINC_LEN: usize = 128;

    /// Varsayılan kayma sınırı (%0.5) ve sinc uzunluğuyla ayar.
    pub const fn new(
        input_rate_hz: u32,
        output_rate_hz: u32,
        chunk_frames: usize,
        fixed: FixedSide,
    ) -> Self {
        Self {
            input_rate_hz,
            output_rate_hz,
            chunk_frames,
            fixed,
            max_drift_ppm: Self::MAX_DRIFT_PPM,
            sinc_len: Self::DEFAULT_SINC_LEN,
        }
    }
}

/// Resampler hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResampleError {
    /// Örnekleme hızı `DeviceFormat` sınırları dışında.
    #[error("resample: sample rate out of range")]
    InvalidRate,
    /// Chunk uzunluğu 0 ya da çok büyük; ya da sinc uzunluğu geçersiz.
    #[error("resample: invalid chunk or filter length")]
    InvalidChunk,
    /// Kayma sınırı çok büyük.
    #[error("resample: drift limit out of range")]
    InvalidDrift,
    /// rubato kurulum hatası.
    #[error("resample: construction failed")]
    Construction,
    /// Girdi ya da çıktı tamponu chunk için kısa.
    #[error("resample: buffer too small")]
    BufferTooSmall,
    /// rubato işleme hatası.
    #[error("resample: processing failed")]
    Backend,
}

/// Tek kanallı async (sinc) resampler.
pub struct MonoResampler {
    inner: Async<f32>,
    max_dev: f64,
    rel_ratio: f64,
}

impl core::fmt::Debug for MonoResampler {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MonoResampler")
            .field("ratio", &self.inner.resample_ratio())
            .field("rel_ratio", &self.rel_ratio)
            .field("input_next", &self.inner.input_frames_next())
            .field("output_next", &self.inner.output_frames_next())
            .finish()
    }
}

impl MonoResampler {
    /// Resampler kurar (RT dışında; filtre tabloları burada ayrılır).
    pub fn new(cfg: ResamplerConfig) -> Result<Self, ResampleError> {
        let rate_ok = |r: u32| {
            (DeviceFormat::MIN_SAMPLE_RATE_HZ..=DeviceFormat::MAX_SAMPLE_RATE_HZ).contains(&r)
        };
        if !rate_ok(cfg.input_rate_hz) || !rate_ok(cfg.output_rate_hz) {
            return Err(ResampleError::InvalidRate);
        }
        if cfg.chunk_frames == 0
            || cfg.chunk_frames > ResamplerConfig::MAX_CHUNK_FRAMES
            || !(8..=1024).contains(&cfg.sinc_len)
        {
            return Err(ResampleError::InvalidChunk);
        }
        if cfg.max_drift_ppm > ResamplerConfig::MAX_DRIFT_PPM {
            return Err(ResampleError::InvalidDrift);
        }
        let ratio = f64::from(cfg.output_rate_hz) / f64::from(cfg.input_rate_hz);
        let max_dev = f64::from(cfg.max_drift_ppm) * 1e-6;
        let params = SincInterpolationParameters {
            sinc_len: cfg.sinc_len,
            f_cutoff: None,
            oversampling_factor: 128,
            interpolation: SincInterpolationType::Cubic,
            window: WindowFunction::BlackmanHarris2,
        };
        let fixed = match cfg.fixed {
            FixedSide::Input => FixedAsync::Input,
            FixedSide::Output => FixedAsync::Output,
        };
        // Göreli oran sınırı: kayma payı + rampa payı.
        let max_relative = 1.0 + 2.0 * max_dev.max(1e-4);
        let inner =
            Async::<f32>::new_sinc(ratio, max_relative, &params, cfg.chunk_frames, 1, fixed)
                .map_err(|_| ResampleError::Construction)?;
        Ok(Self {
            inner,
            max_dev,
            rel_ratio: 1.0,
        })
    }

    /// Bir sonraki `process` çağrısının tüketeceği girdi frame'i.
    pub fn input_frames_next(&self) -> usize {
        self.inner.input_frames_next()
    }

    /// Bir sonraki `process` çağrısının üreteceği çıktı frame'i.
    pub fn output_frames_next(&self) -> usize {
        self.inner.output_frames_next()
    }

    /// Olası en büyük girdi ihtiyacı (frame).
    pub fn input_frames_max(&self) -> usize {
        self.inner.input_frames_max()
    }

    /// Olası en büyük çıktı (frame).
    pub fn output_frames_max(&self) -> usize {
        self.inner.output_frames_max()
    }

    /// Algoritmik gecikme (çıktı frame'i).
    pub fn output_delay(&self) -> usize {
        self.inner.output_delay()
    }

    /// Bir chunk işler: `input`'un başından [`Self::input_frames_next`] frame tüketir,
    /// `output`'a [`Self::output_frames_next`] frame yazar; `(tüketilen, üretilen)` döner.
    /// Allocation yapmaz.
    pub fn process(
        &mut self,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(usize, usize), ResampleError> {
        let need_in = self.inner.input_frames_next();
        let need_out = self.inner.output_frames_next();
        let (Some(inp), Some(out)) = (input.get(..need_in), output.get_mut(..need_out)) else {
            return Err(ResampleError::BufferTooSmall);
        };
        let adapter_in =
            InterleavedSlice::new(inp, 1, need_in).map_err(|_| ResampleError::BufferTooSmall)?;
        let mut adapter_out = InterleavedSlice::new_mut(out, 1, need_out)
            .map_err(|_| ResampleError::BufferTooSmall)?;
        self.inner
            .process_into_buffer(&adapter_in, &mut adapter_out, None)
            .map_err(|_| ResampleError::Backend)
    }

    /// Göreli oranı ayarlar (kayma düzeltmesi; `> 1` çıktıyı uzatır/girdiyi yavaş tüketir).
    /// Değer `1 ± max_drift` içine kırpılır, sonraki chunk boyunca rampalanır (tıklama yok).
    /// Uygulanan değeri döndürür. Sonlu olmayan değer yok sayılır. Allocation yapmaz.
    pub fn set_relative_ratio(&mut self, rel: f64) -> f64 {
        if !rel.is_finite() {
            return self.rel_ratio;
        }
        let clamped = rel.clamp(1.0 - self.max_dev, 1.0 + self.max_dev);
        if self
            .inner
            .set_resample_ratio_relative(clamped, true)
            .is_ok()
        {
            self.rel_ratio = clamped;
        }
        self.rel_ratio
    }

    /// Etkin göreli oran.
    pub const fn relative_ratio(&self) -> f64 {
        self.rel_ratio
    }

    /// Durumu sıfırlar (iç tampon sıfırlanır, göreli oran 1'e döner). Allocation yapmaz.
    pub fn reset(&mut self) {
        self.inner.reset();
        self.rel_ratio = 1.0;
    }
}

/// Girdi FIFO'lu akış resampler'ı.
pub struct StreamResampler {
    rs: MonoResampler,
    fifo: Box<[f32]>,
    len: usize,
    dropped: u64,
}

impl core::fmt::Debug for StreamResampler {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StreamResampler")
            .field("rs", &self.rs)
            .field("fifo_len", &self.len)
            .field("fifo_capacity", &self.fifo.len())
            .field("dropped", &self.dropped)
            .finish()
    }
}

impl StreamResampler {
    /// Kurar; FIFO kapasitesi en az iki azami girdi chunk'ı olacak şekilde büyütülür.
    pub fn new(cfg: ResamplerConfig, fifo_capacity_frames: usize) -> Result<Self, ResampleError> {
        let rs = MonoResampler::new(cfg)?;
        let cap = fifo_capacity_frames.max(rs.input_frames_max().saturating_mul(2));
        Ok(Self {
            rs,
            fifo: vec![0.0; cap].into_boxed_slice(),
            len: 0,
            dropped: 0,
        })
    }

    /// Girdi ekler. FIFO taşarsa en eski örnekler atılır; atılan sayısını döndürür.
    pub fn push(&mut self, input: &[f32]) -> usize {
        let cap = self.fifo.len();
        let (src, mut dropped) = if input.len() > cap {
            // Girdinin yalnız son `cap` örneği tutulabilir.
            let skip = input.len().saturating_sub(cap);
            (
                input.get(skip..).unwrap_or(&[]),
                skip.saturating_add(self.len),
            )
        } else {
            (input, 0)
        };
        if dropped > 0 {
            self.len = 0;
        }
        let overflow = self.len.saturating_add(src.len()).saturating_sub(cap);
        if overflow > 0 {
            self.fifo.copy_within(overflow..self.len, 0);
            self.len = self.len.saturating_sub(overflow);
            dropped = dropped.saturating_add(overflow);
        }
        let end = self.len.saturating_add(src.len());
        if let Some(dst) = self.fifo.get_mut(self.len..end) {
            dst.copy_from_slice(src);
            self.len = end;
        }
        self.dropped = self
            .dropped
            .saturating_add(u64::try_from(dropped).unwrap_or(u64::MAX));
        dropped
    }

    /// FIFO'da yeterli girdi varsa bir chunk üretir (`Some(üretilen)`), yoksa `None`.
    /// `out` en az [`MonoResampler::output_frames_next`] uzunlukta olmalı. Allocation yapmaz.
    pub fn process_chunk(&mut self, out: &mut [f32]) -> Result<Option<usize>, ResampleError> {
        let need = self.rs.input_frames_next();
        if self.len < need {
            return Ok(None);
        }
        let input = self.fifo.get(..self.len).unwrap_or(&[]);
        let (consumed, produced) = self.rs.process(input, out)?;
        self.fifo.copy_within(consumed..self.len, 0);
        self.len = self.len.saturating_sub(consumed);
        Ok(Some(produced))
    }

    /// FIFO'daki girdi (frame).
    pub const fn buffered_frames(&self) -> usize {
        self.len
    }

    /// Taşmada atılan toplam girdi örneği.
    pub const fn dropped_frames(&self) -> u64 {
        self.dropped
    }

    /// İç resampler (oran, gecikme sorguları; kayma düzeltmesi).
    pub fn resampler(&mut self) -> &mut MonoResampler {
        &mut self.rs
    }

    /// FIFO ve resampler'ı sıfırlar.
    pub fn reset(&mut self) {
        self.len = 0;
        self.rs.reset();
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
mod tests {
    use super::*;

    fn sine_gen(rate: f64, freq: f64, amp: f32) -> impl FnMut() -> f32 {
        let mut n = 0u64;
        move || {
            let v = amp * (2.0 * core::f64::consts::PI * freq * n as f64 / rate).sin() as f32;
            n += 1;
            v
        }
    }

    #[test]
    fn config_validation() {
        let ok = ResamplerConfig::new(48_000, 48_000, 480, FixedSide::Output);
        assert!(MonoResampler::new(ok).is_ok());
        let bad_rate = ResamplerConfig::new(4_000, 48_000, 480, FixedSide::Output);
        assert_eq!(
            MonoResampler::new(bad_rate).err(),
            Some(ResampleError::InvalidRate)
        );
        let bad_rate = ResamplerConfig::new(48_000, 1_000_000, 480, FixedSide::Output);
        assert_eq!(
            MonoResampler::new(bad_rate).err(),
            Some(ResampleError::InvalidRate)
        );
        let bad_chunk = ResamplerConfig::new(48_000, 44_100, 0, FixedSide::Input);
        assert_eq!(
            MonoResampler::new(bad_chunk).err(),
            Some(ResampleError::InvalidChunk)
        );
        let bad_drift = ResamplerConfig {
            max_drift_ppm: 5_001,
            ..ok
        };
        assert_eq!(
            MonoResampler::new(bad_drift).err(),
            Some(ResampleError::InvalidDrift)
        );
    }

    #[test]
    fn converts_44k1_to_48k_preserving_frequency() {
        let cfg = ResamplerConfig::new(44_100, 48_000, 480, FixedSide::Output);
        let mut rs = StreamResampler::new(cfg, 8_192).unwrap();
        // Gecikme 1–5 ms bütçesinde (ARCHITECTURE §7).
        let delay = rs.resampler().output_delay();
        assert!(delay > 0 && delay < 240, "{delay}");
        let mut gen_in = sine_gen(44_100.0, 1_000.0, 0.5);
        let input: Vec<f32> = (0..44_100).map(|_| gen_in()).collect();
        let mut out = Vec::new();
        let mut block = [0.0f32; 480];
        for period in input.chunks(441) {
            assert_eq!(rs.push(period), 0);
            while let Some(n) = rs.process_chunk(&mut block).unwrap() {
                out.extend_from_slice(&block[..n]);
            }
        }
        // 1 s girdi ≈ 48000 çıktı (FIFO'da kalan < 1 chunk).
        assert!((47_400..=48_000).contains(&out.len()), "{}", out.len());
        // Isınmadan sonra: genlik korunur, sıfır geçişleri 1 kHz'e uyar.
        let tail = &out[4_800..out.len() - 480];
        let peak = tail.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((0.48..0.52).contains(&peak), "{peak}");
        let crossings = tail
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count() as f64;
        let freq = crossings * 48_000.0 / tail.len() as f64;
        assert!((freq - 1_000.0).abs() < 5.0, "{freq}");
    }

    #[test]
    fn ratio_change_produces_no_click() {
        // RX yolu: 48 kHz → 48 kHz + kayma düzeltmesi. Oran ±%0.5 sıçrasa da çıktı sürekli.
        let cfg = ResamplerConfig::new(48_000, 48_000, 480, FixedSide::Output);
        let mut rs = StreamResampler::new(cfg, 8_192).unwrap();
        let mut gen_in = sine_gen(48_000.0, 1_000.0, 0.5);
        let mut out = Vec::new();
        let mut block = [0.0f32; 480];
        let mut input = [0.0f32; 480];
        for k in 0..400 {
            match k {
                100 => assert_eq!(rs.resampler().set_relative_ratio(1.005), 1.005),
                200 => assert_eq!(rs.resampler().set_relative_ratio(0.995), 0.995),
                // Sınır dışı istek kırpılır.
                300 => assert_eq!(rs.resampler().set_relative_ratio(1.5), 1.005),
                _ => {}
            }
            for s in input.iter_mut() {
                *s = gen_in();
            }
            rs.push(&input);
            while let Some(n) = rs.process_chunk(&mut block).unwrap() {
                out.extend_from_slice(&block[..n]);
            }
        }
        assert_eq!(rs.resampler().set_relative_ratio(f64::NAN), 1.005);
        let steady = &out[2_400..];
        // 1 kHz, 0.5 genlik: doğal en büyük ardışık fark 0.5·2π·1000/48000 ≈ 0.0654
        // (frekans %0.5 kayınca ≈ 0.0657). Tıklama bunun çok üstüne çıkardı.
        let max_step = steady
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(max_step < 0.0675, "max step {max_step}");
        // İkinci fark (eğrilik) de sınırlı: süreksiz eğim yok.
        let max_curv = steady
            .windows(3)
            .fold(0.0f32, |m, w| m.max((w[2] - 2.0 * w[1] + w[0]).abs()));
        let natural = 0.5 * (2.0 * core::f32::consts::PI * 1_000.0 / 48_000.0).powi(2);
        assert!(max_curv < natural * 1.1, "curv {max_curv} vs {natural}");
        assert_eq!(rs.dropped_frames(), 0);
    }

    #[test]
    fn drift_ratio_changes_consumption_rate() {
        // Oran < 1: aynı çıktı için daha çok girdi tüketilir (tampon boşalır).
        let cfg = ResamplerConfig::new(48_000, 48_000, 480, FixedSide::Output);
        let mut fast = MonoResampler::new(cfg).unwrap();
        let mut slow = MonoResampler::new(cfg).unwrap();
        fast.set_relative_ratio(0.995);
        slow.set_relative_ratio(1.005);
        let input = vec![0.1f32; 2_048];
        let mut out = [0.0f32; 480];
        let (mut cf, mut cs) = (0usize, 0usize);
        for _ in 0..100 {
            cf += fast.process(&input, &mut out).unwrap().0;
            cs += slow.process(&input, &mut out).unwrap().0;
        }
        // 100 × 480 = 48000 çıkış; ±%0.5 → ≈ 48241 / 47761 girdi.
        assert!((48_150..48_350).contains(&cf), "{cf}");
        assert!((47_650..47_850).contains(&cs), "{cs}");
        assert_eq!(
            fast.process(&input[..10], &mut out),
            Err(ResampleError::BufferTooSmall)
        );
        assert_eq!(
            fast.process(&input, &mut out[..10]),
            Err(ResampleError::BufferTooSmall)
        );
        fast.reset();
        assert_eq!(fast.relative_ratio(), 1.0);
    }

    #[test]
    fn fifo_overflow_drops_oldest() {
        let cfg = ResamplerConfig::new(48_000, 48_000, 480, FixedSide::Output);
        let mut rs = StreamResampler::new(cfg, 0).unwrap();
        let cap = rs.fifo.len();
        assert!(cap >= 960);
        let ramp: Vec<f32> = (0..cap + 100).map(|i| i as f32).collect();
        assert_eq!(rs.push(&ramp[..cap]), 0);
        // 100 örnek daha: en eski 100 atılır.
        assert_eq!(rs.push(&ramp[cap..]), 100);
        assert_eq!(rs.buffered_frames(), cap);
        assert_eq!(rs.fifo[0], 100.0);
        assert_eq!(rs.fifo[cap - 1], (cap + 99) as f32);
        // Kapasiteden uzun tek blok: yalnız son `cap` örnek kalır.
        let long: Vec<f32> = (0..cap * 2).map(|i| -(i as f32)).collect();
        assert_eq!(rs.push(&long), cap * 2);
        assert_eq!(rs.fifo[0], -(cap as f32));
        assert_eq!(rs.dropped_frames(), (100 + cap * 2) as u64);
        rs.reset();
        assert_eq!(rs.buffered_frames(), 0);
        assert!(format!("{rs:?}").contains("StreamResampler"));
    }
}
