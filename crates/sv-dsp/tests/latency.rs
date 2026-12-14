//! Gecikme beyanlarının ölçümle sabitlenmesi (T005-D7 devir eki): her motorun
//! `latency_samples()` değeri impuls ya da çapraz korelasyonla ölçülen gecikmeye eşittir.
//! Yanlış beyan, susturma öncesi sesi açılıştan sonra gönderir (pipeline beyan kadar tutar).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

mod common;

use common::run_chain;
use common::synth::{Rng, best_lag};
use sv_core::pipeline::NsMode;
use sv_dsp::chain::{BlockProcessor, DspConfig, DspControl, NsEngineKind, build_tx_chain};
#[cfg(feature = "eval-engines")]
use sv_dsp::nnnoise::{NNNOISE_LATENCY, NnnoiseNs};
use sv_dsp::sonora_stage::{
    SONORA_AGC2_LATENCY, SONORA_NS_LATENCY, SonoraAgc2, SonoraHpf, SonoraNs, SonoraNsLevel,
};

/// Durağan olmayan geniş bantlı sınama sinyali: 100 ms gürültü patlaması / 200 ms neredeyse
/// sessizlik (NS patlamaları konuşma gibi geçirir; doğrusal olmayan motorlarda gecikme
/// çapraz korelasyonla ölçülür).
fn bursts(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    (0..n)
        .map(|i| {
            let r = rng.bipolar();
            if (i / 4_800) % 3 == 0 {
                r * 0.25
            } else {
                r * 0.000_5
            }
        })
        .collect()
}

fn run_proc(p: &mut dyn BlockProcessor, x: &[f32]) -> Vec<f32> {
    let mut y = vec![0.0f32; x.len()];
    for (i, o) in x.chunks(480).zip(y.chunks_mut(480)) {
        if i.len() == 480 {
            assert!(p.process(i, o));
        }
    }
    y
}

fn measured(p: &mut dyn BlockProcessor) -> (usize, f64) {
    let x = bursts(4 * 48_000, 11);
    let y = run_proc(p, &x);
    best_lag(&x, &y, 2_000, 48_000)
}

#[test]
fn hpf_has_zero_latency_impulse() {
    let mut h = SonoraHpf::new();
    assert_eq!(h.latency_samples(), 0);
    let mut x = vec![0.0f32; 9_600];
    x[4_800 + 17] = 0.5;
    let y = run_proc(&mut h, &x);
    let peak = (0..y.len()).max_by(|a, b| y[*a].abs().total_cmp(&y[*b].abs()));
    assert_eq!(peak, Some(4_800 + 17));
}

/// `hpf_matches_sonora` için izin verilen en büyük örnek farkı: donanım FMA'sı derlemede
/// kullanılmayan hedeflerde (FMA'sız x86_64 vb.) iki süzgeç aynı işlemleri aynı sırayla
/// yapar; ölçülen fark 0.
#[cfg(not(any(target_arch = "aarch64", target_feature = "fma")))]
const HPF_MAX_ERR: f32 = 1e-4;
/// Donanım FMA'sının yerel olduğu hedefler (aarch64 her zaman; x86_64 `+fma` ile): sonora
/// bu hedeflerde çarp-topla adımlarını tek yuvarlamalı FMA ile yapar, bizim süzgecimiz
/// yapmaz; iki ayrı yuvarlama dizisi birikir. Apple M1 CI runner'ında (macos-15-arm64,
/// 2026-12-14) fark 1.0166e-4 çıktı; gözden geçiren x86_64'te `-C target-feature=+fma`
/// ile tam olarak 1.0165572e-4'ü yeniden üretti. f64 referansa karşı ikisi de 8.4e-5 içinde
/// (biri diğerinden "yanlış" değil). Sınır yalnız bu hedeflerde gevşek; diğerlerinde aynı.
#[cfg(any(target_arch = "aarch64", target_feature = "fma"))]
const HPF_MAX_ERR: f32 = 3e-4;

/// Kendi HPF'miz sonora'nın süzgeciyle (aynı katsayılar) sayısal olarak eşdeğer.
#[test]
fn hpf_matches_sonora() {
    let x = bursts(48_000, 5);
    let mut ours = SonoraHpf::new();
    let y = run_proc(&mut ours, &x);
    let mut theirs = sonora::high_pass_filter::HighPassFilter::new(48_000, 1);
    let mut buf = vec![vec![0.0f32; 480]];
    let mut max_err = 0.0f32;
    for (i, chunk) in x.chunks(480).enumerate() {
        buf[0].copy_from_slice(chunk);
        theirs.process_channels(&mut buf);
        for (a, b) in buf[0].iter().zip(&y[i * 480..(i + 1) * 480]) {
            max_err = max_err.max((a - b).abs());
        }
    }
    // FMA/yuvarlama farkı ve bizim denormal süpürmemiz dışında aynı.
    assert!(max_err < HPF_MAX_ERR, "en büyük fark {max_err}");
}

#[test]
fn sonora_ns_latency_matches_declaration() {
    let mut ns = SonoraNs::new(SonoraNsLevel::Moderate);
    assert_eq!(ns.latency_samples(), SONORA_NS_LATENCY);
    let (lag, r) = measured(&mut ns);
    assert!(r > 0.8, "korelasyon zayıf: {r}");
    assert!(
        lag.abs_diff(SONORA_NS_LATENCY as usize) <= 2,
        "ölçülen {lag}, beyan {SONORA_NS_LATENCY}"
    );
}

#[cfg(feature = "eval-engines")]
#[test]
fn nnnoiseless_latency_matches_declaration() {
    let mut ns = NnnoiseNs::new();
    assert_eq!(ns.latency_samples(), NNNOISE_LATENCY);
    let (lag, r) = measured(&mut ns);
    assert!(r > 0.4, "korelasyon zayıf: {r}");
    assert!(
        lag.abs_diff(NNNOISE_LATENCY as usize) <= 2,
        "ölçülen {lag}, beyan {NNNOISE_LATENCY}"
    );
}

#[test]
fn agc2_latency_matches_declaration() {
    let mut agc = SonoraAgc2::new();
    assert_eq!(agc.latency_samples(), SONORA_AGC2_LATENCY);
    let (lag, r) = measured(&mut agc);
    assert!(r > 0.9, "korelasyon zayıf: {r}");
    assert_eq!(lag, SONORA_AGC2_LATENCY as usize);
}

/// `Ham` kipte zincir saf gecikmedir: impuls tam `latency_samples()` sonra, aynı genlikle çıkar.
#[test]
fn raw_chain_impulse_lands_at_declared_latency() {
    for &engine in NsEngineKind::AVAILABLE {
        let control = DspControl::new(NsMode::Raw);
        let cfg = DspConfig {
            engine,
            ..DspConfig::default()
        };
        let mut chain = build_tx_chain(&cfg, &control).unwrap();
        let mut x = vec![0.0f32; 48_000];
        x[24_000 + 5] = 0.5;
        let y = run_chain(&mut chain, &x, false);
        let d = chain.latency_samples() as usize;
        assert_eq!(y[24_000 + 5 + d], 0.5, "{engine:?}");
        assert_eq!(
            y.iter().filter(|s| **s != 0.0).count(),
            1,
            "{engine:?}: Ham saf gecikme olmalı"
        );
    }
}

/// `Hafif` kipte tüm zincirin (NS + AGC2 + limiter) ölçülen gecikmesi beyana eşittir.
#[test]
fn light_chain_latency_matches_declaration() {
    for &engine in NsEngineKind::AVAILABLE {
        let control = DspControl::new(NsMode::Light);
        let cfg = DspConfig {
            engine,
            ..DspConfig::default()
        };
        let mut chain = build_tx_chain(&cfg, &control).unwrap();
        let x = bursts(4 * 48_000, 23);
        let y = run_chain(&mut chain, &x, false);
        let (lag, r) = best_lag(&x, &y, 2_000, 48_000);
        let d = chain.latency_samples() as usize;
        assert!(r > 0.4, "{engine:?}: korelasyon zayıf {r}");
        assert!(lag.abs_diff(d) <= 2, "{engine:?}: ölçülen {lag}, beyan {d}");
    }
}
