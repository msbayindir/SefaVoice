//! T008 kademe A: gerçek DSP zinciri (`sv-dsp`, `Hafif` ve `Ham`) pipeline'a bağlıyken
//! gizlilik kuralı ve uçtan uca akış (sahte cihaz, deterministik sim).
//!
//! Gizlilik: "susturma/sağırlık etkinken yakalanan hiçbir örnek gönderilmez" (REVIEW
//! T005-B1), NS + AGC2 + limiter zinciri ve onun gecikme beyanıyla (334 / 480 örnek)
//! yeniden doğrulanır. Yöntem `privacy.rs` ile aynı: susturma pencerelerinde 3,7 kHz işaret
//! tonu; alıcı çıkışında Goertzel. Zincir gecikmeli olduğundan içerik denetimi esastır.
//! NS durağan tonu zamanla bastırabileceği için denetimin dişleri her zincirde ayrıca
//! sınanır (susturulmayan işaret alıcıda görülmeli).
//!
//! Debug'da `AllocDisabler` küresel ayırıcıdır (sıcak yol `rt_section` içinde): zincirin
//! pipeline içinde allocation yapmadığı da böylece sınanır.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

mod common;

use std::sync::Arc;

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_core::pipeline::{NsMode, PipelineCommand, PttConfig};
use sv_dsp::chain::{DspConfig, DspControl, NsEngineKind, build_tx_chain};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const RATE: usize = 48_000;
const BLOCK: usize = 480;
const MARK_HZ: f64 = 3_700.0;

type Windows = Vec<(usize, usize)>;

/// Konuşma benzeri (genlik modülasyonlu, iki harmonikli) ses; işaret pencerelerinde 3,7 kHz.
fn marked_signal(total_steps: usize, windows: &[(usize, usize)]) -> FakeSignal {
    let mut v = Vec::with_capacity(total_steps * BLOCK);
    for k in 0..total_steps {
        let marked = windows.iter().any(|(a, b)| (*a..*b).contains(&k));
        for i in 0..BLOCK {
            let n = (k * BLOCK + i) as f64;
            let t = n / RATE as f64;
            let s = if marked {
                0.3 * (std::f64::consts::TAU * MARK_HZ * t).sin()
            } else {
                let env = 0.5 + 0.5 * (std::f64::consts::TAU * 4.0 * t).sin().abs();
                env * (0.2 * (std::f64::consts::TAU * 180.0 * t).sin()
                    + 0.1 * (std::f64::consts::TAU * 540.0 * t).sin())
            };
            v.push(s as f32);
        }
    }
    FakeSignal::Samples(Arc::from(v))
}

fn sim(total_steps: usize, windows: &[(usize, usize)], ptt: PttConfig) -> SimCall {
    SimCall::new(SimConfig {
        signal: marked_signal(total_steps + 10, windows),
        ptt,
        tap_seconds: (total_steps / 100 + 1) as u32,
        ..SimConfig::default()
    })
}

fn install(s: &mut SimCall, engine: NsEngineKind, mode: NsMode) -> u32 {
    let cfg = DspConfig {
        engine,
        ..DspConfig::default()
    };
    let chain = build_tx_chain(&cfg, &DspControl::new(mode)).unwrap();
    let latency = chain.latency_samples();
    s.tx_cmd(PipelineCommand::ReplaceTxChain(chain));
    latency
}

fn worst_marker(s: &mut SimCall) -> f64 {
    s.drain_tap()
        .chunks(960)
        .map(|w| tone_amplitude(w, RATE as f64, MARK_HZ))
        .fold(0.0, f64::max)
}

const CHAINS: [(NsEngineKind, NsMode); 3] = [
    (NsEngineKind::Sonora, NsMode::Light),
    (NsEngineKind::Nnnoiseless, NsMode::Light),
    (NsEngineKind::Sonora, NsMode::Raw),
];

/// Denetimin dişleri: zincir bağlıyken susturulmayan işaret tonu alıcıda görülür ve zincir
/// gerçekten çalışır (gecikme beyanı, NS bayrağı).
#[test]
fn canary_marker_passes_chain_when_not_muted() {
    for (engine, mode) in CHAINS {
        let w: Windows = vec![(150, 200)];
        let mut s = sim(300, &w, PttConfig::default());
        let latency = install(&mut s, engine, mode);
        s.run_ms(3_000);
        assert!(s.tx.latency_samples() >= latency);
        let sent = s.sent();
        let audio = sent.iter().filter(|p| !p.silence).count();
        assert!(audio > 100, "{engine:?}/{mode:?}: ses gitmedi ({audio})");
        // NS bayrağı yalnız Hafif'te.
        let ns = sent.iter().filter(|p| !p.silence && p.ns).count();
        if mode == NsMode::Raw {
            assert_eq!(ns, 0, "{engine:?}/{mode:?}");
        } else {
            assert!(ns > 100, "{engine:?}/{mode:?}: NS bayrağı {ns}");
        }
        let worst = worst_marker(&mut s);
        assert!(
            worst >= 0.03,
            "{engine:?}/{mode:?}: denetim işaret tonunu görmedi ({worst:.3})"
        );
    }
}

/// Susturma pencerelerinde yakalanan ses (işaret) zincir bağlıyken de gönderilmez; PTT'li
/// ve PTT'siz, kısa ve uzun pencereler.
#[test]
fn muted_audio_never_leaks_through_dsp_chain() {
    for (engine, mode) in CHAINS {
        for ptt_cfg in [
            PttConfig::default(),
            PttConfig {
                enabled: true,
                preroll_ms: 100,
                tail_ms: 180,
            },
        ] {
            let w: Windows = vec![(150, 200), (260, 263), (300, 330)];
            let mut s = sim(450, &w, ptt_cfg);
            install(&mut s, engine, mode);
            if ptt_cfg.enabled {
                s.tx_cmd(PipelineCommand::PttGate(true));
            }
            for k in 0..450usize {
                for (a, b) in &w {
                    if k == *a {
                        s.tx_cmd(PipelineCommand::SetMuted(true));
                    }
                    if k == *b {
                        s.tx_cmd(PipelineCommand::SetMuted(false));
                    }
                }
                s.step();
            }
            let sent = s.sent();
            let after = sent
                .iter()
                .filter(|p| !p.silence && u64::from(p.ts) >= (340 * BLOCK) as u64)
                .count();
            assert!(
                after > 30,
                "{engine:?}/{mode:?}: susturma sonrası ses {after}"
            );
            let worst = worst_marker(&mut s);
            assert!(
                worst < 0.03,
                "{engine:?}/{mode:?}/ptt={}: alıcıda işaret tonu {worst:.3}",
                ptt_cfg.enabled
            );
        }
    }
}

/// Kısa susturma (20 ms): gönderilen her ses paketinin **içerdiği girdi aralığı** (zincir
/// gecikmesi kadar geride: `[ts − L, ts + 960 − L)`) susturma penceresiyle kesişmez ve
/// alıcıda işaret yoktur. L = zincirin beyanı (`sv-dsp/tests/latency.rs` ile ölçülüp
/// sabitlendi). L < 480 olduğundan susturma öncesi gecikme hattı içeriği susturma sırasında
/// (kirli frame'lerde) boşalır; açılıştaki tutma (`unmute_hold`) bu zincirde ek güvenliktir.
#[test]
fn short_mute_through_delayed_chain_never_sends_muted_input() {
    for (engine, mode) in CHAINS {
        let w: Windows = vec![(200, 202)];
        let mut s = sim(400, &w, PttConfig::default());
        let latency = install(&mut s, engine, mode) as u64;
        s.run_ms(2_000);
        s.tx_cmd(PipelineCommand::SetMuted(true));
        s.run_ms(20);
        s.tx_cmd(PipelineCommand::SetMuted(false));
        s.run_ms(1_000);
        let sent = s.sent();
        let (ms, me) = ((200 * BLOCK) as u64, (202 * BLOCK) as u64);
        for p in sent.iter().filter(|p| !p.silence) {
            let a = u64::from(p.ts).saturating_sub(latency);
            let b = u64::from(p.ts) + 960 - latency;
            assert!(
                b <= ms || a >= me,
                "{engine:?}/{mode:?}: susturma sırasında yakalanan girdi gönderildi: ts {}",
                p.ts
            );
        }
        assert!(
            sent.iter()
                .any(|p| !p.silence && u64::from(p.ts) >= me + latency)
        );
        let worst = worst_marker(&mut s);
        assert!(
            worst < 0.03,
            "{engine:?}/{mode:?}: alıcıda işaret {worst:.3}"
        );
    }
}

/// Kip değişimi pipeline içinde (atomik, zincir değişmeden): ses akışı kesilmez, NS bayrağı
/// kipe uyar, deadline kaçırma yok.
#[test]
fn runtime_mode_switch_inside_pipeline() {
    let mut s = sim(400, &[], PttConfig::default());
    let control = DspControl::new(NsMode::Light);
    let chain = build_tx_chain(&DspConfig::default(), &control).unwrap();
    s.tx_cmd(PipelineCommand::ReplaceTxChain(chain));
    s.run_ms(1_000);
    control.set_mode(NsMode::Raw);
    s.run_ms(1_000);
    control.set_mode(NsMode::Light);
    s.run_ms(1_000);
    let sent = s.sent();
    let audio: Vec<_> = sent.iter().filter(|p| !p.silence).collect();
    assert!(audio.len() > 140, "ses {}", audio.len());
    let in_range = |a: usize, b: usize| {
        audio
            .iter()
            .filter(|p| (a * BLOCK..b * BLOCK).contains(&(p.ts as usize)))
            .collect::<Vec<_>>()
    };
    assert!(in_range(20, 95).iter().all(|p| p.ns));
    assert!(in_range(110, 195).iter().all(|p| !p.ns));
    assert!(in_range(210, 295).iter().all(|p| p.ns));
    // Sıra numaraları kesintisiz (kip değişimi paket düşürmez).
    for w in audio.windows(2) {
        assert_eq!(w[1].seq, w[0].seq.wrapping_add(1));
    }
}
