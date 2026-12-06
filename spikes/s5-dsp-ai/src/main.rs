//! T000 / S5 spike: per-frame cost of the DSP / AI candidates on Windows MSVC.
//!
//! * sonora 0.3 (pure-Rust WebRTC APM): HPF + NS + AGC2, with AEC3 off / on,
//!   internal processing rate 32 kHz (default) and 48 kHz; 48 kHz mono 10 ms.
//! * nnnoiseless 0.5 (RNNoise port): 48 kHz mono 10 ms (480 samples).
//! * DeepFilterNet3 via libDF + tract: model load time, heap / working set,
//!   hop size, reported algorithmic delay, per-hop time, RTF, measured lag.
//!
//! For every engine: per-frame wall time (median / p99 / max), warm-up (first
//! 5 s) separately, and heap allocations made by the processing call on the
//! calling thread (counting global allocator).
//!
//! Throwaway spike code. Inputs are SYNTHETIC (see signals.rs), NOT speech.

mod signals;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

// ---------------------------------------------------------------------------
// Counting allocator: per-thread allocation count, process-wide live / peak
// heap bytes.

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}
static CUR_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

fn note_alloc(size: usize) {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
    let now = CUR_BYTES.fetch_add(size, Ordering::Relaxed) + size;
    PEAK_BYTES.fetch_max(now, Ordering::Relaxed);
}

struct Counting;

// SAFETY: every call is forwarded unchanged to the system allocator; the
// wrapper only updates counters (no allocation, no locking).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc(layout);
        if !p.is_null() {
            note_alloc(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(layout);
        if !p.is_null() {
            note_alloc(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        CUR_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let q = System.realloc(ptr, layout, new_size);
        if !q.is_null() {
            let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
            if new_size >= layout.size() {
                let now = CUR_BYTES.fetch_add(new_size - layout.size(), Ordering::Relaxed)
                    + (new_size - layout.size());
                PEAK_BYTES.fetch_max(now, Ordering::Relaxed);
            } else {
                CUR_BYTES.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn thread_allocs() -> u64 {
    ALLOCS.try_with(|c| c.get()).unwrap_or(0)
}

fn heap_now() -> usize {
    CUR_BYTES.load(Ordering::Relaxed)
}

fn heap_peak() -> usize {
    PEAK_BYTES.load(Ordering::Relaxed)
}

fn reset_heap_peak() {
    PEAK_BYTES.store(CUR_BYTES.load(Ordering::Relaxed), Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Process memory (Win32 K32GetProcessMemoryInfo, kernel32).

#[cfg(windows)]
mod winmem {
    #[repr(C)]
    #[derive(Default)]
    #[allow(non_snake_case, dead_code)] // Win32 PROCESS_MEMORY_COUNTERS layout; not all fields read
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    #[allow(non_snake_case, dead_code)] // Win32 THREADENTRY32 layout; not all fields read
    struct ThreadEntry32 {
        dwSize: u32,
        cntUsage: u32,
        th32ThreadID: u32,
        th32OwnerProcessID: u32,
        tpBasePri: i32,
        tpDeltaPri: i32,
        dwFlags: u32,
    }

    const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Thread32First(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(
            process: isize,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    /// (working set, peak working set, private commit, peak private commit) in bytes.
    pub fn query() -> Option<(usize, usize, usize, usize)> {
        let cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        let mut c = ProcessMemoryCounters {
            cb,
            ..Default::default()
        };
        // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no
        // closing; `c` is a valid, correctly sized PROCESS_MEMORY_COUNTERS.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, cb) };
        if ok == 0 {
            None
        } else {
            Some((
                c.WorkingSetSize,
                c.PeakWorkingSetSize,
                c.PagefileUsage,
                c.PeakPagefileUsage,
            ))
        }
    }

    /// Number of threads currently owned by this process (Toolhelp32 snapshot).
    pub fn thread_count() -> Option<usize> {
        // SAFETY: plain Win32 calls; the snapshot handle is checked and closed;
        // `e` is a correctly sized THREADENTRY32 with dwSize set.
        unsafe {
            let pid = GetCurrentProcessId();
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE || snap == 0 {
                return None;
            }
            let mut e = ThreadEntry32 {
                dwSize: std::mem::size_of::<ThreadEntry32>() as u32,
                ..Default::default()
            };
            let mut n = 0usize;
            let mut ok = Thread32First(snap, &mut e);
            while ok != 0 {
                if e.th32OwnerProcessID == pid {
                    n += 1;
                }
                ok = Thread32Next(snap, &mut e);
            }
            CloseHandle(snap);
            Some(n)
        }
    }
}

#[cfg(not(windows))]
mod winmem {
    pub fn query() -> Option<(usize, usize, usize, usize)> {
        None
    }
    pub fn thread_count() -> Option<usize> {
        None
    }
}

fn mem_line(label: &str) -> String {
    match winmem::query() {
        Some((ws, pws, pb, ppb)) => format!(
            "{label}: working set {:.1} MiB (peak {:.1}), private {:.1} MiB (peak {:.1}), heap live {:.1} MiB, process threads {:?}",
            mib(ws),
            mib(pws),
            mib(pb),
            mib(ppb),
            mib(heap_now()),
            winmem::thread_count()
        ),
        None => format!("{label}: process memory unavailable, heap live {:.1} MiB", mib(heap_now())),
    }
}

fn mib(b: usize) -> f64 {
    b as f64 / (1024.0 * 1024.0)
}

// ---------------------------------------------------------------------------
// Statistics.

const SR: usize = 48_000;
const FRAME_10MS: usize = 480;
const SECONDS: usize = 60;
const WARMUP_FRAMES: usize = 500; // first 5 s at 10 ms
                                  // nnnoiseless processes exactly one 10 ms frame per call.
const _: () = assert!(nnnoiseless::DenoiseState::FRAME_SIZE == FRAME_10MS);

#[derive(Default, Clone, Copy, Debug)]
struct Pct {
    n: usize,
    median_us: f64,
    p99_us: f64,
    max_us: f64,
    mean_us: f64,
}

fn pct(v: &[u64]) -> Pct {
    if v.is_empty() {
        return Pct::default();
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let at = |q: f64| {
        let idx = ((q * (s.len() - 1) as f64).round() as usize).min(s.len() - 1);
        s[idx] as f64 / 1000.0
    };
    Pct {
        n: s.len(),
        median_us: at(0.5),
        p99_us: at(0.99),
        max_us: s[s.len() - 1] as f64 / 1000.0,
        mean_us: s.iter().sum::<u64>() as f64 / s.len() as f64 / 1000.0,
    }
}

/// Per-frame record of one engine run.
struct Rec {
    name: String,
    frame_ms: f64,
    ns: Vec<u64>,
    allocs: Vec<u64>,
}

impl Rec {
    fn new(name: &str, frame_ms: f64, n: usize) -> Self {
        Rec {
            name: name.to_string(),
            frame_ms,
            ns: Vec::with_capacity(n),
            allocs: Vec::with_capacity(n),
        }
    }

    fn summary(&self, out: &mut String) {
        let n = self.ns.len();
        let w = WARMUP_FRAMES.min(n);
        let warm = pct(&self.ns[..w]);
        let steady = pct(&self.ns[w..]);
        let all_sum: u64 = self.ns.iter().sum();
        let rtf = all_sum as f64 / 1e9 / (n as f64 * self.frame_ms / 1000.0);
        let steady_allocs: u64 = self.allocs[w..].iter().sum();
        let steady_alloc_frames = self.allocs[w..].iter().filter(|&&a| a > 0).count();
        let warm_allocs: u64 = self.allocs[..w].iter().sum();
        let steady_min = self.allocs[w..].iter().min().copied().unwrap_or(0);
        let steady_max = self.allocs[w..].iter().max().copied().unwrap_or(0);
        let warm_alloc_frames: Vec<usize> = self.allocs[..w]
            .iter()
            .enumerate()
            .filter(|(_, a)| **a > 0)
            .map(|(i, _)| i)
            .take(10)
            .collect();
        let first5: Vec<String> = self
            .ns
            .iter()
            .take(5)
            .map(|&x| format!("{:.0}", x as f64 / 1000.0))
            .collect();
        let budget_us = self.frame_ms * 1000.0 * 0.5;
        let verdict = if steady.p99_us < budget_us {
            "PASS"
        } else {
            "FAIL"
        };
        let _ = writeln!(out, "### {}", self.name);
        let _ = writeln!(
            out,
            "frames={} frame={:.1} ms | first 5 frames (us): [{}]",
            n,
            self.frame_ms,
            first5.join(", ")
        );
        let _ = writeln!(
            out,
            "warm-up (first {} frames): median={:.1} p99={:.1} max={:.1} mean={:.1} us; allocations={}",
            w, warm.median_us, warm.p99_us, warm.max_us, warm.mean_us, warm_allocs
        );
        let _ = writeln!(
            out,
            "steady (n={}): median={:.1} p99={:.1} max={:.1} mean={:.1} us; RTF(all frames)={:.4}",
            steady.n, steady.median_us, steady.p99_us, steady.max_us, steady.mean_us, rtf
        );
        let _ = writeln!(
            out,
            "steady allocations: total={} in {} of {} frames ({:.2}/frame, min {} max {} per frame) | warm-up frames that allocated (first 10): {:?}",
            steady_allocs,
            steady_alloc_frames,
            n - w,
            steady_allocs as f64 / (n - w).max(1) as f64,
            steady_min,
            steady_max,
            warm_alloc_frames
        );
        let _ = writeln!(
            out,
            "ADR-005 deadline rule p99 < 50% of frame period ({:.0} us): {} (runner hardware, NOT PC-A/PC-B)",
            budget_us, verdict
        );
    }

    fn csv(&self, out: &mut String) {
        for (i, (ns, a)) in self.ns.iter().zip(self.allocs.iter()).enumerate() {
            // Engine names contain commas: quote the field.
            let _ = writeln!(
                out,
                "\"{}\",{},{},{}",
                self.name.replace('"', "'"),
                i,
                ns,
                a
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Test signals (synthetic, NOT speech).

struct Sigs {
    /// Near-end speech-like talker (clean).
    near: Vec<f32>,
    /// Far-end speech-like talker (render / loudspeaker signal).
    far: Vec<f32>,
    /// near + pink noise (about -35 dBFS RMS), no echo: NS / AI input.
    noisy: Vec<f32>,
    /// noisy + far delayed by 60 ms at -10.5 dB (gain 0.3): AEC input.
    mic: Vec<f32>,
}

const ECHO_DELAY_MS: usize = 60;

fn make_signals(seconds: usize) -> Sigs {
    let n = SR * seconds;
    let near = signals::speech_like(n, 11);
    let far = signals::speech_like(n, 22);
    let noise = signals::pink(n, 33);
    let g_noise = 10f32.powf(-5.0 / 20.0); // pink() is -30 dBFS RMS -> -35 dBFS
    let noisy: Vec<f32> = near
        .iter()
        .zip(noise.iter())
        .map(|(s, w)| (s + g_noise * w).clamp(-1.0, 1.0))
        .collect();
    let d = SR * ECHO_DELAY_MS / 1000;
    let mic: Vec<f32> = (0..n)
        .map(|i| {
            let e = if i >= d { 0.3 * far[i - d] } else { 0.0 };
            (noisy[i] + e).clamp(-1.0, 1.0)
        })
        .collect();
    Sigs {
        near,
        far,
        noisy,
        mic,
    }
}

// ---------------------------------------------------------------------------
// sonora

fn run_sonora(sig: &Sigs, aec: bool, rate48: bool, report: &mut String) -> Rec {
    use sonora::config::{
        AdaptiveDigital, EchoCanceller, GainController2, HighPassFilter, MaxProcessingRate,
        NoiseSuppression, NoiseSuppressionLevel, Pipeline,
    };
    use sonora::{AudioProcessing, Config, StreamConfig};

    let name = format!(
        "sonora HPF+{}NS(Moderate)+AGC2(adaptive) internal={}",
        if aec { "AEC3+" } else { "" },
        if rate48 { "48k" } else { "32k(default)" }
    );
    let sc = StreamConfig::new(SR as u32, 1);
    let t_init = Instant::now();
    let a0 = thread_allocs();
    let mut apm = AudioProcessing::builder()
        .config(Config {
            pipeline: Pipeline {
                maximum_internal_processing_rate: if rate48 {
                    MaxProcessingRate::Rate48kHz
                } else {
                    MaxProcessingRate::Rate32kHz
                },
                ..Pipeline::default()
            },
            high_pass_filter: Some(HighPassFilter::default()),
            echo_canceller: if aec {
                Some(EchoCanceller::default())
            } else {
                None
            },
            noise_suppression: Some(NoiseSuppression {
                level: NoiseSuppressionLevel::Moderate,
                ..NoiseSuppression::default()
            }),
            gain_controller2: Some(GainController2 {
                adaptive_digital: Some(AdaptiveDigital::default()),
                ..GainController2::default()
            }),
            ..Config::default()
        })
        .capture_config(sc)
        .render_config(sc)
        .build();
    let init_us = t_init.elapsed().as_secs_f64() * 1e6;
    let init_allocs = thread_allocs() - a0;

    let input = if aec { &sig.mic } else { &sig.noisy };
    let n = input.len() / FRAME_10MS;
    let mut rec = Rec::new(&name, 10.0, n);
    let mut capture_only_ns: Vec<u64> = Vec::with_capacity(n);
    let mut out = [0f32; FRAME_10MS];
    let mut rout = [0f32; FRAME_10MS];
    let mut errors = 0usize;
    let mut out_energy_tail = 0f64;
    let mut in_energy_tail = 0f64;
    for f in 0..n {
        let r = f * FRAME_10MS..(f + 1) * FRAME_10MS;
        let a_before = thread_allocs();
        let t = Instant::now();
        if aec {
            let src: [&[f32]; 1] = [&sig.far[r.clone()]];
            let mut dst: [&mut [f32]; 1] = [&mut rout[..]];
            if apm.process_render_f32(&src, &mut dst).is_err() {
                errors += 1;
            }
        }
        let tc = Instant::now();
        {
            let src: [&[f32]; 1] = [&input[r.clone()]];
            let mut dst: [&mut [f32]; 1] = [&mut out[..]];
            if apm.process_capture_f32(&src, &mut dst).is_err() {
                errors += 1;
            }
        }
        let t_end = Instant::now();
        let a_after = thread_allocs();
        rec.ns.push((t_end - t).as_nanos() as u64);
        capture_only_ns.push((t_end - tc).as_nanos() as u64);
        rec.allocs.push(a_after - a_before);
        // Outside the timed window: statistics aggregation (as upstream tests do).
        let _ = apm.statistics();
        if f >= n.saturating_sub(1000) {
            for (x, y) in input[r].iter().zip(out.iter()) {
                in_energy_tail += (*x as f64) * (*x as f64);
                out_energy_tail += (*y as f64) * (*y as f64);
            }
        }
    }
    rec.summary(report);
    let c = pct(&capture_only_ns[WARMUP_FRAMES.min(n)..]);
    let st = apm.statistics();
    let _ = writeln!(
        report,
        "init: {:.0} us, {} allocations | capture-only steady: median={:.1} p99={:.1} max={:.1} us | proc rate={} Hz | errors={}",
        init_us,
        init_allocs,
        c.median_us,
        c.p99_us,
        c.max_us,
        apm.proc_sample_rate_hz(),
        errors
    );
    let _ = writeln!(
        report,
        "stats: ERLE={:?} dB, ERL={:?} dB, delay_ms={:?} (true echo delay {} ms) | last 10 s out/in energy = {:.2} dB\n",
        st.echo_return_loss_enhancement,
        st.echo_return_loss,
        st.delay_ms,
        ECHO_DELAY_MS,
        10.0 * (out_energy_tail.max(1e-30) / in_energy_tail.max(1e-30)).log10()
    );
    rec
}

// ---------------------------------------------------------------------------
// nnnoiseless

fn run_nnnoiseless(sig: &Sigs, report: &mut String) -> Rec {
    use nnnoiseless::DenoiseState;
    let t0 = Instant::now();
    let a0 = thread_allocs();
    let mut st = DenoiseState::new();
    let init_us = t0.elapsed().as_secs_f64() * 1e6;
    let init_allocs = thread_allocs() - a0;

    // nnnoiseless expects i16-range floats.
    let scaled: Vec<f32> = sig.noisy.iter().map(|v| v * 32767.0).collect();
    let n = scaled.len() / FRAME_10MS;
    let mut rec = Rec::new("nnnoiseless 0.5.2 (RNNoise) 480-sample frames", 10.0, n);
    let mut out = [0f32; FRAME_10MS];
    let mut vad_sum = 0f64;
    for f in 0..n {
        let input = &scaled[f * FRAME_10MS..(f + 1) * FRAME_10MS];
        let a_before = thread_allocs();
        let t = Instant::now();
        let vad = st.process_frame(&mut out, input);
        let dt = t.elapsed().as_nanos() as u64;
        let a_after = thread_allocs();
        rec.ns.push(dt);
        rec.allocs.push(a_after - a_before);
        vad_sum += vad as f64;
    }
    rec.summary(report);
    let _ = writeln!(
        report,
        "init: {:.0} us, {} allocations | mean VAD prob {:.3}\n",
        init_us,
        init_allocs,
        vad_sum / n.max(1) as f64
    );
    rec
}

// ---------------------------------------------------------------------------
// DeepFilterNet3 (libDF + tract)

/// Lag (samples) in [0, max_lag] maximising normalised cross-correlation of
/// `y` against `x` over `x[start..start+len]`.
fn best_lag(x: &[f32], y: &[f32], start: usize, len: usize, max_lag: usize) -> (usize, f64) {
    let mut best = (0usize, f64::MIN);
    let ex: f64 = x[start..start + len]
        .iter()
        .map(|v| (*v as f64).powi(2))
        .sum();
    for lag in 0..=max_lag {
        if start + lag + len > y.len() {
            break;
        }
        let ys = &y[start + lag..start + lag + len];
        let xs = &x[start..start + len];
        let mut dot = 0f64;
        let mut ey = 0f64;
        for (a, b) in xs.iter().zip(ys.iter()) {
            dot += (*a as f64) * (*b as f64);
            ey += (*b as f64) * (*b as f64);
        }
        let c = dot / (ex * ey).sqrt().max(1e-30);
        if c > best.1 {
            best = (lag, c);
        }
    }
    best
}

fn run_dfn3(sig: &Sigs, report: &mut String) -> Option<Rec> {
    use df::tract::{DfParams, DfTract, RuntimeParams};
    use ndarray::{ArrayView2, ArrayViewMut2};

    let _ = writeln!(report, "{}", mem_line("before DFN3 load"));
    reset_heap_peak();
    let heap_before = heap_now();
    let a0 = thread_allocs();
    let t0 = Instant::now();
    // Weights come from include_bytes! inside libDF (feature `default-model`).
    let params = DfParams::default();
    let t1 = Instant::now();
    let rp = RuntimeParams::default_with_ch(1).with_thresholds(-15.0, 35.0, 35.0);
    let model = DfTract::new(params, &rp);
    let t2 = Instant::now();
    let load_allocs = thread_allocs() - a0;
    let heap_peak_load = heap_peak().saturating_sub(heap_before);
    let mut model = match model {
        Ok(m) => m,
        Err(e) => {
            let _ = writeln!(report, "DFN3: DfTract::new FAILED: {e:#}");
            return None;
        }
    };
    let _ = writeln!(
        report,
        "DFN3 load: DfParams::default (tar.gz unpack) {:.1} ms + DfTract::new (ONNX parse/optimise) {:.1} ms = {:.1} ms; {} allocations; heap peak during load +{:.1} MiB",
        (t1 - t0).as_secs_f64() * 1e3,
        (t2 - t1).as_secs_f64() * 1e3,
        (t2 - t0).as_secs_f64() * 1e3,
        load_allocs,
        mib(heap_peak_load)
    );
    let _ = writeln!(report, "{}", mem_line("after DFN3 load"));
    let hop = model.hop_size;
    let delay_samples = model.fft_size - model.hop_size + model.lookahead * model.hop_size;
    let _ = writeln!(
        report,
        "DFN3 model: sr={} fft_size={} hop_size={} ({:.2} ms) lookahead={} (conv={}, df={}) nb_erb={} nb_df={} df_order={} ch={}",
        model.sr,
        model.fft_size,
        hop,
        hop as f64 * 1000.0 / model.sr as f64,
        model.lookahead,
        model.conv_lookahead,
        model.df_lookahead,
        model.nb_erb,
        model.nb_df,
        model.df_order,
        model.ch
    );
    let _ = writeln!(
        report,
        "DFN3 reported algorithmic delay (libDF enhance_wav formula: fft-hop + lookahead*hop) = {} samples = {:.2} ms",
        delay_samples,
        delay_samples as f64 * 1000.0 / model.sr as f64
    );
    if model.sr != SR || hop == 0 {
        let _ = writeln!(report, "DFN3: unexpected sr/hop, skipping processing");
        return None;
    }

    let n = sig.noisy.len() / hop;
    let frame_ms = hop as f64 * 1000.0 / model.sr as f64;
    let mut rec = Rec::new(
        "DeepFilterNet3 (libDF rev 7b14b89, tract 0.21.4) one hop per call",
        frame_ms,
        n,
    );
    let mut out = vec![0f32; n * hop];
    let mut errors = 0usize;
    let mut first_err: Option<String> = None;
    reset_heap_peak();
    let heap_before_proc = heap_now();
    for f in 0..n {
        let inp = &sig.noisy[f * hop..(f + 1) * hop];
        let o = &mut out[f * hop..(f + 1) * hop];
        let a_before = thread_allocs();
        let t = Instant::now();
        let res = match (
            ArrayView2::from_shape((1, hop), inp),
            ArrayViewMut2::from_shape((1, hop), o),
        ) {
            (Ok(iv), Ok(ov)) => model
                .process(iv, ov)
                .map(|_| ())
                .map_err(|e| format!("{e:#}")),
            _ => Err("shape".to_string()),
        };
        let dt = t.elapsed().as_nanos() as u64;
        let a_after = thread_allocs();
        rec.ns.push(dt);
        rec.allocs.push(a_after - a_before);
        if let Err(e) = res {
            errors += 1;
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    }
    let heap_peak_proc = heap_peak().saturating_sub(heap_before_proc);
    rec.summary(report);
    let _ = writeln!(
        report,
        "errors={} first={:?} | heap peak during processing +{:.2} MiB",
        errors,
        first_err,
        mib(heap_peak_proc)
    );
    let _ = writeln!(report, "{}", mem_line("after DFN3 processing"));

    // Measured lag of output vs clean near-end input (speech-like, active span).
    let start = 10 * SR;
    let len = 3 * SR;
    if start + len + 4800 <= out.len() {
        let (lag, c) = best_lag(&sig.near, &out, start, len, 4800);
        let _ = writeln!(
            report,
            "DFN3 measured lag (xcorr output vs clean near-end, 10-13 s, search 0-100 ms): {} samples = {:.2} ms (normalised corr {:.3})",
            lag,
            lag as f64 * 1000.0 / SR as f64,
            c
        );
    }
    // Crude broadband check of the 48 kHz output: energy above ~12 kHz
    // (3rd-order difference as a high-pass) relative to total, in vs out.
    let hf = |x: &[f32]| -> f64 {
        let mut e_hf = 0f64;
        let mut e = 0f64;
        for w in x.windows(4) {
            let d = (w[3] - 3.0 * w[2] + 3.0 * w[1] - w[0]) as f64;
            e_hf += d * d;
            e += (w[3] as f64).powi(2);
        }
        10.0 * (e_hf.max(1e-30) / e.max(1e-30)).log10()
    };
    let _ = writeln!(
        report,
        "HF/total energy ratio (3rd diff high-pass), clean near: {:.1} dB, noisy in: {:.1} dB, DFN3 out: {:.1} dB\n",
        hf(&sig.near[SR..]),
        hf(&sig.noisy[SR..]),
        hf(&out[SR..])
    );
    Some(rec)
}

// ---------------------------------------------------------------------------

fn write_out(outdir: &str, report: &str, csv: &str) {
    let rep_path = format!("{outdir}/s5_report.txt");
    let csv_path = format!("{outdir}/s5_frames.csv");
    if let Err(e) = std::fs::write(&rep_path, report) {
        eprintln!("write {rep_path}: {e}");
    }
    if let Err(e) = std::fs::write(&csv_path, csv) {
        eprintln!("write {csv_path}: {e}");
    }
}

fn main() {
    let outdir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "results".to_string());
    let _ = std::fs::create_dir_all(&outdir);
    let mut report = String::new();
    let _ = writeln!(report, "# S5 run");
    let _ =
        writeln!(
        report,
        "build profile: {} | available_parallelism: {:?} | threads used by this program: 1 (main)",
        if cfg!(debug_assertions) { "debug" } else { "release" },
        std::thread::available_parallelism().map(|n| n.get()).ok()
    );
    let _ = writeln!(
        report,
        "signals: SYNTHETIC speech-like + pink noise, NOT speech; 48 kHz mono, {} s",
        SECONDS
    );
    let _ = writeln!(report, "{}\n", mem_line("start"));

    let t = Instant::now();
    let sig = make_signals(SECONDS);
    let _ = writeln!(
        report,
        "signal generation: {:.1} s\n",
        t.elapsed().as_secs_f64()
    );

    let mut csv = String::from("engine,frame,ns,allocs\n");
    let _ = writeln!(report, "## sonora 0.3.0");
    for (aec, r48) in [(false, false), (false, true), (true, false), (true, true)] {
        let rec = run_sonora(&sig, aec, r48, &mut report);
        rec.csv(&mut csv);
    }
    let _ = writeln!(report, "## nnnoiseless");
    let rec = run_nnnoiseless(&sig, &mut report);
    rec.csv(&mut csv);
    // Persist the classic-DSP results before the riskier DFN3 part.
    write_out(&outdir, &report, &csv);
    print!("{report}");

    let mut dfn_report = String::from("## DeepFilterNet3 (tract)\n");
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut r = String::new();
        let rec = run_dfn3(&sig, &mut r);
        (r, rec)
    }));
    match res {
        Ok((r, rec)) => {
            dfn_report.push_str(&r);
            if let Some(rec) = rec {
                rec.csv(&mut csv);
            }
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            let _ = writeln!(dfn_report, "DFN3 PANICKED: {msg}");
        }
    }
    print!("{dfn_report}");
    report.push_str(&dfn_report);
    write_out(&outdir, &report, &csv);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_allocator_counts_this_thread() {
        let a0 = thread_allocs();
        let v: Vec<u8> = Vec::with_capacity(1024);
        let a1 = thread_allocs();
        drop(v);
        assert_eq!(a1 - a0, 1);
        let a2 = thread_allocs();
        let x = [0u8; 64];
        let _ = std::hint::black_box(x);
        assert_eq!(thread_allocs(), a2);
    }

    #[test]
    fn pct_basic() {
        let v: Vec<u64> = (1..=100).map(|x| x * 1000).collect();
        let p = pct(&v);
        assert_eq!(p.n, 100);
        assert!((p.max_us - 100.0).abs() < 1e-9);
        assert!((p.median_us - 51.0).abs() <= 1.0);
        assert!((p.p99_us - 99.0).abs() <= 1.0);
    }

    #[test]
    fn best_lag_finds_known_delay() {
        let x = signals::pink(SR, 5);
        let mut y = vec![0f32; SR];
        y[123..].copy_from_slice(&x[..SR - 123]);
        let (lag, c) = best_lag(&x, &y, 1000, 4800, 400);
        assert_eq!(lag, 123);
        assert!(c > 0.99);
    }

    /// ADR-005 hard criterion (1): 48 kHz full-band model. Loads the embedded
    /// DFN3 weights through tract.
    #[test]
    fn dfn3_loads_at_48k() {
        use df::tract::{DfParams, DfTract, RuntimeParams};
        let m = DfTract::new(DfParams::default(), &RuntimeParams::default_with_ch(1)).unwrap();
        assert_eq!(m.sr, 48_000);
        assert!(m.hop_size > 0);
    }
}
