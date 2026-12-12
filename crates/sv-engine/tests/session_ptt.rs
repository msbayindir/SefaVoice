//! T011: PTT through `SessionHandle` (`set_ptt_config` / `set_ptt_gate` → `Controller`), real
//! QUIC on loopback and the fake audio backend (no device, no outside network).
//!
//! The receiver (B) counts **loud** decoded blocks in an RX stage: A's fake capture is a 440 Hz
//! sine, so a loud block at B means A's microphone audio was sent.
//! - PTT mode: nothing before the press; audio while held; nothing after release + tail.
//! - Muted: a held PTT key sends nothing, and unmuting after the release sends nothing either.
//! - No session/pipeline: the calls are accepted and nothing panics.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::AudioFrame;
use sv_core::engine::{SessionCommand, SessionState};
use sv_core::pipeline::{PttConfig, RxContext, RxStage, StageStatus};
use sv_dsp::chain::build_rx_chain;
use sv_engine::events::GateSend;
use sv_engine::session::{
    BackendFactory, CandidateSource, ChainFactories, ChainFactoryMaker, RuntimeConfig,
    SessionConfig, SessionEvent, SessionHandle,
};
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::SecretStore;

const T10: Duration = Duration::from_secs(10);

fn lo(last: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), 0)
}

fn runtime_cfg(last: u8) -> RuntimeConfig {
    let mut cfg = RuntimeConfig {
        bind: lo(last),
        session: SessionConfig {
            allow_loopback_candidates: true,
            call_window: Duration::from_secs(20),
            ..SessionConfig::default()
        },
        candidates: CandidateSource::Fixed(vec![lo(last)]),
        tick: Duration::from_millis(10),
    };
    // Fake backend: timestamps are not QPC.
    cfg.session.pipeline.capture_timebase = sv_engine::pipeline::CaptureTimebase::Unknown;
    cfg.session.pipeline.mmcss = false;
    cfg
}

fn fake() -> BackendFactory {
    Box::new(|| {
        let b = FakeBackend::new(FakeConfig {
            signal: FakeSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.3,
            },
            pacing: FakePacing::RealTime,
            ..FakeConfig::default()
        })
        .ok()?;
        Some(Box::new(b) as Box<dyn sv_engine::pipeline::DeviceBackend>)
    })
}

/// Counts decoded (not concealed) blocks whose RMS is clearly above silence. RT-safe: arithmetic
/// and one relaxed atomic add.
struct Loud(Arc<AtomicU64>);

impl RxStage for Loud {
    fn name(&self) -> &'static str {
        "loud-count"
    }
    fn process(&mut self, b: &mut AudioFrame, c: &RxContext) -> StageStatus {
        let x = b.as_slice();
        if !c.concealed && !x.is_empty() {
            let e: f32 = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
            if e > 0.001 {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        StageStatus::Processed
    }
}

fn wait(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + T10;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn wait_state(h: &SessionHandle, want: SessionState) {
    assert!(
        wait(|| h.status().state == want),
        "state {want:?} not reached; now {:?}",
        h.status().state
    );
}

fn wait_event(h: &SessionHandle, mut pred: impl FnMut(&SessionEvent) -> bool) -> SessionEvent {
    let end = Instant::now() + T10;
    while Instant::now() < end {
        while let Some(e) = h.try_event() {
            if pred(&e) {
                return e;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("event did not arrive");
}

/// A (PTT user, fake mic) calls B (counts loud blocks). Returns both handles once connected.
fn call(a_last: u8, b_last: u8, loud: &Arc<AtomicU64>) -> (SessionHandle, SessionHandle) {
    let maker: ChainFactoryMaker = {
        let loud = loud.clone();
        Arc::new(move || {
            let l = loud.clone();
            ChainFactories {
                tx: None,
                rx: Some(Box::new(move |_after_restart| {
                    let mut chain = build_rx_chain();
                    chain.stages.push(Box::new(Loud(l.clone()))).ok()?;
                    Some(chain)
                })),
                jitter: None,
                adapt: None,
            }
        })
    };
    let sa: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let sb: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let a = SessionHandle::start(runtime_cfg(a_last), sa, Some(fake()), None).unwrap();
    let b =
        SessionHandle::start_with_chains(runtime_cfg(b_last), sb, Some(fake()), None, Some(maker))
            .unwrap();
    // PTT mode before the pipeline exists: the call starts with the gate closed.
    assert!(a.set_ptt_config(PttConfig {
        enabled: true,
        ..PttConfig::default()
    }));
    assert!(b.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(&b, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    assert!(a.command(SessionCommand::JoinWithInvite(code)));
    let _ = wait_event(&a, |e| matches!(e, SessionEvent::SasPrompt { .. }));
    let _ = wait_event(&b, |e| matches!(e, SessionEvent::SasPrompt { .. }));
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(wait(
        || a.status().pipeline_running && b.status().pipeline_running
    ));
    (a, b)
}

fn hang_up(a: SessionHandle, b: SessionHandle) {
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    a.shutdown();
    b.shutdown();
}

/// PTT via `SessionHandle` opens and closes the gate: silence before the press, audio while
/// held, silence again after release + tail.
#[test]
fn ptt_via_session_handle_opens_and_closes_the_gate() {
    let loud = Arc::new(AtomicU64::new(0));
    let (a, b) = call(61, 62, &loud);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(loud.load(Ordering::Relaxed), 0, "audio before PTT press");
    assert!(!a.ptt_applied());

    assert!(a.set_ptt_gate(true));
    assert!(wait(|| a.ptt_applied()), "gate not applied");
    assert!(
        wait(|| loud.load(Ordering::Relaxed) >= 20),
        "no audio while PTT held: {}",
        loud.load(Ordering::Relaxed)
    );

    assert!(a.set_ptt_gate(false));
    assert!(wait(|| !a.ptt_applied()), "release not applied");
    // Tail (180 ms) + jitter buffer drain.
    std::thread::sleep(Duration::from_millis(600));
    let after_tail = loud.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        loud.load(Ordering::Relaxed),
        after_tail,
        "audio after PTT release + tail"
    );
    hang_up(a, b);
}

/// Muted: a held PTT key never opens the microphone; releasing it and then unmuting sends
/// nothing either (nothing captured while muted is sent).
#[test]
fn ptt_never_opens_while_muted() {
    let loud = Arc::new(AtomicU64::new(0));
    let (a, b) = call(63, 64, &loud);
    assert!(a.command(SessionCommand::SetMuted(true)));
    assert!(wait(|| a.status().user_muted && a.status().confirmed));
    std::thread::sleep(Duration::from_millis(300));
    let base = loud.load(Ordering::Relaxed);

    assert!(a.set_ptt_gate(true));
    assert!(wait(|| a.ptt_applied()), "gate not applied");
    std::thread::sleep(Duration::from_millis(1_000));
    assert_eq!(loud.load(Ordering::Relaxed), base, "PTT bypassed mute");

    assert!(a.set_ptt_gate(false));
    assert!(wait(|| !a.ptt_applied()));
    assert!(a.command(SessionCommand::SetMuted(false)));
    assert!(wait(|| !a.status().user_muted && a.status().confirmed));
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        loud.load(Ordering::Relaxed),
        base,
        "muted pre-roll/tail sent after unmute (PTT released)"
    );

    // Teeth: the same call does carry audio when PTT is pressed unmuted.
    assert!(a.set_ptt_gate(true));
    assert!(wait(|| loud.load(Ordering::Relaxed) >= base + 20));
    assert!(a.set_ptt_gate(false));
    hang_up(a, b);
}

/// No call (no pipeline): PTT calls are accepted by the queue and ignored; nothing panics. After
/// the session thread stopped they are rejected (`false`), still without a panic.
#[test]
fn ptt_without_session_or_pipeline_is_harmless() {
    let s: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let h = SessionHandle::start(runtime_cfg(65), s, None, None).unwrap();
    assert!(h.set_ptt_config(PttConfig {
        enabled: true,
        ..PttConfig::default()
    }));
    assert!(h.set_ptt_gate(true));
    assert!(h.set_ptt_gate(false));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!h.ptt_applied());
    assert_eq!(h.status().state, SessionState::Idle);
    assert!(!h.status().pipeline_running);
    // L3: the queue-aware variant reports an accepted edge (not "full", not "gone").
    assert_eq!(h.try_set_ptt_gate(true), GateSend::Accepted);
    assert_eq!(h.try_set_ptt_gate(false), GateSend::Accepted);
    // A config with PTT off again (open microphone default).
    assert!(h.set_ptt_config(PttConfig::default()));
    h.shutdown();
}
