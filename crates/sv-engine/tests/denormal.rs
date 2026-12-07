//! Denormal (subnormal) yavaşlaması (REVIEW T005-N1): eş sayısal sessizlik gönderince Opus
//! çözücü tam sıfır yerine ≈1e-34 düzeyinde değerler üretir; bunlar RX resampler'ında
//! (rubato sinc) subnormal ara değerlere döner ve x86'da işlem başına yüzlerce çevrim
//! cezası doğurur. Düzeltme: [`sv_engine::pipeline::flush_denormals`] (|x| < 1e-20 → 0).
//!
//! Yöntem: aynı sim (gerçek TX → Opus → bağ → jitter → gerçek çözücü → RX) bir kez sinüs,
//! bir kez sessizlik yakalamasıyla sürülür; yalnız `RxCore::produce` çağrısı ölçülür
//! (blok üretilen çağrılar). Medyanlar oranlanır: derleme kipine duyarsız. Sınır 3×.
//!
//! Bu ikili `AllocDisabler` kurmaz (süre ölçümü için `Instant`; sıcak yol testleri ayrı).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

mod common;

use std::sync::atomic::Ordering;
use std::time::Instant;

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_engine::pipeline::{DENORMAL_FLUSH_THRESHOLD, flush_denormals};

fn sim(signal: FakeSignal, seconds: u32) -> SimCall {
    SimCall::new(SimConfig {
        signal,
        tap_seconds: seconds,
        ..SimConfig::default()
    })
}

/// Bir sim adımı (10 ms; `SimCall::step` ile aynı sıra); `produce` blok ürettiyse süresi (ns).
fn timed_step(s: &mut SimCall) -> Option<u64> {
    s.cap.run_period();
    if s.tx_wake.take() {
        let _ = s.tx.process(&mut s.tx_io, &mut s.tx_state, &s.metrics);
    }
    s.now_us += 10_000;
    s.clock.store(s.now_us, Ordering::Release);
    s.ren.run_period(s.now_us * 10);
    let _ = s.rx.drain_network(&mut s.rx_io, &s.metrics, s.now_us);
    if !s.rx_wake.take() {
        return None;
    }
    let t0 = Instant::now();
    let blocks =
        s.rx.produce(&mut s.rx_io, &s.rx_state, &s.metrics, s.now_us);
    let dt = t0.elapsed();
    (blocks > 0).then(|| u64::try_from(dt.as_nanos()).unwrap_or(u64::MAX))
}

/// İki sim (sinüs, sessizlik) **dönüşümlü** adımlanır: yük ve frekans ölçekleme ikisini aynı
/// anda etkiler. `produce` sürelerini ve sessizlik çıkışının en büyük mutlak değerini döndürür.
fn produce_times(warmup: usize, steps: usize) -> (Vec<u64>, Vec<u64>, f32) {
    let secs = ((warmup + steps) / 100 + 2) as u32;
    let mut sine = sim(
        FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        secs,
    );
    let mut silence = sim(FakeSignal::Silence, secs);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for k in 0..warmup + steps {
        let ta = timed_step(&mut sine);
        let tb = timed_step(&mut silence);
        if k >= warmup {
            a.extend(ta);
            b.extend(tb);
        }
    }
    let out = silence.drain_tap();
    let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
    (a, b, peak)
}

fn median(mut v: Vec<u64>) -> u64 {
    assert!(!v.is_empty());
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
fn flush_denormals_zeroes_only_tiny_values() {
    let tiny = f32::MIN_POSITIVE / 4.0; // subnormal
    assert!(tiny.is_subnormal());
    let mut x = [
        1.0e-34f32, -2.0e-34, tiny, -tiny, 0.0, -0.0, 9.0e-21, 1.1e-20, -1.1e-20, 0.25, -1.0,
    ];
    let n = flush_denormals(&mut x);
    assert_eq!(n, 7, "{x:?}");
    assert_eq!(&x[..7], &[0.0; 7]);
    assert!(x[..7].iter().all(|v| v.to_bits() == 0), "+0.0 olmalı");
    assert_eq!(&x[7..], &[1.1e-20, -1.1e-20, 0.25, -1.0]);
    assert!((DENORMAL_FLUSH_THRESHOLD - 1.0e-20).abs() < 1.0e-30);
    // NaN dokunulmaz (karşılaştırma yanlış): süpürme değeri gizlemez.
    let mut nan = [f32::NAN];
    assert_eq!(flush_denormals(&mut nan), 0);
    assert!(nan[0].is_nan());
}

/// Sessizlik akışında RX üretimi sinüs akışının en çok 3 katı sürer (düzeltmeden önce
/// release'de ≈ 19×, debug'da ≈ 1,6×). Debug'da optimize edilmemiş rubato maliyeti
/// baskındır ve denormal cezası oranı yalnız ≈ 1,6× yapar; orada sınır 1,3× (düzeltmeden sonra
/// ≈ 1,0×) ki test debug'da da dişli olsun.
#[test]
fn silent_peer_does_not_slow_rx_down() {
    let (sine_all, silence_all, silence_peak) = produce_times(100, 400);
    let n_sine = sine_all.len();
    let n_sil = silence_all.len();
    let sine = median(sine_all);
    let silence = median(silence_all);
    let ratio = silence as f64 / sine.max(1) as f64;
    let limit = if cfg!(debug_assertions) { 1.3 } else { 3.0 };
    eprintln!(
        "produce medyan: sinüs {:.1} µs (n={n_sine}), sessizlik {:.1} µs (n={n_sil}), oran {ratio:.2} (sınır {limit}); sessizlik tepe {silence_peak:e}",
        sine as f64 / 1000.0,
        silence as f64 / 1000.0,
    );
    assert!(n_sine > 200 && n_sil > 200, "{n_sine} {n_sil}");
    assert!(
        ratio <= limit,
        "sessizlik RX'i yavaşlatıyor: oran {ratio:.2} > {limit} (sinüs {sine} ns, sessizlik {silence} ns)"
    );
}
