//! Ses thread'leri ile ana thread arasında paylaşılan, önceden ayrılmış ve kilitsiz sayaçlar.

use crate::common::{Hist, RT_ALLOCS, RT_DEALLOCS};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub const MAX_EVENTS: usize = 512;

pub struct Shared {
    pub stop: AtomicBool,
    pub failed: AtomicBool,
    pub ready: AtomicU32,

    pub cap_sr: AtomicU32,
    pub cap_nominal_us: AtomicU64,
    pub ren_nominal_us: AtomicU64,

    pub cap_interval: Hist,
    pub ren_interval: Hist,
    pub cap_work: Hist,
    pub ren_work: Hist,

    pub cap_packets: AtomicU64,
    pub cap_frames: AtomicU64,
    pub cap_discontinuity: AtomicU64,
    pub cap_index_gaps: AtomicU64,
    pub cap_ts_errors: AtomicU64,
    pub cap_silent_pkts: AtomicU64,
    pub cap_timeouts: AtomicU64,
    pub cap_errors: AtomicU64,
    pub cap_peak_bits: AtomicU32,

    pub ren_frames: AtomicU64,
    pub ren_underruns: AtomicU64,
    pub ren_no_space: AtomicU64,
    pub ren_timeouts: AtomicU64,
    pub ren_errors: AtomicU64,

    // loopback: 100 ns QPC birimi
    pub click_n: AtomicUsize,
    pub click_write: Box<[AtomicU64]>,
    pub click_sched: Box<[AtomicU64]>,
    pub det_n: AtomicUsize,
    pub det_read: Box<[AtomicU64]>,
    pub det_frame: Box<[AtomicU64]>,

    pub alloc_snap: AtomicU64,
    pub dealloc_snap: AtomicU64,
}

fn arr() -> Box<[AtomicU64]> {
    (0..MAX_EVENTS).map(|_| AtomicU64::new(0)).collect()
}

impl Shared {
    pub fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            ready: AtomicU32::new(0),
            cap_sr: AtomicU32::new(48_000),
            cap_nominal_us: AtomicU64::new(10_000),
            ren_nominal_us: AtomicU64::new(10_000),
            // 50 µs kova, 0–100 ms
            cap_interval: Hist::new(50, 2000),
            ren_interval: Hist::new(50, 2000),
            // 1 µs kova, 0–2 ms
            cap_work: Hist::new(1, 2000),
            ren_work: Hist::new(1, 2000),
            cap_packets: AtomicU64::new(0),
            cap_frames: AtomicU64::new(0),
            cap_discontinuity: AtomicU64::new(0),
            cap_index_gaps: AtomicU64::new(0),
            cap_ts_errors: AtomicU64::new(0),
            cap_silent_pkts: AtomicU64::new(0),
            cap_timeouts: AtomicU64::new(0),
            cap_errors: AtomicU64::new(0),
            cap_peak_bits: AtomicU32::new(0),
            ren_frames: AtomicU64::new(0),
            ren_underruns: AtomicU64::new(0),
            ren_no_space: AtomicU64::new(0),
            ren_timeouts: AtomicU64::new(0),
            ren_errors: AtomicU64::new(0),
            click_n: AtomicUsize::new(0),
            click_write: arr(),
            click_sched: arr(),
            det_n: AtomicUsize::new(0),
            det_read: arr(),
            det_frame: arr(),
            alloc_snap: AtomicU64::new(0),
            dealloc_snap: AtomicU64::new(0),
        }
    }

    pub fn report(&self, label: &str, secs: u64) {
        let r = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let peak = f32::from_bits(self.cap_peak_bits.load(Ordering::Relaxed));
        println!("==== {label} ({secs} s) ====");
        println!(
            "capture callback interval: {}",
            self.cap_interval.summary(r(&self.cap_nominal_us))
        );
        println!("  histogram: {}", self.cap_interval.dump_nonzero());
        println!(
            "render  callback interval: {}",
            self.ren_interval.summary(r(&self.ren_nominal_us))
        );
        println!("  histogram: {}", self.ren_interval.dump_nonzero());
        println!(
            "capture work/wake: p50<={}us p99<={}us p99.9<={}us",
            self.cap_work.percentile(50.0),
            self.cap_work.percentile(99.0),
            self.cap_work.percentile(99.9)
        );
        println!(
            "render  work/wake: p50<={}us p99<={}us p99.9<={}us",
            self.ren_work.percentile(50.0),
            self.ren_work.percentile(99.0),
            self.ren_work.percentile(99.9)
        );
        let sr = self.cap_sr.load(Ordering::Relaxed).max(1) as f64;
        println!(
            "capture: packets={} frames={} ({:.2}s of audio) discontinuity_flags={} index_gaps={} ts_errors={} silent_pkts={} timeouts={} errors={} peak={:.1}dBFS",
            r(&self.cap_packets),
            r(&self.cap_frames),
            r(&self.cap_frames) as f64 / sr,
            r(&self.cap_discontinuity),
            r(&self.cap_index_gaps),
            r(&self.cap_ts_errors),
            r(&self.cap_silent_pkts),
            r(&self.cap_timeouts),
            r(&self.cap_errors),
            crate::common::lin_to_dbfs(peak)
        );
        println!(
            "render : frames={} underruns(padding==0 at wake)={} wakes_without_space={} timeouts={} errors={}",
            r(&self.ren_frames),
            r(&self.ren_underruns),
            r(&self.ren_no_space),
            r(&self.ren_timeouts),
            r(&self.ren_errors)
        );
        println!(
            "allocations on audio threads (steady state, snapshot before teardown): alloc/realloc={} dealloc={}",
            r(&self.alloc_snap),
            r(&self.dealloc_snap)
        );
    }

    pub fn snapshot_allocs(&self) {
        self.alloc_snap
            .store(RT_ALLOCS.load(Ordering::Relaxed), Ordering::Relaxed);
        self.dealloc_snap
            .store(RT_DEALLOCS.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Klik ↔ algılama eşleştirmesi. Dönen: (A_ms, B_ms) listesi.
    /// A = uygulama okuma anı − uygulama yazma anı (passthrough round-trip, aynı kuyruk derinliğiyle)
    /// B = mikrofonda klik örneğinin QPC zamanı − klikin çalınması planlanan an (yazma + padding)
    pub fn pair_latencies(&self) -> Vec<(f64, f64)> {
        let nc = self.click_n.load(Ordering::Relaxed).min(MAX_EVENTS);
        let nd = self.det_n.load(Ordering::Relaxed).min(MAX_EVENTS);
        let mut out = Vec::new();
        for (dr, df) in self.det_read.iter().zip(self.det_frame.iter()).take(nd) {
            let read = dr.load(Ordering::Relaxed);
            let frame = df.load(Ordering::Relaxed);
            // Algılamadan önce yazılmış (≤1 s) en son klik.
            let mut best: Option<(u64, u64)> = None;
            for (cw, cs) in self
                .click_write
                .iter()
                .zip(self.click_sched.iter())
                .take(nc)
            {
                let w = cw.load(Ordering::Relaxed);
                if w <= read && read - w < 10_000_000 {
                    best = Some((w, cs.load(Ordering::Relaxed)));
                }
            }
            if let Some((w, s)) = best {
                out.push((
                    (read as f64 - w as f64) / 1e4,
                    (frame as f64 - s as f64) / 1e4,
                ));
            }
        }
        out
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

pub fn print_latencies(sh: &Shared) {
    let nc = sh.click_n.load(Ordering::Relaxed);
    let nd = sh.det_n.load(Ordering::Relaxed);
    let v = sh.pair_latencies();
    println!("clicks written={nc} detections={nd} paired={}", v.len());
    if v.is_empty() {
        println!("NO PAIRS — klik mikrofona ulaşmadı (kulaklık/sessiz mod?) ya da eşik yüksek.");
        return;
    }
    let mut a: Vec<f64> = v.iter().map(|x| x.0).collect();
    let mut b: Vec<f64> = v.iter().map(|x| x.1).collect();
    a.sort_by(|x, y| x.total_cmp(y));
    b.sort_by(|x, y| x.total_cmp(y));
    let med = |s: &Vec<f64>| s[s.len() / 2];
    println!(
        "A app-read − app-write (passthrough round trip): min={:.2} med={:.2} max={:.2} ms",
        a[0],
        med(&a),
        a[a.len() - 1]
    );
    println!(
        "B mic-frame-QPC − scheduled-play-QPC (donanım+akustik, yazılım kuyruğu hariç): min={:.2} med={:.2} max={:.2} ms",
        b[0],
        med(&b),
        b[b.len() - 1]
    );
    println!(
        "raw A ms: {:?}",
        a.iter()
            .map(|x| (x * 100.0).round() / 100.0)
            .collect::<Vec<_>>()
    );
}
