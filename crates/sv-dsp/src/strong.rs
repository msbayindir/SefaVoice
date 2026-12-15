//! `Güçlü` (strong, classical) noise suppression engine. Owner: T008 (B1a; ADR-005
//! appendix D).
//!
//! ## What it is
//! ```text
//!            ┌── sonora NS (VeryHigh, ≈21 dB, 334 samples) ── +480-sample delay line ──┐
//! input ─────┤                                                                          ├─ × gain ─→ output
//!            ├─ HPF ─→ ×32768 ─→ RNN VAD (WebRTC AGC2) ─→ hysteresis/hold ──────────┐ │
//!            └─ HPF ─→ onset detector (2.5 ms level, sustain check) ─→ provisional ──┴─┘
//! ```
//! - sonora NS at `VeryHigh` removes stationary noise (fan, hiss) more strongly than
//!   `Hafif` (`Moderate`, ≈12 dB).
//! - A **downward expander** driven by the WebRTC RNN voice activity detector lowers the
//!   NS output to [`EXPANDER_FLOOR_DB`] when nobody is talking. This is what removes
//!   keyboard/mouse clicks **between words** (a stationary-noise suppressor lets them
//!   through: their energy is far above the noise estimate).
//! - **Look-ahead (T008-B1 fix round 1, variant G):** the VAD and the onset detector look
//!   at the NS *input* of the current block; the gain is applied to the NS *output* delayed
//!   by a further [`StrongParams::SHIPPED`]`.extra_delay` = 480 samples, i.e. to audio
//!   334 + 480 = 814 samples (≈ 17 ms) "in the past". A level rise that is sustained for
//!   10 ms (4 × 2.5 ms sub-blocks, [`Provisional::sustain`]) opens the gate fully before the
//!   VAD has recognised the word; the VAD then confirms within 50 ms (hold) or the gate
//!   falls back with the normal release. A click (two decaying transients) fails the 10 ms
//!   sustain check and stays at the floor. Declared latency = [`STRONG_NS_LATENCY`] =
//!   814 samples: **480 samples (10 ms) more than `Hafif`/`Kapalı`**. The price was accepted
//!   by the chief architect (natural sound ranks above latency; `Güçlü` is opt-in).
//!   Without the extra delay (variant A, [`StrongParams::MERGED`], the engine as first
//!   merged) word starts in the second half of a 10 ms block lost up to 24 dB over their
//!   first 5–10 ms (HIGH-1); every zero-latency remedy measured traded click removal for
//!   onset loss (`dsp_eval --strong-only`).
//!
//! ## What it does NOT do (honest limits; measured numbers in `tests/strong.rs`)
//! - Clicks **during** speech (and in the hold/release tail after it) pass like in `Hafif`:
//!   the gate is open there by design.
//! - **Word starts:** kept on synthetic vowels at any block offset, fricative and plosive
//!   starts (`word_starts_at_any_block_offset`). A start whose level rises slower than
//!   12 dB above the noise floor within one 2.5 ms sub-block, or does not stay up for 10 ms,
//!   still waits for the VAD and can lose its first milliseconds. Real speech: NOT measured.
//! - **A click that rings longer than ≈10 ms** passes the sustain check like a consonant
//!   and opens the gate for up to 50 ms. Real keyboards/mice: NOT measured (T008-GC).
//! - **Switching `Hafif`/`Kapalı` ↔ `Güçlü` during a call** crossfades two paths whose
//!   delays differ by 480 samples: during the 960-sample fade a comb filter (measured dip
//!   median ≈ 1 dB, worst ≈ 3.5 dB) and 10 ms of audio repeated or skipped. A one-off
//!   artefact of a user action, accepted; no time alignment.
//! - **Loud steady noise can latch the VAD open (fail-open, accepted):** on 40 s of
//!   synthetic noise alone (`dsp_eval --strong-only`, seed 7) the gate was above its floor in
//!   100 % of the blocks for pink −35 dBFS (from 2 s on), 10.4 % for pink −40, 3.1 % for
//!   white −45, 0 % for pink −50; on another 12 s pink −35 signal it never opened
//!   (`strong_does_not_pump_in_steady_noise`), so it depends on the noise and its length.
//!   While latched the engine behaves like NS `VeryHigh` alone (no click removal, no
//!   silence). A shorter VAD reset period does not clearly help: 10 s → pink −35 65 %,
//!   white −45 25.7 %; 1.5 s → 29.5 % / 29.9 % (more openings in white noise, i.e. pumping
//!   risk), so [`VAD_RESET_PERIOD_MS`] stays 60 s.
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

use crate::chain::{BlockProcessor, DelayLine, flush_denormals};
use crate::sonora_stage::{SONORA_NS_LATENCY, SonoraHpf, SonoraNs, SonoraNsLevel};

/// Declared latency of the shipped strong engine (48 kHz samples): the sonora NS latency
/// plus the look-ahead delay line ([`StrongParams::SHIPPED`]`.extra_delay`) = 814. The
/// expander adds none. Test: `strong_latency_is_sonora_ns_plus_lookahead`.
pub const STRONG_NS_LATENCY: u32 = SONORA_NS_LATENCY + StrongParams::SHIPPED.extra_delay;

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

/// Internal tuning of the strong engine (T008-B1 fix round 1). **Not user-visible**: the
/// product always builds [`StrongParams::SHIPPED`]; the other values exist so the remedies for
/// clipped word onsets can be measured side by side (`dsp_eval`, `tests/strong.rs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrongParams {
    /// Gate floor (dB, < 0): gain while nobody is talking.
    pub floor_db: f32,
    /// Energy-assisted provisional opening (variant C); `None` = VAD only.
    pub provisional: Option<Provisional>,
    /// Extra delay (samples, ≤ [`MAX_EXTRA_DELAY`]) of the strong engine's **audio** only
    /// (variant D): the gate decision is unchanged, so the gate is open that much earlier
    /// relative to the audio. Adds the same amount to the declared latency.
    pub extra_delay: u32,
}

/// Provisional opening on a fast level rise (variant C): when the VAD-path level jumps
/// [`Provisional::rise_db`] above the tracked noise floor, the gate goes to
/// [`Provisional::gain_db`] at once; the VAD then has [`Provisional::confirm_ms`] to report
/// speech (full opening + hold) before the gate falls back with the normal release.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Provisional {
    /// Provisional gain (dB, between the floor and 0).
    pub gain_db: f32,
    /// How long the provisional opening waits for VAD confirmation (ms).
    pub confirm_ms: u32,
    /// Level rise above the tracked noise floor that triggers it (dB).
    pub rise_db: f32,
    /// Sustain check (2.5 ms sub-blocks; 0 = none): the rise only counts if the level stays
    /// above the trigger threshold and within [`SUSTAIN_DROP_DB`] of its peak for this many
    /// further sub-blocks. Clamped to [`max_sustain`] so the verdict still arrives before
    /// the onset reaches the output (2 without extra delay). Measured: 2 sub-blocks (5 ms)
    /// do **not** separate an 8 ms two-transient click from a consonant (the release
    /// transient looks like a sustained sound); longer checks need extra delay.
    pub sustain: u32,
}

/// Largest [`Provisional::sustain`] that still decides before the onset reaches the output:
/// without extra delay an onset in the last sub-block of a block is judged in the next
/// block, whose output reaches it 214 samples in, so 2 sub-blocks keep the 96-sample attack
/// ahead of it; every 120 samples of extra delay allow one more sub-block.
pub const fn max_sustain(extra_delay: u32) -> u32 {
    2 + extra_delay / ONSET_SUBBLOCK as u32
}

/// Sustain check: allowed level drop from the peak since the onset (dB).
pub const SUSTAIN_DROP_DB: f32 = 10.0;

/// Largest [`StrongParams::extra_delay`] (two blocks).
pub const MAX_EXTRA_DELAY: u32 = 960;

impl StrongParams {
    /// The engine as first merged (`fbf994e`): floor −24 dB, VAD only, no extra delay.
    pub const MERGED: Self = Self {
        floor_db: -24.0,
        provisional: None,
        extra_delay: 0,
    };

    /// What the product builds ([`StrongNs::new`]): [`Self::LOOKAHEAD_480`] (variant G,
    /// decision of the chief architect after fix round 1). The extra delay is pinned at
    /// compile time in `chain.rs`, because the mode switch and the declared per-mode latency
    /// depend on it.
    pub const SHIPPED: Self = Self::LOOKAHEAD_480;

    /// Variant G of fix round 1: the strong path's audio is delayed by 480 more samples
    /// (10 ms) and a sustain-checked provisional opening to full gain (4 sub-blocks = 10 ms
    /// of sustained level rise, ≥ 12 dB above the tracked noise floor) opens the gate before
    /// the VAD has recognised the word; the VAD has 50 ms to confirm. Measured on synthetic
    /// signals: word starts (vowels at any block offset, fricative, plosive) ≈0 dB median
    /// loss, clicks in pauses still ≈25 dB below `Hafif` (`dsp_eval --strong-only`). The
    /// zero-latency alternative ([`Self::MERGED`], "A") loses up to 24 dB of word starts.
    pub const LOOKAHEAD_480: Self = Self {
        floor_db: -24.0,
        provisional: Some(Provisional {
            gain_db: 0.0,
            confirm_ms: 50,
            rise_db: 12.0,
            sustain: 4,
        }),
        extra_delay: 480,
    };
}

/// Detects a fast level rise on the VAD path (variant C). Energy of every 2.5 ms sub-block
/// against a minimum-tracking noise floor (falls at once, rises at
/// [`ONSET_FLOOR_RISE_DB_PER_S`]); reports an onset on the sub-block where the level first
/// crosses `floor + rise` (edge, so a sustained sound does not keep re-triggering).
/// Allocation-free; state is three numbers.
#[derive(Debug, Clone)]
pub struct OnsetDetector {
    noise: f32,
    above: bool,
    rise: f32,
    up_mul: f32,
    sustain: u32,
    drop: f32,
    /// Pending candidate: (peak energy, sub-blocks still to check); 0 = none.
    cand_peak: f32,
    cand_left: u32,
}

/// Sub-block for the onset detector (2.5 ms).
pub const ONSET_SUBBLOCK: usize = 120;
/// How fast the tracked noise floor may rise (dB/s) while the level is above it.
pub const ONSET_FLOOR_RISE_DB_PER_S: f32 = 3.0;
/// Absolute level (mean square, ±1.0 scale) below which nothing counts as an onset
/// (−70 dBFS): keeps near-digital-silence fluctuations from triggering.
pub const ONSET_ABS_MIN: f32 = 1.0e-7;

impl OnsetDetector {
    /// `rise_db`: trigger threshold above the noise floor; `sustain`: sub-blocks of
    /// sustain check (callers clamp it with [`max_sustain`]).
    pub fn new(rise_db: f32, sustain: u32) -> Self {
        let per_sub = ONSET_SUBBLOCK as f32 / SAMPLE_RATE_HZ as f32;
        Self {
            // Starts high so the first sub-blocks pull it down instead of triggering.
            noise: 1.0,
            above: true,
            rise: 10f32.powf(rise_db / 10.0),
            up_mul: 10f32.powf(ONSET_FLOOR_RISE_DB_PER_S * per_sub / 10.0),
            sustain,
            drop: 10f32.powf(-SUSTAIN_DROP_DB / 10.0),
            cand_peak: 0.0,
            cand_left: 0,
        }
    }

    /// Feeds one block (finite, ±1.0 scale); `true` if an onset (that passed the sustain
    /// check, if any) was confirmed in it.
    #[inline]
    pub fn feed(&mut self, x: &[f32]) -> bool {
        let mut onset = false;
        for sb in x.chunks(ONSET_SUBBLOCK) {
            let e = sb.iter().map(|v| v * v).sum::<f32>() / sb.len().max(1) as f32;
            let now = e > self.noise * self.rise && e > ONSET_ABS_MIN;
            if self.cand_left > 0 {
                if now && e >= self.cand_peak * self.drop {
                    self.cand_peak = self.cand_peak.max(e);
                    self.cand_left -= 1;
                    onset |= self.cand_left == 0;
                } else if now {
                    // Fell more than the allowed drop but still above the trigger: start
                    // over from here (a vowel's level swings within a pitch period; a
                    // click's tail keeps falling and fails again).
                    self.cand_peak = e;
                    self.cand_left = self.sustain;
                } else {
                    self.cand_left = 0;
                }
            } else if now && !self.above {
                if self.sustain == 0 {
                    onset = true;
                } else {
                    self.cand_peak = e;
                    self.cand_left = self.sustain;
                }
            }
            self.above = now;
            self.noise = if e < self.noise {
                e
            } else {
                (self.noise * self.up_mul).min(e)
            };
        }
        onset
    }

    /// Tracked noise floor (mean square).
    pub fn noise_floor(&self) -> f32 {
        self.noise
    }
}

/// The gate: hysteresis on the VAD probability, hold, optional provisional opening, and a
/// per-sample gain ramp. Pure logic (no audio state), kept separate so it can be tested with
/// scripted probabilities.
#[derive(Debug, Clone)]
pub struct Expander {
    gain: f32,
    speech: bool,
    hold_left: u32,
    attack_step: f32,
    release_mul: f32,
    floor: f32,
    prov_gain: f32,
    prov_confirm: u32,
    prov_left: u32,
}

impl Default for Expander {
    fn default() -> Self {
        Self::new()
    }
}

fn db_to_gain(db: f32) -> f32 {
    // The shipped floor maps to the exact published constant (no platform `powf` rounding
    // difference between the constant and the running gate).
    if db == EXPANDER_FLOOR_DB {
        EXPANDER_FLOOR_GAIN
    } else {
        10f32.powf(db / 20.0)
    }
}

impl Expander {
    /// Closed gate at the shipped floor (a call starts with silence; the first word
    /// re-opens it).
    pub fn new() -> Self {
        Self::with_params(&StrongParams::SHIPPED)
    }

    /// Gate for the given tuning (floor clamped to −60…−1 dB, provisional gain to
    /// floor…0 dB).
    pub fn with_params(p: &StrongParams) -> Self {
        let floor = db_to_gain(p.floor_db.clamp(-60.0, -1.0));
        let (prov_gain, prov_confirm) = match p.provisional {
            Some(v) => (
                db_to_gain(v.gain_db.min(0.0)).max(floor),
                v.confirm_ms.min(1_000) * (SAMPLE_RATE_HZ / 1_000),
            ),
            None => (floor, 0),
        };
        Self {
            gain: floor,
            speech: false,
            hold_left: 0,
            attack_step: (1.0 - floor) / ATTACK_SAMPLES as f32,
            // Constant dB slope: floor = 1 × mul^RELEASE_SAMPLES.
            release_mul: floor.powf(1.0 / RELEASE_SAMPLES as f32),
            floor,
            prov_gain,
            prov_confirm,
            prov_left: 0,
        }
    }

    /// Feeds the VAD probability of the current block (once per block, before
    /// [`Self::apply`]). A non-finite probability counts as speech (fail-open).
    #[inline]
    pub fn update(&mut self, probability: f32) {
        self.update_with_onset(probability, false);
    }

    /// [`Self::update`] plus the onset detector's verdict for the same block (variant C;
    /// ignored without a provisional opening).
    #[inline]
    pub fn update_with_onset(&mut self, probability: f32, onset: bool) {
        if !probability.is_finite() || probability >= VAD_OPEN_PROBABILITY {
            self.speech = true;
        } else if probability < VAD_CLOSE_PROBABILITY {
            self.speech = false;
        }
        if self.speech {
            self.hold_left = HOLD_SAMPLES;
            self.prov_left = 0;
        } else if onset {
            self.prov_left = self.prov_confirm;
        }
    }

    /// Applies the gain sample by sample (in place).
    #[inline]
    pub fn apply(&mut self, block: &mut [f32]) {
        let mut gain = self.gain;
        let mut hold = self.hold_left;
        let mut prov = self.prov_left;
        for s in block.iter_mut() {
            let target = if self.speech || hold > 0 {
                1.0
            } else if prov > 0 {
                self.prov_gain
            } else {
                self.floor
            };
            if !self.speech {
                hold = hold.saturating_sub(1);
                prov = prov.saturating_sub(1);
            }
            gain = if gain < target {
                (gain + self.attack_step).min(target)
            } else if gain > target {
                (gain * self.release_mul).max(target)
            } else {
                gain
            };
            *s *= gain;
        }
        self.gain = gain;
        self.hold_left = hold;
        self.prov_left = prov;
    }

    /// Current gain (linear).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Floor gain (linear).
    pub fn floor(&self) -> f32 {
        self.floor
    }

    /// Whether the VAD state (with hysteresis) is "speech".
    pub fn speech(&self) -> bool {
        self.speech
    }

    /// Remaining hold (samples).
    pub fn hold_left(&self) -> u32 {
        self.hold_left
    }

    /// Remaining provisional opening (samples).
    pub fn provisional_left(&self) -> u32 {
        self.prov_left
    }

    /// Back to the initial (closed) state. Allocation-free.
    pub fn reset(&mut self) {
        self.gain = self.floor;
        self.speech = false;
        self.hold_left = 0;
        self.prov_left = 0;
    }
}

/// The strong engine: sonora NS `VeryHigh` + RNN-VAD driven downward expander
/// (module docs). A [`BlockProcessor`]; the product uses it inside
/// [`crate::chain::SonoraSwitch`], evaluation through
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
    /// Sanitised input for the NS (finite, ±[`crate::chain::INPUT_CLAMP`]; fix round 1,
    /// LOW-2): the product chain's input guard already does this, but a bare engine fed
    /// NaN/±inf would otherwise poison the NS state for good (and trip a debug assertion in
    /// sonora's `fast_log2f`).
    ns_in: Box<[f32; BLOCK_10MS]>,
    /// HPF'd, FloatS16-scaled VAD input.
    vad_in: Box<[f32; BLOCK_10MS]>,
    expander: Expander,
    onset: Option<OnsetDetector>,
    /// Variant D: extra delay of the audio (empty = none).
    delay: Option<DelayLine>,
    extra_delay: u32,
    last_probability: f32,
}

impl core::fmt::Debug for StrongNs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StrongNs")
            .field("expander", &self.expander)
            .field("last_probability", &self.last_probability)
            .field("extra_delay", &self.extra_delay)
            .finish_non_exhaustive()
    }
}

impl Default for StrongNs {
    fn default() -> Self {
        Self::new()
    }
}

impl StrongNs {
    /// Builds the shipped engine (allocates; call off the audio thread). 48 kHz mono,
    /// 10 ms blocks.
    pub fn new() -> Self {
        Self::with_params(StrongParams::SHIPPED)
    }

    /// Builds the engine with an internal tuning (evaluation/tests; module docs of
    /// [`StrongParams`]).
    pub fn with_params(p: StrongParams) -> Self {
        Self::build(p, VAD_RESET_PERIOD_MS)
    }

    /// Like [`Self::new`] with a custom VAD reset period (ms, ≥ 20). Tests and evaluation
    /// only (e.g. to show what the 1500 ms WebRTC default would do).
    pub fn with_vad_reset_period(vad_reset_period_ms: i32) -> Self {
        Self::build(StrongParams::SHIPPED, vad_reset_period_ms)
    }

    fn build(p: StrongParams, vad_reset_period_ms: i32) -> Self {
        let backend = sonora_simd::detect_backend();
        // `SAMPLE_RATE_HZ` is 48 000 (fits in i32).
        let rate = i32::try_from(SAMPLE_RATE_HZ).unwrap_or(48_000);
        let extra_delay = p.extra_delay.min(MAX_EXTRA_DELAY);
        Self {
            ns: SonoraNs::new(STRONG_NS_LEVEL),
            vad: VoiceActivityDetectorWrapper::with_reset_period(
                vad_reset_period_ms.max(20),
                backend,
                rate,
            ),
            vad_hpf: SonoraHpf::new(),
            vad_raw: Box::new([0.0; BLOCK_10MS]),
            ns_in: Box::new([0.0; BLOCK_10MS]),
            vad_in: Box::new([0.0; BLOCK_10MS]),
            expander: Expander::with_params(&p),
            onset: p
                .provisional
                .map(|v| OnsetDetector::new(v.rise_db, v.sustain.min(max_sustain(extra_delay)))),
            delay: (extra_delay > 0).then(|| DelayLine::new(extra_delay as usize)),
            extra_delay,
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
        SONORA_NS_LATENCY + self.extra_delay
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        if input.len() != BLOCK_10MS || output.len() != BLOCK_10MS {
            return false;
        }
        // VAD path on the NS *input* (look-ahead). Sanitise first: a NaN would poison the HPF
        // and RNN states for good (neither can be reset without allocation).
        for ((d, n), s) in self
            .vad_raw
            .iter_mut()
            .zip(self.ns_in.iter_mut())
            .zip(input)
        {
            let (v, c) = if s.is_finite() {
                (
                    s.clamp(-1.0, 1.0),
                    s.clamp(-crate::chain::INPUT_CLAMP, crate::chain::INPUT_CLAMP),
                )
            } else {
                (0.0, 0.0)
            };
            *d = v;
            *n = c;
        }
        let _ = self
            .vad_hpf
            .process(&self.vad_raw[..], &mut self.vad_in[..]);
        let onset = match self.onset.as_mut() {
            Some(d) => d.feed(&self.vad_in[..]),
            None => false,
        };
        for v in self.vad_in.iter_mut() {
            *v *= VAD_INPUT_SCALE;
        }
        let p = self.vad.analyze(&self.vad_in[..]);
        self.last_probability = p;
        self.expander.update_with_onset(p, onset);

        if !self.ns.process(&self.ns_in[..], output) {
            return false;
        }
        if let Some(d) = self.delay.as_mut() {
            for s in output.iter_mut() {
                *s = d.tick(*s);
            }
        }
        // Gain on the NS *output* (input delayed by SONORA_NS_LATENCY + extra delay).
        self.expander.apply(output);
        let _ = flush_denormals(output);
        true
    }

    fn reset(&mut self) {
        // The NS and the VAD have no allocation-free reset (sonora `initialize` allocates;
        // the VAD wrapper exposes none): they keep adapting. Only the gate is closed (and
        // the extra delay line, if any, emptied).
        self.expander.reset();
        if let Some(d) = self.delay.as_mut() {
            d.clear();
        }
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
        assert_eq!(STRONG_NS_LATENCY, SONORA_NS_LATENCY + 480);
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

    /// Fix round 1 (shipped G): a provisional opening goes to full gain at once, lasts
    /// `confirm_ms` (50 ms) without VAD confirmation and then falls back to the floor with the
    /// normal release; a VAD confirmation inside the window hands over to speech + hold.
    #[test]
    fn provisional_opening_expires_without_vad_and_hands_over_with_it() {
        let p = StrongParams::SHIPPED;
        let confirm = 50 * 48;
        let mut e = Expander::with_params(&p);
        e.update_with_onset(0.0, true);
        assert_eq!(e.provisional_left(), confirm);
        let g = gains(&mut e, BLOCK_10MS);
        assert_eq!(*g.last().unwrap(), 1.0, "provisional gain is full (0 dB)");
        assert!(!e.speech());
        let mut n = BLOCK_10MS;
        while n < confirm as usize {
            e.update_with_onset(0.0, false);
            let _ = gains(&mut e, BLOCK_10MS);
            n += BLOCK_10MS;
        }
        assert_eq!(e.provisional_left(), 0, "expired after {n} samples");
        // Then the normal release to the floor (≤ RELEASE_SAMPLES + one block).
        e.update_with_onset(0.0, false);
        let g = gains(&mut e, RELEASE_SAMPLES as usize + BLOCK_10MS);
        assert!(g[0] < 1.0, "release starts right after the window");
        assert_eq!(*g.last().unwrap(), EXPANDER_FLOOR_GAIN);
        // With VAD confirmation the gate stays open (speech, hold), provisional cleared.
        let mut e = Expander::with_params(&p);
        e.update_with_onset(0.0, true);
        let _ = gains(&mut e, BLOCK_10MS);
        e.update_with_onset(0.9, false);
        assert!(e.speech());
        assert_eq!(e.provisional_left(), 0);
        assert_eq!(e.hold_left(), HOLD_SAMPLES);
        // Without a provisional setting an onset does nothing.
        let mut e = Expander::with_params(&StrongParams::MERGED);
        e.update_with_onset(0.0, true);
        assert_eq!(e.provisional_left(), 0);
        assert_eq!(
            *gains(&mut e, BLOCK_10MS).last().unwrap(),
            EXPANDER_FLOOR_GAIN
        );
    }

    /// Sustain check of the onset detector (shipped: 4 sub-blocks): a level rise that stays
    /// up confirms an onset; a transient whose level stays above the trigger but falls more
    /// than [`SUSTAIN_DROP_DB`] below its peak (a click's decaying tail) does not; a rise that
    /// falls back under the trigger does not either.
    #[test]
    fn onset_sustain_check_rejects_decaying_transients() {
        let sub = |amp: f32| -> [f32; ONSET_SUBBLOCK] {
            core::array::from_fn(|i| if i % 2 == 0 { amp } else { -amp })
        };
        let block = |amps: [f32; 4]| -> Vec<f32> { amps.iter().flat_map(|a| sub(*a)).collect() };
        let warm = |d: &mut OnsetDetector| {
            for _ in 0..20 {
                assert!(!d.feed(&block([1e-3; 4])));
            }
        };
        // Sustained: peak, then −6 dB for four sub-blocks → onset in the second block.
        let mut d = OnsetDetector::new(12.0, 4);
        warm(&mut d);
        assert!(!d.feed(&block([1.0, 0.5, 0.5, 0.5])));
        assert!(d.feed(&block([0.5, 0.0, 0.0, 0.0])));
        // Decaying: peak, then −26 dB (still far above the trigger) for four sub-blocks,
        // then silence → no onset.
        let mut d = OnsetDetector::new(12.0, 4);
        warm(&mut d);
        assert!(!d.feed(&block([1.0, 0.05, 0.05, 0.05])));
        assert!(!d.feed(&block([0.05, 0.0, 0.0, 0.0])));
        // Falls under the trigger before the check ends → no onset.
        let mut d = OnsetDetector::new(12.0, 4);
        warm(&mut d);
        assert!(!d.feed(&block([1.0, 1.0, 1e-3, 1e-3])));
        assert!(!d.feed(&block([1e-3; 4])));
        // Sustain 0: the edge itself is the onset.
        let mut d = OnsetDetector::new(12.0, 0);
        warm(&mut d);
        assert!(d.feed(&block([1.0, 1e-3, 1e-3, 1e-3])));
    }

    #[test]
    fn strong_rejects_wrong_block_size() {
        let mut s = StrongNs::new();
        let x = [0.0f32; 100];
        let mut y = [0.0f32; 100];
        assert!(!s.process(&x, &mut y));
        assert_eq!(s.name(), "sonora-strong");
        assert_eq!(s.latency_samples(), STRONG_NS_LATENCY);
        assert_eq!(
            StrongNs::with_params(StrongParams::MERGED).latency_samples(),
            SONORA_NS_LATENCY
        );
    }
}
