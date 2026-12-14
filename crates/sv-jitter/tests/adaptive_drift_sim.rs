//! T009 kabul 4'ün **benzetimi** (gerçek iki-PC testi değil): 60 dakika, ±200 ppm saat kayması,
//! uyarlamalı politika ([`AdaptivePolicy`]) + kayma denetleyicisi ([`DriftController`]). Duvar
//! saati yok; sahte saat ve tohumlu jitter.
//!
//! Model `drift_sim.rs` ile aynıdır (render talebiyle sürülen RX, analitik resampler); fark:
//! hedef sabit değil, politikanın o anki hedefi + yarım frame (rx.rs'in kullandığı tanım).
//! Ölçüt (yalnız düşük jitter, 0–15 ms): oturduktan sonra (ilk 60 s hariç) her 10 s'lik
//! ortalama toplam tamponlama hedefin ±10 ms içinde, tüm sürenin ortalama sapması ≤ 2 ms;
//! PLC/yeniden tamponlama yok. Yüksek jitter'de (0–60 ms) ±10 ms iddia edilmez. 1 s'lik
//! ortalamanın en büyük sapması ve anlık ±10 ms oranı raporlanır. Kayma katsayıları tek yerde:
//! [`DriftConfig::default`].
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use sv_core::net::datagram::{AudioFlags, AudioPacket};
use sv_jitter::buffer::{JitterBuffer, JitterConfig, JitterStats};
use sv_jitter::drift::{DriftConfig, DriftController};
use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy};

const FRAME: u32 = 960;
const RENDER_US: u64 = 10_000;
const RENDER_SAMPLES: f64 = 480.0;
const PAYLOAD: [u8; 2] = [0xF8, 0x01];

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

struct Outcome {
    stats: JitterStats,
    /// Oturduktan sonra 1 s'lik ortalama (toplam tamponlama − hedef) en büyük mutlak sapması.
    max_window_dev_ms: f64,
    /// Anlık |sapma| ≤ 10 ms olan render periyotlarının oranı (%).
    instant_within_10_pct: f64,
    mean_target_ms: f64,
    max_abs_correction_ppm: f64,
    /// 10 s'lik ortalama sapmanın en büyük mutlak değeri (ms).
    max_window10_dev_ms: f64,
    /// Tüm oturmuş sürenin ortalama sapması (ms).
    mean_dev_ms: f64,
    stretched: u64,
}

fn simulate(ppm: f64, jitter_max_us: u64, seconds: u64, seed: u64) -> Outcome {
    let mut jb = JitterBuffer::new(
        JitterConfig::default(),
        Box::new(AdaptivePolicy::new(AdaptiveConfig::default())),
    )
    .unwrap();
    let mut drift = DriftController::new(DriftConfig::default()).unwrap();
    let mut rng = seed;
    let end_us = seconds * 1_000_000;
    let speed = 1.0 + ppm * 1e-6;
    let mut k: u64 = 0;
    let mut pending: Vec<(u64, u16, u32)> = Vec::new();
    let mut fifo = 0.0f64;
    let mut ratio = 1.0f64;
    let mut now = 0u64;
    let (mut win_sum, mut win_n) = (0.0f64, 0u64);
    let mut max_window_dev = 0.0f64;
    let (mut w10_sum, mut w10_n, mut max_window10_dev) = (0.0f64, 0u64, 0.0f64);
    let mut all_sum = 0.0f64;
    let (mut inside, mut counted) = (0u64, 0u64);
    let (mut target_sum, mut target_n) = (0.0f64, 0u64);
    let mut max_abs_corr = 0.0f64;
    while now < end_us {
        loop {
            let send_us = (k as f64 * 20_000.0 / speed) as u64;
            if send_us > now + 300_000 {
                break;
            }
            let jitter = splitmix(&mut rng) % jitter_max_us.max(1);
            pending.push((
                send_us + 30_000 + jitter,
                (k & 0xFFFF) as u16,
                (k as u32).wrapping_mul(FRAME),
            ));
            k += 1;
        }
        pending.sort_by_key(|p| p.0);
        let due = pending.iter().take_while(|p| p.0 <= now).count();
        for (arrival, seq, ts) in pending.drain(..due) {
            let p = AudioPacket {
                flags: AudioFlags::empty(),
                seq,
                timestamp: ts,
                payload: &PAYLOAD,
            };
            jb.push(&p, arrival);
        }
        let need = RENDER_SAMPLES / ratio;
        while fifo < need {
            let _ = jb.pop(now);
            fifo += f64::from(FRAME);
        }
        fifo -= need;

        // rx.rs ile aynı tanım: hedef = politika hedefi + yarım frame (çözülmüş kuyruk ortalaması).
        let target_ms = f64::from(jb.target_delay_ms()) + 10.0;
        let total_ms = f64::from(jb.depth_ms()) + fifo / 48.0;
        ratio = drift.update(total_ms, target_ms, RENDER_US as f64 * 1e-6);
        max_abs_corr = max_abs_corr.max(drift.correction_ppm().abs());
        if now >= 60_000_000 {
            let dev = total_ms - target_ms;
            win_sum += dev;
            win_n += 1;
            w10_sum += dev;
            w10_n += 1;
            all_sum += dev;
            if w10_n == 1_000 {
                max_window10_dev = max_window10_dev.max((w10_sum / w10_n as f64).abs());
                w10_sum = 0.0;
                w10_n = 0;
            }
            counted += 1;
            if dev.abs() <= 10.0 {
                inside += 1;
            }
            target_sum += target_ms - 10.0;
            target_n += 1;
            if win_n == 100 {
                max_window_dev = max_window_dev.max((win_sum / win_n as f64).abs());
                win_sum = 0.0;
                win_n = 0;
            }
        }
        now += RENDER_US;
    }
    Outcome {
        stats: jb.stats(),
        max_window_dev_ms: max_window_dev,
        instant_within_10_pct: 100.0 * inside as f64 / counted.max(1) as f64,
        mean_target_ms: target_sum / target_n.max(1) as f64,
        max_abs_correction_ppm: max_abs_corr,
        max_window10_dev_ms: max_window10_dev,
        mean_dev_ms: all_sum / counted.max(1) as f64,
        stretched: jb.time_scale_stats().stretched,
    }
}

/// 60 dk benzetim: ±200 ppm ve 0 ppm, düşük (0–15 ms) ve yüksek (0–60 ms) jitter.
#[test]
fn adaptive_depth_tracks_target_for_60_minutes_at_plus_minus_200_ppm() {
    for jitter_max_us in [15_000u64, 60_000] {
        for ppm in [200.0, -200.0, 0.0] {
            let o = simulate(ppm, jitter_max_us, 3_600, 0xADA7 ^ (ppm as i64 as u64));
            let s = o.stats;
            println!(
                "jitter 0–{} ms, ppm {ppm:+}: ort. hedef {:.1} ms; ort. sapma {:+.2} ms; en büyük |sapma| \
                 1 s ortalamada {:.2} ms, 10 s ortalamada {:.2} ms; \
                 anlık ±10 ms içinde %{:.1}; max |düzeltme| {:.0} ppm; played {} plc {} overflow {} \
                 rebuffer {} stretched {}",
                jitter_max_us / 1_000,
                o.mean_target_ms,
                o.mean_dev_ms,
                o.max_window_dev_ms,
                o.max_window10_dev_ms,
                o.instant_within_10_pct,
                o.max_abs_correction_ppm,
                s.played,
                s.concealed,
                s.overflow_dropped,
                s.rebuffers,
                o.stretched
            );
            // 60 dk × 50 frame/s = 180000 frame; kayıp yok.
            assert!(s.played > 179_000, "played {}", s.played);
            assert_eq!(s.rebuffers, 0, "ppm {ppm}");
            assert!(o.mean_dev_ms.abs() <= 2.0, "ppm {ppm}: {}", o.mean_dev_ms);
            if jitter_max_us <= 15_000 {
                // Kabul 4 (benzetim, LAN/iyi Wi-Fi jitter'ı): derinlik hedefin ±10 ms içinde.
                // Anlık değer frame (20 ms) ve jitter kadar oynar; ölçüt 10 s ortalaması (metrik
                // örnekleme ölçeği) ve ortalama sapma. 1 s ortalaması raporlanır (≈ 10 ms, sınırda).
                assert_eq!(s.concealed, 0, "ppm {ppm}");
                assert!(
                    o.max_window10_dev_ms <= 10.0,
                    "ppm {ppm}: {}",
                    o.max_window10_dev_ms
                );
            } else {
                // Yüksek jitter (0–60 ms): derinlik ölçüsü (en uzak paket) jitter kadar oynar;
                // ±10 ms ölçütü burada anlamlı değil, yalnız raporlanır. PLC ≤ %0.01.
                assert!(
                    s.concealed * 10_000 <= s.played,
                    "ppm {ppm}: plc {}",
                    s.concealed
                );
            }
            assert!(o.max_abs_correction_ppm <= 5_000.0);
        }
    }
}
