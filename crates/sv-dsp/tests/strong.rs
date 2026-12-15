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
    Event, Rng, SR, WordStart, add, best_lag, event_scene, hum, masked_dbfs, percentile, pink,
    random_offsets, speech_like, white, word_starts,
};
use sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper;
use sv_core::audio::BLOCK_10MS;
use sv_core::pipeline::{NoiseSuppressor, NsMode, TxStage};
use sv_dsp::chain::{
    BlockProcessor, DspConfig, DspControl, INPUT_CLAMP, Moded, NsEngineKind, SonoraSwitch,
    build_tx_chain,
};
use sv_dsp::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf, SonoraNs, SonoraNsLevel};
use sv_dsp::strong::{
    EXPANDER_FLOOR_DB, EXPANDER_FLOOR_GAIN, Expander, HOLD_SAMPLES, RELEASE_SAMPLES,
    STRONG_NS_LATENCY, StrongNs, StrongParams, VAD_INPUT_SCALE, VAD_OPEN_PROBABILITY,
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

/// Median of `v` (empty → NaN).
fn median(v: &[f32]) -> f32 {
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    s.get(s.len() / 2).copied().unwrap_or(f32::NAN)
}

/// One word-start case: name, kind, vowel level (dBFS) and, per measured window
/// `(skip, len, name)`, the allowed range of the **median gate-only loss** (dB) of the
/// shipped engine. Thresholds were set from the first measurement run of fix round 2
/// (`dsp_eval --strong-only`, seed 7; the values are printed by the tests) with a margin.
type StartCase = (
    &'static str,
    WordStart,
    f32,
    Vec<(usize, usize, &'static str, f32, f32)>,
);

/// Runs word-start cases at random positions inside the block (and sub-block): 30 s of
/// words in pink noise −50 dBFS, gate-only loss (shipped engine vs NS `VeryHigh` without the
/// gate) per window; returns the failures. `teeth`: also run the zero-latency engine as
/// first merged on the case named so and return its 10 ms losses.
fn word_start_cases(cases: Vec<StartCase>, seed: u64) -> (Vec<String>, Vec<(String, Vec<f32>)>) {
    let n = 30 * 48_000;
    let offs = random_offsets(48, seed);
    let mut failures = Vec::new();
    let mut merged = Vec::new();
    for (k, (name, kind, db, wins)) in cases.into_iter().enumerate() {
        let (sig, starts) = word_starts(n, seed + 10 + k as u64, db, kind, &offs);
        let x = add(&sig, &pink(n, seed + 40 + k as u64, -50.0));
        let vh = bare(&mut SonoraNs::new(SonoraNsLevel::VeryHigh), &x);
        let mut shipped = StrongNs::new();
        let sl = shipped.latency_samples() as usize;
        assert_eq!(sl, DS);
        let y = bare(&mut shipped, &x);
        for (skip, w, wn, lo, hi) in wins {
            let g = loss_at(&vh, &y, sl, &starts, skip, w);
            let (gmn, gmd, gmx) = stats(&g);
            println!(
                "{name}, {wn} ({} starts, random block offsets): shipped gate-only loss \
                 min/median/max {gmn:.1}/{gmd:.1}/{gmx:.1} dB (allowed median {lo}..{hi})",
                starts.len()
            );
            if !(lo..=hi).contains(&gmd) {
                failures.push(format!("{name} {wn}: median {gmd:.1} not in {lo}..{hi}"));
            }
            if wn == "10 ms" || wn == "60 ms" {
                let m = bare(&mut StrongNs::with_params(StrongParams::MERGED), &x);
                merged.push((
                    format!("{name} {wn}"),
                    loss_at(&vh, &m, D, &starts, skip, w),
                ));
            }
        }
    }
    (failures, merged)
}

/// (c, fix round 2) **Voiced** word starts at random positions inside the block: vowels
/// with 1/5/20/50 ms attacks at −20/−35/−45 dBFS, gate-only loss over their first 10 and
/// 30 ms. The look-ahead (480 samples) lets the speech detector open the gate before the
/// vowel reaches the output; the provisional opening plays no part here.
///
/// Thresholds (median, shipped; measured median in brackets: this test / `dsp_eval` seed 7):
/// 1/5/20 ms attacks at −20 dBFS, 1/5 ms at −35 and 5 ms at −45: 10 ms and 30 ms ≤ 0.5 dB
/// [0.0]; 20 ms attack at −35: 10 ms ≤ 1 dB [0.3 / 0.2]. Documented limits (review 2 O2,
/// accepted): a 50 ms attack at −20 dBFS loses ≤ 4 dB over 10 ms [2.8 / 0.7]; at −35/−45
/// dBFS its first 10 ms are not recognised in time (≈ 24 dB, the floor) but its first 30 ms
/// are kept (≤ 0.5 [0.1 / 0.1] and ≤ 3 dB [2.3 / 1.7]); a 20 ms attack at −45 dBFS loses
/// ≤ 3 dB over 10 ms [1.6 / 1.7].
///
/// Teeth and the reason for the delay: the zero-latency engine as first merged
/// (`StrongParams::MERGED`) must lose ≥ 20 dB over the first 10 ms of at least one in eight
/// of the −20 dBFS/5 ms vowels at these random offsets [4/23].
#[test]
fn voiced_word_starts_at_random_block_offsets() {
    let v = |a: usize| WordStart::Vowel { attack: a };
    let ok10 = || vec![(0, 480, "10 ms", -0.5, 0.5), (0, 1_440, "30 ms", -0.5, 0.5)];
    let cases: Vec<StartCase> = vec![
        ("vowel -20 dBFS, attack 1 ms", v(48), -20.0, ok10()),
        ("vowel -20 dBFS, attack 5 ms", v(240), -20.0, ok10()),
        ("vowel -20 dBFS, attack 20 ms", v(960), -20.0, ok10()),
        (
            "vowel -20 dBFS, attack 50 ms (limit)",
            v(2_400),
            -20.0,
            vec![(0, 480, "10 ms", -0.5, 4.0), (0, 1_440, "30 ms", -0.5, 0.5)],
        ),
        ("vowel -35 dBFS, attack 1 ms", v(48), -35.0, ok10()),
        ("vowel -35 dBFS, attack 5 ms", v(240), -35.0, ok10()),
        (
            "vowel -35 dBFS, attack 20 ms",
            v(960),
            -35.0,
            vec![(0, 480, "10 ms", -0.5, 1.0), (0, 1_440, "30 ms", -0.5, 0.5)],
        ),
        (
            "vowel -35 dBFS, attack 50 ms (limit)",
            v(2_400),
            -35.0,
            vec![(0, 1_440, "30 ms", -0.5, 0.5)],
        ),
        ("vowel -45 dBFS, attack 5 ms", v(240), -45.0, ok10()),
        (
            "vowel -45 dBFS, attack 20 ms (limit)",
            v(960),
            -45.0,
            vec![(0, 480, "10 ms", -0.5, 3.0), (0, 1_440, "30 ms", -0.5, 0.5)],
        ),
        (
            "vowel -45 dBFS, attack 50 ms (limit)",
            v(2_400),
            -45.0,
            vec![(0, 1_440, "30 ms", -0.5, 3.0)],
        ),
    ];
    let (failures, merged) = word_start_cases(cases, 701);
    let (_, m) = merged
        .iter()
        .find(|(n, _)| n.starts_with("vowel -20 dBFS, attack 5 ms"))
        .unwrap();
    let lost = m.iter().filter(|v| **v >= 20.0).count();
    println!(
        "zero-latency A (merged), vowel -20/5 ms: {lost}/{} onsets lose >= 20 dB over 10 ms",
        m.len()
    );
    assert!(
        lost * 8 >= m.len(),
        "metric blind: merged lost {lost}/{}",
        m.len()
    );
    assert!(failures.is_empty(), "{failures:?}");
}

/// (c, fix round 2) **Unvoiced** starts (synthetic fricative, plosive, breathy "h") at
/// random block positions. These are what the provisional opening is for: it lets them
/// through at the intermediate gain (−6 dB) until the speech detector confirms the word.
///
/// Thresholds (median gate-only loss, shipped; measured in brackets, `dsp_eval` seed 7):
/// - fricative −20 dBFS, whole 60 ms and first 10 ms: 4.5…7 dB [5.7 / 6.0] — ≈ the −6 dB
///   provisional gain, not more (a smaller loss would mean a fuller provisional opening than
///   decided, a larger one a missed provisional opening);
/// - plosive −20 dBFS, burst + aspiration 28 ms: 4.5…7 dB [5.9];
/// - documented limits (review 2 O2): at −35 dBFS (only 3 dB above the −50 dBFS noise for
///   the fricative) nothing triggers the provisional opening; fricative 60 ms ≤ 18 dB [15.5],
///   plosive 28 ms ≤ 20 dB [17.6]; breathy "h" 25 dB below a −20 dBFS vowel: whole 80 ms
///   ≤ 15 dB [12.4], the vowel after it ≤ 0.5 dB over 10 ms [0.0].
///
/// Teeth: the zero-latency engine as first merged loses ≥ 20 dB of the fricative.
#[test]
fn unvoiced_word_starts_at_random_block_offsets() {
    let cases: Vec<StartCase> = vec![
        (
            "fricative -20",
            WordStart::Fricative,
            -20.0,
            vec![
                (0, 480, "first 10 ms", 4.5, 7.0),
                (0, 2_880, "60 ms", 4.5, 7.0),
            ],
        ),
        (
            "plosive -20",
            WordStart::Plosive,
            -20.0,
            vec![(0, 1_344, "burst+aspiration 28 ms", 4.5, 7.0)],
        ),
        (
            "fricative -35 (limit)",
            WordStart::Fricative,
            -35.0,
            vec![(0, 2_880, "60 ms", -0.5, 18.0)],
        ),
        (
            "plosive -35 (limit)",
            WordStart::Plosive,
            -35.0,
            vec![(0, 1_344, "burst+aspiration 28 ms", -0.5, 20.0)],
        ),
        (
            "breathy h -20 (limit)",
            WordStart::Breathy,
            -20.0,
            vec![
                (0, 3_840, "h 80 ms", -0.5, 15.0),
                (3_840, 480, "vowel 10 ms", -0.5, 0.5),
            ],
        ),
    ];
    let (failures, merged) = word_start_cases(cases, 702);
    let (_, m) = merged
        .iter()
        .find(|(n, _)| n == "fricative -20 60 ms")
        .unwrap();
    let md = median(m);
    println!("zero-latency A (merged), fricative -20 60 ms: median loss {md:.1} dB");
    assert!(md >= 20.0, "metric blind: merged fricative {md:.1}");
    assert!(failures.is_empty(), "{failures:?}");
}

/// (c, fix round 2) A click 3 or 30 ms before a word does not cost the word its start
/// (the click fails the sustain check; the word is a new rise the speech detector catches
/// through the look-ahead). Vowel −20 dBFS, 5 ms attack, click peak 4 × the vowel RMS.
/// Threshold: vowel's first 10 and 30 ms, median gate-only loss ≤ 0.5 dB [0.0].
#[test]
fn word_after_a_click_keeps_its_start() {
    let w = |gap: usize| {
        vec![
            (gap, 480, "vowel 10 ms", -0.5, 0.5),
            (gap, 1_440, "vowel 30 ms", -0.5, 0.5),
        ]
    };
    let cases: Vec<StartCase> = vec![
        (
            "click 3 ms before",
            WordStart::ClickBefore { gap: 144 },
            -20.0,
            w(144),
        ),
        (
            "click 30 ms before",
            WordStart::ClickBefore { gap: 1_440 },
            -20.0,
            w(1_440),
        ),
    ];
    let (failures, _) = word_start_cases(cases, 703);
    assert!(failures.is_empty(), "{failures:?}");
}

/// Quiet-room noise floors of the click tests (pink noise, dBFS RMS).
const FLOORS: [f32; 3] = [-50.0, -60.0, -70.0];
/// Events per kind (the review measured 73; the selection rule asks for ≥ 60).
const EVENTS: usize = 64;

/// Per-event attenuation (dB) of the engine `p` relative to `Hafif` (bare engines, each
/// aligned with its own latency), window = event + 5 ms.
fn event_attenuation(x: &[f32], ev: &[(usize, usize)], h: &[f32], p: StrongParams) -> Vec<f32> {
    let mut s = StrongNs::with_params(p);
    let l = s.latency_samples() as usize;
    let y = bare(&mut s, x);
    ev.iter()
        .map(|(a, e)| win_db(h, a + D, e - a + 240) - win_db(&y, a + l, e - a + 240))
        .collect()
}

/// The quiet-room event test at one noise floor (fix round 2, review 2 T008B-Y3). The same
/// scenes as `dsp_eval --strong-only` (seed 7): 64 events per kind at random positions in
/// the block and sub-block; click/ring peaks −34…−10 dBFS, burst RMS −40…−20 dBFS.
///
/// Thresholds (shipped):
/// - single click, double click (15, 30 and 60 ms apart), ringing clicks (τ = 3 and 5 ms): the
///   integrator's selection rule (≥ 95 % of the events ≥ 12 dB quieter than `Hafif`, none
///   < 8 dB) **and**, as measured on seeds 7/11/13 (minimum 24.0 dB at every floor), every
///   event ≥ 20 dB quieter;
/// - 20 and 50 ms noise bursts (a sustained non-speech sound passes the sustain check, by
///   design): median attenuation 4.5…8 dB, i.e. the −6 dB provisional gain and not more
///   [measured 6.1–7.0]; the 50 ms burst's minimum is not asserted (the speech detector
///   itself sometimes takes it for speech; the engine without a provisional opening shows
///   the same).
fn quiet_room_events(fi: usize) -> Vec<String> {
    let floor = FLOORS[fi];
    let mut failures = Vec::new();
    for (ei, kind) in Event::all().into_iter().enumerate() {
        let checked = matches!(
            kind,
            Event::Click
                | Event::DoubleClick {
                    gap_ms: 15 | 30 | 60
                }
                | Event::Ring { .. }
                | Event::Burst { ms: 20 | 50 }
        );
        if !checked {
            continue;
        }
        let (x, ev) = event_scene(EVENTS, 7 + 1_000 + (fi * 100 + ei) as u64, floor, kind);
        let h = bare(&mut SonoraNs::new(SonoraNsLevel::Moderate), &x);
        let att = event_attenuation(&x, &ev, &h, StrongParams::SHIPPED);
        let (mn, md, _) = stats(&att);
        let ge12 = att.iter().filter(|a| **a >= 12.0).count();
        println!(
            "pink {floor} dBFS, {} ({} events): shipped vs Hafif min/median {mn:.1}/{md:.1} dB, \
             >= 12 dB: {ge12}",
            kind.name(),
            att.len()
        );
        match kind {
            Event::Burst { .. } => {
                if !(4.5..=8.0).contains(&md) {
                    failures.push(format!("{floor} {}: median {md:.1}", kind.name()));
                }
            }
            _ => {
                if ge12 * 100 < 95 * att.len() || mn < 8.0 {
                    failures.push(format!(
                        "{floor} {}: selection rule ({ge12}, {mn:.1})",
                        kind.name()
                    ));
                }
                if mn < 20.0 {
                    failures.push(format!("{floor} {}: weakest {mn:.1} dB", kind.name()));
                }
            }
        }
        // Teeth (quietest floor): the round 1 engine leaks double clicks there, and without
        // any provisional opening a 20 ms burst is attenuated like a click.
        if fi == 2 && kind == (Event::DoubleClick { gap_ms: 15 }) {
            let r1 = event_attenuation(&x, &ev, &h, StrongParams::LOOKAHEAD_480);
            let leaks = r1.iter().filter(|a| **a < 12.0).count();
            println!(
                "round 1 engine (teeth), {}: {leaks} events < 12 dB",
                kind.name()
            );
            assert!(leaks >= 1, "metric blind: round 1 engine did not leak");
        }
        if fi == 2 && kind == (Event::Burst { ms: 20 }) {
            let d = StrongParams {
                provisional: None,
                ..StrongParams::SHIPPED
            };
            let dm = median(&event_attenuation(&x, &ev, &h, d));
            println!(
                "no provisional opening (teeth), {}: median {dm:.1} dB",
                kind.name()
            );
            assert!(dm >= 20.0, "metric blind: {dm:.1}");
        }
    }
    failures
}

#[test]
fn quiet_room_clicks_and_bursts_at_minus_50_dbfs() {
    let f = quiet_room_events(0);
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn quiet_room_clicks_and_bursts_at_minus_60_dbfs() {
    let f = quiet_room_events(1);
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn quiet_room_clicks_and_bursts_at_minus_70_dbfs() {
    let f = quiet_room_events(2);
    assert!(f.is_empty(), "{f:?}");
}

/// (fix round 2, review 2 D5 mutant R3) A step in the noise (pink −80 → −50 dBFS, held for
/// 4 s) is a sustained non-speech sound: it may open the gate provisionally once (−6 dB for
/// 50 ms) but must not keep it open — from 250 ms after the step (provisional 50 ms +
/// release 150 ms + one block) the gate is back at its floor for the rest.
#[test]
fn noise_step_opens_the_gate_at_most_once() {
    let n = 6 * 48_000;
    let step = 2 * 48_000;
    let lo = pink(n, 61, -80.0);
    let hi = pink(n, 62, -50.0);
    let x: Vec<f32> = (0..n)
        .map(|i| if i < step { lo[i] } else { hi[i] })
        .collect();
    let mut s = StrongNs::new();
    let (_, g) = run_strong_raw(&mut s, &x);
    let from = (step + 12_000) / BLOCK_10MS + 1;
    let open: Vec<usize> = (from..g.len())
        .filter(|k| g[*k] > EXPANDER_FLOOR_GAIN)
        .collect();
    let max_before = g[step / BLOCK_10MS..from]
        .iter()
        .copied()
        .fold(0.0f32, f32::max);
    println!(
        "noise step: highest gain in the first 250 ms {max_before:.3}; blocks above the floor \
         afterwards: {}",
        open.len()
    );
    assert!(open.is_empty(), "gate re-opened at blocks {open:?}");
    assert!(
        max_before <= 0.502,
        "provisional opening above -6 dB: {max_before}"
    );
}

/// (fix round 2, review 2 D5 mutant R8) `reset` empties the 480-sample look-ahead delay
/// line: the block right after a reset (fed with silence) is exactly zero, while without
/// the reset it still carries the speech from before.
#[test]
fn reset_empties_the_lookahead_delay_line() {
    let n = 3 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let zeros = [0.0f32; BLOCK_10MS];
    let mut out = [0.0f32; BLOCK_10MS];
    let mut first_after = |reset: bool| {
        let mut s = StrongNs::new();
        // Up to a block where the gate is fully open in the middle of speech.
        let mut fed = 0;
        for c in x.as_chunks::<BLOCK_10MS>().0 {
            assert!(s.process(c, &mut out));
            fed += 1;
            if fed > 100 && s.expander().gain() == 1.0 && s.expander().speech() {
                break;
            }
        }
        if reset {
            s.reset();
        }
        assert!(s.process(&zeros, &mut out));
        out.iter().map(|v| v * v).sum::<f32>()
    };
    let without = first_after(false);
    let with = first_after(true);
    println!("first block after reset: energy {with:e} (without reset {without:e})");
    assert!(without > 1e-4, "control carries no audio: {without:e}");
    assert_eq!(with, 0.0, "delay line not emptied by reset");
}

/// (fix round 2, review 2 D5 mutant R11) The bare engine on finite but huge input (±1e3):
/// the output stays bounded (≤ 2 × `INPUT_CLAMP`) and finite, and speech afterwards still
/// opens the gate. This end-to-end check does NOT kill R11 by itself: sonora 0.3.0 clamps
/// its float input to ±1.0, so the output is identical with or without the engine's own
/// ±`INPUT_CLAMP` clamp (measured, peak 0.47 both ways). The clamp itself is pinned by the
/// unit test `strong::tests::ns_input_is_clamped_on_huge_finite_input`.
#[test]
fn bare_engine_clamps_huge_finite_input() {
    let n = 4 * 48_000;
    let sp = speech_like(n, 7, -23.0);
    let x = add(&sp.x, &pink(n, 9, -50.0));
    let mut s = StrongNs::new();
    let mut out = [0.0f32; BLOCK_10MS];
    let mut rng = Rng::new(5);
    let mut peak = 0.0f32;
    for _ in 0..30 {
        let b: [f32; BLOCK_10MS] = core::array::from_fn(|_| 1.0e3 * rng.bipolar());
        assert!(s.process(&b, &mut out));
        peak = out.iter().fold(peak, |m, v| m.max(v.abs()));
        assert!(out.iter().all(|v| v.is_finite()));
    }
    let mut opened = false;
    for c in x.as_chunks::<BLOCK_10MS>().0 {
        assert!(s.process(c, &mut out));
        peak = out.iter().fold(peak, |m, v| m.max(v.abs()));
        opened |= s.expander().speech() && s.expander().gain() == 1.0;
    }
    println!("±1e3 input: output peak {peak:.2} (clamp {INPUT_CLAMP})");
    assert!(peak <= 2.0 * INPUT_CLAMP, "output peak {peak}");
    assert!(opened, "speech did not open the gate afterwards");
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

/// (T008-B1 text follow-up, review 3 surviving mutant) A confirmed onset during an
/// **active** provisional opening restarts its confirm window (intended: a word that starts
/// with two unvoiced sounds, e.g. "st", or a consonant cluster the VAD takes longer than
/// 50 ms to recognise must not fall back to the floor between them). Without the second
/// onset the window expires and the gate releases; with it the gate stays at the
/// provisional −6 dB and never goes above it (no VAD).
#[test]
fn onset_extends_an_active_provisional_opening() {
    let mid = 10f32.powf(-6.0 / 20.0);
    // Blocks: onset at 0, second onset at block 4 (40 ms, window still active), then none.
    let run = |second: bool| {
        let mut e = Expander::with_params(&StrongParams::SHIPPED);
        let mut trace = Vec::new();
        for b in 0..7 {
            e.update_with_onset(0.0, b == 0 || (second && b == 4));
            let mut x = [1.0f32; BLOCK_10MS];
            e.apply(&mut x);
            assert!(
                x.iter().all(|v| *v <= mid + 1e-6),
                "above −6 dB without VAD"
            );
            trace.push((e.provisional_left(), e.gain()));
        }
        trace
    };
    let without = run(false);
    let with = run(true);
    // Without: the 50 ms window ends with block 4 and the gate is releasing in block 6.
    assert_eq!(without[4].0, 0);
    assert!(
        without[6].1 < mid - 1e-3,
        "control: no release ({})",
        without[6].1
    );
    // With: the window restarted at block 4 (50 ms = 5 blocks), still open in block 6.
    assert_eq!(with[3].0, 50 * 48 - 4 * BLOCK_10MS as u32);
    assert_eq!(with[6].0, 50 * 48 - 3 * BLOCK_10MS as u32);
    assert!(
        (with[6].1 - mid).abs() < 1e-6,
        "gate left −6 dB: {}",
        with[6].1
    );
}
