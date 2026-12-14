//! MMCSS kaydı gerçek Windows'ta (REVIEW T005-B10) ve macOS'taki karşılığı (QoS +
//! time-constraint, `sv_audio_io::mac_thread`, T015-D12). Platformdan bağımsız kısım
//! (istenmedi / başarı / başarısızlık / bırakma) `pipeline.rs` birim testindedir.
//!
//! Bu test sessizce geçmez: iki thread'in durumu `Registered` ya da `Failed` olmalıdır
//! (`NotRequested` = kayıt hiç denenmedi = hata). `Failed` ise (ör. CI runner'ında MMCSS
//! servisi kapalı ya da izin yok) ham HRESULT ve olası neden yazdırılır; test bunu
//! başarısızlık saymaz, çünkü pipeline normal öncelikle sürmek üzere tasarlanmıştır. macOS'ta
//! `Failed` = azaltılmış (yalnız QoS; kod = time-constraint'in `kern_return_t`'si) ya da QoS de
//! olmadı (kod = `mac_thread::QOS_FAILED | errno`); aynı biçimde yazdırılır.
#![cfg(any(windows, target_os = "macos"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing};
use sv_engine::pipeline::{MmcssStatus, Pipeline, PipelineConfig};

#[cfg(windows)]
fn reason(hresult: u32) -> &'static str {
    match hresult {
        0x8007_0005 => "erişim reddedildi (E_ACCESSDENIED)",
        0x8007_0422 => "MMCSS servisi (MMCSS/Audiosrv) devre dışı",
        0x8007_0057 => "geçersiz görev adı",
        _ => "bilinmiyor",
    }
}

#[cfg(target_os = "macos")]
fn reason(code: u32) -> &'static str {
    let flag = sv_audio_io::mac_thread::QOS_FAILED as u32;
    if code & flag != 0 {
        "QoS sınıfı da ayarlanamadı (düşük bitler: errno); normal öncelik"
    } else {
        "time-constraint reddedildi (kern_return_t); QoS user-interactive etkin"
    }
}

#[cfg(windows)]
const REGISTERED: &str = "Pro Audio";
#[cfg(target_os = "macos")]
const REGISTERED: &str = "QoS user-interactive + time-constraint";

#[test]
fn mmcss_registration_is_reported() {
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
            MmcssStatus::Registered => eprintln!("MMCSS {name}: Registered ({REGISTERED})"),
            MmcssStatus::Failed => eprintln!(
                "MMCSS {name}: Failed, kod 0x{err:08X} — {}; pipeline sürer",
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
