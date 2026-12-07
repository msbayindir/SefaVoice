//! Sıcak yolda 0 allocation: resample (`process`, `push`, `process_chunk`, oran değişimi),
//! limiter, mono indirme, dönüşüm `assert_no_alloc` altında (debug'da allocation = abort).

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
use sv_core::audio::SampleFormat;
use sv_dsp_core::convert::{bytes_to_f32, f32_to_i16, sanitize};
use sv_dsp_core::downmix::{downmix_to_mono, upmix_mono};
use sv_dsp_core::limiter::{LimiterConfig, SoftLimiter};
use sv_dsp_core::resample::{FixedSide, ResamplerConfig, StreamResampler};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[test]
fn dsp_hot_path_does_not_allocate() {
    // Kurulum (RT dışı).
    let mut capture = StreamResampler::new(
        ResamplerConfig::new(44_100, 48_000, 480, FixedSide::Output),
        4_096,
    )
    .unwrap();
    let mut render = StreamResampler::new(
        ResamplerConfig::new(48_000, 44_100, 441, FixedSide::Output),
        4_096,
    )
    .unwrap();
    let mut lim = SoftLimiter::new(LimiterConfig::default()).unwrap();
    let raw = [0x40u8; 441 * 2 * 2]; // 441 frame, stereo, i16
    let mut interleaved = [0.0f32; 441 * 2];
    let mut mono = [0.0f32; 441];
    let mut block48 = [0.0f32; 480];
    let mut dev_block = [0.0f32; 441];
    let mut dev_stereo = [0.0f32; 441 * 2];
    let mut pcm16 = [0i16; 480];
    let mut produced = 0usize;

    assert_no_alloc(|| {
        for k in 0..2_000usize {
            // Capture yolu: ham baytlar → f32 → mono → 48 kHz.
            let n = bytes_to_f32(SampleFormat::I16, &raw, &mut interleaved);
            let frames = downmix_to_mono(&interleaved[..n], 2, &mut mono);
            capture.push(&mono[..frames]);
            while let Some(m) = capture.process_chunk(&mut block48).unwrap() {
                produced += m;
                sanitize(&mut block48[..m]);
                lim.process(&mut block48[..m]);
                f32_to_i16(&block48[..m], &mut pcm16);
                // Render yolu: 48 kHz → cihaz hızı + kayma düzeltmesi.
                render.push(&block48[..m]);
            }
            let rel = 1.0 + ((k % 11) as f64 - 5.0) * 0.001;
            render.resampler().set_relative_ratio(rel);
            while let Some(m) = render.process_chunk(&mut dev_block).unwrap() {
                upmix_mono(&dev_block[..m], 2, &mut dev_stereo);
            }
            // Taşma yolu (en eskiyi at) da allocation yapmaz.
            if k % 500 == 0 {
                capture.push(&interleaved);
                capture.push(&interleaved);
                capture.push(&interleaved);
                capture.push(&interleaved);
                capture.push(&interleaved);
            }
        }
        capture.reset();
        render.reset();
        lim.reset();
    });
    assert!(produced > 100_000);
}
