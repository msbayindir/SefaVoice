//! Kayma testi (T003): ±200 ppm sahte saatle 10 dakikalık simülasyon. Duvar saati yok.
//!
//! Model: gönderici frame'leri kendi saatiyle 20 ms'de bir üretir (alıcı saatine göre
//! `1 + ppm·1e-6` kat hızlı/yavaş); ağ 30 ms + tohumlu 0–15 ms jitter ekler. Alıcıda render
//! 10 ms'de bir 480 örnek ister; resampler (analitik model) bunun için `480 / oran` girdi
//! örneği tüketir; çözülmüş kuyruk yetmezse jitter buffer'dan bir frame çekilir (render
//! talebiyle sürülen RX, ADR-006). Kayma denetleyicisi oranı ±%0.5 içinde ayarlar.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use sv_core::net::datagram::{AudioFlags, AudioPacket};
use sv_jitter::buffer::{JitterBuffer, JitterConfig, JitterStats};
use sv_jitter::drift::{DriftConfig, DriftController};
use sv_jitter::policy::FixedPolicy;

const FRAME: u32 = 960;
const RENDER_US: u64 = 10_000;
const RENDER_SAMPLES: f64 = 480.0;
const PAYLOAD: [u8; 2] = [0xF8, 0x01];

struct Outcome {
    stats: JitterStats,
    /// Oynatma başladıktan sonra görülen en küçük/en büyük toplam RX tamponlaması (ms).
    min_ms: f64,
    max_ms: f64,
    /// Son 5 dakikadaki ortalama toplam tamponlama (ms).
    tail_mean_ms: f64,
    target_ms: f64,
    max_abs_correction_ppm: f64,
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn simulate(ppm: f64, controlled: bool, seconds: u64, seed: u64) -> Outcome {
    let mut jb =
        JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(40, 60))).unwrap();
    let mut drift = DriftController::new(DriftConfig::default()).unwrap();
    // Toplam RX tamponlaması hedefi: jitter hedefi + çözülmüş kuyruğun ortalaması (yarım frame).
    let target_ms = f64::from(jb.target_delay_ms()) + 10.0;
    let mut rng = seed;
    let end_us = seconds * 1_000_000;
    let speed = 1.0 + ppm * 1e-6;
    let mut k: u64 = 0; // sonraki gönderilecek frame
    let mut pending: Vec<(u64, u16, u32)> = Vec::new();
    let mut fifo = 0.0f64; // çözülmüş, henüz resample edilmemiş örnek
    let mut ratio = 1.0f64;
    let (mut min_ms, mut max_ms) = (f64::MAX, f64::MIN);
    let (mut tail_sum, mut tail_n) = (0.0f64, 0u64);
    let mut max_abs_corr = 0.0f64;
    let mut now = 0u64;
    while now < end_us {
        // Gönderim: alıcı saatine göre frame k'nin üretim anı.
        loop {
            let send_us = (k as f64 * 20_000.0 / speed) as u64;
            if send_us > now + 100_000 {
                break;
            }
            let jitter = splitmix(&mut rng) % 15_000;
            let seq = (k & 0xFFFF) as u16;
            let ts = (k as u32).wrapping_mul(FRAME);
            pending.push((send_us + 30_000 + jitter, seq, ts));
            k += 1;
        }
        // Varış: zamanı gelenler varış sırasıyla.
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
        // Render talebi: 480 çıkış örneği → 480 / oran girdi örneği.
        let need = RENDER_SAMPLES / ratio;
        while fifo < need {
            // Her `pop` bir frame üretir (paket, PLC ya da tamponlama sessizliği).
            let _ = jb.pop(now);
            fifo += f64::from(FRAME);
        }
        fifo -= need;

        let total_ms = f64::from(jb.depth_ms()) + fifo / 48.0;
        if controlled {
            ratio = drift.update(total_ms, target_ms, RENDER_US as f64 * 1e-6);
            max_abs_corr = max_abs_corr.max(drift.correction_ppm().abs());
        }
        if jb.is_playing() && now > 1_000_000 {
            min_ms = min_ms.min(total_ms);
            max_ms = max_ms.max(total_ms);
        }
        if now >= end_us.saturating_sub(300_000_000) {
            tail_sum += total_ms;
            tail_n += 1;
        }
        now += RENDER_US;
    }
    Outcome {
        stats: jb.stats(),
        min_ms,
        max_ms,
        tail_mean_ms: tail_sum / tail_n as f64,
        target_ms,
        max_abs_correction_ppm: max_abs_corr,
    }
}

#[test]
fn drift_controller_holds_depth_for_10_minutes_at_plus_minus_200_ppm() {
    for ppm in [200.0, -200.0, 0.0] {
        let o = simulate(ppm, true, 600, 0xD1F7 ^ (ppm as i64 as u64));
        let s = o.stats;
        println!(
            "ppm {ppm:+}: min {:.1} max {:.1} tail_mean {:.2} target {:.1} ms; max |corr| {:.0} ppm; \
             played {} plc {} overflow {} rebuffer {} max_depth {} frames",
            o.min_ms,
            o.max_ms,
            o.tail_mean_ms,
            o.target_ms,
            o.max_abs_correction_ppm,
            s.played,
            s.concealed,
            s.overflow_dropped,
            s.rebuffers,
            s.max_depth_frames
        );
        // 10 dk × 50 frame/s ≈ 30000 frame; kayıp yok → PLC, taşma, yeniden tamponlama yok.
        assert!(s.played > 29_900, "played {}", s.played);
        assert_eq!(s.concealed, 0, "ppm {ppm}");
        assert_eq!(s.overflow_dropped, 0, "ppm {ppm}");
        assert_eq!(s.rebuffers, 0, "ppm {ppm}");
        // Derinlik her an sınır içinde (taşma eşiği hedef + 60 ms; alt sınır > 0).
        assert!(o.min_ms > 0.0 && o.max_ms < o.target_ms + 50.0, "ppm {ppm}");
        // Oturduktan sonra ortalama hedefin ±5 ms içinde.
        assert!((o.tail_mean_ms - o.target_ms).abs() < 5.0, "ppm {ppm}");
        // Düzeltme sınır içinde (±%0.5).
        assert!(o.max_abs_correction_ppm <= 5_000.0);
    }
}

#[test]
fn without_controller_200_ppm_drift_breaks_the_fixed_buffer() {
    // Testin duyarlılık kanıtı: denetleyici kapalıyken 10 dk'da ±120 ms kayma birikir.
    let fast = simulate(200.0, false, 600, 7).stats;
    assert!(fast.overflow_dropped > 0, "{fast:?}");
    let slow = simulate(-200.0, false, 600, 7).stats;
    assert!(slow.concealed > 0 || slow.rebuffers > 0, "{slow:?}");
}

#[test]
fn simulation_is_deterministic() {
    let a = simulate(150.0, true, 60, 42);
    let b = simulate(150.0, true, 60, 42);
    assert_eq!(a.stats, b.stats);
    assert_eq!(a.max_ms.to_bits(), b.max_ms.to_bits());
}
