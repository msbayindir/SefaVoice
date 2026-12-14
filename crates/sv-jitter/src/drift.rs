//! Kayma denetleyicisi: doluluk → yavaş PI → oran düzeltmesi. Sahibi: T003 (ayar: T009).
//!
//! Gönderen ve alıcı ses saatleri birkaç yüz ppm farklı çalışır; RX render talebiyle
//! sürüldüğünden fark tamponda birikir (ya da tampon boşalır). Denetleyici RX tamponlamasını
//! (jitter buffer derinliği + çözülmüş örnek kuyruğu) hedefle karşılaştırır ve tek `rubato`
//! `Async` örneğinin **göreli oranını** (ADR-006) ±[`DriftConfig::max_correction_ppm`]
//! içinde ayarlar. Derinlik hedefin üstündeyse oran < 1 (girdi daha hızlı tüketilir).
//!
//! Zaman dışarıdan verilir (`dt_s`); duvar saati kullanılmaz. Allocation yapmaz.
//!
//! **Ayar noktası (T009):** kayma katsayılarının tek yeri [`DriftConfig::default`]'tur. T009'da
//! değiştirilmedi: uyarlamalı hedefle 60 dk ±200 ppm benzetiminde (`tests/adaptive_drift_sim.rs`)
//! 10 s'lik ortalama derinlik hedefin ±10 ms içinde kaldı — **yalnız düşük jitter'de (0–15 ms)**.
//! Yüksek jitter'de (0–60 ms) derinlik ölçüsü (en uzak paket) jitter kadar oynar; ±10 ms orada
//! iddia edilmez, yalnız raporlanır (benzetim; gerçek iki-PC ayarı ve ölçümü T009-GC'dedir,
//! `DOĞRULANMADI`).
//!
//! ```
//! use sv_jitter::drift::{DriftConfig, DriftController};
//!
//! let mut c = DriftController::new(DriftConfig::default()).unwrap();
//! // Tampon hedefin 20 ms üstünde: oran 1'in altına iner (sınır içinde).
//! let r = c.update(60.0, 40.0, 0.02);
//! assert!(r < 1.0 && r >= 1.0 - 0.005);
//! ```

/// Denetleyici ayarları.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftConfig {
    /// Oransal kazanç (ppm / ms hata).
    pub kp_ppm_per_ms: f64,
    /// İntegral kazanç (ppm / (ms · s)).
    pub ki_ppm_per_ms_s: f64,
    /// Düzeltme üst sınırı (ppm); [`Self::MIN_LIMIT_PPM`]..=[`Self::MAX_LIMIT_PPM`] (±%0.1–0.5).
    pub max_correction_ppm: f64,
    /// Derinlik ölçümünün üstel ortalama zaman sabiti (s); 20 ms'lik testere dişini süzer.
    pub smoothing_time_s: f64,
}

impl DriftConfig {
    /// Düzeltme sınırının alt değeri (ppm): %0.1.
    pub const MIN_LIMIT_PPM: f64 = 1_000.0;
    /// Düzeltme sınırının üst değeri (ppm): %0.5.
    pub const MAX_LIMIT_PPM: f64 = 5_000.0;
}

impl Default for DriftConfig {
    /// Kp = 20 ppm/ms (10 ms hata → 200 ppm; kapalı döngü zaman sabiti ≈ 100 s),
    /// Ki = Kp² / 4000 (kritik sönümlü), sınır %0.5, süzgeç 2 s.
    fn default() -> Self {
        Self {
            kp_ppm_per_ms: 20.0,
            ki_ppm_per_ms_s: 0.1,
            max_correction_ppm: Self::MAX_LIMIT_PPM,
            smoothing_time_s: 2.0,
        }
    }
}

/// Yapılandırma hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DriftConfigError {
    /// Kazanç negatif ya da sonlu değil.
    #[error("drift: gains must be finite and non-negative")]
    Gain,
    /// Düzeltme sınırı %0.1–0.5 dışında.
    #[error("drift: max correction must be within 1000..=5000 ppm")]
    Limit,
    /// Süzgeç zaman sabiti pozitif ve sonlu değil.
    #[error("drift: smoothing time must be finite and positive")]
    Smoothing,
}

/// PI kayma denetleyicisi.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftController {
    cfg: DriftConfig,
    filtered_ms: f64,
    primed: bool,
    integral_ppm: f64,
    correction_ppm: f64,
}

impl DriftController {
    /// Bir `update` çağrısında kabul edilen en büyük zaman adımı (s).
    pub const MAX_DT_S: f64 = 1.0;

    /// Denetleyici kurar.
    pub fn new(cfg: DriftConfig) -> Result<Self, DriftConfigError> {
        let gain_ok = |g: f64| g.is_finite() && g >= 0.0;
        if !gain_ok(cfg.kp_ppm_per_ms) || !gain_ok(cfg.ki_ppm_per_ms_s) {
            return Err(DriftConfigError::Gain);
        }
        if !(DriftConfig::MIN_LIMIT_PPM..=DriftConfig::MAX_LIMIT_PPM)
            .contains(&cfg.max_correction_ppm)
        {
            return Err(DriftConfigError::Limit);
        }
        if !cfg.smoothing_time_s.is_finite() || cfg.smoothing_time_s <= 0.0 {
            return Err(DriftConfigError::Smoothing);
        }
        Ok(Self {
            cfg,
            filtered_ms: 0.0,
            primed: false,
            integral_ppm: 0.0,
            correction_ppm: 0.0,
        })
    }

    /// Ölçülen RX tamponlamasını (ms) ve hedefi (ms) işler; `dt_s` önceki çağrıdan beri geçen
    /// süredir. Resampler'a verilecek **göreli oranı** döndürür (`1 − düzeltme`).
    /// Sonlu olmayan girdi yok sayılır (önceki oran döner).
    pub fn update(&mut self, depth_ms: f64, target_ms: f64, dt_s: f64) -> f64 {
        if !depth_ms.is_finite() || !target_ms.is_finite() || !dt_s.is_finite() {
            return self.ratio();
        }
        let dt = dt_s.clamp(0.0, Self::MAX_DT_S);
        if self.primed {
            let alpha = dt / (self.cfg.smoothing_time_s + dt);
            self.filtered_ms += alpha * (depth_ms - self.filtered_ms);
        } else {
            self.filtered_ms = depth_ms;
            self.primed = true;
        }
        let error_ms = self.filtered_ms - target_ms;
        let limit = self.cfg.max_correction_ppm;
        // Anti-windup: integral terimi de sınır içinde tutulur.
        self.integral_ppm =
            (self.integral_ppm + self.cfg.ki_ppm_per_ms_s * error_ms * dt).clamp(-limit, limit);
        self.correction_ppm =
            (self.cfg.kp_ppm_per_ms * error_ms + self.integral_ppm).clamp(-limit, limit);
        self.ratio()
    }

    /// Etkin göreli oran (`1 − düzeltme`); her zaman `1 ± max_correction_ppm` içinde.
    pub fn ratio(&self) -> f64 {
        1.0 - self.correction_ppm * 1e-6
    }

    /// Etkin düzeltme (ppm; pozitif = tampon fazla, daha hızlı tüket).
    pub const fn correction_ppm(&self) -> f64 {
        self.correction_ppm
    }

    /// Süzülmüş derinlik (ms).
    pub const fn filtered_depth_ms(&self) -> f64 {
        self.filtered_ms
    }

    /// Ayarlar.
    pub const fn config(&self) -> DriftConfig {
        self.cfg
    }

    /// Durumu sıfırlar (yeniden tamponlama, yeniden bağlanma).
    pub fn reset(&mut self) {
        self.filtered_ms = 0.0;
        self.primed = false;
        self.integral_ppm = 0.0;
        self.correction_ppm = 0.0;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn config_is_validated() {
        let d = DriftConfig::default();
        assert!(DriftController::new(d).is_ok());
        for bad in [
            DriftConfig {
                kp_ppm_per_ms: -1.0,
                ..d
            },
            DriftConfig {
                ki_ppm_per_ms_s: f64::NAN,
                ..d
            },
        ] {
            assert_eq!(DriftController::new(bad), Err(DriftConfigError::Gain));
        }
        for limit in [999.0, 5_001.0, f64::INFINITY] {
            let bad = DriftConfig {
                max_correction_ppm: limit,
                ..d
            };
            assert_eq!(DriftController::new(bad), Err(DriftConfigError::Limit));
        }
        let bad = DriftConfig {
            smoothing_time_s: 0.0,
            ..d
        };
        assert_eq!(DriftController::new(bad), Err(DriftConfigError::Smoothing));
    }

    #[test]
    fn output_is_bounded_and_signed_correctly() {
        let mut c = DriftController::new(DriftConfig::default()).unwrap();
        assert_eq!(c.ratio(), 1.0);
        for _ in 0..10_000 {
            c.update(10_000.0, 40.0, 0.02);
        }
        assert!((c.ratio() - (1.0 - 0.005)).abs() < 1e-12);
        c.reset();
        for _ in 0..10_000 {
            c.update(0.0, 200.0, 0.02);
        }
        assert!((c.ratio() - (1.0 + 0.005)).abs() < 1e-12);
        // Sonlu olmayan girdi durumu bozmaz.
        let before = c.ratio();
        assert_eq!(c.update(f64::NAN, 40.0, 0.02), before);
        assert_eq!(c.update(40.0, f64::INFINITY, 0.02), before);
        assert_eq!(c.update(40.0, 40.0, f64::NAN), before);
        assert!(c.filtered_depth_ms().is_finite());
        assert_eq!(c.config(), DriftConfig::default());
        assert!(c.correction_ppm() < 0.0);
    }

    #[test]
    fn integral_removes_steady_state_error() {
        // Basit tesis: derinlik, (sürüklenme − düzeltme) ile değişir (1 ppm = 0.001 ms/s).
        let mut c = DriftController::new(DriftConfig::default()).unwrap();
        let drift_ppm = 200.0;
        let mut depth = 40.0;
        let dt = 0.02;
        for _ in 0..(600.0 / dt) as usize {
            c.update(depth, 40.0, dt);
            depth += (drift_ppm - c.correction_ppm()) * 1e-3 * dt;
        }
        assert!((depth - 40.0).abs() < 0.5, "depth {depth}");
        assert!((c.correction_ppm() - drift_ppm).abs() < 5.0);
    }
}
