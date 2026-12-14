//! sonora HPF / NS / AGC2 motorları (48 kHz mono, 10 ms). Sahibi: T008 (kademe A).
//!
//! Her motor ayrı bir sonora örneğidir (yalnız ilgili alt modül açık): böylece NS motoru
//! nnnoiseless ile değiştirilebilir ve her aşamanın gecikmesi ayrı beyan edilir. İç işleme
//! hızı 48 kHz'dir (32 kHz'de üst bant atılır ve yeniden örnekleme eklenir).
//!
//! **Gecikmeler** (impuls/çapraz korelasyonla ölçülür ve testle sabitlenir,
//! `tests/latency.rs`): HPF 0 (IIR), NS [`SONORA_NS_LATENCY`], AGC2 [`SONORA_AGC2_LATENCY`].
//! AEC3 kademe B'dedir; burada kurulmaz.

use sonora::config::{
    AdaptiveDigital, GainController2, MaxProcessingRate, NoiseSuppression, NoiseSuppressionLevel,
    Pipeline,
};
use sonora::{AudioProcessing, Config, StreamConfig};
use sv_core::audio::SAMPLE_RATE_HZ;

use crate::chain::{BlockProcessor, flush_denormals};

/// sonora NS'in algoritmik gecikmesi (48 kHz örnek; ≈ 6,96 ms): NS örtüşmesi
/// (`FFT_SIZE − NS_FRAME_SIZE` = 96 örnek @16 kHz = 288 @48 kHz) + üç bant süzgeç bankası
/// analiz/sentez gecikmesi (46 örnek @48 kHz; impulsla ölçüldü). Ölçüm: `tests/latency.rs`.
pub const SONORA_NS_LATENCY: u32 = 334;

/// sonora AGC2'nin (yalnız AGC2 açık örnek) algoritmik gecikmesi. Ölçüm: `tests/latency.rs`.
pub const SONORA_AGC2_LATENCY: u32 = 0;

/// sonora NS düzeyi. dB değerleri sonora 0.3.0 `config.rs` belgesindeki hedef bastırmadır
/// (kaynak beyanı; ölçüm değil — sentetik ölçümler `tests/behavior.rs`, `dsp_eval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SonoraNsLevel {
    /// Düşük (≈6 dB hedef bastırma).
    Low,
    /// Orta (≈12 dB). `Hafif` varsayılanı.
    #[default]
    Moderate,
    /// Yüksek (≈18 dB).
    High,
    /// Çok yüksek (≈21 dB).
    VeryHigh,
}

impl From<SonoraNsLevel> for NoiseSuppressionLevel {
    fn from(l: SonoraNsLevel) -> Self {
        match l {
            SonoraNsLevel::Low => Self::Low,
            SonoraNsLevel::Moderate => Self::Moderate,
            SonoraNsLevel::High => Self::High,
            SonoraNsLevel::VeryHigh => Self::VeryHigh,
        }
    }
}

fn stream() -> StreamConfig {
    StreamConfig::new(SAMPLE_RATE_HZ, 1)
}

fn pipeline() -> Pipeline {
    Pipeline {
        maximum_internal_processing_rate: MaxProcessingRate::Rate48kHz,
        multi_channel_render: false,
        multi_channel_capture: false,
        ..Pipeline::default()
    }
}

fn build(config: Config) -> AudioProcessing {
    AudioProcessing::builder()
        .config(config)
        .capture_config(stream())
        .render_config(stream())
        .build()
}

fn run_apm(apm: &mut AudioProcessing, input: &[f32], output: &mut [f32]) -> bool {
    let src: [&[f32]; 1] = [input];
    let mut dst: [&mut [f32]; 1] = [output];
    apm.process_capture_f32(&src, &mut dst).is_ok()
}

/// WebRTC HPF'nin 48 kHz katsayıları (`modules/audio_processing/high_pass_filter.cc`;
/// sonora 0.3.0 `high_pass_filter.rs` portundan aynen; BSD-3-Clause, telif: The WebRTC
/// Project Authors ve sonora katkıcıları). Lisans metninin tamamı (sonora 0.3.0 `LICENSE`
/// dosyasının birebir kopyası): `licenses/third-party/sonora-webrtc-BSD-3-Clause.txt`.
/// Biçim: `[b0, b1, b2, a1, a2]`.
// Kaynaktaki basamaklarla aynen (f32'ye yuvarlanır); kaynakla karşılaştırma kolay olsun.
#[allow(clippy::excessive_precision)]
const HPF_48K: [[f32; 5]; 3] = [
    [
        0.921_379_016_356_416_8,
        -1.842_755_237_006_404_9,
        0.921_379_016_356_416_8,
        -1.960_450_006_107_897_1,
        0.961_186_297_907_966_7,
    ],
    [
        1.0,
        -1.999_978_907_843_208_2,
        1.0,
        -1.992_383_416_914_997_2,
        0.992_600_111_294_115_7,
    ],
    [
        1.0,
        -1.999_963_252_032_581,
        1.0,
        -1.998_357_034_014_523_6,
        0.998_492_849_180_519_8,
    ],
];

/// WebRTC yüksek geçiren süzgeci (≈80 Hz, 3 kademeli biquad), tam bant 48 kHz. DC'yi ve
/// uğultunun temel bileşenini zayıflatır. Gecikme 0.
///
/// sonora'nın süzgeciyle aynı katsayı ve doğrudan biçim I yapısıdır; tek fark, her bloktan
/// sonra `|durum| < 1e-20` değerlerinin sıfırlanmasıdır. Neden: çıplak süzgeçte sessizlikte
/// sönen IIR durumu subnormal bölgeye girip blok süresini ≈60 kat artırıyordu (ölçüm:
/// `tests/behavior.rs` `digital_silence_has_no_denormal_slowdown`, 3 µs → 186 µs);
/// yalnız HPF açık bir sonora örneği ise (FTZ/DAZ açar) üç bant süzgeç bankası nedeniyle
/// 46 örnek gecikme ekliyordu. Eşdeğerlik: `tests/latency.rs` `hpf_matches_sonora`.
#[derive(Debug, Clone, Default)]
pub struct SonoraHpf {
    /// Kademe başına `[x1, x2, y1, y2]`.
    state: [[f32; 4]; 3],
}

impl SonoraHpf {
    /// Kurar.
    pub fn new() -> Self {
        Self::default()
    }
}

impl BlockProcessor for SonoraHpf {
    fn name(&self) -> &'static str {
        "sonora-hpf"
    }

    fn latency_samples(&self) -> u32 {
        0
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        if input.len() != output.len() {
            return false;
        }
        output.copy_from_slice(input);
        for (c, st) in HPF_48K.iter().zip(self.state.iter_mut()) {
            let [b0, b1, b2, a1, a2] = *c;
            let [mut x1, mut x2, mut y1, mut y2] = *st;
            for v in output.iter_mut() {
                let x = *v;
                let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                x2 = x1;
                x1 = x;
                y2 = y1;
                y1 = y;
                *v = y;
            }
            *st = [x1, x2, y1, y2];
            let _ = flush_denormals(st);
        }
        let _ = flush_denormals(output);
        true
    }
}

/// sonora gürültü bastırıcı (yalnız NS açık örnek).
pub struct SonoraNs {
    apm: AudioProcessing,
}

impl core::fmt::Debug for SonoraNs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SonoraNs").finish_non_exhaustive()
    }
}

impl SonoraNs {
    /// Kurar (RT dışında).
    pub fn new(level: SonoraNsLevel) -> Self {
        let apm = build(Config {
            pipeline: pipeline(),
            noise_suppression: Some(NoiseSuppression {
                level: level.into(),
                ..NoiseSuppression::default()
            }),
            ..Config::default()
        });
        Self { apm }
    }
}

impl BlockProcessor for SonoraNs {
    fn name(&self) -> &'static str {
        "sonora-ns"
    }

    fn latency_samples(&self) -> u32 {
        SONORA_NS_LATENCY
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        run_apm(&mut self.apm, input, output)
    }
}

/// sonora AGC2 (adaptif dijital kazanç + iç limiter; yalnız AGC2 açık örnek).
pub struct SonoraAgc2 {
    apm: AudioProcessing,
}

impl core::fmt::Debug for SonoraAgc2 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SonoraAgc2").finish_non_exhaustive()
    }
}

impl SonoraAgc2 {
    /// Kurar (RT dışında). Ayarlar WebRTC varsayılanlarıdır (baş boşluğu 5 dB, en çok 50 dB
    /// kazanç, 6 dB/s değişim, çıkış gürültüsü ≤ −50 dBFS).
    pub fn new() -> Self {
        let apm = build(Config {
            pipeline: pipeline(),
            gain_controller2: Some(GainController2 {
                adaptive_digital: Some(AdaptiveDigital::default()),
                ..GainController2::default()
            }),
            ..Config::default()
        });
        Self { apm }
    }
}

impl Default for SonoraAgc2 {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockProcessor for SonoraAgc2 {
    fn name(&self) -> &'static str {
        "sonora-agc2"
    }

    fn latency_samples(&self) -> u32 {
        SONORA_AGC2_LATENCY
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        run_apm(&mut self.apm, input, output)
    }
}
