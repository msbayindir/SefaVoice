//! Platform-independent decisions of the cpal (CoreAudio) backend (T015-A, ADR-011).
//!
//! [`crate::cpal_backend`] is compiled on macOS only; everything it decides that does not need
//! a live device lives here so that it is unit-tested on every OS:
//!
//! - stream format: the device's **own** default rate and channel count, `f32` when the device
//!   offers it (never a different nominal rate: ADR-011) — [`choose_format`];
//! - buffer size: a fixed buffer close to `StreamOptions::period_ms`, clamped into the range
//!   the device reports, or the device default when the range is unknown — [`choose_buffer`];
//! - scratch size, histogram deadline and stall-watch policy derived from that choice;
//! - error mapping: cpal error classes at open time ([`open_error`]) and at run time
//!   ([`runtime_action`]); device-gone/stream-invalidated end the stream with
//!   [`AudioError::DeviceLost`], the same result the WASAPI backend gives;
//! - stall watch ([`StallWatch`]): a stream whose callbacks stop ends with `DeviceLost`
//!   (same rule as [`crate::supervisor`]: no events for ~2 s → reopen);
//! - capture gap detection from callback timestamps ([`GapDetector`], RT-safe);
//! - the error-callback state ([`StreamErrorState`]) and the data-callback bodies
//!   ([`ProcessorSlot`], [`capture_block`], [`render_block`]), so the real-time path is
//!   exercised under `assert_no_alloc` on every OS;
//! - device id handling: [`valid_device_uid`], [`pick_by_uid`], and a best-effort Bluetooth
//!   guess from the name ([`name_suggests_bluetooth`]).
//!
//! Nothing here logs; device ids and names are only compared in memory.

use core::ops::RangeInclusive;
use core::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::thread::Thread;

use sv_core::audio::{CaptureInfo, DeviceFormat, Direction, SampleFormat};
use sv_core::error::AudioError;

use crate::hresult::codes;
use crate::processor::{CaptureProcessor, MAX_BLOCK_FRAMES, RenderProcessor};
use crate::stats::StreamMetrics;

/// Accepted `StreamOptions::period_ms` range (same as the WASAPI backend).
pub const PERIOD_MS_RANGE: RangeInclusive<u32> = 3..=100;

/// Code space for cpal/CoreAudio errors that have no HRESULT: `0x8C0A_00NN`, where `NN` is the
/// [`CpalErrorClass`] index. Shown as `AudioError::Backend` and as the last device error code.
pub const CPAL_CODE_BASE: u32 = 0x8C0A_0000;

/// `AudioError::Backend` code of a stream that did not report ready in time.
#[allow(clippy::cast_possible_wrap)] // HRESULT bit pattern; the sign flips on purpose.
pub const CPAL_E_OPEN_TIMEOUT: i32 = 0x8007_0102_u32 as i32;

/// Generic failure (`E_FAIL`) for paths without a better code (thread spawn, host missing).
#[allow(clippy::cast_possible_wrap)]
pub const CPAL_E_FAIL: i32 = 0x8000_4005_u32 as i32;

// ---------------------------------------------------------------------------
// Format
// ---------------------------------------------------------------------------

/// Sample format as cpal reports it (only the ones this backend can carry are named).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeSampleFormat {
    /// 32-bit float.
    F32,
    /// 16-bit signed integer.
    I16,
    /// 32-bit signed integer.
    I32,
    /// Anything else (u8/u16/i24-in-low-bits/f64/…): not carried.
    Other,
}

impl NativeSampleFormat {
    /// The matching [`SampleFormat`] (all little-endian interleaved), if carried.
    pub const fn to_sample_format(self) -> Option<SampleFormat> {
        match self {
            Self::F32 => Some(SampleFormat::F32),
            Self::I16 => Some(SampleFormat::I16),
            Self::I32 => Some(SampleFormat::I32),
            Self::Other => None,
        }
    }
}

/// Device buffer-size range in frames (`kAudioDevicePropertyBufferFrameSizeRange`).
pub type BufferRange = Option<(u32, u32)>;

/// The device's default (current) stream configuration as cpal reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeDefault {
    /// Current nominal sample rate (Hz).
    pub sample_rate_hz: u32,
    /// Channel count of the device's stream.
    pub channels: u16,
    /// Sample format of the device's (virtual) stream.
    pub format: NativeSampleFormat,
    /// Supported buffer range; `None` = unknown.
    pub buffer: BufferRange,
}

/// One supported configuration range as cpal reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeRange {
    /// Channel count.
    pub channels: u16,
    /// Lowest rate of the range (Hz).
    pub min_rate_hz: u32,
    /// Highest rate of the range (Hz).
    pub max_rate_hz: u32,
    /// Sample format.
    pub format: NativeSampleFormat,
}

impl NativeRange {
    fn offers(&self, rate: u32, channels: u16, format: NativeSampleFormat) -> bool {
        self.channels == channels
            && self.format == format
            && (self.min_rate_hz..=self.max_rate_hz).contains(&rate)
    }
}

/// Chooses the stream format: the device's current rate and channel count, never another
/// rate (ADR-011: changing the nominal rate affects other apps; the engine resamples).
///
/// Sample format: the default's own if it is `f32`; else `f32` if a supported range offers it
/// at the same rate and channel count (the CoreAudio output unit converts); else the default's
/// own `i16`/`i32`. Anything else, or a rate/channel count outside
/// [`DeviceFormat::validate`], is [`AudioError::FormatUnsupported`].
pub fn choose_format(
    default: &NativeDefault,
    supported: &[NativeRange],
) -> Result<DeviceFormat, AudioError> {
    let rate = default.sample_rate_hz;
    let channels = default.channels;
    let f32_offered = default.format == NativeSampleFormat::F32
        || supported
            .iter()
            .any(|r| r.offers(rate, channels, NativeSampleFormat::F32));
    let sample_format = if f32_offered {
        SampleFormat::F32
    } else {
        default
            .format
            .to_sample_format()
            .ok_or(AudioError::FormatUnsupported)?
    };
    let format = DeviceFormat {
        sample_rate_hz: rate,
        channels,
        sample_format,
    };
    format.validate()?;
    Ok(format)
}

// ---------------------------------------------------------------------------
// Buffer size and derived sizes
// ---------------------------------------------------------------------------

/// Buffer size to request from cpal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferRequest {
    /// Leave the device's current buffer size (`cpal::BufferSize::Default`).
    Default,
    /// Request this many frames per callback (`cpal::BufferSize::Fixed`).
    Fixed(u32),
}

/// Frames for `period_ms` at `rate_hz`, rounded to nearest (at least 1).
pub fn frames_for_period(rate_hz: u32, period_ms: u32) -> u32 {
    let f = (u64::from(rate_hz) * u64::from(period_ms) + 500) / 1000;
    u32::try_from(f).unwrap_or(u32::MAX).max(1)
}

/// Chooses the buffer request for `period_ms`.
///
/// - `period_ms` outside [`PERIOD_MS_RANGE`] → `AudioError::Backend(E_INVALIDARG)` (as WASAPI).
/// - Known range → `Fixed(frames)` clamped into the range (the closest size the device
///   allows; e.g. 10 ms at 48 kHz = 480 frames).
/// - Unknown or degenerate range → `Default` (the device keeps its own size).
pub fn choose_buffer(
    rate_hz: u32,
    period_ms: u32,
    range: BufferRange,
) -> Result<BufferRequest, AudioError> {
    if !PERIOD_MS_RANGE.contains(&period_ms) {
        return Err(AudioError::Backend(codes::E_INVALIDARG));
    }
    let want = frames_for_period(rate_hz, period_ms);
    Ok(match range {
        Some((min, max)) if max > 0 && min <= max => {
            BufferRequest::Fixed(want.clamp(min.max(1), max))
        }
        _ => BufferRequest::Default,
    })
}

/// Default-buffer guess when cpal does not report a range (CoreAudio's usual 512 frames,
/// doubled for headroom).
const UNKNOWN_BUFFER_SCRATCH: usize = 4_096;
/// Bounds of the per-stream conversion scratch (frames). Larger callbacks are processed in
/// chunks by [`crate::processor`], so this only bounds memory, not correctness.
const SCRATCH_FRAMES: RangeInclusive<usize> = 1_024..=16_384;

/// Scratch size (frames) for the capture/render processors. Callbacks larger than this are
/// processed in chunks, so variable callback sizes are always handled.
pub fn scratch_frames(request: BufferRequest, range: BufferRange) -> usize {
    let base = match (request, range) {
        (BufferRequest::Fixed(n), _) => (n as usize).saturating_mul(2),
        (BufferRequest::Default, Some((_, max))) => max as usize,
        (BufferRequest::Default, None) => UNKNOWN_BUFFER_SCRATCH,
    };
    base.clamp(*SCRATCH_FRAMES.start(), *SCRATCH_FRAMES.end())
        .min(MAX_BLOCK_FRAMES)
}

/// Duration of `frames` at `rate_hz` in µs, rounded up (at least 1).
pub fn frames_to_us(frames: u32, rate_hz: u32) -> u32 {
    let us = (u64::from(frames) * 1_000_000).div_ceil(u64::from(rate_hz.max(1)));
    u32::try_from(us).unwrap_or(u32::MAX).max(1)
}

/// Callback-duration histogram deadline (µs): the callback period. For a fixed buffer it is the
/// buffer duration; with the device default it is `period_ms` (the actual size is unknown when
/// the metrics are created).
pub fn deadline_us(request: BufferRequest, rate_hz: u32, period_ms: u32) -> u32 {
    match request {
        BufferRequest::Fixed(n) => frames_to_us(n, rate_hz),
        BufferRequest::Default => period_ms.saturating_mul(1_000).max(1),
    }
}

// ---------------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------------

/// cpal `ErrorKind` mirrored as a plain enum (cpal is not compiled off macOS). The discriminant
/// is the low byte of the [`CPAL_CODE_BASE`] code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CpalErrorClass {
    /// `DeviceBusy`.
    DeviceBusy = 1,
    /// `DeviceChanged`: the default-output stream was rerouted to a new default device.
    DeviceChanged = 2,
    /// `DeviceNotAvailable`: unplugged / not alive / no default device.
    DeviceNotAvailable = 3,
    /// `HostUnavailable`.
    HostUnavailable = 4,
    /// `InvalidInput`.
    InvalidInput = 5,
    /// `PermissionDenied` (e.g. microphone access).
    PermissionDenied = 6,
    /// `RealtimeDenied`.
    RealtimeDenied = 7,
    /// `ResourceExhausted`.
    ResourceExhausted = 8,
    /// `StreamInvalidated` (e.g. the device's nominal rate changed under the stream).
    StreamInvalidated = 9,
    /// `UnsupportedConfig`.
    UnsupportedConfig = 10,
    /// `UnsupportedOperation`.
    UnsupportedOperation = 11,
    /// `Xrun` (CoreAudio processor overload).
    Xrun = 12,
    /// `BackendError`.
    BackendError = 13,
    /// `Other` and any kind added to cpal later.
    Other = 14,
}

impl CpalErrorClass {
    /// Diagnostic code (`0x8C0A_00NN`); carries no device data.
    #[allow(clippy::cast_possible_wrap)] // HRESULT-style bit pattern.
    pub const fn code(self) -> i32 {
        (CPAL_CODE_BASE | self as u32) as i32
    }
}

/// Error from building/starting a stream (or resolving a device) → [`AudioError`].
pub const fn open_error(class: CpalErrorClass) -> AudioError {
    match class {
        CpalErrorClass::DeviceNotAvailable => AudioError::DeviceNotFound,
        CpalErrorClass::DeviceBusy => AudioError::DeviceBusy,
        CpalErrorClass::UnsupportedConfig => AudioError::FormatUnsupported,
        CpalErrorClass::StreamInvalidated => AudioError::DeviceLost,
        // Same code the WASAPI backend reports when Windows privacy blocks the microphone.
        CpalErrorClass::PermissionDenied => AudioError::Backend(codes::E_ACCESSDENIED),
        other => AudioError::Backend(other.code()),
    }
}

/// What a running stream does with an error delivered by cpal's error callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeAction {
    /// End the stream with this error (the engine reopens it).
    Fatal(AudioError),
    /// Count a glitch (capture: discontinuity; render: underrun). Stream continues.
    Xrun,
    /// The default-output stream followed a new default device; count it, continue.
    Rerouted,
    /// Count as a device error; stream continues.
    Transient,
}

/// Runtime error → action. Device gone and stream invalidated are `DeviceLost`, the result the
/// WASAPI backend gives for `AUDCLNT_E_DEVICE_INVALIDATED`.
pub const fn runtime_action(class: CpalErrorClass) -> RuntimeAction {
    match class {
        CpalErrorClass::DeviceNotAvailable | CpalErrorClass::StreamInvalidated => {
            RuntimeAction::Fatal(AudioError::DeviceLost)
        }
        CpalErrorClass::PermissionDenied => {
            RuntimeAction::Fatal(AudioError::Backend(codes::E_ACCESSDENIED))
        }
        CpalErrorClass::Xrun => RuntimeAction::Xrun,
        CpalErrorClass::DeviceChanged => RuntimeAction::Rerouted,
        _ => RuntimeAction::Transient,
    }
}

/// `AudioError` ↔ `i32` for an atomic "first fatal error" slot (0 = none).
pub const fn fatal_to_code(e: AudioError) -> i32 {
    match e {
        AudioError::DeviceNotFound => 1,
        AudioError::DeviceLost => 2,
        AudioError::FormatUnsupported => 3,
        AudioError::DeviceBusy => 4,
        AudioError::StreamStopped => 5,
        AudioError::Backend(0) => CPAL_E_FAIL,
        AudioError::Backend(c) => c,
        // `AudioError` is non_exhaustive; an unknown variant is still a failure.
        _ => CPAL_E_FAIL,
    }
}

/// Inverse of [`fatal_to_code`]; `None` for 0.
pub const fn code_to_fatal(code: i32) -> Option<AudioError> {
    match code {
        0 => None,
        1 => Some(AudioError::DeviceNotFound),
        2 => Some(AudioError::DeviceLost),
        3 => Some(AudioError::FormatUnsupported),
        4 => Some(AudioError::DeviceBusy),
        5 => Some(AudioError::StreamStopped),
        c => Some(AudioError::Backend(c)),
    }
}

// ---------------------------------------------------------------------------
// Stall watch
// ---------------------------------------------------------------------------

/// Limits of [`StallWatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StallPolicy {
    /// No first callback within this time → the stream ends with `DeviceLost`. Generous because
    /// opening a Bluetooth microphone switches the headset profile (UNVERIFIED how long).
    pub first_callback_ms: u32,
    /// No new callback for this long after the first → `DeviceLost` (as WASAPI: 20 × 100 ms).
    pub stall_ms: u32,
    /// Each full window without a callback counts one event timeout.
    pub window_ms: u32,
}

impl Default for StallPolicy {
    fn default() -> Self {
        Self {
            first_callback_ms: 5_000,
            stall_ms: 2_000,
            window_ms: 100,
        }
    }
}

impl StallPolicy {
    /// Policy with the timeout window widened to at least three callback periods.
    pub fn for_period_us(self, period_us: u32) -> Self {
        let three = period_us.saturating_mul(3).div_ceil(1_000);
        let window_ms = self.window_ms.max(three).max(1);
        Self {
            window_ms,
            stall_ms: self.stall_ms.max(window_ms.saturating_mul(2)),
            first_callback_ms: self.first_callback_ms.max(window_ms.saturating_mul(2)),
        }
    }
}

/// Verdict of one [`StallWatch::observe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallVerdict {
    /// Callbacks are arriving (or the first one is not yet overdue).
    Healthy,
    /// No callback for `new_timeouts` more full windows (count them; keep running).
    Quiet {
        /// Windows to add to the event-timeout counter.
        new_timeouts: u32,
    },
    /// Stalled for too long: end the stream with `DeviceLost`.
    Lost,
}

/// Watches a callback counter on the (non-RT) owner thread. Driven by an explicit clock in ms.
#[derive(Debug, Clone)]
pub struct StallWatch {
    policy: StallPolicy,
    start_ms: u64,
    last_count: u64,
    last_progress_ms: u64,
    started: bool,
    reported_windows: u64,
}

impl StallWatch {
    /// Starts watching at `now_ms` with the counter at `count`.
    pub fn new(policy: StallPolicy, count: u64, now_ms: u64) -> Self {
        Self {
            policy,
            start_ms: now_ms,
            last_count: count,
            last_progress_ms: now_ms,
            started: false,
            reported_windows: 0,
        }
    }

    /// Feeds the current counter value.
    pub fn observe(&mut self, count: u64, now_ms: u64) -> StallVerdict {
        if count != self.last_count {
            self.last_count = count;
            self.started = true;
            self.last_progress_ms = now_ms;
            self.reported_windows = 0;
            return StallVerdict::Healthy;
        }
        if !self.started {
            return if now_ms.saturating_sub(self.start_ms)
                >= u64::from(self.policy.first_callback_ms)
            {
                StallVerdict::Lost
            } else {
                StallVerdict::Healthy
            };
        }
        let quiet = now_ms.saturating_sub(self.last_progress_ms);
        if quiet >= u64::from(self.policy.stall_ms) {
            return StallVerdict::Lost;
        }
        let windows = quiet / u64::from(self.policy.window_ms.max(1));
        let new = windows.saturating_sub(self.reported_windows);
        self.reported_windows = windows;
        if new == 0 {
            StallVerdict::Healthy
        } else {
            StallVerdict::Quiet {
                new_timeouts: u32::try_from(new).unwrap_or(u32::MAX),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Capture gap detection (RT)
// ---------------------------------------------------------------------------

/// Detects missing/overlapping capture audio from callback timestamps: the next block should
/// start where the previous one ended. A jump of at least half a block (and at least
/// [`GapDetector::MIN_GAP_NS`]) in either direction counts as a discontinuity.
/// Threshold UNVERIFIED on real hardware (T015-GC). RT-safe: integer math only.
#[derive(Debug, Clone, Copy)]
pub struct GapDetector {
    rate_hz: u64,
    expected_ns: u64,
    primed: bool,
}

impl GapDetector {
    /// Smallest jump counted (ns).
    pub const MIN_GAP_NS: u64 = 1_000_000;

    /// Detector for a stream at `rate_hz`.
    pub fn new(rate_hz: u32) -> Self {
        Self {
            rate_hz: u64::from(rate_hz.max(1)),
            expected_ns: 0,
            primed: false,
        }
    }

    /// A block of `frames` frames whose first sample was captured at `start_ns`. Returns `true`
    /// if it does not continue the previous block. The first block never counts.
    #[inline]
    pub fn observe(&mut self, start_ns: u64, frames: usize) -> bool {
        let dur_ns = (frames as u64).saturating_mul(1_000_000_000) / self.rate_hz;
        let gap = self.primed && {
            let threshold = (dur_ns / 2).max(Self::MIN_GAP_NS);
            start_ns.abs_diff(self.expected_ns) >= threshold
        };
        self.expected_ns = start_ns.saturating_add(dur_ns);
        self.primed = true;
        gap
    }
}

// ---------------------------------------------------------------------------
// Error-callback state
// ---------------------------------------------------------------------------

/// State shared by a stream's owner thread and cpal's error callback.
///
/// [`Self::on_error`] runs on cpal's listener threads: relaxed/acq-rel atomics only and, for a
/// fatal error, one `unpark` of the owner thread (which then ends the stream). No allocation,
/// lock or logging.
#[derive(Debug)]
pub struct StreamErrorState {
    direction: Direction,
    metrics: Arc<StreamMetrics>,
    fatal: AtomicI32,
    owner: Thread,
}

impl StreamErrorState {
    /// `owner`: the thread to wake on a fatal error (the stream's owner thread).
    pub fn new(direction: Direction, metrics: Arc<StreamMetrics>, owner: Thread) -> Self {
        Self {
            direction,
            metrics,
            fatal: AtomicI32::new(0),
            owner,
        }
    }

    /// Handles one cpal error (see [`runtime_action`]). The first fatal error is kept.
    pub fn on_error(&self, class: CpalErrorClass) {
        match runtime_action(class) {
            RuntimeAction::Fatal(e) => {
                self.metrics.add_device_error(class.code());
                let _ = self.fatal.compare_exchange(
                    0,
                    fatal_to_code(e),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                self.owner.unpark();
            }
            RuntimeAction::Xrun => match self.direction {
                Direction::Capture => self.metrics.add_discontinuity(),
                Direction::Render => self.metrics.add_underrun(),
            },
            RuntimeAction::Rerouted | RuntimeAction::Transient => {
                self.metrics.add_device_error(class.code());
            }
        }
    }

    /// The first fatal error, if any.
    pub fn fatal(&self) -> Option<AudioError> {
        code_to_fatal(self.fatal.load(Ordering::Acquire))
    }
}

// ---------------------------------------------------------------------------
// Data-callback bodies (RT)
// ---------------------------------------------------------------------------

/// The data callback's processor, handed over through a capacity-1 SPSC ring after the cpal
/// stream is built (a failed build then does not consume the processor, and the callback
/// never locks). RT-safe: one lock-free `pop` until the processor has arrived.
#[derive(Debug)]
pub struct ProcessorSlot<T> {
    current: Option<T>,
    incoming: rtrb::Consumer<T>,
}

/// Creates the hand-over ring (setup, not RT): the owner pushes the processor into the
/// producer once, before starting the stream.
pub fn processor_slot<T>() -> (rtrb::Producer<T>, ProcessorSlot<T>) {
    let (producer, incoming) = rtrb::RingBuffer::new(1);
    (
        producer,
        ProcessorSlot {
            current: None,
            incoming,
        },
    )
}

impl<T> ProcessorSlot<T> {
    /// The processor, once handed over. RT-safe.
    #[inline]
    pub fn get(&mut self) -> Option<&mut T> {
        if self.current.is_none()
            && let Ok(p) = self.incoming.pop()
        {
            self.current = Some(p);
        }
        self.current.as_mut()
    }
}

/// Capture callback body: `bytes` (device format, whole frames) whose first frame was captured
/// at `start_ns` (monotonic host time). The capture timestamp handed to the sink is 0
/// (unknown: no QPC on macOS). Before the processor arrives the block is dropped. RT-safe.
#[inline]
pub fn capture_block(
    slot: &mut ProcessorSlot<CaptureProcessor>,
    gaps: &mut GapDetector,
    bytes: &[u8],
    start_ns: u64,
    bytes_per_frame: usize,
) {
    let Some(p) = slot.get() else {
        return;
    };
    let frames = bytes.len().checked_div(bytes_per_frame).unwrap_or(0);
    let discontinuity = gaps.observe(start_ns, frames);
    p.on_packet(
        bytes,
        CaptureInfo {
            qpc_position_100ns: 0,
            discontinuity,
        },
    );
}

/// Render callback body: fills `out` (device format). Before the processor arrives `out` is
/// left as cpal pre-filled it (silence). RT-safe.
#[inline]
pub fn render_block(slot: &mut ProcessorSlot<RenderProcessor>, out: &mut [u8], now_100ns: u64) {
    if let Some(p) = slot.get() {
        p.render(out, now_100ns);
    }
}

// ---------------------------------------------------------------------------
// Device ids and names
// ---------------------------------------------------------------------------

/// Longest device id accepted (bytes). CoreAudio UIDs are short; this bounds settings input.
pub const MAX_DEVICE_UID_LEN: usize = 512;

/// Is `uid` plausible as a CoreAudio device UID (non-empty, bounded, no control characters)?
/// Anything else is answered with `DeviceNotFound` without touching the device list.
pub fn valid_device_uid(uid: &str) -> bool {
    !uid.is_empty() && uid.len() <= MAX_DEVICE_UID_LEN && !uid.chars().any(char::is_control)
}

/// Picks the candidate whose uid equals `uid` and which supports the wanted direction.
/// Candidates: `(uid if readable, supports_direction, value)`. A matching uid on a device
/// without that direction is `DeviceNotFound` too (an output-only device must never be opened
/// for capture: cpal would build a loopback of the system output instead).
pub fn pick_by_uid<T>(
    candidates: impl IntoIterator<Item = (Option<String>, bool, T)>,
    uid: &str,
) -> Result<T, AudioError> {
    if !valid_device_uid(uid) {
        return Err(AudioError::DeviceNotFound);
    }
    candidates
        .into_iter()
        .find(|(id, _, _)| id.as_deref() == Some(uid))
        .and_then(|(_, has_dir, v)| has_dir.then_some(v))
        .ok_or(AudioError::DeviceNotFound)
}

/// Best-effort Bluetooth guess from a device name (cpal 0.18.2 does not report the CoreAudio
/// transport type on macOS). False positives only show a quality hint; unknown → `false`.
pub fn name_suggests_bluetooth(name: &str) -> bool {
    const HINTS: [&str; 5] = ["airpods", "bluetooth", "beats", "hands-free", "handsfree"];
    let lower = name.to_lowercase();
    HINTS.iter().any(|h| lower.contains(h))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn def(rate: u32, ch: u16, f: NativeSampleFormat) -> NativeDefault {
        NativeDefault {
            sample_rate_hz: rate,
            channels: ch,
            format: f,
            buffer: Some((15, 4_096)),
        }
    }

    fn range(ch: u16, min: u32, max: u32, f: NativeSampleFormat) -> NativeRange {
        NativeRange {
            channels: ch,
            min_rate_hz: min,
            max_rate_hz: max,
            format: f,
        }
    }

    #[test]
    fn format_uses_device_rate_and_channels() {
        // M1 built-in microphone: 48 kHz, 1 ch (illustrative), f32 default.
        let f = choose_format(&def(48_000, 1, NativeSampleFormat::F32), &[]).unwrap();
        assert_eq!(
            f,
            DeviceFormat {
                sample_rate_hz: 48_000,
                channels: 1,
                sample_format: SampleFormat::F32
            }
        );
        // 44.1 kHz stays 44.1 kHz even when 48 kHz is supported (rate is never changed).
        let sup = [range(2, 44_100, 48_000, NativeSampleFormat::F32)];
        let f = choose_format(&def(44_100, 2, NativeSampleFormat::F32), &sup).unwrap();
        assert_eq!((f.sample_rate_hz, f.channels), (44_100, 2));
        // Bluetooth HFP microphone: 16 kHz mono (illustrative).
        let f = choose_format(&def(16_000, 1, NativeSampleFormat::F32), &[]).unwrap();
        assert_eq!(f.sample_rate_hz, 16_000);
    }

    #[test]
    fn format_prefers_f32_when_offered_else_native_integer() {
        let sup_f32 = [
            range(2, 8_000, 96_000, NativeSampleFormat::I16),
            range(2, 44_100, 48_000, NativeSampleFormat::F32),
        ];
        let f = choose_format(&def(48_000, 2, NativeSampleFormat::I16), &sup_f32).unwrap();
        assert_eq!(f.sample_format, SampleFormat::F32);
        // f32 offered only at another rate or channel count: keep the native i16.
        let sup_other = [
            range(2, 96_000, 96_000, NativeSampleFormat::F32),
            range(1, 48_000, 48_000, NativeSampleFormat::F32),
        ];
        let f = choose_format(&def(48_000, 2, NativeSampleFormat::I16), &sup_other).unwrap();
        assert_eq!(f.sample_format, SampleFormat::I16);
        let f = choose_format(&def(48_000, 2, NativeSampleFormat::I32), &[]).unwrap();
        assert_eq!(f.sample_format, SampleFormat::I32);
    }

    #[test]
    fn format_rejects_uncarried_and_out_of_range() {
        assert_eq!(
            choose_format(&def(48_000, 2, NativeSampleFormat::Other), &[]),
            Err(AudioError::FormatUnsupported)
        );
        for (rate, ch) in [(0, 2), (4_000, 2), (768_000, 2), (48_000, 0), (48_000, 64)] {
            assert_eq!(
                choose_format(&def(rate, ch, NativeSampleFormat::F32), &[]),
                Err(AudioError::FormatUnsupported),
                "{rate} {ch}"
            );
        }
    }

    #[test]
    fn buffer_close_to_period_and_clamped_into_range() {
        assert_eq!(frames_for_period(48_000, 10), 480);
        assert_eq!(frames_for_period(44_100, 10), 441);
        assert_eq!(frames_for_period(22_050, 3), 66); // 66.15 → 66
        assert_eq!(
            choose_buffer(48_000, 10, Some((15, 4_096))),
            Ok(BufferRequest::Fixed(480))
        );
        assert_eq!(
            choose_buffer(48_000, 3, Some((256, 4_096))),
            Ok(BufferRequest::Fixed(256))
        );
        assert_eq!(
            choose_buffer(96_000, 100, Some((15, 4_096))),
            Ok(BufferRequest::Fixed(4_096))
        );
        assert_eq!(choose_buffer(48_000, 10, None), Ok(BufferRequest::Default));
        // Degenerate ranges → device default.
        assert_eq!(
            choose_buffer(48_000, 10, Some((0, 0))),
            Ok(BufferRequest::Default)
        );
        assert_eq!(
            choose_buffer(48_000, 10, Some((512, 256))),
            Ok(BufferRequest::Default)
        );
        // Out-of-range period as WASAPI.
        for p in [0, 2, 101] {
            assert_eq!(
                choose_buffer(48_000, p, Some((15, 4_096))),
                Err(AudioError::Backend(codes::E_INVALIDARG))
            );
        }
    }

    #[test]
    fn scratch_and_deadline() {
        assert_eq!(scratch_frames(BufferRequest::Fixed(480), None), 1_024);
        assert_eq!(scratch_frames(BufferRequest::Fixed(4_096), None), 8_192);
        assert_eq!(scratch_frames(BufferRequest::Fixed(100_000), None), 16_384);
        assert_eq!(
            scratch_frames(BufferRequest::Default, Some((15, 4_096))),
            4_096
        );
        assert_eq!(scratch_frames(BufferRequest::Default, None), 4_096);
        assert_eq!(deadline_us(BufferRequest::Fixed(480), 48_000, 10), 10_000);
        assert_eq!(deadline_us(BufferRequest::Fixed(441), 44_100, 10), 10_000);
        assert_eq!(deadline_us(BufferRequest::Fixed(512), 48_000, 10), 10_667);
        assert_eq!(deadline_us(BufferRequest::Default, 48_000, 20), 20_000);
        assert_eq!(frames_to_us(1, 0), 1_000_000);
    }

    #[test]
    fn open_errors_map_like_wasapi() {
        assert_eq!(
            open_error(CpalErrorClass::DeviceNotAvailable),
            AudioError::DeviceNotFound
        );
        assert_eq!(
            open_error(CpalErrorClass::DeviceBusy),
            AudioError::DeviceBusy
        );
        assert_eq!(
            open_error(CpalErrorClass::UnsupportedConfig),
            AudioError::FormatUnsupported
        );
        assert_eq!(
            open_error(CpalErrorClass::StreamInvalidated),
            AudioError::DeviceLost
        );
        assert_eq!(
            open_error(CpalErrorClass::PermissionDenied),
            AudioError::Backend(codes::E_ACCESSDENIED)
        );
        assert_eq!(
            open_error(CpalErrorClass::BackendError),
            AudioError::Backend(0x8C0A_000D_u32 as i32)
        );
        assert_eq!(
            format!("{}", open_error(CpalErrorClass::Other)),
            "audio: backend error 0x8C0A000E"
        );
    }

    #[test]
    fn runtime_errors_device_gone_is_device_lost() {
        assert_eq!(
            runtime_action(CpalErrorClass::DeviceNotAvailable),
            RuntimeAction::Fatal(AudioError::DeviceLost)
        );
        assert_eq!(
            runtime_action(CpalErrorClass::StreamInvalidated),
            RuntimeAction::Fatal(AudioError::DeviceLost)
        );
        assert_eq!(
            runtime_action(CpalErrorClass::PermissionDenied),
            RuntimeAction::Fatal(AudioError::Backend(codes::E_ACCESSDENIED))
        );
        assert_eq!(runtime_action(CpalErrorClass::Xrun), RuntimeAction::Xrun);
        assert_eq!(
            runtime_action(CpalErrorClass::DeviceChanged),
            RuntimeAction::Rerouted
        );
        for c in [
            CpalErrorClass::BackendError,
            CpalErrorClass::Other,
            CpalErrorClass::RealtimeDenied,
            CpalErrorClass::DeviceBusy,
        ] {
            assert_eq!(runtime_action(c), RuntimeAction::Transient, "{c:?}");
        }
    }

    #[test]
    fn fatal_code_roundtrip() {
        for e in [
            AudioError::DeviceNotFound,
            AudioError::DeviceLost,
            AudioError::FormatUnsupported,
            AudioError::DeviceBusy,
            AudioError::StreamStopped,
            AudioError::Backend(codes::E_ACCESSDENIED),
            AudioError::Backend(CpalErrorClass::Other.code()),
        ] {
            assert_eq!(code_to_fatal(fatal_to_code(e)), Some(e), "{e:?}");
        }
        assert_eq!(code_to_fatal(0), None);
        assert_eq!(
            code_to_fatal(fatal_to_code(AudioError::Backend(0))),
            Some(AudioError::Backend(CPAL_E_FAIL))
        );
    }

    #[test]
    fn stall_watch_first_callback_and_running_limits() {
        let p = StallPolicy::default();
        let mut w = StallWatch::new(p, 0, 1_000);
        // Before the first callback: no timeouts counted, Lost only after 5 s.
        assert_eq!(w.observe(0, 1_500), StallVerdict::Healthy);
        assert_eq!(w.observe(0, 5_999), StallVerdict::Healthy);
        assert_eq!(w.observe(0, 6_000), StallVerdict::Lost);

        let mut w = StallWatch::new(p, 0, 0);
        assert_eq!(w.observe(3, 50), StallVerdict::Healthy);
        assert_eq!(w.observe(3, 120), StallVerdict::Healthy);
        assert_eq!(w.observe(3, 160), StallVerdict::Quiet { new_timeouts: 1 });
        assert_eq!(w.observe(3, 400), StallVerdict::Quiet { new_timeouts: 2 });
        assert_eq!(w.observe(3, 449), StallVerdict::Healthy);
        // Progress resets the window count.
        assert_eq!(w.observe(4, 500), StallVerdict::Healthy);
        assert_eq!(w.observe(4, 650), StallVerdict::Quiet { new_timeouts: 1 });
        assert_eq!(
            w.observe(4, 2_499),
            StallVerdict::Quiet { new_timeouts: 18 }
        );
        assert_eq!(w.observe(4, 2_500), StallVerdict::Lost);
    }

    #[test]
    fn stall_policy_widens_for_long_periods() {
        let p = StallPolicy::default().for_period_us(10_000);
        assert_eq!(p, StallPolicy::default());
        let p = StallPolicy::default().for_period_us(93_000);
        assert_eq!(p.window_ms, 279);
        assert_eq!(p.stall_ms, 2_000);
        let p = StallPolicy::default().for_period_us(2_000_000);
        assert_eq!(p.window_ms, 6_000);
        assert_eq!(p.stall_ms, 12_000);
        assert_eq!(p.first_callback_ms, 12_000);
    }

    #[test]
    fn gap_detector_counts_jumps_not_jitter() {
        let mut g = GapDetector::new(48_000);
        let block = 480; // 10 ms
        let ms = 1_000_000u64;
        assert!(!g.observe(1_000 * ms, block)); // first block never counts
        assert!(!g.observe(1_010 * ms, block));
        assert!(!g.observe(1_020 * ms + 300_000, block)); // 0.3 ms jitter
        assert!(!g.observe(1_030 * ms, block));
        assert!(g.observe(1_050 * ms, block)); // one 10 ms block missing
        assert!(!g.observe(1_060 * ms, block));
        assert!(g.observe(1_065 * ms, block)); // overlap (time went back 5 ms)
        // Variable block sizes continue seamlessly.
        let mut g = GapDetector::new(44_100);
        let mut t = 0u64;
        for frames in [441usize, 512, 470, 441, 1_024] {
            assert!(!g.observe(t, frames));
            t += frames as u64 * 1_000_000_000 / 44_100;
        }
        // Tiny blocks: the 1 ms floor applies (half of 16 frames would be 0.17 ms).
        let mut g = GapDetector::new(48_000);
        assert!(!g.observe(0, 16));
        assert!(!g.observe(333_333 + 900_000, 16));
    }

    #[test]
    fn uid_validation_and_pick() {
        assert!(valid_device_uid("BuiltInMicrophoneDevice"));
        assert!(valid_device_uid(
            "AppleUSBAudioEngine:Vendor:Product:1234:1,2"
        ));
        assert!(!valid_device_uid(""));
        assert!(!valid_device_uid("bad\nid"));
        assert!(!valid_device_uid(&"x".repeat(MAX_DEVICE_UID_LEN + 1)));
        assert!(valid_device_uid(&"x".repeat(MAX_DEVICE_UID_LEN)));

        let cands = || {
            vec![
                (None, true, 0),
                (Some("Speaker".to_owned()), false, 1),
                (Some("Mic".to_owned()), true, 2),
                (Some("Mic2".to_owned()), true, 3),
            ]
        };
        assert_eq!(pick_by_uid(cands(), "Mic"), Ok(2));
        assert_eq!(pick_by_uid(cands(), "Mic2"), Ok(3));
        // Present but without the wanted direction (output-only device for capture).
        assert_eq!(
            pick_by_uid(cands(), "Speaker"),
            Err(AudioError::DeviceNotFound)
        );
        assert_eq!(
            pick_by_uid(cands(), "Gone"),
            Err(AudioError::DeviceNotFound)
        );
        // A Windows endpoint id from an old settings file is simply not found.
        assert_eq!(
            pick_by_uid(cands(), "{0.0.1.00000000}.{1234}"),
            Err(AudioError::DeviceNotFound)
        );
        assert_eq!(pick_by_uid(cands(), ""), Err(AudioError::DeviceNotFound));
    }

    #[test]
    fn bluetooth_name_hint() {
        assert!(name_suggests_bluetooth("My AirPods Pro"));
        assert!(name_suggests_bluetooth("Beats Studio"));
        assert!(name_suggests_bluetooth("Generic Bluetooth Headset"));
        assert!(!name_suggests_bluetooth("MacBook Pro Microphone"));
        assert!(!name_suggests_bluetooth("USB Audio CODEC"));
        assert!(!name_suggests_bluetooth(""));
    }

    #[test]
    fn error_state_maps_xruns_and_keeps_first_fatal() {
        let m = Arc::new(StreamMetrics::new(10_000));
        let st = StreamErrorState::new(Direction::Capture, Arc::clone(&m), std::thread::current());
        assert_eq!(st.fatal(), None);
        st.on_error(CpalErrorClass::Xrun);
        st.on_error(CpalErrorClass::BackendError);
        assert_eq!(m.counters().discontinuities, 1);
        assert_eq!(m.counters().underruns, 0);
        assert_eq!(m.device_errors(), (1, CpalErrorClass::BackendError.code()));
        assert_eq!(st.fatal(), None);
        st.on_error(CpalErrorClass::DeviceNotAvailable);
        st.on_error(CpalErrorClass::PermissionDenied);
        assert_eq!(st.fatal(), Some(AudioError::DeviceLost));
        assert_eq!(
            m.device_errors(),
            (3, CpalErrorClass::PermissionDenied.code())
        );
        // The fatal error unparked this (owner) thread: returns at once.
        std::thread::park_timeout(std::time::Duration::from_secs(5));

        let m = Arc::new(StreamMetrics::new(10_000));
        let st = StreamErrorState::new(Direction::Render, Arc::clone(&m), std::thread::current());
        st.on_error(CpalErrorClass::Xrun);
        st.on_error(CpalErrorClass::DeviceChanged);
        assert_eq!(m.counters().underruns, 1);
        assert_eq!(m.counters().discontinuities, 0);
        assert_eq!(m.device_errors(), (1, CpalErrorClass::DeviceChanged.code()));
        assert_eq!(st.fatal(), None);
    }

    struct CountWake(core::sync::atomic::AtomicU32);
    impl sv_core::signal::WakeSignal for CountWake {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn capture_block_hands_over_and_runs_without_allocation() {
        use crate::processor::rt_section;
        use crate::ring::{CapturePolicy, capture_ring};
        let f = DeviceFormat {
            sample_rate_hz: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        };
        let m = Arc::new(StreamMetrics::new(10_000));
        let (sink, mut cons) = capture_ring(&f, 100, CapturePolicy::default()).unwrap();
        let proc_ = CaptureProcessor::new(f, 1_024, Box::new(sink), Arc::clone(&m)).unwrap();
        let (mut tx, mut slot) = processor_slot();
        let mut gaps = GapDetector::new(48_000);
        let block: Vec<u8> = (0..480 * 2)
            .flat_map(|i| (i as f32 / 2_048.0).to_le_bytes())
            .collect();
        // Before hand-over: dropped, nothing counted.
        rt_section(|| capture_block(&mut slot, &mut gaps, &block, 0, 8));
        assert_eq!(m.packets(), 0);
        assert!(tx.push(proc_).is_ok());
        let ms = 1_000_000u64;
        rt_section(|| {
            capture_block(&mut slot, &mut gaps, &block, 100 * ms, 8);
            capture_block(&mut slot, &mut gaps, &block, 110 * ms, 8);
            capture_block(&mut slot, &mut gaps, &block, 130 * ms, 8); // 10 ms missing
        });
        assert_eq!((m.packets(), m.frames()), (3, 1_440));
        assert_eq!(m.counters().discontinuities, 1);
        let mut out = vec![0f32; 480 * 2];
        assert_eq!(cons.pop(&mut out), 960);
        assert_eq!(out[5], 5.0 / 2_048.0);
    }

    #[test]
    fn render_block_hands_over_and_runs_without_allocation() {
        use crate::processor::rt_section;
        use crate::ring::render_ring;
        let f = DeviceFormat {
            sample_rate_hz: 44_100,
            channels: 1,
            sample_format: SampleFormat::F32,
        };
        let m = Arc::new(StreamMetrics::new(10_000));
        let (mut prod, cons) = render_ring(&f, 100).unwrap();
        let wake = Arc::new(CountWake(core::sync::atomic::AtomicU32::new(0)));
        let proc_ = RenderProcessor::new(
            f,
            1_024,
            sv_core::audio::RenderWiring {
                source: Box::new(cons),
                wake: Arc::clone(&wake) as Arc<dyn sv_core::signal::WakeSignal>,
                wake_below_ms: 20,
                reference: None,
            },
            Arc::clone(&m),
        )
        .unwrap();
        let (mut tx, mut slot) = processor_slot();
        let mut out = vec![0x55u8; 441 * 4];
        // Before hand-over the buffer is left untouched (cpal pre-fills silence).
        rt_section(|| render_block(&mut slot, &mut out, 0));
        assert!(out.iter().all(|b| *b == 0x55));
        assert!(tx.push(proc_).is_ok());
        assert_eq!(prod.push_interleaved(&[0.25; 441]), 0); // nothing dropped
        // Variable callback sizes: 441 then 2 000 frames (> scratch: processed in chunks).
        rt_section(|| render_block(&mut slot, &mut out, 1));
        assert_eq!(f32::from_le_bytes([out[0], out[1], out[2], out[3]]), 0.25);
        let mut big = vec![0u8; 2_000 * 4];
        rt_section(|| render_block(&mut slot, &mut big, 2));
        assert_eq!(m.frames(), 2_441);
        assert_eq!(m.counters().underruns, 1); // armed, then short
        assert!(wake.0.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn native_format_mapping() {
        assert_eq!(
            NativeSampleFormat::F32.to_sample_format(),
            Some(SampleFormat::F32)
        );
        assert_eq!(
            NativeSampleFormat::I16.to_sample_format(),
            Some(SampleFormat::I16)
        );
        assert_eq!(
            NativeSampleFormat::I32.to_sample_format(),
            Some(SampleFormat::I32)
        );
        assert_eq!(NativeSampleFormat::Other.to_sample_format(), None);
        assert_eq!(CpalErrorClass::DeviceBusy.code(), 0x8C0A_0001_u32 as i32);
    }
}
