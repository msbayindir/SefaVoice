//! macOS CoreAudio backend through `cpal` 0.18.2 (T015-A, ADR-011). Compiled on macOS only;
//! every decision that does not need a device is in [`crate::cpal_policy`] (tested on all OSes).
//!
//! **Thread model** (same shape as the WASAPI and fake backends): each stream has an owner
//! thread that resolves the device, negotiates the format, builds the `cpal::Stream`, starts
//! it, then waits on a stop flag. The `cpal::Stream` never leaves that thread; the caller gets
//! a [`ThreadStream`] (stop flag + `JoinHandle`), so `AudioStream: Send` holds without any
//! `unsafe impl Send`. The owner thread drops the stream on stop, on a fatal device error
//! delivered by cpal's error callback, or when callbacks stall (see [`StallWatch`]).
//!
//! **Format** (ADR-011): the device's own default rate and channel count, interleaved `f32`
//! when offered ([`choose_format`]). The engine resamples to/from 48 kHz.
//!
//! What we guarantee: we never *ask* for a sample rate or channel count other than the ones
//! the device reports as its current default, so cpal's rate-change fallback
//! (`set_sample_rate`, `kAudioDevicePropertyNominalSampleRate`) only writes when the rate
//! differs, and with our request it does not differ.
//!
//! What we do NOT guarantee (read in cpal 0.18.2 `host/coreaudio/macos/device.rs` and
//! coreaudio-rs 0.14.2 `audio_unit/macos_helpers.rs`): before building either stream,
//! `build_input_stream_raw` / `build_output_stream_raw` call cpal's `set_physical_format`. It
//! looks through the device's supported *physical* formats for the first linear-PCM entry with
//! the requested number kind and bit depth (for us: 32-bit float), at least the requested
//! channel count, and a rate equal to or range-covering the requested one; if one exists,
//! `set_device_physical_stream_format` writes `kAudioStreamPropertyPhysicalFormat` (skipped
//! only when the current physical format is already equal). So the hardware's physical format
//! — bit depth / integer-vs-float and, for an entry matched through its rate range, possibly
//! the entry's own nominal rate — **may be changed** by opening a stream, and the change
//! persists for other apps. Whether this actually happens on the built-in M1 devices, USB
//! interfaces or AirPods is DOĞRULANMADI (UNVERIFIED): check by hand in Audio MIDI Setup
//! (format shown for the device before and after a call). The cpal call is unconditional; this
//! module cannot skip it. Buffer: a fixed size close to `period_ms`, clamped into
//! the device's range ([`choose_buffer`]); if the device refuses it, the stream is rebuilt with
//! the device default. Variable callback sizes are handled (processors work in chunks).
//!
//! **Real-time path** (the cpal data callbacks run on the CoreAudio I/O thread): only
//! [`CaptureProcessor::on_packet`] / [`RenderProcessor::render`] (format conversion, SPSC ring,
//! the one allowed non-blocking wake per period), integer gap detection, a `MonotonicClock`
//! read (user-space `mach_absolute_time`) and relaxed atomics — inside [`rt_section`]
//! (`assert_no_alloc` in debug builds). The processor is handed to the callback through a
//! capacity-1 `rtrb` ring after the stream is built, so a build failure does not consume it and
//! the callback never locks. Not covered by `rt_section`: cpal's own per-callback wrapper and
//! `coreaudio-rs`' input glue (see the T015-A report: it may re-size its input buffer if the
//! callback size changes).
//!
//! **Errors:** the error callback runs on cpal's listener threads (not the I/O thread). Device
//! gone / stream invalidated / permission denied → the owner thread ends the stream with
//! [`AudioError::DeviceLost`] (or `Backend(E_ACCESSDENIED)`), exactly what the WASAPI backend's
//! stream thread returns, and calls [`CpalConfig::on_stream_lost`] if set. Overload (xrun) →
//! capture discontinuity / render underrun counters. Rerouting of the default output → device
//! error counter, stream continues.
//!
//! **Capture timestamps:** `CaptureInfo::qpc_position_100ns` is 0 (unknown), matching the
//! engine's `CaptureTimebase::Unknown` default off Windows; no QPC value is faked.
//!
//! Nothing is recorded or written to disk. Device ids (CoreAudio device UID, from
//! `kAudioDevicePropertyDeviceUID` via `cpal::DeviceTrait::id`) and names are never logged.

#![cfg(target_os = "macos")]

use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use sv_core::audio::{
    AudioBackend, AudioStream, CaptureWiring, DeviceFormat, DeviceId, DeviceInfo, DeviceSelector,
    Direction, RenderWiring, SampleFormat, StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::redact::Redacted;

use crate::convert::bytes_per_frame;
use crate::cpal_policy::{
    BufferRange, BufferRequest, CPAL_E_FAIL, CPAL_E_OPEN_TIMEOUT, CpalErrorClass, GapDetector,
    NativeDefault, NativeRange, NativeSampleFormat, StallPolicy, StallVerdict, StallWatch,
    StreamErrorState, capture_block, choose_buffer, choose_format, deadline_us,
    name_suggests_bluetooth, open_error, pick_by_uid, processor_slot, render_block, scratch_frames,
    valid_device_uid,
};
use crate::processor::{
    CaptureProcessor, MonotonicClock, RenderProcessor, RtClock, elapsed_us, rt_section,
};
use crate::stats::StreamMetrics;
use crate::stream::{FormatProbe, StreamThreadResult, ThreadStream};
use crate::supervisor::HR_WAIT_TIMEOUT;

/// Called on the stream's owner thread (not real-time) when a stream ends by itself with an
/// error (device unplugged, stream invalidated, stalled, permission revoked). Never called for
/// a requested stop. Carries no device id or name.
pub type StreamLostHook = Arc<dyn Fn(Direction, AudioError) + Send + Sync>;

/// Backend settings.
#[derive(Clone)]
pub struct CpalConfig {
    /// Time the owner thread has to open and start the stream.
    pub open_timeout: Duration,
    /// Stall limits (widened automatically for long buffers).
    pub stall: StallPolicy,
    /// Owner-thread poll interval: bounds the stop latency (also woken on fatal errors).
    pub poll_interval: Duration,
    /// Optional notification when a stream is lost (see [`StreamLostHook`]).
    pub on_stream_lost: Option<StreamLostHook>,
}

impl core::fmt::Debug for CpalConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CpalConfig")
            .field("open_timeout", &self.open_timeout)
            .field("stall", &self.stall)
            .field("poll_interval", &self.poll_interval)
            .field("on_stream_lost", &self.on_stream_lost.is_some())
            .finish()
    }
}

impl Default for CpalConfig {
    fn default() -> Self {
        Self {
            // Opening a Bluetooth microphone switches the headset profile (UNVERIFIED duration).
            open_timeout: Duration::from_secs(5),
            stall: StallPolicy::default(),
            poll_interval: Duration::from_millis(20),
            on_stream_lost: None,
        }
    }
}

/// CoreAudio `AudioBackend` (via cpal). `CpalBackend::default()` is the contract for the app.
#[derive(Debug, Clone, Default)]
pub struct CpalBackend {
    config: CpalConfig,
}

impl CpalBackend {
    /// Backend with the given settings.
    pub fn new(config: CpalConfig) -> Self {
        Self { config }
    }

    /// Opens a capture stream; returns the concrete handle (histogram/counter access).
    pub fn open_capture_stream(
        &self,
        options: &StreamOptions,
        wiring: CaptureWiring,
    ) -> Result<ThreadStream, AudioError> {
        spawn_stream(&self.config, options, Wiring::Capture(wiring))
    }

    /// Opens a render stream; returns the concrete handle.
    pub fn open_render_stream(
        &self,
        options: &StreamOptions,
        wiring: RenderWiring,
    ) -> Result<ThreadStream, AudioError> {
        spawn_stream(&self.config, options, Wiring::Render(wiring))
    }
}

impl AudioBackend for CpalBackend {
    fn list_devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
        list_devices_inner(direction)
    }

    fn open_capture(
        &mut self,
        options: &StreamOptions,
        wiring: CaptureWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        Ok(Box::new(self.open_capture_stream(options, wiring)?))
    }

    fn open_render(
        &mut self,
        options: &StreamOptions,
        wiring: RenderWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        Ok(Box::new(self.open_render_stream(options, wiring)?))
    }
}

impl FormatProbe for CpalBackend {
    fn mix_format(
        &self,
        direction: Direction,
        device: &DeviceSelector,
    ) -> Result<DeviceFormat, AudioError> {
        let host = host()?;
        let dev = resolve_device(&host, direction, device)?;
        negotiate(&dev, direction).map(|(format, _)| format)
    }
}

// ---------------------------------------------------------------------------
// cpal ↔ policy mapping
// ---------------------------------------------------------------------------

fn class_of(kind: cpal::ErrorKind) -> CpalErrorClass {
    use cpal::ErrorKind as K;
    match kind {
        K::DeviceBusy => CpalErrorClass::DeviceBusy,
        K::DeviceChanged => CpalErrorClass::DeviceChanged,
        K::DeviceNotAvailable => CpalErrorClass::DeviceNotAvailable,
        K::HostUnavailable => CpalErrorClass::HostUnavailable,
        K::InvalidInput => CpalErrorClass::InvalidInput,
        K::PermissionDenied => CpalErrorClass::PermissionDenied,
        K::RealtimeDenied => CpalErrorClass::RealtimeDenied,
        K::ResourceExhausted => CpalErrorClass::ResourceExhausted,
        K::StreamInvalidated => CpalErrorClass::StreamInvalidated,
        K::UnsupportedConfig => CpalErrorClass::UnsupportedConfig,
        K::UnsupportedOperation => CpalErrorClass::UnsupportedOperation,
        K::Xrun => CpalErrorClass::Xrun,
        K::BackendError => CpalErrorClass::BackendError,
        // `Other` and kinds added to cpal later (`ErrorKind` is non_exhaustive).
        _ => CpalErrorClass::Other,
    }
}

/// cpal error at open time → `AudioError`. The cpal message is not kept (not logged).
fn map_open(e: &cpal::Error) -> AudioError {
    open_error(class_of(e.kind()))
}

fn native_format(f: cpal::SampleFormat) -> NativeSampleFormat {
    match f {
        cpal::SampleFormat::F32 => NativeSampleFormat::F32,
        cpal::SampleFormat::I16 => NativeSampleFormat::I16,
        cpal::SampleFormat::I32 => NativeSampleFormat::I32,
        _ => NativeSampleFormat::Other,
    }
}

fn cpal_format(f: SampleFormat) -> Result<cpal::SampleFormat, AudioError> {
    match f {
        SampleFormat::F32 => Ok(cpal::SampleFormat::F32),
        SampleFormat::I16 => Ok(cpal::SampleFormat::I16),
        SampleFormat::I32 => Ok(cpal::SampleFormat::I32),
        // `choose_format` never yields 24-bit formats for cpal.
        SampleFormat::I24Packed | SampleFormat::I24In32 => Err(AudioError::FormatUnsupported),
    }
}

fn buffer_range(b: &cpal::SupportedBufferSize) -> BufferRange {
    match *b {
        cpal::SupportedBufferSize::Range { min, max } => Some((min, max)),
        cpal::SupportedBufferSize::Unknown => None,
    }
}

fn native_range(r: &cpal::SupportedStreamConfigRange) -> NativeRange {
    NativeRange {
        channels: r.channels(),
        min_rate_hz: r.min_sample_rate(),
        max_rate_hz: r.max_sample_rate(),
        format: native_format(r.sample_format()),
    }
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

fn host() -> Result<cpal::Host, AudioError> {
    cpal::host_from_id(cpal::HostId::CoreAudio).map_err(|e| map_open(&e))
}

fn supports(dev: &cpal::Device, direction: Direction) -> bool {
    match direction {
        Direction::Capture => dev.supports_input(),
        Direction::Render => dev.supports_output(),
    }
}

/// System default device for the direction (macOS has no separate communications role).
fn default_device(host: &cpal::Host, direction: Direction) -> Option<cpal::Device> {
    match direction {
        Direction::Capture => host.default_input_device(),
        Direction::Render => host.default_output_device(),
    }
}

/// CoreAudio device UID of `dev`, if readable.
fn uid_of(dev: &cpal::Device) -> Option<String> {
    dev.id().ok().map(|id| id.id().to_owned())
}

fn resolve_device(
    host: &cpal::Host,
    direction: Direction,
    selector: &DeviceSelector,
) -> Result<cpal::Device, AudioError> {
    match selector {
        DeviceSelector::Default | DeviceSelector::Communications => {
            let dev = default_device(host, direction).ok_or(AudioError::DeviceNotFound)?;
            // A default "input" without input streams (e.g. a Mac without a microphone) must
            // not be opened: cpal would build a loopback of the system output instead.
            if supports(&dev, direction) {
                Ok(dev)
            } else {
                Err(AudioError::DeviceNotFound)
            }
        }
        DeviceSelector::Id(id) => {
            let uid = id.expose();
            if !valid_device_uid(uid) {
                return Err(AudioError::DeviceNotFound);
            }
            let devices = host.devices().map_err(|e| map_open(&e))?;
            pick_by_uid(
                devices.map(|d| {
                    let id = uid_of(&d);
                    let has = id.as_deref() == Some(uid) && supports(&d, direction);
                    (id, has, d)
                }),
                uid,
            )
        }
    }
}

fn list_devices_inner(direction: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
    let host = host()?;
    // No default device (e.g. CI runner without audio): `is_default` is false everywhere.
    let default_uid = default_device(&host, direction).and_then(|d| uid_of(&d));
    let devices = host.devices().map_err(|e| map_open(&e))?;
    let mut out = Vec::new();
    for dev in devices {
        if !supports(&dev, direction) {
            continue;
        }
        let Some(uid) = uid_of(&dev).filter(|u| valid_device_uid(u)) else {
            continue;
        };
        let desc = dev.description().ok();
        let name = desc
            .as_ref()
            .map(|d| d.name().to_owned())
            .unwrap_or_default();
        let likely_bluetooth = desc
            .as_ref()
            .is_some_and(|d| d.interface_type() == cpal::InterfaceType::Bluetooth)
            || name_suggests_bluetooth(&name);
        out.push(DeviceInfo {
            is_default: default_uid.as_deref() == Some(uid.as_str()),
            id: DeviceId::new(uid),
            name: Redacted::new(name),
            direction,
            likely_bluetooth,
        });
    }
    Ok(out)
}

/// Device default config → the stream format (and the native default for buffer limits).
fn negotiate(
    dev: &cpal::Device,
    direction: Direction,
) -> Result<(DeviceFormat, NativeDefault), AudioError> {
    let def = match direction {
        Direction::Capture => dev.default_input_config(),
        Direction::Render => dev.default_output_config(),
    }
    .map_err(|e| map_open(&e))?;
    let native = NativeDefault {
        sample_rate_hz: def.sample_rate(),
        channels: def.channels(),
        format: native_format(def.sample_format()),
        buffer: buffer_range(def.buffer_size()),
    };
    let ranges: Vec<NativeRange> = match direction {
        Direction::Capture => dev
            .supported_input_configs()
            .map(|it| it.map(|r| native_range(&r)).collect()),
        Direction::Render => dev
            .supported_output_configs()
            .map(|it| it.map(|r| native_range(&r)).collect()),
    }
    .unwrap_or_default();
    let format = choose_format(&native, &ranges)?;
    Ok((format, native))
}

// ---------------------------------------------------------------------------
// Stream owner thread
// ---------------------------------------------------------------------------

enum Wiring {
    Capture(CaptureWiring),
    Render(RenderWiring),
}

impl Wiring {
    const fn direction(&self) -> Direction {
        match self {
            Self::Capture(_) => Direction::Capture,
            Self::Render(_) => Direction::Render,
        }
    }
}

/// Processor waiting to be handed to the data callback (see module docs).
enum Pending {
    Capture(CaptureProcessor),
    Render(RenderProcessor),
}

/// Producer side of the data callback's [`ProcessorSlot`].
enum Handoff {
    Capture(rtrb::Producer<CaptureProcessor>),
    Render(rtrb::Producer<RenderProcessor>),
}

impl Handoff {
    /// Hands the processor over (before the stream starts). `false` on a direction mismatch
    /// or a full ring (neither can happen by construction).
    fn give(&mut self, pending: Pending) -> bool {
        match (self, pending) {
            (Self::Capture(tx), Pending::Capture(p)) => tx.push(p).is_ok(),
            (Self::Render(tx), Pending::Render(p)) => tx.push(p).is_ok(),
            _ => false,
        }
    }
}

type Ready = SyncSender<Result<(DeviceFormat, Arc<StreamMetrics>), AudioError>>;

fn spawn_stream(
    config: &CpalConfig,
    options: &StreamOptions,
    wiring: Wiring,
) -> Result<ThreadStream, AudioError> {
    let direction = wiring.direction();
    let (tx, rx) = sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = Arc::clone(&stop);
    let config_t = config.clone();
    let options_t = options.clone();
    let name = match direction {
        Direction::Capture => "sv-audio-capture",
        Direction::Render => "sv-audio-render",
    };
    let handle = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || owner_thread(&config_t, &options_t, wiring, &stop_t, &tx))
        .map_err(|_| AudioError::Backend(CPAL_E_FAIL))?;
    match rx.recv_timeout(config.open_timeout) {
        Ok(Ok((format, metrics))) => {
            Ok(ThreadStream::new(direction, format, metrics, stop, handle))
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(RecvTimeoutError::Disconnected) => match handle.join() {
            Ok(Err(e)) => Err(e),
            _ => Err(AudioError::Backend(CPAL_E_FAIL)),
        },
        Err(RecvTimeoutError::Timeout) => {
            // Stuck in CoreAudio: ask the thread to stop; do not wait (keep the UI responsive).
            stop.store(true, Ordering::Release);
            tracing::warn!(?direction, "audio stream open timed out");
            Err(AudioError::Backend(CPAL_E_OPEN_TIMEOUT))
        }
    }
}

fn fail(ready: &Ready, e: AudioError) -> StreamThreadResult {
    let _ = ready.try_send(Err(e));
    Err(e)
}

fn owner_thread(
    config: &CpalConfig,
    options: &StreamOptions,
    wiring: Wiring,
    stop: &AtomicBool,
    ready: &Ready,
) -> StreamThreadResult {
    let direction = wiring.direction();
    let mut started = false;
    let result = run_stream(config, options, wiring, stop, ready, &mut started);
    if let Err(e) = result {
        tracing::warn!(?direction, error = %e, "coreaudio stream ended");
        // Only a stream that ran (an open failure already reached the caller) and was not
        // asked to stop is reported as lost.
        if started
            && !stop.load(Ordering::Acquire)
            && let Some(hook) = &config.on_stream_lost
        {
            hook(direction, e);
        }
    }
    result
}

fn run_stream(
    config: &CpalConfig,
    options: &StreamOptions,
    wiring: Wiring,
    stop: &AtomicBool,
    ready: &Ready,
    started: &mut bool,
) -> StreamThreadResult {
    let direction = wiring.direction();
    let host = match host() {
        Ok(h) => h,
        Err(e) => return fail(ready, e),
    };
    let device = match resolve_device(&host, direction, &options.device) {
        Ok(d) => d,
        Err(e) => return fail(ready, e),
    };
    let (format, native) = match negotiate(&device, direction) {
        Ok(x) => x,
        Err(e) => return fail(ready, e),
    };
    let request = match choose_buffer(format.sample_rate_hz, options.period_ms, native.buffer) {
        Ok(r) => r,
        Err(e) => return fail(ready, e),
    };
    let sample_format = match cpal_format(format.sample_format) {
        Ok(f) => f,
        Err(e) => return fail(ready, e),
    };
    let Some(bpf) = bytes_per_frame(&format) else {
        return fail(ready, AudioError::FormatUnsupported);
    };
    let max_frames = scratch_frames(request, native.buffer);
    let deadline = deadline_us(request, format.sample_rate_hz, options.period_ms);
    let metrics = Arc::new(StreamMetrics::new(deadline));
    let pending = match wiring {
        Wiring::Capture(w) => {
            CaptureProcessor::new(format, max_frames, w.sink, Arc::clone(&metrics))
                .map(Pending::Capture)
        }
        Wiring::Render(w) => {
            RenderProcessor::new(format, max_frames, w, Arc::clone(&metrics)).map(Pending::Render)
        }
    };
    let pending = match pending {
        Ok(p) => p,
        Err(e) => return fail(ready, e),
    };
    let shared = Arc::new(StreamErrorState::new(
        direction,
        Arc::clone(&metrics),
        std::thread::current(),
    ));

    // Fixed buffer first; if the device refuses it, the device default.
    let attempts: &[BufferRequest] = match request {
        BufferRequest::Default => &[BufferRequest::Default],
        BufferRequest::Fixed(_) => &[request, BufferRequest::Default],
    };
    let mut last_err = AudioError::Backend(CPAL_E_FAIL);
    let mut built = None;
    for &req in attempts {
        let stream_config = cpal::StreamConfig {
            channels: format.channels,
            sample_rate: format.sample_rate_hz,
            buffer_size: match req {
                BufferRequest::Default => cpal::BufferSize::Default,
                BufferRequest::Fixed(n) => cpal::BufferSize::Fixed(n),
            },
        };
        match build(
            &device,
            direction,
            stream_config,
            sample_format,
            bpf,
            format.sample_rate_hz,
            &metrics,
            &shared,
        ) {
            Ok(b) => {
                built = Some((b, req));
                break;
            }
            Err(e) => last_err = e,
        }
    }
    let Some(((stream, mut handoff), used)) = built else {
        return fail(ready, last_err);
    };
    // Hand the processor to the callback before starting: the ring has room for exactly it.
    if !handoff.give(pending) {
        return fail(ready, AudioError::Backend(CPAL_E_FAIL));
    }
    if stop.load(Ordering::Acquire) {
        // Open timed out on the caller side meanwhile: do not start.
        return Ok(());
    }
    if let Err(e) = stream.play() {
        return fail(ready, map_open(&e));
    }
    let actual_frames = stream.buffer_size().ok();
    tracing::info!(
        ?direction,
        rate = format.sample_rate_hz,
        channels = format.channels,
        sample_format = ?format.sample_format,
        buffer_request = ?used,
        buffer_frames = ?actual_frames,
        deadline_us = deadline,
        "coreaudio stream started"
    );
    let _ = ready.try_send(Ok((format, Arc::clone(&metrics))));
    *started = true;

    let result = watch_loop(config, stop, &shared, &metrics, deadline);
    // Stop the audio unit here, on the owner thread; the stream (and the processor inside the
    // callback) is dropped with it.
    let _ = stream.pause();
    drop(stream);
    result
}

/// Owner-thread loop: stop flag, fatal error from the error callback, stall watch.
fn watch_loop(
    config: &CpalConfig,
    stop: &AtomicBool,
    shared: &StreamErrorState,
    metrics: &StreamMetrics,
    period_us: u32,
) -> StreamThreadResult {
    let origin = Instant::now();
    let now_ms = || u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut watch = StallWatch::new(
        config.stall.for_period_us(period_us),
        metrics.packets(),
        now_ms(),
    );
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Some(e) = shared.fatal() {
            return Err(e);
        }
        match watch.observe(metrics.packets(), now_ms()) {
            StallVerdict::Healthy => {}
            StallVerdict::Quiet { new_timeouts } => {
                for _ in 0..new_timeouts {
                    metrics.add_event_timeout();
                }
            }
            StallVerdict::Lost => {
                metrics.add_device_error(HR_WAIT_TIMEOUT);
                return Err(AudioError::DeviceLost);
            }
        }
        std::thread::park_timeout(config.poll_interval);
    }
}

/// Builds (does not start) the cpal stream. The data callback receives its processor through
/// the returned [`Handoff`].
#[allow(clippy::too_many_arguments)]
fn build(
    device: &cpal::Device,
    direction: Direction,
    stream_config: cpal::StreamConfig,
    sample_format: cpal::SampleFormat,
    bpf: usize,
    rate_hz: u32,
    metrics: &Arc<StreamMetrics>,
    shared: &Arc<StreamErrorState>,
) -> Result<(cpal::Stream, Handoff), AudioError> {
    let err_shared = Arc::clone(shared);
    let on_error = move |e: cpal::Error| err_shared.on_error(class_of(e.kind()));
    let clock = MonotonicClock::new();
    let m = Arc::clone(metrics);
    match direction {
        Direction::Capture => {
            let (tx, mut slot) = processor_slot::<CaptureProcessor>();
            let mut gaps = GapDetector::new(rate_hz);
            device
                .build_input_stream_raw(
                    stream_config,
                    sample_format,
                    move |data: &cpal::Data, info: &cpal::InputCallbackInfo| {
                        let t0 = clock.now_100ns();
                        let start_ns =
                            u64::try_from(info.timestamp().capture.as_nanos()).unwrap_or(u64::MAX);
                        rt_section(|| {
                            capture_block(&mut slot, &mut gaps, data.bytes(), start_ns, bpf);
                        });
                        m.record_callback(elapsed_us(t0, clock.now_100ns()));
                    },
                    on_error,
                    None,
                )
                .map(|s| (s, Handoff::Capture(tx)))
        }
        Direction::Render => {
            let (tx, mut slot) = processor_slot::<RenderProcessor>();
            device
                .build_output_stream_raw(
                    stream_config,
                    sample_format,
                    move |data: &mut cpal::Data, _info: &cpal::OutputCallbackInfo| {
                        let t0 = clock.now_100ns();
                        rt_section(|| render_block(&mut slot, data.bytes_mut(), t0));
                        m.record_callback(elapsed_us(t0, clock.now_100ns()));
                    },
                    on_error,
                    None,
                )
                .map(|s| (s, Handoff::Render(tx)))
        }
    }
    .map_err(|e| map_open(&e))
}
