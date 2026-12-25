//! Isolated worker thread for an engine that is not real-time safe (T025; ADR-005 appendix A
//! criterion 5). Owner: T008/T025.
//!
//! ```text
//! audio/TX thread (Link)                               worker thread "sv-ai-ns"
//!   exchange(block k) ── [SPSC, RING_HOPS] ──▶ engine.process
//!        │ └─ one unpark                               │
//!        ◀── result of block k−QUEUE_HOPS ── [SPSC, RESULT_HOPS] ◀┘   (late results are thrown away)
//! ```
//! - **Audio side:** [`Link::exchange`] copies into/out of pre-allocated rings, reads atomics
//!   and calls `unpark` at most once. No allocation, lock, log, wait or other system call. It
//!   never waits for the worker: a result that is not there is a miss.
//! - **Nothing accumulates:** both rings are bounded; a result is only ever used for the
//!   block it was due for; older ones are discarded, never played later. If the input ring is full
//!   the block is not handed over; the worker sees the hole in the numbering and marks the next
//!   [`SETTLE_HOPS`] results unusable (its internal state spans the hole).
//! - **Zero cost when unused:** the thread is started by the first [`Shared::request`]; the
//!   engine is built on the worker and dropped there [`IDLE_GRACE`] after it is no longer
//!   wanted. Until the first request only the (small) rings exist.
//! - **Panics** in the engine (load or process) are caught; the state becomes
//!   [`WorkerState::Failed`] until the next request.
//! - `request` locks and may spawn a thread: **control/UI thread only**.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering, fence};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use sv_core::audio::BLOCK_10MS;

/// One 10 ms block.
pub type Block = [f32; BLOCK_10MS];

/// A result is due this many blocks after its input was handed over. 2 (20 ms), not 1: the TX
/// thread sometimes handles two blocks back to back (devices whose period is not 10 ms,
/// resampled devices, a late wake-up); with 1 the second one would always be late.
pub const QUEUE_HOPS: u64 = 2;

/// Capacity of the input ring (blocks). Bounds the backlog to 40 ms.
pub const RING_HOPS: usize = 4;

/// Capacity of the result ring: a whole backlog that finishes between two exchanges (full
/// input ring, the block being processed, the block just handed over) must fit, or the
/// newest result, which is still in time, would be lost to overdue ones.
const RESULT_HOPS: usize = RING_HOPS + 2;

/// Results marked unusable after a hole in the input: the model looks back 5 frames, plus one
/// for the overlap.
pub const SETTLE_HOPS: u32 = 6;

/// The engine is dropped this long after its last block once it is no longer wanted.
pub const IDLE_GRACE: Duration = Duration::from_millis(300);

/// Engine running on the worker. Built and dropped there, so it need not be `Send`; it may
/// allocate and panic.
pub trait HopEngine {
    /// `input` → `output`. `false`: broken for good (the stage falls back).
    fn process(&mut self, input: &Block, output: &mut Block) -> bool;
}

/// Builds the engine (called on the worker). `None` = cannot be built.
pub type EngineFactory = Arc<dyn Fn() -> Option<Box<dyn HopEngine>> + Send + Sync>;

/// Whether the engine is still wanted (called on the worker).
pub type Wanted = Box<dyn Fn() -> bool + Send>;

/// Worker state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerState {
    /// No engine loaded.
    Idle,
    /// The engine is being built.
    Loading,
    /// Accepts blocks.
    Ready,
    /// Load failed, panicked or the engine broke; retried on the next request.
    Failed,
}

impl WorkerState {
    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Loading,
            2 => Self::Ready,
            3 => Self::Failed,
            _ => Self::Idle,
        }
    }
}

struct Hop {
    seq: u64,
    valid: bool,
    audio: Block,
}

/// The worker's end; taken by the thread when it starts.
struct Seed {
    input: rtrb::Consumer<Hop>,
    output: rtrb::Producer<Hop>,
    factory: EngineFactory,
    wanted: Wanted,
}

/// State shared by the audio side, the worker and the control side.
pub struct Shared {
    state: AtomicU8,
    stop: AtomicBool,
    retry: AtomicBool,
    submitted: AtomicU64,
    completed: AtomicU64,
    thread: OnceLock<Thread>,
    seed: Mutex<Option<Seed>>,
}

impl core::fmt::Debug for Shared {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Shared")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// Current state (atomic load).
    pub fn state(&self) -> WorkerState {
        WorkerState::from_u8(self.state.load(Ordering::Acquire))
    }

    /// The worker thread has been started (tests/diagnostics).
    pub fn started(&self) -> bool {
        self.thread.get().is_some()
    }

    fn set_state(&self, s: WorkerState) {
        self.state.store(s as u8, Ordering::Release);
    }

    /// Every block handed over so far has been processed. Offline runs (tests, evaluation)
    /// wait for this between blocks because they are faster than real time.
    pub fn caught_up(&self) -> bool {
        self.completed.load(Ordering::Acquire) == self.submitted.load(Ordering::Acquire)
    }

    /// The engine is wanted: starts the thread the first time, wakes it otherwise (and lets a
    /// failed engine try again). **Not for the audio thread** (lock, thread creation).
    pub fn request(self: &Arc<Self>) {
        let seed = self
            .seed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match seed {
            Some(seed) => {
                let me = Arc::clone(self);
                let spawned = thread::Builder::new()
                    .name("sv-ai-ns".into())
                    .spawn(move || worker(&me, seed));
                if spawned.is_err() {
                    self.set_state(WorkerState::Failed);
                }
            }
            None => {
                self.retry.store(true, Ordering::Release);
                self.wake();
            }
        }
    }

    /// Wakes the worker if it runs. The fence pairs with the one in [`worker`]: either this
    /// sees the thread handle or the worker sees what was stored before.
    fn wake(&self) {
        fence(Ordering::SeqCst);
        if let Some(t) = self.thread.get() {
            t.unpark();
        }
    }
}

/// The audio thread's end. Dropping it (off the audio thread) stops the worker without waiting
/// for it.
pub struct Link {
    input: rtrb::Producer<Hop>,
    output: rtrb::Consumer<Hop>,
    shared: Arc<Shared>,
    seq: u64,
}

impl core::fmt::Debug for Link {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Link")
            .field("shared", &self.shared)
            .finish_non_exhaustive()
    }
}

impl Link {
    /// Allocates the rings; starts nothing.
    pub fn new(factory: EngineFactory, wanted: Wanted) -> Self {
        let (to_worker, input) = rtrb::RingBuffer::new(RING_HOPS);
        let (output, from_worker) = rtrb::RingBuffer::new(RESULT_HOPS);
        Self {
            input: to_worker,
            output: from_worker,
            shared: Arc::new(Shared {
                state: AtomicU8::new(WorkerState::Idle as u8),
                stop: AtomicBool::new(false),
                retry: AtomicBool::new(false),
                submitted: AtomicU64::new(0),
                completed: AtomicU64::new(0),
                thread: OnceLock::new(),
                seed: Mutex::new(Some(Seed {
                    input,
                    output,
                    factory,
                    wanted,
                })),
            }),
            seq: 0,
        }
    }

    /// State shared with the control side.
    pub const fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    /// Starts a new run of blocks: results still under way can never match again, and the
    /// worker sees a hole. RT safe.
    pub fn restart(&mut self) {
        self.seq = self.seq.wrapping_add(QUEUE_HOPS + 1);
    }

    /// Hands over one block and takes the result due now (for the block [`QUEUE_HOPS`]
    /// earlier). `false`: it is late or unusable, `out` is untouched. RT safe.
    pub fn exchange(&mut self, x: &Block, out: &mut Block) -> bool {
        self.seq = self.seq.wrapping_add(1);
        let hop = Hop {
            seq: self.seq,
            valid: true,
            audio: *x,
        };
        // Full = the worker is ≥ RING_HOPS blocks behind; this block becomes a hole.
        if self.input.push(hop).is_ok() {
            self.shared.submitted.store(self.seq, Ordering::Release);
            if let Some(t) = self.shared.thread.get() {
                t.unpark();
            }
        }
        let due = self.seq.wrapping_sub(QUEUE_HOPS);
        let mut hit = false;
        // Bounded: at most a full ring, plus what the worker adds meanwhile.
        for _ in 0..=RESULT_HOPS {
            let Ok(head) = self.output.peek() else { break };
            // Not due yet (wrapping "head > due").
            if head.seq != due && head.seq.wrapping_sub(due) < u64::MAX / 2 {
                break;
            }
            if head.seq == due && head.valid {
                *out = head.audio;
                hit = true;
            }
            let _ = self.output.pop();
        }
        hit
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake();
    }
}

fn worker(sh: &Shared, mut seed: Seed) {
    let _ = sh.thread.set(thread::current());
    fence(Ordering::SeqCst);
    let mut engine: Option<Box<dyn HopEngine>> = None;
    let mut last = Instant::now();
    let mut next = None;
    let mut settle = 0u32;
    let mut out = [0.0f32; BLOCK_10MS];
    while !sh.stop.load(Ordering::Acquire) {
        if sh.retry.swap(false, Ordering::AcqRel) && sh.state() == WorkerState::Failed {
            sh.set_state(WorkerState::Idle);
        }
        let wanted = (seed.wanted)();
        let Some(e) = engine.as_mut() else {
            if !wanted || sh.state() == WorkerState::Failed {
                thread::park();
                continue;
            }
            sh.set_state(WorkerState::Loading);
            match catch_unwind(AssertUnwindSafe(|| (seed.factory)())) {
                Ok(Some(e)) => {
                    engine = Some(e);
                    next = None;
                    last = Instant::now();
                    sh.set_state(WorkerState::Ready);
                }
                _ => sh.set_state(WorkerState::Failed),
            }
            continue;
        };
        let mut broken = false;
        while let Ok(hop) = seed.input.pop() {
            if sh.stop.load(Ordering::Acquire) {
                break;
            }
            if next != Some(hop.seq) {
                settle = SETTLE_HOPS;
            }
            next = Some(hop.seq.wrapping_add(1));
            let ok = catch_unwind(AssertUnwindSafe(|| e.process(&hop.audio, &mut out)))
                .unwrap_or(false)
                && out.iter().all(|v| v.is_finite());
            if ok {
                // Full only if the audio side stopped taking results; they are late then.
                let _ = seed.output.push(Hop {
                    seq: hop.seq,
                    valid: settle == 0,
                    audio: out,
                });
            }
            settle = settle.saturating_sub(1);
            sh.completed.store(hop.seq, Ordering::Release);
            last = Instant::now();
            if !ok {
                broken = true;
                break;
            }
        }
        if broken {
            sh.set_state(WorkerState::Failed);
            discard(&mut engine);
            while let Ok(hop) = seed.input.pop() {
                sh.completed.store(hop.seq, Ordering::Release);
            }
        } else if !wanted && last.elapsed() >= IDLE_GRACE {
            sh.set_state(WorkerState::Idle);
            discard(&mut engine);
        } else {
            thread::park_timeout(IDLE_GRACE);
        }
    }
}

/// Drops the engine; a panic in its destructor must not end the worker.
fn discard(engine: &mut Option<Box<dyn HopEngine>>) {
    let _ = catch_unwind(AssertUnwindSafe(|| *engine = None));
}
