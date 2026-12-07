//! Sabit hedef (T003) ve uyarlamalı (T009) `JitterPolicy` uygulamaları.
//!
//! [`FixedPolicy`] hedefi değiştirmez; yalnızca tampon hedefin çok üstüne çıkınca
//! (ağ takılmasından sonra gelen paket yığını) [`PlayoutAdjust::Accelerate`] önerir ve
//! jitter buffer en eski frame'leri atarak hedefe döner ("en eski ses atılır, biriktirilmez").
//! Uyarlamalı hedef T009'dadır.
//!
//! ```
//! use sv_core::pipeline::{JitterPolicy, PlayoutAdjust};
//! use sv_jitter::policy::FixedPolicy;
//!
//! let p = FixedPolicy::new(40, 60);
//! assert_eq!(p.target_delay_ms(), 40);
//! assert_eq!(p.playout_adjust(60), PlayoutAdjust::Normal);
//! assert_eq!(p.playout_adjust(120), PlayoutAdjust::Accelerate);
//! ```

use sv_core::pipeline::{
    ArrivalSample, JitterPolicy, MAX_JITTER_TARGET_MS, MIN_JITTER_TARGET_MS, PlayoutAdjust,
};

/// Sabit hedefli politika.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedPolicy {
    target_ms: u32,
    max_excess_ms: u32,
}

impl FixedPolicy {
    /// Varsayılan hedef (ms): ARCHITECTURE §7 bütçesinin üst ucu (20–40 ms).
    pub const DEFAULT_TARGET_MS: u32 = 40;
    /// Hedefin üstünde izin verilen fazlalık (ms); aşılınca en eski frame'ler atılır.
    pub const DEFAULT_MAX_EXCESS_MS: u32 = 60;
    /// Fazlalık alt sınırı (ms): bir frame'den az olursa normal varış dalgalanması da atılırdı.
    pub const MIN_EXCESS_MS: u32 = 20;
    /// Fazlalık üst sınırı (ms).
    pub const MAX_EXCESS_MS: u32 = 1_000;

    /// Politika kurar; hedef [`MIN_JITTER_TARGET_MS`]..=[`MAX_JITTER_TARGET_MS`],
    /// fazlalık [`Self::MIN_EXCESS_MS`]..=[`Self::MAX_EXCESS_MS`] aralığına kırpılır.
    pub fn new(target_ms: u32, max_excess_ms: u32) -> Self {
        Self {
            target_ms: target_ms.clamp(MIN_JITTER_TARGET_MS, MAX_JITTER_TARGET_MS),
            max_excess_ms: max_excess_ms.clamp(Self::MIN_EXCESS_MS, Self::MAX_EXCESS_MS),
        }
    }

    /// İzin verilen fazlalık (ms).
    pub const fn max_excess_ms(&self) -> u32 {
        self.max_excess_ms
    }
}

impl Default for FixedPolicy {
    fn default() -> Self {
        Self::new(Self::DEFAULT_TARGET_MS, Self::DEFAULT_MAX_EXCESS_MS)
    }
}

impl JitterPolicy for FixedPolicy {
    fn on_arrival(&mut self, _arrival: &ArrivalSample) {}

    fn target_delay_ms(&self) -> u32 {
        self.target_ms
    }

    /// `Accelerate`: derinlik > hedef + fazlalık. `Decelerate`: derinlik + fazlalık < hedef
    /// (yalnız öneri; sabit tampon buna göre davranmaz, T009 kullanır). Diğer: `Normal`.
    fn playout_adjust(&self, depth_ms: u32) -> PlayoutAdjust {
        if depth_ms > self.target_ms.saturating_add(self.max_excess_ms) {
            PlayoutAdjust::Accelerate
        } else if depth_ms.saturating_add(self.max_excess_ms) < self.target_ms {
            PlayoutAdjust::Decelerate
        } else {
            PlayoutAdjust::Normal
        }
    }

    fn reset(&mut self) {}
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn target_is_clamped_to_contract_range() {
        assert_eq!(
            FixedPolicy::new(0, 60).target_delay_ms(),
            MIN_JITTER_TARGET_MS
        );
        assert_eq!(
            FixedPolicy::new(u32::MAX, 60).target_delay_ms(),
            MAX_JITTER_TARGET_MS
        );
        assert_eq!(FixedPolicy::new(40, 0).max_excess_ms(), 20);
        assert_eq!(FixedPolicy::new(40, u32::MAX).max_excess_ms(), 1_000);
        let p = FixedPolicy::new(200, 1_000);
        assert_eq!(p.playout_adjust(u32::MAX), PlayoutAdjust::Accelerate);
        assert_eq!(p.playout_adjust(0), PlayoutAdjust::Normal);
        let p = FixedPolicy::new(100, 20);
        assert_eq!(p.playout_adjust(0), PlayoutAdjust::Decelerate);
        assert_eq!(p.playout_adjust(100), PlayoutAdjust::Normal);
        assert_eq!(p.playout_adjust(121), PlayoutAdjust::Accelerate);
    }
}
