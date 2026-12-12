//! Panik enjeksiyonu (ADR-010): pipeline thread'i panikte yeniden başlar, süreç yaşar;
//! susturma gibi kalıcı durum korunur; bütçe aşılırsa thread durur, süreç ve diğer thread
//! sürer.
//!
//! Bu ikili `AllocDisabler` kurmaz: debug'da RT bölgesindeki panik (panik yükü ayırır)
//! `AllocDisabler` altında süreci durdururdu (pipeline modül belgesindeki sınırlama;
//! release'de `assert_no_alloc` kapalıdır).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::AudioFrame;
use sv_core::pipeline::{
    PipelineCommand, PipelineThread, RxChain, RxContext, RxStage, StageStatus, TxChain, TxContext,
    TxStage,
};
use sv_engine::controller::Controller;
use sv_engine::pipeline::{Pipeline, PipelineConfig, PipelineEvent, RestartPolicy};

const T5: Duration = Duration::from_secs(5);

/// `after` blok sonra panikleyen aşama.
struct Bomb {
    left: u32,
    fired: Arc<AtomicU32>,
}

impl TxStage for Bomb {
    fn name(&self) -> &'static str {
        "bomb"
    }
    fn process(&mut self, _block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        if self.left == 0 {
            self.fired.fetch_add(1, Ordering::SeqCst);
            panic!("enjekte edilen TX paniği");
        }
        self.left -= 1;
        StageStatus::Processed
    }
}

impl RxStage for Bomb {
    fn name(&self) -> &'static str {
        "bomb"
    }
    fn process(&mut self, _block: &mut AudioFrame, _ctx: &RxContext) -> StageStatus {
        if self.left == 0 {
            self.fired.fetch_add(1, Ordering::SeqCst);
            panic!("enjekte edilen RX paniği");
        }
        self.left -= 1;
        StageStatus::Processed
    }
}

fn tx_bomb(fired: &Arc<AtomicU32>) -> PipelineCommand {
    let mut chain = TxChain::new();
    assert!(
        chain
            .pre_ns
            .push(Box::new(Bomb {
                left: 5,
                fired: fired.clone()
            }))
            .is_ok()
    );
    PipelineCommand::ReplaceTxChain(Box::new(chain))
}

fn rx_bomb(fired: &Arc<AtomicU32>) -> PipelineCommand {
    let mut chain = RxChain::new();
    assert!(
        chain
            .stages
            .push(Box::new(Bomb {
                left: 5,
                fired: fired.clone()
            }))
            .is_ok()
    );
    PipelineCommand::ReplaceRxChain(Box::new(chain))
}

fn start(policy: RestartPolicy) -> (FakeBackend, Pipeline) {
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
        restart: policy,
        ..PipelineConfig::default()
    };
    let p = Pipeline::start(&mut backend, mem_loop(), None, cfg).unwrap();
    (backend, p)
}

#[test]
fn tx_and_rx_panics_restart_threads_and_audio_continues() {
    let (_backend, mut p) = start(RestartPolicy::default());
    assert!(wait_until(T5, || p.snapshot().rx_played > 10));
    let fired = Arc::new(AtomicU32::new(0));

    assert!(p.send(tx_bomb(&fired)).is_ok());
    assert!(wait_until(T5, || p.snapshot().tx_restarts == 1));
    assert_eq!(fired.load(Ordering::SeqCst), 1);
    assert_eq!(
        p.poll_event(),
        Some(PipelineEvent::Restarted {
            thread: PipelineThread::Tx,
            restarts: 1
        })
    );
    // Yeniden başlayan TX boş zincirle sürer: frame'ler akmaya devam eder.
    let f = p.snapshot().tx_frames;
    assert!(wait_until(T5, || p.snapshot().tx_frames > f + 20));

    assert!(p.send(rx_bomb(&fired)).is_ok());
    assert!(wait_until(T5, || p.snapshot().rx_restarts == 1));
    let b = p.snapshot().rx_blocks;
    assert!(wait_until(T5, || p.snapshot().rx_blocks > b + 20));
    assert!(p.is_alive(PipelineThread::Tx) && p.is_alive(PipelineThread::Rx));
    p.shutdown();
}

/// Susturma panikten sonra da korunur (gizlilik): yeniden başlayan TX ses göndermez.
#[test]
fn mute_survives_tx_restart() {
    let (_backend, mut p) = start(RestartPolicy::default());
    assert!(wait_until(T5, || p.snapshot().tx_frames > 10));
    assert!(p.send(PipelineCommand::SetMuted(true)).is_ok());
    assert!(wait_until(T5, || p.snapshot().tx_silence_packets == 3));
    let fired = Arc::new(AtomicU32::new(0));
    assert!(p.send(tx_bomb(&fired)).is_ok());
    assert!(wait_until(T5, || p.snapshot().tx_restarts == 1));
    let frames = p.snapshot().tx_frames;
    std::thread::sleep(Duration::from_millis(400));
    let s = p.snapshot();
    assert_eq!(s.tx_frames, frames, "panikten sonra susturma kayboldu");
    // Yeniden başlatma susmadan başlar: yeni SILENCE paketi de üretilmez.
    assert_eq!(s.tx_silence_packets, 3);
    p.shutdown();
}

/// Bütçe aşımı: thread durur (`GaveUp`), süreç ve diğer thread sürer; denetleyici
/// `EngineEvent::PipelineRestarted` yayar.
#[test]
fn restart_budget_exhaustion_stops_thread_not_process() {
    let policy = RestartPolicy {
        max_restarts: 2,
        window: Duration::from_secs(60),
        backoff: Duration::from_millis(5),
    };
    let (_backend, p) = start(policy);
    let mut c = Controller::new();
    c.attach(p).unwrap();
    let fired = Arc::new(AtomicU32::new(0));
    for i in 1..=3u32 {
        let pl = c.pipeline_mut().unwrap();
        assert!(pl.send(tx_bomb(&fired)).is_ok());
        assert!(wait_until(T5, || fired.load(Ordering::SeqCst) == i));
        std::thread::sleep(Duration::from_millis(50));
    }
    let pl = c.pipeline().unwrap();
    assert!(wait_until(T5, || !pl.is_alive(PipelineThread::Tx)));
    assert!(pl.is_alive(PipelineThread::Rx), "RX sürmeli");
    assert_eq!(pl.snapshot().tx_restarts, 3);
    c.poll();
    let mut restarted = 0;
    while let Some(ev) = c.next_event() {
        if matches!(
            ev,
            sv_core::engine::EngineEvent::PipelineRestarted {
                thread: PipelineThread::Tx,
                ..
            }
        ) {
            restarted += 1;
        }
    }
    assert!(restarted >= 1, "PipelineRestarted olayı yok");
    // RX canlılığını sürdürür (render uyandırmaları sürüyor).
    let b = c.pipeline().unwrap().snapshot().rx_blocks;
    assert!(wait_until(T5, || c
        .pipeline()
        .unwrap()
        .snapshot()
        .rx_blocks
        > b + 10));
    c.stop_pipeline();
}
