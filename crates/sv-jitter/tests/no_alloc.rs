//! Sıcak yolda 0 allocation (CLAUDE.md gerçek zamanlı kurallar): `push`, `pop`, politika,
//! kayma denetleyicisi `assert_no_alloc` altında. Debug derlemede bir allocation süreci
//! durdurur (test başarısız olur); release'de `assert_no_alloc` devre dışıdır.

// `assert_no_alloc` (varsayılan `disable_release`) release'de `AllocDisabler`'ı derlemez;
// denetim yalnız debug derlemede anlamlıdır.
#![cfg(debug_assertions)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use sv_core::net::datagram::{AudioFlags, AudioPacket, MAX_OPUS_PAYLOAD};
use sv_jitter::buffer::{JitterBuffer, JitterConfig, Playout};
use sv_jitter::drift::{DriftConfig, DriftController};
use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy, FixedPolicy};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const CANARY_ENV: &str = "SV_JITTER_ALLOC_CANARY";

/// Yalnız [`alloc_guard_is_armed`] tarafından alt süreçte çalıştırılır: koruma altında bilinçli
/// allocation yapar; koruma devredeyse süreç burada durur.
#[test]
#[ignore = "alt süreç kanaryası; alloc_guard_is_armed çalıştırır"]
fn alloc_canary() {
    if std::env::var_os(CANARY_ENV).is_some() {
        let v = assert_no_alloc(|| std::hint::black_box(vec![1u8; 64]));
        // Buraya ulaşılırsa koruma çalışmıyor demektir.
        println!("CANARY-SURVIVED {}", v.len());
    }
}

/// Bu dosyadaki "0 allocation" kanıtının kendisi doğru mu? Koruma altında allocation süreci
/// gerçekten durdurmalı (alt süreç başarısız çıkar; Windows'ta da `abort` başarısız çıkış
/// kodudur). Kanarya testi filtreyle bulunamazsa alt süreç başarıyla çıkar ve bu test düşer.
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
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "kanarya hayatta kaldı: {stdout} {stderr}"
    );
    assert!(!stdout.contains("CANARY-SURVIVED"), "{stdout}");
    // Alt süreç kanaryayı gerçekten başlattı (yanlış filtreyle "başarısız" sayılmasın).
    assert!(stdout.contains("alloc_canary"), "{stdout} {stderr}");
}

#[test]
fn hot_path_does_not_allocate() {
    run_hot_path(Box::new(FixedPolicy::new(40, 60)));
}

/// T009: uyarlamalı politika (histogram, tekdüze kuyruk) ve genişletme yolu da allocation
/// yapmaz.
#[test]
fn adaptive_hot_path_does_not_allocate() {
    run_hot_path(Box::new(AdaptivePolicy::new(AdaptiveConfig::default())));
}

/// T009 H1: periyodik patlamalarda yeniden büyüme sayımı ve hızlı küçültme geri çekilmesi de
/// allocation yapmaz (geri çekilme yolu gerçekten çalışır).
#[test]
fn adaptive_backoff_path_does_not_allocate() {
    use sv_core::pipeline::{ArrivalSample, JitterPolicy};
    let mut p = AdaptivePolicy::new(AdaptiveConfig::default());
    assert_no_alloc(|| {
        for k in 0..6_000u32 {
            let burst = k >= 300 && k % 300 < 20;
            p.on_arrival(&ArrivalSample {
                seq: k as u16,
                timestamp: k.wrapping_mul(960),
                arrival_us: u64::from(k) * 20_000 + if burst { 120_000 } else { 0 },
                silence: false,
            });
            let _ = p.target_delay_ms();
            let _ = p.playout_adjust(60);
        }
        p.reset();
    });
    assert!(p.shrink_backoffs() >= 1, "geri çekilme yolu çalışmadı");
    assert!(p.regrow_strikes() >= 2);
}

fn run_hot_path(policy: Box<dyn sv_core::pipeline::JitterPolicy>) {
    // Kurulum (RT dışı): allocation serbest.
    let mut jb = JitterBuffer::new(JitterConfig::default(), policy).unwrap();
    let mut drift = DriftController::new(DriftConfig::default()).unwrap();
    let big = [0x11u8; MAX_OPUS_PAYLOAD + 10];
    let mut checksum = 0u64;

    assert_no_alloc(|| {
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut now = 0u64;
        for k in 0..20_000u32 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            now += 20_000;
            let seq = if state.is_multiple_of(13) {
                (state >> 16) as u16
            } else {
                k as u16
            };
            let len = match state % 17 {
                0 => 0,
                1 => MAX_OPUS_PAYLOAD + 5,
                _ => 1 + (state % MAX_OPUS_PAYLOAD as u64) as usize,
            };
            let flags = AudioFlags::from_bits(((state >> 8) & 0x07) as u8).unwrap();
            let p = AudioPacket {
                flags,
                seq,
                timestamp: u32::from(seq).wrapping_mul(960),
                payload: &big[..len],
            };
            let _ = jb.push(&p, now + (state % 30_000));
            match jb.pop(now) {
                Playout::Packet { payload, .. } => checksum += payload.len() as u64,
                Playout::Fec { next_payload, .. } => checksum += next_payload.len() as u64,
                _ => {}
            }
            let depth = f64::from(jb.depth_ms());
            let _ = drift.update(depth, 50.0, 0.02);
            let _ = jb.stats();
            let _ = jb.time_scale_stats();
        }
        jb.reset();
    });
    assert!(checksum > 0);
}
