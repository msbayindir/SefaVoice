//! T012-E: seviye ölçümü ve NS düşüş gözlemi gerçek TX/RX çekirdeklerinde (deterministik sim).
//!
//! Ölçüm aşamaları genişleme noktalarıyla (`TxChain::post_ns`, `RxChain::stages`,
//! `TxChain::noise_suppressor`) bağlanır; `pipeline.rs` değişmez. Debug'da `AllocDisabler`
//! küresel ayırıcıdır ve sim adımları `rt_section` içindedir: ölçüm aşamalarının sıcak yolda
//! allocation yapmadığı böylece sınanır. TX/RX süre histogramları da kayıt almaya devam eder.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_core::audio::AudioFrame;
use sv_core::pipeline::{
    NoiseSuppressor, NsMode, PipelineCommand, RxChain, StageStatus, TxChain, TxContext,
};
use sv_dsp::chain::{DspConfig, DspControl, build_rx_chain, build_tx_chain};
use sv_engine::meter::{LevelMeter, NsWatch, attach_rx_meter, attach_tx_meter, watch_ns};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

struct Meters {
    tx: Arc<LevelMeter>,
    rx: Arc<LevelMeter>,
    ns: Arc<NsWatch>,
}

fn install(s: &mut SimCall, mut tx: Box<TxChain>, mut rx: Box<RxChain>) -> Meters {
    let m = Meters {
        tx: Arc::new(LevelMeter::new()),
        rx: Arc::new(LevelMeter::new()),
        ns: Arc::new(NsWatch::new()),
    };
    watch_ns(&mut tx, &m.ns);
    assert!(attach_tx_meter(&mut tx, &m.tx));
    assert!(attach_rx_meter(&mut rx, &m.rx));
    s.tx_cmd(PipelineCommand::ReplaceTxChain(tx));
    s.rx_cmd(PipelineCommand::ReplaceRxChain(rx));
    m
}

fn sim(amplitude: f32) -> SimCall {
    SimCall::new(SimConfig {
        signal: FakeSignal::Sine {
            freq_hz: 300.0,
            amplitude,
        },
        ..SimConfig::default()
    })
}

/// Gerçek DSP zinciri (sonora `Hafif`) bağlıyken: giden ve gelen ses ölçülür, susturma
/// bayrağı yayımlanır, sağırlaştırmada gelen ölçüm durur (gösterge gizlenir), süre
/// histogramları kayıt almaya devam eder, NS düşüşü yok.
#[test]
fn meters_follow_real_pipeline_audio() {
    let mut s = sim(0.3);
    let tx = build_tx_chain(&DspConfig::default(), &DspControl::new(NsMode::Light)).unwrap();
    let m = install(&mut s, tx, build_rx_chain());
    assert_eq!(m.tx.read(), None, "henüz ölçüm yok");
    s.run_ms(2_000);

    let t = m.tx.read().unwrap();
    assert!(t.seq >= 150, "TX blokları ölçülmedi: {t:?}");
    assert!(t.speaking && !t.muted, "{t:?}");
    assert!(t.rms > 0.02 && t.peak > 0.05, "{t:?}");
    let r = m.rx.read().unwrap();
    assert!(r.seq >= 100, "RX blokları ölçülmedi: {r:?}");
    assert!(r.speaking, "{r:?}");
    assert!(r.peak > 0.02, "{r:?}");
    assert_eq!(m.ns.fallbacks(), 0, "sonora süre koruması bildirmez");
    let tx_frames = s.metrics.tx_histogram().count();
    let rx_frames = s.metrics.rx_histogram().count();
    assert!(tx_frames > 50 && rx_frames > 50, "{tx_frames} {rx_frames}");

    // Susturma: zincire sıfır verilir; ölçer "susturuldu" yayımlar, konuşma yok.
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(500);
    let t = m.tx.read().unwrap();
    assert!(t.muted && !t.speaking, "{t:?}");
    assert_eq!(t.rms, 0.0);
    // Karşı taraf sessizlik alır: konuşma göstergesi bekleme süresinden sonra söner.
    s.run_ms(1_000);
    let r = m.rx.read().unwrap();
    assert!(!r.speaking, "{r:?}");

    // Sağırlaştırma: gelen zincir çalışmaz, ölçüm sayacı durur.
    s.rx_cmd(PipelineCommand::SetDeafened(true));
    s.run_ms(100);
    let before = m.rx.read().unwrap().seq;
    s.run_ms(500);
    assert_eq!(m.rx.read().unwrap().seq, before, "sağırken ölçüm sürmemeli");
    assert!(s.metrics.tx_histogram().count() > tx_frames);
}

/// Sessiz mikrofon: ölçülür (gösterge görünür) ama "konuşuyor" değildir.
#[test]
fn silence_is_measured_but_not_speech() {
    let mut s = sim(0.0);
    let m = install(&mut s, Box::new(TxChain::new()), Box::new(RxChain::new()));
    s.run_ms(1_000);
    let t = m.tx.read().unwrap();
    assert!(t.seq > 50 && !t.speaking && t.rms < 1e-4, "{t:?}");
}

/// Sahte NS: `after` bloktan sonra süre koruması bildirir.
struct FallingNs {
    blocks: Arc<AtomicU32>,
    after: u32,
}

impl NoiseSuppressor for FallingNs {
    fn mode(&self) -> NsMode {
        NsMode::Light
    }
    fn latency_samples(&self) -> u32 {
        0
    }
    fn suppress(&mut self, _block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        let n = self.blocks.fetch_add(1, Ordering::Relaxed);
        if n >= self.after {
            StageStatus::DeadlineFallback
        } else {
            StageStatus::Processed
        }
    }
    fn reset(&mut self) {}
}

/// NS süre koruması pipeline içinde bildirilince gözlem bir kez sayar (arayüz uyarısının
/// kaynağı); motor çalışmaya devam eder.
#[test]
fn ns_fallback_is_observed_inside_pipeline() {
    let mut s = sim(0.3);
    let blocks = Arc::new(AtomicU32::new(0));
    let mut tx = Box::new(TxChain::new());
    tx.noise_suppressor = Some(Box::new(FallingNs {
        blocks: Arc::clone(&blocks),
        after: 50,
    }));
    let m = install(&mut s, tx, Box::new(RxChain::new()));
    s.run_ms(300);
    assert_eq!(m.ns.fallbacks(), 0);
    s.run_ms(1_000);
    assert!(blocks.load(Ordering::Relaxed) > 100);
    assert_eq!(m.ns.fallbacks(), 1);
    assert!(m.ns.active());
    // Ses gitmeye devam eder.
    assert!(s.sent().iter().filter(|p| !p.silence).count() > 50);
}
