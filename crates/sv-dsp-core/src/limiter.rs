//! Yumuşak limiter. Sahibi: T003.
//!
//! Lookahead'siz tepe limiter (gecikme eklemez): örnek başına tepe → hedef kazanç; kazanç
//! hızlı atak / yavaş bırakmayla yumuşatılır. Atak süresindeki aşım, eşiğin üstünde
//! `tanh` dizlikli yumuşak kırpıcıyla karşılanır; çıktı her zaman `|y| ≤ 1.0`.
//! Eşiğin altındaki sinyal **bit düzeyinde değişmeden** geçer. Sonlu olmayan örnek 0 olur.
//! Allocation yapmaz.
//!
//! ```
//! use sv_dsp_core::limiter::{LimiterConfig, SoftLimiter};
//!
//! let mut lim = SoftLimiter::new(LimiterConfig::default()).unwrap();
//! let mut block = [0.5f32, 3.0, -4.0, 0.1];
//! lim.process(&mut block);
//! assert!(block.iter().all(|s| s.abs() <= 1.0));
//! assert_eq!(block[0], 0.5); // eşiğin altında: değişmez
//! ```

use sv_core::audio::SAMPLE_RATE_HZ;

/// Limiter ayarları.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LimiterConfig {
    /// Eşik (doğrusal, 0 < eşik < 1). Varsayılan −1 dBFS.
    pub threshold: f32,
    /// Atak süresi (ms).
    pub attack_ms: f32,
    /// Bırakma süresi (ms).
    pub release_ms: f32,
    /// Örnekleme hızı (Hz).
    pub sample_rate_hz: u32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            // −1 dBFS
            threshold: 0.891_250_9,
            attack_ms: 1.0,
            release_ms: 80.0,
            sample_rate_hz: SAMPLE_RATE_HZ,
        }
    }
}

/// Yapılandırma hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LimiterError {
    /// Eşik (0, 1) dışında.
    #[error("limiter: threshold must be in (0, 1)")]
    Threshold,
    /// Süre pozitif ve sonlu değil ya da örnekleme hızı sıfır.
    #[error("limiter: times must be finite and positive, sample rate non-zero")]
    Timing,
}

/// Blok istatistiği.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LimiterReport {
    /// Bloktaki en düşük kazanç (1.0 = sınırlama yok).
    pub min_gain: f32,
    /// Yumuşak kırpıcının devreye girdiği örnek sayısı.
    pub clipped: u32,
    /// Sıfırlanan sonlu olmayan örnek sayısı.
    pub non_finite: u32,
}

/// Yumuşak limiter.
#[derive(Debug, Clone)]
pub struct SoftLimiter {
    threshold: f32,
    attack: f64,
    release: f64,
    /// Kazanç durumu f64'tür: f32'de bırakma artımı 1.0 yakınında ulp'nin altına düşüp
    /// takılırdı (kazanç 1'e hiç dönmezdi).
    gain: f64,
}

impl SoftLimiter {
    /// Limiter kurar.
    pub fn new(cfg: LimiterConfig) -> Result<Self, LimiterError> {
        if !(cfg.threshold > 0.0 && cfg.threshold < 1.0) {
            return Err(LimiterError::Threshold);
        }
        let ok = |t: f32| t.is_finite() && t > 0.0;
        if !ok(cfg.attack_ms) || !ok(cfg.release_ms) || cfg.sample_rate_hz == 0 {
            return Err(LimiterError::Timing);
        }
        let coef = |ms: f32| {
            let samples = f64::from(ms) * 1e-3 * f64::from(cfg.sample_rate_hz);
            1.0 - (-1.0 / samples.max(1.0)).exp()
        };
        Ok(Self {
            threshold: cfg.threshold,
            attack: coef(cfg.attack_ms),
            release: coef(cfg.release_ms),
            gain: 1.0,
        })
    }

    /// Bloğu yerinde sınırlar.
    pub fn process(&mut self, block: &mut [f32]) -> LimiterReport {
        let thr = self.threshold;
        let knee = 1.0 - thr;
        let mut report = LimiterReport {
            min_gain: self.gain as f32,
            clipped: 0,
            non_finite: 0,
        };
        for s in block.iter_mut() {
            let mut x = *s;
            if !x.is_finite() {
                x = 0.0;
                report.non_finite = report.non_finite.saturating_add(1);
            }
            let peak = x.abs();
            let target = if peak > thr {
                f64::from(thr) / f64::from(peak)
            } else {
                1.0
            };
            let coef = if target < self.gain {
                self.attack
            } else {
                self.release
            };
            self.gain += (target - self.gain) * coef;
            // Bırakma 1.0'a yaklaşırken kayan nokta artığı kalmasın: eşik altı bit-exact.
            if self.gain > 0.999_999 {
                self.gain = 1.0;
            }
            report.min_gain = report.min_gain.min(self.gain as f32);
            let y = if self.gain == 1.0 {
                x
            } else {
                (f64::from(x) * self.gain) as f32
            };
            let a = y.abs();
            *s = if a <= thr {
                y
            } else {
                report.clipped = report.clipped.saturating_add(1);
                // |y| ∈ (thr, ∞) → (thr, 1]: sürekli ve türevi eşikte 1 (f32'de tanh → 1.0
                // doyabilir; tavan 1.0 açıkça uygulanır).
                (thr + knee * ((a - thr) / knee).tanh())
                    .min(1.0)
                    .copysign(y)
            };
        }
        report
    }

    /// Etkin kazanç.
    pub fn gain(&self) -> f32 {
        self.gain as f32
    }

    /// Durumu sıfırlar.
    pub fn reset(&mut self) {
        self.gain = 1.0;
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]
mod tests {
    use super::*;

    fn sine(n: usize, amp: f32, f: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * core::f32::consts::PI * f * i as f32 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn config_validation() {
        let d = LimiterConfig::default();
        for t in [0.0, 1.0, -0.5, f32::NAN] {
            let c = LimiterConfig { threshold: t, ..d };
            assert_eq!(SoftLimiter::new(c).err(), Some(LimiterError::Threshold));
        }
        let c = LimiterConfig {
            attack_ms: 0.0,
            ..d
        };
        assert_eq!(SoftLimiter::new(c).err(), Some(LimiterError::Timing));
        let c = LimiterConfig {
            sample_rate_hz: 0,
            ..d
        };
        assert_eq!(SoftLimiter::new(c).err(), Some(LimiterError::Timing));
    }

    #[test]
    fn below_threshold_is_bit_exact() {
        let mut lim = SoftLimiter::new(LimiterConfig::default()).unwrap();
        let input = sine(48_000, 0.8, 440.0);
        let mut out = input.clone();
        let r = lim.process(&mut out);
        assert_eq!(out, input);
        assert_eq!(r.min_gain, 1.0);
        assert_eq!(r.clipped, 0);
    }

    #[test]
    fn loud_signal_is_bounded_and_recovers() {
        let mut lim = SoftLimiter::new(LimiterConfig::default()).unwrap();
        // +12 dB'lik sinüs ve tekil darbeler.
        let mut loud = sine(48_000, 4.0, 300.0);
        loud[1000] = 1e9;
        loud[2000] = -1e9;
        loud[3000] = f32::NAN;
        let r = lim.process(&mut loud);
        assert!(loud.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        assert!(r.min_gain < 0.3);
        assert_eq!(r.non_finite, 1);
        // Kararlı durumda çıktı tepe değeri eşiğe yakın (aşırı pompalama yok).
        let tail_peak = loud[24_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(tail_peak > 0.85 && tail_peak <= 1.0, "{tail_peak}");
        // Sessizlikten sonra kazanç 1'e döner ve geçiş yine bit-exact olur.
        // 80 ms bırakma: ~1.1 s sonra kazanç 1 − 1e-6 eşiğini geçip tam 1.0 olur.
        let mut quiet = vec![0.0f32; 96_000];
        lim.process(&mut quiet);
        assert_eq!(lim.gain(), 1.0);
        let input = sine(4_800, 0.5, 1000.0);
        let mut out = input.clone();
        lim.process(&mut out);
        assert_eq!(out, input);
        lim.reset();
        assert_eq!(lim.gain(), 1.0);
    }

    #[test]
    fn output_is_continuous_no_clicks() {
        // Ani +20 dB sıçramada kazanç yumuşar: ardışık örnek farkı sınırlı kalır.
        let mut lim = SoftLimiter::new(LimiterConfig::default()).unwrap();
        let mut x = sine(9_600, 0.2, 200.0);
        for s in &mut x[4_800..] {
            *s *= 10.0;
        }
        lim.process(&mut x);
        let max_step = x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        // 200 Hz, tepe < 1: doğal en büyük adım 2π·200/48000 ≈ 0.026.
        assert!(max_step < 0.1, "{max_step}");
    }
}
