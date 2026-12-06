//! Deterministic synthetic test signals (48 kHz mono, f32 in [-1, 1]).
//!
//! NONE of these is real speech. `speech_like` is a source-filter imitation
//! (harmonic glottal source + moving formant resonators + fricative noise +
//! syllabic envelope + pauses). It exercises the codec's voiced/unvoiced/silence
//! decisions but is not a substitute for a speech corpus.
//!
//! (Copied verbatim from spikes/s4-opus/src/signals.rs; spikes are standalone.)
#![allow(dead_code)]

use std::f32::consts::PI;

pub const SR: f32 = 48_000.0;

/// xorshift64* PRNG (deterministic, no external crate).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.uniform()
    }
    /// Uniform white noise in [-1, 1).
    pub fn white(&mut self) -> f32 {
        self.uniform() * 2.0 - 1.0
    }
}

/// Two-pole resonator with approximately unity peak gain.
#[derive(Clone, Copy, Default)]
struct Reson {
    y1: f32,
    y2: f32,
}

impl Reson {
    fn tick(&mut self, x: f32, freq: f32, bw: f32) -> f32 {
        let r = (-PI * bw / SR).exp();
        let a1 = 2.0 * r * (2.0 * PI * freq / SR).cos();
        let a2 = -r * r;
        let b0 = 1.0 - r;
        let y = b0 * x + a1 * self.y1 + a2 * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn rms(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Scale so that the RMS over samples above a small gate equals `target_db`.
fn normalize_active(x: &mut [f32], target_db: f32) {
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    if peak <= 0.0 {
        return;
    }
    let gate = peak * 1e-3;
    let active: Vec<f32> = x.iter().copied().filter(|v| v.abs() > gate).collect();
    let r = rms(&active);
    if r <= 0.0 {
        return;
    }
    let g = db_to_lin(target_db) / r;
    for v in x.iter_mut() {
        *v = (*v * g).clamp(-1.0, 1.0);
    }
}

/// Vowel formant targets (F1, F2, F3) in Hz, roughly adult-male averages.
const VOWELS: [(f32, f32, f32); 6] = [
    (730.0, 1090.0, 2440.0), // a
    (530.0, 1840.0, 2480.0), // e
    (270.0, 2290.0, 3010.0), // i
    (570.0, 840.0, 2410.0),  // o
    (300.0, 870.0, 2240.0),  // u
    (440.0, 1020.0, 2240.0), // schwa-ish
];

/// Speech-LIKE signal (NOT speech): talk spurts of syllables with pauses.
/// Active-level RMS about -23 dBFS, noise floor -65 dBFS.
pub fn speech_like(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut out = vec![0f32; n];
    let mut i = 0usize;
    let mut phase = 0f32;
    let mut res = [Reson::default(); 3];
    let mut fric = [Reson::default(); 1];
    let mut hp_prev = 0f32;
    while i < n {
        // Talk spurt.
        let spurt_len = (rng.range(1.0, 3.0) * SR) as usize;
        let spurt_end = (i + spurt_len).min(n);
        let base_f0 = rng.range(95.0, 210.0);
        let mut f0_decl = 1.1f32;
        while i < spurt_end {
            let syl_len = (rng.range(0.15, 0.30) * SR) as usize;
            let syl_end = (i + syl_len).min(spurt_end);
            let len = (syl_end - i).max(1) as f32;
            let v0 = VOWELS[(rng.next_u64() % VOWELS.len() as u64) as usize];
            let v1 = VOWELS[(rng.next_u64() % VOWELS.len() as u64) as usize];
            let has_fric = rng.uniform() < 0.35;
            let fric_len = if has_fric {
                (rng.range(0.04, 0.09) * SR) as usize
            } else {
                0
            };
            let fric_freq = rng.range(3500.0, 6500.0);
            let amp = rng.range(0.6, 1.0);
            let f0 = base_f0 * f0_decl;
            f0_decl = (f0_decl - 0.03).max(0.85);
            let start = i;
            while i < syl_end {
                let t = (i - start) as f32 / len; // 0..1 inside syllable
                let mut s = 0f32;
                if i - start < fric_len {
                    // Unvoiced fricative: high-passed, resonated noise.
                    let w = rng.white();
                    let hp = w - hp_prev;
                    hp_prev = w;
                    let fe = ((i - start) as f32 / fric_len as f32 * PI).sin();
                    s += 0.8 * fe * fric[0].tick(hp, fric_freq, 1500.0) * 4.0;
                } else {
                    // Voiced: band-limited sawtooth with f0 drift, through 3 formants.
                    let f = f0 * (1.0 + 0.04 * (2.0 * PI * 5.0 * t).sin()) * (1.0 - 0.08 * t);
                    phase += 2.0 * PI * f / SR;
                    if phase > 2.0 * PI {
                        phase -= 2.0 * PI;
                    }
                    let nh = ((7000.0 / f) as usize).clamp(1, 60);
                    let mut src = 0f32;
                    for h in 1..=nh {
                        src += (h as f32 * phase).sin() / h as f32;
                    }
                    src += 0.02 * rng.white(); // aspiration
                    let fm = |a: f32, b: f32| a + (b - a) * t;
                    let y1 = res[0].tick(src, fm(v0.0, v1.0), 90.0);
                    let y2 = res[1].tick(src, fm(v0.1, v1.1), 120.0);
                    let y3 = res[2].tick(src, fm(v0.2, v1.2), 170.0);
                    s += y1 + y2 * 0.6 + y3 * 0.3;
                }
                // Syllabic envelope (raised cosine).
                let env = (PI * t).sin().powf(0.6);
                out[i] = s * env * amp;
                i += 1;
            }
        }
        // Pause.
        let pause = (rng.range(0.3, 1.0) * SR) as usize;
        i = (i + pause).min(n);
    }
    normalize_active(&mut out, -23.0);
    let floor = db_to_lin(-65.0);
    for v in out.iter_mut() {
        *v = (*v + floor * rng.white() * 1.73).clamp(-1.0, 1.0); // ~uniform RMS correction
    }
    out
}

/// Near-silence: white noise at -70 dBFS RMS (not digital zero).
pub fn silence(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let g = db_to_lin(-70.0) * 1.73;
    (0..n).map(|_| g * rng.white()).collect()
}

/// White noise, -30 dBFS RMS.
pub fn white(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let g = db_to_lin(-30.0) * 1.73;
    (0..n).map(|_| g * rng.white()).collect()
}

/// Pink noise (Paul Kellet's filter), normalised to -30 dBFS RMS.
#[allow(clippy::excessive_precision)] // published filter coefficients
pub fn pink(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6) =
        (0f32, 0f32, 0f32, 0f32, 0f32, 0f32, 0f32);
    let mut out: Vec<f32> = (0..n)
        .map(|_| {
            let w = rng.white();
            b0 = 0.99886 * b0 + w * 0.0555179;
            b1 = 0.99332 * b1 + w * 0.0750759;
            b2 = 0.96900 * b2 + w * 0.1538520;
            b3 = 0.86650 * b3 + w * 0.3104856;
            b4 = 0.55000 * b4 + w * 0.5329522;
            b5 = -0.7616 * b5 - w * 0.0168980;
            let p = b0 + b1 + b2 + b3 + b4 + b5 + b6 + w * 0.5362;
            b6 = w * 0.115926;
            p
        })
        .collect();
    let r = rms(&out);
    let g = db_to_lin(-30.0) / r.max(1e-9);
    for v in out.iter_mut() {
        *v = (*v * g).clamp(-1.0, 1.0);
    }
    out
}

/// Keyboard-like clicks: short resonant noise bursts every 60-250 ms over a -65 dBFS floor.
pub fn keyboard(n: usize, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let floor = db_to_lin(-65.0) * 1.73;
    let mut out: Vec<f32> = (0..n).map(|_| floor * rng.white()).collect();
    let mut i = (rng.range(0.05, 0.2) * SR) as usize;
    while i < n {
        let len = (rng.range(0.003, 0.008) * SR) as usize;
        let tau = rng.range(0.0008, 0.002) * SR;
        let freq = rng.range(1800.0, 4500.0);
        let peak = db_to_lin(rng.range(-16.0, -6.0));
        let mut r = Reson::default();
        for k in 0..len {
            if i + k >= n {
                break;
            }
            let e = (-(k as f32) / tau).exp();
            let x = rng.white();
            out[i + k] += peak * e * (0.5 * x + 3.0 * r.tick(x, freq, 600.0));
        }
        i += (rng.range(0.06, 0.25) * SR) as usize;
    }
    for v in out.iter_mut() {
        *v = v.clamp(-1.0, 1.0);
    }
    out
}

pub fn by_name(name: &str, n: usize, seed: u64) -> Vec<f32> {
    match name {
        "speech_like" => speech_like(n, seed),
        "silence" => silence(n, seed),
        "white" => white(n, seed),
        "pink" => pink(n, seed),
        "keyboard" => keyboard(n, seed),
        _ => vec![0.0; n],
    }
}

pub const NAMES: [&str; 5] = ["speech_like", "silence", "white", "pink", "keyboard"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_bounded() {
        for name in NAMES {
            let a = by_name(name, 48_000, 7);
            let b = by_name(name, 48_000, 7);
            assert_eq!(a, b, "{name} not deterministic");
            assert!(
                a.iter().all(|v| v.is_finite() && v.abs() <= 1.0),
                "{name} out of range"
            );
        }
    }

    #[test]
    fn speech_like_has_pauses_and_activity() {
        let x = speech_like(48_000 * 10, 1);
        let frames: Vec<f32> = x.chunks(960).map(rms).collect();
        let loud = frames.iter().filter(|&&r| r > db_to_lin(-40.0)).count();
        let quiet = frames.iter().filter(|&&r| r < db_to_lin(-55.0)).count();
        assert!(loud > 100, "loud={loud}");
        assert!(quiet > 20, "quiet={quiet}");
    }
}
