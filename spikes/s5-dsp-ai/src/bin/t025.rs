//! T025 stage 0: runs DeepFilterNet3 (libDF + tract) over the raw f32 files written by
//! `dsp_eval --speech` (`s<k>_{full,bg}.f32`, 48 kHz mono, already high-passed) and writes
//! same-named outputs. Prints per-hop time, allocations per hop and the model's delay.
//!
//! ```text
//! t025 IN_DIR OUT_DIR [MODEL.tar.gz | -] [always]     (- or absent: embedded DeepFilterNet3)
//! ```
//! Stage thresholds are the libDF CLI defaults (-15/35/35 dB local SNR: below -> silence,
//! above -> hop passed through); `always` disables both shortcuts.
//! Model is loaded, warmed up (first 200 hops of each file, not counted) and run on the main
//! thread. Throwaway spike code.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn note() {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

struct Counting;

// SAFETY: every call is forwarded unchanged to the system allocator; only a thread-local
// counter is updated (no allocation, no lock).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note();
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note();
        System.alloc_zeroed(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note();
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const WARM: usize = 200;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (Some(input), Some(output)) = (args.first(), args.get(1)) else {
        return Err("usage: t025 IN_DIR OUT_DIR [MODEL.tar.gz]".into());
    };
    std::fs::create_dir_all(output)?;
    let t = Instant::now();
    let params = match args.get(2) {
        Some(p) if p.as_os_str() != "-" => DfParams::new(p.clone())?,
        _ => DfParams::default(),
    };
    let always = args.get(3).is_some_and(|a| a.as_os_str() == "always");
    let (lo, hi) = if always {
        (-1000.0, 1000.0)
    } else {
        (-15.0, 35.0)
    };
    let rp = RuntimeParams::default_with_ch(1).with_thresholds(lo, hi, hi);
    let proto = DfTract::new(params, &rp)?;
    let load_ms = t.elapsed().as_secs_f64() * 1e3;
    let hop = proto.hop_size;
    println!(
        "load {load_ms:.0} ms; sr {} fft {} hop {hop} lookahead {}; declared delay {} samples",
        proto.sr,
        proto.fft_size,
        proto.lookahead,
        proto.fft_size - hop + proto.lookahead * hop
    );
    let mut names: Vec<PathBuf> = std::fs::read_dir(input)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "f32"))
        .collect();
    names.sort();
    let (mut silenced, mut passed, mut lsnrs) = (0usize, 0usize, Vec::new());
    let mut us: Vec<f64> = Vec::new();
    let mut allocs: Vec<u64> = Vec::new();
    for p in &names {
        let x: Vec<f32> = std::fs::read(p)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let mut y = vec![0f32; x.len()];
        // Fresh state for every file.
        let mut m = proto.clone();
        for (k, (i, o)) in x.chunks_exact(hop).zip(y.chunks_exact_mut(hop)).enumerate() {
            let iv = ArrayView2::from_shape((1, hop), i)?;
            let ov = ArrayViewMut2::from_shape((1, hop), o)?;
            let a0 = ALLOCS.with(Cell::get);
            let t = Instant::now();
            let lsnr = m.process(iv, ov)?;
            let dt = t.elapsed().as_secs_f64() * 1e6;
            let a = ALLOCS.with(Cell::get) - a0;
            if k >= WARM {
                us.push(dt);
                allocs.push(a);
                silenced += usize::from(lsnr < lo);
                passed += usize::from(lsnr > hi);
                lsnrs.push(f64::from(lsnr));
            }
        }
        let bytes: Vec<u8> = y.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(output.join(p.file_name().ok_or("name")?), bytes)?;
    }
    if us.is_empty() {
        return Err("no input processed".into());
    }
    us.sort_by(f64::total_cmp);
    allocs.sort_unstable();
    let q = |f: f64| us[((us.len() - 1) as f64 * f).round() as usize];
    println!(
        "{} hops: p50 {:.0} p99 {:.0} max {:.0} us; allocations/hop min {} median {} max {}",
        us.len(),
        q(0.5),
        q(0.99),
        us[us.len() - 1],
        allocs[0],
        allocs[allocs.len() / 2],
        allocs[allocs.len() - 1]
    );
    lsnrs.sort_by(f64::total_cmp);
    println!(
        "local SNR p10/p50/p90 {:.1}/{:.1}/{:.1} dB; hops silenced {silenced}, passed through {passed}",
        lsnrs[lsnrs.len() / 10],
        lsnrs[lsnrs.len() / 2],
        lsnrs[lsnrs.len() * 9 / 10]
    );
    Ok(())
}
