//! `Yüksek (yapay zekâ)` stage (T025): threading, fallback, latency, equivalence with the
//! stage 0 reference path. The worker is paced by the test (`caught_up`), so nothing here
//! depends on machine speed, except `measure_*` (ignored; timing).

#![cfg(feature = "ai-ns")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[cfg(debug_assertions)]
use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use common::synth::{add, best_lag, speech_like, white};
use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{NoiseSuppressor, NsMode, StageStatus, TxContext};
use sv_dsp::chain::{BlockProcessor, DspConfig, DspControl, SonoraSwitch, build_tx_chain};
use sv_dsp::fallback::{COOLDOWN_MIN, RECOVER_HITS, WARMUP_HITS};
use sv_dsp::high::{
    DECLICK_SAMPLES, DFN3_LATENCY, Dfn3, HIGH_NS_LATENCY, HighSwitch, dfn3_factory,
};
use sv_dsp::isolated::{
    Block, EngineFactory, HopEngine, Link, QUEUE_HOPS, RING_HOPS, SETTLE_HOPS, WorkerState,
};
use sv_dsp::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf, SonoraNsLevel};
use sv_dsp::strong::{EXPANDER_FLOOR_GAIN, STRONG_NS_LATENCY, StrongNs};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const WAIT: Duration = Duration::from_secs(60);

/// What a test can do to (and see of) the fake engine.
#[derive(Default)]
struct Knobs {
    loads: AtomicU32,
    drops: AtomicU32,
    /// The engine does not return from `process` while set.
    stall: AtomicBool,
    fail_load: AtomicBool,
    panic_load: AtomicBool,
    panic_process: AtomicBool,
    nan: AtomicBool,
}

/// Pure delay of the model's latency.
struct Fake {
    k: Arc<Knobs>,
    line: std::collections::VecDeque<f32>,
}

impl HopEngine for Fake {
    fn process(&mut self, input: &Block, output: &mut Block) -> bool {
        while self.k.stall.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_micros(200));
        }
        assert!(!self.k.panic_process.load(Ordering::Acquire), "test panic");
        for (o, i) in output.iter_mut().zip(input) {
            self.line.push_back(*i);
            *o = self.line.pop_front().unwrap();
        }
        if self.k.nan.load(Ordering::Acquire) {
            output[7] = f32::NAN;
        }
        true
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.k.drops.fetch_add(1, Ordering::AcqRel);
    }
}

fn fake(k: &Arc<Knobs>) -> EngineFactory {
    let k = Arc::clone(k);
    Arc::new(move || {
        k.loads.fetch_add(1, Ordering::AcqRel);
        assert!(!k.panic_load.load(Ordering::Acquire), "test panic");
        (!k.fail_load.load(Ordering::Acquire)).then(|| {
            Box::new(Fake {
                k: Arc::clone(&k),
                line: std::iter::repeat_n(0.0, DFN3_LATENCY as usize).collect(),
            }) as Box<dyn HopEngine>
        })
    })
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < WAIT, "timeout: {what}");
        std::thread::sleep(Duration::from_micros(50));
    }
}

struct Rig {
    control: DspControl,
    sw: HighSwitch,
    block: AudioFrame,
}

impl Rig {
    fn new(mode: NsMode, factory: EngineFactory) -> Self {
        let control = DspControl::new(mode);
        let inner = SonoraSwitch::new(SonoraNsLevel::Moderate, control.clone());
        let sw = HighSwitch::new(inner, &control, factory);
        Self {
            control,
            sw,
            block: AudioFrame::silence(BLOCK_10MS).unwrap(),
        }
    }

    fn wait_state(&self, s: WorkerState) {
        wait("worker state", || self.sw.worker().state() == s);
    }

    /// One block without waiting for the worker.
    fn push(&mut self, x: &[f32]) -> (StageStatus, Vec<f32>) {
        self.block.as_mut_slice().copy_from_slice(x);
        let st = self.sw.suppress(&mut self.block, &TxContext::default());
        (st, self.block.as_slice().to_vec())
    }

    /// Runs `x` with the worker always on time.
    fn run(&mut self, x: &[f32]) -> Vec<f32> {
        let mut y = Vec::with_capacity(x.len());
        for c in x.as_chunks::<BLOCK_10MS>().0.iter() {
            y.extend(self.push(c).1);
            let w = Arc::clone(self.sw.worker());
            wait("worker", || {
                w.caught_up() || w.state() != WorkerState::Ready
            });
        }
        y
    }

    /// Ready, warmed up and fully faded in.
    fn engage(&mut self, x: &[f32]) {
        self.control.set_mode(NsMode::High);
        self.wait_state(WorkerState::Ready);
        self.run(&x[..(WARMUP_HITS as usize + 20) * BLOCK_10MS]);
        assert_eq!(self.sw.sel(), 1.0);
    }
}

fn scene(blocks: usize) -> Vec<f32> {
    let n = blocks * BLOCK_10MS;
    add(&speech_like(n, 41, -20.0).x, &white(n, 42, -50.0))
}

fn tone(blocks: usize, amp: f32) -> Vec<f32> {
    (0..blocks * BLOCK_10MS)
        .map(|i| amp * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin())
        .collect()
}

fn max_step(y: &[f32]) -> f32 {
    y.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// `Ham`, `Hafif`, `Güçlü` and the switches between them are bit-identical to the stage
/// without `Yüksek`, status, latency and mode included; the model is never loaded.
#[test]
fn other_modes_are_bit_identical_and_load_nothing() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::Light, fake(&k));
    let control = DspControl::new(NsMode::Light);
    let mut plain = SonoraSwitch::new(SonoraNsLevel::Moderate, control.clone());
    let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
    let modes = [NsMode::Strong, NsMode::Raw, NsMode::Light];
    for (i, c) in scene(800).as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
        if i % 70 == 69 {
            let m = modes[(i / 70) % 3];
            rig.control.set_mode(m);
            control.set_mode(m);
        }
        if i == 500 {
            rig.sw.reset();
            NoiseSuppressor::reset(&mut plain);
        }
        let (st, y) = rig.push(c);
        b.as_mut_slice().copy_from_slice(c);
        assert_eq!(st, plain.suppress(&mut b, &TxContext::default()));
        assert!(
            y.iter()
                .zip(b.as_slice())
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "block {i}"
        );
        assert_eq!(rig.sw.latency_samples(), plain.latency_samples());
        assert_eq!(rig.sw.mode(), NoiseSuppressor::mode(&plain));
    }
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(k.loads.load(Ordering::Acquire), 0);
    assert_eq!(rig.sw.worker().state(), WorkerState::Idle);
    assert!(!rig.sw.worker().started(), "no thread either");
}

/// The model is loaded on selection (not before), dropped after leaving the mode, loaded
/// again on return, and dropped with the chain.
#[test]
fn model_lives_only_while_selected() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::Light, fake(&k));
    let x = scene(200);
    rig.run(&x[..4_800]);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(k.loads.load(Ordering::Acquire), 0);
    rig.engage(&x);
    assert_eq!(k.loads.load(Ordering::Acquire), 1);
    rig.control.set_mode(NsMode::Strong);
    rig.run(&x[..4_800]);
    assert_eq!(rig.sw.sel(), 0.0);
    rig.wait_state(WorkerState::Idle);
    wait("drop", || k.drops.load(Ordering::Acquire) == 1);
    rig.engage(&x);
    assert_eq!(k.loads.load(Ordering::Acquire), 2);
    drop(rig);
    wait("drop", || k.drops.load(Ordering::Acquire) == 2);
}

/// The thread ends with the chain, also when the model is already unloaded (then it sleeps
/// without a time limit and only the drop wakes it).
#[test]
fn worker_thread_ends_with_the_chain() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::Light, fake(&k));
    let x = scene(200);
    rig.engage(&x);
    rig.control.set_mode(NsMode::Light);
    rig.run(&x[..4_800]);
    rig.wait_state(WorkerState::Idle);
    wait("drop", || k.drops.load(Ordering::Acquire) == 1);
    std::thread::sleep(Duration::from_millis(20));
    // The thread holds the only other strong reference.
    let w = Arc::downgrade(rig.sw.worker());
    assert!(w.strong_count() >= 2);
    drop(rig);
    let t = Instant::now();
    while w.strong_count() > 0 {
        assert!(t.elapsed() < Duration::from_secs(10), "thread still there");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Every new run of blocks starts from nothing: coming back to the mode (the model may still
/// be loaded) and an engine that was loaded again after breaking both take the full
/// settling + warm-up again before they are heard.
#[test]
fn every_new_run_warms_up_in_full() {
    fn blocks_until_heard(rig: &mut Rig, x: &[f32]) -> u32 {
        let w = Arc::clone(rig.sw.worker());
        let mut n = 0;
        for c in x.as_chunks::<BLOCK_10MS>().0.iter() {
            n += 1;
            rig.push(c);
            wait("worker", || {
                w.caught_up() || w.state() != WorkerState::Ready
            });
            if rig.sw.sel() > 0.0 {
                return n;
            }
        }
        panic!("never heard");
    }
    let full = QUEUE_HOPS as u32 + SETTLE_HOPS + WARMUP_HITS;
    let k = Arc::new(Knobs::default());
    let x = scene(200);
    let mut rig = Rig::new(NsMode::High, fake(&k));
    rig.wait_state(WorkerState::Ready);
    assert_eq!(blocks_until_heard(&mut rig, &x), full);
    rig.run(&x[..4_800]);
    // Left and chosen again at once.
    rig.control.set_mode(NsMode::Light);
    rig.run(&x[..2_400]);
    assert_eq!(rig.sw.sel(), 0.0);
    rig.control.set_mode(NsMode::High);
    rig.wait_state(WorkerState::Ready);
    assert_eq!(blocks_until_heard(&mut rig, &x), full, "chosen again");
    rig.run(&x[..4_800]);
    // Broken and loaded again.
    k.nan.store(true, Ordering::Release);
    rig.push(&x[..BLOCK_10MS]);
    rig.wait_state(WorkerState::Failed);
    rig.run(&x[..4_800]);
    assert_eq!(rig.sw.sel(), 0.0);
    k.nan.store(false, Ordering::Release);
    rig.control.set_mode(NsMode::High);
    rig.wait_state(WorkerState::Ready);
    assert_eq!(blocks_until_heard(&mut rig, &x), full, "loaded again");
}

/// While the model loads and warms up, exactly the `Hafif` output (and latency) is heard.
#[test]
fn light_is_heard_until_the_model_is_warm() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    let light = DspControl::new(NsMode::Light);
    let mut plain = SonoraSwitch::new(SonoraNsLevel::Moderate, light);
    rig.wait_state(WorkerState::Ready);
    let x = scene(WARMUP_HITS as usize);
    let y = rig.run(&x);
    let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
    for (c, o) in x
        .as_chunks::<BLOCK_10MS>()
        .0
        .iter()
        .zip(y.as_chunks::<BLOCK_10MS>().0.iter())
    {
        b.as_mut_slice().copy_from_slice(c);
        let _ = plain.suppress(&mut b, &TxContext::default());
        assert_eq!(b.as_slice(), o);
    }
    assert_eq!(rig.sw.mode(), NsMode::High);
    assert_eq!(rig.sw.latency_samples(), SONORA_NS_LATENCY);
}

/// Declared = measured latency, with a pure-delay engine and with the real model.
#[test]
fn declared_latency_is_measured() {
    assert_eq!(HIGH_NS_LATENCY, 2_400);
    let x = scene(500);
    // The model's path starts with the high-pass, whose phase alone moves the correlation
    // peak; measured against the high-passed input (the fake engine has no high-pass).
    let mut hpf = SonoraHpf::new();
    let mut hp = vec![0.0f32; x.len()];
    for (i, o) in x
        .as_chunks::<BLOCK_10MS>()
        .0
        .iter()
        .zip(hp.as_chunks_mut::<BLOCK_10MS>().0)
    {
        assert!(hpf.process(i, o));
    }
    for (name, f, reference, min_r) in [
        ("fake", fake(&Arc::new(Knobs::default())), &x, 0.95),
        ("dfn3", dfn3_factory(), &hp, 0.7),
    ] {
        let mut rig = Rig::new(NsMode::High, f);
        rig.wait_state(WorkerState::Ready);
        let y = rig.run(&x);
        assert_eq!(rig.sw.latency_samples(), HIGH_NS_LATENCY, "{name}");
        let (lag, r) = best_lag(reference, &y, 4_000, 100 * BLOCK_10MS);
        assert!(r > min_r, "{name}: weak correlation {r}");
        assert!(
            lag.abs_diff(HIGH_NS_LATENCY as usize) <= 2,
            "{name}: r {r}, measured {lag}"
        );
    }
}

/// The faded-in output is the stage 0 reference path (DeepFilterNet3 on the high-passed
/// input, `Güçlü` gate decided on the input), computed here without the stage's code.
#[test]
fn output_matches_the_stage_0_reference() {
    use deep_filter_rt::tract::{DfParams, DfTract, RuntimeParams};
    let x = scene(400);
    let mut rig = Rig::new(NsMode::High, dfn3_factory());
    rig.wait_state(WorkerState::Ready);
    let y = rig.run(&x);

    let rp = RuntimeParams::default_with_ch(1).with_thresholds(-15.0, 35.0, 35.0);
    let mut df = DfTract::new(DfParams::default(), &rp).unwrap();
    let (mut hpf, mut strong) = (SonoraHpf::new(), StrongNs::new());
    let mut hp = ndarray::Array2::<f32>::zeros((1, 480));
    let mut o = ndarray::Array2::<f32>::zeros((1, 480));
    // `want[i]`: input-aligned sample i of the model; `gain[i]`: likewise for the gate.
    let (mut model, mut gain) = (Vec::new(), Vec::new());
    let mut unused = [0.0f32; 480];
    for c in x.as_chunks::<BLOCK_10MS>().0.iter() {
        assert!(hpf.process(c, hp.as_slice_mut().unwrap()));
        df.process(hp.view(), o.view_mut()).unwrap();
        model.extend_from_slice(o.as_slice().unwrap());
        let before = strong.expander().clone();
        assert!(strong.process(c, &mut unused));
        let mut g = [0.0f32; 480];
        strong.gate_curve(&mut g);
        // The curve really is the engine's own gate: starts where it was, ends where it is.
        let start = before.gain().max(EXPANDER_FLOOR_GAIN);
        assert!((g[0] - start).abs() < 0.011, "{} vs {start}", g[0]);
        assert_eq!(g[479].to_bits(), strong.expander().gain().to_bits());
        gain.extend_from_slice(&g);
    }
    let from = (WARMUP_HITS as usize + 10) * 480;
    let (mut err, mut sig, mut closed, mut open) = (0.0f64, 0.0f64, 0, 0);
    for i in from..y.len() {
        let g = gain[i - (HIGH_NS_LATENCY - STRONG_NS_LATENCY) as usize];
        closed += usize::from(g < 0.07);
        open += usize::from(g == 1.0);
        let want = model[i - QUEUE_HOPS as usize * 480] * g;
        err += f64::from(y[i] - want).powi(2);
        sig += f64::from(want).powi(2);
    }
    assert!(
        closed > 4_800 && open > 4_800,
        "gate moved: {closed} {open}"
    );
    assert!(sig > 0.0 && err <= sig * 1e-10, "err {err} sig {sig}");
}

/// The audio side (loading, warm-up, steady state, late blocks, fallback, leaving) never
/// allocates.
#[cfg(debug_assertions)]
#[test]
fn audio_side_does_not_allocate() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    rig.wait_state(WorkerState::Ready);
    let x = scene(100);
    let w = Arc::clone(rig.sw.worker());
    let mut fell = false;
    for i in 0..1_000usize {
        match i {
            150 => k.stall.store(true, Ordering::Release),
            200 => k.stall.store(false, Ordering::Release),
            900 => rig.control.set_mode(NsMode::Light),
            _ => {}
        }
        let c = &x[(i % 100) * 480..][..480];
        let (sw, block) = (&mut rig.sw, &mut rig.block);
        block.as_mut_slice().copy_from_slice(c);
        let st = assert_no_alloc(|| sw.suppress(block, &TxContext::default()));
        fell |= st == StageStatus::DeadlineFallback;
        if i == 140 {
            assert_eq!(rig.sw.sel(), 1.0);
        }
        if !(150..200).contains(&i) {
            wait("worker", || w.caught_up());
        }
    }
    assert!(fell);
    assert_eq!(rig.sw.sel(), 0.0);
    assert_no_alloc(|| rig.sw.reset());
}

/// Two blocks back to back (every time) are absorbed by the queue.
#[test]
fn back_to_back_pairs_are_on_time() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    rig.wait_state(WorkerState::Ready);
    let x = tone(200, 0.2);
    let w = Arc::clone(rig.sw.worker());
    let mut y = Vec::new();
    for pair in x.as_chunks::<960>().0 {
        for c in pair.as_chunks::<BLOCK_10MS>().0.iter() {
            y.extend(rig.push(c).1);
        }
        wait("worker", || w.caught_up());
    }
    assert_eq!(rig.sw.sel(), 1.0);
    // The fake engine is a pure delay and the gate is steady at the end: compare shapes.
    let (from, lat) = (150 * 480, HIGH_NS_LATENCY as usize);
    let g = y[from + 27] / x[from + 27 - lat];
    for i in from..y.len() {
        assert!((y[i] - g * x[i - lat]).abs() < 1e-3, "{i}");
    }
}

/// A slow engine: late blocks are replaced by the simultaneous `Hafif` audio, then the stage
/// falls back to plain `Hafif`, says so, and comes back by itself; no jump anywhere and no old
/// audio.
#[test]
fn slow_engine_falls_back_and_recovers() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    // Continuous tone: the VAD may call it speech or not; the gate ramps either way.
    let x = tone(400, 0.2);
    rig.engage(&x);
    let mut i = WARMUP_HITS as usize + 19;
    let mut next = || {
        i += 1;
        &x[(i % 300) * 480..][..480]
    };
    let mut y = Vec::new();
    k.stall.store(true, Ordering::Release);
    let mut fell_at = None;
    for n in 0..40 {
        let (st, o) = rig.push(next());
        y.extend(o);
        if st == StageStatus::DeadlineFallback && fell_at.is_none() {
            fell_at = Some(n);
        }
    }
    // Two results were still in the queue, then 20 late ones in a row.
    assert_eq!(fell_at, Some(QUEUE_HOPS as usize + 19));
    assert_eq!(rig.sw.mode(), NsMode::Light);
    assert_eq!(rig.sw.sel(), 0.0);
    assert_eq!(rig.sw.latency_samples(), SONORA_NS_LATENCY);
    k.stall.store(false, Ordering::Release);
    let w = Arc::clone(rig.sw.worker());
    let mut back_at = None;
    for n in 0..COOLDOWN_MIN as usize + 300 {
        wait("worker", || w.caught_up());
        let (st, o) = rig.push(next());
        y.extend(o);
        if st != StageStatus::DeadlineFallback && back_at.is_none() {
            back_at = Some(n);
        }
    }
    let back = back_at.expect("comes back");
    assert!(
        back >= (COOLDOWN_MIN - 40 + RECOVER_HITS) as usize,
        "hysteresis: {back}"
    );
    assert_eq!(rig.sw.sel(), 1.0);
    assert_eq!(rig.sw.latency_samples(), HIGH_NS_LATENCY);
    // Tone slope 0.2·2π·440/48000 = 0.0115; joins and fades add little.
    assert!(max_step(&y) < 0.03, "{}", max_step(&y));
}

/// One late block: `Hafif` audio of the same moment fills in (time-aligned, no jump) and
/// the stage stays engaged. Late results are never played.
#[test]
fn single_late_block_is_filled_without_a_jump() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    let x = tone(300, 0.2);
    rig.engage(&x);
    let from = WARMUP_HITS as usize + 20;
    let w = Arc::clone(rig.sw.worker());
    let mut y = Vec::new();
    for (n, c) in x[from * 480..]
        .as_chunks::<BLOCK_10MS>()
        .0
        .iter()
        .enumerate()
    {
        k.stall.store((50..53).contains(&n), Ordering::Release);
        let (st, o) = rig.push(c);
        assert_eq!(st, StageStatus::Processed);
        y.extend(o);
        if !(50..53).contains(&n) {
            wait("worker", || w.caught_up());
        }
    }
    assert_eq!(rig.sw.sel(), 1.0);
    assert!(max_step(&y) < 0.03, "{}", max_step(&y));
    // Timeline intact afterwards: still the declared latency.
    let (lag, r) = best_lag(&x[from * 480..], &y, 2_450, 60 * 480);
    // A tone correlates every period (109.09 samples): accept the declared lag modulo it.
    let off = (HIGH_NS_LATENCY as f32 - lag as f32) / (48_000.0 / 440.0);
    assert!(r > 0.99 && (off - off.round()).abs() < 0.05, "{lag} {r}");
}

/// What fills a late block is exactly the `Hafif` output of the same moment under the gate of
/// the same moment: with speech, and with noise only (gate closed: a late block must not let
/// the noise through).
#[test]
fn late_block_is_filled_with_the_same_moment() {
    let gain = late_block_fill(&scene(200));
    assert!(gain > 0.9, "gate open at some point: {gain}");
    let gain = late_block_fill(&white(200 * BLOCK_10MS, 43, -40.0));
    assert!(gain < 0.07, "gate closed throughout: {gain}");
}

/// Returns the largest gate gain in the checked range.
fn late_block_fill(x: &[f32]) -> f32 {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    rig.wait_state(WorkerState::Ready);
    let mut light = SonoraSwitch::new(SonoraNsLevel::Moderate, DspControl::new(NsMode::Light));
    let mut strong = StrongNs::new();
    let (mut l, mut g, mut y) = (Vec::new(), Vec::new(), Vec::new());
    let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
    let mut unused = [0.0f32; BLOCK_10MS];
    let w = Arc::clone(rig.sw.worker());
    // Blocks 101..=106 are due while the worker stands still or have to settle after it.
    let late = 101 + QUEUE_HOPS as usize..107;
    for (n, c) in x.as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
        b.as_mut_slice().copy_from_slice(c);
        let _ = light.suppress(&mut b, &TxContext::default());
        l.extend_from_slice(b.as_slice());
        assert!(strong.process(c, &mut unused));
        let mut curve = [0.0f32; BLOCK_10MS];
        strong.gate_curve(&mut curve);
        g.extend_from_slice(&curve);
        let stalled = (101..107).contains(&n);
        k.stall.store(stalled, Ordering::Release);
        y.extend(rig.push(c).1);
        if !stalled {
            wait("worker", || w.caught_up());
        }
    }
    assert_eq!(rig.sw.sel(), 1.0);
    let (dl, dg) = (
        (HIGH_NS_LATENCY - SONORA_NS_LATENCY) as usize,
        (HIGH_NS_LATENCY - STRONG_NS_LATENCY) as usize,
    );
    let (mut peak, mut gain) = (0.0f32, 0.0f32);
    for i in late.start * BLOCK_10MS + DECLICK_SAMPLES as usize..late.end * BLOCK_10MS {
        let want = l[i - dl] * g[i - dg];
        peak = peak.max(l[i - dl].abs());
        gain = gain.max(g[i - dg]);
        assert!((y[i] - want).abs() < 1e-6, "{i}: {} {want}", y[i]);
    }
    assert!(peak > 1e-3, "not silence: {peak}");
    gain
}

/// The link alone, with numbered blocks: a result is only ever returned for the block it is
/// due for; what is late, follows a hole or belongs to an earlier run is never returned.
#[test]
fn link_returns_the_due_result_or_nothing() {
    /// Returns its input; can be held.
    struct Echo(Arc<Knobs>);
    impl HopEngine for Echo {
        fn process(&mut self, input: &Block, output: &mut Block) -> bool {
            while self.0.stall.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_micros(200));
            }
            *output = *input;
            true
        }
    }
    let k = Arc::new(Knobs::default());
    let e = Arc::clone(&k);
    let mut link = Link::new(
        Arc::new(move || Some(Box::new(Echo(Arc::clone(&e))) as Box<dyn HopEngine>)),
        Box::new(|| true),
    );
    let sh = Arc::clone(link.shared());
    sh.request();
    wait("ready", || sh.state() == WorkerState::Ready);
    let mut n = 0u32;
    let mut step = |link: &mut Link, on_time: bool| -> bool {
        n += 1;
        let mut out = [-1.0f32; BLOCK_10MS];
        let hit = link.exchange(&[n as f32; BLOCK_10MS], &mut out);
        // Exactly the due block, or untouched.
        let want = if hit {
            (n - QUEUE_HOPS as u32) as f32
        } else {
            -1.0
        };
        assert!(out.iter().all(|v| *v == want), "block {n}: {}", out[0]);
        if on_time {
            wait("worker", || sh.caught_up());
        }
        hit
    };
    let settle = (QUEUE_HOPS as u32 + SETTLE_HOPS) as usize;
    // Start: the first results settle, then every one is on time.
    let hits: Vec<bool> = (0..30).map(|_| step(&mut link, true)).collect();
    assert!(hits[..settle].iter().all(|h| !h) && hits[settle..].iter().all(|h| *h));
    // Late without a hole (ring not full): hits again as soon as the worker has caught up.
    // Repeated: the worker may finish the next block before the overdue results are thrown
    // away, and that one must not get lost (result ring too small).
    for _ in 0..200 {
        k.stall.store(true, Ordering::Release);
        let hits: Vec<bool> = (0..RING_HOPS).map(|_| step(&mut link, false)).collect();
        assert_eq!(hits, [true, true, false, false]);
        k.stall.store(false, Ordering::Release);
        wait("worker", || sh.caught_up());
        assert!((0..5).all(|_| step(&mut link, true)));
    }
    // With a hole: everything up to the settled state is refused.
    k.stall.store(true, Ordering::Release);
    for _ in 0..RING_HOPS + 5 {
        step(&mut link, false);
    }
    k.stall.store(false, Ordering::Release);
    wait("worker", || sh.caught_up());
    let hits: Vec<bool> = (0..30).map(|_| step(&mut link, true)).collect();
    assert!(
        hits[..settle].iter().all(|h| !h) && hits[settle..].iter().all(|h| *h),
        "{hits:?}"
    );
    // A new run: nothing of the old one.
    link.restart();
    let hits: Vec<bool> = (0..30).map(|_| step(&mut link, true)).collect();
    assert!(
        hits[..settle].iter().all(|h| !h) && hits[settle..].iter().all(|h| *h),
        "{hits:?}"
    );
}

/// A hole in the input (ring full) makes the following results unusable until the model
/// state is past it, and a restarted run never matches old results.
#[test]
fn overflow_is_a_hole_not_a_backlog() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    let x = scene(300);
    rig.engage(&x);
    k.stall.store(true, Ordering::Release);
    // 1 in the engine + RING_HOPS queued; the rest is dropped. Stay under the fallback limit.
    for c in x.as_chunks::<BLOCK_10MS>().0.iter().take(RING_HOPS + 4) {
        rig.push(c);
    }
    k.stall.store(false, Ordering::Release);
    let w = Arc::clone(rig.sw.worker());
    wait("worker", || w.caught_up());
    assert_eq!(rig.sw.sel(), 1.0);
    // From here a marker the fake engine passes through; while results are unusable the
    // time-aligned Hafif is heard, so the marker still arrives exactly once and on time.
    let mut m = vec![0.0f32; 60 * 480];
    for (i, s) in m[20 * 480..22 * 480].iter_mut().enumerate() {
        *s = 0.3 * (std::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin();
    }
    let y = rig.run(&m);
    let (lag, r) = best_lag(&m, &y, 4_000, 0);
    assert!(
        lag.abs_diff(HIGH_NS_LATENCY as usize) <= 2 && r > 0.8,
        "{lag} {r}"
    );
}

/// A broken engine (load fails or panics, `process` panics or returns NaN) means `Hafif`,
/// reported; selecting the mode again retries.
#[test]
fn broken_engine_means_light_and_can_be_retried() {
    let x = scene(300);
    type Knob = fn(&Knobs) -> &AtomicBool;
    let cases: [(&str, Knob, bool); 4] = [
        ("load fails", |k| &k.fail_load, true),
        ("load panics", |k| &k.panic_load, true),
        ("process panics", |k| &k.panic_process, false),
        ("NaN", |k| &k.nan, false),
    ];
    for (name, knob, at_load) in cases {
        let k = Arc::new(Knobs::default());
        let mut rig = Rig::new(NsMode::Light, fake(&k));
        if at_load {
            knob(&k).store(true, Ordering::Release);
            rig.control.set_mode(NsMode::High);
        } else {
            rig.engage(&x);
            knob(&k).store(true, Ordering::Release);
            for c in x.as_chunks::<BLOCK_10MS>().0.iter().take(3) {
                rig.push(c);
            }
        }
        rig.wait_state(WorkerState::Failed);
        assert!(rig.control.high_failed(), "{name}");
        let mut st = StageStatus::Processed;
        for c in x.as_chunks::<BLOCK_10MS>().0.iter().take(60) {
            let (s, y) = rig.push(c);
            st = s;
            assert!(y.iter().all(|v| v.is_finite()), "{name}");
        }
        assert_eq!(st, StageStatus::DeadlineFallback, "{name}");
        assert_eq!(rig.sw.sel(), 0.0, "{name}");
        assert_eq!(rig.sw.mode(), NsMode::Light, "{name}");
        assert_eq!(rig.sw.latency_samples(), SONORA_NS_LATENCY, "{name}");
        // Not retried by itself.
        let loads = k.loads.load(Ordering::Acquire);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(k.loads.load(Ordering::Acquire), loads, "{name}");
        knob(&k).store(false, Ordering::Release);
        rig.engage(&x);
        assert!(!rig.control.high_failed(), "{name}");
    }
}

/// Entering and leaving `Yüksek` from/to every mode: no step beyond the two signals' own.
#[test]
fn mode_switches_are_free_of_jumps() {
    let k = Arc::new(Knobs::default());
    let x = tone(600, 0.2);
    for other in [NsMode::Raw, NsMode::Light, NsMode::Strong] {
        let mut rig = Rig::new(other, fake(&k));
        rig.run(&x[..100 * 480]);
        rig.control.set_mode(NsMode::High);
        rig.wait_state(WorkerState::Ready);
        let mut y = rig.run(&x[100 * 480..250 * 480]);
        assert_eq!(rig.sw.sel(), 1.0);
        assert_eq!(rig.sw.latency_samples(), HIGH_NS_LATENCY);
        rig.control.set_mode(other);
        y.extend(rig.run(&x[250 * 480..350 * 480]));
        assert_eq!(rig.sw.sel(), 0.0);
        assert!(max_step(&y) < 0.03, "{other:?}: {}", max_step(&y));
        assert!(y.iter().all(|v| v.abs() < 0.45), "{other:?}");
    }
}

/// Mute: the pipeline feeds zeros and holds back `latency_samples` after unmuting; nothing
/// said before the mute may come out after that (pure-delay engine: exactly nothing but
/// the `Hafif` filter tail; the reported latency covers the fade-out as well).
#[test]
fn audio_from_before_a_mute_does_not_outlive_the_declared_latency() {
    let k = Arc::new(Knobs::default());
    let mut rig = Rig::new(NsMode::High, fake(&k));
    let x = scene(300);
    rig.engage(&x);
    let zeros = vec![0.0f32; 40 * 480];
    let y = rig.run(&zeros);
    let peak = |v: &[f32]| v.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(peak(&y[HIGH_NS_LATENCY as usize..]) < 1e-6);
    // Leaving the mode while it is still audible: the long latency stays declared.
    rig.control.set_mode(NsMode::Light);
    rig.push(&zeros[..480]);
    assert!(rig.sw.sel() > 0.0);
    assert_eq!(rig.sw.latency_samples(), HIGH_NS_LATENCY);
    rig.run(&zeros[..1_440]);
    assert_eq!(rig.sw.latency_samples(), SONORA_NS_LATENCY);
}

/// The product chain selects the stage: `Yüksek` is a mode of its own there.
#[test]
fn product_chain_offers_high() {
    let control = DspControl::new(NsMode::High);
    let chain = build_tx_chain(&DspConfig::default(), &control).unwrap();
    assert_eq!(
        chain.noise_suppressor.as_ref().unwrap().mode(),
        NsMode::High
    );
    drop(chain);
    assert!(!control.high_failed());
}

/// Digital silence and near-silence for longer than the model's own silence shortcut keep
/// the output finite and the engine alive.
#[test]
fn silence_keeps_the_model_alive() {
    let mut rig = Rig::new(NsMode::High, dfn3_factory());
    rig.wait_state(WorkerState::Ready);
    let mut x = vec![0.0f32; 100 * 480];
    x.extend(white(50 * 480, 3, -95.0));
    x.extend(scene(50));
    let y = rig.run(&x);
    assert!(y.iter().all(|v| v.is_finite()));
    assert_eq!(rig.sw.sel(), 1.0);
    assert_eq!(rig.sw.worker().state(), WorkerState::Ready);
}

/// Timing of the engine alone (release; run by hand):
/// `cargo test --release -p sv-dsp --test high -- --ignored --nocapture measure`
#[test]
#[ignore = "timing measurement, run by hand in release"]
fn measure_engine_and_load() {
    let t = Instant::now();
    let mut e = Dfn3::load().unwrap();
    println!("load {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    let x = scene(3_000);
    let mut o = [0.0f32; 480];
    let mut us: Vec<f64> = Vec::new();
    for c in x.as_chunks::<BLOCK_10MS>().0.iter() {
        let t = Instant::now();
        assert!(e.process(c, &mut o));
        us.push(t.elapsed().as_secs_f64() * 1e6);
    }
    us.drain(..200);
    us.sort_by(f64::total_cmp);
    let q = |f: f64| us[((us.len() - 1) as f64 * f) as usize];
    println!(
        "hop us: p50 {:.0} p99 {:.0} max {:.0}",
        q(0.5),
        q(0.99),
        q(1.0)
    );
}

/// The stage in real time (10 ms per block, 30 s): late blocks, audio-side cost, CPU of the
/// worker (Linux). Run by hand like [`measure_engine_and_load`].
#[test]
#[ignore = "timing measurement, run by hand in release"]
fn measure_real_time() {
    let mut rig = Rig::new(NsMode::High, dfn3_factory());
    let x = scene(3_000);
    let start = Instant::now();
    let (mut us, mut engaged, mut falls) = (Vec::new(), 0u32, 0u32);
    for (n, c) in x.as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
        let due = start + Duration::from_millis(10 * n as u64);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let t = Instant::now();
        rig.block.as_mut_slice().copy_from_slice(c);
        let st = rig.sw.suppress(&mut rig.block, &TxContext::default());
        us.push(t.elapsed().as_secs_f64() * 1e6);
        engaged += u32::from(rig.sw.sel() >= 1.0);
        falls += u32::from(st == StageStatus::DeadlineFallback);
        if n == 100 || n == 2_999 {
            println!("block {n}: worker CPU ticks (10 ms) {:?}", worker_ticks());
        }
    }
    us.sort_by(f64::total_cmp);
    println!(
        "audio side us: p50 {:.0} p99 {:.0} max {:.0}; blocks engaged {engaged}, fallen {falls}",
        us[us.len() / 2],
        us[us.len() * 99 / 100],
        us[us.len() - 1]
    );
}

/// utime + stime of the thread "sv-ai-ns" (Linux).
fn worker_ticks() -> Option<u64> {
    std::fs::read_dir("/proc/self/task").ok()?.find_map(|d| {
        let s = std::fs::read_to_string(d.ok()?.path().join("stat")).ok()?;
        let (name, rest) = s.split_once('(')?.1.rsplit_once(") ")?;
        let f: Vec<&str> = rest.split(' ').collect();
        (name == "sv-ai-ns")
            .then(|| Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?))?
    })
}
