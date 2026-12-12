//! WASAPI arka ucu testleri (yalnız Windows).
//!
//! - `wasapi_list_and_probe_without_opening`: her yerde güvenli (akış açmaz). Uç noktası
//!   olmayan CI runner'ında boş liste / `DeviceNotFound` beklenir; gerçek PC'de geçerli biçim.
//! - `#[ignore]` testler **gerçek ses cihazı** ister; elle koşulur:
//!   ```text
//!   cargo test -p sv-audio-io --test wasapi_device -- --ignored --nocapture --test-threads=1
//!   $env:SV_T002_SECS = "600"   # 10 dk koşu için (varsayılan 10 s)
//!   ```
//!   Debug derlemede bu ikili `AllocDisabler` kullanır: ses thread'inin RT gövdesinde tek bir
//!   allocation süreci durdurur (kabul kriteri "callback'te 0 allocation" kanıtı).
//!   Mikrofon verisi diske yazılmaz, cihaz adı basılmaz.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sv_audio_io::ring::{
    CapturePolicy, DEFAULT_CAPTURE_RING_MS, DEFAULT_RENDER_RING_MS, capture_ring, render_ring,
};
use sv_audio_io::stream::FormatProbe;
use sv_audio_io::wake::ThreadWake;
use sv_audio_io::wasapi_backend::WasapiBackend;
use sv_core::audio::{
    AudioBackend, AudioStream, CaptureWiring, DeviceSelector, Direction, RenderWiring,
    StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::signal::WakeSignal;

#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
fn wasapi_list_and_probe_without_opening() {
    let mut backend = WasapiBackend::default();
    for dir in [Direction::Capture, Direction::Render] {
        let devices = backend
            .list_devices(dir)
            .expect("listeleme COM hatası vermemeli");
        let probed = backend.mix_format(dir, &DeviceSelector::Default);
        if devices.is_empty() {
            // CI runner'ı: uç nokta yok (S6: 0x80070490).
            assert_eq!(probed, Err(AudioError::DeviceNotFound), "{dir:?}");
            let wiring = CaptureWiring {
                sink: Box::new(
                    capture_ring(
                        &sv_core::audio::DeviceFormat {
                            sample_rate_hz: 48_000,
                            channels: 1,
                            sample_format: sv_core::audio::SampleFormat::F32,
                        },
                        100,
                        CapturePolicy::default(),
                    )
                    .unwrap()
                    .0,
                ),
            };
            if dir == Direction::Capture {
                let r = backend.open_capture(&StreamOptions::default(), wiring);
                assert_eq!(r.err(), Some(AudioError::DeviceNotFound));
            }
        } else {
            let f = probed.expect("varsayılan cihaz biçimi");
            assert!(f.validate().is_ok(), "{f:?}");
            assert!(devices.iter().filter(|d| d.is_default).count() <= 1);
            // Kimlik/ad Debug çıktısında görünmez.
            let dbg = format!("{:?}", devices[0]);
            assert!(dbg.contains("REDACTED"), "{dbg}");
        }
    }
}

fn secs() -> u64 {
    std::env::var("SV_T002_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10)
}

/// Tüm etkin cihazların karışım biçimini basar (ad/kimlik yok). Elle: Windows Ses
/// ayarlarında bir cihazı 44.1 kHz/16-bit/stereo yapıp çıktının onu gösterdiğini doğrula.
#[test]
#[ignore = "gerçek ses cihazı gerekir (elle)"]
fn wasapi_reports_mix_formats() {
    let backend = WasapiBackend::default();
    for dir in [Direction::Capture, Direction::Render] {
        let devices = backend.list_devices(dir).unwrap();
        println!("== {dir:?}: {} etkin uç nokta", devices.len());
        for (i, d) in devices.iter().enumerate() {
            let f = backend.mix_format(dir, &DeviceSelector::Id(d.id.clone()));
            println!("  [{i}] default={} format={f:?}", d.is_default);
            if let Ok(f) = f {
                assert!(f.validate().is_ok());
            }
        }
    }
}

/// Varsayılan mikrofon + kulaklık/hoparlör, `SV_T002_SECS` saniye: yakalama halkası
/// boşaltılır, render halkası sessizlikle beslenir (RX benzetimi, uyandırmayla sürülür).
/// Boşta sistemde underrun/overrun/discontinuity 0 beklenir; histogram basılır.
#[test]
#[ignore = "gerçek ses cihazı gerekir (elle)"]
fn wasapi_duplex_soak() {
    let backend = WasapiBackend::default();
    let opts = StreamOptions::default();
    let cf = backend
        .mix_format(Direction::Capture, &opts.device)
        .unwrap();
    let rf = backend.mix_format(Direction::Render, &opts.device).unwrap();
    println!("capture format={cf:?}\nrender format={rf:?}");
    let (cp, mut cc) =
        capture_ring(&cf, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default()).unwrap();
    let (mut rp, rc) = render_ring(&rf, DEFAULT_RENDER_RING_MS).unwrap();
    let wake = Arc::new(ThreadWake::for_current_thread());
    let mut cap = backend
        .open_capture_stream(&opts, CaptureWiring { sink: Box::new(cp) })
        .unwrap();
    let mut ren = backend
        .open_render_stream(
            &opts,
            RenderWiring {
                source: Box::new(rc),
                wake: Arc::clone(&wake) as Arc<dyn WakeSignal>,
                wake_below_ms: 20,
                reference: None,
            },
        )
        .unwrap();
    assert_eq!(cap.format(), cf);
    assert_eq!(ren.format(), rf);
    let target = rf.interleaved_samples_for_ms(30);
    let silence = vec![0f32; rf.interleaved_samples_for_ms(10)];
    let mut sink = vec![0f32; cf.interleaved_samples_for_ms(100)];
    let end = Instant::now() + Duration::from_secs(secs());
    while Instant::now() < end {
        wake.wait(Duration::from_millis(5));
        while rp.level() < target {
            rp.push_interleaved(&silence);
        }
        cc.discard_stale();
        while cc.pop(&mut sink) > 0 {}
        assert!(
            cap.is_running() && ren.is_running(),
            "akış beklenmedik biçimde bitti"
        );
    }
    let (ck, rk) = (cap.counters(), ren.counters());
    println!(
        "capture: {ck:?} mmcss={:?} timeouts={} errors={:?} hist={:?}",
        cap.metrics().mmcss(),
        cap.metrics().event_timeouts(),
        cap.metrics().device_errors(),
        cap.histogram()
    );
    println!(
        "render:  {rk:?} mmcss={:?} timeouts={} errors={:?} hist={:?}",
        ren.metrics().mmcss(),
        ren.metrics().event_timeouts(),
        ren.metrics().device_errors(),
        ren.histogram()
    );
    println!("capture stale dropped={}", cc.stale_samples_dropped());
    cap.stop().unwrap();
    ren.stop().unwrap();
    assert!(ck.callbacks > 0 && rk.callbacks > 0);
    assert_eq!(ck.overrun_samples, 0);
    assert_eq!(rk.underruns, 0);
}
