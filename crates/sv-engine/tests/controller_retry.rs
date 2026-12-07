//! Denetleyici: dolu komut kuyruğunda kapalı-güvenli medya (REVIEW T005-B4) ve panik sonrası
//! zincir/politika kurucularının yeniden uygulanması (REVIEW T005-B5c); `ReplaceJitterPolicy`
//! yönlendirmesi (B10).
//!
//! Bu ikili `AllocDisabler` kurmaz: panik enjeksiyonu (restart.rs ile aynı gerekçe) ve
//! testteki bloklayan aşama RT kuralına bilerek uymaz.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::AudioFrame;
use sv_core::engine::SessionCommand;
use sv_core::pipeline::{
    EncoderParams, PipelineCommand, PttConfig, RxChain, RxContext, RxStage, StageStatus, TxChain,
    TxContext, TxStage,
};
use sv_engine::controller::{Controller, ControllerError, TxChainContext};
use sv_engine::pipeline::{AecReferenceConfig, COMMAND_QUEUE, Pipeline, PipelineConfig};
use sv_jitter::policy::FixedPolicy;

const T5: Duration = Duration::from_secs(5);

fn start(cfg: PipelineConfig) -> (FakeBackend, Pipeline) {
    let mut backend = FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    let p = Pipeline::start(&mut backend, mem_loop(), None, cfg).unwrap();
    (backend, p)
}

fn base_cfg() -> PipelineConfig {
    PipelineConfig {
        mmcss: false,
        ..PipelineConfig::default()
    }
}

/// TX thread'ini `hold` kalkana kadar aşama içinde tutar: komut kuyruğu tüketilmez.
struct Blocker {
    hold: Arc<AtomicBool>,
    entered: Arc<AtomicBool>,
}

impl TxStage for Blocker {
    fn name(&self) -> &'static str {
        "blocker"
    }
    fn process(&mut self, _block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        self.entered.store(true, Ordering::SeqCst);
        while self.hold.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        StageStatus::Processed
    }
}

struct ReleaseOnDrop(Arc<AtomicBool>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// TX thread'ini aşama içinde durdurur (kuyruk boş kalır); `hold`'u döndürür.
fn stall_tx(c: &mut Controller) -> Arc<AtomicBool> {
    let hold = Arc::new(AtomicBool::new(true));
    let entered = Arc::new(AtomicBool::new(false));
    let mut chain = TxChain::new();
    assert!(
        chain
            .pre_ns
            .push(Box::new(Blocker {
                hold: Arc::clone(&hold),
                entered: Arc::clone(&entered),
            }))
            .is_ok()
    );
    let p = c.pipeline_mut().unwrap();
    assert!(
        p.send(PipelineCommand::ReplaceTxChain(Box::new(chain)))
            .is_ok()
    );
    assert!(wait_until(T5, || entered.load(Ordering::SeqCst)));
    hold
}

/// N5 (ABA): susturulmuşken hızlı aç → sustur. TX ikisini de henüz uygulamadı; uygulanan bit
/// (eski susturma) istenenle aynı görünse de onay verilmez (kuyrukta bekleyen açma, uygulanınca
/// kısa süre ses gönderebilir). İkisi de uygulanınca onaylanır.
#[test]
fn rapid_mute_unmute_mute_is_not_confirmed_before_applied() {
    let (_b, p) = start(base_cfg());
    let mut c = Controller::new();
    c.attach(p).unwrap();
    c.handle_session(SessionCommand::SetMuted(true), None)
        .unwrap();
    assert!(wait_until(T5, || c.media_status().confirmed));
    assert!(c.media_status().applied.tx_muted);

    let hold = stall_tx(&mut c);
    // Panikte de TX bırakılsın (yoksa `c` düşerken thread birleştirmesi askıda kalır).
    let _release = ReleaseOnDrop(Arc::clone(&hold));
    c.handle_session(SessionCommand::SetMuted(false), None)
        .unwrap();
    c.handle_session(SessionCommand::SetMuted(true), None)
        .unwrap();
    let s = c.media_status();
    assert!(
        s.requested_tx_muted && s.applied.tx_muted && !s.pending,
        "{s:?}"
    );
    assert!(
        !s.confirmed,
        "kuyrukta uygulanmamış medya komutu varken onay verildi (ABA): {s:?}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(!c.media_status().confirmed);
    hold.store(false, Ordering::SeqCst);
    assert!(wait_until(T5, || c.media_status().confirmed));
    assert!(c.media_status().applied.tx_muted);
    c.stop_pipeline();
}

/// TX'i durdurur ve komut kuyruğunu doldurur; `hold`'u döndürür.
fn stall_and_fill_tx(c: &mut Controller) -> Arc<AtomicBool> {
    let hold = Arc::new(AtomicBool::new(true));
    let entered = Arc::new(AtomicBool::new(false));
    let mut chain = TxChain::new();
    assert!(
        chain
            .pre_ns
            .push(Box::new(Blocker {
                hold: Arc::clone(&hold),
                entered: Arc::clone(&entered),
            }))
            .is_ok()
    );
    let p = c.pipeline_mut().unwrap();
    assert!(
        p.send(PipelineCommand::ReplaceTxChain(Box::new(chain)))
            .is_ok()
    );
    assert!(wait_until(T5, || entered.load(Ordering::SeqCst)));
    let mut n = 0usize;
    while p
        .send(PipelineCommand::SetEncoderParams(EncoderParams::default()))
        .is_ok()
    {
        n += 1;
        assert!(n <= COMMAND_QUEUE, "kuyruk sınırsız görünüyor");
    }
    assert_eq!(n, COMMAND_QUEUE, "kuyruk boşken doldurulmalı");
    hold
}

#[test]
fn mute_with_full_queue_stays_pending_and_is_retried_until_applied() {
    let (_b, p) = start(base_cfg());
    let mut c = Controller::new();
    c.attach(p).unwrap();
    assert!(wait_until(T5, || c
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_frames
        > 10));
    assert!(wait_until(T5, || c.media_status().confirmed));

    let hold = stall_and_fill_tx(&mut c);
    let r = c.handle_session(SessionCommand::SetMuted(true), None);
    assert_eq!(r.unwrap_err(), ControllerError::PipelineBusy);
    let s = c.media_status();
    assert!(s.user_muted && s.requested_tx_muted);
    assert!(s.pending, "kirli bayrak yok: {s:?}");
    assert!(
        !s.confirmed,
        "pipeline uygulamadan 'susturuldu' gösterilemez: {s:?}"
    );
    assert!(!s.applied.tx_muted);
    // Kuyruk hâlâ dolu: poll yeniden dener, başarısız olur, kirli kalır.
    c.poll();
    assert!(c.media_status().pending);
    assert!(c.has_pending());

    hold.store(false, Ordering::SeqCst);
    assert!(
        wait_until(T5, || {
            c.poll();
            c.media_status().confirmed
        }),
        "{:?}",
        c.media_status()
    );
    let s = c.media_status();
    assert!(s.applied.tx_muted && !s.pending, "{s:?}");
    // Uygulandı: ses frame'i artık üretilmez.
    let f = c.pipeline().unwrap().snapshot().tx_frames;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(c.pipeline().unwrap().snapshot().tx_frames, f);
    c.stop_pipeline();
}

#[test]
fn deafen_with_full_queue_is_retried_on_both_threads() {
    let (_b, p) = start(base_cfg());
    let mut c = Controller::new();
    c.attach(p).unwrap();
    assert!(wait_until(T5, || c.media_status().confirmed));
    let hold = stall_and_fill_tx(&mut c);
    assert_eq!(
        c.handle_session(SessionCommand::SetDeafened(true), None)
            .unwrap_err(),
        ControllerError::PipelineBusy
    );
    // `SetDeafened` iki kuyruğa birden gider ya da hiçbirine: RX de uygulamadı.
    assert!(!c.media_status().applied.rx_deafened);
    hold.store(false, Ordering::SeqCst);
    assert!(wait_until(T5, || {
        c.poll();
        c.media_status().confirmed
    }));
    let s = c.media_status();
    assert!(s.applied.tx_deafened && s.applied.rx_deafened, "{s:?}");
    c.stop_pipeline();
}

#[test]
fn ptt_release_with_full_queue_is_retried_press_is_not() {
    let (_b, p) = start(base_cfg());
    let mut c = Controller::new();
    c.attach(p).unwrap();
    let ptt = PttConfig {
        enabled: true,
        ..PttConfig::default()
    };
    assert!(
        c.pipeline_mut()
            .unwrap()
            .send(PipelineCommand::SetPtt(ptt))
            .is_ok()
    );
    c.set_ptt_gate(true).unwrap();
    assert!(wait_until(T5, || c.media_status().applied.ptt_pressed));

    let hold = stall_and_fill_tx(&mut c);
    assert_eq!(
        c.set_ptt_gate(false).unwrap_err(),
        ControllerError::PipelineBusy
    );
    assert!(c.media_status().pending);
    assert!(!c.media_status().confirmed);
    c.poll();
    assert!(c.media_status().pending);
    hold.store(false, Ordering::SeqCst);
    assert!(wait_until(T5, || {
        c.poll();
        let s = c.media_status();
        !s.pending && !s.applied.ptt_pressed
    }));

    // Basma kuyruk doluyken reddedilir ve yeniden denenmez.
    let hold = stall_and_fill_tx(&mut c);
    assert_eq!(
        c.set_ptt_gate(true).unwrap_err(),
        ControllerError::PipelineBusy
    );
    assert!(!c.media_status().pending);
    hold.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    c.poll();
    assert!(
        !c.media_status().applied.ptt_pressed,
        "reddedilen basma sonradan uygulandı"
    );
    c.stop_pipeline();
}

/// `after` blok sonra bir kez panikleyen, sonra sayan aşama.
struct Counter {
    panic_after: Option<u32>,
    count: Arc<AtomicU32>,
}

impl Counter {
    fn step(&mut self) {
        if let Some(left) = self.panic_after.as_mut() {
            if *left == 0 {
                panic!("enjekte edilen panik");
            }
            *left -= 1;
        }
        self.count.fetch_add(1, Ordering::Relaxed);
    }
}

impl TxStage for Counter {
    fn name(&self) -> &'static str {
        "counter"
    }
    fn process(&mut self, _block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        self.step();
        StageStatus::Processed
    }
}

impl RxStage for Counter {
    fn name(&self) -> &'static str {
        "counter"
    }
    fn process(&mut self, _block: &mut AudioFrame, _ctx: &RxContext) -> StageStatus {
        self.step();
        StageStatus::Processed
    }
}

#[derive(Default)]
struct FactoryLog {
    tx_calls: AtomicU32,
    tx_restart_calls: AtomicU32,
    tx_with_reference: AtomicU32,
    rx_calls: AtomicU32,
    rx_restart_calls: AtomicU32,
    jitter_calls: AtomicU32,
    tx_count: Arc<AtomicU32>,
    rx_count: Arc<AtomicU32>,
}

/// TX ve RX paniklerinden sonra denetleyici son kurucuları yeniden uygular: yeni zincirler
/// çalışır, jitter hedefi yapılandırmadaki varsayılana (40 ms) düşmez, AEC okuyucusu yenilenir.
#[test]
fn restarted_threads_get_factories_reapplied() {
    let cfg = PipelineConfig {
        aec_reference: Some(AecReferenceConfig::default()),
        ..base_cfg()
    };
    assert_eq!(cfg.jitter_target_ms, 40);
    let (_b, p) = start(cfg);
    let log = Arc::new(FactoryLog::default());
    let mut c = Controller::new();

    let l = Arc::clone(&log);
    c.set_tx_chain_factory(Box::new(move |ctx: TxChainContext| {
        let n = l.tx_calls.fetch_add(1, Ordering::SeqCst);
        if ctx.after_restart {
            l.tx_restart_calls.fetch_add(1, Ordering::SeqCst);
        }
        if ctx.aec_reference.is_some() {
            l.tx_with_reference.fetch_add(1, Ordering::SeqCst);
        }
        let mut chain = TxChain::new();
        let stage = Counter {
            panic_after: (n == 0).then_some(20),
            count: Arc::clone(&l.tx_count),
        };
        assert!(chain.pre_ns.push(Box::new(stage)).is_ok());
        Some(Box::new(chain))
    }))
    .unwrap();
    let l = Arc::clone(&log);
    c.set_rx_chain_factory(Box::new(move |after_restart| {
        let n = l.rx_calls.fetch_add(1, Ordering::SeqCst);
        if after_restart {
            l.rx_restart_calls.fetch_add(1, Ordering::SeqCst);
        }
        let mut chain = RxChain::new();
        let stage = Counter {
            panic_after: (n == 0).then_some(40),
            count: Arc::clone(&l.rx_count),
        };
        assert!(chain.stages.push(Box::new(stage)).is_ok());
        Some(Box::new(chain))
    }))
    .unwrap();
    let l = Arc::clone(&log);
    c.set_jitter_policy_factory(Box::new(move |_| {
        l.jitter_calls.fetch_add(1, Ordering::SeqCst);
        Box::new(FixedPolicy::new(80, 60))
    }))
    .unwrap();
    // Pipeline bağlanmadan kurucu çağrılmaz.
    assert_eq!(log.tx_calls.load(Ordering::SeqCst), 0);
    c.attach(p).unwrap();
    assert_eq!(log.tx_calls.load(Ordering::SeqCst), 1);
    assert_eq!(log.tx_with_reference.load(Ordering::SeqCst), 1);
    assert_eq!(log.jitter_calls.load(Ordering::SeqCst), 1);

    // İlk zincirler panikler; poll yeniden kurar.
    assert!(wait_until(T5, || {
        c.poll();
        log.tx_calls.load(Ordering::SeqCst) == 2 && log.rx_calls.load(Ordering::SeqCst) == 2
    }));
    let s = c.pipeline().unwrap().snapshot();
    assert_eq!((s.tx_restarts, s.rx_restarts), (1, 1), "{s:?}");
    assert_eq!(log.tx_restart_calls.load(Ordering::SeqCst), 1);
    assert_eq!(log.rx_restart_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        log.tx_with_reference.load(Ordering::SeqCst),
        2,
        "AEC okuyucusu yenilenmedi"
    );
    assert!(wait_until(T5, || log.jitter_calls.load(Ordering::SeqCst) == 2));
    // Yeni zincirler çalışıyor.
    let (t, r) = (
        log.tx_count.load(Ordering::Relaxed),
        log.rx_count.load(Ordering::Relaxed),
    );
    assert!(wait_until(T5, || log.tx_count.load(Ordering::Relaxed)
        > t + 20
        && log.rx_count.load(Ordering::Relaxed) > r + 20));
    // Jitter politikası yeniden uygulandı (yeniden başlayan RX varsayılan 40 ms ile kurulur).
    assert!(
        wait_until(T5, || c.pipeline().unwrap().snapshot().jitter_target_ms
            == 80),
        "{:?}",
        c.pipeline().unwrap().snapshot().jitter_target_ms
    );
    assert!(!c.has_pending());
    c.stop_pipeline();
}

/// `ReplaceJitterPolicy` RX'e yönlenir (TX'e giderse `Returned::Command` olarak döner ve
/// `collect_returned` sayar).
#[test]
fn replace_jitter_policy_is_routed_to_rx() {
    let (_b, mut p) = start(base_cfg());
    assert!(wait_until(T5, || p.snapshot().jitter_target_ms == 40));
    assert!(
        p.send(PipelineCommand::ReplaceJitterPolicy(Box::new(
            FixedPolicy::new(100, 60)
        )))
        .is_ok()
    );
    assert!(wait_until(T5, || p.snapshot().jitter_target_ms == 100));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(p.collect_returned(), 0, "yanlış yönlenen komut");
    p.shutdown();
}
