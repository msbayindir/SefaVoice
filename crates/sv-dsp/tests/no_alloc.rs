//! Sıcak yolda 0 allocation: giden zincir (sonora ve nnnoiseless motorlarıyla; kip değişimi,
//! susturma ve sayısal sessizlik dahil) ve gelen zincir `assert_no_alloc` altında
//! (debug'da allocation = süreç durur). Kurulum (allocation yapar) korumanın dışındadır.

#![cfg(debug_assertions)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use common::synth::{add, speech_like, white};
use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{NsMode, RxContext, TxContext};
use sv_dsp::chain::{DspConfig, DspControl, NsEngineKind, build_rx_chain, build_tx_chain};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const CANARY_ENV: &str = "SV_DSP_ALLOC_CANARY";

/// Yalnız [`alloc_guard_is_armed`] tarafından alt süreçte çalıştırılır.
#[test]
#[ignore = "alt süreç kanaryası; alloc_guard_is_armed çalıştırır"]
fn alloc_canary() {
    if std::env::var_os(CANARY_ENV).is_some() {
        let v = assert_no_alloc(|| std::hint::black_box(vec![1u8; 64]));
        println!("CANARY-SURVIVED {}", v.len());
    }
}

/// Koruma gerçekten devrede mi (allocation alt süreci durdurmalı).
#[test]
fn alloc_guard_is_armed() {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "alloc_canary",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CANARY_ENV, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "kanarya hayatta kaldı: {stdout}");
    assert!(!stdout.contains("CANARY-SURVIVED"));
}

#[test]
fn tx_chain_hot_path_does_not_allocate() {
    let n = 3 * 48_000;
    let sp = speech_like(n, 41, -20.0);
    let x = add(&sp.x, &white(n, 42, -40.0));
    for engine in [NsEngineKind::Sonora, NsEngineKind::Nnnoiseless] {
        let control = DspControl::new(NsMode::Light);
        let cfg = DspConfig {
            engine,
            ..DspConfig::default()
        };
        let mut chain = build_tx_chain(&cfg, &control).unwrap();
        let mut block = AudioFrame::silence(BLOCK_10MS).unwrap();
        let mut blocks = 0u32;
        assert_no_alloc(|| {
            for (k, chunk) in x.chunks(BLOCK_10MS).enumerate() {
                // Kip değişimi (UI thread'inin yapacağı atomik yazma) ses yolunda.
                if k % 40 == 20 {
                    control.set_mode(if control.mode() == NsMode::Raw {
                        NsMode::Light
                    } else {
                        NsMode::Raw
                    });
                }
                let muted = (100..150).contains(&k);
                let b = block.as_mut_slice();
                if muted {
                    b.fill(0.0);
                } else {
                    b.copy_from_slice(chunk);
                }
                // Denormal ve sonlu olmayan girdi de.
                if k == 160 {
                    b[0] = 1e-35;
                    b[1] = f32::NAN;
                }
                let ctx = TxContext {
                    timestamp: (k * BLOCK_10MS) as u32,
                    muted,
                };
                let _ = chain.process(&mut block, &ctx);
                blocks += 1;
            }
            chain.reset();
        });
        assert_eq!(blocks as usize, n / BLOCK_10MS, "{engine:?}");
    }
}

#[test]
fn rx_chain_hot_path_does_not_allocate() {
    let mut chain = build_rx_chain();
    let mut block = AudioFrame::silence(BLOCK_10MS).unwrap();
    assert_no_alloc(|| {
        for k in 0..500u32 {
            block.as_mut_slice().fill(1e-34);
            let ctx = RxContext {
                timestamp: k * 480,
                concealed: k % 7 == 0,
                peer_ns_applied: k % 2 == 0,
            };
            let _ = chain.process(&mut block, &ctx);
        }
    });
    assert!(block.as_slice().iter().all(|s| *s == 0.0));
}
