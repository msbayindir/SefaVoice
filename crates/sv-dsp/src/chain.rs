//! Giden/gelen zincir kurulumu (`TxChain`/`RxChain`). Sahibi: T008 (kademe A).
//!
//! ## Giden zincir (ADR-005 sıra hipotezi; AEC3 kademe B'de)
//! ```text
//! pre_ns:  [giriş koruması (denormal/sonlu olmayan süpürme)] → [HPF/DC (sonora; yalnız
//!          nnnoiseless ile — sonora NS HPF'yi kendi içinde uygular)]
//! NS:      tek motor (sonora NS [+ iç HPF] | `Güçlü`: sonora NS VeryHigh + VAD güdümlü
//!          aşağı genişletici [`crate::strong`] | nnnoiseless — yalnız `eval-engines`)
//! post_ns: [AGC2 (sonora, adaptif dijital)] → [yumuşak limiter (sv-dsp-core)]
//! ```
//! - **Kipler** ([`DspControl`], atomik): `Ham` = HPF, NS ve AGC2 devre dışı (çıkış, girişin
//!   NS gecikmesi kadar gecikmiş hâli; limiter eşik altında bit düzeyinde geçirgen),
//!   `Hafif` = hepsi açık (sonora NS Moderate), `Güçlü` = hepsi açık, NS yerine
//!   [`crate::strong::StrongNs`] (T008-B1). `Yüksek (yapay zekâ)` yalnız `ai-ns` özelliğiyle
//!   derlenir (T025, `crate::high`: bu aşamayı sarar); yoksa `Hafif` gibi davranır.
//! - **Ürün NS aşaması** ([`SonoraSwitch`], `NsEngineKind::Sonora`): `Hafif` ve `Güçlü`
//!   motorları **ikisi de her blokta çalışır** (durumları sıcak kalır). Gecikme: `Ham` ve
//!   `Hafif` 334 örnek, `Güçlü` 814 örnek (334 + 480 örnek ileri bakış; T008-B1 düzeltme 1,
//!   değişken G). Kip yalnız çıkışta hangi yolun duyulacağını seçer: Ham↔işlenmiş ve
//!   Hafif↔Güçlü geçişleri aynı [`CROSSFADE_SAMPLES`] doğrusal karışımıyla yapılır.
//! - **Kip değişimi** ses yolunda kilit/allocation olmadan: her blok başında atomik okunur;
//!   işlenmiş (ıslak) ve işlenmemiş (kuru) yol [`CROSSFADE_SAMPLES`] boyunca doğrusal olarak
//!   karıştırılır. Motorlar her iki kipte de çalışır (durumları sıcak kalır), kuru yol
//!   motorun gecikmesi kadar geciktirilir. [`Moded`] için zincir gecikmesi kipten
//!   bağımsızdır; [`SonoraSwitch`]'te `Güçlü` kipi 480 örnek daha geç gelir: gecikme
//!   beyanı kipe göredir ve `Güçlü` ile diğerleri arasındaki geçişte 960 örneklik karışım
//!   boyunca tarak süzgeci ve 10 ms'lik tekrar/atlama olur (kullanıcı eylemine bağlı tek
//!   seferlik yapay ses; kabul edildi).
//! - **Susturma:** pipeline susturma sırasında zincire sıfır verir (T005-N3); aşamalar
//!   sıfırla çalışmaya devam eder (iç gecikme hatları sessizlikle dolar). Aşama durumu
//!   `TxContext::muted`'a göre değişmez.
//!
//! ## Gelen zincir
//! Geçirgen: yalnız giriş denormal süpürmesi (T005 devir eki). Gecikme 0.
//!
//! ## Gerçek zamanlı sözleşme
//! `process`/`suppress` allocation, kilit, log, sistem çağrısı yapmaz; tüm tamponlar
//! kurulumda ayrılır. sonora `process` içinde MXCSR FTZ/DAZ bitlerini geçici olarak açar
//! (CPU yönergesi, sistem çağrısı değil). Bu sözleşme ürün motoru (sonora) içindir ve
//! zincir bir thread'de kurulup başka bir thread'de işlendiğinde de geçerlidir
//! (`tests/no_alloc.rs`, çapraz thread).
//!
//! **nnnoiseless RT güvenli DEĞİLDİR** (T008-A F1): FFT planlayıcısı (easyfft) thread-local
//! önbellek kullanır; kurulumdaki ısıtma yalnız kuran thread'i ısıtır, ses thread'indeki ilk
//! `process` allocation yapar. Bu yüzden yalnız `eval-engines` feature'ı ile derlenir
//! (`dsp_eval`, testler); uygulama ve `call` onu hiç içermez.

use core::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{
    NoiseSuppressor, NsMode, RxChain, RxContext, RxStage, StageStatus, TxChain, TxContext, TxStage,
};
use sv_dsp_core::limiter::{LimiterConfig, LimiterError, SoftLimiter};

#[cfg(feature = "eval-engines")]
use crate::nnnoise::NnnoiseNs;
use crate::sonora_stage::{SonoraAgc2, SonoraHpf, SonoraNs, SonoraNsLevel};
use crate::strong::StrongNs;

/// Kip değişiminde ıslak/kuru karışımının süresi (örnek): 20 ms @ 48 kHz.
pub const CROSSFADE_SAMPLES: u32 = 960;

/// Denormal süpürme eşiği. Kaynak: `sv-engine/src/pipeline/front.rs`
/// (`DENORMAL_FLUSH_THRESHOLD`, REVIEW T005-N1); döngü olmasın diye (sv-dsp, sv-engine'e
/// bağlanmaz) burada aynı değerle kopyalanmıştır. Ortak yere taşıma ayrı iştir.
pub const DENORMAL_FLUSH_THRESHOLD: f32 = 1.0e-20;

/// `|x| < 1e-20` olan örnekleri `+0.0` yapar, süpürülen örnek sayısını döndürür; NaN'a
/// dokunmaz. `sv-engine` `pipeline::flush_denormals` ile aynı davranış (kaynak ve gerekçe
/// orada). RT güvenli.
#[inline]
pub fn flush_denormals(x: &mut [f32]) -> usize {
    let mut n = 0usize;
    for s in x {
        let tiny = s.abs() < DENORMAL_FLUSH_THRESHOLD;
        n += usize::from(tiny);
        *s = if tiny { 0.0 } else { *s };
    }
    n
}

/// Zincirin kurulumu sırasında oluşan hata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DspError {
    /// Limiter ayarı geçersiz.
    #[error("dsp: limiter config: {0}")]
    Limiter(#[from] LimiterError),
    /// Zincirde aşama yeri kalmadı (`MAX_STAGES`).
    #[error("dsp: chain is full")]
    ChainFull,
}

/// NS motoru seçimi (`Hafif` kip).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NsEngineKind {
    /// sonora (WebRTC NS portu). Varsayılan, ürün motoru (ADR-005): [`SonoraSwitch`] —
    /// `Hafif` (sonora NS, [`DspConfig::sonora_level`]) ve `Güçlü` ([`crate::strong`]) kipleri
    /// çalışma zamanında [`DspControl`] ile seçilir.
    #[default]
    Sonora,
    /// Yalnız `Güçlü` motor (değerlendirme/testler; ürün [`Self::Sonora`] +
    /// `NsMode::Strong` kullanır): sonora NS `VeryHigh` + RNN-VAD driven downward expander
    /// ([`crate::strong::StrongNs`], ADR-005 appendix D). `Hafif` ve `Güçlü` kiplerinde aynı
    /// motor; [`DspConfig::sonora_level`]'i yok sayar. RT safe across threads.
    SonoraStrong,
    /// nnnoiseless (RNNoise portu). Yalnız karşılaştırma (`eval-engines`): RT güvenli
    /// değildir, ses thread'inde ilk işlemede allocation yapar (modül belgesi).
    #[cfg(feature = "eval-engines")]
    Nnnoiseless,
}

impl NsEngineKind {
    /// Bu derlemede kullanılabilen motorlar (ürün derlemesinde sonora ve sonora `Güçlü`).
    pub const AVAILABLE: &'static [NsEngineKind] = &[
        NsEngineKind::Sonora,
        NsEngineKind::SonoraStrong,
        #[cfg(feature = "eval-engines")]
        NsEngineKind::Nnnoiseless,
    ];

    /// Motor ayrı bir thread'de kurulup ses thread'inde işlendiğinde de sıcak yolda
    /// allocation yapmaz mı (`tests/no_alloc.rs` ile sabitlenir).
    pub const fn rt_safe_across_threads(self) -> bool {
        match self {
            NsEngineKind::Sonora | NsEngineKind::SonoraStrong => true,
            #[cfg(feature = "eval-engines")]
            NsEngineKind::Nnnoiseless => false,
        }
    }

    /// Motor HPF'yi kendi içinde uyguluyor mu (sonora NS: WebRTC'de NS açıkken HPF
    /// zorunlu). Öyleyse zincire ayrı HPF aşaması eklenmez (çift süzme olmasın).
    pub const fn has_internal_hpf(self) -> bool {
        match self {
            NsEngineKind::Sonora | NsEngineKind::SonoraStrong => true,
            #[cfg(feature = "eval-engines")]
            NsEngineKind::Nnnoiseless => false,
        }
    }
}

/// Zincir yapılandırması.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspConfig {
    /// NS motoru.
    pub engine: NsEngineKind,
    /// sonora NS düzeyi (yalnız [`NsEngineKind::Sonora`]).
    pub sonora_level: SonoraNsLevel,
    /// HPF/DC aşaması. sonora NS motoru HPF'yi kendi içinde uygular (WebRTC: NS açıkken
    /// HPF zorunlu); bu durumda ayrı aşama kurulmaz.
    pub hpf: bool,
    /// AGC2 aşaması.
    pub agc: bool,
    /// Son aşama limiter ayarı (her zaman açık).
    pub limiter: LimiterConfig,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            engine: NsEngineKind::Sonora,
            sonora_level: SonoraNsLevel::Moderate,
            hpf: true,
            agc: true,
            limiter: LimiterConfig::default(),
        }
    }
}

const MODE_RAW: u8 = 0;
const MODE_LIGHT: u8 = 1;
const MODE_HIGH: u8 = 2;
const MODE_STRONG: u8 = 3;

fn mode_to_u8(m: NsMode) -> u8 {
    match m {
        NsMode::Raw => MODE_RAW,
        NsMode::Light => MODE_LIGHT,
        NsMode::Strong => MODE_STRONG,
        NsMode::High => MODE_HIGH,
    }
}

fn mode_from_u8(v: u8) -> NsMode {
    match v {
        MODE_RAW => NsMode::Raw,
        MODE_STRONG => NsMode::Strong,
        MODE_HIGH => NsMode::High,
        _ => NsMode::Light,
    }
}

/// Çalışma zamanında kip seçimi (UI ↔ ses thread'i). Klonlar aynı atomiği paylaşır.
///
/// ```
/// use sv_core::pipeline::NsMode;
/// use sv_dsp::chain::DspControl;
///
/// let c = DspControl::new(NsMode::Light);
/// let ui = c.clone();
/// ui.set_mode(NsMode::Raw);
/// assert_eq!(c.mode(), NsMode::Raw);
/// ```
#[derive(Debug, Clone)]
pub struct DspControl {
    mode: Arc<AtomicU8>,
    /// `Yüksek` işçileri (bu denetimle kurulan zincirler). Ses thread'i dokunmaz.
    #[cfg(feature = "ai-ns")]
    high: Arc<crate::high::Workers>,
}

/// `Yüksek (yapay zekâ)` bu derlemede var mı (`ai-ns` özelliği).
pub const HIGH_AVAILABLE: bool = cfg!(feature = "ai-ns");

impl DspControl {
    /// Yeni denetim.
    pub fn new(mode: NsMode) -> Self {
        Self {
            mode: Arc::new(AtomicU8::new(mode_to_u8(mode))),
            #[cfg(feature = "ai-ns")]
            high: Arc::default(),
        }
    }

    /// İstenen kip. RT güvenli (tek atomik yazma); **`High` hariç** (`ai-ns`): işçiyi uyandırır,
    /// ilk seferde başlatır (kilit + thread kurma) → yalnız arayüz/denetim thread'inden.
    pub fn set_mode(&self, mode: NsMode) {
        self.mode.store(mode_to_u8(mode), Ordering::Relaxed);
        #[cfg(feature = "ai-ns")]
        if mode == NsMode::High {
            self.high.request();
        }
    }

    /// `Yüksek` seçili ama motoru yüklenemedi ya da bozuldu (yeniden seçilince denenir).
    /// Arayüz thread'i içindir (kilit); `ai-ns` kapalıyken hep `false`.
    pub fn high_failed(&self) -> bool {
        #[cfg(feature = "ai-ns")]
        {
            self.mode() == NsMode::High && self.high.failed()
        }
        #[cfg(not(feature = "ai-ns"))]
        {
            false
        }
    }

    /// `Yüksek` işçileri (yalnız zincir kurulumu ve testler).
    #[cfg(feature = "ai-ns")]
    pub(crate) fn high_workers(&self) -> &crate::high::Workers {
        &self.high
    }

    /// İstenen kip.
    pub fn mode(&self) -> NsMode {
        mode_from_u8(self.mode.load(Ordering::Relaxed))
    }

    /// Zincirin uyguladığı kip: `High`, `ai-ns` yoksa `Light`; diğerleri aynen.
    pub fn effective_mode(&self) -> NsMode {
        match self.mode() {
            NsMode::Raw => NsMode::Raw,
            NsMode::Strong => NsMode::Strong,
            NsMode::High if HIGH_AVAILABLE => NsMode::High,
            NsMode::Light | NsMode::High => NsMode::Light,
        }
    }
}

impl Default for DspControl {
    fn default() -> Self {
        Self::new(NsMode::Light)
    }
}

/// 10 ms blok işleyici (zincirdeki motorların ortak iç arayüzü).
pub trait BlockProcessor: Send {
    /// Teşhis adı.
    fn name(&self) -> &'static str;
    /// Algoritmik gecikme (48 kHz örnek), sabit.
    fn latency_samples(&self) -> u32;
    /// `input` (480 örnek) → `output` (480 örnek). `false`: blok işlenemedi (çıktı
    /// tanımsız; sarmalayıcı kuru yolu kullanır). RT güvenli olmalı.
    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool;
    /// Allocation'sız sıfırlanabilen iç durumu sıfırlar (varsayılan: hiçbir şey). RT güvenli
    /// olmalı. `Güçlü` motor kapıyı kapatır; sonora/nnnoiseless durumu korunur
    /// ([`Moded`] `reset` belgesi).
    fn reset(&mut self) {}
}

/// Sabit gecikme hattı (önceden ayrılmış halka).
#[derive(Debug)]
pub(crate) struct DelayLine {
    buf: Vec<f32>,
    pos: usize,
}

impl DelayLine {
    pub(crate) fn new(delay: usize) -> Self {
        Self {
            buf: vec![0.0; delay],
            pos: 0,
        }
    }

    /// `x`'i gecikmeli değeriyle değiştirir.
    #[inline]
    pub(crate) fn tick(&mut self, x: f32) -> f32 {
        match self.buf.get_mut(self.pos) {
            Some(slot) => {
                let y = *slot;
                *slot = x;
                self.pos += 1;
                if self.pos >= self.buf.len() {
                    self.pos = 0;
                }
                y
            }
            None => x,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }
}

/// Bir motoru kipe bağlı ıslak/kuru karışımla saran aşama. `TxStage` ve
/// `NoiseSuppressor` olarak kullanılabilir.
pub struct Moded<P: BlockProcessor> {
    proc: P,
    control: DspControl,
    dry: DelayLine,
    wet: Box<[f32; BLOCK_10MS]>,
    input: Box<[f32; BLOCK_10MS]>,
    /// Islak yol ağırlığı (0 = kuru, 1 = ıslak).
    mix: f32,
    step: f32,
}

impl<P: BlockProcessor> core::fmt::Debug for Moded<P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Moded")
            .field("proc", &self.proc.name())
            .field("mix", &self.mix)
            .finish_non_exhaustive()
    }
}

impl<P: BlockProcessor> Moded<P> {
    /// Sarar; başlangıç karışımı denetimdeki kipe göre (geçiş olmadan).
    pub fn new(proc: P, control: DspControl) -> Self {
        let delay = proc.latency_samples() as usize;
        let mix = Self::target_for(&control);
        Self {
            proc,
            control,
            dry: DelayLine::new(delay),
            wet: Box::new([0.0; BLOCK_10MS]),
            input: Box::new([0.0; BLOCK_10MS]),
            mix,
            step: 1.0 / CROSSFADE_SAMPLES as f32,
        }
    }

    fn target_for(control: &DspControl) -> f32 {
        if control.effective_mode() == NsMode::Raw {
            0.0
        } else {
            1.0
        }
    }

    /// İçteki motor.
    pub fn inner(&self) -> &P {
        &self.proc
    }

    /// Islak yol ağırlığı (test/teşhis).
    pub fn mix(&self) -> f32 {
        self.mix
    }

    fn run(&mut self, block: &mut AudioFrame) -> StageStatus {
        let x = block.as_mut_slice();
        if x.len() != BLOCK_10MS {
            // Sözleşme dışı blok boyu: dokunma (pipeline hep 480 verir).
            return StageStatus::Bypassed;
        }
        self.input.copy_from_slice(x);
        let ok = self.proc.process(&self.input[..], &mut self.wet[..]);
        // Motor çıkışı subnormal taşıyabilir (nnnoiseless sessizlikte; ölçüm
        // `tests/behavior.rs`): sonraki aşamaya temiz girsin.
        let _ = flush_denormals(&mut self.wet[..]);
        let target = Self::target_for(&self.control);
        let mut mix = self.mix;
        for ((y, w), xin) in x.iter_mut().zip(self.wet.iter()).zip(self.input.iter()) {
            let d = self.dry.tick(*xin);
            if mix < target {
                mix = (mix + self.step).min(target);
            } else if mix > target {
                mix = (mix - self.step).max(target);
            }
            let wv = if ok && w.is_finite() { *w } else { d };
            *y = if mix >= 1.0 {
                wv
            } else if mix <= 0.0 {
                d
            } else {
                wv * mix + d * (1.0 - mix)
            };
        }
        self.mix = mix;
        if ok {
            StageStatus::Processed
        } else {
            StageStatus::Bypassed
        }
    }

    /// `TxStage::reset`/`NoiseSuppressor::reset`. **Motor durumunu temizlemez**: motorların
    /// allocation'sız sıfırlaması yok (sonora `initialize` ayırır), bu yüzden motorun iç
    /// tamponları ve uyarlanmış durumu (gürültü kestirimi, örtüşme penceresi, AGC kazancı)
    /// korunur ve sonraki bloklarla uyarlanarak toparlanır. Yalnız kuru gecikme hattı ve
    /// karışım sıfırlanır; motorun [`BlockProcessor::reset`]'i çağrılır (allocation'sız
    /// sıfırlanabilen kısmı için; `Güçlü` motorda kapı kapanır).
    ///
    /// **Reset bir gizlilik mekanizması değildir** (T008-A F11): reset sonrası ilk bloklarda
    /// motorun önceki sesten kalan iç durumu çıkışa sızabilir. Susturulmuş sesin
    /// gönderilmemesi pipeline'ın susturmada zincire sıfır vermesine dayanır (T005-N3;
    /// `sv-engine/tests/dsp_chain.rs`), reset'e değil.
    fn clear(&mut self) {
        self.proc.reset();
        self.dry.clear();
        self.mix = Self::target_for(&self.control);
    }
}

impl<P: BlockProcessor> TxStage for Moded<P> {
    fn name(&self) -> &'static str {
        self.proc.name()
    }

    fn latency_samples(&self) -> u32 {
        self.proc.latency_samples()
    }

    fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        self.run(block)
    }

    fn reset(&mut self) {
        self.clear();
    }
}

impl<P: BlockProcessor> NoiseSuppressor for Moded<P> {
    fn mode(&self) -> NsMode {
        self.control.effective_mode()
    }

    fn latency_samples(&self) -> u32 {
        self.proc.latency_samples()
    }

    fn suppress(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        self.run(block)
    }

    fn reset(&mut self) {
        self.clear();
    }
}

// Ürün `Güçlü` motoru 480 örnek ileri bakışlıdır (T008-B1 düzeltme 1 ve 2; Fable
// kararı). Kip başına gecikme beyanı ve `Güçlü` kuru yedek hattı buna dayanır.
const _: () = assert!(crate::strong::StrongParams::SHIPPED.extra_delay == 480);
const _: () =
    assert!(crate::strong::STRONG_NS_LATENCY == crate::sonora_stage::SONORA_NS_LATENCY + 480);

/// Ürün NS aşaması (`NsEngineKind::Sonora`): `Hafif` (sonora NS, `DspConfig::sonora_level`)
/// ve `Güçlü` ([`StrongNs`]) motorlarını birlikte taşır ve kipe göre karıştırır (T008-B1b).
///
/// - İki motor da **her blokta** aynı girdiyi işler (Ham kipte de): kip değişince geçilen
///   motor zaten uyarlanmıştır (gürültü kestirimi, VAD durumu). Bedel: CPU iki motor kadar.
/// - Çıkış = `d·(1−mix) + mix·(h·(1−sel) + g·sel)`; `d` kuru (334 örnek gecikmeli) giriş,
///   `g` Güçlü çıkışı (814 örnek gecikmeli),
///   `h`/`g` Hafif/Güçlü çıkışı. Hedefler: Ham → `mix 0` (`sel` korunur), Hafif → `mix 1,
///   sel 0`, Güçlü → `mix 1, sel 1`. İkisi de örnek başına `1/CROSSFADE_SAMPLES` adımla
///   ilerler ([`Moded`] ile aynı geçiş; tıkırtı yok). Uçlarda (0/1) karışım yapılmaz, seçilen
///   yol bit düzeyinde aynen çıkar.
/// - Gecikme kipe göre: `Ham`/`Hafif` [`crate::sonora_stage::SONORA_NS_LATENCY`] (334),
///   `Güçlü` [`crate::strong::STRONG_NS_LATENCY`] (814). `Güçlü` ile diğerleri arasındaki
///   geçişte gecikmeleri farklı iki yol karışır (tarak süzgeci + 10 ms tekrar/atlama;
///   `tests/strong.rs` `mode_switch_between_unequal_delays_is_bounded`).
/// - Bir motor bloğu işleyemezse (ya da sonlu olmayan örnek üretirse) o yolun yerine kendi
///   gecikmesine eşit kuru yol kullanılır (Güçlü için 814 örnek gecikmeli kuru hat).
pub struct SonoraSwitch {
    light: SonoraNs,
    strong: StrongNs,
    control: DspControl,
    dry: DelayLine,
    /// Kuru giriş, `Güçlü` yolunun gecikmesiyle (yalnız o motor başarısız olunca).
    dry_strong: DelayLine,
    input: Box<[f32; BLOCK_10MS]>,
    wet_light: Box<[f32; BLOCK_10MS]>,
    wet_strong: Box<[f32; BLOCK_10MS]>,
    /// Kuru (0) ↔ işlenmiş (1).
    mix: f32,
    /// Hafif (0) ↔ Güçlü (1).
    sel: f32,
    step: f32,
    /// Test-only fault injection: `[hafif, güçlü]` engine reports failure.
    #[cfg(test)]
    fault: [bool; 2],
}

impl core::fmt::Debug for SonoraSwitch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SonoraSwitch")
            .field("mix", &self.mix)
            .field("sel", &self.sel)
            .finish_non_exhaustive()
    }
}

impl SonoraSwitch {
    /// Kurar (RT dışında; allocation yapar). Başlangıç karışımı denetimdeki kipe göredir.
    pub fn new(light_level: SonoraNsLevel, control: DspControl) -> Self {
        let (mix, sel) = Self::targets(control.effective_mode(), 0.0);
        Self {
            light: SonoraNs::new(light_level),
            strong: StrongNs::new(),
            control,
            dry: DelayLine::new(crate::sonora_stage::SONORA_NS_LATENCY as usize),
            dry_strong: DelayLine::new(crate::strong::STRONG_NS_LATENCY as usize),
            input: Box::new([0.0; BLOCK_10MS]),
            wet_light: Box::new([0.0; BLOCK_10MS]),
            wet_strong: Box::new([0.0; BLOCK_10MS]),
            mix,
            sel,
            step: 1.0 / CROSSFADE_SAMPLES as f32,
            #[cfg(test)]
            fault: [false; 2],
        }
    }

    /// Kipin `(mix, sel)` hedefi; Ham kipte `sel` olduğu yerde kalır.
    fn targets(mode: NsMode, sel: f32) -> (f32, f32) {
        match mode {
            NsMode::Raw => (0.0, sel),
            NsMode::Strong => (1.0, 1.0),
            NsMode::Light | NsMode::High => (1.0, 0.0),
        }
    }

    /// Kuru↔işlenmiş karışımı (test/teşhis).
    pub fn mix(&self) -> f32 {
        self.mix
    }

    /// Hafif↔Güçlü seçimi (test/teşhis).
    pub fn sel(&self) -> f32 {
        self.sel
    }

    /// `Güçlü` motor (test/teşhis).
    pub fn strong(&self) -> &StrongNs {
        &self.strong
    }

    fn run(&mut self, block: &mut AudioFrame) -> StageStatus {
        let x = block.as_mut_slice();
        if x.len() != BLOCK_10MS {
            return StageStatus::Bypassed;
        }
        self.input.copy_from_slice(x);
        let ok_l = self.light.process(&self.input[..], &mut self.wet_light[..]);
        let ok_s = self
            .strong
            .process(&self.input[..], &mut self.wet_strong[..]);
        #[cfg(test)]
        let (ok_l, ok_s) = (ok_l && !self.fault[0], ok_s && !self.fault[1]);
        let _ = flush_denormals(&mut self.wet_light[..]);
        let _ = flush_denormals(&mut self.wet_strong[..]);
        let mode = self.control.effective_mode();
        let (tm, ts) = Self::targets(mode, self.sel);
        let (mut mix, mut sel) = (self.mix, self.sel);
        let step = self.step;
        for (((y, l), g), xin) in x
            .iter_mut()
            .zip(self.wet_light.iter())
            .zip(self.wet_strong.iter())
            .zip(self.input.iter())
        {
            let d = self.dry.tick(*xin);
            let ds = self.dry_strong.tick(*xin);
            mix = approach(mix, tm, step);
            sel = approach(sel, ts, step);
            let lv = if ok_l && l.is_finite() { *l } else { d };
            let gv = if ok_s && g.is_finite() { *g } else { ds };
            let w = if sel <= 0.0 {
                lv
            } else if sel >= 1.0 {
                gv
            } else {
                lv * (1.0 - sel) + gv * sel
            };
            *y = if mix >= 1.0 {
                w
            } else if mix <= 0.0 {
                d
            } else {
                w * mix + d * (1.0 - mix)
            };
        }
        self.mix = mix;
        self.sel = sel;
        let ok = match mode {
            NsMode::Raw => ok_l && ok_s,
            NsMode::Strong => ok_s,
            NsMode::Light | NsMode::High => ok_l,
        };
        if ok {
            StageStatus::Processed
        } else {
            StageStatus::Bypassed
        }
    }
}

/// `v`'yi `target`'a en çok `step` kadar yaklaştırır.
#[inline]
pub(crate) fn approach(v: f32, target: f32, step: f32) -> f32 {
    if v < target {
        (v + step).min(target)
    } else if v > target {
        (v - step).max(target)
    } else {
        v
    }
}

impl NoiseSuppressor for SonoraSwitch {
    fn mode(&self) -> NsMode {
        self.control.effective_mode()
    }

    /// Kipe göre (hedef kip; geçiş sırasında da hedefinki): `Güçlü` 814, diğerleri 334.
    fn latency_samples(&self) -> u32 {
        match self.control.effective_mode() {
            NsMode::Strong => crate::strong::STRONG_NS_LATENCY,
            NsMode::Raw | NsMode::Light | NsMode::High => crate::sonora_stage::SONORA_NS_LATENCY,
        }
    }

    fn suppress(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        self.run(block)
    }

    /// [`Moded`] `reset` ile aynı sözleşme: motorların uyarlanmış durumu korunur, `Güçlü`
    /// motorun kapısı kapanır, kuru hat ve karışım sıfırlanır. Gizlilik mekanizması değildir.
    fn reset(&mut self) {
        BlockProcessor::reset(&mut self.strong);
        self.dry.clear();
        self.dry_strong.clear();
        let (mix, sel) = Self::targets(self.control.effective_mode(), self.sel);
        self.mix = mix;
        self.sel = sel;
    }
}

/// Zincir girişindeki sonlu örneklerin sınırı (±8,0 ≈ +18 dBFS). Gerçek yakalama ±1,0
/// aralığındadır; bunun çok üstündeki sonlu değerler (ör. 1e30, `f32::MAX`) motorların
/// FFT/enerji hesaplarında taşmaya ve nnnoiseless/easyfft'te tanımsız davranışa yol açar
/// (T008-A F2). Sınır, limiter'ın kendi aralığının (±1,0) üstünde kalır: makul aşırı
/// sürmeyi bozmadan yalnız saçma değerleri keser.
pub const INPUT_CLAMP: f32 = 8.0;

/// Zincir girişi (T005 devir eki, T008-A F2): sonlu olmayan örnekleri sıfırlar, sonlu
/// örnekleri ±[`INPUT_CLAMP`]'e sınırlar ve denormalleri süpürür. RT güvenli.
#[derive(Debug, Default)]
pub struct InputGuard;

impl TxStage for InputGuard {
    fn name(&self) -> &'static str {
        "input-guard"
    }

    fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        guard(block.as_mut_slice());
        StageStatus::Processed
    }
}

impl RxStage for InputGuard {
    fn name(&self) -> &'static str {
        "input-guard"
    }

    fn process(&mut self, block: &mut AudioFrame, _ctx: &RxContext) -> StageStatus {
        guard(block.as_mut_slice());
        StageStatus::Processed
    }
}

#[inline]
fn guard(x: &mut [f32]) {
    for s in x.iter_mut() {
        *s = if s.is_finite() {
            s.clamp(-INPUT_CLAMP, INPUT_CLAMP)
        } else {
            0.0
        };
    }
    let _ = flush_denormals(x);
}

/// Son aşama: yumuşak limiter (`sv-dsp-core`; gecikmesiz, eşik altında bit düzeyinde
/// geçirgen). Kipten bağımsız her zaman açıktır.
#[derive(Debug)]
pub struct LimiterStage {
    lim: SoftLimiter,
    clipped: u64,
}

impl LimiterStage {
    /// Kurar.
    pub fn new(cfg: LimiterConfig) -> Result<Self, DspError> {
        Ok(Self {
            lim: SoftLimiter::new(cfg)?,
            clipped: 0,
        })
    }

    /// Yumuşak kırpıcının devreye girdiği toplam örnek sayısı.
    pub fn clipped(&self) -> u64 {
        self.clipped
    }
}

impl TxStage for LimiterStage {
    fn name(&self) -> &'static str {
        "limiter"
    }

    fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        let r = self.lim.process(block.as_mut_slice());
        self.clipped = self.clipped.saturating_add(u64::from(r.clipped));
        StageStatus::Processed
    }

    fn reset(&mut self) {
        self.lim.reset();
    }
}

fn push_pre(chain: &mut TxChain, s: Box<dyn TxStage>) -> Result<(), DspError> {
    chain.pre_ns.push(s).map_err(|_| DspError::ChainFull)
}

fn push_post(chain: &mut TxChain, s: Box<dyn TxStage>) -> Result<(), DspError> {
    chain.post_ns.push(s).map_err(|_| DspError::ChainFull)
}

/// NS motorunu kurar (RT dışında).
pub fn build_noise_suppressor(cfg: &DspConfig, control: &DspControl) -> Box<dyn NoiseSuppressor> {
    match cfg.engine {
        NsEngineKind::Sonora => {
            let switch = SonoraSwitch::new(cfg.sonora_level, control.clone());
            #[cfg(feature = "ai-ns")]
            let switch = crate::high::HighSwitch::new(switch, control, crate::high::dfn3_factory());
            Box::new(switch)
        }
        NsEngineKind::SonoraStrong => Box::new(Moded::new(StrongNs::new(), control.clone())),
        #[cfg(feature = "eval-engines")]
        NsEngineKind::Nnnoiseless => Box::new(Moded::new(NnnoiseNs::new(), control.clone())),
    }
}

/// Var olan zincire (sonuna) DSP aşamalarını ekler: giriş koruması → HPF → NS → AGC2 →
/// limiter. Zincirde NS zaten varsa değiştirilir. RT dışında çağrılır (allocation yapar).
pub fn populate_tx_chain(
    chain: &mut TxChain,
    cfg: &DspConfig,
    control: &DspControl,
) -> Result<(), DspError> {
    push_pre(chain, Box::new(InputGuard))?;
    // sonora NS, WebRTC gibi HPF'yi kendisi uygular (NS açıkken HPF zorunlu; alt bantta,
    // 16 kHz'de): ayrı HPF yalnız başka motorla eklenir (çift süzme olmasın).
    if cfg.hpf && !cfg.engine.has_internal_hpf() {
        push_pre(
            chain,
            Box::new(Moded::new(SonoraHpf::new(), control.clone())),
        )?;
    }
    chain.noise_suppressor = Some(build_noise_suppressor(cfg, control));
    if cfg.agc {
        push_post(
            chain,
            Box::new(Moded::new(SonoraAgc2::new(), control.clone())),
        )?;
    }
    push_post(chain, Box::new(LimiterStage::new(cfg.limiter)?))?;
    Ok(())
}

/// Giden zinciri kurar (RT dışında).
pub fn build_tx_chain(cfg: &DspConfig, control: &DspControl) -> Result<Box<TxChain>, DspError> {
    let mut chain = Box::new(TxChain::new());
    populate_tx_chain(&mut chain, cfg, control)?;
    Ok(chain)
}

/// Gelen zinciri kurar: yalnız giriş koruması (geçirgen, gecikme 0).
pub fn build_rx_chain() -> Box<RxChain> {
    let mut chain = Box::new(RxChain::new());
    // Boş listeye ilk ekleme başarısız olamaz; olursa zincir yine geçirgendir.
    let _ = chain.stages.push(Box::new(InputGuard));
    chain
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
    use crate::sonora_stage::SONORA_NS_LATENCY;

    /// Sahte motor: `delay` örnek gecikmeyle `gain` uygular; `fail` iken başarısız.
    struct Fake {
        line: DelayLine,
        delay: u32,
        gain: f32,
        fail: bool,
    }

    impl Fake {
        fn new(delay: u32, gain: f32) -> Self {
            Self {
                line: DelayLine::new(delay as usize),
                delay,
                gain,
                fail: false,
            }
        }
    }

    impl BlockProcessor for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn latency_samples(&self) -> u32 {
            self.delay
        }
        fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
            for (o, i) in output.iter_mut().zip(input) {
                *o = self.line.tick(*i) * self.gain;
            }
            !self.fail
        }
    }

    fn ramp_block(start: usize) -> AudioFrame {
        let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
        for (k, s) in b.as_mut_slice().iter_mut().enumerate() {
            *s = ((start + k) % 997) as f32 / 997.0 - 0.5;
        }
        b
    }

    #[test]
    fn denormal_threshold_matches_engine() {
        // sv-engine `pipeline::DENORMAL_FLUSH_THRESHOLD` ile aynı (kopya; T005-N1).
        assert_eq!(DENORMAL_FLUSH_THRESHOLD, 1.0e-20);
        let mut x = [
            1e-21f32,
            -1e-21,
            1e-19,
            0.0,
            f32::MIN_POSITIVE / 2.0,
            0.5,
            f32::NAN,
        ];
        assert_eq!(flush_denormals(&mut x), 4);
        assert_eq!(&x[..6], &[0.0, 0.0, 1e-19, 0.0, 0.0, 0.5]);
        assert!(x[6].is_nan());
    }

    /// T008-B1b: the product NS stage outputs exactly the selected engine's output in each
    /// steady mode (bit-exact vs standalone engines fed the same input), the dry path in
    /// `Ham`, and the same latency in all three.
    #[test]
    fn switch_outputs_selected_engine_bit_exact() {
        use crate::strong::StrongNs;
        let mut seed = 7u32;
        let x: Vec<f32> = (0..300 * BLOCK_10MS)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let n = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.01;
                let v = (i as f32 * 0.02).sin() * if (i / 24_000) % 2 == 0 { 0.2 } else { 0.0 };
                n + v
            })
            .collect();
        for mode in [NsMode::Raw, NsMode::Light, NsMode::Strong, NsMode::High] {
            let control = DspControl::new(mode);
            let mut sw = SonoraSwitch::new(SonoraNsLevel::Moderate, control.clone());
            let want_lat = if mode == NsMode::Strong {
                crate::strong::STRONG_NS_LATENCY
            } else {
                SONORA_NS_LATENCY
            };
            assert_eq!(NoiseSuppressor::latency_samples(&sw), want_lat);
            assert_eq!(NoiseSuppressor::mode(&sw), control.effective_mode());
            let mut light = SonoraNs::new(SonoraNsLevel::Moderate);
            let mut strong = StrongNs::new();
            let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
            let (mut ol, mut os) = ([0.0f32; BLOCK_10MS], [0.0f32; BLOCK_10MS]);
            let mut dry = vec![0.0f32; SONORA_NS_LATENCY as usize];
            dry.extend_from_slice(&x);
            for (k, c) in x.chunks(BLOCK_10MS).enumerate() {
                b.as_mut_slice().copy_from_slice(c);
                let st = sw.suppress(&mut b, &TxContext::default());
                assert_eq!(st, StageStatus::Processed);
                assert!(light.process(c, &mut ol) && strong.process(c, &mut os));
                let _ = flush_denormals(&mut ol);
                let _ = flush_denormals(&mut os);
                let want: &[f32] = match control.effective_mode() {
                    NsMode::Raw => &dry[k * BLOCK_10MS..(k + 1) * BLOCK_10MS],
                    NsMode::Strong => &os,
                    _ => &ol,
                };
                assert_eq!(b.as_slice(), want, "{mode:?} block {k}");
            }
        }
    }

    /// Switching between all three modes: weights move by at most one crossfade step per
    /// sample (no jump), reach their targets within `CROSSFADE_SAMPLES`, and `Ham` → any
    /// keeps the Hafif/Güçlü selection where it was.
    #[test]
    fn switch_crossfades_every_pair() {
        let control = DspControl::new(NsMode::Light);
        let mut sw = SonoraSwitch::new(SonoraNsLevel::Moderate, control.clone());
        let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
        let ctx = TxContext::default();
        let blocks = (CROSSFADE_SAMPLES as usize).div_ceil(BLOCK_10MS) + 1;
        for (mode, mix, sel) in [
            (NsMode::Strong, 1.0, 1.0),
            (NsMode::Raw, 0.0, 1.0),
            (NsMode::Light, 1.0, 0.0),
            (NsMode::Raw, 0.0, 0.0),
            (NsMode::Strong, 1.0, 1.0),
            (NsMode::Light, 1.0, 0.0),
            (NsMode::High, 1.0, 0.0),
        ] {
            control.set_mode(mode);
            let (pm, ps) = (sw.mix(), sw.sel());
            b.as_mut_slice().fill(0.1);
            let _ = sw.suppress(&mut b, &ctx);
            let step = 1.0 / CROSSFADE_SAMPLES as f32;
            assert!((sw.mix() - pm).abs() <= step * BLOCK_10MS as f32 + 1e-4);
            assert!((sw.sel() - ps).abs() <= step * BLOCK_10MS as f32 + 1e-4);
            for _ in 1..blocks {
                b.as_mut_slice().fill(0.1);
                let _ = sw.suppress(&mut b, &ctx);
            }
            assert_eq!((sw.mix(), sw.sel()), (mix, sel), "{mode:?}");
            let want_lat = if mode == NsMode::Strong { 814 } else { 334 };
            assert_eq!(NoiseSuppressor::latency_samples(&sw), want_lat, "{mode:?}");
        }
        // Reset: gate of the strong engine closed, weights at the targets.
        control.set_mode(NsMode::Strong);
        NoiseSuppressor::reset(&mut sw);
        assert_eq!((sw.mix(), sw.sel()), (1.0, 1.0));
        assert_eq!(
            sw.strong().expander().gain(),
            crate::strong::EXPANDER_FLOOR_GAIN
        );
    }

    /// T008-B1 fix 1 (LOW-2): a failing engine is replaced by the dry path, and the status
    /// follows the engine of the current mode (`Raw` needs both). Fault injected per engine.
    #[test]
    fn switch_failed_engine_falls_back_to_dry_and_reports_status() {
        use crate::strong::StrongNs;
        let x: Vec<f32> = (0..40 * BLOCK_10MS)
            .map(|i| (i as f32 * 0.013).sin() * 0.2)
            .collect();
        let mut dry = vec![0.0f32; SONORA_NS_LATENCY as usize];
        dry.extend_from_slice(&x);
        // The strong path falls back to a dry line with its own (longer) delay.
        let mut dry_s = vec![0.0f32; crate::strong::STRONG_NS_LATENCY as usize];
        dry_s.extend_from_slice(&x);
        for mode in [NsMode::Light, NsMode::Strong, NsMode::Raw] {
            for fault in [[false, true], [true, false]] {
                let control = DspControl::new(mode);
                let mut sw = SonoraSwitch::new(SonoraNsLevel::Moderate, control.clone());
                sw.fault = fault;
                let mut light = SonoraNs::new(SonoraNsLevel::Moderate);
                let mut strong = StrongNs::new();
                let (mut ol, mut os) = ([0.0f32; BLOCK_10MS], [0.0f32; BLOCK_10MS]);
                let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
                for (k, c) in x.chunks(BLOCK_10MS).enumerate() {
                    b.as_mut_slice().copy_from_slice(c);
                    let st = sw.suppress(&mut b, &TxContext::default());
                    assert!(light.process(c, &mut ol) && strong.process(c, &mut os));
                    let _ = flush_denormals(&mut ol);
                    let _ = flush_denormals(&mut os);
                    let d = &dry[k * BLOCK_10MS..(k + 1) * BLOCK_10MS];
                    let ds = &dry_s[k * BLOCK_10MS..(k + 1) * BLOCK_10MS];
                    let (want, ok): (&[f32], bool) = match (mode, fault) {
                        (NsMode::Raw, _) => (d, false),
                        (NsMode::Strong, [_, true]) => (ds, false),
                        (NsMode::Light, [true, _]) => (d, false),
                        (NsMode::Strong, _) => (&os, true),
                        _ => (&ol, true),
                    };
                    let want_st = if ok {
                        StageStatus::Processed
                    } else {
                        StageStatus::Bypassed
                    };
                    assert_eq!(st, want_st, "{mode:?} {fault:?} block {k}");
                    assert_eq!(b.as_slice(), want, "{mode:?} {fault:?} block {k}");
                }
            }
        }
    }

    #[test]
    fn control_maps_modes() {
        let c = DspControl::default();
        assert_eq!(c.mode(), NsMode::Light);
        c.set_mode(NsMode::High);
        assert_eq!(c.mode(), NsMode::High);
        assert_eq!(
            c.effective_mode(),
            if HIGH_AVAILABLE {
                NsMode::High
            } else {
                NsMode::Light
            }
        );
        assert!(!c.high_failed());
        c.set_mode(NsMode::Strong);
        assert_eq!(c.mode(), NsMode::Strong);
        assert_eq!(c.effective_mode(), NsMode::Strong);
        for m in [NsMode::Raw, NsMode::Light, NsMode::Strong, NsMode::High] {
            assert_eq!(mode_from_u8(mode_to_u8(m)), m);
        }
        assert_eq!(mode_from_u8(200), NsMode::Light);
        c.set_mode(NsMode::Raw);
        assert_eq!(c.clone().effective_mode(), NsMode::Raw);
    }

    #[test]
    fn raw_is_delayed_passthrough_light_is_wet() {
        let control = DspControl::new(NsMode::Raw);
        let mut m = Moded::new(Fake::new(7, 2.0), control.clone());
        let ctx = TxContext::default();
        let mut input = Vec::new();
        let mut out = Vec::new();
        for i in 0..4 {
            let mut b = ramp_block(i * BLOCK_10MS);
            input.extend_from_slice(b.as_slice());
            assert_eq!(m.suppress(&mut b, &ctx), StageStatus::Processed);
            out.extend_from_slice(b.as_slice());
        }
        // Ham: girişin tam 7 örnek gecikmiş hâli (bit düzeyinde).
        assert_eq!(&out[7..], &input[..input.len() - 7]);
        assert!(out[..7].iter().all(|s| *s == 0.0));
        assert_eq!(NoiseSuppressor::mode(&m), NsMode::Raw);
        // Hafif'e geç: geçişten sonra çıkış = 2 × gecikmiş giriş.
        control.set_mode(NsMode::Light);
        let mut prev = *out.last().unwrap();
        let mut max_step = 0.0f32;
        for i in 4..12 {
            let mut b = ramp_block(i * BLOCK_10MS);
            input.extend_from_slice(b.as_slice());
            m.suppress(&mut b, &ctx);
            for s in b.as_slice() {
                max_step = max_step.max((s - prev).abs());
                prev = *s;
            }
            out.extend_from_slice(b.as_slice());
        }
        assert_eq!(m.mix(), 1.0);
        let n = out.len();
        for k in n - BLOCK_10MS..n {
            assert_eq!(out[k], input[k - 7] * 2.0);
        }
        // Rampanın kendi sıçraması (997'de bir) dışında geçiş yumuşak: adım ≤ doğal sıçrama.
        assert!(max_step <= 2.0 + 1e-3, "{max_step}");
        // Gecikme beyanı kipten bağımsız.
        assert_eq!(NoiseSuppressor::latency_samples(&m), 7);
    }

    #[test]
    fn crossfade_is_bounded_by_both_paths() {
        // Sabit 0.25 girişte ıslak 0.5, kuru 0.25: geçiş boyunca çıkış iki değer arasında ve
        // örnek başına adım 0.25 / CROSSFADE_SAMPLES'tan büyük değil.
        let control = DspControl::new(NsMode::Light);
        let mut m = Moded::new(Fake::new(0, 2.0), control.clone());
        let ctx = TxContext::default();
        let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
        b.as_mut_slice().fill(0.25);
        m.process(&mut b, &ctx);
        assert!(b.as_slice().iter().all(|s| *s == 0.5));
        control.set_mode(NsMode::Raw);
        let mut prev = 0.5f32;
        for _ in 0..3 {
            b.as_mut_slice().fill(0.25);
            m.process(&mut b, &ctx);
            for s in b.as_slice() {
                assert!((0.25..=0.5).contains(s));
                assert!((prev - s).abs() <= 0.25 / CROSSFADE_SAMPLES as f32 + 1e-6);
                prev = *s;
            }
        }
        assert_eq!(prev, 0.25);
        assert_eq!(m.mix(), 0.0);
    }

    #[test]
    fn failing_engine_bypasses_with_dry_signal() {
        let control = DspControl::new(NsMode::Light);
        let mut f = Fake::new(3, 5.0);
        f.fail = true;
        let mut m = Moded::new(f, control);
        let mut b = ramp_block(0);
        let input = b.as_slice().to_vec();
        assert_eq!(
            m.process(&mut b, &TxContext::default()),
            StageStatus::Bypassed
        );
        // Kuru yol, aynı gecikmeyle.
        assert_eq!(&b.as_slice()[3..], &input[..BLOCK_10MS - 3]);
        // Sözleşme dışı blok boyu: dokunulmaz.
        let mut short = AudioFrame::silence(100).unwrap();
        short.as_mut_slice().fill(0.3);
        assert_eq!(
            m.process(&mut short, &TxContext::default()),
            StageStatus::Bypassed
        );
        assert!(short.as_slice().iter().all(|s| *s == 0.3));
    }

    #[test]
    fn input_guard_and_rx_chain() {
        let mut rx = build_rx_chain();
        assert_eq!(rx.latency_samples(), 0);
        let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
        let s = b.as_mut_slice();
        s[0] = 1e-34;
        s[1] = f32::NAN;
        s[2] = f32::INFINITY;
        s[3] = 0.25;
        s[4] = 1e30;
        s[5] = -f32::MAX;
        s[6] = 7.5;
        s[7] = f32::NEG_INFINITY;
        let r = rx.process(&mut b, &RxContext::default());
        assert_eq!(r.bypassed, 0);
        assert_eq!(
            &b.as_slice()[..8],
            &[0.0, 0.0, 0.0, 0.25, INPUT_CLAMP, -INPUT_CLAMP, 7.5, 0.0]
        );
    }

    #[test]
    fn chain_layout_and_latency() {
        let control = DspControl::default();
        let sonora = build_tx_chain(&DspConfig::default(), &control).unwrap();
        // sonora: giriş koruması (HPF NS içinde) | NS | AGC2, limiter.
        let names: Vec<&str> = sonora.pre_ns.iter().map(|s| s.name()).collect();
        assert_eq!(names, ["input-guard"]);
        let names: Vec<&str> = sonora.post_ns.iter().map(|s| s.name()).collect();
        assert_eq!(names, ["sonora-agc2", "limiter"]);
        assert_eq!(
            sonora.latency_samples(),
            crate::sonora_stage::SONORA_NS_LATENCY
        );
        control.set_mode(NsMode::Raw);
        assert_eq!(
            sonora.latency_samples(),
            crate::sonora_stage::SONORA_NS_LATENCY
        );
        assert_eq!(
            sonora.noise_suppressor.as_deref().map(|n| n.mode()),
            Some(NsMode::Raw)
        );
        // T008-B1 fix 1: `Güçlü` carries 480 samples of look-ahead; reported per mode.
        control.set_mode(NsMode::Strong);
        assert_eq!(sonora.latency_samples(), 334 + 480);
        control.set_mode(NsMode::Light);
        assert_eq!(sonora.latency_samples(), 334);
        #[cfg(feature = "eval-engines")]
        {
            let cfg = DspConfig {
                engine: NsEngineKind::Nnnoiseless,
                ..DspConfig::default()
            };
            let nn = build_tx_chain(&cfg, &control).unwrap();
            let names: Vec<&str> = nn.pre_ns.iter().map(|s| s.name()).collect();
            assert_eq!(names, ["input-guard", "sonora-hpf"]);
            assert_eq!(nn.latency_samples(), crate::nnnoise::NNNOISE_LATENCY);
            control.set_mode(NsMode::Raw);
            assert_eq!(nn.latency_samples(), crate::nnnoise::NNNOISE_LATENCY);
            assert_eq!(
                nn.noise_suppressor.as_deref().map(|n| n.mode()),
                Some(NsMode::Raw)
            );
        }
        // Geçersiz limiter ayarı reddedilir.
        let bad = DspConfig {
            limiter: LimiterConfig {
                threshold: 2.0,
                ..LimiterConfig::default()
            },
            ..DspConfig::default()
        };
        assert!(matches!(
            build_tx_chain(&bad, &control),
            Err(DspError::Limiter(_))
        ));
    }
}
