//! T009-W: encoder/jitter adaptation wired into the session (`ChainFactories::{jitter, adapt}`).
//!
//! - Real sessions (`SessionHandle`, real QUIC on loopback through two impairment proxies, fake
//!   audio backend; no device, no outside network): a path black-out makes the encoder leave
//!   `Quality` 64 kbps and recover once the path is clean; with `AdaptSettings::disabled()` the
//!   encoder never changes; a second call starts from the default rung even though the first
//!   call ended while degraded.
//! - Stale peer report: the adapter uses each peer report at most once (`ReportFreshness`);
//!   when reports stop, the loss estimate ages out (FEC turns off, rate climbs back).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{mem_link, wait_until};
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::engine::{SessionCommand, SessionState};
use sv_core::net::datagram::{ReceiverReport, encode_receiver_report};
use sv_core::net::transport::{DatagramChannels, DatagramSender, PathStats};
use sv_core::pipeline::CodecProfile;
use sv_engine::adapt::AdaptSettings;
use sv_engine::controller::Controller;
use sv_engine::pipeline::PipelineConfig;
use sv_engine::session::{
    AdaptView, BackendFactory, CandidateSource, ChainFactories, ChainFactoryMaker, RuntimeConfig,
    SessionConfig, SessionEvent, SessionHandle, text,
};
use sv_net::impair::{ImpairConfig, ImpairProxy};
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::SecretStore;

const T10: Duration = Duration::from_secs(10);
const QUALITY_BPS: u32 = 64_000;
/// Deadline for conditions that depend on the adapter's 1 s decisions and the loopback QUIC
/// path. Generous on purpose (T009 fix round 2): under heavy CPU load elsewhere the reviewer
/// saw recovery take 5–29 s; the conditions are polled, so a fast machine still finishes fast.
const LOAD_DEADLINE: Duration = Duration::from_secs(60);

fn lo(last: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), 0)
}

fn loopback(last: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), port)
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

/// The app's wiring (`sv-app` `chain_maker`) without the DSP chains.
fn maker(settings: AdaptSettings) -> ChainFactoryMaker {
    Arc::new(move || ChainFactories {
        tx: None,
        rx: None,
        jitter: Some(settings.jitter_policy_factory()),
        adapt: settings.encoder_adapter(),
    })
}

fn start(last: u8, settings: AdaptSettings) -> SessionHandle {
    let store: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    SessionHandle::start_with_chains(
        runtime_cfg(last),
        store,
        Some(fake()),
        None,
        Some(maker(settings)),
    )
    .unwrap()
}

fn wait_for(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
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
        wait_for(Duration::from_secs(20), || h.status().state == want),
        "state {want:?} not reached; now {:?}",
        h.status().state
    );
}

fn wait_event(h: &SessionHandle, mut pred: impl FnMut(&SessionEvent) -> bool) {
    let end = Instant::now() + T10;
    while Instant::now() < end {
        while let Some(e) = h.try_event() {
            if pred(&e) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("event did not arrive");
}

/// T015-O7: the session thread publishes its status before its events, so when both sides
/// read `Idle` the hang-up's own `Ended` may not be queued yet. Wait for it before draining;
/// otherwise it leaks into the next call's "no call end" check. Other events on the way (they
/// would be drained anyway) are dropped. Fails loudly when the deadline passes.
fn wait_ended(h: &SessionHandle, want: &'static str) {
    let end = Instant::now() + T10;
    while Instant::now() < end {
        while let Some(e) = h.try_event() {
            if matches!(e, SessionEvent::Ended(m) if m == want) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("hang-up event did not arrive: Ended({want:?})");
}

/// Pairs the two handles with an invite (both confirm the SAS), then hangs up.
fn pair(a: &SessionHandle, b: &SessionHandle) {
    assert!(b.command(SessionCommand::CreateRoom));
    let mut code = None;
    let end = Instant::now() + T10;
    while Instant::now() < end && code.is_none() {
        while let Some(e) = b.try_event() {
            if let SessionEvent::InviteReady(c) = e {
                code = Some(c);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(a.command(SessionCommand::JoinWithInvite(code.expect("invite"))));
    wait_event(a, |e| matches!(e, SessionEvent::SasPrompt { .. }));
    wait_event(b, |e| matches!(e, SessionEvent::SasPrompt { .. }));
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(a, SessionState::Connected);
    wait_state(b, SessionState::Connected);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(a, SessionState::Idle);
    wait_state(b, SessionState::Idle);
    wait_ended(a, text::HUNG_UP);
    wait_ended(b, text::PEER_HUNG_UP);
    while a.try_event().is_some() || b.try_event().is_some() {}
}

/// Paired call; returns once both sides run a pipeline. The returned views are the first ones
/// published together with `pipeline_running` (the state at call start).
fn call(a: &SessionHandle, b: &SessionHandle) -> (AdaptView, AdaptView) {
    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    let mut first = (None, None);
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && (first.0.is_none() || first.1.is_none()) {
        for (h, slot) in [(a, &mut first.0), (b, &mut first.1)] {
            if slot.is_none() && h.status().pipeline_running {
                *slot = Some(h.adapt_view());
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    wait_state(a, SessionState::Connected);
    wait_state(b, SessionState::Connected);
    (
        first.0.expect("A pipeline did not start"),
        first.1.expect("B pipeline did not start"),
    )
}

fn hang_up(a: &SessionHandle, b: &SessionHandle) {
    assert!(a.command(SessionCommand::HangUp));
    wait_state(a, SessionState::Idle);
    wait_state(b, SessionState::Idle);
    wait_ended(a, text::HUNG_UP);
    wait_ended(b, text::PEER_HUNG_UP);
    while a.try_event().is_some() || b.try_event().is_some() {}
}

fn no_call_end(h: &SessionHandle, what: &str) {
    while let Some(e) = h.try_event() {
        assert!(
            !matches!(e, SessionEvent::Ended(_) | SessionEvent::Error(_)),
            "{what}: {e:?}"
        );
    }
}

/// Two clean proxies (A→B via `to_b`, B→A via `to_a`) and the peer addresses pointing at them,
/// so whichever leg wins, it runs through a proxy that the test can black out.
struct Proxies {
    _rt: tokio::runtime::Runtime,
    to_b: ImpairProxy,
    to_a: ImpairProxy,
}

impl Proxies {
    fn new(a: &SessionHandle, a_last: u8, b: &SessionHandle, b_last: u8, p: (u8, u8)) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let a_addr = loopback(a_last, a.status().local_port);
        let b_addr = loopback(b_last, b.status().local_port);
        let clean = |seed: u64| ImpairConfig {
            seed,
            ..ImpairConfig::default()
        };
        let (to_b, to_a) = rt.block_on(async {
            (
                ImpairProxy::start(lo(p.0), b_addr, clean(1), clean(2))
                    .await
                    .unwrap(),
                ImpairProxy::start(lo(p.1), a_addr, clean(3), clean(4))
                    .await
                    .unwrap(),
            )
        });
        assert!(a.set_peer_address(to_b.front_addr()));
        assert!(b.set_peer_address(to_a.front_addr()));
        std::thread::sleep(Duration::from_millis(50));
        Self {
            _rt: rt,
            to_b,
            to_a,
        }
    }

    /// Both directions dropped for `d` (no ICMP), then clean again. Shorter than the QUIC idle
    /// timeout (15 s): the call survives, QUIC detects the loss afterwards and the peer's next
    /// report covers the gap.
    fn black_out(&self, d: Duration) {
        self.to_b.set_blackhole(true);
        self.to_a.set_blackhole(true);
        std::thread::sleep(d);
        self.to_b.set_blackhole(false);
        self.to_a.set_blackhole(false);
    }

    /// [`Self::black_out`] with the wait sampled into a diagnostic timeline (same steps and
    /// duration).
    fn black_out_traced(&self, d: Duration, tl: &mut AdaptTimeline<'_>) {
        self.to_b.set_blackhole(true);
        self.to_a.set_blackhole(true);
        tl.note("black-out start");
        tl.sleep(d);
        self.to_b.set_blackhole(false);
        self.to_a.set_blackhole(false);
        tl.note("black-out end (path clean)");
    }
}

fn degraded(v: &AdaptView) -> bool {
    v.enabled && v.fec && v.encoder_bitrate_bps > 0 && v.encoder_bitrate_bps < QUALITY_BPS
}

fn at_default(v: &AdaptView) -> bool {
    !v.fec && v.bitrate_bps == QUALITY_BPS && v.encoder_bitrate_bps == QUALITY_BPS
}

/// T015 diagnostic (printed only when the test fails): a timeline of both sides' `AdaptView`
/// plus session state / `pipeline_running`, one line per change, with ms since the call phase
/// started, and the test's phase notes (calls, black-outs). Sampled on the test thread
/// (`SessionHandle` is not `Sync`) wherever the test already waits: inside the polled waits,
/// the fixed sleep and the black-outs (every 2 ms there). Bounded (`TIMELINE_CAP` lines, oldest
/// dropped and counted). Only adapter values, states and notes are written: no address, port,
/// key, invite or device name. Printed from `Drop` when the test thread is panicking.
const TIMELINE_CAP: usize = 2_000;

struct AdaptTimeline<'h> {
    sides: [(&'static str, &'h SessionHandle); 2],
    t0: Instant,
    lines: std::collections::VecDeque<String>,
    dropped: usize,
    last: [Option<String>; 2],
}

impl<'h> AdaptTimeline<'h> {
    fn new(a: &'h SessionHandle, b: &'h SessionHandle) -> Self {
        let mut t = Self {
            sides: [("A", a), ("B", b)],
            t0: Instant::now(),
            lines: std::collections::VecDeque::with_capacity(TIMELINE_CAP),
            dropped: 0,
            last: [None, None],
        };
        t.sample();
        t
    }

    fn push(&mut self, side: &str, what: String) {
        if self.lines.len() == TIMELINE_CAP {
            self.lines.pop_front();
            self.dropped += 1;
        }
        let ms = self.t0.elapsed().as_millis();
        self.lines.push_back(format!("{ms:>6} ms {side} {what}"));
    }

    fn note(&mut self, what: &str) {
        self.sample();
        self.push("-", format!("note: {what}"));
    }

    fn sample(&mut self) {
        for i in 0..2 {
            let (label, h) = self.sides[i];
            let st = h.status();
            let line = format!(
                "{:?} state={:?} pipeline={}",
                h.adapt_view(),
                st.state,
                st.pipeline_running
            );
            if self.last[i].as_deref() != Some(line.as_str()) {
                self.last[i] = Some(line.clone());
                self.push(label, line);
            }
        }
    }

    /// `thread::sleep(d)` with sampling every 2 ms (same total duration).
    fn sleep(&mut self, d: Duration) {
        let end = Instant::now() + d;
        loop {
            self.sample();
            let now = Instant::now();
            if now >= end {
                return;
            }
            std::thread::sleep((end - now).min(Duration::from_millis(2)));
        }
    }
}

impl Drop for AdaptTimeline<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let mut out = format!(
            "--- AdaptView timeline (both sides, ms since call phase start; dropped oldest: {}) ---\n",
            self.dropped
        );
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("--- end of timeline ---");
        eprintln!("{out}");
    }
}

/// Adaptation on (app default): a 1.5 s black-out on the path makes both encoders go to FEC /
/// a lower rate (the applied bitrate reported by the TX thread drops), and they climb back to
/// `Quality` 64 kbps on a clean path, without leaving the call. The second call after a call
/// that ended while degraded starts from the default rung (no state carried over).
#[test]
fn adaptation_reacts_to_impairment_recovers_and_resets_per_call() {
    let settings = AdaptSettings::default();
    let a = start(81, settings);
    let b = start(82, settings);
    pair(&a, &b);
    let px = Proxies::new(&a, 81, &b, 82, (83, 84));

    // --- call 1: change and recover ---
    let mut tl = AdaptTimeline::new(&a, &b);
    tl.note("call 1 starting");
    let (va, vb) = call(&a, &b);
    tl.note("call 1: both pipelines running");
    assert!(va.enabled && vb.enabled, "{va:?} {vb:?}");
    // Polled (not a fixed window): a loaded machine may lose packets at call start, so the
    // adapter may leave and come back to 64 kbps before the test starts the black-out.
    assert!(
        wait_for(LOAD_DEADLINE, || {
            tl.sample();
            at_default(&a.adapt_view()) && at_default(&b.adapt_view())
        }),
        "clean start not at 64 kbps: {:?} {:?}",
        a.adapt_view(),
        b.adapt_view()
    );
    tl.sleep(Duration::from_millis(1500));
    px.black_out_traced(Duration::from_millis(1500), &mut tl);
    // Each side must be seen degraded at least once; both are polled together so a side that
    // degrades and recovers while the test waits for the other one is not missed.
    let (mut seen_a, mut seen_b) = (false, false);
    assert!(
        wait_for(LOAD_DEADLINE, || {
            tl.sample();
            seen_a |= degraded(&a.adapt_view());
            seen_b |= degraded(&b.adapt_view());
            seen_a && seen_b
        }),
        "did not adapt: A seen={seen_a} {:?}, B seen={seen_b} {:?}",
        a.adapt_view(),
        b.adapt_view()
    );
    let t_clean = Instant::now();
    assert!(
        wait_for(Duration::from_secs(120), || {
            tl.sample();
            at_default(&a.adapt_view()) && at_default(&b.adapt_view())
        }),
        "no recovery to 64 kbps: {:?} {:?}",
        a.adapt_view(),
        b.adapt_view()
    );
    eprintln!(
        "recovered to 64 kbps {} ms after the path was clean; A {:?} B {:?}",
        t_clean.elapsed().as_millis(),
        a.adapt_view(),
        b.adapt_view()
    );
    assert!(a.adapt_view().changes >= 2, "{:?}", a.adapt_view());
    assert_eq!(a.status().state, SessionState::Connected);
    assert_eq!(b.status().state, SessionState::Connected);
    no_call_end(&a, "call 1");
    no_call_end(&b, "call 1");

    // --- call 1 ends while degraded ---
    px.black_out_traced(Duration::from_millis(1500), &mut tl);
    assert!(
        wait_for(LOAD_DEADLINE, || {
            tl.sample();
            degraded(&a.adapt_view())
        }),
        "A did not adapt the second time: {:?}",
        a.adapt_view()
    );
    tl.note("call 1 hanging up");
    hang_up(&a, &b);

    // --- call 2 starts from the default rung ---
    tl.note("call 2 starting");
    let (va, vb) = call(&a, &b);
    tl.note("call 2: both pipelines running");
    for (v, who) in [(va, "A"), (vb, "B")] {
        assert!(v.enabled, "{who}: {v:?}");
        assert!(!v.fec, "{who}: FEC carried over into the new call: {v:?}");
        assert_eq!(v.bitrate_bps, QUALITY_BPS, "{who}: {v:?}");
        assert_eq!(v.changes, 0, "{who}: decision state carried over: {v:?}");
    }
    assert!(
        wait_for(LOAD_DEADLINE, || {
            tl.sample();
            at_default(&a.adapt_view())
        }),
        "{:?}",
        a.adapt_view()
    );
    hang_up(&a, &b);
    drop(tl);
    a.shutdown();
    b.shutdown();
}

/// `AdaptSettings::disabled()`: no adapter; the same black-out leaves the encoder at
/// `Quality` 64 kbps (T003/T005 fixed behaviour).
#[test]
fn adaptation_disabled_keeps_encoder_parameters() {
    let settings = AdaptSettings::disabled();
    let a = start(91, settings);
    let b = start(92, settings);
    pair(&a, &b);
    let px = Proxies::new(&a, 91, &b, 92, (93, 94));
    let _ = call(&a, &b);
    let check = |what: &str| {
        for (h, who) in [(&a, "A"), (&b, "B")] {
            let v = h.adapt_view();
            assert!(!v.enabled, "{who} {what}: {v:?}");
            assert_eq!(v.changes, 0, "{who} {what}: {v:?}");
            assert!(!v.fec, "{who} {what}: {v:?}");
            if h.status().pipeline_running {
                assert_eq!(v.encoder_bitrate_bps, QUALITY_BPS, "{who} {what}: {v:?}");
            }
        }
    };
    assert!(wait_for(Duration::from_secs(5), || a
        .adapt_view()
        .encoder_bitrate_bps
        == QUALITY_BPS));
    check("before");
    std::thread::sleep(Duration::from_millis(1500));
    px.black_out(Duration::from_millis(1500));
    // The enabled adapter reacts within a few seconds of the black-out on an unloaded machine;
    // sample for 10 s throughout.
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        check("after black-out");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(a.status().state, SessionState::Connected);
    hang_up(&a, &b);
    a.shutdown();
    b.shutdown();
}

// ---------------------------------------------------------------------------
// Stale peer report
// ---------------------------------------------------------------------------

fn lossy_report(lost_of_50: u16, tag: u16) -> ReceiverReport {
    ReceiverReport {
        interval_ms: 1000,
        expected: 50,
        received: 50 - lost_of_50,
        // Varied so the test can see the RX thread store each injected report.
        jitter_ms: tag,
        ..ReceiverReport::default()
    }
}

/// A real pipeline (fake device) whose network input is fed by the test. One lossy peer report
/// switches FEC on; when no further report arrives, the adapter does not re-read it (each report
/// counts once): the loss estimate ages out on the clean local path and the encoder returns to `Quality`
/// 64 kbps. Fresh lossy reports are still used (FEC on again).
#[test]
fn stale_peer_report_ages_out() {
    let settings = AdaptSettings::default();
    let mut ctl = Controller::new();
    ctl.set_jitter_policy_factory(settings.jitter_policy_factory())
        .unwrap();
    let (out, _out_rx) = mem_link(64);
    let (mut inject, rx) = mem_link(64);
    let channels = DatagramChannels {
        sender: Box::new(out),
        receiver: Box::new(rx),
    };
    let mut backend = FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    let cfg = PipelineConfig {
        mmcss: false,
        ..PipelineConfig::default()
    };
    ctl.start_pipeline(&mut backend, channels, None, cfg)
        .unwrap();
    let mut adapter = settings.encoder_adapter().unwrap();
    let t5 = Duration::from_secs(5);
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_frames
        > 10));

    let mut send_report = |ctl: &Controller, r: ReceiverReport| {
        let mut buf = [0u8; 64];
        let n = encode_receiver_report(0, &r, &mut buf).unwrap();
        let _ = inject.try_send(&buf[..n]);
        assert!(
            wait_until(t5, || ctl.pipeline().unwrap().snapshot().peer_report
                == Some(r)),
            "report not received by RX"
        );
    };
    // Clean local path (QUIC sees no loss, no queue).
    let mut sent = 0u64;
    let mut path = || {
        sent += 50;
        Some(PathStats {
            rtt_us: 20_000,
            min_rtt_us: 20_000,
            sent_packets: sent,
            ..PathStats::default()
        })
    };
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);

    // One 20 % report, then silence from the peer.
    send_report(&ctl, lossy_report(10, 1));
    adapter.tick(at(0), &mut ctl, path());
    assert!(adapter.controller().fec(), "FEC did not switch on");
    assert_eq!(
        adapter.controller().current().profile,
        CodecProfile::Resilient
    );
    let mut recovered_at = None;
    for s in 1..=40u64 {
        adapter.tick(at(s), &mut ctl, path());
        let c = adapter.controller();
        if recovered_at.is_none() && !c.fec() && c.current().bitrate_bps == QUALITY_BPS {
            recovered_at = Some(s);
            break;
        }
    }
    let recovered_at = recovered_at.unwrap_or_else(|| {
        panic!(
            "stale report pinned the rate: {:?} filtered={}‰ stats={:?}",
            adapter.controller().current(),
            adapter.controller().filtered_loss_permille(),
            adapter.controller().stats()
        )
    });
    eprintln!(
        "stale report aged out: back to 64 kbps after {recovered_at} s without reports \
         (stale evaluations {})",
        adapter.stale_report_evals()
    );
    assert!(adapter.stale_report_evals() >= 1);
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .encoder_bitrate_bps
        == QUALITY_BPS));

    // Fresh reports are still used: a new lossy report switches FEC on again.
    let base = recovered_at + 1;
    for (k, s) in (base..base + 3).enumerate() {
        send_report(&ctl, lossy_report(10, 10 + k as u16));
        adapter.tick(at(s), &mut ctl, path());
    }
    assert!(adapter.controller().fec(), "fresh lossy report ignored");
    ctl.stop_pipeline();
}
