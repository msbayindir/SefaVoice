//! `Yüksek (yapay zekâ)` / `High (AI)` noise suppression (T025). Owner: T008/T025. Only with
//! the `ai-ns` feature.
//!
//! ```text
//!          ┌── Hafif/Güçlü/Ham (`SonoraSwitch`, unchanged) ──┬─────────────────────── ×(1−sel) ─┐
//! input ───┤                                                 └─ delay 2066 ─┐                   + ─→
//!          └─ [worker thread: HPF → DeepFilterNet3] ── 2 blocks later ──────┴─ × gate ── ×sel ──┘
//! ```
//! - **Engine:** standard DeepFilterNet3 (`deep-filter-rt`, tract; weights embedded) on the
//!   isolated worker ([`crate::isolated`]), because it allocates on every hop.
//! - **Gate:** the gain curve of the running `Güçlü` engine ([`StrongNs::gate_curve`]; decided
//!   on the noisy input), delayed so it meets the same audio as in `Güçlü`.
//! - **Late block:** the `Hafif` output **of the same moment** (delayed to this path's
//!   latency, same gate) is used for that block, so nothing is skipped or repeated; the join
//!   is smoothed over [`DECLICK_SAMPLES`]. Repeated lateness: [`crate::fallback`] → plain
//!   `Hafif` (its own short latency), [`StageStatus::DeadlineFallback`], later retried.
//! - **Loading / warm-up:** plain `Hafif` is heard until the model has been on time for
//!   [`WARMUP_HITS`](crate::fallback::WARMUP_HITS) blocks in a row.
//! - **Latency:** [`HIGH_NS_LATENCY`] while this path is (or is fading) in, else that of
//!   [`SonoraSwitch`]. Entering/leaving crossfades two paths of different delay over
//!   [`CROSSFADE_SAMPLES`]: like `Güçlü` ↔ `Hafif`, a one-off comb filter and a repeat/skip
//!   (here ≈ 43 ms / 33 ms).
//! - **Other modes:** nothing runs but one atomic load and two compares; the output of
//!   `Ham`/`Hafif`/`Güçlü` is that of `SonoraSwitch`, untouched.
//!
//! Limits: sounds that overlap speech are only partly removed (stage 0: −3…−4 dB median on
//! real recordings).

use std::sync::{Arc, Mutex, PoisonError, Weak};

use deep_filter_rt::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{NoiseSuppressor, NsMode, StageStatus, TxContext};

use crate::chain::{
    BlockProcessor, CROSSFADE_SAMPLES, DelayLine, DspControl, SonoraSwitch, approach,
    flush_denormals,
};
use crate::fallback::DeadlineGuard;
use crate::isolated::{Block, EngineFactory, HopEngine, Link, QUEUE_HOPS, Shared, WorkerState};
use crate::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf};
use crate::strong::STRONG_NS_LATENCY;
#[cfg(doc)]
use crate::strong::StrongNs;

/// Algorithmic latency of DeepFilterNet3 (samples; 30 ms: STFT overlap + 2 look-ahead frames).
pub const DFN3_LATENCY: u32 = 1_440;

/// Declared latency of the `Yüksek` path: the model plus the queue to the worker = 2400
/// samples (50 ms), 2066 samples (43 ms) more than `Hafif`.
pub const HIGH_NS_LATENCY: u32 = DFN3_LATENCY + QUEUE_HOPS as u32 * BLOCK_10MS as u32;

// The interface text says "about 43 ms later than Hafif" (`sv-app` `MODE_HIGH_HINT`).
const _: () = assert!(HIGH_NS_LATENCY - SONORA_NS_LATENCY == 2_066);

/// Length of the smoothing where the path changes between model output and `Hafif` (5 ms).
pub const DECLICK_SAMPLES: u32 = 240;

const _: () = assert!(HIGH_NS_LATENCY > STRONG_NS_LATENCY && STRONG_NS_LATENCY > SONORA_NS_LATENCY);

/// Workers of the chains built with one [`DspControl`]. Control/UI thread only.
#[derive(Debug, Default)]
pub struct Workers(Mutex<Vec<Weak<Shared>>>);

impl Workers {
    fn live(&self) -> Vec<Arc<Shared>> {
        let mut list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|w| w.strong_count() > 0);
        list.iter().filter_map(Weak::upgrade).collect()
    }

    fn add(&self, s: &Arc<Shared>) {
        let mut list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|w| w.strong_count() > 0);
        list.push(Arc::downgrade(s));
    }

    pub(crate) fn request(&self) {
        for s in self.live() {
            s.request();
        }
    }

    pub(crate) fn failed(&self) -> bool {
        // The newest chain is the running one.
        self.live()
            .last()
            .is_some_and(|s| s.state() == WorkerState::Failed)
    }
}

/// DeepFilterNet3 behind the same ≈80 Hz high-pass as the other engines (zero latency).
/// Thresholds are upstream's command-line defaults (stage 0 settings).
pub struct Dfn3 {
    hpf: SonoraHpf,
    model: DfTract,
    hp: Box<Block>,
}

impl core::fmt::Debug for Dfn3 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Dfn3").finish_non_exhaustive()
    }
}

impl Dfn3 {
    /// Loads the embedded model (slow, allocates, may panic: worker only). `None`: the model
    /// is not what the stage was built for.
    pub fn load() -> Option<Self> {
        let rp = RuntimeParams::default_with_ch(1).with_thresholds(-15.0, 35.0, 35.0);
        let model = DfTract::new(DfParams::default(), &rp).ok()?;
        (model.ch == 1 && model.hop_size == BLOCK_10MS && model.delay() == DFN3_LATENCY as usize)
            .then(|| Self {
                hpf: SonoraHpf::new(),
                model,
                hp: Box::new([0.0; BLOCK_10MS]),
            })
    }
}

impl HopEngine for Dfn3 {
    fn process(&mut self, input: &Block, output: &mut Block) -> bool {
        if !BlockProcessor::process(&mut self.hpf, input, &mut self.hp[..]) {
            return false;
        }
        let shape = (1, BLOCK_10MS);
        match (
            ArrayView2::from_shape(shape, &self.hp[..]),
            ArrayViewMut2::from_shape(shape, &mut output[..]),
        ) {
            (Ok(i), Ok(o)) => self.model.process(i, o).is_ok(),
            _ => false,
        }
    }
}

/// The product engine.
pub fn dfn3_factory() -> EngineFactory {
    Arc::new(|| Dfn3::load().map(|e| Box::new(e) as Box<dyn HopEngine>))
}

/// Product NS stage with `Yüksek`: wraps [`SonoraSwitch`] (module docs).
pub struct HighSwitch {
    inner: SonoraSwitch,
    control: DspControl,
    link: Link,
    guard: DeadlineGuard,
    /// `Hafif` output, delayed to this path's latency.
    light: DelayLine,
    /// Gate gain, delayed to this path's latency.
    gate: DelayLine,
    /// Weight of this path (0 = `SonoraSwitch` untouched).
    sel: f32,
    target: f32,
    feeding: bool,
    /// The previous block came from the model.
    from_model: bool,
    /// Last source sample (before the gate) and the correction being faded out.
    last: f32,
    jump: f32,
    jump_left: u32,
    input: Box<Block>,
    model: Box<Block>,
    curve: Box<Block>,
}

impl core::fmt::Debug for HighSwitch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HighSwitch")
            .field("sel", &self.sel)
            .field("guard", &self.guard)
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

impl HighSwitch {
    /// Builds the stage (allocates; off the audio thread). The worker starts at once if
    /// `Yüksek` is already selected, otherwise when [`DspControl::set_mode`] selects it.
    pub fn new(inner: SonoraSwitch, control: &DspControl, factory: EngineFactory) -> Self {
        let mode = control.clone();
        // The worker must not keep the list alive that points back to it: only `Weak`s there.
        let link = Link::new(factory, Box::new(move || mode.mode() == NsMode::High));
        // Listed first, then the mode is read: a concurrent `set_mode(High)` is seen by one of
        // the two (`request` may run twice).
        control.high_workers().add(link.shared());
        if control.mode() == NsMode::High {
            link.shared().request();
        }
        Self {
            inner,
            control: control.clone(),
            link,
            guard: DeadlineGuard::new(),
            light: DelayLine::new((HIGH_NS_LATENCY - SONORA_NS_LATENCY) as usize),
            gate: DelayLine::new((HIGH_NS_LATENCY - STRONG_NS_LATENCY) as usize),
            sel: 0.0,
            target: 0.0,
            feeding: false,
            from_model: false,
            last: 0.0,
            jump: 0.0,
            jump_left: 0,
            input: Box::new([0.0; BLOCK_10MS]),
            model: Box::new([0.0; BLOCK_10MS]),
            curve: Box::new([0.0; BLOCK_10MS]),
        }
    }

    /// Weight of the `Yüksek` path (tests/diagnostics).
    pub fn sel(&self) -> f32 {
        self.sel
    }

    /// Worker state shared with the control side (tests/evaluation).
    pub fn worker(&self) -> &Arc<Shared> {
        self.link.shared()
    }

    fn failed(&self) -> bool {
        self.link.shared().state() == WorkerState::Failed
    }

    fn fallen(&self) -> bool {
        self.control.mode() == NsMode::High && (self.guard.fallen() || self.failed())
    }

    fn run(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> StageStatus {
        let want = self.control.mode() == NsMode::High;
        if !want && self.sel <= 0.0 {
            if self.feeding || self.guard.fallen() {
                self.feeding = false;
                self.guard = DeadlineGuard::new();
            }
            self.target = 0.0;
            return self.inner.suppress(block, ctx);
        }
        let Ok(input) = <&Block>::try_from(block.as_slice()) else {
            // Not a 10 ms block (contract violation): like the inner stage, leave it alone.
            return self.inner.suppress(block, ctx);
        };
        self.input.copy_from_slice(input);
        let status = self.inner.suppress(block, ctx);
        self.inner.strong().gate_curve(&mut self.curve);

        let ready = self.link.shared().state() == WorkerState::Ready;
        // After the mode was left, the model is fed until it has faded out.
        let feed = ready && self.guard.feeds() && (want || self.feeding);
        if feed && !self.feeding {
            self.link.restart();
        }
        self.feeding = feed;
        let hit = feed && self.link.exchange(&self.input, &mut self.model);
        if want && ready {
            self.guard.observe(hit);
        } else if want && !self.guard.fallen() {
            // Loading (again): the next engine warms up from the start.
            self.guard = DeadlineGuard::new();
        }
        self.target = if want && ready && self.guard.engaged() {
            1.0
        } else {
            0.0
        };
        self.mix(block.as_mut_slice(), hit);
        if self.fallen() {
            StageStatus::DeadlineFallback
        } else {
            status
        }
    }

    /// `y`: the inner stage's output, replaced by the crossfade with this path.
    fn mix(&mut self, y: &mut [f32], hit: bool) {
        let step = 1.0 / CROSSFADE_SAMPLES as f32;
        let mut first = true;
        for ((s, m), g) in y.iter_mut().zip(self.model.iter()).zip(self.curve.iter()) {
            let light = self.light.tick(*s);
            let gain = self.gate.tick(*g);
            let src = if hit { *m } else { light };
            if first {
                first = false;
                if hit != self.from_model {
                    self.from_model = hit;
                    self.jump = self.last - src;
                    self.jump_left = DECLICK_SAMPLES;
                }
            }
            let src = if self.jump_left > 0 {
                let w = self.jump_left as f32 / DECLICK_SAMPLES as f32;
                self.jump_left -= 1;
                src + self.jump * w
            } else {
                src
            };
            self.last = src;
            self.sel = approach(self.sel, self.target, step);
            let out = src * gain;
            if self.sel >= 1.0 {
                *s = out;
            } else if self.sel > 0.0 {
                *s = out * self.sel + *s * (1.0 - self.sel);
            }
        }
        if self.sel > 0.0 {
            let _ = flush_denormals(y);
        }
    }
}

impl NoiseSuppressor for HighSwitch {
    /// `Yüksek` while selected (also while loading), `Hafif` after a fallback.
    fn mode(&self) -> NsMode {
        if self.fallen() {
            NsMode::Light
        } else {
            self.control.effective_mode()
        }
    }

    /// The longer one as long as anything of the `Yüksek` path can be heard (mute flushing
    /// in the pipeline relies on it).
    fn latency_samples(&self) -> u32 {
        if self.sel > 0.0 || self.target > 0.0 {
            HIGH_NS_LATENCY
        } else {
            self.inner.latency_samples()
        }
    }

    fn suppress(&mut self, block: &mut AudioFrame, ctx: &TxContext) -> StageStatus {
        self.run(block, ctx)
    }

    /// Same contract as [`SonoraSwitch`]'s `reset`; `Yüksek` warms up again through `Hafif`.
    fn reset(&mut self) {
        self.inner.reset();
        self.light.clear();
        self.gate.clear();
        self.guard = DeadlineGuard::new();
        self.feeding = false;
        self.from_model = false;
        self.sel = 0.0;
        self.target = 0.0;
        self.last = 0.0;
        self.jump_left = 0;
    }
}
