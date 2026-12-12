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

/// Uyarlamalı politika ayarları (T009). Tüm değerler [`AdaptivePolicy::new`]'de sınırlara
/// kırpılır; kötü değer panik üretmez.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveConfig {
    /// Hedef alt sınırı (ms); en az [`MIN_JITTER_TARGET_MS`].
    pub min_target_ms: u32,
    /// Hedef üst sınırı (ms); en çok [`MAX_JITTER_TARGET_MS`].
    pub max_target_ms: u32,
    /// Varış gecikmesi yüzdeliği (binde; 950 = p95), 500..=999.
    pub quantile_permille: u16,
    /// Yüzdeliğe eklenen pay (ms): FEC için N+1 paketinin tamponda olması (bir frame).
    pub headroom_ms: u32,
    /// Küçültme bekleme süresi (ms): istenen hedef bu kadar süre boyunca etkin hedefin en az
    /// [`Self::hysteresis_ms`] altında kalırsa hedef [`Self::shrink_step_ms`] kadar iner.
    pub shrink_hold_ms: u32,
    /// Küçültme adımı (ms).
    pub shrink_step_ms: u32,
    /// Histerezis bandı (ms): bu kadarlık düşüş küçültme saymaz.
    pub hysteresis_ms: u32,
    /// Hedefin üstünde izin verilen fazlalık (ms); aşılınca en eski frame'ler atılır.
    pub max_excess_ms: u32,
}

impl Default for AdaptiveConfig {
    /// Alt sınır 40 ms (bugünkü sabit hedef; uyarlama yalnız büyütür), p95 + 20 ms, küçültme
    /// 2 s'de bir 10 ms (yavaş), histerezis 10 ms, fazlalık 60 ms.
    fn default() -> Self {
        Self {
            min_target_ms: FixedPolicy::DEFAULT_TARGET_MS,
            max_target_ms: MAX_JITTER_TARGET_MS,
            quantile_permille: 950,
            headroom_ms: 20,
            shrink_hold_ms: 2_000,
            shrink_step_ms: 10,
            hysteresis_ms: 10,
            max_excess_ms: FixedPolicy::DEFAULT_MAX_EXCESS_MS,
        }
    }
}

impl AdaptiveConfig {
    /// Değerleri sözleşme sınırlarına kırpar.
    pub fn clamped(self) -> Self {
        let min_target_ms = self
            .min_target_ms
            .clamp(MIN_JITTER_TARGET_MS, MAX_JITTER_TARGET_MS);
        Self {
            min_target_ms,
            max_target_ms: self
                .max_target_ms
                .clamp(min_target_ms, MAX_JITTER_TARGET_MS),
            quantile_permille: self.quantile_permille.clamp(500, 999),
            headroom_ms: self.headroom_ms.min(MAX_JITTER_TARGET_MS),
            shrink_hold_ms: self.shrink_hold_ms.clamp(100, 60_000),
            shrink_step_ms: self.shrink_step_ms.clamp(1, MAX_JITTER_TARGET_MS),
            hysteresis_ms: self.hysteresis_ms.min(MAX_JITTER_TARGET_MS),
            max_excess_ms: self
                .max_excess_ms
                .clamp(FixedPolicy::MIN_EXCESS_MS, FixedPolicy::MAX_EXCESS_MS),
        }
    }
}

/// Gecikme penceresinin paket sayısı (20 ms'de ≈ 10 s, 10 ms'de ≈ 5 s).
pub const ADAPTIVE_WINDOW_PACKETS: usize = 512;
/// Gecikme histogramının kutu sayısı (1 ms'lik kutular; son kutu "≥ 255 ms").
pub const ADAPTIVE_HISTOGRAM_BINS: usize = 256;
/// Yüzdelik hesaplanmadan önce gereken asgari örnek.
pub const ADAPTIVE_MIN_SAMPLES: u32 = 20;
/// Bu kadar büyük gecikme sıçraması (µs) akış kesintisi sayılır: pencere yeniden kurulur.
pub const ADAPTIVE_REBASE_US: i64 = 1_000_000;
/// Art arda bu kadar varış hedefin üstünde gecikmeli gelirse (gecikme adımı: yol değişti,
/// kuyruk doldu) hedef yüzdeliği beklemeden bu varışların en küçüğüne + pay'a büyütülür.
/// Yüzdelik penceresi bir adımı ancak %5'i dolunca (≈ 26 paket, 0.5 s) görür; o sürede her
/// paket geç kalıp atılırdı.
pub const ADAPTIVE_STEP_PACKETS: u8 = 3;

/// Uyarlamalı jitter hedefi (T009, ADR-006): göreli varış gecikmesinin yüzdeliğinden.
///
/// Her varışta göreli geçiş süresi `d = varış − zaman_damgası` (µs) hesaplanır; son
/// [`ADAPTIVE_WINDOW_PACKETS`] varışın en küçüğüne göre fark (`d − min`, ms, 0..=255'e
/// kırpılır) histograma girer. İstenen hedef `yüzdelik + headroom`, `[min, max]` içinde ve
/// 5 ms'ye yukarı yuvarlanmış. **Büyütme hızlı** (hemen), **küçültme yavaş** (histerezis +
/// bekleme + adım). Tüm durum sabit boyutlu dizilerdedir; `on_arrival` allocation yapmaz
/// (O(256) tarama).
///
/// **Güvenilmeyen girdi:** zaman damgası karşıdandır; uç değerler son kutuya kırpılır ve
/// hedef hiçbir girdiyle `max_target_ms`'i (≤ 200 ms) aşamaz.
///
/// **Gecikme adımı:** art arda [`ADAPTIVE_STEP_PACKETS`] varış hedefin üstünde gelirse hedef,
/// yüzdeliği beklemeden bu varışların en küçüğü + pay'a büyür (tampon boşalınca genişletme
/// başlar; paketler geç kalıp atılmaz).
///
/// [`JitterPolicy::playout_adjust`]: derinlik > hedef + fazlalık → `Accelerate` (tampon en
/// eskiyi atar); derinlik + 20 ms < hedef → `Decelerate` (tampon boşalınca konumu ilerletmeden
/// PLC ile **genişletir**; `buffer` modülü). `FixedPolicy` varsayılanlarıyla `Decelerate`
/// hiç dönmez: sabit davranış değişmez.
///
/// ```
/// use sv_core::pipeline::{ArrivalSample, JitterPolicy};
/// use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy};
///
/// let mut p = AdaptivePolicy::new(AdaptiveConfig::default());
/// assert_eq!(p.target_delay_ms(), 40);
/// // 0–60 ms düzgün jitter: hedef hızla büyür (p95 ≈ 57 ms + 20 ms pay).
/// for k in 0u32..400 {
///     let jitter_us = u64::from((k * 37) % 61) * 1_000;
///     p.on_arrival(&ArrivalSample {
///         seq: k as u16,
///         timestamp: k * 960,
///         arrival_us: u64::from(k) * 20_000 + jitter_us,
///         silence: false,
///     });
/// }
/// assert!((75..=80).contains(&p.target_delay_ms()), "{}", p.target_delay_ms());
/// ```
#[derive(Clone)]
pub struct AdaptivePolicy {
    cfg: AdaptiveConfig,
    target_ms: u32,
    /// Hedefin altında kalmaya başlanan yerel zaman (µs).
    below_since_us: Option<u64>,
    /// Genişletilmiş zaman damgası (sarmasız) ve son ham değer.
    ext_ts: i64,
    last_ts: Option<u32>,
    last_transit_us: i64,
    /// Pencere: göreli geçiş süreleri (µs) ve histogram kutuları, halka.
    transit: [i64; ADAPTIVE_WINDOW_PACKETS],
    bins: [u8; ADAPTIVE_WINDOW_PACKETS],
    head: usize,
    len: usize,
    /// Penceredeki en küçük geçiş süresi için tekdüze kuyruk (dizinler, artan değer).
    minq: [u16; ADAPTIVE_WINDOW_PACKETS],
    minq_head: usize,
    minq_len: usize,
    /// Toplam eklenen örnek (pencere dizini için; sarmalı).
    pushed: u64,
    hist: [u16; ADAPTIVE_HISTOGRAM_BINS],
    /// Histogram kutularının görece hesaplandığı taban (µs).
    hist_base_us: i64,
    rebases: u64,
    /// Art arda hedefin üstünde gelen varış sayısı ve en küçük göreli gecikmesi (ms).
    step_streak: u8,
    step_min_ms: u32,
    step_grows: u64,
}

impl core::fmt::Debug for AdaptivePolicy {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AdaptivePolicy")
            .field("cfg", &self.cfg)
            .field("target_ms", &self.target_ms)
            .field("samples", &self.len)
            .field("rebases", &self.rebases)
            .finish_non_exhaustive()
    }
}

impl Default for AdaptivePolicy {
    fn default() -> Self {
        Self::new(AdaptiveConfig::default())
    }
}

impl AdaptivePolicy {
    /// Politika kurar (RT dışında; ≈ 6 KiB durum kutulanarak verilir).
    pub fn new(cfg: AdaptiveConfig) -> Self {
        let cfg = cfg.clamped();
        Self {
            cfg,
            target_ms: cfg.min_target_ms,
            below_since_us: None,
            ext_ts: 0,
            last_ts: None,
            last_transit_us: 0,
            transit: [0; ADAPTIVE_WINDOW_PACKETS],
            bins: [0; ADAPTIVE_WINDOW_PACKETS],
            head: 0,
            len: 0,
            minq: [0; ADAPTIVE_WINDOW_PACKETS],
            minq_head: 0,
            minq_len: 0,
            pushed: 0,
            hist: [0; ADAPTIVE_HISTOGRAM_BINS],
            hist_base_us: i64::MAX,
            rebases: 0,
            step_streak: 0,
            step_min_ms: u32::MAX,
            step_grows: 0,
        }
    }

    /// Ayarlar (kırpılmış).
    pub const fn config(&self) -> AdaptiveConfig {
        self.cfg
    }

    /// Penceredeki örnek sayısı.
    pub const fn samples(&self) -> usize {
        self.len
    }

    /// Akış kesintisi nedeniyle pencerenin yeniden kurulma sayısı.
    pub const fn rebases(&self) -> u64 {
        self.rebases
    }

    /// Gecikme adımı algısıyla (yüzdeliği beklemeden) hedef büyütme sayısı.
    pub const fn step_grows(&self) -> u64 {
        self.step_grows
    }

    /// Penceredeki göreli gecikmenin istenen yüzdeliği (ms); örnek yetersizse `None`.
    pub fn quantile_ms(&self) -> Option<u32> {
        let n = u32::try_from(self.len).unwrap_or(u32::MAX);
        if n < ADAPTIVE_MIN_SAMPLES {
            return None;
        }
        // rank = ceil(n · q / 1000), 1..=n.
        let rank = (u64::from(n) * u64::from(self.cfg.quantile_permille))
            .div_ceil(1000)
            .clamp(1, u64::from(n));
        let mut acc = 0u64;
        for (i, c) in self.hist.iter().enumerate() {
            acc = acc.saturating_add(u64::from(*c));
            if acc >= rank {
                return u32::try_from(i).ok();
            }
        }
        u32::try_from(ADAPTIVE_HISTOGRAM_BINS.saturating_sub(1)).ok()
    }

    fn clear_window(&mut self) {
        self.step_streak = 0;
        self.step_min_ms = u32::MAX;
        self.head = 0;
        self.len = 0;
        self.minq_head = 0;
        self.minq_len = 0;
        self.hist = [0; ADAPTIVE_HISTOGRAM_BINS];
        self.hist_base_us = i64::MAX;
    }

    fn window_slot(&self, offset: usize) -> usize {
        self.head.wrapping_add(offset) % ADAPTIVE_WINDOW_PACKETS
    }

    /// Yeni geçiş süresini pencereye ekler; en eskiyi (doluysa) çıkarır; kutuyu döndürür.
    fn push_transit(&mut self, transit_us: i64) -> u8 {
        let cap = ADAPTIVE_WINDOW_PACKETS;
        if self.len == cap {
            // En eskiyi çıkar.
            let old_bin = self.bins.get(self.head).copied().unwrap_or(0);
            if let Some(c) = self.hist.get_mut(usize::from(old_bin)) {
                *c = c.saturating_sub(1);
            }
            let oldest_idx = (self.pushed.wrapping_sub(cap as u64) % 65_536) as u16;
            if self.minq_len > 0 && self.minq.get(self.minq_head).copied() == Some(oldest_idx) {
                self.minq_head = (self.minq_head + 1) % cap;
                self.minq_len -= 1;
            }
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        let pos = self.window_slot(self.len);
        let idx = (self.pushed % 65_536) as u16;
        // Tekdüze kuyruk: arkadaki daha büyük ya da eşit değerler atılır.
        while self.minq_len > 0 {
            let back = (self.minq_head + self.minq_len - 1) % cap;
            let back_idx = self.minq.get(back).copied().unwrap_or(0);
            let back_val = self.transit_of(back_idx);
            if back_val >= transit_us {
                self.minq_len -= 1;
            } else {
                break;
            }
        }
        if let Some(t) = self.transit.get_mut(pos) {
            *t = transit_us;
        }
        let back = (self.minq_head + self.minq_len) % cap;
        if let Some(m) = self.minq.get_mut(back) {
            *m = idx;
        }
        self.minq_len += 1;
        self.len += 1;
        self.pushed = self.pushed.wrapping_add(1);
        let min = self
            .minq
            .get(self.minq_head)
            .map_or(transit_us, |i| self.transit_of(*i));
        if min > self.hist_base_us.saturating_add(1_000) {
            // Pencere tabanı yükseldi (kalıcı gecikme artışı pencereden çıktı): eski örneklerin
            // kutuları eski tabana göreydi, yeni tabana göre yeniden kurulur (O(pencere), seyrek).
            self.rebuild_histogram(min);
        } else if min < self.hist_base_us {
            // Taban düştü: eski kutular kendi dönemlerine göre doğru kalır; yeni örnekler yeni
            // tabana göre girer (gecikme düşüşü hedefi büyütmez).
            self.hist_base_us = min;
        }
        let rel_ms = transit_us.saturating_sub(min) / 1_000;
        let bin = u8::try_from(rel_ms.clamp(0, 255)).unwrap_or(u8::MAX);
        if let Some(b) = self.bins.get_mut(pos) {
            *b = bin;
        }
        if let Some(c) = self.hist.get_mut(usize::from(bin)) {
            *c = c.saturating_add(1);
        }
        bin
    }

    /// Gecikme adımı: art arda [`ADAPTIVE_STEP_PACKETS`] varış hedefin üstündeyse hedef hemen
    /// büyür (yine `max_target_ms` ile sınırlı).
    fn detect_step(&mut self, rel_ms: u32) {
        if self.len < ADAPTIVE_MIN_SAMPLES as usize || rel_ms < self.target_ms {
            self.step_streak = 0;
            self.step_min_ms = u32::MAX;
            return;
        }
        self.step_streak = self.step_streak.saturating_add(1);
        self.step_min_ms = self.step_min_ms.min(rel_ms);
        if self.step_streak >= ADAPTIVE_STEP_PACKETS {
            let want = self
                .step_min_ms
                .saturating_add(self.cfg.headroom_ms)
                .div_ceil(5)
                .saturating_mul(5)
                .clamp(self.cfg.min_target_ms, self.cfg.max_target_ms);
            if want > self.target_ms {
                self.target_ms = want;
                self.below_since_us = None;
                self.step_grows = self.step_grows.saturating_add(1);
            }
            self.step_streak = 0;
            self.step_min_ms = u32::MAX;
        }
    }

    /// Kutuları yeni tabana göre yeniden kurar (en yeni örnek henüz eklenmemiş olabilir; o
    /// çağıran tarafından eklenir).
    fn rebuild_histogram(&mut self, base_us: i64) {
        self.hist = [0; ADAPTIVE_HISTOGRAM_BINS];
        self.hist_base_us = base_us;
        // Son eklenen konum (`len − 1`) henüz kutulanmadı: çağıran ekleyecek.
        for o in 0..self.len.saturating_sub(1) {
            let pos = self.window_slot(o);
            let t = self.transit.get(pos).copied().unwrap_or(base_us);
            let rel_ms = t.saturating_sub(base_us) / 1_000;
            let bin = u8::try_from(rel_ms.clamp(0, 255)).unwrap_or(u8::MAX);
            if let Some(b) = self.bins.get_mut(pos) {
                *b = bin;
            }
            if let Some(c) = self.hist.get_mut(usize::from(bin)) {
                *c = c.saturating_add(1);
            }
        }
    }

    /// Mutlak örnek dizinindeki (mod 65536) geçiş süresi. Dizin penceredeyse geçerlidir.
    fn transit_of(&self, idx: u16) -> i64 {
        let newest = (self.pushed % 65_536) as u16;
        let back = usize::from(newest.wrapping_sub(idx));
        // `back` ≥ 1 ve ≤ len: pencere içi; konum = head + len − back.
        let pos = self.window_slot(self.len.wrapping_add(ADAPTIVE_WINDOW_PACKETS) - back);
        self.transit.get(pos).copied().unwrap_or(0)
    }

    fn update_target(&mut self, now_us: u64) {
        let Some(q) = self.quantile_ms() else {
            return;
        };
        let raw = q.saturating_add(self.cfg.headroom_ms);
        let desired = raw
            .div_ceil(5)
            .saturating_mul(5)
            .clamp(self.cfg.min_target_ms, self.cfg.max_target_ms);
        if desired > self.target_ms {
            // Büyütme hızlı.
            self.target_ms = desired;
            self.below_since_us = None;
        } else if desired.saturating_add(self.cfg.hysteresis_ms) <= self.target_ms {
            let since = *self.below_since_us.get_or_insert(now_us);
            let hold_us = u64::from(self.cfg.shrink_hold_ms).saturating_mul(1_000);
            if now_us.saturating_sub(since) >= hold_us {
                self.target_ms = self
                    .target_ms
                    .saturating_sub(self.cfg.shrink_step_ms)
                    .max(desired)
                    .max(self.cfg.min_target_ms);
                self.below_since_us = Some(now_us);
            }
        } else {
            self.below_since_us = None;
        }
    }
}

impl JitterPolicy for AdaptivePolicy {
    fn on_arrival(&mut self, arrival: &ArrivalSample) {
        // Zaman damgasını sarmasız genişlet (i32 farkı; ±12 saatten büyük sıçrama sarmalanır).
        if let Some(prev) = self.last_ts {
            let d = arrival.timestamp.wrapping_sub(prev) as i32;
            self.ext_ts = self.ext_ts.saturating_add(i64::from(d));
        }
        self.last_ts = Some(arrival.timestamp);
        // örnek → µs: × 125 / 6.
        let ts_us = self.ext_ts.saturating_mul(125) / 6;
        let arrival_us = i64::try_from(arrival.arrival_us).unwrap_or(i64::MAX);
        let transit = arrival_us.saturating_sub(ts_us);
        if self.len > 0 && transit.saturating_sub(self.last_transit_us).abs() > ADAPTIVE_REBASE_US {
            // Akış kesintisi / zaman damgası sıçraması: pencere yeniden kurulur. Hedef korunur
            // (yavaş küçültme kuralı geçerli kalır).
            self.clear_window();
            self.rebases = self.rebases.saturating_add(1);
        }
        self.last_transit_us = transit;
        let rel_ms = self.push_transit(transit);
        self.update_target(arrival.arrival_us);
        self.detect_step(u32::from(rel_ms));
    }

    fn target_delay_ms(&self) -> u32 {
        self.target_ms
    }

    fn playout_adjust(&self, depth_ms: u32) -> PlayoutAdjust {
        if depth_ms > self.target_ms.saturating_add(self.cfg.max_excess_ms) {
            PlayoutAdjust::Accelerate
        } else if depth_ms.saturating_add(ADAPTIVE_DECELERATE_MARGIN_MS) < self.target_ms {
            PlayoutAdjust::Decelerate
        } else {
            PlayoutAdjust::Normal
        }
    }

    fn reset(&mut self) {
        // Hedef korunur (yeniden bağlanmada ağ büyük olasılıkla aynı); ölçüm penceresi sıfırlanır.
        self.clear_window();
        self.last_ts = None;
        self.ext_ts = 0;
        self.last_transit_us = 0;
        self.below_since_us = None;
    }
}

/// `Decelerate` payı (ms): derinlik + bu pay < hedef iken tampon genişletebilir.
pub const ADAPTIVE_DECELERATE_MARGIN_MS: u32 = 20;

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

    fn feed(p: &mut AdaptivePolicy, from: u32, n: u32, jitter_us: impl Fn(u32) -> u64) {
        for k in from..from + n {
            p.on_arrival(&ArrivalSample {
                seq: k as u16,
                timestamp: k.wrapping_mul(960),
                arrival_us: u64::from(k) * 20_000 + jitter_us(k),
                silence: false,
            });
        }
    }

    /// LCG: deterministik, 0..m.
    fn lcg(k: u32, m: u64) -> u64 {
        let x = u64::from(k)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (x >> 33) % m
    }

    #[test]
    fn adaptive_starts_at_min_and_stays_there_without_jitter() {
        let mut p = AdaptivePolicy::default();
        assert_eq!(p.target_delay_ms(), 40);
        assert_eq!(p.quantile_ms(), None);
        feed(&mut p, 0, 2_000, |_| 0);
        assert_eq!(p.quantile_ms(), Some(0));
        assert_eq!(p.target_delay_ms(), 40);
        assert_eq!(p.samples(), ADAPTIVE_WINDOW_PACKETS);
        assert_eq!(p.playout_adjust(40), PlayoutAdjust::Normal);
        assert_eq!(p.playout_adjust(19), PlayoutAdjust::Decelerate);
        assert_eq!(p.playout_adjust(101), PlayoutAdjust::Accelerate);
    }

    #[test]
    fn adaptive_grows_fast_and_shrinks_slowly_with_hysteresis() {
        let mut p = AdaptivePolicy::default();
        feed(&mut p, 0, 200, |_| 0);
        // 0–80 ms düzgün jitter: p95 ≈ 76 ms → hedef ≈ 100 ms; büyüme 1 s içinde başlar.
        feed(&mut p, 200, 50, |k| lcg(k, 80_000));
        let grown = p.target_delay_ms();
        // 50 jitterli paket (250 içinde, ≈ 1 s): p95 jitterli kuyruktadır.
        assert!((80..=100).contains(&grown), "{grown}");
        feed(&mut p, 250, 600, |k| lcg(k, 80_000));
        let peak = p.target_delay_ms();
        assert!((95..=105).contains(&peak), "{peak}");
        // Jitter biter: pencere (512 paket ≈ 10 s) temizlenene kadar hedef korunur, sonra
        // 2 s'de bir 10 ms iner; 1 s içinde hiç inmez.
        feed(&mut p, 850, 50, |_| 0);
        assert_eq!(p.target_delay_ms(), peak);
        let mut seen = vec![peak];
        for chunk in 0..40u32 {
            feed(&mut p, 900 + chunk * 50, 50, |_| 0);
            seen.push(p.target_delay_ms());
        }
        assert_eq!(*seen.last().unwrap(), 40, "{seen:?}");
        // Tekdüze azalış, adım ≤ 10 ms; 1 s'lik dilimde en çok bir adım.
        for w in seen.windows(2) {
            assert!(w[1] <= w[0] && w[0] - w[1] <= 10, "{seen:?}");
        }
        // Histerezis: istenen hedef etkin hedefin 10 ms altına inmiyorsa küçültme yok.
        let mut q = AdaptivePolicy::default();
        feed(&mut q, 0, 600, |k| lcg(k, 30_000)); // p95 ≈ 28 → 50 ms
        let t = q.target_delay_ms();
        feed(&mut q, 600, 3_000, |k| lcg(k, 25_000)); // p95 ≈ 24 → 45 ms (bant içinde)
        assert_eq!(q.target_delay_ms(), t);
    }

    #[test]
    fn adaptive_target_is_bounded_against_hostile_timestamps() {
        // Karşıdan gelen zaman damgaları tamamen rastgele: hedef her an sözleşme içinde.
        let mut p = AdaptivePolicy::default();
        let mut max_seen = 0;
        for k in 0..20_000u32 {
            p.on_arrival(&ArrivalSample {
                seq: k as u16,
                timestamp: lcg(k, u64::from(u32::MAX)) as u32,
                arrival_us: u64::from(k) * 20_000,
                silence: k % 7 == 0,
            });
            let t = p.target_delay_ms();
            assert!((MIN_JITTER_TARGET_MS..=MAX_JITTER_TARGET_MS).contains(&t));
            max_seen = max_seen.max(t);
        }
        assert!(max_seen <= 200);
        // Uç zaman damgası sıçramaları pencereyi yeniden kurar (sonsuz büyüme yok).
        assert!(p.rebases() > 0);
        assert!(p.samples() <= ADAPTIVE_WINDOW_PACKETS);
        // Uç yapılandırma kırpılır.
        let c = AdaptiveConfig {
            min_target_ms: 0,
            max_target_ms: u32::MAX,
            quantile_permille: 0,
            headroom_ms: u32::MAX,
            shrink_hold_ms: 0,
            shrink_step_ms: 0,
            hysteresis_ms: u32::MAX,
            max_excess_ms: u32::MAX,
        }
        .clamped();
        assert_eq!(c.min_target_ms, MIN_JITTER_TARGET_MS);
        assert_eq!(c.max_target_ms, MAX_JITTER_TARGET_MS);
        assert_eq!(c.quantile_permille, 500);
        assert!(c.shrink_step_ms >= 1 && c.shrink_hold_ms >= 100);
        let mut huge = AdaptivePolicy::new(AdaptiveConfig {
            headroom_ms: u32::MAX,
            ..AdaptiveConfig::default()
        });
        feed(&mut huge, 0, 100, |_| 0);
        assert_eq!(huge.target_delay_ms(), MAX_JITTER_TARGET_MS);
    }

    #[test]
    fn adaptive_window_minimum_follows_delay_steps() {
        let mut p = AdaptivePolicy::default();
        feed(&mut p, 0, 600, |_| 30_000);
        assert_eq!(p.quantile_ms(), Some(0));
        // +50 ms kalıcı gecikme sıçraması: pencere içinde jitter gibi görünür (hedef büyür)…
        feed(&mut p, 600, 100, |_| 80_000);
        assert!(p.target_delay_ms() >= 70, "{}", p.target_delay_ms());
        // …pencere dolunca yeni taban öğrenilir ve yüzdelik 0'a döner.
        feed(&mut p, 700, 600, |_| 80_000);
        assert_eq!(p.quantile_ms(), Some(0));
        // Gecikme düşüşü: yeni en küçük hemen taban olur.
        feed(&mut p, 1_300, 30, |_| 10_000);
        assert_eq!(p.quantile_ms(), Some(0));
        // reset: pencere boşalır, hedef korunur.
        let t = p.target_delay_ms();
        p.reset();
        assert_eq!(p.samples(), 0);
        assert_eq!(p.target_delay_ms(), t);
        assert!(format!("{p:?}").contains("AdaptivePolicy"));
    }

    #[test]
    fn adaptive_delay_step_grows_target_within_three_packets() {
        let mut p = AdaptivePolicy::default();
        feed(&mut p, 0, 200, |_| 20_000);
        assert_eq!(p.target_delay_ms(), 40);
        // Tek gecikmiş paket adım değildir.
        feed(&mut p, 200, 1, |_| 120_000);
        feed(&mut p, 201, 50, |_| 20_000);
        assert_eq!(p.target_delay_ms(), 40);
        assert_eq!(p.step_grows(), 0);
        // +80 ms kalıcı adım: üçüncü pakette hedef 80 + 20 = 100 ms.
        feed(&mut p, 251, 2, |_| 100_000);
        assert_eq!(p.target_delay_ms(), 40);
        feed(&mut p, 253, 1, |_| 100_000);
        assert_eq!(p.target_delay_ms(), 100);
        assert_eq!(p.step_grows(), 1);
        // Düşman zaman damgası adımı bile tavanı aşamaz.
        feed(&mut p, 254, 10, |_| 10_000_000);
        assert!(p.target_delay_ms() <= MAX_JITTER_TARGET_MS);
    }
}
