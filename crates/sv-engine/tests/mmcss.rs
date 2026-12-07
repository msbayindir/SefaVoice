//! MMCSS kaydı gerçek Windows'ta (REVIEW T005-B10). Platformdan bağımsız kısım (istenmedi /
//! başarı / başarısızlık / bırakma) `pipeline.rs` birim testindedir.
//!
//! Bu test sessizce geçmez: iki thread'in durumu `Registered` ya da `Failed` olmalıdır
//! (`NotRequested` = kayıt hiç denenmedi = hata). `Failed` ise (ör. CI runner'ında MMCSS
//! servisi kapalı ya da izin yok) ham HRESULT ve olası neden yazdırılır; test bunu
//! başarısızlık saymaz, çünkü pipeline normal öncelikle sürmek üzere tasarlanmıştır.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing};
use sv_engine::pipeline::{MmcssStatus, Pipeline, PipelineConfig};

fn reason(hresult: u32) -> &'static str {
    match hresult {
        0x8007_0005 => "erişim reddedildi (E_ACCESSDENIED)",
        0x8007_0422 => "MMCSS servisi (MMCSS/Audiosrv) devre dışı",
        0x8007_0057 => "geçersiz görev adı",
        _ => "bilinmiyor",
    }
}

#[test]
fn mmcss_registration_is_reported_on_windows() {
    let mut backend = FakeBackend::new(FakeConfig {
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    let cfg = PipelineConfig {
        mmcss: true,
        ..PipelineConfig::default()
    };
    let p = Pipeline::start(&mut backend, mem_loop(), None, cfg).unwrap();
    assert!(wait_until(Duration::from_secs(5), || {
        let s = p.snapshot();
        s.tx_mmcss != MmcssStatus::NotRequested && s.rx_mmcss != MmcssStatus::NotRequested
    }));
    let s = p.snapshot();
    for (name, status, err) in [
        ("TX", s.tx_mmcss, s.tx_mmcss_error),
        ("RX", s.rx_mmcss, s.rx_mmcss_error),
    ] {
        match status {
            MmcssStatus::Registered => eprintln!("MMCSS {name}: Registered (Pro Audio)"),
            MmcssStatus::Failed => eprintln!(
                "MMCSS {name}: Failed, HRESULT 0x{err:08X} — {}; pipeline normal öncelikle sürer",
                reason(err)
            ),
            MmcssStatus::NotRequested => panic!("MMCSS {name}: kayıt denenmedi"),
        }
    }
    // Kayıt başarılı olsa da olmasa da ses akar.
    assert!(wait_until(Duration::from_secs(5), || p
        .snapshot()
        .tx_frames
        > 20));
    p.shutdown();
}
