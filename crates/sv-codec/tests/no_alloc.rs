//! Sıcak yolda 0 allocation: `encode`, `decode`, `decode_fec`, `conceal`, `apply`, TOC/LBRR
//! okuma `assert_no_alloc` altında (debug derlemede allocation süreci durdurur).
//!
//! Not: `assert_no_alloc` yalnız Rust global allocator'ını görür. libopus C tarafında
//! bellek ayırmaz (cmake derlemesi `VAR_ARRAYS`/`alloca` yığın tamponu kullanır;
//! `NONTHREADSAFE_PSEUDOSTACK` kapalı) — bu ayrıca ölçülmedi.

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
use sv_codec::decoder::OpusDecoder;
use sv_codec::encoder::OpusEncoder;
use sv_codec::profile;
use sv_codec::toc::{ModeHistogram, has_lbrr, packet_samples_48k};
use sv_core::net::datagram::MAX_OPUS_PAYLOAD;
use sv_core::pipeline::EncoderControl;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

const CANARY_ENV: &str = "SV_CODEC_ALLOC_CANARY";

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
fn codec_hot_path_does_not_allocate() {
    // Kurulum (RT dışı).
    let mut enc = OpusEncoder::new(&profile::quality()).unwrap();
    let mut dec = OpusDecoder::new().unwrap();
    let resilient = profile::resilient(15, 32_000);
    let quality = profile::quality();
    let mut pcm = [0.0f32; 960];
    let mut pkt = [0u8; MAX_OPUS_PAYLOAD];
    let mut prev = [0u8; MAX_OPUS_PAYLOAD];
    let mut prev_len = 0usize;
    let mut out = [0.0f32; 960];
    let mut hist = ModeHistogram::default();

    assert_no_alloc(|| {
        let mut phase = 0.0f32;
        for k in 0..500usize {
            if k == 100 {
                enc.apply(&resilient).unwrap();
            }
            if k == 400 {
                enc.apply(&quality).unwrap();
            }
            for s in pcm.iter_mut() {
                phase += 2.0 * core::f32::consts::PI * 220.0 / 48_000.0;
                *s = 0.3 * phase.sin() * (1.0 + (k % 7) as f32 * 0.1);
            }
            let f = enc.encode(&pcm, &mut pkt).unwrap();
            let p = &pkt[..f.len];
            hist.record(p);
            let _ = has_lbrr(p);
            let _ = packet_samples_48k(p);
            match k % 10 {
                // Kayıp: bir sonraki paketten FEC (burada eldeki paket) ya da PLC.
                3 => {
                    dec.decode_fec(p, &mut out).unwrap();
                }
                7 => {
                    dec.conceal(&mut out).unwrap();
                }
                _ => {
                    dec.decode(p, &mut out).unwrap();
                }
            }
            // Hata yolları da allocation yapmaz.
            assert!(dec.decode(&[], &mut out).is_err());
            let mut scratch = [0u8; 4];
            assert!(enc.encode(&pcm[..480], &mut scratch).is_err());
            if prev_len > 0 {
                let _ = dec.decode(&prev[..prev_len], &mut out[..480]);
            }
            prev[..f.len].copy_from_slice(p);
            prev_len = f.len;
        }
        enc.reset().unwrap();
        dec.reset().unwrap();
    });
    assert_eq!(hist.packets, 500);
    assert!(hist.lbrr > 0);
}
