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
//! - **Look-ahead and provisional opening (T008-B1 fix round 2):** the VAD and the onset
//!   detector look at the NS *input* of the current block; the gain is applied to the NS
//!   *output* delayed by a further [`StrongParams::SHIPPED`]`.extra_delay` = 480 samples, i.e.
//!   to audio 334 + 480 = 814 samples (≈ 17 ms) "in the past". An onset (a 2.5 ms sub-block
//!   12 dB above the tracked noise floor) that stays within 10 dB of its running peak for
//!   10 ms (4 sub-blocks) opens the gate **provisionally to −6 dB only**
//!   ([`Provisional::gain_db`]); the gate goes to unity only when the RNN VAD confirms speech
//!   (within [`Provisional::confirm_ms`] = 50 ms, else it falls back with the normal release).
//!   The sustain check ([`SustainRule::Anchored`]) is relative to the onset itself, not to
//!   the absolute noise floor: a sub-block more than 25 dB below the recent (decaying) peak
//!   can neither start nor continue a check (masking: a click's tail), a failed check may
//!   restart **once**, and a restarted check must be steady
//!   (each sub-block within [`RESTART_STEP_DB`] of the previous); only a rising edge starts a
//!   check, so a steady noise step triggers at most once. Declared latency =
//!   [`STRONG_NS_LATENCY`] = 814 samples: **480 samples (10 ms) more than `Hafif`/`Kapalı`**
//!   (accepted by the chief architect; `Güçlü` is opt-in).
//! - **Why this variant (selection rule of fix round 2, `dsp_eval --strong-only`):** among
//!   candidates whose single and double clicks (15/30/60 ms apart) in pauses are, at noise
//!   floors −50/−60/−70 dBFS, ≥ 12 dB quieter than `Hafif` in ≥ 95 % of events and never
//!   less than 8 dB, the one with the smallest loss on unvoiced (fricative/plosive) word
//!   starts at −20 dBFS wins. Round 1 (full provisional opening, unlimited restarts) failed
//!   it at −70 dBFS (≈ 9 % of clicks leaked at 0 dB); a −12 dB provisional gain passes but
//!   loses ≈ 11 dB on unvoiced starts; no provisional opening (variant D) loses ≈ 17 dB.
//!
//! ## What it does NOT do (honest limits; synthetic signals, 64 events per kind at random
//! block offsets, seeds 7/11/13/17, numbers are attenuation vs `Hafif` unless noted; tests in
//! `tests/strong.rs`, tables in `dsp_eval --strong-only`)
//! - Clicks **during** speech (and in the hold/release tail after it) pass like in `Hafif`:
//!   the gate is open there by design.
//! - **Clicks in pauses** (single; double 15/30/60 ms apart; ringing τ 3/5 ms): ≥ 24.0 dB in
//!   every measured event at −50/−60/−70 dBFS, with one exception: on seed 17 the RNN VAD
//!   itself took one double click at −70 dBFS for speech (2.3 dB). The no-look-ahead (A,
//!   3.3 dB) and no-provisional (D, 2.3 dB) variants leak the same event; the selection
//!   rule is therefore applied with VAD-caused events excluded (they are reported apart).
//! - **Typing bursts** (5 clicks): median ≥ 24.7 dB, but at −70 dBFS the tail is the
//!   provisional opening (A/D keep ≥ 24 dB there): worst seen 11.9 dB (seed 7) / 13.9 dB
//!   (seed 17) in `dsp_eval`, 11.2 dB in review 3.
//! - **Sustained non-speech sounds pass the sustain check like a consonant** and are only
//!   reduced to the provisional −6 dB: 20/50 ms noise bursts and 30 ms rings median
//!   6.1–7.2 dB, 100 ms bursts median 8.0–8.6 dB. A 50/100 ms burst can also make the VAD
//!   fire and open the gate fully (worst 0.6 dB; A and D show the same VAD openings).
//!   Real keyboards/mice: NOT measured (T008-GC).
//! - **Word starts** (gate-only loss over the first 10 ms unless noted; median plus tail,
//!   noise floor named). Numbers marked R3 are review 3's (its own generators, 7 seeds,
//!   240–320 events per condition), not re-measured by the implementer; the `dsp_eval` /
//!   `tests/strong.rs` medians (seeds 7/11/13/17, 48 starts per case) agree where both exist.
//!   - Voiced (vowel, 1/5/20 ms attack, −20/−35/−45 dBFS): median ≈ 0 dB. Tail (R3): a
//!     20 ms attack at low SNR (−35/−45 dBFS over a −50 dBFS floor) loses more in some
//!     starts, also without the provisional opening, i.e. inherent to the VAD (review 3's
//!     figures for this tail are not recorded elsewhere in the repository; not repeated here).
//!   - Unvoiced at −20 dBFS: fricatives median 6.0 / max 6.0 dB (the provisional −6 dB until
//!     the VAD confirms). Plosives median ≈ 6 dB, but > 12 dB (up to 24 dB) in 22–23 % of
//!     starts over −60/−70 dBFS floors (R3, REVIEW.md T008B-O4); review 3's share over a
//!     −50 dBFS floor is not recorded elsewhere in the repository.
//!   - Unvoiced at −35 dBFS over a −50 dBFS floor: ≈ 24 dB over the first 10 ms (fully
//!     gated until the VAD confirms); ≈ 15–18 dB over the 60/28 ms windows. Over −60/−70
//!     dBFS floors ≈ 6 dB, but plosives have a tail: worst 12.7 / 24 dB (R3, REVIEW.md
//!     T008B-O6).
//!   - A breathy "h" ≈ 12 dB over 80 ms. A slow (50 ms) attack at −35/−45 dBFS loses ≈ 24 dB
//!     over its first 10 ms (≈ 0–2 dB over 30 ms).
//!   - **A click shortly before a word:** a click 3–100 ms before a **voiced** start costs it
//!     nothing. An **unvoiced** start within ≈ 10 ms after a click loses > 12 dB in 23–58 %
//!     of cases (R3, REVIEW.md T008B-O4); review 3 saw later starts affected less often, but
//!     its figures for 15/20 ms are not recorded elsewhere in the repository. Cause not
//!     analysed.
//!   - **The −6 → 0 dB step on VAD confirmation** is a ≈ 1 ms ramp (the attack slope of
//!     [`ATTACK_SAMPLES`], from −6 dB to unity ≈ 51 samples); on ≈ 28 % of 50 ms-attack
//!     starts it lands inside the vowel (R3). Audibility NOT measured.
//!
//!   Real speech: NOT measured.
//! - **Fluctuating noise repeatedly opens the provisional gate ("noise breathing", R3):** a
//!   noise floor that swings is taken for onsets: ±6…±15 dB swings open it 27–232 times per
//!   minute, ±3 dB swings not at all (REVIEW.md T008B-O5; the per-swing figures are not
//!   recorded there). The residual in pauses then rises to about −58 dBFS where the variant
//!   without a provisional opening stays about −75 dBFS. Steady noise does not do this
//!   (`noise_step_opens_the_gate_at_most_once`).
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
    // Fix round 2, integrator decision (b): the provisional opening of the shipped engine
    // goes only to an intermediate gain (strictly between the floor and 0 dB); only the VAD
    // opens the gate fully.
    if let Some(p) = StrongParams::SHIPPED.provisional {
        assert!(p.gain_db < 0.0 && p.gain_db > EXPANDER_FLOOR_DB);
    }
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
/// [`Provisional::rise_db`] above the tracked noise floor (and passes the sustain check), the
/// gate goes to [`Provisional::gain_db`] at once; the VAD then has [`Provisional::confirm_ms`]
/// to report speech (full opening + hold) before the gate falls back with the normal release.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Provisional {
    /// Provisional gain (dB, between the floor and 0). Only a VAD confirmation opens the
    /// gate further (to 0 dB).
    pub gain_db: f32,
    /// How long the provisional opening waits for VAD confirmation (ms).
    pub confirm_ms: u32,
    /// Level rise above the tracked noise floor that triggers it (dB).
    pub rise_db: f32,
    /// Sustain check (2.5 ms sub-blocks; 0 = none): the rise only counts if the level stays
    /// up for this many further sub-blocks ([`Provisional::rule`]). Clamped to
    /// [`max_sustain`] so the verdict still arrives before the onset reaches the output (2
    /// without extra delay). Measured: 2 sub-blocks (5 ms) do **not** separate an 8 ms
    /// two-transient click from a consonant; longer checks need extra delay.
    pub sustain: u32,
    /// How the sustain check judges the sub-blocks after the trigger.
    pub rule: SustainRule,
}

/// Sustain-check rule of the onset detector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SustainRule {
    /// Fix round 1 (`f3e83b4`): every sub-block must stay above the trigger and within
    /// [`SUSTAIN_DROP_DB`] of the running peak; a larger drop that still stays above the
    /// trigger **restarts** the check from that sub-block. Review 2 (T008B-Y3): the restart
    /// makes the verdict depend on the absolute noise floor — in a quiet room a click's tail
    /// stays above the trigger long enough to restart and pass (measured leaks in
    /// `dsp_eval --strong-only`). Kept for measurement only.
    PeakRestart,
    /// Fix round 2 (shipped): every sub-block of the check must stay above the trigger, be
    /// unmasked (`mask_db`) and stay within `drop_db` of the running peak since the
    /// (re)start. A larger drop may restart the check from the failing sub-block at most
    /// `restarts` times per trigger (a plosive's burst, then its steady aspiration); a
    /// restarted check must also be steady ([`RESTART_STEP_DB`] between consecutive
    /// sub-blocks: a decaying tail or a second click inside it is not a sustained sound). After
    /// that the candidate is dropped, and only a new edge (the level falling under the
    /// trigger and rising again) starts another one; a sustained level never re-triggers.
    /// Every comparison except the trigger itself is relative to the event, so the verdict
    /// no longer depends on how quiet the room is (the round 1 leak needed an unlimited
    /// number of restarts on a tail flattening out just above a very low trigger).
    Anchored {
        /// Allowed drop below the running peak (dB).
        drop_db: f32,
        /// Restarts allowed per trigger. A restarted check that fails is never restarted
        /// again, so with the current rule any value ≥ 1 behaves like 1 (the `dsp_eval`
        /// rows for 1 and 2 restarts are identical); 0 disables restarts.
        restarts: u32,
        /// Masking (dB, 0 = off): a sub-block only counts (for a trigger, a restart or the
        /// check) if it is within this much of the recent peak level, which decays by
        /// [`ONSET_MASK_DECAY_DB`] per sub-block. A click's residual tail (in a quiet room
        /// it hovers just above the trigger for several ms; the VAD-path high-pass filter
        /// rings after a transient) is then ignored; a word start is a rise, not a remnant.
        mask_db: f32,
    },
}

/// How fast the masking level of [`SustainRule::Anchored`] decays (dB per 2.5 ms sub-block).
pub const ONSET_MASK_DECAY_DB: f32 = 1.5;

/// Largest change (dB, either way) between consecutive sub-blocks of a **restarted**
/// [`SustainRule::Anchored`] check: a steady sound after a burst (a plosive's aspiration)
/// passes; a click's decaying tail (≈ 10–22 dB per sub-block) or a second click does not.
pub const RESTART_STEP_DB: f32 = 8.0;

/// Largest [`Provisional::sustain`] that still decides before the onset reaches the output:
/// without extra delay an onset in the last sub-block of a block is judged in the next
/// block, whose output reaches it 214 samples in, so 2 sub-blocks keep the 96-sample attack
/// ahead of it; every 120 samples of extra delay allow one more sub-block.
pub const fn max_sustain(extra_delay: u32) -> u32 {
    2 + extra_delay / ONSET_SUBBLOCK as u32
}

/// Sustain check of [`SustainRule::PeakRestart`]: allowed level drop from the peak since the
/// onset (dB).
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

    /// What the product builds ([`StrongNs::new`]): [`Self::LOOKAHEAD_480_ANCHORED`]
    /// (fix round 2, chosen by the integrator's selection rule in `dsp_eval --strong-only`).
    /// The extra delay is pinned at compile time in `chain.rs`, because the mode switch and
    /// the declared per-mode latency depend on it.
    pub const SHIPPED: Self = Self::LOOKAHEAD_480_ANCHORED;

    /// Fix round 2 (shipped): +480 samples (10 ms) of look-ahead, and a provisional opening
    /// that goes only to **−6 dB** (full opening only when the VAD confirms speech), behind
    /// the floor-independent sustain check [`SustainRule::Anchored`] (10 dB drop, one
    /// bounded restart, 25 dB masking). Selection rule and every measured candidate:
    /// module docs and `dsp_eval --strong-only`.
    pub const LOOKAHEAD_480_ANCHORED: Self = Self {
        floor_db: -24.0,
        provisional: Some(Provisional {
            gain_db: -6.0,
            confirm_ms: 50,
            rise_db: 12.0,
            sustain: 4,
            rule: SustainRule::Anchored {
                drop_db: 10.0,
                restarts: 1,
                mask_db: 25.0,
            },
        }),
        extra_delay: 480,
    };

    /// Variant G of fix round 1 (`f3e83b4`), **measurement only**: +480 samples of
    /// look-ahead and a provisional opening to **full** gain behind the round 1 sustain
    /// check ([`SustainRule::PeakRestart`]). Review 2 (T008B-Y3) measured clicks leaking
    /// through it in quiet rooms (pink −60/−70 dBFS) and every sound sustained ≥ 10 ms
    /// passing at ≈ 0 dB for 50 ms; kept so `dsp_eval` and the tests can show the
    /// difference. The zero-latency engine ([`Self::MERGED`], "A") loses up to 24 dB of
    /// word starts.
    pub const LOOKAHEAD_480: Self = Self {
        floor_db: -24.0,
        provisional: Some(Provisional {
            gain_db: 0.0,
            confirm_ms: 50,
            rise_db: 12.0,
            sustain: 4,
            rule: SustainRule::PeakRestart,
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
    /// `None` = [`SustainRule::PeakRestart`]; `Some(restarts)` = [`SustainRule::Anchored`].
    anchored: Option<u32>,
    /// Anchored: restarts left for the current trigger.
    restarts_left: u32,
    /// Anchored: masking level (decaying recent peak) and its per-sub-block factors.
    mask_level: f32,
    mask_decay: f32,
    mask: f32,
    /// [`RESTART_STEP_DB`] as an energy ratio.
    step: f32,
    /// Anchored: whether the current check was restarted, and the previous sub-block's
    /// energy. A restarted check must be **steady**: every sub-block within
    /// [`RESTART_STEP_DB`] of the one before (an aspiration passes; a decaying tail or a
    /// second click inside it does not).
    restarted: bool,
    prev_e: f32,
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
    /// sustain check (callers clamp it with [`max_sustain`]); `rule`: how they are judged.
    pub fn new(rise_db: f32, sustain: u32, rule: SustainRule) -> Self {
        let per_sub = ONSET_SUBBLOCK as f32 / SAMPLE_RATE_HZ as f32;
        let (drop_db, anchored, mask_db) = match rule {
            SustainRule::PeakRestart => (SUSTAIN_DROP_DB, None, 0.0),
            SustainRule::Anchored {
                drop_db,
                restarts,
                mask_db,
            } => (
                drop_db.clamp(0.0, 60.0),
                Some(restarts),
                mask_db.clamp(0.0, 120.0),
            ),
        };
        Self {
            // Starts high so the first sub-blocks pull it down instead of triggering.
            noise: 1.0,
            above: true,
            rise: 10f32.powf(rise_db / 10.0),
            up_mul: 10f32.powf(ONSET_FLOOR_RISE_DB_PER_S * per_sub / 10.0),
            sustain,
            drop: 10f32.powf(-drop_db / 10.0),
            anchored,
            restarts_left: 0,
            mask_level: 0.0,
            mask_decay: 10f32.powf(-ONSET_MASK_DECAY_DB / 10.0),
            step: 10f32.powf(RESTART_STEP_DB / 10.0),
            // 0 dB = off (every level is within "infinitely many" dB of the peak).
            mask: if mask_db > 0.0 {
                10f32.powf(-mask_db / 10.0)
            } else {
                0.0
            },
            restarted: false,
            prev_e: 0.0,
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
            match self.anchored {
                None => onset |= self.step_peak_restart(e, now),
                Some(restarts) => onset |= self.step_anchored(e, now, restarts),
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

    /// Starts a candidate on sub-block energy `e`; `true` if it is an onset at once
    /// (no sustain check).
    #[inline]
    fn start(&mut self, e: f32) -> bool {
        if self.sustain == 0 {
            true
        } else {
            self.cand_peak = e;
            self.cand_left = self.sustain;
            false
        }
    }

    /// [`SustainRule::PeakRestart`] (fix round 1, measurement only).
    #[inline]
    fn step_peak_restart(&mut self, e: f32, now: bool) -> bool {
        if self.cand_left > 0 {
            if now && e >= self.cand_peak * self.drop {
                self.cand_peak = self.cand_peak.max(e);
                self.cand_left -= 1;
                return self.cand_left == 0;
            } else if now {
                // Fell more than the allowed drop but still above the trigger: start over.
                self.cand_peak = e;
                self.cand_left = self.sustain;
            } else {
                self.cand_left = 0;
            }
            false
        } else if now && !self.above {
            self.start(e)
        } else {
            false
        }
    }

    /// [`SustainRule::Anchored`] (fix round 2).
    #[inline]
    fn step_anchored(&mut self, e: f32, now: bool, restarts: u32) -> bool {
        // Masking: compare with the recent peak *before* this sub-block raises it.
        let counts = now && e >= self.mask_level * self.mask;
        self.mask_level = (self.mask_level * self.mask_decay).max(e);
        let prev = self.prev_e;
        self.prev_e = e;
        if self.cand_left > 0 {
            let steady = !self.restarted || (e <= prev * self.step && e * self.step >= prev);
            if counts && steady && e >= self.cand_peak * self.drop {
                self.cand_peak = self.cand_peak.max(e);
                self.cand_left -= 1;
                return self.cand_left == 0;
            }
            if counts && !self.restarted && self.restarts_left > 0 {
                // Bounded restart from the failing sub-block; from here on it must be steady.
                self.restarts_left -= 1;
                self.restarted = true;
                self.cand_peak = e;
                self.cand_left = self.sustain;
                return false;
            }
            // Failed for good: no further restart for this trigger.
            self.cand_left = 0;
            return false;
        }
        // Only an edge triggers: a sustained level (a step in the noise) must not keep
        // re-opening the gate.
        if counts && !self.above {
            self.restarts_left = restarts;
            self.restarted = false;
            return self.start(e);
        }
        false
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
    /// The gate as it was before the last block's gain ramp ([`Self::gate_curve`]).
    gate_before: Expander,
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
            gate_before: Expander::with_params(&p),
            onset: p.provisional.map(|v| {
                OnsetDetector::new(v.rise_db, v.sustain.min(max_sustain(extra_delay)), v.rule)
            }),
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

    /// The gain the gate applied to each sample of the last processed block (same decisions
    /// and ramps; T025: `Yüksek` applies it to its own engine's output). Allocation-free.
    pub fn gate_curve(&self, out: &mut [f32; BLOCK_10MS]) {
        out.fill(1.0);
        self.gate_before.clone().apply(out);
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
        self.gate_before.clone_from(&self.expander);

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

    /// Fix round 2 (shipped): a provisional opening goes only to the intermediate gain
    /// (−6 dB), lasts `confirm_ms` (50 ms) without VAD confirmation and then falls back to the
    /// floor with the normal release; only a VAD confirmation opens the gate fully (speech +
    /// hold).
    #[test]
    fn provisional_opening_expires_without_vad_and_hands_over_with_it() {
        let p = StrongParams::SHIPPED;
        let confirm = 50 * 48;
        let mut e = Expander::with_params(&p);
        e.update_with_onset(0.0, true);
        assert_eq!(e.provisional_left(), confirm);
        let g = gains(&mut e, BLOCK_10MS);
        let mid = 10f32.powf(-6.0 / 20.0);
        assert!(
            (*g.last().unwrap() - mid).abs() < 1e-6,
            "provisional gain is −6 dB, not full: {}",
            g.last().unwrap()
        );
        assert!(
            g.iter().all(|v| *v <= mid + 1e-6),
            "never above −6 dB without VAD"
        );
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
        // With VAD confirmation the gate opens fully (speech, hold), provisional cleared.
        let mut e = Expander::with_params(&p);
        e.update_with_onset(0.0, true);
        let _ = gains(&mut e, BLOCK_10MS);
        e.update_with_onset(0.9, false);
        assert!(e.speech());
        assert_eq!(e.provisional_left(), 0);
        assert_eq!(e.hold_left(), HOLD_SAMPLES);
        assert_eq!(
            *gains(&mut e, BLOCK_10MS).last().unwrap(),
            1.0,
            "VAD opens fully"
        );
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
        let mut d = OnsetDetector::new(12.0, 4, SustainRule::PeakRestart);
        warm(&mut d);
        assert!(!d.feed(&block([1.0, 0.5, 0.5, 0.5])));
        assert!(d.feed(&block([0.5, 0.0, 0.0, 0.0])));
        // Decaying: peak, then −26 dB (still far above the trigger) for four sub-blocks,
        // then silence → no onset.
        let mut d = OnsetDetector::new(12.0, 4, SustainRule::PeakRestart);
        warm(&mut d);
        assert!(!d.feed(&block([1.0, 0.05, 0.05, 0.05])));
        assert!(!d.feed(&block([0.05, 0.0, 0.0, 0.0])));
        // Falls under the trigger before the check ends → no onset.
        let mut d = OnsetDetector::new(12.0, 4, SustainRule::PeakRestart);
        warm(&mut d);
        assert!(!d.feed(&block([1.0, 1.0, 1e-3, 1e-3])));
        assert!(!d.feed(&block([1e-3; 4])));
        // Sustain 0: the edge itself is the onset.
        let mut d = OnsetDetector::new(12.0, 0, SustainRule::PeakRestart);
        warm(&mut d);
        assert!(d.feed(&block([1.0, 1e-3, 1e-3, 1e-3])));
    }

    /// Sub-block-energy-driven helpers for the detector tests: one block of four sub-blocks
    /// with the given mean-square levels (dB), alternating ±amplitude (exact energy).
    fn levels(db: [f32; 4]) -> Vec<f32> {
        db.iter()
            .flat_map(|d| {
                let a = 10f32.powf(d / 20.0);
                (0..ONSET_SUBBLOCK).map(move |i| if i % 2 == 0 { a } else { -a })
            })
            .collect()
    }

    fn shipped_rule() -> SustainRule {
        match StrongParams::SHIPPED.provisional {
            Some(p) => p.rule,
            None => panic!("shipped engine has a provisional opening"),
        }
    }

    /// Feeds `blocks` (dB per sub-block) after a 200 ms warm-up at `floor_db`; returns the
    /// index of the block an onset was confirmed in, if any.
    fn first_onset(rule: SustainRule, floor_db: f32, blocks: &[[f32; 4]]) -> Option<usize> {
        let mut d = OnsetDetector::new(12.0, 4, rule);
        for _ in 0..20 {
            assert!(!d.feed(&levels([floor_db; 4])));
        }
        blocks.iter().position(|b| d.feed(&levels(*b)))
    }

    /// Fix round 2 (T008B-Y3): the shipped sustain check does not depend on how quiet the
    /// room is. The two click sequences are the VAD-path sub-block levels of two clicks that
    /// leaked in the quiet-room measurement (pink −70 dBFS, `dsp_eval --strong-only`,
    /// printed while diagnosing): a click whose tail flattens out just above the trigger, and
    /// a double click 15 ms apart whose second click lands inside a restarted check. The
    /// round 1 rule passes both; the shipped rule rejects both. A burst followed by a steady
    /// aspiration (one restart) and a steady rise are accepted at a quiet and a loud floor.
    #[test]
    fn anchored_sustain_check_is_independent_of_the_noise_floor() {
        let rule = shipped_rule();
        let quiet = -75.0;
        let click_tail = [[-24.8, -30.1, -33.2, -55.4], [-59.8, -61.3, -61.8, -62.6]];
        let double = [[-36.0, -37.6, -37.0, -46.5], [-56.2, -54.6, -37.5, -39.0]];
        for (name, seq) in [("tail", &click_tail), ("double click", &double)] {
            assert!(
                first_onset(SustainRule::PeakRestart, quiet, seq).is_some(),
                "round 1 rule passes the {name} (teeth)"
            );
            assert_eq!(first_onset(rule, quiet, seq), None, "shipped: {name}");
        }
        // Plosive-like: burst, steady aspiration 20 dB down → one restart → onset; at a
        // quiet and a −50 dBFS floor alike.
        let plosive = [[-10.0, -30.0, -30.5, -29.5], [-30.0, -30.2, -29.8, -30.0]];
        for floor in [quiet, -50.0] {
            assert!(
                first_onset(rule, floor, &plosive).is_some(),
                "plosive at {floor}"
            );
        }
        // Steady rise (vowel attack): onset without any restart.
        let rise = [[-40.0, -34.0, -30.0, -28.0], [-27.0, -27.0, -27.0, -27.0]];
        for floor in [quiet, -50.0] {
            assert!(first_onset(rule, floor, &rise).is_some(), "rise at {floor}");
        }
        // Without restarts the plosive is rejected (the restart is what keeps it).
        let no_restart = SustainRule::Anchored {
            drop_db: 10.0,
            restarts: 0,
            mask_db: 25.0,
        };
        assert_eq!(first_onset(no_restart, quiet, &plosive), None);
    }

    /// Fix round 2 (review 2 D5, mutant R3): a sustained level — a step in the noise —
    /// triggers at most once (on its edge) and never keeps re-triggering while it lasts.
    #[test]
    fn onset_detector_steady_step_triggers_at_most_once() {
        let mut d = OnsetDetector::new(12.0, 4, shipped_rule());
        for _ in 0..20 {
            assert!(!d.feed(&levels([-65.0; 4])));
        }
        let onsets = (0..300).filter(|_| d.feed(&levels([-40.0; 4]))).count();
        assert_eq!(onsets, 1, "a +25 dB step held for 3 s");
    }

    /// Fix round 2 (review 2 D5, mutant R11): the NS input buffer is clamped to
    /// ±[`crate::chain::INPUT_CLAMP`] on huge finite input. sonora 0.3.0 itself clamps its
    /// float input to ±1.0 (`float_to_float_s16`), so the engine's *output* cannot tell the
    /// clamp apart (measured: the same 0.47 peak with and without it in
    /// `tests/strong.rs::bare_engine_clamps_huge_finite_input`); this test pins the clamp
    /// itself (defence in depth if the NS dependency changes).
    #[test]
    fn ns_input_is_clamped_on_huge_finite_input() {
        let mut s = StrongNs::new();
        let x: [f32; BLOCK_10MS] =
            core::array::from_fn(|i| if i % 2 == 0 { 1.0e3 } else { -1.0e3 });
        let mut y = [0.0f32; BLOCK_10MS];
        assert!(s.process(&x, &mut y));
        let lim = crate::chain::INPUT_CLAMP;
        assert!(s.ns_in.iter().all(|v| v.abs() <= lim));
        assert!(s.ns_in.iter().any(|v| v.abs() == lim));
        assert!(y.iter().all(|v| v.is_finite()));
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
