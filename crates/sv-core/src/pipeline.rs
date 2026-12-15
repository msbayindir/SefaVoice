//! Pipeline genişleme noktaları (ARCHITECTURE §1 "Paylaşılan dosya kuralları").
//!
//! `sv-engine/pipeline.rs`'e T005'ten sonra paralel görevler yazmaz; bunun yerine:
//!
//! | Genişleme noktası | Uygulayan | Kullanan |
//! |---|---|---|
//! | [`TxStage`] / [`TxChain`] | T008 (DSP: HPF, AEC3, AGC2, limiter) | T005 pipeline |
//! | [`NoiseSuppressor`] | T008 (`Ham`, `Hafif`, AI; izole thread dahil) | [`TxChain`] |
//! | [`RxStage`] / [`RxChain`] | T008 (isteğe bağlı gelen işleme) | T005 pipeline |
//! | [`EncoderControl`] | T003 (`sv-codec`) | T005 pipeline; T009 [`PipelineCommand`] ile |
//! | [`JitterPolicy`] | T003 (sabit), T009 (uyarlamalı) | `sv-jitter` |
//! | [`PipelineCommand`] | T005 (işleyici) | T009, T011, T006/T012 (denetleyici üzerinden) |
//!
//! **Gerçek zamanlı sözleşme (tüm aşamalar):** `process`/`suppress` yolunda allocation,
//! kilit, log, sistem çağrısı, ağ, dosya/model yükleme yok; tüm durum kurulumda ayrılır.
//! Aşamalar 10 ms'lik bloklarla ([`STAGE_BLOCK_SAMPLES`]) çağrılır. Bir aşamayı
//! değiştiren komut, eski nesneyi RT thread'inde **düşürmez**: [`Retired`] ile RT dışına
//! geri gönderir (düşürme = serbest bırakma = allocator çağrısı).

use core::fmt;
use core::ops::RangeInclusive;

use crate::audio::{AudioFrame, BLOCK_10MS, Direction, FRAME_20MS};
use crate::error::CodecError;

/// Aşamaların çağrı birimi (örnek): 10 ms @ 48 kHz.
pub const STAGE_BLOCK_SAMPLES: usize = BLOCK_10MS;

/// Zincir başına azami aşama sayısı (sabit kapasite).
pub const MAX_STAGES: usize = 8;

/// Bir aşamanın blok sonucu. Pipeline bunu RT dışına atomik sayaçlarla yansıtır;
/// denetleyici gerekirse `EngineEvent` üretir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StageStatus {
    /// Blok işlendi.
    #[default]
    Processed,
    /// Aşama bu bloğu işleyemedi ve bloğu değiştirmeden geçirdi (ör. izole NS
    /// thread'i süresinde yanıt vermedi).
    Bypassed,
    /// Aşama deadline koruması nedeniyle daha hafif kipe düştü (ADR-005).
    DeadlineFallback,
}

/// TX aşamalarına verilen blok bağlamı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TxContext {
    /// Bloğun ilk örneğinin 48 kHz zaman damgası.
    pub timestamp: u32,
    /// Kullanıcı susturdu: capture/DSP sürer (gösterge için), ses gönderilmez.
    /// NS/AI durumu korunur (ARCHITECTURE §6).
    pub muted: bool,
}

/// RX aşamalarına verilen blok bağlamı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RxContext {
    /// Bloğun ilk örneğinin 48 kHz zaman damgası.
    pub timestamp: u32,
    /// Blok PLC ya da FEC ile üretildi (gerçek paket değil).
    pub concealed: bool,
    /// Gönderen NS uyguladığını bildirdi (`NsState`/`NS_APPLIED`): alıcıda AI çalışmaz.
    pub peer_ns_applied: bool,
}

/// Giden ses aşaması (DC/HPF, AEC3, AGC2, limiter…). Sahibi T008.
///
/// ```
/// use sv_core::audio::AudioFrame;
/// use sv_core::pipeline::{StageStatus, TxChain, TxContext, TxStage, STAGE_BLOCK_SAMPLES};
///
/// /// Sabit kazanç uygulayan aşama; durumu kurulumda ayrılır, `process` allocation yapmaz.
/// struct Gain(f32);
///
/// impl TxStage for Gain {
///     fn name(&self) -> &'static str {
///         "gain"
///     }
///     fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
///         for s in block.as_mut_slice() {
///             *s *= self.0;
///         }
///         StageStatus::Processed
///     }
/// }
///
/// let mut chain = TxChain::new();
/// assert!(chain.pre_ns.push(Box::new(Gain(0.5))).is_ok());
/// let mut block = AudioFrame::silence(STAGE_BLOCK_SAMPLES).unwrap();
/// block.as_mut_slice().fill(1.0);
/// let report = chain.process(&mut block, &TxContext::default());
/// assert_eq!(report.bypassed, 0);
/// assert_eq!(block.as_slice()[0], 0.5);
/// ```
pub trait TxStage: Send {
    /// Teşhis için kısa ad.
    fn name(&self) -> &'static str;

    /// Aşamanın eklediği algoritmik gecikme (48 kHz örnek).
    fn latency_samples(&self) -> u32 {
        0
    }

    /// Bloğu yerinde işler. **RT sözleşmesi** (modül belgesi).
    fn process(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> StageStatus;

    /// İç durumu sıfırlar (uzun sessizlik, cihaz değişimi). RT thread'inden çağrılabilir;
    /// allocation yapmaz.
    fn reset(&mut self) {}
}

/// Gelen ses aşaması (isteğe bağlı hafif işlem, varsayılan kapalı). Sahibi T008.
///
/// ```
/// use sv_core::audio::AudioFrame;
/// use sv_core::pipeline::{RxChain, RxContext, RxStage, StageStatus, STAGE_BLOCK_SAMPLES};
///
/// /// Gönderen NS uyguladıysa hiçbir şey yapmayan örnek aşama.
/// struct SkipIfPeerNs {
///     ran: u32,
/// }
///
/// impl RxStage for SkipIfPeerNs {
///     fn name(&self) -> &'static str {
///         "skip-if-peer-ns"
///     }
///     fn process(&mut self, _block: &mut AudioFrame, ctx: &RxContext) -> StageStatus {
///         if ctx.peer_ns_applied {
///             return StageStatus::Bypassed;
///         }
///         self.ran += 1;
///         StageStatus::Processed
///     }
/// }
///
/// let mut chain = RxChain::new();
/// assert!(chain.stages.push(Box::new(SkipIfPeerNs { ran: 0 })).is_ok());
/// let mut block = AudioFrame::silence(STAGE_BLOCK_SAMPLES).unwrap();
/// let ctx = RxContext { peer_ns_applied: true, ..RxContext::default() };
/// assert_eq!(chain.process(&mut block, &ctx).bypassed, 1);
/// ```
pub trait RxStage: Send {
    /// Teşhis için kısa ad.
    fn name(&self) -> &'static str;

    /// Aşamanın eklediği algoritmik gecikme (48 kHz örnek).
    fn latency_samples(&self) -> u32 {
        0
    }

    /// Bloğu yerinde işler. **RT sözleşmesi** (modül belgesi).
    fn process(&mut self, block: &mut AudioFrame, ctx: &RxContext) -> StageStatus;

    /// İç durumu sıfırlar. Allocation yapmaz.
    fn reset(&mut self) {}
}

/// Gürültü bastırma kipi (ADR-005).
///
/// Ayar dosyasında adıyla saklanır (`"Raw"`, `"Light"`, `"Strong"`, `"High"`). Okurken
/// bilinmeyen ya da desteklenmeyen bir değer (ör. daha yeni bir sürümün yazdığı kip adı,
/// sayı, tablo) hata değil, [`NsMode::Light`]'tır: tek bir alan yüzünden tüm ayar dosyası
/// geçersiz sayılıp varsayılanlara (açık mikrofon) dönülmesin (T008-B1b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum NsMode {
    /// `Ham`: bastırma yok.
    Raw,
    /// `Hafif`: sonora NS ya da nnnoiseless. Bake-off'a kadar varsayılan.
    #[default]
    Light,
    /// `Güçlü` (klasik): sonora NS VeryHigh + konuşma algılayıcı güdümlü aşağı genişletici;
    /// konuşma aralarındaki tık/klavye seslerini kısar (ADR-005 Ek D, T008-B1).
    Strong,
    /// `Yüksek (AI)`: T008 bake-off'unda seçilen model. Henüz yok, sunulmaz.
    High,
}

impl NsMode {
    /// Saklanan ad → kip; bilinmeyen ad `Light` (tür belgesi).
    pub fn from_stored_name(name: &str) -> Self {
        Self::from_known_stored_name(name).unwrap_or(Self::Light)
    }

    /// Saklanan ad → kip; bilinmeyen ad `None` (ayar okuyucusu "düzeltildi" bildirebilsin;
    /// T008-B1 düzeltme 1, LOW-1).
    pub fn from_known_stored_name(name: &str) -> Option<Self> {
        match name {
            "Raw" => Some(Self::Raw),
            "Light" => Some(Self::Light),
            "Strong" => Some(Self::Strong),
            "High" => Some(Self::High),
            _ => None,
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for NsMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = NsMode;
            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("a noise suppression mode name")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<NsMode, E> {
                Ok(NsMode::from_stored_name(v))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<NsMode, E> {
                Ok(NsMode::Light)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<NsMode, E> {
                Ok(NsMode::Light)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<NsMode, E> {
                Ok(NsMode::Light)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<NsMode, E> {
                Ok(NsMode::Light)
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<NsMode, E> {
                Ok(NsMode::Light)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<NsMode, A::Error> {
                while a.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(NsMode::Light)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<NsMode, A::Error> {
                while a
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(NsMode::Light)
            }
        }
        d.deserialize_any(V)
    }
}

/// Tek NS motoru (TX zincirinde HPF/AEC ile AGC arasında). Sahibi T008.
///
/// **İzole aşama (ADR-005 Ek A ölçüt 5):** sıcak yolda allocation yapan bir model, kendi
/// thread'inde çalışan bir işçiye SPSC ile bağlanan bir vekil olarak uygulanabilir:
/// `suppress` bloğu işçiye kopyalar ve işçinin önceden ürettiği bloğu geri yazar.
/// Bu durumda kuyruk gecikmesi [`NoiseSuppressor::latency_samples`]'e dahildir; işçi
/// süresinde yanıt vermezse vekil bloğu değiştirmeden bırakır ve
/// [`StageStatus::Bypassed`] döndürür. Histerezisli `Hafif`e düşme
/// [`StageStatus::DeadlineFallback`] ile bildirilir.
///
/// ```
/// use sv_core::audio::AudioFrame;
/// use sv_core::pipeline::{NoiseSuppressor, NsMode, StageStatus, TxChain, TxContext};
///
/// /// `Ham` kip: geçirgen.
/// struct Passthrough;
///
/// impl NoiseSuppressor for Passthrough {
///     fn mode(&self) -> NsMode {
///         NsMode::Raw
///     }
///     fn latency_samples(&self) -> u32 {
///         0
///     }
///     fn suppress(&mut self, _block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
///         StageStatus::Processed
///     }
///     fn reset(&mut self) {}
/// }
///
/// let mut chain = TxChain::new();
/// chain.noise_suppressor = Some(Box::new(Passthrough));
/// let mut block = AudioFrame::silence(480).unwrap();
/// let report = chain.process(&mut block, &TxContext::default());
/// assert_eq!(report.noise_suppressor, Some(StageStatus::Processed));
/// assert_eq!(chain.noise_suppressor.as_ref().map(|ns| ns.mode()), Some(NsMode::Raw));
/// ```
pub trait NoiseSuppressor: Send {
    /// Etkin kip (deadline düşüşünden sonra değişebilir).
    fn mode(&self) -> NsMode;

    /// Eklenen toplam gecikme (48 kHz örnek; izole kuyruk dahil).
    fn latency_samples(&self) -> u32;

    /// Bloğu yerinde bastırır. **RT sözleşmesi** (modül belgesi).
    fn suppress(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> StageStatus;

    /// Model durumunu sıfırlar (uzun sessizlik; susturma boyunca **çağrılmaz**).
    fn reset(&mut self);
}

/// Sabit kapasiteli aşama listesi ([`MAX_STAGES`]); allocation yalnızca kurulumda
/// (`Box` RT dışında oluşturulur).
pub struct StageList<S: ?Sized> {
    slots: [Option<Box<S>>; MAX_STAGES],
    len: usize,
}

impl<S: ?Sized> StageList<S> {
    /// Boş liste.
    pub fn new() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
            len: 0,
        }
    }

    /// Sona aşama ekler; liste doluysa aşamayı geri verir.
    pub fn push(&mut self, stage: Box<S>) -> Result<(), Box<S>> {
        match self.slots.get_mut(self.len) {
            Some(slot) => {
                *slot = Some(stage);
                self.len += 1;
                Ok(())
            }
            None => Err(stage),
        }
    }

    /// Aşama sayısı.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Liste boş mu.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Aşamalar, sırayla.
    pub fn iter(&self) -> impl Iterator<Item = &S> {
        self.slots.iter().filter_map(|s| s.as_deref())
    }

    /// Aşamalar, sırayla (değiştirilebilir).
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut S> {
        self.slots.iter_mut().filter_map(|s| s.as_deref_mut())
    }
}

impl<S: ?Sized> Default for StageList<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: ?Sized> fmt::Debug for StageList<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StageList").field("len", &self.len).finish()
    }
}

/// Zincirin blok raporu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChainReport {
    /// [`StageStatus::Bypassed`] döndüren aşama sayısı (NS dahil).
    pub bypassed: u8,
    /// [`StageStatus::DeadlineFallback`] döndüren aşama sayısı (NS dahil).
    pub fallbacks: u8,
    /// NS'in sonucu; NS takılı değilse `None`.
    pub noise_suppressor: Option<StageStatus>,
}

impl ChainReport {
    fn record(&mut self, status: StageStatus) {
        match status {
            StageStatus::Processed => {}
            StageStatus::Bypassed => self.bypassed = self.bypassed.saturating_add(1),
            StageStatus::DeadlineFallback => self.fallbacks = self.fallbacks.saturating_add(1),
        }
    }
}

/// Giden zincir: `pre_ns` → (tek) `noise_suppressor` → `post_ns`.
///
/// T008 sırayı kurar (hipotez: DC/HPF → AEC3 | NS | AGC2 → limiter); pipeline yalnızca
/// [`TxChain::process`]'i çağırır. Zincir değişimi [`PipelineCommand::ReplaceTxChain`] ile.
#[derive(Debug, Default)]
pub struct TxChain {
    /// NS'ten önceki aşamalar.
    pub pre_ns: StageList<dyn TxStage>,
    /// Tek NS motoru (yoksa atlanır).
    pub noise_suppressor: Option<Box<dyn NoiseSuppressor>>,
    /// NS'ten sonraki aşamalar.
    pub post_ns: StageList<dyn TxStage>,
}

impl TxChain {
    /// Boş (geçirgen) zincir.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bloğu tüm aşamalardan sırayla geçirir. Allocation yapmaz.
    pub fn process(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> ChainReport {
        let mut report = ChainReport::default();
        for stage in self.pre_ns.iter_mut() {
            report.record(stage.process(block, ctx));
        }
        if let Some(ns) = self.noise_suppressor.as_deref_mut() {
            let status = ns.suppress(block, ctx);
            report.record(status);
            report.noise_suppressor = Some(status);
        }
        for stage in self.post_ns.iter_mut() {
            report.record(stage.process(block, ctx));
        }
        report
    }

    /// Toplam algoritmik gecikme (48 kHz örnek).
    pub fn latency_samples(&self) -> u32 {
        let stages = self
            .pre_ns
            .iter()
            .chain(self.post_ns.iter())
            .fold(0u32, |acc, s| acc.saturating_add(s.latency_samples()));
        let ns = self
            .noise_suppressor
            .as_deref()
            .map_or(0, |ns| ns.latency_samples());
        stages.saturating_add(ns)
    }

    /// Tüm aşamaları sıfırlar.
    pub fn reset(&mut self) {
        for stage in self.pre_ns.iter_mut() {
            stage.reset();
        }
        if let Some(ns) = self.noise_suppressor.as_deref_mut() {
            ns.reset();
        }
        for stage in self.post_ns.iter_mut() {
            stage.reset();
        }
    }
}

impl fmt::Debug for dyn NoiseSuppressor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoiseSuppressor")
            .field("mode", &self.mode())
            .finish_non_exhaustive()
    }
}

/// Gelen zincir (jitter buffer → decode/PLC → **RxChain** → limiter → resample).
#[derive(Debug, Default)]
pub struct RxChain {
    /// Aşamalar, sırayla.
    pub stages: StageList<dyn RxStage>,
}

impl RxChain {
    /// Boş (geçirgen) zincir.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bloğu tüm aşamalardan sırayla geçirir. Allocation yapmaz.
    pub fn process(&mut self, block: &mut AudioFrame, ctx: &RxContext) -> ChainReport {
        let mut report = ChainReport::default();
        for stage in self.stages.iter_mut() {
            report.record(stage.process(block, ctx));
        }
        report
    }

    /// Toplam algoritmik gecikme (48 kHz örnek).
    pub fn latency_samples(&self) -> u32 {
        self.stages
            .iter()
            .fold(0u32, |acc, s| acc.saturating_add(s.latency_samples()))
    }

    /// Tüm aşamaları sıfırlar.
    pub fn reset(&mut self) {
        for stage in self.stages.iter_mut() {
            stage.reset();
        }
    }
}

/// Codec profili (ADR-004 Ek A). Profil sabitleri `sv-codec`'tedir (T003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CodecProfile {
    /// `Kalite`: ~64 kbps, VOIP, FEC kapalı, koruma PLC.
    #[default]
    Quality,
    /// `Dayanıklı`: 32–40 kbps, VOIP, FEC açık, `packet_loss_perc = max(ölçülen, 10)`.
    Resilient,
}

/// Opus frame süresi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FrameDuration {
    /// 10 ms (isteğe bağlı "Düşük gecikme" profili).
    Ms10,
    /// 20 ms (varsayılan).
    #[default]
    Ms20,
}

impl FrameDuration {
    /// Frame başına örnek (48 kHz).
    pub const fn samples(self) -> usize {
        match self {
            Self::Ms10 => BLOCK_10MS,
            Self::Ms20 => FRAME_20MS,
        }
    }

    /// Süre (ms).
    pub const fn millis(self) -> u32 {
        match self {
            Self::Ms10 => 10,
            Self::Ms20 => 20,
        }
    }
}

/// Encoder parametreleri (`Copy`; [`PipelineCommand::SetEncoderParams`] ile taşınır).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EncoderParams {
    /// Profil.
    pub profile: CodecProfile,
    /// Hedef bitrate (bps).
    pub bitrate_bps: u32,
    /// Opus in-band FEC (LBRR).
    pub fec: bool,
    /// Opus `packet_loss_perc` (0..=100).
    pub packet_loss_perc: u8,
    /// Opus DTX (varsayılan kapalı; A/B).
    pub dtx: bool,
    /// Frame süresi.
    pub frame: FrameDuration,
}

impl EncoderParams {
    /// libopus'un kabul ettiği en düşük bitrate (bps).
    pub const MIN_BITRATE_BPS: u32 = 6_000;
    /// libopus'un kabul ettiği en yüksek bitrate (bps).
    pub const MAX_BITRATE_BPS: u32 = 510_000;
    /// Geçerli bitrate aralığı (bps).
    pub const BITRATE_RANGE_BPS: RangeInclusive<u32> =
        Self::MIN_BITRATE_BPS..=Self::MAX_BITRATE_BPS;
    /// FEC'li profilde asgari `packet_loss_perc` (ADR-004 Ek A).
    pub const RESILIENT_MIN_LOSS_PERC: u8 = 10;
    /// FEC'li profilde bitrate alt sınırı (bps); altında LBRR/bant düşer (ADR-004 Ek A).
    pub const RESILIENT_MIN_BITRATE_BPS: u32 = 32_000;

    /// Parametrelerin libopus sınırları ve ADR-004 Ek A kurallarıyla tutarlı olduğunu denetler:
    /// FEC açıkken `packet_loss_perc = 0` reddedilir (LBRR hiç üretilmez).
    pub fn validate(&self) -> Result<(), CodecError> {
        if !Self::BITRATE_RANGE_BPS.contains(&self.bitrate_bps) {
            return Err(CodecError::BitrateOutOfRange);
        }
        if self.packet_loss_perc > 100 {
            return Err(CodecError::LossPercentOutOfRange);
        }
        if self.fec && self.packet_loss_perc == 0 {
            return Err(CodecError::FecWithoutLossEstimate);
        }
        Ok(())
    }
}

impl Default for EncoderParams {
    /// `Kalite` başlangıç değerleri: 64 kbps, FEC kapalı, DTX kapalı, 20 ms.
    fn default() -> Self {
        Self {
            profile: CodecProfile::Quality,
            bitrate_bps: 64_000,
            fec: false,
            packet_loss_perc: 0,
            dtx: false,
            frame: FrameDuration::Ms20,
        }
    }
}

/// Encoder'ı çalışırken yeniden yapılandırma noktası. Sahibi T003; T009 parametreleri
/// RT dışında hesaplar ve [`PipelineCommand::SetEncoderParams`] ile yollar, pipeline
/// thread'i frame sınırında [`EncoderControl::apply`]'ı çağırır.
///
/// ```
/// use sv_core::error::CodecError;
/// use sv_core::pipeline::{CodecProfile, EncoderControl, EncoderParams};
///
/// struct FakeEncoder {
///     params: EncoderParams,
/// }
///
/// impl EncoderControl for FakeEncoder {
///     fn apply(&mut self, params: &EncoderParams) -> Result<(), CodecError> {
///         params.validate()?;
///         self.params = *params; // gerçek uygulama: opus CTL çağrıları (allocation yok)
///         Ok(())
///     }
///     fn current(&self) -> EncoderParams {
///         self.params
///     }
/// }
///
/// let mut enc = FakeEncoder { params: EncoderParams::default() };
/// let resilient = EncoderParams {
///     profile: CodecProfile::Resilient,
///     bitrate_bps: 32_000,
///     fec: true,
///     packet_loss_perc: 10,
///     ..EncoderParams::default()
/// };
/// assert!(enc.apply(&resilient).is_ok());
/// assert_eq!(enc.current().profile, CodecProfile::Resilient);
/// // FEC açık ama kayıp tahmini 0: ADR-004 Ek A tuzağı, reddedilir.
/// let bad = EncoderParams { packet_loss_perc: 0, ..resilient };
/// assert_eq!(enc.apply(&bad), Err(CodecError::FecWithoutLossEstimate));
/// ```
pub trait EncoderControl {
    /// Parametreleri uygular. Pipeline thread'inde çağrılır: allocation yapmaz.
    fn apply(&mut self, params: &EncoderParams) -> Result<(), CodecError>;

    /// Etkin parametreler.
    fn current(&self) -> EncoderParams;
}

/// Uyarlamalı jitter hedefinin alt sınırı (ms).
pub const MIN_JITTER_TARGET_MS: u32 = 20;

/// Uyarlamalı jitter hedefinin üst sınırı (ms).
pub const MAX_JITTER_TARGET_MS: u32 = 200;

/// Jitter politikasına bildirilen paket varışı. Zaman dışarıdan verilir (sahte saat).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ArrivalSample {
    /// Datagram sıra numarası.
    pub seq: u16,
    /// Datagram 48 kHz zaman damgası.
    pub timestamp: u32,
    /// Yerel monoton varış zamanı (µs).
    pub arrival_us: u64,
    /// Paket `SILENCE` bayraklı mı (DTX/susturma boşluğu kayıp sayılmaz).
    pub silence: bool,
}

/// Oynatma hızı ayarı önerisi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PlayoutAdjust {
    /// Olağan oynatma.
    #[default]
    Normal,
    /// Tampon hedefin üstünde: hızlandır / sessizlikte frame at.
    Accelerate,
    /// Tampon hedefin altında: yavaşlat / PLC genişlet.
    Decelerate,
}

/// Jitter buffer hedef politikası. T003 sabit hedefi, T009 uyarlamalı hedefi uygular.
///
/// **Sözleşme:** yöntemler RX pipeline thread'inde çağrılır; allocation yapmaz; dönen
/// hedef her zaman [`MIN_JITTER_TARGET_MS`]..=[`MAX_JITTER_TARGET_MS`] içindedir.
/// Karşıdan gelen zaman damgaları güvenilmeyen girdidir.
///
/// ```
/// use sv_core::pipeline::{ArrivalSample, JitterPolicy, PlayoutAdjust, MIN_JITTER_TARGET_MS};
///
/// struct Fixed {
///     target_ms: u32,
/// }
///
/// impl JitterPolicy for Fixed {
///     fn on_arrival(&mut self, _arrival: &ArrivalSample) {}
///     fn target_delay_ms(&self) -> u32 {
///         self.target_ms
///     }
///     fn playout_adjust(&self, depth_ms: u32) -> PlayoutAdjust {
///         if depth_ms > self.target_ms + 20 {
///             PlayoutAdjust::Accelerate
///         } else if depth_ms + 20 < self.target_ms {
///             PlayoutAdjust::Decelerate
///         } else {
///             PlayoutAdjust::Normal
///         }
///     }
///     fn reset(&mut self) {}
/// }
///
/// let mut p = Fixed { target_ms: 40 };
/// p.on_arrival(&ArrivalSample { seq: 1, timestamp: 960, arrival_us: 20_000, silence: false });
/// assert!(p.target_delay_ms() >= MIN_JITTER_TARGET_MS);
/// assert_eq!(p.playout_adjust(100), PlayoutAdjust::Accelerate);
/// assert_eq!(p.playout_adjust(40), PlayoutAdjust::Normal);
/// ```
pub trait JitterPolicy: Send {
    /// Paket varışını bildirir.
    fn on_arrival(&mut self, arrival: &ArrivalSample);

    /// Hedef tampon gecikmesi (ms).
    fn target_delay_ms(&self) -> u32;

    /// Mevcut tampon derinliğine göre oynatma ayarı.
    fn playout_adjust(&self, depth_ms: u32) -> PlayoutAdjust;

    /// Durumu sıfırlar (yeniden bağlanma, akış yeniden açılışı).
    fn reset(&mut self);
}

/// PTT ayarı (ARCHITECTURE §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct PttConfig {
    /// PTT kipi açık mı (kapalıyken sürekli gönderim).
    pub enabled: bool,
    /// Basınca halkadan eklenen ön-kayıt (ms).
    pub preroll_ms: u16,
    /// Bırakınca gönderimin sürdüğü kuyruk (ms).
    pub tail_ms: u16,
}

impl PttConfig {
    /// Varsayılan ön-kayıt (ms).
    pub const DEFAULT_PREROLL_MS: u16 = 20;
    /// Varsayılan kuyruk (ms).
    pub const DEFAULT_TAIL_MS: u16 = 180;
    /// Ön-kayıt üst sınırı (ms); capture halkası bu kadarını tutar.
    pub const MAX_PREROLL_MS: u16 = 100;
    /// Kuyruk üst sınırı (ms).
    pub const MAX_TAIL_MS: u16 = 1_000;

    /// Değerleri sınırlara kırpar.
    pub fn clamped(self) -> Self {
        Self {
            enabled: self.enabled,
            preroll_ms: self.preroll_ms.min(Self::MAX_PREROLL_MS),
            tail_ms: self.tail_ms.min(Self::MAX_TAIL_MS),
        }
    }
}

impl Default for PttConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preroll_ms: Self::DEFAULT_PREROLL_MS,
            tail_ms: Self::DEFAULT_TAIL_MS,
        }
    }
}

/// Pipeline'ın hangi thread'i.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PipelineThread {
    /// TX (capture → encode).
    Tx,
    /// RX (jitter → render).
    Rx,
}

/// Pipeline'a denetleyiciden giden komut (sınırlı SPSC; T005 işler).
///
/// Kutulu nesneler RT dışında oluşturulur. Pipeline değiştirdiği eski nesneyi
/// [`Retired`] ile RT dışına geri gönderir; RT thread'inde düşürmez.
///
/// ```
/// use sv_core::pipeline::{PipelineCommand, Retired, TxChain};
///
/// // Denetleyici tarafı (RT dışı): zincir kurulup kutulanır.
/// let commands = [
///     PipelineCommand::SetMuted(true),
///     PipelineCommand::ReplaceTxChain(Box::new(TxChain::new())),
/// ];
///
/// // Pipeline thread'i: komutu uygular, eskiyi geri gönderilecek kuyruğa koyar.
/// let mut active = Box::new(TxChain::new());
/// let mut muted = false;
/// let mut retired: Vec<Retired> = Vec::with_capacity(4); // gerçekte: önceden ayrılmış SPSC
/// for cmd in commands {
///     match cmd {
///         PipelineCommand::SetMuted(m) => muted = m,
///         PipelineCommand::ReplaceTxChain(new_chain) => {
///             let old = std::mem::replace(&mut active, new_chain);
///             retired.push(Retired::TxChain(old));
///         }
///         _ => {}
///     }
/// }
/// assert!(muted);
/// assert_eq!(retired.len(), 1);
/// ```
#[non_exhaustive]
pub enum PipelineCommand {
    /// Mute: capture ve DSP sürer, ses gönderilmez; başlıkta `SILENCE` bayrağı.
    SetMuted(bool),
    /// Deafen: yerel oynatma kapanır ve mute uygulanır.
    SetDeafened(bool),
    /// PTT ayarı.
    SetPtt(PttConfig),
    /// PTT kapısı: `true` = basıldı (ön-kayıtla gönderime başla), `false` = bırakıldı
    /// (kuyruk süresi sonra dur). T011 Raw Input'tan üretir.
    PttGate(bool),
    /// Cihazı yeniden aç (cihaz kaybı/varsayılan değişimi; ses akışı yeniden kurulur).
    ReopenDevice(Direction),
    /// Encoder parametreleri (T009 uyarlaması; profil değişimi).
    SetEncoderParams(EncoderParams),
    /// Giden zinciri değiştir (DSP/NS kipi değişimi; T008).
    ReplaceTxChain(Box<TxChain>),
    /// Gelen zinciri değiştir.
    ReplaceRxChain(Box<RxChain>),
    /// Jitter politikasını değiştir (T009).
    ReplaceJitterPolicy(Box<dyn JitterPolicy>),
    /// Pipeline thread'lerini durdur.
    Shutdown,
}

impl fmt::Debug for PipelineCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SetMuted(v) => f.debug_tuple("SetMuted").field(v).finish(),
            Self::SetDeafened(v) => f.debug_tuple("SetDeafened").field(v).finish(),
            Self::SetPtt(c) => f.debug_tuple("SetPtt").field(c).finish(),
            Self::PttGate(v) => f.debug_tuple("PttGate").field(v).finish(),
            Self::ReopenDevice(d) => f.debug_tuple("ReopenDevice").field(d).finish(),
            Self::SetEncoderParams(p) => f.debug_tuple("SetEncoderParams").field(p).finish(),
            Self::ReplaceTxChain(_) => f.write_str("ReplaceTxChain(..)"),
            Self::ReplaceRxChain(_) => f.write_str("ReplaceRxChain(..)"),
            Self::ReplaceJitterPolicy(_) => f.write_str("ReplaceJitterPolicy(..)"),
            Self::Shutdown => f.write_str("Shutdown"),
        }
    }
}

/// Pipeline'ın RT dışına geri gönderdiği, değiştirilmiş nesneler (orada düşürülür).
#[non_exhaustive]
pub enum Retired {
    /// Eski giden zincir.
    TxChain(Box<TxChain>),
    /// Eski gelen zincir.
    RxChain(Box<RxChain>),
    /// Eski jitter politikası.
    JitterPolicy(Box<dyn JitterPolicy>),
}

impl fmt::Debug for Retired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TxChain(_) => f.write_str("Retired::TxChain"),
            Self::RxChain(_) => f.write_str("Retired::RxChain"),
            Self::JitterPolicy(_) => f.write_str("Retired::JitterPolicy"),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// T008-B1b: stored names map to modes; anything unknown is `Light` (default).
    #[test]
    fn ns_mode_stored_names_fall_back_to_light() {
        assert_eq!(NsMode::default(), NsMode::Light);
        for (n, m) in [
            ("Raw", NsMode::Raw),
            ("Light", NsMode::Light),
            ("Strong", NsMode::Strong),
            ("High", NsMode::High),
            ("Ultra", NsMode::Light),
            ("strong", NsMode::Light),
            ("", NsMode::Light),
        ] {
            assert_eq!(NsMode::from_stored_name(n), m, "{n}");
            let known = matches!(n, "Raw" | "Light" | "Strong" | "High");
            assert_eq!(NsMode::from_known_stored_name(n).is_some(), known, "{n}");
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn ns_mode_deserialize_falls_back_to_light() {
        use serde::Deserialize;
        use serde::de::IntoDeserializer;
        use serde::de::value::Error;
        let s = |v: &str| {
            NsMode::deserialize(
                v.into_deserializer() as serde::de::value::StrDeserializer<'_, Error>
            )
        };
        assert_eq!(s("Strong").unwrap(), NsMode::Strong);
        assert_eq!(s("Raw").unwrap(), NsMode::Raw);
        assert_eq!(s("High").unwrap(), NsMode::High);
        assert_eq!(s("FutureMode").unwrap(), NsMode::Light);
        let n = NsMode::deserialize(IntoDeserializer::<Error>::into_deserializer(7u64));
        assert_eq!(n.unwrap(), NsMode::Light);
        let b = NsMode::deserialize(IntoDeserializer::<Error>::into_deserializer(true));
        assert_eq!(b.unwrap(), NsMode::Light);
    }

    struct Mul(f32, u32);
    impl TxStage for Mul {
        fn name(&self) -> &'static str {
            "mul"
        }
        fn latency_samples(&self) -> u32 {
            self.1
        }
        fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
            for s in block.as_mut_slice() {
                *s *= self.0;
            }
            StageStatus::Processed
        }
    }

    struct AddOne;
    impl NoiseSuppressor for AddOne {
        fn mode(&self) -> NsMode {
            NsMode::Light
        }
        fn latency_samples(&self) -> u32 {
            480
        }
        fn suppress(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
            for s in block.as_mut_slice() {
                *s += 1.0;
            }
            StageStatus::DeadlineFallback
        }
        fn reset(&mut self) {}
    }

    struct Bypass;
    impl RxStage for Bypass {
        fn name(&self) -> &'static str {
            "bypass"
        }
        fn process(&mut self, _block: &mut AudioFrame, _ctx: &RxContext) -> StageStatus {
            StageStatus::Bypassed
        }
    }

    #[test]
    fn tx_chain_runs_pre_ns_post_in_order() {
        let mut chain = TxChain::new();
        assert!(chain.pre_ns.push(Box::new(Mul(2.0, 10))).is_ok());
        chain.noise_suppressor = Some(Box::new(AddOne));
        assert!(chain.post_ns.push(Box::new(Mul(3.0, 5))).is_ok());
        let mut block = AudioFrame::silence(STAGE_BLOCK_SAMPLES).unwrap();
        block.as_mut_slice().fill(1.0);
        let report = chain.process(&mut block, &TxContext::default());
        // (1 × 2 + 1) × 3 = 9: sıra pre → NS → post.
        assert!(block.as_slice().iter().all(|s| *s == 9.0));
        assert_eq!(report.noise_suppressor, Some(StageStatus::DeadlineFallback));
        assert_eq!(report.fallbacks, 1);
        assert_eq!(report.bypassed, 0);
        assert_eq!(chain.latency_samples(), 10 + 480 + 5);
        chain.reset();
        assert!(format!("{chain:?}").contains("Light"));
    }

    #[test]
    fn empty_chains_are_passthrough() {
        let mut tx = TxChain::new();
        let mut rx = RxChain::new();
        let mut block = AudioFrame::silence(STAGE_BLOCK_SAMPLES).unwrap();
        block.as_mut_slice().fill(0.5);
        assert_eq!(
            tx.process(&mut block, &TxContext::default()),
            ChainReport::default()
        );
        assert_eq!(
            rx.process(&mut block, &RxContext::default()),
            ChainReport::default()
        );
        assert!(block.as_slice().iter().all(|s| *s == 0.5));
        assert_eq!(tx.latency_samples(), 0);
        assert_eq!(rx.latency_samples(), 0);
    }

    #[test]
    fn stage_list_is_bounded() {
        let mut rx = RxChain::new();
        for _ in 0..MAX_STAGES {
            assert!(rx.stages.push(Box::new(Bypass)).is_ok());
        }
        let rejected = rx.stages.push(Box::new(Bypass));
        assert!(rejected.is_err());
        assert_eq!(rx.stages.len(), MAX_STAGES);
        let mut block = AudioFrame::silence(STAGE_BLOCK_SAMPLES).unwrap();
        let report = rx.process(&mut block, &RxContext::default());
        assert_eq!(usize::from(report.bypassed), MAX_STAGES);
        rx.reset();
        assert_eq!(rx.stages.len(), MAX_STAGES);
        assert!(rx.stages.iter().all(|s| s.name() == "bypass"));
    }

    #[test]
    fn encoder_params_validation() {
        let ok = EncoderParams::default();
        assert!(ok.validate().is_ok());
        let low = EncoderParams {
            bitrate_bps: EncoderParams::MIN_BITRATE_BPS - 1,
            ..ok
        };
        assert_eq!(low.validate(), Err(CodecError::BitrateOutOfRange));
        let high = EncoderParams {
            bitrate_bps: EncoderParams::MAX_BITRATE_BPS + 1,
            ..ok
        };
        assert_eq!(high.validate(), Err(CodecError::BitrateOutOfRange));
        let plp = EncoderParams {
            packet_loss_perc: 101,
            ..ok
        };
        assert_eq!(plp.validate(), Err(CodecError::LossPercentOutOfRange));
        let fec0 = EncoderParams { fec: true, ..ok };
        assert_eq!(fec0.validate(), Err(CodecError::FecWithoutLossEstimate));
        let fec10 = EncoderParams {
            fec: true,
            packet_loss_perc: EncoderParams::RESILIENT_MIN_LOSS_PERC,
            ..ok
        };
        assert!(fec10.validate().is_ok());
    }

    #[test]
    fn frame_duration_and_ptt() {
        assert_eq!(FrameDuration::Ms10.samples(), 480);
        assert_eq!(FrameDuration::Ms20.samples(), 960);
        assert_eq!(FrameDuration::default().millis(), 20);
        let ptt = PttConfig {
            enabled: true,
            preroll_ms: 5_000,
            tail_ms: 60_000,
        }
        .clamped();
        assert_eq!(ptt.preroll_ms, PttConfig::MAX_PREROLL_MS);
        assert_eq!(ptt.tail_ms, PttConfig::MAX_TAIL_MS);
        assert!(ptt.enabled);
    }

    #[test]
    fn contract_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<PipelineCommand>();
        assert_send::<Retired>();
        assert_send::<TxChain>();
        assert_send::<RxChain>();
    }

    #[test]
    fn commands_debug_without_payloads() {
        let cmds = [
            PipelineCommand::SetMuted(true),
            PipelineCommand::ReplaceTxChain(Box::new(TxChain::new())),
            PipelineCommand::ReplaceRxChain(Box::new(RxChain::new())),
            PipelineCommand::Shutdown,
        ];
        let out = format!("{cmds:?}");
        assert!(out.contains("SetMuted(true)"));
        assert!(out.contains("ReplaceTxChain(..)"));
        let retired = Retired::RxChain(Box::new(RxChain::new()));
        assert_eq!(format!("{retired:?}"), "Retired::RxChain");
    }
}
