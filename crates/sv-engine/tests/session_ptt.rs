//! T011: PTT through `SessionHandle` (`set_ptt_config` / `set_ptt_gate` → `Controller`), real
//! QUIC on loopback and the fake audio backend (no device, no outside network).
//!
//! The receiver (B) counts **loud** decoded blocks in an RX stage: A's fake capture is a 440 Hz
//! sine, so a loud block at B means A's microphone audio was sent.
//! - PTT mode: nothing before the press; audio while held; nothing after release + tail.
//! - Muted: a held PTT key sends nothing, and unmuting after the release sends nothing either.
//! - No session/pipeline: the calls are accepted and nothing panics.
//! - T022 (first pairing, real QUIC): while `ConnectedProvisional` no microphone energy reaches
//!   the peer unless the in-window button is held (`SetProvisionalTalk`); after both SAS
//!   confirmations the open microphone works as before.
//! - T011-D2: `try_set_ptt_gate` reports `Full` for a full control queue (the session thread is
//!   held inside the UI notifier, so the queue fills deterministically) and `Closed` once the
//!   session thread is gone (a fault injected in the notifier ends the thread while the handle
//!   still exists); `PttForwarder` retries the release only on `Full`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::AudioFrame;
use sv_core::engine::{SessionCommand, SessionState};
use sv_core::pipeline::{PttConfig, RxContext, RxStage, StageStatus};
use sv_dsp::chain::build_rx_chain;
use sv_engine::events::{GateSend, PttForwarder};
use sv_engine::session::{
    BackendFactory, CONTROL_QUEUE, CandidateSource, ChainFactories, ChainFactoryMaker, Notifier,
    RuntimeConfig, SessionConfig, SessionEvent, SessionHandle,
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

/// T011-D2 (`Full`): while the session thread sits in the notifier it drains nothing, so the
/// bounded control queue fills: `try_set_ptt_gate` is `Accepted` at most [`CONTROL_QUEUE`]
/// times, then `Full` (not `Closed`: the session still runs). `PttForwarder` keeps the release
/// pending on `Full` and delivers it once the thread drains the queue again.
#[test]
fn try_set_ptt_gate_reports_full_when_the_control_queue_is_full() {
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let gate = Mutex::new((Some(entered_tx), release_rx));
    // Blocks the session thread on the first notification only (bounded by a timeout so a
    // failing test cannot hang).
    let notify: Notifier = Arc::new(move || {
        let Ok(mut g) = gate.lock() else { return };
        if let Some(tx) = g.0.take() {
            let _ = tx.send(());
            let _ = g.1.recv_timeout(T10);
        }
    });
    let s: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let h = SessionHandle::start(runtime_cfg(66), s, None, Some(notify)).unwrap();
    // Any UI event wakes the notifier (here: the state change of `CreateRoom`).
    assert!(h.command(SessionCommand::CreateRoom));
    entered_rx
        .recv_timeout(T10)
        .expect("session thread did not reach the notifier");
    let mut accepted = 0usize;
    let mut first_reject = None;
    for _ in 0..=CONTROL_QUEUE {
        match h.try_set_ptt_gate(false) {
            GateSend::Accepted => accepted += 1,
            other => {
                first_reject = Some(other);
                break;
            }
        }
    }
    assert_eq!(
        first_reject,
        Some(GateSend::Full),
        "full queue must be Full (retry), after {accepted} accepted"
    );
    assert!(accepted <= CONTROL_QUEUE, "{accepted}");
    assert_eq!(h.try_set_ptt_gate(true), GateSend::Full, "press: Full too");
    // The forwarder keeps a rejected release for a retry.
    let mut f = PttForwarder::default();
    f.edge(Some(false), &mut |p| h.try_set_ptt_gate(p));
    assert!(f.release_pending(), "Full: release must be retried");
    // Unblock: the thread drains the queue; the retried release is accepted.
    release_tx.send(()).unwrap();
    assert!(
        wait(|| {
            f.edge(None, &mut |p| h.try_set_ptt_gate(p));
            !f.release_pending()
        }),
        "release never accepted after the queue drained"
    );
    assert_eq!(h.try_set_ptt_gate(false), GateSend::Accepted);
    h.shutdown();
}

/// T011-D2 (`Closed`): once the session thread is gone (here a fault injected in the notifier
/// ends it while the handle still exists), `try_set_ptt_gate` is `Closed` (not `Full`: nothing
/// would ever drain the queue) and `PttForwarder` does not keep retrying the release.
#[test]
fn try_set_ptt_gate_reports_closed_once_the_session_thread_is_gone() {
    let fired = Arc::new(AtomicBool::new(false));
    let notify: Notifier = {
        let fired = fired.clone();
        Arc::new(move || {
            fired.store(true, Ordering::Release);
            panic!("injected fault: session thread ends");
        })
    };
    let s: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let h = SessionHandle::start(runtime_cfg(67), s, None, Some(notify)).unwrap();
    assert_eq!(h.try_set_ptt_gate(false), GateSend::Accepted, "running");
    assert!(h.command(SessionCommand::CreateRoom));
    assert!(
        wait(|| fired.load(Ordering::Acquire)),
        "notifier not called"
    );
    // The receiver is dropped when the thread has unwound.
    assert!(
        wait(|| h.try_set_ptt_gate(false) == GateSend::Closed),
        "gone session must be Closed"
    );
    // More sends than the queue holds: still Closed, never Full.
    for _ in 0..=CONTROL_QUEUE {
        assert_eq!(h.try_set_ptt_gate(false), GateSend::Closed);
    }
    assert_eq!(h.try_set_ptt_gate(true), GateSend::Closed);
    let mut f = PttForwarder::default();
    f.edge(Some(false), &mut |p| h.try_set_ptt_gate(p));
    assert!(!f.release_pending(), "Closed: no endless retry");
    h.shutdown();
}

/// T022 (a)+(b) over real QUIC on loopback: A (fake 440 Hz mic, open-microphone mode) joins B's
/// room; B counts loud decoded blocks. While provisional nothing loud reaches B without the
/// button; holding it carries A's voice; releasing it stops it; the global PTT key does not
/// open it. After both confirmations the normal rule (open microphone) applies. The peer is not
/// told "muted" because of the gate (design decision 7: `MediaState` unchanged).
#[test]
fn provisional_quic_no_energy_at_peer_until_button_held() {
    let loud = Arc::new(AtomicU64::new(0));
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
    let a = SessionHandle::start(runtime_cfg(68), sa, Some(fake()), None).unwrap();
    let b = SessionHandle::start_with_chains(runtime_cfg(69), sb, Some(fake()), None, Some(maker))
        .unwrap();
    assert!(b.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(&b, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    assert!(a.command(SessionCommand::JoinWithInvite(code)));
    let _ = wait_event(&a, |e| matches!(e, SessionEvent::SasPrompt { .. }));
    let _ = wait_event(&b, |e| matches!(e, SessionEvent::SasPrompt { .. }));
    wait_state(&a, SessionState::ConnectedProvisional);
    assert!(wait(
        || a.status().pipeline_running && b.status().pipeline_running
    ));
    // (a) no button: nothing loud at B (pipeline and QUIC path running).
    std::thread::sleep(Duration::from_millis(1_000));
    assert_eq!(
        loud.load(Ordering::Relaxed),
        0,
        "mic audio before the button"
    );
    assert!(!a.status().provisional_talk);
    assert!(
        !a.status().user_muted,
        "the user's mute setting is untouched"
    );
    assert!(
        !b.status().peer_muted,
        "B is not told A muted (gate is not announced)"
    );
    // (g) the global PTT key does not open it.
    assert!(a.set_ptt_gate(true));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        loud.load(Ordering::Relaxed),
        0,
        "global PTT key opened the gate"
    );
    assert!(a.set_ptt_gate(false));
    // (b) hold: A's voice reaches B.
    assert!(a.command(SessionCommand::SetProvisionalTalk(true)));
    assert!(wait(|| a.status().provisional_talk));
    assert!(
        wait(|| loud.load(Ordering::Relaxed) >= 20),
        "no audio while the button is held: {}",
        loud.load(Ordering::Relaxed)
    );
    // Release: it stops (jitter buffer drain first).
    assert!(a.command(SessionCommand::SetProvisionalTalk(false)));
    assert!(wait(|| !a.status().provisional_talk && a.status().confirmed));
    std::thread::sleep(Duration::from_millis(600));
    let after = loud.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(loud.load(Ordering::Relaxed), after, "audio after release");
    assert!(!b.status().peer_muted);
    // Both confirm: Connected, open microphone as before.
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(
        wait(|| loud.load(Ordering::Relaxed) >= after + 20),
        "open microphone did not work after confirmation"
    );
    hang_up(a, b);
}
