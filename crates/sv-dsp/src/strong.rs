//! `Güçlü` (strong, classical) noise suppression engine. Owner: T008 (B1a; ADR-005
//! appendix D).
//!
//! ## What it is
//! ```text
//!            ┌──────────── sonora NS (VeryHigh, ≈21 dB) ──── 334-sample delay ───┐
//! input ─────┤                                                                    ├─ × gain ─→ output
//!            └─ HPF ─→ ×32768 ─→ RNN VAD (WebRTC AGC2) ─→ hysteresis/hold ─→ gain ┘
//! ```
//! - sonora NS at `VeryHigh` removes stationary noise (fan, hiss) more strongly than
//!   `Hafif` (`Moderate`, ≈12 dB).
//! - A **downward expander** driven by the WebRTC RNN voice activity detector lowers the
//!   NS output to [`EXPANDER_FLOOR_DB`] when nobody is talking. This is what removes
//!   keyboard/mouse clicks **between words** (a stationary-noise suppressor lets them
//!   through: their energy is far above the noise estimate).
//! - **Zero added latency, free look-ahead:** the VAD looks at the NS *input* of the current
//!   block, the gain is applied to the NS *output*, which is the input delayed by
//!   [`SONORA_NS_LATENCY`] (334 samples ≈ 7 ms). A decision taken on block *k* is therefore
//!   applied to audio that is still 7 ms "in the past", and [`ATTACK_SAMPLES`] is shorter
//!   than that look-ahead. Declared latency = [`STRONG_NS_LATENCY`] = sonora NS latency.
//!
//! ## What it does NOT do (honest limits; measured numbers in `tests/strong.rs`)
//! - Clicks **during** speech (and in the hold/release tail after it) pass like in `Hafif`:
//!   the gate is open there by design.
//! - If the VAD needs more than one 10 ms block to recognise a word onset, the first
//!   milliseconds of that onset are attenuated (the look-ahead is only ≈7 ms). Measured on
//!   synthetic speech: see `strong_preserves_word_onsets`.
//! - Loud tonal/voiced-like noise (e.g. strong 50 Hz hum with harmonics, measured on the
//!   synthetic hum at −50 dBFS and louder) makes the RNN VAD report speech: the gate then
//!   stays open and the engine behaves like sonora NS `VeryHigh` alone (fail-open: natural
//!   sound is preferred over silence).
//!
//! ## Real-time contract
//! [`StrongNs::process`] does not allocate, lock, log or make system calls; every buffer is
//! allocated in [`StrongNs::new`]. The VAD wrapper and its resampler are allocation-free
//! after construction (source: `sonora-agc2 0.3.0 vad_wrapper.rs`, verified by
//! `tests/no_alloc.rs`, including construction on one thread and processing on another).
//! The VAD's only logging dependency (`tracing`) is not on the VAD path (it is used only by
//! `clipping_predictor_level_buffer.rs`).
//!
//! ## VAD input scale (verified from source, then tested)
//! `VoiceActivityDetectorWrapper::analyze` expects **FloatS16** samples (±32768), not ±1.0:
//! sonora calls it from `GainController2::process` on the `AudioBuffer`, which holds
//! FloatS16 (`audio_buffer.rs`: "converted to FloatS16 internally"), and the RNN feature
//! extractor declares a frame silent below a fixed band-energy threshold
//! (`spectral_features.rs` `SILENCE_THRESHOLD = 0.04`), which a ±1.0 signal at normal
//! speech level never exceeds. Measured: ±1.0 input → probability 0 on speech-like signal;
//! ×32768 → ≈1. Test: `vad_input_scale_is_float_s16`.

use sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper;
use sv_core::audio::{BLOCK_10MS, SAMPLE_RATE_HZ};

use crate::chain::{BlockProcessor, flush_denormals};
use crate::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf, SonoraNs, SonoraNsLevel};

/// Declared latency of the strong engine (48 kHz samples): exactly the sonora NS latency.
/// The expander adds none (it gates the already-delayed NS output). Test:
/// `strong_latency_equals_sonora_ns`.
pub const STRONG_NS_LATENCY: u32 = SONORA_NS_LATENCY;

/// sonora NS level used by the strong engine: `VeryHigh` (sonora 0.3.0 `config.rs`:
/// ≈21 dB, vs ≈12 dB for `Moderate`/`Hafif`). Risk: more musical noise / coloration than
/// `Moderate` (listening test T008-GC).
pub const STRONG_NS_LEVEL: SonoraNsLevel = SonoraNsLevel::VeryHigh;

/// Expander floor (dB): gain applied when nobody is talking. ADR-005 D asks for
/// −20…−30 dB. −24 dB: a click that passes NS at, say, −20 dBFS lands at ≈−44 dBFS, near a
/// quiet room's noise floor, while the gate stays a gain change, not a switch: the
/// residual remains a continuous signal (no digital silence, no on/off of the noise floor,
/// a breath or a very soft word the VAD misses is softened, not deleted). A deeper floor
/// would make a missed soft onset disappear entirely; a shallower one leaves clicks
/// clearly audible. Never a hard mute. Note: after NS `VeryHigh` the stationary noise in a
/// pause is already ≈ −58…−68 dBFS on the synthetic tests, so with the floor it is
/// ≈ −82…−92 dBFS, i.e. inaudible — the floor matters for the click, not the room tone.
pub const EXPANDER_FLOOR_DB: f32 = -24.0;

/// [`EXPANDER_FLOOR_DB`] as a linear gain (10^(−24/20)). Test: `floor_gain_matches_db`.
pub const EXPANDER_FLOOR_GAIN: f32 = 0.063_095_73;

/// Attack (samples): the gate goes from floor to unity linearly in 2 ms. Must be shorter
/// than the look-ahead ([`SONORA_NS_LATENCY`] = 334 samples) so the gate is fully open
/// before an onset detected in the same block reaches the output; 2 ms is long enough that
/// the ramp itself is not an audible step (largest per-sample gain change
/// (1 − 0.063)/96 ≈ 0.0098). Test: `expander_ramps_are_click_free`.
pub const ATTACK_SAMPLES: u32 = 96;

/// Hold (samples, 200 ms): after the VAD last reported speech, the gate stays fully open
/// this long. Bridges syllable valleys and short pauses inside a sentence (measured on the
/// synthetic speech: the VAD drops to ≈0 for 30–40 ms between syllables) and VAD dips, and
/// covers the 7 ms the output lags the VAD. ADR-005 D: 150–300 ms.
pub const HOLD_SAMPLES: u32 = 9_600;

/// Release (samples, 150 ms): after the hold, the gain falls from unity to the floor with a
/// constant dB slope (exponential in amplitude, 0.16 dB/ms) — slow enough to sound like a
/// natural decay of the room tone rather than a gate "chop", fast enough that a click
/// ≥ 350 ms after the last word is fully attenuated.
pub const RELEASE_SAMPLES: u32 = 7_200;

/// VAD probability at or above which the gate opens. Measured with the engine's own VAD
/// path (HPF + FloatS16) on noise only (synthetic white −45, pink −35/−50 dBFS): 99th
/// percentile ≤ 0.14, maximum ≤ 0.20 (`vad_input_scale_is_float_s16`); without the HPF the
/// maximum on white/pink noise was 0.33 and pink −35 reached 0.99. Speech-like signal:
/// crosses 0.5 one to three 10 ms blocks after the onset and stays ≈0.9–1.0. 0.5 keeps a
/// margin above noise while catching an onset about one block earlier than the WebRTC AGC2
/// confidence threshold (0.95) would.
pub const VAD_OPEN_PROBABILITY: f32 = 0.5;

/// VAD probability below which the gate is considered closed again (hysteresis; the hold
/// then starts). Between this and [`VAD_OPEN_PROBABILITY`] the previous state is kept so a
/// probability hovering around one threshold does not toggle the gate.
pub const VAD_CLOSE_PROBABILITY: f32 = 0.2;

/// VAD reset period (ms). The WebRTC default (`VAD_RESET_PERIOD_MS` = 1500 ms) clears the
/// RNN's hidden state every 1.5 s, also in the middle of a word; a gate should not depend
/// on that. 60 s keeps the RNN continuous over any realistic talk spurt while still bounding
/// how long any hypothetically latched state could persist. Measured on the synthetic
/// speech (`vad_reset_mid_speech_does_not_close_gate`): the RNN recovers within the same
/// block after a reset (lowest probability after a 1500 ms reset point 0.99), so even the
/// default would not have closed the gate there; the long period is a precaution for real
/// speech (softer, less periodic), not a measured necessity. A reset that lands mid-speech
/// is in any case bridged by [`HOLD_SAMPLES`].
pub const VAD_RESET_PERIOD_MS: i32 = 60_000;

/// Scale from our ±1.0 samples to the FloatS16 range the VAD expects (module docs).
pub const VAD_INPUT_SCALE: f32 = 32_768.0;

// Design invariants, checked at compile time.
const _: () = {
    assert!(EXPANDER_FLOOR_GAIN > 0.0, "never a hard mute");
    // The attack must finish inside the NS look-ahead.
    assert!(ATTACK_SAMPLES < SONORA_NS_LATENCY);
    assert!(VAD_CLOSE_PROBABILITY < VAD_OPEN_PROBABILITY);
    // Much longer than the WebRTC default (1500 ms).
    assert!(VAD_RESET_PERIOD_MS >= 10 * 1_500);
};

/// The gate: hysteresis on the VAD probability, hold, and a per-sample gain ramp.
/// Pure logic (no audio state), kept separate so it can be tested with scripted
/// probabilities.
#[derive(Debug, Clone)]
pub struct Expander {
    gain: f32,
    speech: bool,
    hold_left: u32,
    attack_step: f32,
    release_mul: f32,
}

impl Default for Expander {
    fn default() -> Self {
        Self::new()
    }
}

impl Expander {
    /// Closed gate at the floor (a call starts with silence; the first word re-opens it).
    pub fn new() -> Self {
        Self {
            gain: EXPANDER_FLOOR_GAIN,
            speech: false,
            hold_left: 0,
            attack_step: (1.0 - EXPANDER_FLOOR_GAIN) / ATTACK_SAMPLES as f32,
            // Constant dB slope: floor = 1 × mul^RELEASE_SAMPLES.
            release_mul: EXPANDER_FLOOR_GAIN.powf(1.0 / RELEASE_SAMPLES as f32),
        }
    }

    /// Feeds the VAD probability of the current block (once per block, before
    /// [`Self::apply`]). A non-finite probability counts as speech (fail-open).
    #[inline]
    pub fn update(&mut self, probability: f32) {
        if !probability.is_finite() || probability >= VAD_OPEN_PROBABILITY {
            self.speech = true;
        } else if probability < VAD_CLOSE_PROBABILITY {
            self.speech = false;
        }
        if self.speech {
            self.hold_left = HOLD_SAMPLES;
        }
    }

    /// Applies the gain sample by sample (in place).
    #[inline]
    pub fn apply(&mut self, block: &mut [f32]) {
        let mut gain = self.gain;
        let mut hold = self.hold_left;
        for s in block.iter_mut() {
            let open = self.speech || hold > 0;
            if !self.speech {
                hold = hold.saturating_sub(1);
            }
            gain = if open {
                (gain + self.attack_step).min(1.0)
            } else {
                (gain * self.release_mul).max(EXPANDER_FLOOR_GAIN)
            };
            *s *= gain;
        }
        self.gain = gain;
        self.hold_left = hold;
    }

    /// Current gain (linear).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Whether the VAD state (with hysteresis) is "speech".
    pub fn speech(&self) -> bool {
        self.speech
    }

    /// Remaining hold (samples).
    pub fn hold_left(&self) -> u32 {
        self.hold_left
    }

    /// Back to the initial (closed) state. Allocation-free.
    pub fn reset(&mut self) {
        self.gain = EXPANDER_FLOOR_GAIN;
        self.speech = false;
        self.hold_left = 0;
    }
}

/// The strong engine: sonora NS `VeryHigh` + RNN-VAD driven downward expander
/// (module docs). A [`BlockProcessor`], so it is wrapped by
/// [`crate::chain::Moded`] like the other engines and selected with
/// [`crate::chain::NsEngineKind::SonoraStrong`].
pub struct StrongNs {
    ns: SonoraNs,
    vad: VoiceActivityDetectorWrapper,
    /// HPF on the VAD path only (the NS has its own internal HPF; this one is the same
    /// WebRTC ≈80 Hz filter, zero latency). Why: the RNN VAD (whose own HPF is disabled in
    /// sonora) took low-frequency energy for voicing — measured without it: pink noise
    /// −35 dBFS → probability median 0.86, 50 Hz hum −60 dBFS → 0.985; with it: 0.02 and
    /// 0.003.
    vad_hpf: SonoraHpf,
    /// Sanitised input (finite, ±1.0) for the VAD path.
    vad_raw: Box<[f32; BLOCK_10MS]>,
    /// HPF'd, FloatS16-scaled VAD input.
    vad_in: Box<[f32; BLOCK_10MS]>,
    expander: Expander,
    last_probability: f32,
}

impl core::fmt::Debug for StrongNs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StrongNs")
            .field("expander", &self.expander)
            .field("last_probability", &self.last_probability)
            .finish_non_exhaustive()
    }
}

impl Default for StrongNs {
    fn default() -> Self {
        Self::new()
    }
}

impl StrongNs {
    /// Builds the engine (allocates; call off the audio thread). 48 kHz mono, 10 ms blocks.
    pub fn new() -> Self {
        Self::with_vad_reset_period(VAD_RESET_PERIOD_MS)
    }

    /// Like [`Self::new`] with a custom VAD reset period (ms, ≥ 20). Tests and evaluation
    /// only (e.g. to show what the 1500 ms WebRTC default would do).
    pub fn with_vad_reset_period(vad_reset_period_ms: i32) -> Self {
        let backend = sonora_simd::detect_backend();
        // `SAMPLE_RATE_HZ` is 48 000 (fits in i32).
        let rate = i32::try_from(SAMPLE_RATE_HZ).unwrap_or(48_000);
        Self {
            ns: SonoraNs::new(STRONG_NS_LEVEL),
            vad: VoiceActivityDetectorWrapper::with_reset_period(
                vad_reset_period_ms.max(20),
                backend,
                rate,
            ),
            vad_hpf: SonoraHpf::new(),
            vad_raw: Box::new([0.0; BLOCK_10MS]),
            vad_in: Box::new([0.0; BLOCK_10MS]),
            expander: Expander::new(),
            last_probability: 0.0,
        }
    }

    /// VAD speech probability of the last processed block.
    pub fn last_probability(&self) -> f32 {
        self.last_probability
    }

    /// The gate (diagnostics/tests).
    pub fn expander(&self) -> &Expander {
        &self.expander
    }
}

impl BlockProcessor for StrongNs {
    fn name(&self) -> &'static str {
        "sonora-strong"
    }

    fn latency_samples(&self) -> u32 {
        STRONG_NS_LATENCY
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        if input.len() != BLOCK_10MS || output.len() != BLOCK_10MS {
            return false;
        }
        // VAD path on the NS *input* (look-ahead). Sanitise first: a NaN would poison the HPF
        // and RNN states for good (neither can be reset without allocation).
        for (d, s) in self.vad_raw.iter_mut().zip(input) {
            *d = if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
        let _ = self
            .vad_hpf
            .process(&self.vad_raw[..], &mut self.vad_in[..]);
        for v in self.vad_in.iter_mut() {
            *v *= VAD_INPUT_SCALE;
        }
        let p = self.vad.analyze(&self.vad_in[..]);
        self.last_probability = p;
        self.expander.update(p);

        if !self.ns.process(input, output) {
            return false;
        }
        // Gain on the NS *output* (input delayed by SONORA_NS_LATENCY).
        self.expander.apply(output);
        let _ = flush_denormals(output);
        true
    }

    fn reset(&mut self) {
        // The NS and the VAD have no allocation-free reset (sonora `initialize` allocates;
        // the VAD wrapper exposes none): they keep adapting. Only the gate is closed.
        self.expander.reset();
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]
mod tests {
    use super::*;

    /// Runs `n` samples of ones through the gate, returning the per-sample gains.
    fn gains(e: &mut Expander, n: usize) -> Vec<f32> {
        let mut v = vec![1.0f32; n];
        for chunk in v.chunks_mut(BLOCK_10MS) {
            e.apply(chunk);
        }
        v
    }

    #[test]
    fn floor_gain_matches_db() {
        let g = 10f32.powf(EXPANDER_FLOOR_DB / 20.0);
        assert!((g - EXPANDER_FLOOR_GAIN).abs() < 1e-6, "{g}");
        assert!(
            (-30.0..=-20.0).contains(&EXPANDER_FLOOR_DB),
            "ADR-005 D range"
        );
        assert!(
            (150..=300).contains(&(HOLD_SAMPLES / 48)),
            "ADR-005 D hold range"
        );
        assert_eq!(STRONG_NS_LATENCY, SONORA_NS_LATENCY);
    }

    #[test]
    fn starts_closed_and_attack_completes_within_attack_samples() {
        let mut e = Expander::new();
        assert_eq!(e.gain(), EXPANDER_FLOOR_GAIN);
        e.update(1.0);
        let g = gains(&mut e, BLOCK_10MS);
        let full = g.iter().position(|v| *v == 1.0).unwrap();
        assert_eq!(
            full + 1,
            ATTACK_SAMPLES as usize,
            "fully open at sample {full}"
        );
        assert!(g[..full].windows(2).all(|w| w[1] > w[0]));
    }

    #[test]
    fn hysteresis_and_hold_and_release_timing() {
        let mut e = Expander::new();
        e.update(0.9);
        let _ = gains(&mut e, BLOCK_10MS);
        assert!(e.speech());
        // Between the thresholds: state kept (still speech, hold re-armed).
        e.update((VAD_OPEN_PROBABILITY + VAD_CLOSE_PROBABILITY) / 2.0);
        assert!(e.speech());
        assert_eq!(e.hold_left(), HOLD_SAMPLES);
        // Below the close threshold: hold runs, then release.
        e.update(VAD_CLOSE_PROBABILITY - 0.01);
        assert!(!e.speech());
        let total = (HOLD_SAMPLES + RELEASE_SAMPLES) as usize + 4 * BLOCK_10MS;
        let mut g = Vec::new();
        while g.len() < total {
            e.update(0.0);
            g.extend(gains(&mut e, BLOCK_10MS));
        }
        let hold = HOLD_SAMPLES as usize;
        assert!(g[..hold].iter().all(|v| *v == 1.0), "hold");
        assert!(g[hold] < 1.0, "release starts right after the hold");
        let at_floor = g.iter().position(|v| *v == EXPANDER_FLOOR_GAIN).unwrap();
        let release = at_floor - hold;
        assert!(
            release.abs_diff(RELEASE_SAMPLES as usize) <= 2,
            "release took {release} samples"
        );
        // Re-opening from between-the-thresholds is not possible (needs OPEN).
        e.update(VAD_OPEN_PROBABILITY - 0.01);
        assert!(!e.speech());
        assert_eq!(
            gains(&mut e, BLOCK_10MS)[BLOCK_10MS - 1],
            EXPANDER_FLOOR_GAIN
        );
    }

    /// Click-free: for any probability sequence the per-sample gain change is bounded by the
    /// attack step (rising) or by the release slope (falling) and the gain stays in
    /// [floor, 1].
    #[test]
    fn expander_ramps_are_click_free() {
        let mut e = Expander::new();
        let step = (1.0 - EXPANDER_FLOOR_GAIN) / ATTACK_SAMPLES as f32;
        let fall = 1.0 - EXPANDER_FLOOR_GAIN.powf(1.0 / RELEASE_SAMPLES as f32);
        let mut seed = 0x1234_5678_u32;
        let mut prev = e.gain();
        for _ in 0..3_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let p = (seed >> 8) as f32 / (1u32 << 24) as f32;
            e.update(p);
            for g in gains(&mut e, BLOCK_10MS) {
                assert!((EXPANDER_FLOOR_GAIN..=1.0).contains(&g), "{g}");
                assert!(g - prev <= step + 1e-6, "rise {}", g - prev);
                assert!(prev - g <= prev * fall + 1e-6, "fall {}", prev - g);
                prev = g;
            }
        }
        assert!(step < 0.01);
    }

    #[test]
    fn non_finite_probability_fails_open_and_reset_closes() {
        let mut e = Expander::new();
        e.update(f32::NAN);
        assert!(e.speech());
        let _ = gains(&mut e, BLOCK_10MS);
        assert_eq!(e.gain(), 1.0);
        e.reset();
        assert_eq!(e.gain(), EXPANDER_FLOOR_GAIN);
        assert!(!e.speech());
        assert_eq!(e.hold_left(), 0);
    }

    #[test]
    fn strong_rejects_wrong_block_size() {
        let mut s = StrongNs::new();
        let x = [0.0f32; 100];
        let mut y = [0.0f32; 100];
        assert!(!s.process(&x, &mut y));
        assert_eq!(s.name(), "sonora-strong");
        assert_eq!(s.latency_samples(), SONORA_NS_LATENCY);
    }
}
