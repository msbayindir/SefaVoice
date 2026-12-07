//! Kapalı-güvenli başlangıç (REVIEW T005-N6): pipeline `PipelineConfig::media` durumuyla
//! başlar; `Pipeline::start` ile denetleyicinin ilk komutu arasında ses gitmez. Denetleyici
//! (`Controller::start_pipeline`) istenen durumu verir; yeniden başlatmada da son istenen
//! durumla başlar.
//!
//! Bu ikili `AllocDisabler` kurmaz (gerçek zamanlı sahte cihaz thread'leri; sıcak yol
//! testleri ayrı).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::engine::SessionCommand;
use sv_core::pipeline::PttConfig;
use sv_engine::controller::{Controller, ControllerError};
use sv_engine::pipeline::{CaptureTimebase, MediaStart, Pipeline, PipelineConfig};

const T5: Duration = Duration::from_secs(5);

fn backend() -> FakeBackend {
    FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap()
}

fn cfg(media: MediaStart) -> PipelineConfig {
    PipelineConfig {
        mmcss: false,
        media,
        // Sahte arka uç: damgalar QPC değildir.
        capture_timebase: CaptureTimebase::Unknown,
        ..PipelineConfig::default()
    }
}

/// T005-D2: `attach`, başlangıç medya durumu denetleyicininkiyle uyuşmayan pipeline'ı
/// reddeder (ve durdurur); uyuşanı kabul eder.
#[test]
fn attach_rejects_pipeline_with_mismatched_start_state() {
    let mut c = Controller::new();
    c.handle_session(SessionCommand::SetMuted(true), None)
        .unwrap();
    // DÜŞÜK-3: uyuşmazlık cihaz açılmadan önce yakalanabilir; uyuşan yapılandırma geçer.
    assert_eq!(
        c.check_start_config(&cfg(MediaStart::default()))
            .unwrap_err(),
        ControllerError::StartStateMismatch
    );
    c.check_start_config(&cfg(c.media_start())).unwrap();
    let mut b = backend();
    let p = Pipeline::start(&mut b, mem_loop(), None, cfg(MediaStart::default())).unwrap();
    assert_eq!(
        c.attach(p).unwrap_err(),
        ControllerError::StartStateMismatch
    );
    assert!(c.pipeline().is_none());

    // PTT kullanıcısı: PTT'siz başlamış pipeline da reddedilir.
    let mut c = Controller::new();
    c.set_ptt_config(PttConfig {
        enabled: true,
        ..PttConfig::default()
    })
    .unwrap();
    let mut b = backend();
    let p = Pipeline::start(&mut b, mem_loop(), None, cfg(MediaStart::default())).unwrap();
    assert_eq!(
        c.attach(p).unwrap_err(),
        ControllerError::StartStateMismatch
    );

    // Uyuşan başlangıç kabul edilir.
    let mut c = Controller::new();
    let mut b = backend();
    let p = Pipeline::start(&mut b, mem_loop(), None, cfg(c.media_start())).unwrap();
    c.attach(p).unwrap();
    assert!(c.pipeline().is_some());
    c.stop_pipeline();
}

/// T005-D2: PTT yapılandırması denetleyicide tutulur ve başlangıç durumuna yazılır: PTT
/// kullanıcısında mikrofon açık başlamaz (basılana kadar ses frame'i yok). Basınca ses gider.
#[test]
fn ptt_user_pipeline_starts_with_gate_closed() {
    let mut c = Controller::new();
    let ptt = PttConfig {
        enabled: true,
        ..PttConfig::default()
    };
    c.set_ptt_config(ptt).unwrap();
    assert_eq!(c.ptt_config(), ptt.clamped());
    let mut b = backend();
    c.start_pipeline(&mut b, mem_loop(), None, cfg(MediaStart::default()))
        .unwrap();
    assert!(c.pipeline().unwrap().config().ptt.enabled);
    assert!(wait_until(T5, || c
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_wakeups
        > 30));
    assert_eq!(
        c.pipeline().unwrap().snapshot().tx_frames,
        0,
        "PTT basılmadan ses gitti"
    );
    c.set_ptt_gate(true).unwrap();
    assert!(wait_until(T5, || c
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_frames
        > 10));
    c.set_ptt_gate(false).unwrap();
    // Görüşme sırasında PTT kapatılınca (bağlı pipeline) `SetPtt` gider.
    c.set_ptt_config(PttConfig::default()).unwrap();
    assert!(!c.has_pending());
    c.stop_pipeline();
}

/// Denetleyicisiz: susturulmuş başlayan pipeline hiç ses frame'i göndermez (yakalama sürer).
#[test]
fn pipeline_started_muted_sends_nothing_without_any_command() {
    for media in [
        MediaStart {
            muted: true,
            ..MediaStart::default()
        },
        MediaStart {
            deafened: true,
            ..MediaStart::default()
        },
    ] {
        let mut b = backend();
        let p = Pipeline::start(&mut b, mem_loop(), None, cfg(media)).unwrap();
        assert!(wait_until(T5, || p.snapshot().tx_wakeups > 30));
        let s = p.snapshot();
        assert_eq!(s.tx_frames, 0, "{media:?}: başlangıçta ses gitti");
        let applied = p.metrics().applied_media();
        assert_eq!(applied.tx_muted, media.muted);
        assert_eq!(applied.tx_deafened, media.deafened);
        assert!(wait_until(T5, || p.metrics().applied_media().rx_deafened
            == media.deafened));
        p.shutdown();
    }
    // Kontrol (testin dişi): susturulmamış başlayınca ses gider.
    let mut b = backend();
    let p = Pipeline::start(&mut b, mem_loop(), None, cfg(MediaStart::default())).unwrap();
    assert!(wait_until(T5, || p.snapshot().tx_frames > 10));
    p.shutdown();
}

/// Denetleyici: görüşmeden önce susturan kullanıcı; pipeline susturulmuş başlar, durdurup
/// yeniden başlatınca da son istenen durumla başlar.
#[test]
fn controller_starts_and_restarts_pipeline_with_requested_state() {
    let mut c = Controller::new();
    c.handle_session(SessionCommand::SetMuted(true), None)
        .unwrap();
    assert!(c.media_start().muted);
    for round in 0..2 {
        let mut b = backend();
        c.start_pipeline(&mut b, mem_loop(), None, cfg(MediaStart::default()))
            .unwrap();
        assert!(c.pipeline().unwrap().config().media.muted, "tur {round}");
        assert!(wait_until(T5, || c
            .pipeline()
            .unwrap()
            .snapshot()
            .tx_wakeups
            > 30));
        assert_eq!(c.pipeline().unwrap().snapshot().tx_frames, 0, "tur {round}");
        assert!(wait_until(T5, || c.media_status().confirmed));
        c.stop_pipeline();
    }
    // Susturma açılınca (pipeline yokken) bir sonraki başlangıç sesli.
    c.handle_session(SessionCommand::SetMuted(false), None)
        .unwrap();
    let mut b = backend();
    c.start_pipeline(&mut b, mem_loop(), None, cfg(MediaStart::default()))
        .unwrap();
    assert!(!c.pipeline().unwrap().config().media.muted);
    assert!(wait_until(T5, || c
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_frames
        > 10));
    c.stop_pipeline();
}

/// REVIEW T006 DÜŞÜK-1: pipeline tek bir susturma açılış kesimi tutar; yakalama yeniden
/// açılınca yeni yakalama ucu aynı kesimi uygular (devir sırasında kurulan kesim kaybolmaz),
/// yeniden açılıştan sonra susturma/açma ses akışını bozmaz.
#[test]
fn capture_reopen_keeps_the_single_privacy_cut_and_unmute_works() {
    use std::sync::Arc;
    use sv_core::audio::Direction;
    use sv_core::pipeline::PipelineCommand;

    let mut b = backend();
    let mut p = Pipeline::start(&mut b, mem_loop(), None, cfg(MediaStart::default())).unwrap();
    let cut = p.privacy_cut();
    assert!(wait_until(T5, || p.snapshot().tx_frames > 10));

    p.reopen(Direction::Capture, &mut b).unwrap();
    assert!(
        Arc::ptr_eq(&cut, &p.privacy_cut()),
        "yeniden açılışta kesim değişti"
    );

    // Susturma → açma (yeniden açılıştan sonra): ses yine gider.
    p.send(PipelineCommand::SetMuted(true)).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    p.send(PipelineCommand::SetMuted(false)).unwrap();
    let f0 = p.snapshot().tx_frames;
    assert!(wait_until(T5, || p.snapshot().tx_frames > f0 + 20));

    // Kesim pipeline'ın tuttuğu nesneden kurulur (TX'in açılışta yaptığı gibi): yeni
    // yakalama ucu bunu uygular. Sahte cihazın damgası akış başından sayar (100 ns); kesim
    // 10 s'ye kurulunca yeni akışın ilk 10 s'lik paketleri halkaya yazılmaz.
    let dropped0 = cut.dropped_samples();
    cut.arm(100_000_000);
    assert!(
        wait_until(T5, || cut.dropped_samples() > dropped0 + 4_800),
        "yeni yakalama ucu paylaşılan kesimi uygulamıyor"
    );
    assert_eq!(p.collect_returned(), 0);
    p.shutdown();
}
