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
use sv_engine::controller::Controller;
use sv_engine::pipeline::{MediaStart, Pipeline, PipelineConfig};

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
        ..PipelineConfig::default()
    }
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
