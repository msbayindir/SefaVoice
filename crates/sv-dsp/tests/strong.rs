//! `Güçlü` engine (T008-B1a) behaviour on **synthetic** signals (not speech, not recorded
//! clicks; real listening is T008-GC). Measured values are printed (`--nocapture`); the
//! thresholds below are justified next to each assert.
//!
//! Comparisons are made with AGC2 off (NS + limiter only), so the numbers show the NS/gate
//! difference and not AGC2's adaptation to different noise levels.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp,
    clippy::cast_precision_loss
)]

mod common;

use std::time::Instant;

use common::run_chain;
use common::synth::{
    Rng, SR, WordStart, add, best_lag, hum, masked_dbfs, percentile, pink, speech_like, white,
    word_starts,
};
use sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper;
use sv_core::audio::BLOCK_10MS;
use sv_core::pipeline::{NoiseSuppressor, NsMode, TxStage};
use sv_dsp::chain::{
    BlockProcessor, DspConfig, DspControl, Moded, NsEngineKind, SonoraSwitch, build_tx_chain,
};
use sv_dsp::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf, SonoraNs, SonoraNsLevel};
use sv_dsp::strong::{
    EXPANDER_FLOOR_DB, EXPANDER_FLOOR_GAIN, HOLD_SAMPLES, RELEASE_SAMPLES, STRONG_NS_LATENCY,
    StrongNs, StrongParams, VAD_INPUT_SCALE, VAD_OPEN_PROBABILITY,
};

const WARM: usize = 2 * 48_000;
/// Latency of `Hafif`/NS `VeryHigh` (the reference every comparison is aligned to).
const D: usize = SONORA_NS_LATENCY as usize;
/// Latency of the shipped strong engine (NS + 480 samples of look-ahead).
const DS: usize = STRONG_NS_LATENCY as usize;

/// Shifts an output with latency `lat` so that it lines up with the `D`-latency reference
/// (drops `lat − D` leading samples, pads the end with zeros; same length).
fn align(y: Vec<f32>, lat: usize) -> Vec<f32> {
    let mut v = y[lat - D..].to_vec();
    v.resize(y.len(), 0.0);
    v
}

/// Output of a full TX chain (input guard → NS → limiter; AGC off).
fn run(engine: NsEngineKind, level: SonoraNsLevel, x: &[f32]) -> Vec<f32> {
    let control = DspControl::new(NsMode::Light);
    let cfg = DspConfig {
        engine,
        sonora_level: level,
        agc: false,
        ..DspConfig::default()
    };
    let mut c = build_tx_chain(&cfg, &control).unwrap();
    let l = c.latency_samples() as usize;
    let want = if engine == NsEngineKind::SonoraStrong {
        DS
    } else {
        D
    };
    assert_eq!(l, want);
    align(run_chain(&mut c, x, false), l)
}

fn hafif(x: &[f32]) -> Vec<f32> {
    run(NsEngineKind::Sonora, SonoraNsLevel::Moderate, x)
}

fn strong(x: &[f32]) -> Vec<f32> {
    run(NsEngineKind::SonoraStrong, SonoraNsLevel::Moderate, x)
}

/// sonora NS VeryHigh without the gate (isolates the gate's own effect).
fn very_high(x: &[f32]) -> Vec<f32> {
    run(NsEngineKind::Sonora, SonoraNsLevel::VeryHigh, x)
}

/// Energy (dB, mean square) of `y[a..a + len]`.
fn win_db(y: &[f32], a: usize, len: usize) -> f32 {
    let e: f64 = y[a..a + len]
        .iter()
        .map(|s| f64::from(*s) * f64::from(*s))
        .sum::<f64>()
        / len as f64;
    (10.0 * e.max(1e-20).log10()) as f32
}

/// Runs a bare engine block by block; returns the output **aligned to `D`** ([`align`]) and
/// the gate gain at the end of each block (decision time = input block).
fn run_strong_direct(s: &mut StrongNs, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let l = s.latency_samples() as usize;
    let (y, g) = run_strong_raw(s, x);
    (align(y, l), g)
}

/// As [`run_strong_direct`], output not aligned (its own latency).
fn run_strong_raw(s: &mut StrongNs, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mut y = vec![0.0f32; x.len()];
    let mut g = Vec::with_capacity(x.len() / BLOCK_10MS);
    for (i, o) in x.chunks(BLOCK_10MS).zip(y.chunks_mut(BLOCK_10MS)) {
        if i.len() == BLOCK_10MS {
            assert!(s.process(i, o));
            g.push(s.expander().gain());
        }
    }
    (y, g)
}

/// Inactive runs of at least `min` samples (after `from`): `(start, end)` in input samples.
fn inactive_runs(active: &[bool], from: usize, min: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, a) in active.iter().enumerate().skip(from) {
        match (start, *a) {
            (None, false) => start = Some(i),
            (Some(s), true) => {
                if i - s >= min {
                    out.push((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Keyboard/mouse-like click: two short broadband transients ("press" and a weaker
/// "release" 4 ms later), each decaying with τ = 1 ms; 8 ms in total. Peak ≈ `amp`.
const CLICK_LEN: usize = 384;

fn add_click(x: &mut [f32], at: usize, amp: f32, seed: u64) {
    let mut r = Rng::new(seed);
    for i in 0..CLICK_LEN {
        let t1 = (-(i as f32) / 48.0).exp();
        let t2 = if i >= 192 {
            0.6 * (-((i - 192) as f32) / 48.0).exp()
        } else {
            0.0
        };
        x[at + i] += amp * r.bipolar() * (t1 + t2);
    }
}

/// Click window in the output: the click itself plus 12 ms of tail.
const CLICK_WIN: usize = CLICK_LEN + 576;

struct ClickScene {
    x: Vec<f32>,
    pause_clicks: Vec<usize>,
    speech_clicks: Vec<usize>,
}

/// Speech-like signal (−23 dBFS) + noise; clicks (peak `amp`) 450 ms into every pause
/// (≥ 0,5 s) and/or in the middle of every talk spurt.
fn click_scene(noise: &[f32], amp: f32, in_pauses: bool, in_speech: bool) -> ClickScene {
    let n = noise.len();
    let sp = speech_like(n, 7, -23.0);
    let mut x = add(&sp.x, noise);
    let mut pause_clicks = Vec::new();
    let mut speech_clicks = Vec::new();
    for (k, (s, e)) in inactive_runs(&sp.active, WARM, 24_000)
        .into_iter()
        .enumerate()
    {
        let at = s + 21_600; // 450 ms after the last active sample
        if in_pauses && at + CLICK_WIN + 4_800 < e {
            add_click(&mut x, at, amp, 100 + k as u64);
            pause_clicks.push(at);
        }
        // Inside the following talk spurt (≈ 0,6 s after its start): the first sample from
        // there on whose whole click window is active (not a syllable valley).
        let mid = (e + 28_800..e + 48_000)
            .find(|&i| i + CLICK_WIN < n && sp.active[i..i + CLICK_WIN].iter().all(|a| *a));
        if let Some(mid) = mid.filter(|_| in_speech) {
            add_click(&mut x, mid, amp, 500 + k as u64);
            speech_clicks.push(mid);
        }
    }
    ClickScene {
        x,
        pause_clicks,
        speech_clicks,
    }
}

/// Per-click attenuation of `b` relative to `a` (dB; positive = `b` quieter).
fn click_attenuation(a: &[f32], b: &[f32], clicks: &[usize]) -> Vec<f32> {
    clicks
        .iter()
        .map(|c| win_db(a, c + D, CLICK_WIN) - win_db(b, c + D, CLICK_WIN))
        .collect()
}

fn stats(v: &[f32]) -> (f32, f32, f32) {
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    (s[0], s[s.len() / 2], s[s.len() - 1])
}

/// (a) Clicks in pauses are attenuated by at least the designed amount relative to
/// `Hafif`. Designed: the gate is at the floor (−24 dB) 450 ms after the last word
/// (hold 200 ms + release 150 ms), and NS VeryHigh does not boost anything, so every click
/// must be ≥ |floor| − 0.5 dB quieter than in `Hafif` (0.5 dB: the NS levels treat the
/// click's own spectrum slightly differently; measured values are printed).
#[test]
fn strong_attenuates_clicks_in_pauses() {
    let n = 20 * 48_000;
    for (name, noise) in [
        ("pink -50", pink(n, 9, -50.0)),
        ("white -45", white(n, 8, -45.0)),
        ("pink -60", pink(n, 10, -60.0)),
    ] {
        for amp in [0.3f32, 0.05] {
            let sc = click_scene(&noise, amp, true, false);
            assert!(sc.pause_clicks.len() >= 8, "{}", sc.pause_clicks.len());
            let h = hafif(&sc.x);
            let s = strong(&sc.x);
            let v = very_high(&sc.x);
            let att = click_attenuation(&h, &s, &sc.pause_clicks);
            let att_vh = click_attenuation(&h, &v, &sc.pause_clicks);
            let (min, med, max) = stats(&att);
            let (vmin, vmed, vmax) = stats(&att_vh);
            println!(
                "pause clicks, {name}, peak {amp}: {} clicks; Strong vs Hafif min/median/max \
                 {min:.1}/{med:.1}/{max:.1} dB (VeryHigh alone vs Hafif {vmin:.1}/{vmed:.1}/\
                 {vmax:.1} dB)",
                att.len()
            );
            assert!(
                min >= -EXPANDER_FLOOR_DB - 0.5,
                "{name}/{amp}: weakest click attenuation {min:.1} dB"
            );
        }
    }
}

/// (b) Clicks DURING speech are not removed (the gate is open by design). Measured and
/// printed; asserted only that the strong engine does not make them louder and that the
/// attenuation stays far below the pause-click attenuation (so nobody mistakes this for a
/// click remover).
#[test]
fn strong_does_not_claim_to_remove_clicks_during_speech() {
    let n = 20 * 48_000;
    let noise = pink(n, 9, -50.0);
    for amp in [0.3f32, 0.05] {
        let sc = click_scene(&noise, amp, false, true);
        assert!(sc.speech_clicks.len() >= 8);
        let h = hafif(&sc.x);
        let s = strong(&sc.x);
        let att = click_attenuation(&h, &s, &sc.speech_clicks);
        let (min, med, max) = stats(&att);
        // Click energy relative to the speech around it (input), to show how prominent it is.
        let clean = speech_like(n, 7, -23.0);
        let ratio: Vec<f32> = sc
            .speech_clicks
            .iter()
            .map(|c| win_db(&sc.x, *c, CLICK_WIN) - win_db(&clean.x, *c, CLICK_WIN))
            .collect();
        let (_, rmed, _) = stats(&ratio);
        println!(
            "speech clicks, peak {amp}: {} clicks; Strong vs Hafif min/median/max \
             {min:.1}/{med:.1}/{max:.1} dB (click window vs speech alone: +{rmed:.1} dB)",
            att.len()
        );
        assert!(min >= -1.0, "louder than Hafif: {min:.1} dB");
        assert!(max < 6.0, "unexpectedly removed during speech: {max:.1} dB");
    }
}

/// (d) No pumping beyond the designed floor.
/// 1. Steady noise only: the gate never opens after warm-up (VAD below the open threshold),
///    so the gate adds no level fluctuation: the 100 ms level spread equals that of NS
///    VeryHigh without the gate (±0.5 dB). The VeryHigh NS itself fluctuates more than
///    `Hafif` at its much lower residual level (printed; musical-noise/colour risk, T008-GC).
/// 2. Speech + steady noise: inside each pause the gate closes once and does not re-open
///    (gain never rises between the end of a talk spurt and the next onset), and the
///    settled pause level is |floor| + the VeryHigh/Moderate difference below `Hafif`,
///    i.e. the swing is exactly the designed one.
#[test]
fn strong_does_not_pump_in_steady_noise() {
    let n = 12 * 48_000;
    for (name, noise) in [
        ("white -45", white(n, 8, -45.0)),
        ("pink -45", pink(n, 9, -45.0)),
        ("pink -35", pink(n, 11, -35.0)),
        ("pink -60", pink(n, 10, -60.0)),
    ] {
        let mut st = StrongNs::new();
        let (ys, g) = run_strong_direct(&mut st, &noise);
        let opened = g[WARM / BLOCK_10MS..]
            .iter()
            .filter(|v| **v > EXPANDER_FLOOR_GAIN)
            .count();
        let h = hafif(&noise);
        let v = very_high(&noise);
        let spread = |y: &[f32]| {
            let lv: Vec<f32> = (WARM..n - 4_800)
                .step_by(4_800)
                .map(|a| win_db(y, a, 4_800))
                .collect();
            lv.iter().copied().fold(f32::MIN, f32::max)
                - lv.iter().copied().fold(f32::MAX, f32::min)
        };
        // The direct engine output vs the chain output: same NS, limiter is transparent here.
        let (ss, hs, vs) = (spread(&ys), spread(&h), spread(&v));
        println!(
            "noise only {name}: gate open in {opened} blocks after warm-up; 100 ms level \
             spread Strong {ss:.2} dB, VeryHigh alone {vs:.2} dB, Hafif {hs:.2} dB; level \
             Strong {:.1}, VeryHigh {:.1}, Hafif {:.1} dBFS",
            win_db(&ys, WARM, n - WARM),
            win_db(&v, WARM, n - WARM),
            win_db(&h, WARM, n - WARM)
        );
        assert_eq!(opened, 0, "{name}: gate opened on noise");
        assert!(
            (ss - vs).abs() <= 0.5,
            "{name}: spread {ss:.2} vs VeryHigh {vs:.2}"
        );
    }

    let sp = speech_like(n, 7, -23.0);
    for (name, noise) in [
        ("pink -45", pink(n, 9, -45.0)),
        ("white -45", white(n, 8, -45.0)),
    ] {
        let x = add(&sp.x, &noise);
        let mut st = StrongNs::new();
        let (ys, g) = run_strong_direct(&mut st, &x);
        let h = hafif(&x);
        let v = very_high(&x);
        let mut reopen = 0usize;
        let mut settled = Vec::new();
        for (s, e) in inactive_runs(&sp.active, WARM, 24_000) {
            // Blocks strictly inside the pause (VAD look-ahead: stop 2 blocks before the
            // next onset).
            let (b0, b1) = (s / BLOCK_10MS + 1, e / BLOCK_10MS - 2);
            reopen += g[b0..b1].windows(2).filter(|w| w[1] > w[0]).count();
            // Settled region: last 100 ms before the next onset (output time).
            let a = e - 7_200 + D;
            settled.push((
                win_db(&h, a, 4_800) - win_db(&ys, a, 4_800),
                win_db(&h, a, 4_800) - win_db(&v, a, 4_800),
            ));
        }
        let gap: Vec<f32> = settled.iter().map(|p| p.0).collect();
        let vh: Vec<f32> = settled.iter().map(|p| p.1).collect();
        let (gmin, gmed, gmax) = stats(&gap);
        let (_, vmed, _) = stats(&vh);
        println!(
            "speech + {name}: gain rises inside pauses {reopen}; settled pause level below \
             Hafif min/median/max {gmin:.1}/{gmed:.1}/{gmax:.1} dB (VeryHigh alone \
             {vmed:.1} dB, floor {:.0} dB)",
            -EXPANDER_FLOOR_DB
        );
        assert_eq!(reopen, 0, "{name}: gate re-opened inside a pause");
        // Swing = designed floor (+ NS difference) within 1,5 dB (noise estimate jitter).
        assert!(
            (gmed - vmed - (-EXPANDER_FLOOR_DB)).abs() <= 1.5,
            "{name}: pause level {gmed:.1} dB, expected {:.1}",
            vmed - EXPANDER_FLOOR_DB
        );
    }
}

/// (d, product chain) With AGC2 after the gate (the product order) the AGC must not pump
/// the gated pauses up or down from one pause to the next. Metric: the **settled** pause
/// level (last 100 ms before the next word, after hold + release) of every pause; its
/// spread across pauses ≤ 3 dB (the `Hafif` bound in `behavior.rs`). The level drop inside
/// a pause (hold → release → floor) is the designed gate swing and is excluded (it is
/// tested in `strong_does_not_pump_in_steady_noise`). Speech level within 3 dB of
/// `Hafif` + AGC2.
#[test]
fn strong_with_agc_does_not_pump() {
    let n = 12 * 48_000;
    for (speech_db, noise_db) in [(-23.0f32, -45.0f32), (-23.0, -35.0), (-40.0, -55.0)] {
        let sp = speech_like(n, 5, speech_db);
        let x = add(&sp.x, &pink(n, 6, noise_db));
        let mut out = Vec::new();
        for engine in [NsEngineKind::Sonora, NsEngineKind::SonoraStrong] {
            let control = DspControl::new(NsMode::Light);
            let cfg = DspConfig {
                engine,
                ..DspConfig::default()
            };
            let mut c = build_tx_chain(&cfg, &control).unwrap();
            let y = run_chain(&mut c, &x, false);
            let settled: Vec<f32> = inactive_runs(&sp.active, WARM, 24_000)
                .iter()
                .map(|r| win_db(&y, r.1 - 7_200 + D, 4_800))
                .collect();
            let (mn, md, mx) = stats(&settled);
            let speech = masked_dbfs(&y, &sp.active, true, D, WARM);
            out.push((mx - mn, md, speech));
        }
        let (h, s) = (out[0], out[1]);
        println!(
            "with AGC2, speech {speech_db} / pink {noise_db}: settled pause level spread / \
             median / speech: Hafif {:.1} dB / {:.1} / {:.1} dBFS, Strong {:.1} dB / {:.1} / \
             {:.1} dBFS",
            h.0, h.1, h.2, s.0, s.1, s.2
        );
        assert!(
            s.0 <= 3.0,
            "{speech_db}/{noise_db}: settled spread {:.1}",
            s.0
        );
        assert!(
            (s.2 - h.2).abs() <= 3.0,
            "{speech_db}/{noise_db}: speech {s:?} vs {h:?}"
        );
    }
}

/// (e) Latency: declared = sonora NS latency + 480 samples of look-ahead (fix round 1,
/// variant G), and measured equals it. Measured with the
/// same broadband burst signal as `tests/latency.rs` (the RNN VAD does not take noise
/// bursts for speech, so the gate gain is constant and the engine is linear enough for a
/// sharp cross-correlation peak), and with the gate forced open by speech (an impulse
/// riding on a sustained vowel lands at the declared latency).
#[test]
fn strong_latency_is_sonora_ns_plus_lookahead() {
    assert_eq!(STRONG_NS_LATENCY, SONORA_NS_LATENCY + 480);
    let mut s = StrongNs::new();
    assert_eq!(s.latency_samples(), STRONG_NS_LATENCY);
    let mut r = Rng::new(11);
    let x: Vec<f32> = (0..4 * 48_000)
        .map(|i| {
            let v = r.bipolar();
            if (i / 4_800) % 3 == 0 {
                v * 0.25
            } else {
                v * 0.000_5
            }
        })
        .collect();
    let (y, g) = run_strong_raw(&mut s, &x);
    let (lag, corr) = best_lag(&x, &y, 2_000, 48_000);
    let gate_const = g[100..].iter().all(|v| *v == g[100]);
    println!(
        "strong engine, bursts: measured lag {lag}, r {corr:.3}, declared {STRONG_NS_LATENCY}, \
         gate gain constant {gate_const}"
    );
    assert!(corr > 0.8, "weak correlation {corr}");
    assert!(lag.abs_diff(DS) <= 2, "measured {lag}, declared {DS}");

    // Gate open: a small click on top of a long vowel (open gate, gain 1). The difference
    // between the output with and without the click peaks at the declared latency.
    let n = 3 * 48_000;
    let (vow, ons) = word_starts(n + WARM, 5, -20.0, WordStart::Vowel { attack: 240 }, &[0]);
    let base: Vec<f32> = vow[ons[0] - 48_000..ons[0] - 48_000 + n].to_vec();
    let at = 48_000 + 9_600; // 200 ms into the vowel
    let mut with = base.clone();
    with[at] += 0.5;
    let (y0, g0) = run_strong_raw(&mut StrongNs::new(), &base);
    let (y1, _) = run_strong_raw(&mut StrongNs::new(), &with);
    assert_eq!(g0[at / BLOCK_10MS], 1.0, "gate not open on the vowel");
    let peak = (0..n)
        .max_by(|a, b| (y1[*a] - y0[*a]).abs().total_cmp(&(y1[*b] - y0[*b]).abs()))
        .unwrap();
    println!(
        "strong engine, gate open: impulse peak at +{} samples",
        peak - at
    );
    assert!((peak - at).abs_diff(DS) <= 2, "impulse at +{}", peak - at);
    // Through the chain wrapper too (raw mode = pure delay of the same length).
    let control = DspControl::new(NsMode::Raw);
    let m = Moded::new(StrongNs::new(), control);
    assert_eq!(TxStage::latency_samples(&m), STRONG_NS_LATENCY);
}

/// Verified VAD input scale (FloatS16): the same speech-like signal gives ≈0 at ±1.0 scale
/// and a high probability at ×32768; HPF'd noise and silence stay below the open threshold.
#[test]
fn vad_input_scale_is_float_s16() {
    let n = 8 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let mean_active = |scale: f32| {
        let mut v = VoiceActivityDetectorWrapper::with_reset_period(
            60_000,
            sonora_simd::detect_backend(),
            48_000,
        );
        let mut buf = [0.0f32; BLOCK_10MS];
        let (mut sum, mut cnt) = (0.0f32, 0usize);
        for (k, c) in x.chunks(BLOCK_10MS).enumerate() {
            for (b, s) in buf.iter_mut().zip(c) {
                *b = s * scale;
            }
            let p = v.analyze(&buf);
            // Blocks well inside talk (whole block active).
            if k * BLOCK_10MS >= WARM
                && sp.active[k * BLOCK_10MS..(k + 1) * BLOCK_10MS]
                    .iter()
                    .all(|a| *a)
            {
                sum += p;
                cnt += 1;
            }
        }
        sum / cnt as f32
    };
    let unit = mean_active(1.0);
    let s16 = mean_active(VAD_INPUT_SCALE);
    println!("VAD mean probability in talk: ±1.0 scale {unit:.3}, FloatS16 scale {s16:.3}");
    assert!(unit < 0.05, "{unit}");
    assert!(s16 > 0.8, "{s16}");

    // The engine's own VAD path (HPF + scale) on noise only and on silence.
    for (name, sig) in [
        ("white -45", white(n, 8, -45.0)),
        ("pink -35", pink(n, 11, -35.0)),
        ("pink -50", pink(n, 9, -50.0)),
        ("silence", vec![0.0f32; n]),
    ] {
        let mut s = StrongNs::new();
        let mut y = [0.0f32; BLOCK_10MS];
        let mut p: Vec<f64> = sig
            .chunks(BLOCK_10MS)
            .map(|c| {
                assert!(s.process(c, &mut y));
                f64::from(s.last_probability())
            })
            .collect();
        let p = p.split_off(WARM / BLOCK_10MS);
        let (p99, mx) = (percentile(&p, 99.0), p.iter().copied().fold(0.0, f64::max));
        println!("engine VAD on {name}: p99 {p99:.3}, max {mx:.3}");
        assert!(mx < f64::from(VAD_OPEN_PROBABILITY), "{name}: {mx}");
    }
}

/// Known limitation, measured and printed (not a pass/fail of the design): loud hum with
/// harmonics looks "voiced" to the RNN VAD, so the gate stays open (engine = NS VeryHigh).
#[test]
fn hum_keeps_gate_open_documented_limitation() {
    let n = 6 * 48_000;
    for db in [-40.0f32, -50.0, -60.0] {
        let mut s = StrongNs::new();
        let (_, g) = run_strong_direct(&mut s, &hum(n, db));
        let open = g[WARM / BLOCK_10MS..].iter().filter(|v| **v == 1.0).count() as f32
            / (g.len() - WARM / BLOCK_10MS) as f32;
        println!(
            "hum {db} dBFS: gate fully open in {:.0} % of blocks",
            open * 100.0
        );
        if db <= -60.0 {
            assert!(open < 0.01, "hum {db}: {open}");
        }
    }
}

/// Continuous talk (no pauses longer than a syllable valley) for 8 s.
fn continuous_talk(n: usize) -> Vec<f32> {
    // speech_like with talk spurts is 1,2 s; concatenate talk-only parts of several seeds.
    let mut out = Vec::with_capacity(n);
    let mut seed = 40;
    while out.len() < n {
        let sp = speech_like(3 * 48_000, seed, -23.0);
        let lead = (0.3 * SR) as usize;
        out.extend_from_slice(&sp.x[lead..lead + (1.2 * SR) as usize]);
        seed += 1;
    }
    out.truncate(n);
    out
}

/// (g) Reset behaviour.
/// 1. The VAD's periodic reset: with the WebRTC default (1500 ms) the RNN state is cleared
///    mid-talk; with ours (60 s) it is not. Measured: the lowest gate gain during
///    continuous talk; ours must stay fully open (hold bridges syllable valleys).
/// 2. `reset()` (TxStage/NoiseSuppressor) closes the gate allocation-free; speech re-opens it.
#[test]
fn vad_reset_mid_speech_does_not_close_gate() {
    let n = 8 * 48_000;
    let x = add(&continuous_talk(n), &pink(n, 9, -50.0));
    let mut ours = StrongNs::new();
    let mut webrtc = StrongNs::with_vad_reset_period(1_500);
    let mut p_ours = Vec::new();
    let mut p_web = Vec::new();
    let mut g_ours = Vec::new();
    let mut g_web = Vec::new();
    let mut y = [0.0f32; BLOCK_10MS];
    for c in x.chunks(BLOCK_10MS) {
        assert!(ours.process(c, &mut y) && webrtc.process(c, &mut y));
        p_ours.push(ours.last_probability());
        p_web.push(webrtc.last_probability());
        g_ours.push(ours.expander().gain());
        g_web.push(webrtc.expander().gain());
    }
    let from = 48_000 / BLOCK_10MS; // after the first word has opened the gate
    let min_ours = g_ours[from..].iter().copied().fold(1.0f32, f32::min);
    let min_web = g_web[from..].iter().copied().fold(1.0f32, f32::min);
    let below_web = g_web[from..].iter().filter(|v| **v < 1.0).count();
    // VAD probability right after each 1500 ms reset (blocks 150, 300, …) vs ours.
    let resets: Vec<usize> = (1..n / 72_000).map(|k| k * 150).collect();
    let dip = |p: &[f32]| {
        resets
            .iter()
            .map(|&k| p[k..k + 3].iter().copied().fold(1.0f32, f32::min))
            .fold(0.0f32, f32::max)
    };
    let low = |p: &[f32]| {
        p[from..]
            .iter()
            .filter(|v| **v < VAD_OPEN_PROBABILITY)
            .count()
    };
    println!(
        "continuous talk: lowest gate gain, 60 s reset {:.2} dB, 1500 ms reset {:.2} dB \
         ({below_web} blocks not fully open); VAD blocks below the open threshold: 60 s \
         {}, 1500 ms {}; worst min-probability in the 3 blocks after a 1500 ms reset point: \
         60 s {:.2}, 1500 ms {:.2}",
        20.0 * min_ours.log10(),
        20.0 * min_web.log10(),
        low(&p_ours),
        low(&p_web),
        dip(&p_ours),
        dip(&p_web)
    );
    assert_eq!(min_ours, 1.0, "gate closed during continuous talk");
}

#[test]
fn reset_closes_gate_and_speech_reopens_it() {
    let n = 4 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let control = DspControl::new(NsMode::Light);
    let mut m = Moded::new(StrongNs::new(), control);
    let mut block = sv_core::audio::AudioFrame::silence(BLOCK_10MS).unwrap();
    let ctx = sv_core::pipeline::TxContext::default();
    // Process until the gate is fully open on speech.
    let mut half = 0;
    for c in x.chunks(BLOCK_10MS) {
        block.as_mut_slice().copy_from_slice(c);
        let _ = TxStage::process(&mut m, &mut block, &ctx);
        half += BLOCK_10MS;
        if half > WARM / 2 && m.inner().expander().gain() == 1.0 {
            break;
        }
    }
    assert_eq!(m.inner().expander().gain(), 1.0);
    TxStage::reset(&mut m);
    assert_eq!(m.inner().expander().gain(), EXPANDER_FLOOR_GAIN);
    assert!(!m.inner().expander().speech());
    let mut reopened = false;
    for c in x[half..].chunks(BLOCK_10MS) {
        block.as_mut_slice().copy_from_slice(c);
        let _ = TxStage::process(&mut m, &mut block, &ctx);
        assert!(block.as_slice().iter().all(|s| s.is_finite()));
        reopened |= m.inner().expander().gain() == 1.0;
    }
    assert!(reopened, "speech after reset did not re-open the gate");
}

/// Hold and release in real time: after the last word the gate is still fully open
/// ≈ hold later and at the floor ≈ hold + release later (VAD lag included).
#[test]
fn gate_closes_after_speech_within_hold_and_release() {
    let n = 12 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let mut s = StrongNs::new();
    let (_, g) = run_strong_direct(&mut s, &x);
    let mut close_ms = Vec::new();
    for (st, _) in inactive_runs(&sp.active, WARM, 24_000) {
        let b0 = st / BLOCK_10MS;
        let k = (b0..g.len())
            .find(|&k| g[k] == EXPANDER_FLOOR_GAIN)
            .unwrap();
        close_ms.push(((k - b0) * 10) as f32);
    }
    let (mn, md, mx) = stats(&close_ms);
    let designed = ((HOLD_SAMPLES + RELEASE_SAMPLES) / 48) as f32;
    println!(
        "gate at floor after last active sample: min/median/max {mn:.0}/{md:.0}/{mx:.0} ms \
         (hold + release {designed:.0} ms + VAD lag)"
    );
    // Lower bound: the VAD may already fall on the decaying tail of the last syllable, up
    // to ≈2–3 blocks before the mask's last active sample. Upper: VAD lag ≤ 8 blocks.
    assert!(mn >= designed - 30.0 && mx <= designed + 80.0, "{mn} {mx}");
}

/// (h) Per-block processing time (printed; NOT an acceptance number — the machine and the
/// build profile are in the report). Compares `Hafif` (sonora NS Moderate) and the strong
/// engine on the same 20 s speech-like + noise signal.
#[test]
fn strong_block_time_is_printed() {
    let n = 20 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -45.0));
    let times = |p: &mut dyn BlockProcessor| {
        let mut out = [0.0f32; BLOCK_10MS];
        let mut t: Vec<f64> = x
            .chunks(BLOCK_10MS)
            .map(|b| {
                let s = Instant::now();
                assert!(p.process(b, &mut out));
                s.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        let t = t.split_off(100);
        (
            percentile(&t, 50.0),
            percentile(&t, 99.0),
            t.iter().copied().fold(0.0, f64::max),
        )
    };
    let (h50, h99, hmx) = times(&mut SonoraNs::new(SonoraNsLevel::Moderate));
    let (s50, s99, smx) = times(&mut StrongNs::new());
    let (f50, f99, fmx) = times(&mut SonoraHpf::new());
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "block time ({profile}) p50/p99/max µs: Hafif NS {h50:.0}/{h99:.0}/{hmx:.0}, Strong \
         {s50:.0}/{s99:.0}/{smx:.0} (HPF alone {f50:.1}/{f99:.1}/{fmx:.1})"
    );
}

/// Bare engine output, block by block (no chain: the gate's effect alone).
fn bare(p: &mut dyn BlockProcessor, x: &[f32]) -> Vec<f32> {
    let mut y = vec![0.0f32; x.len()];
    for (i, o) in x.chunks(BLOCK_10MS).zip(y.chunks_mut(BLOCK_10MS)) {
        if i.len() == BLOCK_10MS {
            assert!(p.process(i, o));
        }
    }
    y
}

/// Loss (dB, positive = `y` quieter) over `[s + skip, s + skip + win)` of each start;
/// `r` and `y` aligned with their own latencies.
fn loss_at(r: &[f32], y: &[f32], yl: usize, starts: &[usize], skip: usize, win: usize) -> Vec<f32> {
    starts
        .iter()
        .map(|s| win_db(r, s + D + skip, win) - win_db(y, s + yl + skip, win))
        .collect()
}

/// Onsets inside the 480-sample block (the gate decides once per block).
const OFFSETS: [usize; 4] = [0, 120, 240, 360];

/// (c, fix round 1 HIGH-1) Word starts survive the gate **at any position inside the
/// block**, measured over the first 5, 10 and 30 ms (the first version measured 30 ms on
/// block-aligned onsets only and could not see the loss), for vowels at −20/−35 dBFS with
/// 1 ms and 5 ms attacks, a fricative-like start (60 ms high-passed noise, then the vowel)
/// and a plosive-like start (3 ms burst + 25 ms aspiration, then the vowel). Two numbers:
/// **gate only** (`Güçlü` vs the same NS `VeryHigh` without the gate) and **vs `Hafif`**.
///
/// The thresholds apply to the **shipped** engine (`StrongParams::SHIPPED` =
/// `LOOKAHEAD_480`, variant G: 480 samples of extra look-ahead + sustain-checked provisional
/// opening). The zero-latency engine as first merged (`StrongParams::MERGED`, variant A) is
/// measured on the same signals to keep the reason for the extra delay documented.
///
/// Thresholds (shipped, fixed after the first measurement run, printed below):
/// - vowels, gate only, 10 ms: median ≤ 0.5 dB and per block offset median ≤ 1 dB; at most
///   5 % of all vowel onsets lose more than 6 dB over their first 10 ms (measured 0/128 in
///   `dsp_eval`);
/// - vowels, 30 ms: gate only median ≤ 0.5 dB, vs `Hafif` median ≤ 1.5 dB (the rest is the
///   `VeryHigh` NS taking more of a soft start than `Moderate`; printed);
/// - fricative, whole 60 ms, gate only: median ≤ 1 dB, worst ≤ 3 dB;
/// - plosive, burst + aspiration 28 ms, gate only: median ≤ 1 dB, worst ≤ 6 dB.
///
/// Teeth and the documented reason for the delay: the zero-latency engine as first merged
/// (`StrongParams::MERGED`) must show the reviewer's finding (HIGH-1) on the same signals
/// (onset at offset 120: ≥ 20 dB lost over 10 ms; fricative: ≥ 20 dB lost) — otherwise
/// the metric is blind again.
#[test]
fn word_starts_at_any_block_offset() {
    let n = 40 * 48_000;
    let noise = pink(n, 37, -50.0);
    let mut kinds: Vec<(String, WordStart, f32)> = Vec::new();
    for db in [-20.0f32, -35.0] {
        for (a, an) in [(240usize, "5 ms"), (48, "1 ms")] {
            kinds.push((
                format!("vowel {db} dBFS, attack {an}"),
                WordStart::Vowel { attack: a },
                db,
            ));
        }
    }
    kinds.push(("fricative + vowel -20".into(), WordStart::Fricative, -20.0));
    kinds.push(("plosive + vowel -20".into(), WordStart::Plosive, -20.0));
    let mut failures = Vec::new();
    let (mut missed, mut total) = (0usize, 0usize);
    for (name, kind, db) in kinds {
        let (s, starts) = word_starts(n, 38, db, kind, &OFFSETS);
        let x = add(&s, &noise);
        let vh = bare(&mut SonoraNs::new(SonoraNsLevel::VeryHigh), &x);
        let h = bare(&mut SonoraNs::new(SonoraNsLevel::Moderate), &x);
        let mut shipped = StrongNs::new();
        let sl = shipped.latency_samples() as usize;
        assert_eq!(sl, DS);
        let y = bare(&mut shipped, &x);
        let merged = bare(&mut StrongNs::with_params(StrongParams::MERGED), &x);
        let wins: &[(usize, &str)] = match kind {
            WordStart::Vowel { .. } => &[(240, "5 ms"), (480, "10 ms"), (1_440, "30 ms")],
            WordStart::Fricative => &[(480, "first 10 ms"), (2_880, "60 ms")],
            WordStart::Plosive => &[(144, "burst 3 ms"), (1_344, "burst+aspiration 28 ms")],
        };
        for (w, wn) in wins {
            let g = loss_at(&vh, &y, sl, &starts, 0, *w);
            let t = loss_at(&h, &y, sl, &starts, 0, *w);
            let m = loss_at(&vh, &merged, D, &starts, 0, *w);
            let (gmn, gmd, gmx) = stats(&g);
            let (_, tmd, tmx) = stats(&t);
            let (_, mmd, _) = stats(&m);
            let per_off: Vec<String> = (0..OFFSETS.len())
                .map(|k| {
                    let v: Vec<f32> = g.iter().skip(k).step_by(OFFSETS.len()).copied().collect();
                    format!("{:.1}", stats(&v).1)
                })
                .collect();
            println!(
                "{name}, {wn} ({} starts): SHIPPED gate only min/median/max \
                 {gmn:.1}/{gmd:.1}/{gmx:.1} dB (per offset {OFFSETS:?}: {}); vs Hafif median/max \
                 {tmd:.1}/{tmx:.1}; zero-latency A (merged) gate only median {mmd:.1}",
                starts.len(),
                per_off.join("/")
            );
            match (kind, *w) {
                (WordStart::Vowel { .. }, 480) => {
                    missed += g.iter().filter(|v| **v > 6.0).count();
                    total += g.len();
                    if gmd > 0.5 {
                        failures.push(format!("{name} 10 ms median {gmd:.1}"));
                    }
                    for (k, v) in per_off.iter().enumerate() {
                        if v.parse::<f32>().unwrap_or(f32::MAX) > 1.0 {
                            failures.push(format!("{name} offset {} median {v}", OFFSETS[k]));
                        }
                    }
                    if db == -20.0 && kind == (WordStart::Vowel { attack: 240 }) {
                        let at120: Vec<f32> =
                            m.iter().skip(1).step_by(OFFSETS.len()).copied().collect();
                        assert!(stats(&at120).1 >= 20.0, "metric blind: merged {at120:?}");
                    }
                }
                (WordStart::Vowel { .. }, 1_440) => {
                    if gmd > 0.5 || tmd > 1.5 {
                        failures.push(format!("{name} 30 ms gate {gmd:.1} vs Hafif {tmd:.1}"));
                    }
                }
                (WordStart::Fricative, 2_880) => {
                    assert!(mmd >= 20.0, "metric blind: merged fricative {mmd:.1}");
                    if gmd > 1.0 || gmx > 3.0 {
                        failures.push(format!("{name} {gmd:.1}/{gmx:.1}"));
                    }
                }
                (WordStart::Plosive, 1_344) if gmd > 1.0 || gmx > 6.0 => {
                    failures.push(format!("{name} {gmd:.1}/{gmx:.1}"));
                }
                _ => {}
            }
        }
    }
    println!("vowel onsets losing > 6 dB over 10 ms: {missed}/{total}");
    if missed * 20 > total {
        failures.push(format!("missed onsets {missed}/{total}"));
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// (a, fix round 1) Clicks in pauses at every position inside the block, vs `Hafif`
/// (bare engines), for the shipped engine (G) and the zero-latency engine as first merged
/// (A). The shipped provisional opening must not let them through: a click is two decaying transients and
/// fails the 10 ms sustain check (a 5 ms check, possible without extra delay, did not:
/// measured 17/21 loud clicks leaked). Thresholds (fixed after the first
/// measurement, printed): median ≥ 23 dB quieter than `Hafif`, at least 90 % of the clicks
/// ≥ 20 dB quieter. A click whose ringing lasts longer than ≈7 ms passes the sustain check
/// by design (it is then indistinguishable from a consonant at this look-ahead): real
/// keyboards are NOT measured (T008-GC).
#[test]
fn clicks_in_pauses_stay_attenuated_at_any_block_offset() {
    let n = 40 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let base = add(&sp.x, &pink(n, 9, -50.0));
    for amp in [0.3f32, 0.05] {
        let mut x = base.clone();
        let mut clicks = Vec::new();
        for (k, (s, e)) in inactive_runs(&sp.active, WARM, 24_000)
            .into_iter()
            .enumerate()
        {
            // 450 ms after the last word, snapped to a block, then the chosen offset (+ a
            // per-click jitter of 0..120 so every sub-block position occurs).
            let at = (s + 21_600) / BLOCK_10MS * BLOCK_10MS + OFFSETS[k % 4] + (k * 37) % 120;
            if at + CLICK_WIN + 4_800 < e {
                add_click(&mut x, at, amp, 100 + k as u64);
                clicks.push(at);
            }
        }
        let h = bare(&mut SonoraNs::new(SonoraNsLevel::Moderate), &x);
        assert!(clicks.len() >= 16);
        for (name, p) in [
            ("shipped (G)", StrongParams::SHIPPED),
            ("zero-latency A", StrongParams::MERGED),
        ] {
            let mut e = StrongNs::with_params(p);
            let el = e.latency_samples() as usize;
            let y = bare(&mut e, &x);
            // Align with Hafif (the shipped engine is `extra_delay` samples later).
            let y = &y[el - D..];
            let att = click_attenuation(&h, y, &clicks);
            let (mn, md, mx) = stats(&att);
            let weak = att.iter().filter(|a| **a < 20.0).count();
            println!(
                "{name}: clicks {amp} at all block offsets ({}): attenuation vs Hafif \
                 min/median/max {mn:.1}/{md:.1}/{mx:.1} dB; < 20 dB: {weak}",
                clicks.len()
            );
            assert!(md >= 23.0, "{name} {amp}: median {md:.1}");
            assert!(
                weak * 10 <= clicks.len(),
                "{name} {amp}: {weak} clicks leaked"
            );
        }
    }
}

/// (fix round 1 LOW-2) The product stage's reset closes an **open** gate (the first test
/// reset a gate that was already closed).
#[test]
fn switch_reset_closes_an_open_gate() {
    let n = 4 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let control = DspControl::new(NsMode::Strong);
    let mut sw = SonoraSwitch::new(SonoraNsLevel::Moderate, control);
    let mut block = sv_core::audio::AudioFrame::silence(BLOCK_10MS).unwrap();
    let ctx = sv_core::pipeline::TxContext::default();
    let mut opened = false;
    for c in x
        .as_chunks::<BLOCK_10MS>()
        .0
        .iter()
        .skip(WARM / 2 / BLOCK_10MS)
    {
        block.as_mut_slice().copy_from_slice(c);
        let _ = NoiseSuppressor::suppress(&mut sw, &mut block, &ctx);
        if sw.strong().expander().gain() == 1.0 && sw.strong().expander().speech() {
            opened = true;
            break;
        }
    }
    assert!(opened, "speech did not open the gate");
    NoiseSuppressor::reset(&mut sw);
    let e = sw.strong().expander();
    assert_eq!(e.gain(), EXPANDER_FLOOR_GAIN);
    assert!(!e.speech());
    assert_eq!((e.hold_left(), e.provisional_left()), (0, 0));
}

/// (fix round 1 LOW-2) NaN, ±inf and ±1e30 on the input poison neither the VAD path nor the NS: later
/// outputs and probabilities are finite, speech still opens the gate and silence closes it again.
#[test]
fn garbage_input_does_not_poison_the_vad_path() {
    let n = 12 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let mut s = StrongNs::new();
    let mut out = [0.0f32; BLOCK_10MS];
    let garbage = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30];
    for k in 0..50 {
        let mut b = [0.0f32; BLOCK_10MS];
        for (i, v) in b.iter_mut().enumerate() {
            *v = garbage[(i + k) % garbage.len()];
        }
        let _ = s.process(&b, &mut out);
    }
    let (mut opened, mut closed_after, mut probs_finite) = (false, false, true);
    // Both paths are sanitised in the engine itself (the product chain's input guard does
    // it too): later outputs and probabilities are finite.
    for c in x.as_chunks::<BLOCK_10MS>().0 {
        assert!(s.process(c, &mut out));
        assert!(out.iter().all(|v| v.is_finite()));
        probs_finite &= s.last_probability().is_finite();
        opened |= s.expander().speech() && s.expander().gain() == 1.0;
        closed_after |= opened && s.expander().gain() == EXPANDER_FLOOR_GAIN;
    }
    assert!(
        probs_finite,
        "VAD probability not finite after garbage input"
    );
    assert!(opened, "speech did not open the gate after garbage input");
    assert!(closed_after, "gate never closed again after garbage input");
}

/// Product stage output with `mode` fixed, or switched from `from` to `to` at block `at`.
fn switch_run(x: &[f32], from: NsMode, to: NsMode, at: usize) -> Vec<f32> {
    let control = DspControl::new(from);
    let mut sw = SonoraSwitch::new(SonoraNsLevel::Moderate, control.clone());
    let mut block = sv_core::audio::AudioFrame::silence(BLOCK_10MS).unwrap();
    let ctx = sv_core::pipeline::TxContext::default();
    let mut y = Vec::with_capacity(x.len());
    for (k, c) in x.as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
        if k == at {
            control.set_mode(to);
        }
        block.as_mut_slice().copy_from_slice(c);
        let _ = NoiseSuppressor::suppress(&mut sw, &mut block, &ctx);
        y.extend_from_slice(block.as_slice());
    }
    y
}

/// Largest sample-to-sample step in `y[a..b]`.
fn max_step(y: &[f32], a: usize, b: usize) -> f32 {
    y[a..b]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// (fix round 1, decision G) Switching between modes whose paths have different delays
/// (`Güçlü` 814 samples, `Hafif`/`Kapalı` 334) is a one-off, bounded artefact of a user
/// action: for every ordered pair of modes, switched in the middle of talk at several
/// moments, the output stays finite, the fade adds no step larger than 2× the largest step
/// of the same output in the second before the switch (no click), and the level during the
/// 960-sample fade dips by at most 6 dB below the quieter of the two steady modes in the
/// same window (comb filter of two copies 480 samples apart). Measured values are printed.
/// What is NOT bounded here: 10 ms of audio is heard twice (switch to a shorter delay) or
/// skipped (to a longer one); accepted as a user-initiated one-off.
#[test]
fn mode_switch_between_unequal_delays_is_bounded() {
    let n = 8 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let modes = [NsMode::Raw, NsMode::Light, NsMode::Strong];
    let steady: Vec<Vec<f32>> = modes.iter().map(|m| switch_run(&x, *m, *m, 0)).collect();
    let fade = 960usize;
    // Switch moments: blocks whose fade window is fully inside talk (output time).
    let moments: Vec<usize> = (3 * 48_000 / BLOCK_10MS..(n - 48_000) / BLOCK_10MS)
        .step_by(37)
        .filter(|b| {
            let s = b * BLOCK_10MS;
            sp.active[s.saturating_sub(STRONG_NS_LATENCY as usize)..s + fade]
                .iter()
                .all(|a| *a)
        })
        .take(6)
        .collect();
    assert!(moments.len() >= 4, "{}", moments.len());
    let mut worst_ratio = 0.0f32;
    let mut worst_dip = f32::MIN;
    for (i, a) in modes.iter().enumerate() {
        for (j, b) in modes.iter().enumerate() {
            if i == j {
                continue;
            }
            let mut ratios = Vec::new();
            let mut dips = Vec::new();
            for &m in &moments {
                let y = switch_run(&x, *a, *b, m);
                assert!(y.iter().all(|v| v.is_finite()), "{a:?}->{b:?} non-finite");
                let s = m * BLOCK_10MS;
                let before = max_step(&y, s - 48_000, s).max(1e-6);
                let during = max_step(&y, s, s + fade + BLOCK_10MS);
                ratios.push(during / before);
                let quieter = win_db(&steady[i], s, fade).min(win_db(&steady[j], s, fade));
                dips.push(quieter - win_db(&y, s, fade));
            }
            let (_, rmd, rmx) = stats(&ratios);
            let (_, dmd, dmx) = stats(&dips);
            println!(
                "switch {a:?} -> {b:?} ({} moments in talk): step during fade / max step in \
                 the second before median/max {rmd:.2}/{rmx:.2}; level dip below the quieter \
                 steady mode median/max {dmd:.1}/{dmx:.1} dB",
                moments.len()
            );
            worst_ratio = worst_ratio.max(rmx);
            worst_dip = worst_dip.max(dmx);
        }
    }
    assert!(
        worst_ratio <= 2.0,
        "switch click: step ratio {worst_ratio:.2}"
    );
    assert!(worst_dip <= 6.0, "switch dip {worst_dip:.1} dB");
}
