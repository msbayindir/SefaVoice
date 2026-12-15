//! Sıcak yolda 0 allocation: giden zincir (kip değişimi, susturma ve sayısal sessizlik
//! dahil) ve gelen zincir `assert_no_alloc` altında (debug'da allocation = süreç durur).
//! Kurulum (allocation yapar) korumanın dışındadır.
//!
//! İki durum ayrı sınanır (T008-A F1):
//! - **aynı thread**: kurulum ve işleme aynı thread'de (derlemedeki tüm motorlar);
//! - **çapraz thread**: zincir A thread'inde kurulur, yeni bir B thread'inde işlenir (uygulama
//!   ve `call` böyle çalışır: zinciri kontrol thread'i kurar, ses thread'i işler). Ürün motoru
//!   sonora geçmelidir. nnnoiseless (yalnız `eval-engines`) bu durumda allocation yapar; bu
//!   belgelenmiş sınırlama alt süreçte açıkça sabitlenir (süreç durmalı).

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

/// Kip döngüsü (UI'ın yapacağı atomik yazma): Light → Strong → Raw → Light (T008-B1b: her
/// geçiş çifti — Ham↔Hafif, Hafif↔Güçlü, Güçlü↔Ham — ses yolunda allocation'sız).
fn next_mode(m: NsMode) -> NsMode {
    match m {
        NsMode::Light => NsMode::Strong,
        NsMode::Strong => NsMode::Raw,
        _ => NsMode::Light,
    }
}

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
fn tx_chain_hot_path_does_not_allocate_same_thread() {
    let n = 3 * 48_000;
    let sp = speech_like(n, 41, -20.0);
    let x = add(&sp.x, &white(n, 42, -40.0));
    for &engine in NsEngineKind::AVAILABLE {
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
                    control.set_mode(next_mode(control.mode()));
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

/// Zinciri `blocks` blok boyunca işler (kip değişimi, susturma, aşırı/sonlu olmayan girdi).
fn drive(chain: &mut sv_core::pipeline::TxChain, control: &DspControl, x: &[f32]) -> u32 {
    let mut block = AudioFrame::silence(BLOCK_10MS).unwrap();
    let mut blocks = 0u32;
    for (k, chunk) in x.chunks(BLOCK_10MS).enumerate() {
        if k % 40 == 20 {
            control.set_mode(next_mode(control.mode()));
        }
        let muted = (100..150).contains(&k);
        let b = block.as_mut_slice();
        if muted {
            b.fill(0.0);
        } else {
            b.copy_from_slice(chunk);
        }
        if k == 160 {
            b[0] = 1e-35;
            b[1] = f32::NAN;
            b[2] = 1e30;
            b[3] = f32::MAX;
        }
        let ctx = TxContext {
            timestamp: (k * BLOCK_10MS) as u32,
            muted,
        };
        let _ = chain.process(&mut block, &ctx);
        blocks += 1;
    }
    blocks
}

fn test_signal() -> Vec<f32> {
    let n = 3 * 48_000;
    let sp = speech_like(n, 41, -20.0);
    add(&sp.x, &white(n, 42, -40.0))
}

/// Ürün motorları: A thread'inde (test thread'i) kurulur, yeni B thread'inde işlenir.
#[test]
fn tx_chain_cross_thread_does_not_allocate() {
    let x = test_signal();
    let mut checked = 0;
    for &engine in NsEngineKind::AVAILABLE {
        if !engine.rt_safe_across_threads() {
            continue;
        }
        let control = DspControl::new(NsMode::Light);
        let cfg = DspConfig {
            engine,
            ..DspConfig::default()
        };
        let mut chain = build_tx_chain(&cfg, &control).unwrap();
        let xs = x.clone();
        let blocks = std::thread::spawn(move || {
            // B thread'inde korumanın dışında hiçbir ısıtma yapılmaz.
            assert_no_alloc(|| {
                let n = drive(&mut chain, &control, &xs);
                chain.reset();
                n
            })
        })
        .join()
        .unwrap();
        assert_eq!(blocks as usize, x.len() / BLOCK_10MS, "{engine:?}");
        checked += 1;
    }
    assert!(checked >= 1, "ürün motoru (sonora) sınanmadı");
}

/// `Güçlü` engine directly (T008-B1a), built on this thread and processed on a new one,
/// with the VAD's periodic internal reset forced inside the guarded region (20 ms period:
/// the reset path runs every other block) and the gate reset (`BlockProcessor::reset`).
#[test]
fn strong_engine_cross_thread_with_vad_resets_does_not_allocate() {
    use sv_dsp::chain::BlockProcessor;
    use sv_dsp::strong::StrongNs;
    let x = test_signal();
    for period_ms in [20, sv_dsp::strong::VAD_RESET_PERIOD_MS] {
        let mut s = StrongNs::with_vad_reset_period(period_ms);
        let xs = x.clone();
        let blocks = std::thread::spawn(move || {
            let mut out = [0.0f32; BLOCK_10MS];
            assert_no_alloc(|| {
                let mut n = 0u32;
                for (k, c) in xs.chunks(BLOCK_10MS).enumerate() {
                    if k == 150 {
                        s.reset();
                    }
                    let silent = [0.0f32; BLOCK_10MS];
                    let input = if (100..130).contains(&k) {
                        &silent[..]
                    } else {
                        c
                    };
                    n += u32::from(s.process(input, &mut out));
                }
                n
            })
        })
        .join()
        .unwrap();
        assert_eq!(blocks as usize, x.len() / BLOCK_10MS, "period {period_ms}");
    }
}

/// Fix rounds 1 and 2: the new internal state (onset detector with either sustain rule,
/// provisional opening, extra delay line, computed floor) does not allocate either. Every remedy shape
/// is built on this thread and processed on a new one, with garbage blocks (NaN/±inf/±1e30, subnormals),
/// silence, a mid-run reset, and a sharp click to fire the onset detector.
#[test]
fn strong_engine_param_variants_cross_thread_do_not_allocate() {
    use sv_dsp::chain::BlockProcessor;
    use sv_dsp::strong::{MAX_EXTRA_DELAY, Provisional, StrongNs, StrongParams, SustainRule};
    let x = test_signal();
    let prov = |sustain, rule| {
        Some(Provisional {
            gain_db: -6.0,
            confirm_ms: 30,
            rise_db: 12.0,
            sustain,
            rule,
        })
    };
    let anchored = |restarts| SustainRule::Anchored {
        drop_db: 12.0,
        restarts,
        mask_db: 20.0,
    };
    let variants = [
        StrongParams::SHIPPED,
        StrongParams::MERGED,
        StrongParams::LOOKAHEAD_480,
        StrongParams {
            floor_db: -12.0,
            provisional: prov(0, SustainRule::PeakRestart),
            extra_delay: 0,
        },
        StrongParams {
            floor_db: -15.0,
            provisional: prov(8, anchored(3)),
            extra_delay: MAX_EXTRA_DELAY,
        },
        StrongParams {
            floor_db: -24.0,
            provisional: prov(4, anchored(0)),
            extra_delay: 480,
        },
    ];
    for p in variants {
        let mut s = StrongNs::with_params(p);
        let xs = x.clone();
        let blocks = std::thread::spawn(move || {
            let mut out = [0.0f32; BLOCK_10MS];
            // NaN/±inf/±1e30 and subnormals: the engine sanitises both of its paths.
            let garbage = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e-39];
            assert_no_alloc(|| {
                let mut n = 0u32;
                for (k, c) in xs.as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
                    if k == 150 {
                        s.reset();
                    }
                    let mut b = [0.0f32; BLOCK_10MS];
                    if (100..130).contains(&k) {
                        // silence
                    } else if (60..63).contains(&k) {
                        for (i, v) in b.iter_mut().enumerate() {
                            *v = garbage[(i + k) % garbage.len()];
                        }
                    } else {
                        b.copy_from_slice(c);
                        if k % 40 == 7 {
                            b[200] += 0.5;
                            b[201] -= 0.4;
                        }
                    }
                    n += u32::from(s.process(&b, &mut out));
                }
                n
            })
        })
        .join()
        .unwrap();
        // Garbage blocks may report failure; every other block is processed.
        assert!(
            blocks as usize >= x.len() / BLOCK_10MS - 3,
            "{p:?}: {blocks}"
        );
    }
}

/// RX zinciri de çapraz thread.
#[test]
fn rx_chain_cross_thread_does_not_allocate() {
    let mut chain = build_rx_chain();
    std::thread::spawn(move || {
        let mut block = AudioFrame::silence(BLOCK_10MS).unwrap();
        assert_no_alloc(|| {
            for k in 0..200u32 {
                block
                    .as_mut_slice()
                    .fill(if k % 2 == 0 { 1e-34 } else { 1e30 });
                let _ = chain.process(&mut block, &RxContext::default());
            }
        });
    })
    .join()
    .unwrap();
}

#[cfg(feature = "eval-engines")]
const NN_CHILD_ENV: &str = "SV_DSP_NN_CROSS_THREAD";

/// Yalnız [`nnnoiseless_cross_thread_limitation_is_documented`] tarafından alt süreçte
/// çalıştırılır. `cold`: B thread'inde ısıtma yok (allocation beklenir, süreç durur);
/// `warm`: B thread'inde korumanın dışında bir blok işlenir (sonra allocation yok).
#[cfg(feature = "eval-engines")]
#[test]
#[ignore = "alt süreç; nnnoiseless_cross_thread_limitation_is_documented çalıştırır"]
fn nnnoiseless_cross_thread_child() {
    let Some(kind) = std::env::var_os(NN_CHILD_ENV) else {
        return;
    };
    let warm = kind == "warm";
    let x = test_signal();
    let control = DspControl::new(NsMode::Light);
    let cfg = DspConfig {
        engine: NsEngineKind::Nnnoiseless,
        ..DspConfig::default()
    };
    let mut chain = build_tx_chain(&cfg, &control).unwrap();
    std::thread::spawn(move || {
        if warm {
            let mut b = AudioFrame::silence(BLOCK_10MS).unwrap();
            let _ = chain.process(&mut b, &TxContext::default());
        }
        let n = assert_no_alloc(|| drive(&mut chain, &control, &x));
        println!("NN-CROSS-THREAD-SURVIVED {n}");
    })
    .join()
    .unwrap();
}

#[cfg(feature = "eval-engines")]
fn run_nn_child(kind: &str) -> (bool, String) {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "nnnoiseless_cross_thread_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(NN_CHILD_ENV, kind)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (
        out.status.success() && text.contains("NN-CROSS-THREAD-SURVIVED"),
        text,
    )
}

/// Belgelenmiş sınırlama (T008-A F1): nnnoiseless, kurulduğu thread'den farklı bir thread'de
/// ilk işlemede allocation yapar (easyfft thread-local önbelleği). Bu yüzden RT güvenli
/// sayılmaz ve ürün derlemelerine girmez. Aynı süreçte B thread'i önce (koruma dışında)
/// ısıtılırsa allocation görülmez: neden thread-local ısıtmadır.
#[cfg(feature = "eval-engines")]
#[test]
fn nnnoiseless_cross_thread_limitation_is_documented() {
    assert!(!NsEngineKind::Nnnoiseless.rt_safe_across_threads());
    let (cold_ok, cold) = run_nn_child("cold");
    assert!(
        !cold_ok,
        "nnnoiseless çapraz thread'de allocation yapmadı; sınırlama belgesi güncellenmeli:\n{cold}"
    );
    assert!(!cold.contains("NN-CROSS-THREAD-SURVIVED"));
    let (warm_ok, warm) = run_nn_child("warm");
    assert!(warm_ok, "B thread'i ısıtılınca da allocation var:\n{warm}");
}
