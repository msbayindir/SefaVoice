//! T011 platform events, end to end without Windows: a fake event source drives
//! `sv_engine::events` (hub → PTT edges / engine events / mailbox / retry) into the
//! deterministic pipeline simulation (sim clock) and into a real `Controller` + pipeline on the
//! fake backend.
//!
//! - PTT timing with the default pre-roll (20 ms) and tail (180 ms); keyboard auto-repeat adds
//!   nothing; a suspend while the key is held closes the gate (the key-up may never arrive).
//! - `PttSink` for `Controller` (the T011 contract: PTT goes through `Controller::set_ptt_gate`,
//!   not `SessionCommand`).
//! - Log canary: at TRACE, nothing in the event path writes a key code, a device id or a
//!   device name (captured `tracing` output + `Debug` of every value that crosses threads).
//!
//! The sim's hot path (`SimCall::step`) runs inside `rt_section`; debug builds install
//! `AllocDisabler` (the hub itself runs outside the section, like on the platform thread).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation
)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use sv_audio_io::events::{
    CoalesceConfig, DeviceCoalescer, DeviceTracker, RawDeviceKind, RawNotification,
};
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::Direction;
use sv_core::engine::EngineEvent;
use sv_core::pipeline::{PipelineCommand, PttConfig};
use sv_engine::controller::Controller;
use sv_engine::events::{
    Binding, EngineEventRetry, EventHub, HotkeyBindings, HubConfig, HubInput, HubOutput,
    MailboxWake, PttSink, TrayCommand, mailbox,
};
use sv_engine::pipeline::{CaptureTimebase, MediaStart, PipelineConfig};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const FRAME: u32 = 960;

/// Records hub decisions (fake app side).
#[derive(Debug, Default)]
struct Rec {
    ptt: Vec<bool>,
    engine: Vec<EngineEvent>,
    mute: u32,
    deafen: u32,
    show: u32,
    quit: u32,
}

impl HubOutput for Rec {
    fn ptt(&mut self, pressed: bool) {
        self.ptt.push(pressed);
    }
    fn toggle_mute(&mut self) {
        self.mute += 1;
    }
    fn toggle_deafen(&mut self) {
        self.deafen += 1;
    }
    fn engine(&mut self, ev: EngineEvent) {
        self.engine.push(ev);
    }
    fn show_window(&mut self) {
        self.show += 1;
    }
    fn quit(&mut self) {
        self.quit += 1;
    }
}

/// Feeds one platform input and forwards new PTT edges to the simulated TX core.
fn feed(hub: &mut EventHub, rec: &mut Rec, sim: &mut SimCall, ev: HubInput, now: Instant) {
    let before = rec.ptt.len();
    hub.input(ev, now, rec);
    for &p in &rec.ptt[before..] {
        sim.tx_cmd(PipelineCommand::PttGate(p));
    }
}

fn ptt_sim() -> SimCall {
    SimCall::new(SimConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        // Default pre-roll 20 ms / tail 180 ms, PTT mode on.
        ptt: PttConfig {
            enabled: true,
            ..PttConfig::default()
        },
        ..SimConfig::default()
    })
}

fn ptt_only() -> HotkeyBindings {
    HotkeyBindings {
        ptt: true,
        mute: false,
        deafen: false,
    }
}

/// Hotkey down at 1.000 s (sim clock), keyboard auto-repeat every 20 ms for 1 s, up at
/// 2.000 s: exactly one press and one release reach the pipeline; the first audio frame is the
/// 20 ms pre-roll, the last is 180 ms after the release; then the silence contract.
#[test]
fn hotkey_ptt_uses_default_preroll_and_tail_and_ignores_auto_repeat() {
    let defaults = PttConfig::default();
    assert_eq!((defaults.preroll_ms, defaults.tail_ms), (20, 180));
    let mut sim = ptt_sim();
    let mut hub = EventHub::new(ptt_only(), HubConfig::default());
    let mut rec = Rec::default();
    // The hub only needs a monotonic clock; it has no timers for hotkeys.
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);

    sim.run_ms(1_000);
    assert!(sim.sent().is_empty(), "audio sent before PTT");
    let press = HubInput::Hotkey {
        binding: Binding::Ptt,
        pressed: true,
    };
    feed(&mut hub, &mut rec, &mut sim, press, at(1_000));
    for i in 1..=50u64 {
        sim.run_ms(20);
        if i < 50 {
            feed(&mut hub, &mut rec, &mut sim, press, at(1_000 + i * 20));
        }
    }
    let release = HubInput::Hotkey {
        binding: Binding::Ptt,
        pressed: false,
    };
    feed(&mut hub, &mut rec, &mut sim, release, at(2_000));
    // A stray second key-up (e.g. from the LL hook and Raw Input both) adds nothing.
    feed(&mut hub, &mut rec, &mut sim, release, at(2_001));
    sim.run_ms(1_000);

    assert_eq!(rec.ptt, vec![true, false], "PTT edges");
    let sent = sim.sent();
    let audio: Vec<_> = sent.iter().filter(|p| !p.silence).collect();
    let press_ts = 48_000u32;
    let release_ts = 96_000u32;
    assert_eq!(audio[0].ts, press_ts - FRAME, "20 ms pre-roll = one frame");
    assert_eq!(audio[1].ts, press_ts);
    for w in audio.windows(2) {
        assert_eq!(w[1].ts, w[0].ts.wrapping_add(FRAME), "gap inside the burst");
    }
    assert_eq!(sim.metrics.snapshot().tx_preroll_frames, 1);
    let tail = audio.iter().filter(|p| p.ts >= release_ts).count();
    assert_eq!(tail, 9, "180 ms tail = nine frames");
    let last = audio.last().unwrap();
    assert_eq!(last.ts, release_ts + 8 * FRAME);
    assert!(
        sent.iter().any(|p| p.silence && p.ts > last.ts),
        "silence contract after the tail"
    );
}

/// The key is held when the system suspends: the hub closes the gate itself (the key-up is
/// lost across sleep), the engine gets `Suspending`; after resume nothing reopens the gate until
/// a new key-down.
#[test]
fn suspend_while_ptt_held_closes_gate_and_resume_does_not_reopen_it() {
    let mut sim = ptt_sim();
    let mut hub = EventHub::new(ptt_only(), HubConfig::default());
    let mut rec = Rec::default();
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);

    sim.run_ms(500);
    let press = HubInput::Hotkey {
        binding: Binding::Ptt,
        pressed: true,
    };
    feed(&mut hub, &mut rec, &mut sim, press, at(500));
    sim.run_ms(500);
    feed(
        &mut hub,
        &mut rec,
        &mut sim,
        HubInput::Suspending,
        at(1_000),
    );
    // Windows often reports suspend twice (APM + modern standby path).
    feed(
        &mut hub,
        &mut rec,
        &mut sim,
        HubInput::Suspending,
        at(1_001),
    );
    sim.run_ms(1_000);
    feed(&mut hub, &mut rec, &mut sim, HubInput::Resumed, at(2_000));
    feed(&mut hub, &mut rec, &mut sim, HubInput::Resumed, at(2_050));
    sim.run_ms(1_000);

    assert_eq!(rec.ptt, vec![true, false]);
    assert_eq!(
        rec.engine,
        vec![EngineEvent::Suspending, EngineEvent::ResumedFromSleep]
    );
    let sent = sim.sent();
    let audio: Vec<_> = sent.iter().filter(|p| !p.silence).collect();
    let suspend_ts = 48_000u32;
    let after = audio.iter().filter(|p| p.ts >= suspend_ts).count();
    assert_eq!(after, 9, "only the 180 ms tail after the forced release");
    assert!(
        audio.iter().all(|p| p.ts < suspend_ts + 9 * FRAME),
        "audio after the tail (gate reopened?)"
    );
}

/// H1 (fail closed), end to end into the TX core: every way of losing input while PTT is held
/// (elevated foreground, desktop switch / lock / PTT watchdog = `InputLost`, failed hotkey
/// registration) closes the gate — only the 180 ms tail follows. Inputs that do not lose the key
/// (leaving an elevated window, tray present, a still-held watchdog check = no input at all)
/// never release it: audio continues while held.
#[test]
fn every_input_loss_closes_the_gate_and_nothing_else_does() {
    let press = HubInput::Hotkey {
        binding: Binding::Ptt,
        pressed: true,
    };
    for loss in [
        HubInput::ElevatedForeground(true),
        HubInput::InputLost,
        HubInput::HotkeyRegistration { ok: false },
    ] {
        let mut sim = ptt_sim();
        let mut hub = EventHub::new(ptt_only(), HubConfig::default());
        let mut rec = Rec::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        sim.run_ms(500);
        feed(&mut hub, &mut rec, &mut sim, press, at(500));
        sim.run_ms(500);
        feed(&mut hub, &mut rec, &mut sim, loss, at(1_000));
        // A second report of the same loss adds no edge.
        feed(&mut hub, &mut rec, &mut sim, loss, at(1_001));
        sim.run_ms(1_000);
        assert_eq!(rec.ptt, vec![true, false], "{loss:?}");
        let sent = sim.sent();
        let audio: Vec<_> = sent.iter().filter(|p| !p.silence).collect();
        let loss_ts = 48_000u32;
        assert_eq!(
            audio.iter().filter(|p| p.ts >= loss_ts).count(),
            9,
            "{loss:?}: only the tail after the forced release"
        );
    }

    // Held, and nothing is lost: no spurious release, audio continues for the whole second.
    let mut sim = ptt_sim();
    let mut hub = EventHub::new(ptt_only(), HubConfig::default());
    let mut rec = Rec::default();
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);
    sim.run_ms(500);
    feed(&mut hub, &mut rec, &mut sim, press, at(500));
    for (i, ev) in [
        HubInput::ElevatedForeground(false),
        HubInput::TrayAvailable(true),
        HubInput::HotkeyRegistration { ok: true },
        press, // auto-repeat
    ]
    .into_iter()
    .enumerate()
    {
        sim.run_ms(200);
        feed(&mut hub, &mut rec, &mut sim, ev, at(700 + 200 * i as u64));
    }
    sim.run_ms(700);
    assert_eq!(rec.ptt, vec![true], "no spurious release edge");
    let audio = sim.sent().iter().filter(|p| !p.silence).count();
    assert!(audio >= 74, "gate closed while held: {audio} frames");
}

/// Mute/deafen/tray/show do not touch the PTT gate; quit releases a held key first.
#[test]
fn toggles_and_tray_never_open_the_gate() {
    let mut sim = ptt_sim();
    let mut hub = EventHub::new(
        HotkeyBindings {
            ptt: true,
            mute: true,
            deafen: true,
        },
        HubConfig::default(),
    );
    let mut rec = Rec::default();
    let t0 = Instant::now();
    for (i, ev) in [
        HubInput::Hotkey {
            binding: Binding::Mute,
            pressed: true,
        },
        HubInput::Hotkey {
            binding: Binding::Mute,
            pressed: false,
        },
        HubInput::Hotkey {
            binding: Binding::Deafen,
            pressed: true,
        },
        HubInput::Tray(TrayCommand::ToggleMute),
        HubInput::Tray(TrayCommand::Show),
        HubInput::ShowRequested,
        HubInput::InputLost,
    ]
    .into_iter()
    .enumerate()
    {
        feed(
            &mut hub,
            &mut rec,
            &mut sim,
            ev,
            t0 + Duration::from_millis(i as u64),
        );
        sim.run_ms(10);
    }
    sim.run_ms(500);
    assert!(rec.ptt.is_empty());
    assert_eq!((rec.mute, rec.deafen, rec.show), (2, 1, 2));
    assert!(sim.sent().iter().all(|p| p.silence), "audio without PTT");

    feed(
        &mut hub,
        &mut rec,
        &mut sim,
        HubInput::Hotkey {
            binding: Binding::Ptt,
            pressed: true,
        },
        t0 + Duration::from_secs(1),
    );
    feed(
        &mut hub,
        &mut rec,
        &mut sim,
        HubInput::Tray(TrayCommand::Quit),
        t0 + Duration::from_secs(2),
    );
    assert_eq!(rec.ptt, vec![true, false]);
    assert_eq!(rec.quit, 1);
}

/// `PttSink` on a real `Controller` + pipeline (fake backend, real threads): hub edges open and
/// close the TX gate (`applied.ptt_pressed` is published by the TX thread).
#[test]
fn controller_ptt_sink_follows_hub_edges() {
    let mut backend = FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    let mut c = Controller::new();
    c.set_ptt_config(PttConfig {
        enabled: true,
        ..PttConfig::default()
    })
    .unwrap();
    c.start_pipeline(
        &mut backend,
        mem_loop(),
        None,
        PipelineConfig {
            mmcss: false,
            media: MediaStart::default(),
            capture_timebase: CaptureTimebase::Unknown,
            ..PipelineConfig::default()
        },
    )
    .unwrap();

    struct ToController<'a>(&'a mut Controller, Vec<bool>);
    impl HubOutput for ToController<'_> {
        fn ptt(&mut self, pressed: bool) {
            self.1.push(PttSink::set_ptt_gate(self.0, pressed));
        }
        fn toggle_mute(&mut self) {}
        fn toggle_deafen(&mut self) {}
        fn engine(&mut self, _ev: EngineEvent) {}
        fn show_window(&mut self) {}
        fn quit(&mut self) {}
    }

    let mut hub = EventHub::new(ptt_only(), HubConfig::default());
    let now = Instant::now();
    let t5 = Duration::from_secs(5);
    {
        let mut out = ToController(&mut c, Vec::new());
        hub.input(
            HubInput::Hotkey {
                binding: Binding::Ptt,
                pressed: true,
            },
            now,
            &mut out,
        );
        assert_eq!(out.1, vec![true]);
    }
    assert!(wait_until(t5, || c.media_status().applied.ptt_pressed));
    assert!(wait_until(t5, || c
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_frames
        > 5));
    {
        let mut out = ToController(&mut c, Vec::new());
        hub.input(HubInput::InputLost, now, &mut out);
        assert_eq!(out.1, vec![true]);
    }
    assert!(wait_until(t5, || !c.media_status().applied.ptt_pressed));
    // H1: press again, then an elevated window takes the foreground → the real gate closes.
    {
        let mut out = ToController(&mut c, Vec::new());
        hub.input(
            HubInput::Hotkey {
                binding: Binding::Ptt,
                pressed: true,
            },
            now,
            &mut out,
        );
        assert_eq!(out.1, vec![true]);
    }
    assert!(wait_until(t5, || c.media_status().applied.ptt_pressed));
    {
        let mut out = ToController(&mut c, Vec::new());
        hub.input(HubInput::ElevatedForeground(true), now, &mut out);
        assert_eq!(out.1, vec![true], "release accepted by the controller");
    }
    assert!(wait_until(t5, || !c.media_status().applied.ptt_pressed));
    c.stop_pipeline();

    // Without a pipeline the controller accepts (and keeps) the edge: nothing to gate.
    let mut idle = Controller::new();
    assert!(PttSink::set_ptt_gate(&mut idle, true));
    assert!(PttSink::set_ptt_gate(&mut idle, false));
}

// ---------------------------------------------------------------------------------------------
// Log canary
// ---------------------------------------------------------------------------------------------

/// Shared in-memory log sink.
#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Canary device id/name (Windows endpoint id format) and key codes as they would appear in a
/// log line.
const DEVICE_ID: &str = "{0.0.1.00000000}.{c4a7e9d2-7f3a-4b1e-9c55-5eedfacecafe}";
const DEVICE_NAME: &str = "Headset Canary-7F3A (BTHHFENUM)";
const KEY_CANARIES: [&str; 6] = ["0x14", "0xa0", "vkey", "make_code", "scan", "VK_"];

/// First canary found in `text`.
fn leak(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    [
        DEVICE_ID,
        DEVICE_NAME,
        "c4a7e9d2",
        "Canary-7F3A",
        "BTHHFENUM",
    ]
    .into_iter()
    .find(|n| text.contains(n))
    .or_else(|| {
        KEY_CANARIES
            .into_iter()
            .find(|k| lower.contains(&k.to_ascii_lowercase()))
    })
}

/// Drives every event-path type at TRACE with canary ids and checks the captured log and the
/// `Debug` text of everything that crosses a thread.
#[test]
fn no_log_line_or_debug_text_contains_key_codes_or_device_ids() {
    let buf = Buf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(buf.clone())
        .finish();
    let mut debug = String::new();
    tracing::subscriber::with_default(subscriber, || {
        // Teeth: the capture works at TRACE (otherwise the canary proves nothing).
        tracing::trace!("canary-capture-check");

        // Device path: tracker resolves raw notifications that carry the canary id.
        let mut tracker = DeviceTracker::new(Some(DEVICE_ID.to_owned()), None);
        tracker.set_default(Direction::Render, Some(DEVICE_ID.to_owned()));
        let mut co = DeviceCoalescer::new(CoalesceConfig::default());
        let t0 = Instant::now();
        let notes = [
            RawNotification::Added(DEVICE_ID.to_owned()),
            RawNotification::State {
                id: DEVICE_ID.to_owned(),
                active: false,
            },
            RawNotification::Removed(DEVICE_ID.to_owned()),
            RawNotification::Format(DEVICE_ID.to_owned()),
            RawNotification::Default {
                direction: Direction::Capture,
                id: Some(DEVICE_NAME.to_owned()),
            },
        ];
        for n in &notes {
            debug.push_str(&format!("{n:?}\n"));
            for (dir, kind) in tracker.resolve(n) {
                co.push(dir, kind, true, t0);
            }
        }
        co.push(Direction::Capture, RawDeviceKind::Added, true, t0);
        debug.push_str(&format!("{tracker:?}\n{co:?}\n"));
        let mut events = Vec::new();
        co.poll(t0 + Duration::from_secs(5), &mut |e| events.push(e));
        assert!(!events.is_empty(), "coalescer emitted nothing");

        // Hub + mailbox + retry with the resulting events and every hotkey/tray input.
        let wake: MailboxWake = Arc::new(|| tracing::trace!("wake"));
        let (mut w, mut r) = mailbox(Some(wake));
        let mut hub = EventHub::new(
            HotkeyBindings {
                ptt: true,
                mute: true,
                deafen: true,
            },
            HubConfig::default(),
        );
        let mut inputs = vec![
            HubInput::Hotkey {
                binding: Binding::Ptt,
                pressed: true,
            },
            HubInput::Hotkey {
                binding: Binding::Mute,
                pressed: true,
            },
            HubInput::InputLost,
            HubInput::NetworkChanged,
            HubInput::Suspending,
            HubInput::Resumed,
            HubInput::Tray(TrayCommand::ToggleDeafen),
            HubInput::ShowRequested,
        ];
        inputs.extend(events.iter().map(|e| HubInput::Device(*e)));
        for ev in inputs {
            debug.push_str(&format!("{ev:?}\n"));
            hub.input(ev, t0, &mut w);
        }
        hub.tick(t0 + Duration::from_secs(10), &mut w);
        w.flush();
        debug.push_str(&format!("{hub:?}\n{w:?}\n{r:?}\n"));
        let batch = r.drain();
        debug.push_str(&format!("{batch:?}\n"));
        let mut retry = EngineEventRetry::new();
        let mut accept = false;
        for e in batch.events {
            retry.dispatch(e, &mut |_| accept);
        }
        accept = true;
        retry.flush(&mut |_| accept);
        debug.push_str(&format!("{retry:?}\n"));
    });

    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("canary-capture-check"), "log capture broken");
    // Teeth: the checker flags a line that does contain a canary.
    assert!(leak(&format!("id={DEVICE_ID}")).is_some());
    assert!(leak("vkey=0x14").is_some());
    for (what, text) in [("log", &log), ("debug", &debug)] {
        assert_eq!(leak(text), None, "{what} leaks");
    }
}
