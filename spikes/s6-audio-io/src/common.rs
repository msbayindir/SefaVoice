//! Ortak ölçüm araçları: ses thread'i allocation sayacı, kilitsiz histogram,
//! QPC zamanı, MMCSS kaydı, klik dedektörü.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

// ---------------------------------------------------------------------------
// Allocation sayacı: yalnızca "RT" olarak işaretlenmiş thread'lerde sayar.
// ---------------------------------------------------------------------------

pub struct CountingAlloc;

pub static RT_ALLOCS: AtomicU64 = AtomicU64::new(0);
pub static RT_DEALLOCS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static IN_RT: Cell<bool> = const { Cell::new(false) };
}

/// Çağıran thread'i gerçek zamanlı (sayılan) olarak işaretle/çöz.
pub fn mark_rt(on: bool) {
    IN_RT.with(|c| c.set(on));
}

#[inline]
fn in_rt() -> bool {
    IN_RT.try_with(|c| c.get()).unwrap_or(false)
}

// SAFETY: Tüm çağrılar doğrudan System ayırıcısına iletilir; yalnızca atomik
// sayaç artırılır (allocation yapmaz, kilit almaz).
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if in_rt() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: GlobalAlloc sözleşmesi çağırana aittir; aynen iletilir.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if in_rt() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: aynen iletilir.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if in_rt() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: aynen iletilir.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if in_rt() {
            RT_DEALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: aynen iletilir.
        unsafe { System.dealloc(ptr, layout) }
    }
}

// ---------------------------------------------------------------------------
// Kilitsiz histogram (µs). Kayıt: atomik artırma; allocation yok.
// ---------------------------------------------------------------------------

pub struct Hist {
    bins: Box<[AtomicU64]>,
    width_us: u64,
    overflow: AtomicU64,
    count: AtomicU64,
    sum_us: AtomicU64,
    max_us: AtomicU64,
    min_us: AtomicU64,
}

impl Hist {
    pub fn new(width_us: u64, nbins: usize) -> Self {
        let bins: Vec<AtomicU64> = (0..nbins).map(|_| AtomicU64::new(0)).collect();
        Self {
            bins: bins.into_boxed_slice(),
            width_us,
            overflow: AtomicU64::new(0),
            count: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
            min_us: AtomicU64::new(u64::MAX),
        }
    }

    #[inline]
    pub fn record(&self, us: u64) {
        let idx = (us / self.width_us) as usize;
        match self.bins.get(idx) {
            Some(b) => {
                b.fetch_add(1, Ordering::Relaxed);
            }
            None => {
                self.overflow.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_us.fetch_add(us, Ordering::Relaxed);
        self.max_us.fetch_max(us, Ordering::Relaxed);
        self.min_us.fetch_min(us, Ordering::Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// Yüzdelik (bin üst sınırı, µs). Taşma kovasındaysa max döner.
    pub fn percentile(&self, p: f64) -> u64 {
        let n = self.count();
        if n == 0 {
            return 0;
        }
        let target = ((p / 100.0) * n as f64).ceil().max(1.0) as u64;
        let mut acc = 0u64;
        for (i, b) in self.bins.iter().enumerate() {
            acc += b.load(Ordering::Relaxed);
            if acc >= target {
                return (i as u64 + 1) * self.width_us;
            }
        }
        self.max_us.load(Ordering::Relaxed)
    }

    pub fn count_above(&self, us: u64) -> u64 {
        let first = (us / self.width_us) as usize + 1;
        let mut acc = self.overflow.load(Ordering::Relaxed);
        for b in self.bins.iter().skip(first) {
            acc += b.load(Ordering::Relaxed);
        }
        acc
    }

    pub fn summary(&self, nominal_us: u64) -> String {
        let n = self.count();
        let mean = if n == 0 {
            0.0
        } else {
            self.sum_us.load(Ordering::Relaxed) as f64 / n as f64
        };
        let min = if n == 0 {
            0
        } else {
            self.min_us.load(Ordering::Relaxed)
        };
        format!(
            "n={n} mean={:.3}ms min={:.3}ms p50<={:.2}ms p99<={:.2}ms p99.9<={:.2}ms max={:.3}ms \
             >1.5x_nominal={} >2x_nominal={} (nominal={:.3}ms, bin={}us)",
            mean / 1000.0,
            min as f64 / 1000.0,
            self.percentile(50.0) as f64 / 1000.0,
            self.percentile(99.0) as f64 / 1000.0,
            self.percentile(99.9) as f64 / 1000.0,
            self.max_us.load(Ordering::Relaxed) as f64 / 1000.0,
            self.count_above(nominal_us * 3 / 2),
            self.count_above(nominal_us * 2),
            nominal_us as f64 / 1000.0,
            self.width_us,
        )
    }

    /// Sıfır olmayan kovaları kısa metin olarak döker (ham veri kaydı için).
    pub fn dump_nonzero(&self) -> String {
        let mut s = String::new();
        for (i, b) in self.bins.iter().enumerate() {
            let v = b.load(Ordering::Relaxed);
            if v > 0 {
                s.push_str(&format!(
                    "[{:.2}-{:.2}ms]:{} ",
                    (i as u64 * self.width_us) as f64 / 1000.0,
                    ((i as u64 + 1) * self.width_us) as f64 / 1000.0,
                    v
                ));
            }
        }
        let o = self.overflow.load(Ordering::Relaxed);
        if o > 0 {
            s.push_str(&format!("[overflow]:{o}"));
        }
        s
    }
}

// ---------------------------------------------------------------------------
// QPC (100 ns birimi) — WASAPI'nin yakalama zaman damgasıyla aynı taban.
// ---------------------------------------------------------------------------

pub fn qpc_100ns() -> u64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let mut c: i64 = 0;
    let mut f: i64 = 0;
    // SAFETY: Geçerli yerel değişkenlere işaretçi; iki çağrı da Windows XP+ üzerinde başarısız olmaz.
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    if f <= 0 {
        return 0;
    }
    ((c as i128 * 10_000_000) / f as i128) as u64
}

// ---------------------------------------------------------------------------
// MMCSS
// ---------------------------------------------------------------------------

/// MMCSS kaydı. Tanıtıcı ham tamsayı olarak tutulur (`HANDLE` `Send` değil; cpal
/// callback durumu `Send` olmak zorunda). Kayıt ve geri alma aynı thread'de yapılır.
pub struct Mmcss {
    handle_raw: Option<isize>,
    pub result: String,
}

impl Mmcss {
    /// Çağıran thread'i MMCSS görevine kaydeder ("Pro Audio" ya da "Audio").
    pub fn register(task: &str) -> Self {
        use windows::core::HSTRING;
        use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let name = HSTRING::from(task);
        let mut idx: u32 = 0;
        // SAFETY: `name` çağrı boyunca yaşar; `idx` geçerli bir yerel değişken.
        match unsafe { AvSetMmThreadCharacteristicsW(&name, &mut idx) } {
            Ok(h) => Self {
                handle_raw: Some(h.0 as isize),
                result: format!("OK task='{task}' index={idx}"),
            },
            Err(e) => Self {
                handle_raw: None,
                result: format!(
                    "FAILED task='{task}' hr={:#010x} {}",
                    e.code().0,
                    e.message()
                ),
            },
        }
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        if let Some(raw) = self.handle_raw.take() {
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::Threading::AvRevertMmThreadCharacteristics;
            // SAFETY: `raw`, aynı thread'de AvSetMmThreadCharacteristicsW'den alınmış ve henüz
            // geri alınmamış tanıtıcının değeridir; yalnızca bir kez geri alınır (`take`).
            let _ =
                unsafe { AvRevertMmThreadCharacteristics(HANDLE(raw as *mut core::ffi::c_void)) };
        }
    }
}

// ---------------------------------------------------------------------------
// Klik (darbe) dedektörü — loopback gecikme ölçümü için. Saf fonksiyon, test edilir.
// ---------------------------------------------------------------------------

/// Eşik + bekleme süreli başlangıç dedektörü. Allocation yapmaz.
pub struct OnsetDetector {
    threshold: f32,
    holdoff_frames: u64,
    frames_since: u64,
}

impl OnsetDetector {
    pub fn new(threshold: f32, holdoff_frames: u64) -> Self {
        Self {
            threshold,
            holdoff_frames,
            frames_since: holdoff_frames,
        }
    }

    /// `samples` mono blok. Bloktaki ilk başlangıcın indeksini döner (varsa).
    pub fn process(&mut self, samples: &[f32]) -> Option<usize> {
        let mut found = None;
        for (i, s) in samples.iter().enumerate() {
            if self.frames_since >= self.holdoff_frames && s.abs() >= self.threshold {
                if found.is_none() {
                    found = Some(i);
                }
                self.frames_since = 0;
            } else {
                self.frames_since = self.frames_since.saturating_add(1);
            }
        }
        found
    }
}

/// dBFS -> doğrusal genlik.
pub fn dbfs_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn lin_to_dbfs(x: f32) -> f32 {
    if x <= 0.0 {
        -200.0
    } else {
        20.0 * x.log10()
    }
}

/// Klik dalga biçimi: 1 kHz sinüs, 2 ms, Hann pencereli, verilen genlikte.
pub fn click_sample(i: usize, sr: u32, amp: f32) -> f32 {
    let len = (sr as usize) / 500; // 2 ms
    if i >= len {
        return 0.0;
    }
    let t = i as f32 / sr as f32;
    let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / len as f32).cos();
    amp * w * (2.0 * std::f32::consts::PI * 1000.0 * t).sin()
}

pub fn click_len(sr: u32) -> usize {
    (sr as usize) / 500
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hist_percentiles() {
        // 100 µs kova × 1000 = 0–100 ms aralığı
        let h = Hist::new(100, 1000);
        for _ in 0..99 {
            h.record(10_000);
        }
        h.record(25_000);
        assert_eq!(h.count(), 100);
        assert_eq!(h.percentile(50.0), 10_100);
        assert_eq!(h.percentile(100.0), 25_100);
        assert_eq!(h.count_above(15_000), 1);
        h.record(1_000_000); // taşma
        assert_eq!(h.count_above(15_000), 2);
    }

    #[test]
    fn detector_finds_onset_and_holds_off() {
        let sr = 48_000u32;
        let amp = dbfs_to_lin(-30.0);
        let thr = amp * 0.3;
        let mut d = OnsetDetector::new(thr, (sr / 4) as u64);
        let mut block = vec![0.0f32; 480];
        // sessizlik
        assert_eq!(d.process(&block), None);
        // 100. örnekte klik başlar (Hann pencereli; eşiği ilk aşan örnek pencere başından biraz sonra)
        for (i, s) in block.iter_mut().skip(100).take(click_len(sr)).enumerate() {
            *s = click_sample(i, sr, amp);
        }
        let first_above = (0..click_len(sr))
            .find(|&i| click_sample(i, sr, amp).abs() >= thr)
            .expect("klik eşiği aşmalı");
        let on = d.process(&block).expect("onset");
        assert_eq!(on, 100 + first_above);
        // eşiği aşan ilk örnek 2 ms'lik klikin ilk yarısında olmalı
        assert!(first_above < click_len(sr) / 2, "first_above {first_above}");
        // aynı blok tekrar: bekleme süresi içinde -> yok
        assert_eq!(d.process(&block), None);
    }

    #[test]
    fn detector_ignores_below_threshold() {
        let mut d = OnsetDetector::new(0.01, 10);
        let block = vec![0.005f32; 100];
        assert_eq!(d.process(&block), None);
    }

    #[test]
    fn dbfs_roundtrip() {
        let x = dbfs_to_lin(-30.0);
        assert!((x - 0.031_622_8).abs() < 1e-5);
        assert!((lin_to_dbfs(x) + 30.0).abs() < 1e-3);
    }
}
