//! CoreAudio (cpal) backend tests — macOS only (T015-A).
//!
//! - `coreaudio_list_and_probe_without_opening`: safe everywhere (opens no stream).
//! - `coreaudio_smoke_default_output` / `coreaudio_smoke_default_input`: open the system
//!   default device for ~200 ms. They are **skipped** (return early with a printed `SKIP` note,
//!   not failed) when there is no such device or opening is refused — the macOS CI runner often
//!   has no audio device and never has microphone permission. Zero callbacks in 200 ms is only
//!   a printed note unless `SV_T015_REQUIRE_CALLBACKS=1` (set it on a real Mac).
//! - `#[ignore]` tests need a real device and are run by hand:
//!   ```text
//!   SV_T015_REQUIRE_CALLBACKS=1 cargo test -p sv-audio-io --test coreaudio_device -- --nocapture --test-threads=1
//!   SV_T015_SECS=600 cargo test -p sv-audio-io --test coreaudio_device -- --ignored --nocapture --test-threads=1
//!   ```
//!   In debug builds this binary uses `AllocDisabler`: one allocation inside the backend's RT
//!   section of the data callback aborts the process. Microphone data is not written anywhere;
//!   device names and ids are not printed.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sv_audio_io::cpal_backend::CpalBackend;
use sv_audio_io::ring::{
    CapturePolicy, DEFAULT_CAPTURE_RING_MS, DEFAULT_RENDER_RING_MS, capture_ring, render_ring,
};
use sv_audio_io::stream::FormatProbe;
use sv_audio_io::wake::ThreadWake;
use sv_core::audio::{
    AudioBackend, AudioStream, CaptureWiring, DeviceId, DeviceSelector, Direction, RenderWiring,
    StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::signal::WakeSignal;

#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn require_callbacks() -> bool {
    std::env::var_os("SV_T015_REQUIRE_CALLBACKS").is_some_and(|v| v == "1")
}

fn secs() -> u64 {
    std::env::var("SV_T015_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10)
}

#[test]
fn coreaudio_list_and_probe_without_opening() {
    let backend = CpalBackend::default();
    for dir in [Direction::Capture, Direction::Render] {
        let devices = backend.list_devices(dir).expect("listing must not fail");
        println!("{dir:?}: {} device(s)", devices.len());
        assert!(devices.iter().filter(|d| d.is_default).count() <= 1);
        for d in &devices {
            assert_eq!(d.direction, dir);
            assert!(!d.id.expose().is_empty());
            let dbg = format!("{d:?}");
            assert!(dbg.contains("REDACTED"), "id/name must be redacted: {dbg}");
        }
        match backend.mix_format(dir, &DeviceSelector::Default) {
            Ok(f) => {
                assert!(f.validate().is_ok(), "{f:?}");
                println!("{dir:?} default format: {f:?}");
                // Every listed device resolves by id to a valid format (or a clean error).
                for d in &devices {
                    let r = backend.mix_format(dir, &DeviceSelector::Id(d.id.clone()));
                    if let Ok(f) = r {
                        assert!(f.validate().is_ok(), "{f:?}");
                    }
                }
            }
            Err(e) => println!("SKIP {dir:?} default format: {e}"),
        }
        // Unknown ids are a clean NotFound, never a panic or another device.
        for bad in ["", "no-such-device-uid", "{0.0.1.00000000}.{00000000-0000}"] {
            assert_eq!(
                backend.mix_format(dir, &DeviceSelector::Id(DeviceId::new(bad.to_owned()))),
                Err(AudioError::DeviceNotFound),
                "{bad:?}"
            );
        }
    }
}

#[test]
fn coreaudio_smoke_default_output() {
    let mut backend = CpalBackend::default();
    let opts = StreamOptions::default();
    let Ok(rf) = backend.mix_format(Direction::Render, &opts.device) else {
        println!("SKIP: no default output device");
        return;
    };
    let (mut rp, rc) = render_ring(&rf, DEFAULT_RENDER_RING_MS).unwrap();
    let wake = Arc::new(ThreadWake::for_current_thread());
    let mut ren = match backend.open_render(
        &opts,
        RenderWiring {
            source: Box::new(rc),
            wake: Arc::clone(&wake) as Arc<dyn WakeSignal>,
            wake_below_ms: 20,
            reference: None,
        },
    ) {
        Ok(s) => s,
        Err(e) => {
            println!("SKIP: opening the default output was refused: {e}");
            return;
        }
    };
    assert_eq!(ren.format(), rf);
    assert_eq!(ren.direction(), Direction::Render);
    let silence = vec![0f32; rf.interleaved_samples_for_ms(10)];
    let target = rf.interleaved_samples_for_ms(30);
    let end = Instant::now() + Duration::from_millis(200);
    while Instant::now() < end {
        wake.wait(Duration::from_millis(5));
        while rp.level() < target {
            rp.push_interleaved(&silence);
        }
    }
    let c = ren.counters();
    println!("render format={rf:?} counters={c:?}");
    let stopped = ren.stop();
    if c.callbacks == 0 {
        assert!(!require_callbacks(), "no render callbacks in 200 ms");
        println!("NOTE: no render callbacks in 200 ms (stop: {stopped:?})");
        return;
    }
    assert_eq!(stopped, Ok(()));
    assert_eq!(ren.stop(), Err(AudioError::StreamStopped));
}

#[test]
fn coreaudio_smoke_default_input() {
    let mut backend = CpalBackend::default();
    let opts = StreamOptions::default();
    let Ok(cf) = backend.mix_format(Direction::Capture, &opts.device) else {
        println!("SKIP: no default input device");
        return;
    };
    let (cp, mut cc) =
        capture_ring(&cf, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default()).unwrap();
    let mut cap = match backend.open_capture(&opts, CaptureWiring { sink: Box::new(cp) }) {
        Ok(s) => s,
        Err(e) => {
            println!("SKIP: opening the default input was refused: {e}");
            return;
        }
    };
    assert_eq!(cap.format(), cf);
    assert_eq!(cap.direction(), Direction::Capture);
    // Drain only; the samples are discarded (nothing is recorded).
    let mut sink = vec![0f32; cf.interleaved_samples_for_ms(100)];
    let end = Instant::now() + Duration::from_millis(200);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
        cc.discard_stale();
        while cc.pop(&mut sink) > 0 {}
    }
    let c = cap.counters();
    println!("capture format={cf:?} counters={c:?}");
    let stopped = cap.stop();
    if c.callbacks == 0 {
        assert!(!require_callbacks(), "no capture callbacks in 200 ms");
        println!("NOTE: no capture callbacks in 200 ms (stop: {stopped:?})");
        return;
    }
    assert_eq!(stopped, Ok(()));
}

/// Default microphone + speakers/headphones for `SV_T015_SECS` seconds (default 10): capture
/// is drained, render is fed silence (RX simulation, driven by the wake). On an idle Mac,
/// underruns/overruns/discontinuities should be 0; the histogram is printed.
#[test]
#[ignore = "needs a real audio device and microphone permission (manual)"]
fn coreaudio_duplex_soak() {
    let backend = CpalBackend::default();
    let opts = StreamOptions::default();
    let cf = backend
        .mix_format(Direction::Capture, &opts.device)
        .unwrap();
    let rf = backend.mix_format(Direction::Render, &opts.device).unwrap();
    println!("capture format={cf:?}\nrender format={rf:?}");
    let (cp, mut cc) =
        capture_ring(&cf, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default()).unwrap();
    let (mut rp, rc) = render_ring(&rf, DEFAULT_RENDER_RING_MS).unwrap();
    let wake = Arc::new(ThreadWake::for_current_thread());
    let mut cap = backend
        .open_capture_stream(&opts, CaptureWiring { sink: Box::new(cp) })
        .unwrap();
    let mut ren = backend
        .open_render_stream(
            &opts,
            RenderWiring {
                source: Box::new(rc),
                wake: Arc::clone(&wake) as Arc<dyn WakeSignal>,
                wake_below_ms: 20,
                reference: None,
            },
        )
        .unwrap();
    let target = rf.interleaved_samples_for_ms(30);
    let silence = vec![0f32; rf.interleaved_samples_for_ms(10)];
    let mut sink = vec![0f32; cf.interleaved_samples_for_ms(100)];
    let end = Instant::now() + Duration::from_secs(secs());
    while Instant::now() < end {
        wake.wait(Duration::from_millis(5));
        while rp.level() < target {
            rp.push_interleaved(&silence);
        }
        cc.discard_stale();
        while cc.pop(&mut sink) > 0 {}
        assert!(
            cap.is_running() && ren.is_running(),
            "a stream ended unexpectedly"
        );
    }
    let (ck, rk) = (cap.counters(), ren.counters());
    println!(
        "capture: {ck:?} timeouts={} errors={:?} hist={:?}",
        cap.metrics().event_timeouts(),
        cap.metrics().device_errors(),
        cap.histogram()
    );
    println!(
        "render:  {rk:?} timeouts={} errors={:?} hist={:?}",
        ren.metrics().event_timeouts(),
        ren.metrics().device_errors(),
        ren.histogram()
    );
    cap.stop().unwrap();
    ren.stop().unwrap();
    assert!(ck.callbacks > 0 && rk.callbacks > 0);
    assert_eq!(ck.overrun_samples, 0);
    assert_eq!(rk.underruns, 0);
}

/// Manual device-loss check: make a removable device (USB headset, AirPods) the default output,
/// run, then unplug it (or switch it off) within `SV_T015_SECS` seconds. The device is opened
/// **by id** (an explicit choice in settings): it must end by itself with `DeviceLost` and the
/// hook must fire once. (With `DeviceSelector::Default` CoreAudio's default-output unit follows
/// the new system default instead; that is counted as a device error and the stream goes on.)
#[test]
#[ignore = "needs a removable audio device and a human (manual)"]
fn coreaudio_unplug_ends_with_device_lost() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let fired = Arc::new(AtomicU32::new(0));
    let f = Arc::clone(&fired);
    let backend = CpalBackend::new(sv_audio_io::cpal_backend::CpalConfig {
        on_stream_lost: Some(Arc::new(move |_dir, e| {
            assert_eq!(e, AudioError::DeviceLost);
            f.fetch_add(1, Ordering::Relaxed);
        })),
        ..sv_audio_io::cpal_backend::CpalConfig::default()
    });
    let dev = backend
        .list_devices(Direction::Render)
        .unwrap()
        .into_iter()
        .find(|d| d.is_default)
        .expect("a default output device");
    let opts = StreamOptions {
        device: DeviceSelector::Id(dev.id),
        ..StreamOptions::default()
    };
    let rf = backend.mix_format(Direction::Render, &opts.device).unwrap();
    let (_rp, rc) = render_ring(&rf, DEFAULT_RENDER_RING_MS).unwrap();
    let wake = Arc::new(ThreadWake::for_current_thread());
    let mut ren = backend
        .open_render_stream(
            &opts,
            RenderWiring {
                source: Box::new(rc),
                wake: wake as Arc<dyn WakeSignal>,
                wake_below_ms: 20,
                reference: None,
            },
        )
        .unwrap();
    println!("unplug the output device now ({} s)", secs());
    let end = Instant::now() + Duration::from_secs(secs());
    while Instant::now() < end && ren.is_running() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = ren.stop();
    println!("stop: {r:?} hook fired: {}", fired.load(Ordering::Relaxed));
    assert_eq!(r, Err(AudioError::DeviceLost));
    assert_eq!(fired.load(Ordering::Relaxed), 1);
}
