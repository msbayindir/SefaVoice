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
use sv_jitter::policy::FixedPolicy;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[test]
fn hot_path_does_not_allocate() {
    // Kurulum (RT dışı): allocation serbest.
    let mut jb =
        JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(40, 60))).unwrap();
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
        }
        jb.reset();
    });
    assert!(checksum > 0);
}
