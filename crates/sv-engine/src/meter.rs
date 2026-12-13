//! Seviye ölçümü, konuşma göstergesi ve gürültü azaltma düşüş gözlemi (T012-E).
//!
//! Hepsi **mevcut genişleme noktalarıyla** bağlanır; `pipeline.rs`'e ve `sv-core`'a dokunmaz:
//! - [`TxLevelStage`] giden zincirin sonuna ([`TxChain::post_ns`]) eklenen bir
//!   [`TxStage`]'dir: karşıya giden (işlenmiş) sesin seviyesini ölçer.
//! - [`RxLevelStage`] gelen zincire eklenen bir [`RxStage`]'dir: karşı tarafın çözülmüş
//!   sesini ölçer. Sağırlaştırma sırasında pipeline gelen zinciri çalıştırmaz: ölçüm durur
//!   ve arayüz göstergeyi gizler (ölçüm yoksa gösterge yok).
//! - [`WatchedNs`] zincirdeki tek NS motorunu sarar ve motorun
//!   [`StageStatus::DeadlineFallback`] bildirimini ([`NoiseSuppressor`] sözleşmesi: süre
//!   koruması daha hafif kipe düştü) sayar ([`NsWatch`]).
//!
//! ## Gerçek zamanlı sözleşme
//! Ölçüm `process`/`suppress` içinde yapılır: 480 örnek üzerinde döngü (toplam, en büyük),
//! ardından **blok başına iki atomik işlem** ([`LevelMeter`]: tepe için `fetch_max`, geri kalan
//! her şey tek bir 64 bitlik `store`). NS gözlemi yalnız kip değiştiğinde (kenarda) en çok iki
//! atomik işlem yapar. Allocation, kilit, log, sistem çağrısı yok. `log10` kullanılmaz
//! (eşikler doğrusal genlikte karşılaştırılır); `sqrt` blok başına **bir kez** yumuşatılmış
//! ortalama kareden RMS için çağrılır (tek bir kayan nokta komutu; sistem çağrısı değil).
//!
//! ## Okuma
//! Tek okuyucu (arayüz thread'i) [`LevelMeter::read`] çağırır: tepe değeri son okumadan beri
//! görülen en büyük örnektir (okuma onu sıfırlar), RMS yumuşatılmış değerdir. `seq` her
//! ölçülen blokta artar (30 bit, sarar; 0 hiç ölçülmedi demektir): okuyucu `seq`
//! değişmiyorsa ölçümün durduğunu anlar ve göstergeyi gizler (sahte/sabit değer yok).
//!
//! Hiçbir değer loglanmaz; ses örneği saklanmaz (yalnız iki sayı).

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use sv_core::audio::AudioFrame;
use sv_core::pipeline::{
    NoiseSuppressor, NsMode, RxChain, RxContext, RxStage, StageStatus, TxChain, TxContext, TxStage,
};

/// "Konuşuyor" açılma eşiği (yumuşatılmış RMS, doğrusal): −40 dBFS.
pub const SPEAKING_ON_RMS: f32 = 0.01;
/// "Konuşuyor" kapanma eşiği (histerezis): −46 dBFS.
pub const SPEAKING_OFF_RMS: f32 = 0.005;
/// Kapanma eşiğinin altına indikten sonra göstergenin açık kaldığı blok sayısı (10 ms'lik):
/// 300 ms (hece aralarında gösterge titremesin).
pub const SPEAKING_HANG_BLOCKS: u16 = 30;
/// Yumuşatma katsayısı, seviye yükselirken (hızlı: ≈ 20 ms).
const ATTACK: f32 = 0.5;
/// Yumuşatma katsayısı, seviye düşerken (yavaş: ≈ 100 ms zaman sabiti, 10 ms bloklarla).
const RELEASE: f32 = 0.1;

const RMS_MASK: u64 = 0xFFFF_FFFF;
const SPEAKING_BIT: u64 = 1 << 32;
const MUTED_BIT: u64 = 1 << 33;
const SEQ_SHIFT: u32 = 34;
const SEQ_MASK: u32 = (1 << 30) - 1;

/// Ölçümün paylaşılan (kilitsiz) yayın noktası. Üretici bir [`LevelProbe`], okuyucu arayüz.
#[derive(Debug, Default)]
pub struct LevelMeter {
    /// Son okumadan beri görülen en büyük mutlak örnek (`f32` bitleri; negatif olmayan
    /// `f32`'lerde bit sırası sayı sırasıyla aynıdır, bu yüzden `fetch_max` doğrudur).
    peak: AtomicU32,
    /// `[seq:30][muted:1][speaking:1][rms f32:32]`.
    state: AtomicU64,
}

/// [`LevelMeter::read`] sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LevelReading {
    /// Son okumadan beri en büyük mutlak örnek (0..; 1,0 = tam ölçek).
    pub peak: f32,
    /// Yumuşatılmış RMS (doğrusal).
    pub rms: f32,
    /// Konuşma algılandı (eşik + histerezis + bekleme).
    pub speaking: bool,
    /// Blok susturulmuştu (pipeline zincire sıfır verdi; ses gönderilmiyor).
    pub muted: bool,
    /// Ölçülen blok sayacı (30 bit, sarar, 0'ı atlar). Değişmiyorsa ölçüm durmuştur.
    pub seq: u32,
}

impl LevelMeter {
    /// Boş ölçer (hiç ölçülmedi).
    pub fn new() -> Self {
        Self::default()
    }

    /// Okur. `None`: hiç ölçülmedi. Tepe değeri sıfırlanır (tek okuyucu).
    pub fn read(&self) -> Option<LevelReading> {
        let s = self.state.load(Ordering::Acquire);
        let seq = u32::try_from(s >> SEQ_SHIFT).unwrap_or(0) & SEQ_MASK;
        if seq == 0 {
            return None;
        }
        let peak = f32::from_bits(self.peak.swap(0, Ordering::Relaxed));
        let rms = f32::from_bits(u32::try_from(s & RMS_MASK).unwrap_or(0));
        Some(LevelReading {
            peak: if peak.is_finite() { peak } else { 0.0 },
            rms: if rms.is_finite() { rms } else { 0.0 },
            speaking: s & SPEAKING_BIT != 0,
            muted: s & MUTED_BIT != 0,
            seq,
        })
    }

    /// RT güvenli: iki atomik işlem.
    #[inline]
    fn publish(&self, peak: f32, rms: f32, speaking: bool, muted: bool, seq: u32) {
        self.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
        let mut s = u64::from(rms.to_bits()) | (u64::from(seq & SEQ_MASK) << SEQ_SHIFT);
        if speaking {
            s |= SPEAKING_BIT;
        }
        if muted {
            s |= MUTED_BIT;
        }
        self.state.store(s, Ordering::Release);
    }
}

/// Ölçümün üretici tarafı (ses/pipeline thread'inde, sahibi tek). Allocation yapmaz.
#[derive(Debug)]
pub struct LevelProbe {
    shared: Arc<LevelMeter>,
    /// Yumuşatılmış ortalama kare.
    mean_square: f32,
    speaking: bool,
    hang: u16,
    seq: u32,
}

impl LevelProbe {
    /// Paylaşılan ölçere bağlı yeni üretici. Sayaç ölçerin son değerinden sürer (zincir
    /// yeniden kurulsa da okuyucu "durdu" sanmaz).
    pub fn new(shared: Arc<LevelMeter>) -> Self {
        let seq = shared.read_seq().unwrap_or(0);
        Self {
            shared,
            mean_square: 0.0,
            speaking: false,
            hang: 0,
            seq,
        }
    }

    /// Bir bloğu ölçer ve yayımlar. `muted`: blok susturulmuş (değerleri sıfır yayımlanır).
    /// RT güvenli: döngü + iki atomik işlem. Sonlu olmayan örnekler yok sayılır.
    #[inline]
    pub fn measure(&mut self, block: &[f32], muted: bool) {
        self.seq = self.seq.wrapping_add(1) & SEQ_MASK;
        if self.seq == 0 {
            self.seq = 1;
        }
        if muted {
            self.mean_square = 0.0;
            self.speaking = false;
            self.hang = 0;
            self.shared.publish(0.0, 0.0, false, true, self.seq);
            return;
        }
        let mut peak = 0.0f32;
        let mut sum = 0.0f32;
        let mut n = 0u32;
        for s in block {
            if s.is_finite() {
                let a = s.abs();
                peak = peak.max(a);
                sum += a * a;
                n += 1;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let ms = if n == 0 { 0.0 } else { sum / n as f32 };
        let k = if ms > self.mean_square {
            ATTACK
        } else {
            RELEASE
        };
        self.mean_square += k * (ms - self.mean_square);
        if !self.mean_square.is_finite() || self.mean_square < 0.0 {
            self.mean_square = 0.0;
        }
        let rms = self.mean_square.sqrt();
        if rms >= SPEAKING_ON_RMS {
            self.speaking = true;
            self.hang = SPEAKING_HANG_BLOCKS;
        } else if rms < SPEAKING_OFF_RMS {
            if self.hang > 0 {
                self.hang -= 1;
            } else {
                self.speaking = false;
            }
        } else if self.speaking {
            // Histerezis bandında: açıksa açık kalır, bekleme yenilenir.
            self.hang = SPEAKING_HANG_BLOCKS;
        }
        self.shared
            .publish(peak, rms, self.speaking, false, self.seq);
    }
}

impl LevelMeter {
    fn read_seq(&self) -> Option<u32> {
        let s = self.state.load(Ordering::Acquire);
        let seq = u32::try_from(s >> SEQ_SHIFT).unwrap_or(0) & SEQ_MASK;
        (seq != 0).then_some(seq)
    }
}

/// Giden zincirin sonuna eklenen ölçüm aşaması (sesi değiştirmez, gecikme 0).
#[derive(Debug)]
pub struct TxLevelStage {
    probe: LevelProbe,
}

impl TxLevelStage {
    /// Yeni aşama.
    pub fn new(meter: Arc<LevelMeter>) -> Self {
        Self {
            probe: LevelProbe::new(meter),
        }
    }
}

impl TxStage for TxLevelStage {
    fn name(&self) -> &'static str {
        "level-meter"
    }

    fn process(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> StageStatus {
        self.probe.measure(block.as_slice(), ctx.muted);
        StageStatus::Processed
    }
}

/// Gelen zincire eklenen ölçüm aşaması (sesi değiştirmez, gecikme 0).
#[derive(Debug)]
pub struct RxLevelStage {
    probe: LevelProbe,
}

impl RxLevelStage {
    /// Yeni aşama.
    pub fn new(meter: Arc<LevelMeter>) -> Self {
        Self {
            probe: LevelProbe::new(meter),
        }
    }
}

impl RxStage for RxLevelStage {
    fn name(&self) -> &'static str {
        "level-meter"
    }

    fn process(&mut self, block: &mut AudioFrame, _ctx: &RxContext) -> StageStatus {
        self.probe.measure(block.as_slice(), false);
        StageStatus::Processed
    }
}

/// Ölçüm aşamasını giden zincirin **sonuna** ekler (karşıya gidenin seviyesi). RT dışında
/// (zincir kurucusunda) çağrılır. Zincir doluysa `false` (zincir değişmez).
pub fn attach_tx_meter(chain: &mut TxChain, meter: &Arc<LevelMeter>) -> bool {
    chain
        .post_ns
        .push(Box::new(TxLevelStage::new(Arc::clone(meter))))
        .is_ok()
}

/// Ölçüm aşamasını gelen zincirin sonuna ekler. RT dışında çağrılır. Doluysa `false`.
pub fn attach_rx_meter(chain: &mut RxChain, meter: &Arc<LevelMeter>) -> bool {
    chain
        .stages
        .push(Box::new(RxLevelStage::new(Arc::clone(meter))))
        .is_ok()
}

/// NS süre koruması gözlemi (paylaşılan, kilitsiz).
#[derive(Debug, Default)]
pub struct NsWatch {
    /// Düşüş bölümü sayısı (hafif kipe her geçişte bir).
    fallbacks: AtomicU64,
    /// Son blokta düşmüş durumda mı.
    active: AtomicBool,
}

impl NsWatch {
    /// Yeni gözlem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Şimdiye dek kaç kez hafif kipe düşüldü.
    pub fn fallbacks(&self) -> u64 {
        self.fallbacks.load(Ordering::Acquire)
    }

    /// Şu an düşmüş durumda mı.
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

/// NS motorunu saran gözlemci: davranışı değiştirmez, yalnız
/// [`StageStatus::DeadlineFallback`] kenarlarını [`NsWatch`]'a yazar.
pub struct WatchedNs {
    inner: Box<dyn NoiseSuppressor>,
    watch: Arc<NsWatch>,
    in_fallback: bool,
}

impl core::fmt::Debug for WatchedNs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WatchedNs")
            .field("mode", &self.inner.mode())
            .field("in_fallback", &self.in_fallback)
            .finish_non_exhaustive()
    }
}

impl WatchedNs {
    /// Sarar.
    pub fn new(inner: Box<dyn NoiseSuppressor>, watch: Arc<NsWatch>) -> Self {
        Self {
            inner,
            watch,
            in_fallback: false,
        }
    }
}

impl NoiseSuppressor for WatchedNs {
    fn mode(&self) -> NsMode {
        self.inner.mode()
    }

    fn latency_samples(&self) -> u32 {
        self.inner.latency_samples()
    }

    fn suppress(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> StageStatus {
        let status = self.inner.suppress(block, ctx);
        let fell = status == StageStatus::DeadlineFallback;
        if fell != self.in_fallback {
            self.in_fallback = fell;
            if fell {
                self.watch.fallbacks.fetch_add(1, Ordering::Release);
            }
            self.watch.active.store(fell, Ordering::Release);
        }
        status
    }

    fn reset(&mut self) {
        self.inner.reset();
    }
}

/// Zincirdeki NS motorunu (varsa) [`WatchedNs`] ile sarar. RT dışında çağrılır.
pub fn watch_ns(chain: &mut TxChain, watch: &Arc<NsWatch>) {
    if let Some(inner) = chain.noise_suppressor.take() {
        chain.noise_suppressor = Some(Box::new(WatchedNs::new(inner, Arc::clone(watch))));
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    clippy::cast_precision_loss
)]
mod tests {
    use super::*;
    use sv_core::audio::BLOCK_10MS;

    fn tone(amp: f32) -> Vec<f32> {
        (0..BLOCK_10MS)
            .map(|i| amp * (core::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn nothing_measured_reads_none() {
        let m = LevelMeter::new();
        assert_eq!(m.read(), None);
    }

    #[test]
    fn tone_is_measured_and_peak_resets_on_read() {
        let m = Arc::new(LevelMeter::new());
        let mut p = LevelProbe::new(Arc::clone(&m));
        let x = tone(0.5);
        for _ in 0..50 {
            p.measure(&x, false);
        }
        let r = m.read().unwrap();
        assert!((r.peak - 0.5).abs() < 0.01, "{r:?}");
        // Sinüs RMS = A/√2.
        assert!((r.rms - 0.5 / 2f32.sqrt()).abs() < 0.01, "{r:?}");
        assert!(r.speaking);
        assert!(!r.muted);
        assert_eq!(r.seq, 50);
        // Tepe okumayla sıfırlanır; yeni blok gelmeden 0.
        let r2 = m.read().unwrap();
        assert_eq!(r2.peak, 0.0);
        assert_eq!(r2.seq, 50, "yeni blok yok: sayaç değişmez");
    }

    #[test]
    fn peak_is_max_since_last_read() {
        let m = Arc::new(LevelMeter::new());
        let mut p = LevelProbe::new(Arc::clone(&m));
        p.measure(&tone(0.8), false);
        p.measure(&tone(0.1), false);
        assert!((m.read().unwrap().peak - 0.8).abs() < 0.01);
    }

    #[test]
    fn speaking_has_hysteresis_and_hangover() {
        let m = Arc::new(LevelMeter::new());
        let mut p = LevelProbe::new(Arc::clone(&m));
        // Sessizlikte konuşma yok.
        let silence = vec![0.0f32; BLOCK_10MS];
        p.measure(&silence, false);
        assert!(!m.read().unwrap().speaking);
        // Ses: açılır.
        for _ in 0..5 {
            p.measure(&tone(0.1), false);
        }
        assert!(m.read().unwrap().speaking);
        // Sessizlik: yumuşatılmış RMS kapanma eşiğinin altına indikten sonra gösterge tam
        // bekleme süresi kadar açık kalır, sonra kapanır.
        let mut below_at = None;
        let mut off_at = None;
        for k in 1..=200usize {
            p.measure(&silence, false);
            let r = m.read().unwrap();
            if below_at.is_none() && r.rms < SPEAKING_OFF_RMS {
                below_at = Some(k);
            }
            if !r.speaking {
                off_at = Some(k);
                break;
            }
        }
        let (below, off) = (below_at.unwrap(), off_at.unwrap());
        assert_eq!(
            off - below,
            usize::from(SPEAKING_HANG_BLOCKS),
            "bekleme süresi uygulanmadı: eşik altı {below}. blok, kapanış {off}. blok"
        );
        assert!(off < 100, "kapanmadı: {off}");
        // Eşik altı sürekli gürültü (−52 dBFS) konuşma sayılmaz.
        for _ in 0..100 {
            p.measure(&tone(0.0035), false);
        }
        assert!(!m.read().unwrap().speaking);
    }

    #[test]
    fn muted_publishes_zero_and_flag() {
        let m = Arc::new(LevelMeter::new());
        let mut p = LevelProbe::new(Arc::clone(&m));
        p.measure(&tone(0.5), false);
        let _ = m.read();
        p.measure(&tone(0.5), true);
        let r = m.read().unwrap();
        assert!(r.muted);
        assert!(!r.speaking);
        assert_eq!(r.rms, 0.0);
        assert_eq!(r.peak, 0.0);
    }

    #[test]
    fn non_finite_samples_are_ignored() {
        let m = Arc::new(LevelMeter::new());
        let mut p = LevelProbe::new(Arc::clone(&m));
        let mut x = tone(0.2);
        x[3] = f32::NAN;
        x[4] = f32::INFINITY;
        x[5] = f32::NEG_INFINITY;
        p.measure(&x, false);
        let r = m.read().unwrap();
        // Sonlu örnekler yine ölçülür: tepe ≈ 0,2, RMS sıfır değil (bozuk örnek ölçümü silmez).
        assert!(r.peak > 0.19 && r.peak <= 0.21, "{r:?}");
        assert!(r.rms.is_finite() && r.rms > 0.05, "{r:?}");
    }

    #[test]
    fn seq_continues_across_probes_and_skips_zero() {
        let m = Arc::new(LevelMeter::new());
        let mut p = LevelProbe::new(Arc::clone(&m));
        p.measure(&tone(0.1), false);
        p.measure(&tone(0.1), false);
        // Zincir yeniden kuruldu: yeni üretici sayacı sürdürür.
        let mut q = LevelProbe::new(Arc::clone(&m));
        q.measure(&tone(0.1), false);
        assert_eq!(m.read().unwrap().seq, 3);
        // Sarma: 0 atlanır.
        q.seq = SEQ_MASK;
        q.measure(&tone(0.1), false);
        assert_eq!(m.read().unwrap().seq, 1);
    }

    #[test]
    fn stages_do_not_change_audio_and_attach_to_chains() {
        let tx_meter = Arc::new(LevelMeter::new());
        let rx_meter = Arc::new(LevelMeter::new());
        let mut tx = TxChain::new();
        let mut rx = RxChain::new();
        assert!(attach_tx_meter(&mut tx, &tx_meter));
        assert!(attach_rx_meter(&mut rx, &rx_meter));
        assert_eq!(tx.latency_samples(), 0);
        assert_eq!(rx.latency_samples(), 0);
        let x = tone(0.3);
        let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
        b.copy_from(&x).unwrap();
        let rep = tx.process(&mut b, &TxContext::default());
        assert_eq!(rep.bypassed, 0);
        assert_eq!(b.as_slice(), &x[..]);
        let _ = rx.process(&mut b, &RxContext::default());
        assert_eq!(b.as_slice(), &x[..]);
        assert!(tx_meter.read().unwrap().peak > 0.29);
        assert!(rx_meter.read().unwrap().peak > 0.29);
        // Susturulmuş blok: TX ölçeri susturma bayrağını yayımlar.
        let ctx = TxContext {
            muted: true,
            ..TxContext::default()
        };
        let _ = tx.process(&mut b, &ctx);
        assert!(tx_meter.read().unwrap().muted);
        // Dolu zincir: ekleme reddedilir, zincir bozulmaz.
        let mut full = RxChain::new();
        for _ in 0..sv_core::pipeline::MAX_STAGES {
            assert!(attach_rx_meter(&mut full, &rx_meter));
        }
        assert!(!attach_rx_meter(&mut full, &rx_meter));
    }

    /// Sahte NS: `fall` iken süre koruması bildirir.
    struct FakeNs {
        fall: Arc<AtomicBool>,
        resets: Arc<AtomicU32>,
    }

    impl NoiseSuppressor for FakeNs {
        fn mode(&self) -> NsMode {
            if self.fall.load(Ordering::Relaxed) {
                NsMode::Light
            } else {
                NsMode::High
            }
        }
        fn latency_samples(&self) -> u32 {
            123
        }
        fn suppress(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
            for s in block.as_mut_slice() {
                *s *= 0.5;
            }
            if self.fall.load(Ordering::Relaxed) {
                StageStatus::DeadlineFallback
            } else {
                StageStatus::Processed
            }
        }
        fn reset(&mut self) {
            self.resets.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn watched_ns_counts_fallback_episodes_and_is_transparent() {
        let fall = Arc::new(AtomicBool::new(false));
        let watch = Arc::new(NsWatch::new());
        let mut chain = TxChain::new();
        chain.noise_suppressor = Some(Box::new(FakeNs {
            fall: Arc::clone(&fall),
            resets: Arc::new(AtomicU32::new(0)),
        }));
        watch_ns(&mut chain, &watch);
        assert_eq!(chain.latency_samples(), 123, "gecikme beyanı aynı");
        let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
        b.as_mut_slice().fill(1.0);
        let rep = chain.process(&mut b, &TxContext::default());
        assert_eq!(rep.noise_suppressor, Some(StageStatus::Processed));
        assert!(b.as_slice().iter().all(|s| *s == 0.5), "motor çalıştı");
        assert_eq!(watch.fallbacks(), 0);
        assert!(!watch.active());
        // Düşüş: birçok blok boyunca bildirilse de tek bölüm sayılır.
        fall.store(true, Ordering::Relaxed);
        for _ in 0..10 {
            let rep = chain.process(&mut b, &TxContext::default());
            assert_eq!(rep.noise_suppressor, Some(StageStatus::DeadlineFallback));
            assert_eq!(rep.fallbacks, 1);
        }
        assert_eq!(watch.fallbacks(), 1);
        assert!(watch.active());
        assert_eq!(
            chain.noise_suppressor.as_ref().map(|n| n.mode()),
            Some(NsMode::Light)
        );
        // Toparlandı, sonra yeniden düştü: ikinci bölüm.
        fall.store(false, Ordering::Relaxed);
        let _ = chain.process(&mut b, &TxContext::default());
        assert!(!watch.active());
        fall.store(true, Ordering::Relaxed);
        let _ = chain.process(&mut b, &TxContext::default());
        assert_eq!(watch.fallbacks(), 2);
        chain.reset();
        assert!(format!("{:?}", chain.noise_suppressor).contains("Light"));
    }

    /// T012E-D1: `WatchedNs::reset` motorun kendi `reset`'ine iletilir (zincir üzerinden de);
    /// sarmalayıcı sıfırlamayı yutmaz.
    #[test]
    fn watched_ns_forwards_reset_to_the_engine() {
        let resets = Arc::new(AtomicU32::new(0));
        let watch = Arc::new(NsWatch::new());
        let mut w = WatchedNs::new(
            Box::new(FakeNs {
                fall: Arc::new(AtomicBool::new(false)),
                resets: Arc::clone(&resets),
            }),
            Arc::clone(&watch),
        );
        assert_eq!(resets.load(Ordering::Relaxed), 0);
        w.reset();
        assert_eq!(resets.load(Ordering::Relaxed), 1);
        let mut chain = TxChain::new();
        chain.noise_suppressor = Some(Box::new(w));
        chain.reset();
        assert_eq!(
            resets.load(Ordering::Relaxed),
            2,
            "zincir sıfırlaması da iletilir"
        );
    }

    #[test]
    fn watch_ns_without_engine_is_a_no_op() {
        let watch = Arc::new(NsWatch::new());
        let mut chain = TxChain::new();
        watch_ns(&mut chain, &watch);
        assert!(chain.noise_suppressor.is_none());
    }
}
