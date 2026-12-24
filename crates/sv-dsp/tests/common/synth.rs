//! Sentetik değerlendirme sinyalleri ve metrikler (T008 kademe A).
//!
//! **Konuşma DEĞİLDİR**: kaynak-filtre taklidi harmonik sinyal. Sonuçlar gerçek konuşma ve
//! dinleme yerine geçmez. Tek kaynak: `sv-dsp` testleri ve `sv-tools` `dsp_eval` bu dosyayı
//! paylaşır (`dsp_eval` `#[path]` ile içerir).
//!
//! Tüm üreticiler sabit tohumla deterministiktir.
// Pembe gürültü katsayıları yayımlanmış basamaklarıyla; metrik döngüleri birden çok diziyi
// aynı indeksle okur.
#![allow(dead_code, clippy::excessive_precision, clippy::needless_range_loop)]

/// Örnekleme hızı.
pub const SR: f32 = 48_000.0;

/// Deterministik üreteç (xorshift64*).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// Tohum 0 olamaz; 0 verilirse sabit bir değere çevrilir.
    pub fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    /// [0, 1).
    pub fn next_f32(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let v = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (v >> 40) as f32 / (1u64 << 24) as f32
    }

    /// [-1, 1).
    pub fn bipolar(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }
}

/// Konuşma benzeri sinyal ve etkinlik maskesi.
#[derive(Debug, Clone)]
pub struct Speech {
    /// Örnekler.
    pub x: Vec<f32>,
    /// Örnek etkin (hece içinde) mi.
    pub active: Vec<bool>,
}

/// Konuşma benzeri sinyal: f0 100–220 Hz arasında kayan harmonik kaynak (4 kHz'e kadar,
/// −6 dB/oktav eğim + iki biçimlendirici tepe), 3–6 Hz hece zarfı, 1,2 s konuşma / 0,6 s
/// duraklama. Etkin bölge düzeyi `active_dbfs` (RMS).
pub fn speech_like(n: usize, seed: u64, active_dbfs: f32) -> Speech {
    let mut rng = Rng::new(seed);
    let mut x = vec![0.0f32; n];
    let mut active = vec![false; n];
    let mut phase = 0.0f32;
    let mut f0 = 140.0f32;
    let mut f0_target = 140.0f32;
    let mut syl_phase = 0.0f32;
    let mut syl_rate = 4.0f32;
    let period = (1.8 * SR) as usize;
    let talk = (1.2 * SR) as usize;
    // Hafif bir başlangıç sessizliği (motorlar ısınsın): 0,3 s.
    let lead = (0.3 * SR) as usize;
    for i in 0..n {
        if i % 2400 == 0 {
            f0_target = 100.0 + 120.0 * rng.next_f32();
            syl_rate = 3.0 + 3.0 * rng.next_f32();
        }
        f0 += (f0_target - f0) * 0.0005;
        phase += f0 / SR;
        if phase >= 1.0 {
            phase -= 1.0;
        }
        let in_talk = i >= lead && (i - lead) % period < talk;
        let env = if in_talk {
            syl_phase += syl_rate / SR;
            if syl_phase >= 1.0 {
                syl_phase -= 1.0;
            }
            let s = (core::f32::consts::PI * syl_phase).sin();
            s * s
        } else {
            syl_phase = 0.0;
            0.0
        };
        let mut v = 0.0f32;
        let nh = (4000.0 / f0) as usize;
        for h in 1..=nh {
            let fh = f0 * h as f32;
            // Eğim + biçimlendiriciler (≈500 Hz, ≈1500 Hz).
            let tilt = 1.0 / h as f32;
            let f1 = 1.0 + 2.0 * (-((fh - 500.0) / 200.0).powi(2)).exp();
            let f2 = 1.0 + 1.5 * (-((fh - 1500.0) / 300.0).powi(2)).exp();
            v += tilt * f1 * f2 * (2.0 * core::f32::consts::PI * phase * h as f32).sin();
        }
        x[i] = v * env;
        active[i] = env > 0.05;
    }
    // Etkin RMS'i hedefe ölçekle.
    let (mut e, mut c) = (0.0f64, 0usize);
    for (s, a) in x.iter().zip(&active) {
        if *a {
            e += f64::from(*s) * f64::from(*s);
            c += 1;
        }
    }
    let rms = (e / c.max(1) as f64).sqrt().max(1e-12);
    let g = (10f64.powf(f64::from(active_dbfs) / 20.0) / rms) as f32;
    for s in &mut x {
        *s *= g;
    }
    Speech { x, active }
}

/// Beyaz gürültü (RMS `dbfs`).
pub fn white(n: usize, seed: u64, dbfs: f32) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let v: Vec<f32> = (0..n).map(|_| rng.bipolar()).collect();
    scale_to(v, dbfs)
}

/// Pembe gürültü (Paul Kellett süzgeci; RMS `dbfs`).
pub fn pink(n: usize, seed: u64, dbfs: f32) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut b = [0.0f32; 7];
    let v: Vec<f32> = (0..n)
        .map(|_| {
            let w = rng.bipolar();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.1538520;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let out = b.iter().sum::<f32>() + w * 0.5362;
            b[6] = w * 0.115926;
            out
        })
        .collect();
    scale_to(v, dbfs)
}

/// 50 Hz şebeke uğultusu + 100/150/250 Hz harmonikleri (RMS `dbfs`).
pub fn hum(n: usize, dbfs: f32) -> Vec<f32> {
    let v: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / SR;
            let w = 2.0 * core::f32::consts::PI * 50.0 * t;
            w.sin() + 0.5 * (2.0 * w).sin() + 0.3 * (3.0 * w).sin() + 0.2 * (5.0 * w).sin()
        })
        .collect();
    scale_to(v, dbfs)
}

/// RMS'i `dbfs`'e ölçekler.
pub fn scale_to(mut v: Vec<f32>, dbfs: f32) -> Vec<f32> {
    let r = rms(&v).max(1e-12);
    let g = 10f32.powf(dbfs / 20.0) / r;
    for s in &mut v {
        *s *= g;
    }
    v
}

/// Toplam.
pub fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

/// RMS (doğrusal).
pub fn rms(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    let e: f64 = x.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (e / x.len() as f64).sqrt() as f32
}

/// dBFS (RMS).
pub fn dbfs(x: &[f32]) -> f32 {
    20.0 * rms(x).max(1e-10).log10()
}

/// Maskeye göre seçili örneklerin RMS dBFS'i (`delay` kadar kaydırılmış çıktı için).
pub fn masked_dbfs(x: &[f32], mask: &[bool], want: bool, delay: usize, from: usize) -> f32 {
    let (mut e, mut c) = (0.0f64, 0usize);
    for i in from..mask.len() {
        if mask[i] == want
            && let Some(s) = x.get(i + delay)
        {
            e += f64::from(*s) * f64::from(*s);
            c += 1;
        }
    }
    10.0 * ((e / c.max(1) as f64).max(1e-20)).log10() as f32
}

/// Ölçek bağımsız SDR (dB): `est[i + delay]` ↔ `reference[i]`, `from`'dan itibaren.
pub fn si_sdr(reference: &[f32], est: &[f32], delay: usize, from: usize) -> f32 {
    let n = reference.len().min(est.len().saturating_sub(delay));
    let (mut rr, mut re) = (0.0f64, 0.0f64);
    for i in from..n {
        let r = f64::from(reference[i]);
        rr += r * r;
        re += r * f64::from(est[i + delay]);
    }
    let alpha = re / rr.max(1e-20);
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for i in from..n {
        let t = alpha * f64::from(reference[i]);
        let d = f64::from(est[i + delay]) - t;
        s += t * t;
        e += d * d;
    }
    (10.0 * (s.max(1e-20) / e.max(1e-20)).log10()) as f32
}

/// `|x| ≥ esik` örnek sayısı (kırpma göstergesi).
pub fn count_above(x: &[f32], thr: f32) -> usize {
    x.iter().filter(|s| s.abs() >= thr).count()
}

/// Normalize çapraz korelasyonun en büyük olduğu gecikme (0..max_lag), `from`'dan itibaren.
pub fn best_lag(x: &[f32], y: &[f32], max_lag: usize, from: usize) -> (usize, f64) {
    let n = x.len().min(y.len()).saturating_sub(max_lag);
    let mut best = (0usize, f64::MIN);
    for lag in 0..=max_lag {
        let (mut c, mut ex, mut ey) = (0.0f64, 0.0f64, 0.0f64);
        for i in from..n {
            let a = f64::from(x[i]);
            let b = f64::from(y[i + lag]);
            c += a * b;
            ex += a * a;
            ey += b * b;
        }
        let r = c / (ex * ey).sqrt().max(1e-30);
        if r > best.1 {
            best = (lag, r);
        }
    }
    best
}

/// Yüzdelik (sıralı kopya üzerinde).
pub fn percentile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let idx = ((p / 100.0) * (s.len() - 1) as f64).round() as usize;
    s[idx.min(s.len() - 1)]
}

/// AGC yerleşme: 0,5 s pencerelerde etkin konuşma çıkış düzeyi; son 4 s ortalamasının
/// ±3 dB'ine kalıcı olarak girdiği ilk zaman (s) ve son düzey (dBFS).
pub fn agc_settle(out: &[f32], active: &[bool], delay: usize) -> (Option<f32>, f32) {
    let win = 24_000usize;
    let mut levels: Vec<(usize, f32)> = Vec::new();
    for w in 0..active.len() / win {
        let a = w * win;
        let (mut e, mut c) = (0.0f64, 0usize);
        for i in a..a + win {
            if active[i]
                && let Some(s) = out.get(i + delay)
            {
                e += f64::from(*s) * f64::from(*s);
                c += 1;
            }
        }
        if c >= win / 4 {
            levels.push((a, 10.0 * ((e / c as f64).max(1e-20)).log10() as f32));
        }
    }
    let tail_from = active.len().saturating_sub(4 * 48_000);
    let tail: Vec<f32> = levels
        .iter()
        .filter(|l| l.0 >= tail_from)
        .map(|l| l.1)
        .collect();
    if tail.is_empty() {
        return (None, f32::NAN);
    }
    let fin = tail.iter().sum::<f32>() / tail.len() as f32;
    let settle = (0..levels.len())
        .find(|&i| levels[i..].iter().all(|l| (l.1 - fin).abs() <= 3.0))
        .map(|i| levels[i].0 as f32 / 48_000.0);
    (settle, fin)
}

/// Gerçek konuşma araları (≥ 0,5 s, `from`dan sonra), ölçüme uygun iç bölgeleriyle: ilk
/// 100 ms (önceki konuşmanın kuyruğu/geçiş) ve son 50 ms atlanır. Son 50 ms'in atlanma
/// nedeni: `active` zarf > 0,05 ile işaretlenir; hece zarfı sin² olduğundan konuşma, işaret
/// başlamadan 12–24 ms önce yükselmeye başlar (girdinin kendisi; pompalama değil).
pub fn gaps(active: &[bool], from: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, a) in active.iter().enumerate().skip(from) {
        match (start, *a) {
            (None, false) => start = Some(i),
            (Some(s), true) => {
                if i - s >= 24_000 {
                    out.push((s + 4_800, i - 2_400));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

fn seg_dbfs(x: &[f32], a: usize, b: usize, delay: usize) -> f32 {
    let seg: Vec<f32> = (a..b).filter_map(|i| x.get(i + delay).copied()).collect();
    dbfs(&seg)
}

/// Konuşma aralarındaki ([`gaps`]) ortalama düzey (dBFS): yalnız gürültü (ve işlemenin
/// artığı); hece vadileri dahil edilmez (bkz. [`masked_dbfs`]).
pub fn gap_dbfs(x: &[f32], active: &[bool], delay: usize, from: usize) -> f32 {
    let (mut e, mut c) = (0.0f64, 0usize);
    for (a, b) in gaps(active, from) {
        for i in a..b {
            if let Some(s) = x.get(i + delay) {
                e += f64::from(*s) * f64::from(*s);
                c += 1;
            }
        }
    }
    10.0 * ((e / c.max(1) as f64).max(1e-20)).log10() as f32
}

/// Duraklama içi gürültü yükselmesi (pompalama): her aranın ([`gaps`]) ilk ve son 100 ms'i
/// arasındaki çıkış düzeyi farkının (dB) en büyüğü, ve ara düzeylerinin yayılımı.
pub fn pumping(out: &[f32], active: &[bool], delay: usize, from: usize) -> (f32, f32) {
    let mut rise = f32::MIN;
    let mut levels = Vec::new();
    for (a, e) in gaps(active, from) {
        let first = seg_dbfs(out, a, a + 4_800, delay);
        let last = seg_dbfs(out, e - 4_800, e, delay);
        rise = rise.max(last - first);
        levels.push(seg_dbfs(out, a, e, delay));
    }
    let spread = levels.iter().copied().fold(f32::MIN, f32::max)
        - levels.iter().copied().fold(f32::MAX, f32::min);
    (rise, if levels.is_empty() { 0.0 } else { spread })
}

// --- Word starts (T008-B1 fix round 1) -------------------------------------------------
//
// Synthetic word onsets for measuring how much of a word start the `Güçlü` gate removes.
// NOT speech: a harmonic "vowel" (f0 110–210 Hz, two formant-like peaks), a fricative-like
// burst of high-passed noise, a plosive-like broadband burst plus aspiration. Onsets are
// placed at chosen offsets inside the 480-sample block, because the gate decides once per
// block (the reviewer's finding: block-aligned onsets hide the loss).

/// Kind of word start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WordStart {
    /// Vowel with a raised-cosine attack of `attack` samples.
    Vowel { attack: usize },
    /// 60 ms fricative-like noise (+12 dB/oct high-passed white noise, 12 dB below the
    /// vowel), then the vowel (5 ms attack).
    Fricative,
    /// Plosive-like: 3 ms broadband burst (τ = 1 ms, peak ≈ vowel RMS × 4), 25 ms
    /// aspiration (high-passed noise 15 dB below the vowel), then the vowel (5 ms attack).
    Plosive,
    /// Breathy "h": 80 ms of high-passed noise 25 dB below the vowel, then the vowel (5 ms
    /// attack).
    Breathy,
    /// A click ([`add_click`], peak = vowel RMS × 4) `gap` samples before a vowel (5 ms
    /// attack). The word start is the vowel; the click is the event before it.
    ClickBefore { gap: usize },
}

impl WordStart {
    /// Length (samples) of the consonant before the vowel (0 for a vowel).
    pub fn head(self) -> usize {
        match self {
            Self::Vowel { .. } => 0,
            Self::Fricative => 2_880,
            Self::Plosive => 144 + 1_200,
            Self::Breathy => 3_840,
            Self::ClickBefore { gap } => gap,
        }
    }
}

/// Words every 1.2 s from 2.2 s on (first two seconds = warm-up), 350 ms of vowel each, at
/// `vowel_dbfs` RMS. Word `k` starts `offsets[k % offsets.len()]` samples after a block
/// boundary. Returns the signal (without noise) and the start of each word (consonant start
/// when there is one).
pub fn word_starts(
    n: usize,
    seed: u64,
    vowel_dbfs: f32,
    kind: WordStart,
    offsets: &[usize],
) -> (Vec<f32>, Vec<usize>) {
    let mut rng = Rng::new(seed);
    let mut x = vec![0.0f32; n];
    let mut starts = Vec::new();
    let amp = 10f32.powf(vowel_dbfs / 20.0);
    let vowel_len = (0.35 * SR) as usize;
    let mut k = 0usize;
    loop {
        let base = 96_000 + 9_600 + k * 57_600;
        let at = base + offsets.get(k % offsets.len().max(1)).copied().unwrap_or(0);
        if at + kind.head() + vowel_len + 4_800 >= n {
            break;
        }
        starts.push(at);
        let v_at = at + kind.head();
        match kind {
            WordStart::Vowel { attack } => add_vowel(&mut x, at, vowel_len, attack, amp, &mut rng),
            WordStart::Fricative => {
                add_hp_noise(&mut x, at, 2_880, amp * 0.25, &mut rng);
                add_vowel(&mut x, v_at, vowel_len, 240, amp, &mut rng);
            }
            WordStart::Plosive => {
                for i in 0..144 {
                    x[at + i] += 4.0 * amp * rng.bipolar() * (-(i as f32) / 48.0).exp();
                }
                add_hp_noise(&mut x, at + 144, 1_200, amp * 0.178, &mut rng);
                add_vowel(&mut x, v_at, vowel_len, 240, amp, &mut rng);
            }
            WordStart::Breathy => {
                add_hp_noise(&mut x, at, 3_840, amp * 0.056, &mut rng);
                add_vowel(&mut x, v_at, vowel_len, 240, amp, &mut rng);
            }
            WordStart::ClickBefore { .. } => {
                add_click(&mut x, at, (amp * 4.0).min(0.5), 900 + k as u64);
                add_vowel(&mut x, v_at, vowel_len, 240, amp, &mut rng);
            }
        }
        k += 1;
    }
    (x, starts)
}

/// Harmonic "vowel" at `amp` RMS with a raised-cosine attack and a 50 ms linear decay.
pub fn add_vowel(x: &mut [f32], at: usize, len: usize, attack: usize, amp: f32, rng: &mut Rng) {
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
        x[at + i] += g * env * v;
    }
}

/// High-passed (second difference, +12 dB/oct) white noise at `amp` RMS with 5 ms
/// raised-cosine fades.
pub fn add_hp_noise(x: &mut [f32], at: usize, len: usize, amp: f32, rng: &mut Rng) {
    let (mut p1, mut p2) = (0.0f32, 0.0f32);
    // Second difference of unit-variance white noise has variance 6.
    let g = amp / 6f32.sqrt() * 3f32.sqrt();
    let fade = 240.min(len / 2);
    for i in 0..len {
        let w = rng.bipolar();
        let v = w - 2.0 * p1 + p2;
        p2 = p1;
        p1 = w;
        let env = if i < fade {
            0.5 - 0.5 * (core::f32::consts::PI * i as f32 / fade as f32).cos()
        } else if i >= len - fade {
            0.5 - 0.5 * (core::f32::consts::PI * (len - i) as f32 / fade as f32).cos()
        } else {
            1.0
        };
        x[at + i] += g * v * env;
    }
}

/// Energy (dB, mean square) of `y[a..a + len]` (−200 if out of range).
pub fn win_db(y: &[f32], a: usize, len: usize) -> f32 {
    let Some(s) = y.get(a..a + len) else {
        return -200.0;
    };
    let e: f64 = s.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / len as f64;
    (10.0 * e.max(1e-20).log10()) as f32
}

/// Keyboard/mouse-like click: two short broadband transients ("press" and a weaker
/// "release" 4 ms later), each decaying with τ = 1 ms; 8 ms in total. Peak ≈ `amp`.
pub const CLICK_LEN: usize = 384;

/// Adds a click at `at`.
pub fn add_click(x: &mut [f32], at: usize, amp: f32, seed: u64) {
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

/// `count` block offsets (0..480) drawn at random (seeded): word starts or events land at
/// arbitrary positions inside the 10 ms block and inside the 2.5 ms sub-block.
pub fn random_offsets(count: usize, seed: u64) -> Vec<usize> {
    let mut r = Rng::new(seed);
    (0..count)
        .map(|_| ((r.next_f32() * 480.0) as usize).min(479))
        .collect()
}

// --- Non-speech events (T008-B1 fix round 2) ---------------------------------------------
//
// Synthetic keyboard/mouse-like events for the `Güçlü` gate's provisional opening. NOT
// recordings of real devices: shapes chosen to cover the reviewer's cases (single and double
// clicks, ringing clicks, short noise bursts, typing).

/// A non-speech event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// One [`add_click`] (8 ms: press + release 4 ms later, τ = 1 ms each).
    Click,
    /// Two clicks `gap_ms` apart (second one 0.8 × the first).
    DoubleClick {
        /// Distance between the click starts (ms).
        gap_ms: u32,
    },
    /// Broadband impulse ringing out exponentially with τ = `tau_ms`, 6 τ long.
    Ring {
        /// Decay time constant (ms).
        tau_ms: u32,
    },
    /// A 30 ms resonant ring (damped 1.1 kHz + 2.9 kHz partials and noise, τ = 10 ms,
    /// cut at 30 ms with a 2 ms fade).
    Ring30,
    /// White-noise burst of `ms` with 1 ms raised-cosine fades.
    Burst {
        /// Length (ms).
        ms: u32,
    },
    /// Typing: 5 clicks 70–180 ms apart (random).
    Typing,
}

impl Event {
    /// Length (samples) of the event, for the measurement window.
    pub fn len(self) -> usize {
        match self {
            Self::Click => CLICK_LEN,
            Self::DoubleClick { gap_ms } => gap_ms as usize * 48 + CLICK_LEN,
            Self::Ring { tau_ms } => 6 * 48 * tau_ms as usize,
            Self::Ring30 => 1_440,
            Self::Burst { ms } => 48 * ms as usize,
            Self::Typing => 4 * 180 * 48 + CLICK_LEN,
        }
    }

    /// Short name for tables.
    pub fn name(self) -> String {
        match self {
            Self::Click => "tek tik".into(),
            Self::DoubleClick { gap_ms } => format!("cift tik {gap_ms} ms"),
            Self::Ring { tau_ms } => format!("cinlayan tik tau {tau_ms} ms"),
            Self::Ring30 => "cinlama 30 ms".into(),
            Self::Burst { ms } => format!("gurultu patlamasi {ms} ms"),
            Self::Typing => "yazma (5 tik)".into(),
        }
    }

    /// The events the gate is measured on, in table order.
    pub fn all() -> [Self; 11] {
        [
            Self::Click,
            Self::DoubleClick { gap_ms: 15 },
            Self::DoubleClick { gap_ms: 30 },
            Self::DoubleClick { gap_ms: 60 },
            Self::Ring { tau_ms: 3 },
            Self::Ring { tau_ms: 5 },
            Self::Ring30,
            Self::Burst { ms: 20 },
            Self::Burst { ms: 50 },
            Self::Burst { ms: 100 },
            Self::Typing,
        ]
    }

    /// Single or double click (the selection rule's events).
    pub fn is_click(self) -> bool {
        matches!(self, Self::Click | Self::DoubleClick { .. })
    }
}

/// Adds one `kind` event at `at` with peak (clicks/rings) or RMS (bursts) `amp`. Returns the
/// sample just after its end.
pub fn add_event(x: &mut [f32], at: usize, kind: Event, amp: f32, rng: &mut Rng) -> usize {
    let seed = 1 + (rng.next_f32() * 1.0e6) as u64;
    match kind {
        Event::Click => add_click(x, at, amp, seed),
        Event::DoubleClick { gap_ms } => {
            add_click(x, at, amp, seed);
            add_click(x, at + gap_ms as usize * 48, amp * 0.8, seed + 1);
        }
        Event::Ring { tau_ms } => {
            let tau = 48.0 * tau_ms as f32;
            for i in 0..kind.len() {
                x[at + i] += amp * rng.bipolar() * (-(i as f32) / tau).exp();
            }
        }
        Event::Ring30 => {
            let len = kind.len();
            for i in 0..len {
                let t = i as f32 / SR;
                let env = (-(i as f32) / 480.0).exp() * ((len - i) as f32 / 96.0).min(1.0);
                let tone = 0.6 * (2.0 * core::f32::consts::PI * 1_100.0 * t).sin()
                    + 0.3 * (2.0 * core::f32::consts::PI * 2_900.0 * t).sin()
                    + 0.3 * rng.bipolar();
                x[at + i] += amp * env * tone;
            }
        }
        Event::Burst { .. } => {
            let len = kind.len();
            let g = amp * 3f32.sqrt();
            for i in 0..len {
                let env = if i < 48 {
                    0.5 - 0.5 * (core::f32::consts::PI * i as f32 / 48.0).cos()
                } else if i >= len - 48 {
                    0.5 - 0.5 * (core::f32::consts::PI * (len - i) as f32 / 48.0).cos()
                } else {
                    1.0
                };
                x[at + i] += g * env * rng.bipolar();
            }
        }
        Event::Typing => {
            let mut t = at;
            for k in 0..5 {
                let a = amp * (0.6 + 0.4 * rng.next_f32());
                add_click(x, t, a, seed + k);
                t += (70.0 + 110.0 * rng.next_f32()) as usize * 48;
            }
            return t - (70 * 48) + CLICK_LEN;
        }
    }
    at + kind.len()
}

/// `count` events of `kind` in pink noise at `floor_dbfs` (RMS), nothing else. First event
/// after 2 s (warm-up); each event in its own slot of event length + 500 ms (the gate is back
/// at its floor between them: provisional 50 ms + release 150 ms), at a random offset inside the block (and sub-block) and a
/// random 0–100 ms jitter. Peak (clicks, rings) log-uniform −34…−10 dBFS; burst RMS
/// log-uniform −40…−20 dBFS. Returns the signal, and per event its start and end.
pub fn event_scene(
    count: usize,
    seed: u64,
    floor_dbfs: f32,
    kind: Event,
) -> (Vec<f32>, Vec<(usize, usize)>) {
    let slot = kind.len() + 24_000;
    let n = 96_000 + count * slot + 48_000;
    let mut x = pink(n, seed, floor_dbfs);
    let mut rng = Rng::new(seed ^ 0x005E_ED0E_7EA7);
    let mut ev = Vec::with_capacity(count);
    for k in 0..count {
        let base = 96_000 + k * slot;
        let at = base / 480 * 480
            + ((rng.next_f32() * 480.0) as usize).min(479)
            + 480 * ((rng.next_f32() * 10.0) as usize);
        let db = match kind {
            Event::Burst { .. } => -40.0 + 20.0 * rng.next_f32(),
            _ => -34.0 + 24.0 * rng.next_f32(),
        };
        let end = add_event(&mut x, at, kind, 10f32.powf(db / 20.0), &mut rng);
        ev.push((at, end));
    }
    (x, ev)
}

// --- Device-like events for real-speech scenes (T025 stage 0) ----------------------------
//
// Synthetic, NOT recordings. Unlike [`add_click`] (white, 8 ms) these have resonances, a
// separate press and release, and a tonal stick-slip creak, so an engine cannot remove them
// just because they are white.

/// A device-like non-speech sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceSound {
    /// The project's older white 8 ms click ([`add_click`]), for comparison with T008-B1.
    Click,
    /// Mouse click: press and (weaker) release 60–100 ms later; 2.4/4.3/7.1 kHz resonances
    /// with τ ≈ 1–2 ms plus a noise tick.
    Mouse,
    /// Keyboard stroke: low "thock" (≈ 280 Hz, τ 9 ms) with 1.7/3.9 kHz case resonances,
    /// release 70–110 ms later.
    Key,
    /// Keyboard stroke without the low "thock" (headset boom away from the desk): 1.7/3.9/6.2
    /// kHz, τ ≈ 1.5–3 ms, stronger noise tick; release 70–110 ms later.
    KeyLight,
    /// Chair creak: 450 ms irregular stick-slip pulse train (35 → 110 Hz) exciting
    /// 430/910/1750/2650 Hz resonances (voice-like pitch range on purpose).
    Creak,
}

impl DeviceSound {
    /// All sounds, in table order.
    pub const ALL: [Self; 5] = [
        Self::Click,
        Self::Mouse,
        Self::Key,
        Self::KeyLight,
        Self::Creak,
    ];

    /// Table name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Mouse => "mouse",
            Self::Key => "key",
            Self::KeyLight => "keylight",
            Self::Creak => "creak",
        }
    }

    /// Longest possible length (samples).
    pub fn max_len(self) -> usize {
        match self {
            Self::Click => 960,
            Self::Mouse => 5_760,
            Self::Key | Self::KeyLight => 7_680,
            Self::Creak => 24_000,
        }
    }

    /// Renders the sound with absolute peak `peak` (linear), `max_len` samples long.
    pub fn render(self, peak: f32, rng: &mut Rng) -> Vec<f32> {
        let mut v = vec![0.0f32; self.max_len()];
        match self {
            Self::Click => add_click(&mut v, 0, 1.0, 1 + (rng.next_f32() * 1.0e6) as u64),
            Self::KeyLight => {
                let parts = [
                    (1_700.0, 0.4, 140.0),
                    (3_900.0, 0.6, 90.0),
                    (6_200.0, 0.4, 70.0),
                ];
                mix_at(&mut v, 0, &resonant_hit(rng, &parts, (0.9, 90.0), 1.0));
                let up = 3_360 + (rng.next_f32() * 1_920.0) as usize;
                mix_at(&mut v, up, &resonant_hit(rng, &parts, (0.7, 60.0), 0.5));
            }
            Self::Mouse => {
                let parts = [
                    (2_400.0, 0.7, 90.0),
                    (4_300.0, 0.6, 60.0),
                    (7_100.0, 0.4, 45.0),
                ];
                mix_at(&mut v, 0, &resonant_hit(rng, &parts, (0.6, 40.0), 1.0));
                let up = 2_880 + (rng.next_f32() * 1_920.0) as usize;
                mix_at(&mut v, up, &resonant_hit(rng, &parts, (0.5, 35.0), 0.6));
            }
            Self::Key => {
                let parts = [
                    (280.0, 0.9, 430.0),
                    (1_700.0, 0.6, 180.0),
                    (3_900.0, 0.5, 110.0),
                ];
                mix_at(&mut v, 0, &resonant_hit(rng, &parts, (0.7, 90.0), 1.0));
                let up = 3_360 + (rng.next_f32() * 1_920.0) as usize;
                mix_at(&mut v, up, &resonant_hit(rng, &parts, (0.5, 60.0), 0.4));
            }
            Self::Creak => {
                let len = 21_600usize;
                let parts = [
                    (430.0, 0.7, 260.0),
                    (910.0, 1.0, 220.0),
                    (1_750.0, 0.7, 150.0),
                    (2_650.0, 0.5, 100.0),
                ];
                let mut at = 0.0f32;
                while (at as usize) < len {
                    let p = at / len as f32;
                    // Raised-sine envelope, irregular strength.
                    let env = (core::f32::consts::PI * p).sin() * (0.6 + 0.4 * rng.next_f32());
                    let h = resonant_hit(rng, &parts, (0.15, 60.0), env);
                    mix_at(&mut v, at as usize, &h);
                    let rate = (35.0 + 75.0 * p) * (0.85 + 0.3 * rng.next_f32());
                    at += SR / rate;
                }
            }
        }
        // 5 ms fade at the very end, then peak scaling.
        let n = v.len();
        for (i, s) in v.iter_mut().rev().take(240.min(n)).enumerate() {
            *s *= i as f32 / 240.0;
        }
        let m = v.iter().fold(1e-9f32, |m, s| m.max(s.abs()));
        for s in &mut v {
            *s *= peak / m;
        }
        v
    }
}

/// One damped resonant hit (60 ms): `(frequency Hz, amplitude, τ samples)` partials (common
/// ±6 % detune), noise `(amplitude, τ samples)`, 0.2 ms attack, gain `g`.
fn resonant_hit(rng: &mut Rng, parts: &[(f32, f32, f32)], noise: (f32, f32), g: f32) -> Vec<f32> {
    let detune = 0.94 + 0.12 * rng.next_f32();
    (0..2_880)
        .map(|i| {
            let t = i as f32;
            let mut x = noise.0 * rng.bipolar() * (-t / noise.1).exp();
            for (f, a, tau) in parts {
                x += a
                    * (2.0 * core::f32::consts::PI * f * detune * t / SR).sin()
                    * (-t / tau).exp();
            }
            g * (t / 10.0).min(1.0) * x
        })
        .collect()
}

/// Adds `src` into `dst` at `at` (clipped to `dst`).
pub fn mix_at(dst: &mut [f32], at: usize, src: &[f32]) {
    for (d, s) in dst.iter_mut().skip(at).zip(src) {
        *d += *s;
    }
}
