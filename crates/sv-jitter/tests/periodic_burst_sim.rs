//! T009 2. düzeltme turu (H1) — periyodik gecikme patlamalarında uyarlamalı jitter hedefinin
//! salınmaması. **Benzetim** (gerçek ağ değil): sahte saat, tohumlu küçük jitter, FIFO kuyruk.
//!
//! **Model:** 20 ms'de bir paket (sürekli konuşma, `SILENCE` yok), taban gecikme 20 ms + 0–4 ms
//! düzgün jitter. Her `P` saniyede bir kuyruk patlaması: patlama anında gönderilen paket `+X` ms
//! gecikir, ek gecikme `D` ms içinde doğrusal olarak sıfıra iner (kuyruk boşalıyor). Kuyruk
//! FIFO'dur: bir paket öncekinden önce varamaz. RX, render talebiyle 20 ms'de bir `pop` eder
//! (yarım frame kaydırmalı). Süre 600 s.
//!
//! **Ölçüt (entegratör kararı, öncelik doğal ses):** duyulan bozulma = gizlenen (PLC) +
//! genişletilen (stretch PLC) + taşmada atılan gerçek paket. Yeni varsayılan politika, aynı
//! testte hesaplanan **hızlı küçültme öncesi** yapılandırmadan (yakın geçmiş ve hızlı küçültme
//! kapalı; 1. düzeltme turu öncesi davranış) en çok `ε = 0,2 %` frame (600 s'de 60 frame) kötü
//! olabilir. Sabit politika (T003) ve 1. tur yapılandırması (geri çekilme kapalı) yalnız
//! raporlanır.
//!
//! Tabloyu görmek için: `cargo test -p sv-jitter --test periodic_burst_sim -- --nocapture`.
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
use sv_core::pipeline::JitterPolicy;
use sv_jitter::buffer::{JitterBuffer, JitterConfig};
use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy, FixedPolicy};

const FRAME_US: u64 = 20_000;
const PAYLOAD: [u8; 2] = [0xF8, 0x01];
const SECONDS: u64 = 600;
/// İzin verilen ek bozulma: frame'lerin %0,2'si.
const EPSILON_PERMILLE: u64 = 2;

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[derive(Debug, Clone, Copy, Default)]
struct Outcome {
    frames: u64,
    concealed: u64,
    stretched: u64,
    overflow: u64,
    mean_target_ms: f64,
    /// Oynatma gecikmesi ortalaması (ms): çalınan paketin gönderiminden çalınmasına.
    mean_latency_ms: f64,
}

impl Outcome {
    fn bad(&self) -> u64 {
        self.concealed + self.stretched + self.overflow
    }
}

/// Periyodik patlama: `period_ms` ms'de bir, `amp_ms` ms ek gecikme `drain_ms` ms'de boşalır.
#[derive(Debug, Clone, Copy)]
struct Burst {
    period_ms: u64,
    amp_ms: u64,
    drain_ms: u64,
}

fn extra_delay_us(b: Burst, send_us: u64) -> u64 {
    if b.period_ms == 0 || send_us < b.period_ms * 1_000 {
        return 0;
    }
    let since = send_us % (b.period_ms * 1_000);
    let drain = b.drain_ms * 1_000;
    if since >= drain {
        return 0;
    }
    // Doğrusal boşalma: X · (1 − since / D).
    b.amp_ms * 1_000 * (drain - since) / drain
}

fn simulate(policy: Box<dyn JitterPolicy>, b: Burst, seed: u64) -> Outcome {
    let mut jb = JitterBuffer::new(JitterConfig::default(), policy).unwrap();
    let mut rng = seed;
    let end_us = SECONDS * 1_000_000;
    let mut k: u64 = 0;
    let mut last_arrival = 0u64;
    let mut pending: std::collections::VecDeque<(u64, u16)> = std::collections::VecDeque::new();
    let mut now = 0u64;
    let mut o = Outcome::default();
    let (mut target_sum, mut lat_sum, mut lat_n) = (0.0f64, 0.0f64, 0u64);
    let mut started = false;
    while now < end_us {
        // Gönderim: k. paket k · 20 ms'de.
        while k * FRAME_US <= now {
            let send = k * FRAME_US;
            let jit = splitmix(&mut rng) % 4_000;
            let arrival = (send + 20_000 + jit + extra_delay_us(b, send)).max(last_arrival);
            last_arrival = arrival;
            pending.push_back((arrival, k as u16));
            k += 1;
        }
        while let Some(&(a, seq)) = pending.front() {
            if a > now {
                break;
            }
            pending.pop_front();
            let p = AudioPacket {
                flags: AudioFlags::empty(),
                seq,
                timestamp: u32::from(seq).wrapping_mul(960),
                payload: &PAYLOAD,
            };
            let _ = jb.push(&p, a);
        }
        if now % FRAME_US == FRAME_US / 2 {
            let res = jb.pop(now);
            if let sv_jitter::buffer::Playout::Packet { seq, .. } = res {
                started = true;
                // Gönderim zamanı: seq'in genişletilmiş değeri (k ile aynı 16-bit döngüde).
                let sent_k = (k & !0xFFFF) | u64::from(seq);
                let sent_k = if sent_k > k {
                    sent_k - 0x1_0000
                } else {
                    sent_k
                };
                lat_sum += (now.saturating_sub(sent_k * FRAME_US)) as f64 / 1_000.0;
                lat_n += 1;
            }
            if started {
                o.frames += 1;
                target_sum += f64::from(jb.target_delay_ms());
            }
        }
        now += FRAME_US / 2;
    }
    let s = jb.stats();
    o.concealed = s.concealed;
    o.overflow = s.overflow_dropped;
    o.stretched = jb.time_scale_stats().stretched;
    o.mean_target_ms = target_sum / o.frames.max(1) as f64;
    o.mean_latency_ms = lat_sum / lat_n.max(1) as f64;
    o
}

/// Hızlı küçültme öncesi (1. düzeltme turu öncesi) uyarlamalı yapılandırma: yakın geçmiş
/// penceresi ve hızlı küçültme kapalı.
fn pre_fast_shrink() -> AdaptiveConfig {
    AdaptiveConfig {
        recent_window_ms: 0,
        fast_shrink_gap_ms: 0,
        ..AdaptiveConfig::default()
    }
}

fn adaptive(cfg: AdaptiveConfig) -> Box<dyn JitterPolicy> {
    Box::new(AdaptivePolicy::new(cfg))
}

fn cell(o: &Outcome) -> String {
    format!(
        "{} ({}+{}+{}) / {:.0} ms",
        o.bad(),
        o.concealed,
        o.stretched,
        o.overflow,
        o.mean_latency_ms
    )
}

/// H1: periyot 4,5–60 s, genlik +100/+150/+200 ms. Yeni politika ≤ hızlı küçültme öncesi + ε.
#[test]
fn periodic_bursts_do_not_make_target_oscillate() {
    println!(
        "| periyot s | +ms / boşalma ms | yeni: bozulma (PLC+genişletme+taşma) / ort. gecikme | hızlı küçültme öncesi | 1. tur (geri çekilme yok) | sabit T003 |\n|---|---|---|---|---|---|"
    );
    let mut worst_excess = i64::MIN;
    let mut failures = Vec::new();
    for (i, &period_ms) in [
        4_500u64, 5_000, 6_000, 8_000, 10_000, 15_000, 20_000, 30_000, 60_000,
    ]
    .iter()
    .enumerate()
    {
        for (j, &(amp_ms, drain_ms)) in [(100u64, 300u64), (150, 400), (200, 1_000)]
            .iter()
            .enumerate()
        {
            let b = Burst {
                period_ms,
                amp_ms,
                drain_ms,
            };
            let seed = 0xB0_0000 + (i * 16 + j) as u64;
            let new = simulate(adaptive(AdaptiveConfig::default()), b, seed);
            let pre = simulate(adaptive(pre_fast_shrink()), b, seed);
            let round1 = simulate(
                adaptive(AdaptiveConfig {
                    shrink_backoff_ms: 0,
                    ..AdaptiveConfig::default()
                }),
                b,
                seed,
            );
            let fixed = simulate(Box::new(FixedPolicy::default()), b, seed);
            println!(
                "| {:.1} | +{amp_ms} / {drain_ms} | {} | {} | {} | {} |",
                period_ms as f64 / 1_000.0,
                cell(&new),
                cell(&pre),
                cell(&round1),
                cell(&fixed)
            );
            let eps = new.frames * EPSILON_PERMILLE / 1_000;
            worst_excess = worst_excess.max(new.bad() as i64 - pre.bad() as i64);
            if new.bad() > pre.bad() + eps {
                failures.push(format!(
                    "period {period_ms} ms +{amp_ms}/{drain_ms}: new {new:?} > pre {pre:?} + {eps}"
                ));
            }
        }
    }
    println!("en kötü fark (yeni − öncesi): {worst_excess} frame");
    assert!(failures.is_empty(), "{failures:#?}");
}
