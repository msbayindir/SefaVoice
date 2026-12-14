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
    Rng, SR, add, best_lag, hum, masked_dbfs, percentile, pink, speech_like, white,
};
use sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper;
use sv_core::audio::BLOCK_10MS;
use sv_core::pipeline::{NsMode, TxStage};
use sv_dsp::chain::{BlockProcessor, DspConfig, DspControl, Moded, NsEngineKind, build_tx_chain};
use sv_dsp::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf, SonoraNs, SonoraNsLevel};
use sv_dsp::strong::{
    EXPANDER_FLOOR_DB, EXPANDER_FLOOR_GAIN, HOLD_SAMPLES, RELEASE_SAMPLES, STRONG_NS_LATENCY,
    StrongNs, VAD_INPUT_SCALE, VAD_OPEN_PROBABILITY,
};

const WARM: usize = 2 * 48_000;
const D: usize = SONORA_NS_LATENCY as usize;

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
    assert_eq!(c.latency_samples() as usize, D);
    run_chain(&mut c, x, false)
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

/// Runs a bare engine block by block; returns the output and the gate gain at the end of
/// each block (for the strong engine).
fn run_strong_direct(s: &mut StrongNs, x: &[f32]) -> (Vec<f32>, Vec<f32>) {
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

/// Abrupt "word" onsets: harmonic vowel (f0 110–210 Hz, formant-like weights, 5 ms
/// raised-cosine attack, 350 ms) every 1,2 s at `db` dBFS RMS. Returns signal and onsets.
fn abrupt_vowels(n: usize, seed: u64, db: f32) -> (Vec<f32>, Vec<usize>) {
    let mut rng = Rng::new(seed);
    let mut x = vec![0.0f32; n];
    let mut onsets = Vec::new();
    let len = (0.35 * SR) as usize;
    let attack = 240usize;
    let amp = 10f32.powf(db / 20.0);
    let mut at = WARM + 9_600;
    while at + len < n {
        onsets.push(at);
        let f0 = 110.0 + 100.0 * rng.next_f32();
        let nh = (4_000.0 / f0) as usize;
        let mut norm = 0.0f32;
        let w: Vec<f32> = (1..=nh)
            .map(|h| {
                let fh = f0 * h as f32;
                let a = (1.0 / h as f32)
                    * (1.0 + 2.0 * (-((fh - 600.0) / 200.0).powi(2)).exp())
                    * (1.0 + 1.5 * (-((fh - 1_400.0) / 300.0).powi(2)).exp());
                norm += a * a / 2.0;
                a
            })
            .collect();
        let g = amp / norm.sqrt();
        for i in 0..len {
            let t = i as f32 / SR;
            let env = if i < attack {
                0.5 - 0.5 * (core::f32::consts::PI * i as f32 / attack as f32).cos()
            } else if i > len - 2_400 {
                (len - i) as f32 / 2_400.0
            } else {
                1.0
            };
            let mut v = 0.0;
            for (h, a) in w.iter().enumerate() {
                v += a * (2.0 * core::f32::consts::PI * f0 * (h + 1) as f32 * t).sin();
            }
            x[at + i] = g * env * v;
        }
        at += (1.2 * SR) as usize;
    }
    (x, onsets)
}

/// Onset loss (dB, positive = `b` quieter) over `[o + skip, o + skip + win)` of each onset.
fn onset_loss(a: &[f32], b: &[f32], onsets: &[usize], skip: usize, win: usize) -> Vec<f32> {
    onsets
        .iter()
        .map(|o| win_db(a, o + D + skip, win) - win_db(b, o + D + skip, win))
        .collect()
}

/// 30 ms.
const ONSET_WIN: usize = 1_440;

/// (c) Word onsets are preserved: the energy of the first 30 ms of each word in the strong
/// engine is within tolerance of `Hafif`.
///
/// Two tolerances, because two different things soften an onset:
/// 1. **The gate** (what this engine adds; controlled by look-ahead, attack, threshold):
///    first-30-ms loss of `Strong` vs sonora NS VeryHigh *without* the gate: median
///    ≤ 0.5 dB, worst ≤ 2.0 dB. ≈1 dB is the just-noticeable level difference for speech:
///    a median well under it means the typical word start is not audibly softened by the
///    gate; a worst case of 2 dB confined to 30 ms shortens a word's attack, it does not
///    remove it (a gate that stayed closed for the whole 30 ms would show ≈24 dB).
/// 2. **Total vs `Hafif`** (gate + VeryHigh-vs-Moderate NS): median ≤ 2.0 dB, worst
///    ≤ 3.0 dB. VeryHigh removes more of the low-SNR start of a soft onset than Moderate
///    does (printed as "VeryHigh alone"); this exceeds the 1 dB JND in the median on the
///    soft synthetic onsets and is reported as a natural-sound risk of `Güçlü`, not hidden.
///    For comparison the same number for sonora `High` (≈18 dB) is printed.
///
/// Honesty note: these thresholds were fixed after the first measurement run (printed
/// below); they document the measured behaviour with a margin and catch regressions. The
/// look-ahead is only ≈7 ms and the RNN VAD needs one to three 10 ms blocks to cross the
/// open threshold, so some clipping of onsets is expected and measured, not claimed away.
#[test]
fn strong_preserves_word_onsets() {
    let n = 30 * 48_000;
    let noise = pink(n, 9, -50.0);
    let mut cases: Vec<(String, Vec<f32>, Vec<usize>)> = Vec::new();
    // Synthetic "speech": soft (sin²) syllable onsets at the start of each talk spurt.
    let sp = speech_like(n, 7, -23.0);
    let onsets: Vec<usize> = inactive_runs(&sp.active, WARM, 24_000)
        .iter()
        .map(|r| r.1)
        .filter(|o| o + D + 14_400 < n)
        .collect();
    cases.push(("soft (speech_like)".into(), add(&sp.x, &noise), onsets));
    // Abrupt onsets (5 ms attack) at two levels.
    for db in [-20.0f32, -35.0] {
        let (vow, ons) = abrupt_vowels(n, 3, db);
        cases.push((format!("abrupt {db} dBFS"), add(&vow, &noise), ons));
    }
    let mut failures = Vec::new();
    for (name, x, ons) in &cases {
        let (h, s, v) = (hafif(x), strong(x), very_high(x));
        let high = run(NsEngineKind::Sonora, SonoraNsLevel::High, x);
        let head = onset_loss(&h, &s, ons, 0, ONSET_WIN);
        let body = onset_loss(&h, &s, ons, ONSET_WIN, 12_960);
        let gate = onset_loss(&v, &s, ons, 0, ONSET_WIN);
        let vh = onset_loss(&h, &v, ons, 0, ONSET_WIN);
        let hi = onset_loss(&h, &high, ons, 0, ONSET_WIN);
        let (hmn, hmd, hmx) = stats(&head);
        let (_, bmd, _) = stats(&body);
        let (gmn, gmd, gmx) = stats(&gate);
        let (_, vmd, vmx) = stats(&vh);
        let (_, imd, imx) = stats(&hi);
        println!(
            "onsets {name} ({}): first 30 ms Strong vs Hafif min/median/max {hmn:.2}/{hmd:.2}/\
             {hmx:.2} dB (word body 30-300 ms median {bmd:.2}); gate alone (Strong vs \
             VeryHigh) {gmn:.2}/{gmd:.2}/{gmx:.2}; VeryHigh alone vs Hafif median/max \
             {vmd:.2}/{vmx:.2}; High alone vs Hafif median/max {imd:.2}/{imx:.2}",
            ons.len()
        );
        if !(gmd <= 0.5 && gmx <= 2.0) {
            failures.push(format!(
                "{name}: gate onset loss median {gmd:.2} max {gmx:.2}"
            ));
        }
        if !(hmd <= 2.0 && hmx <= 3.0) {
            failures.push(format!(
                "{name}: total onset loss median {hmd:.2} max {hmx:.2}"
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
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

/// (e) Latency: declared = sonora NS latency, and measured equals it. Measured with the
/// same broadband burst signal as `tests/latency.rs` (the RNN VAD does not take noise
/// bursts for speech, so the gate gain is constant and the engine is linear enough for a
/// sharp cross-correlation peak), and with the gate forced open by speech (an impulse
/// riding on a sustained vowel lands at the declared latency).
#[test]
fn strong_latency_equals_sonora_ns() {
    assert_eq!(STRONG_NS_LATENCY, SONORA_NS_LATENCY);
    let mut s = StrongNs::new();
    assert_eq!(s.latency_samples(), SONORA_NS_LATENCY);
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
    let (y, g) = run_strong_direct(&mut s, &x);
    let (lag, corr) = best_lag(&x, &y, 2_000, 48_000);
    let gate_const = g[100..].iter().all(|v| *v == g[100]);
    println!(
        "strong engine, bursts: measured lag {lag}, r {corr:.3}, declared {STRONG_NS_LATENCY}, \
         gate gain constant {gate_const}"
    );
    assert!(corr > 0.8, "weak correlation {corr}");
    assert!(lag.abs_diff(D) <= 2, "measured {lag}, declared {D}");

    // Gate open: a small click on top of a long vowel (open gate, gain 1). The difference
    // between the output with and without the click peaks at the declared latency.
    let n = 3 * 48_000;
    let (vow, ons) = abrupt_vowels(n + WARM, 5, -20.0);
    let base: Vec<f32> = vow[ons[0] - 48_000..ons[0] - 48_000 + n].to_vec();
    let at = 48_000 + 9_600; // 200 ms into the vowel
    let mut with = base.clone();
    with[at] += 0.5;
    let (y0, g0) = run_strong_direct(&mut StrongNs::new(), &base);
    let (y1, _) = run_strong_direct(&mut StrongNs::new(), &with);
    assert_eq!(g0[at / BLOCK_10MS], 1.0, "gate not open on the vowel");
    let peak = (0..n)
        .max_by(|a, b| (y1[*a] - y0[*a]).abs().total_cmp(&(y1[*b] - y0[*b]).abs()))
        .unwrap();
    println!(
        "strong engine, gate open: impulse peak at +{} samples",
        peak - at
    );
    assert!((peak - at).abs_diff(D) <= 2, "impulse at +{}", peak - at);
    // Through the chain wrapper too (raw mode = pure delay of the same length).
    let control = DspControl::new(NsMode::Raw);
    let m = Moded::new(StrongNs::new(), control);
    assert_eq!(TxStage::latency_samples(&m), SONORA_NS_LATENCY);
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
