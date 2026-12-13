//! Microphone test (T012-E): when it may start, when it must stop, and its texts.
//!
//! The test opens the selected microphone without any network, shows its level and can play
//! it back live into the headphones ("hear yourself"). Nothing is recorded or written to
//! disk; it ends by itself after `sv_engine::mic_test::MAX_DURATION` (10 s). It is started
//! and stopped only by the user, never during a call, and it is stopped as soon as a call
//! starts or the window is hidden. Ham/Hafif A/B switching uses only the existing modes and
//! does not change the saved setting.

use std::time::{Duration, Instant};

use sv_core::engine::SessionState;
use sv_engine::mic_test::{MicTestEnd, MicTestPhase};

/// Shown with the test controls.
pub const PRIVACY_NOTE: &str = "Test yalnız bu bilgisayarda çalışır: ses kaydedilmez, diske \
yazılmaz ve hiçbir yere gönderilmez. En çok 10 saniye sürer.";
/// Hear-yourself hint (feedback with speakers).
pub const LOOPBACK_HINT: &str = "Kendinizi duymak için kulaklık takın. Hoparlörle denerseniz \
ses mikrofona geri döner ve çınlama yapabilir.";
/// A/B hint.
pub const AB_HINT: &str = "Karşılaştırma (yalnız bu test için; ayarınız değişmez):";
/// The test cannot start because a call is on.
pub const BLOCKED_IN_CALL: &str = "Görüşme sürerken mikrofon testi yapılamaz.";

/// May the user start a test now? `Err(text)` says why not.
pub const fn can_start(state: SessionState, pipeline_running: bool) -> Result<(), &'static str> {
    if pipeline_running {
        return Err(BLOCKED_IN_CALL);
    }
    match state {
        SessionState::Idle | SessionState::Listening | SessionState::NewInviteRequired => Ok(()),
        _ => Err(BLOCKED_IN_CALL),
    }
}

/// A running test must stop: a call is starting/running (its audio takes over) or the
/// window was hidden (nobody sees the meter; the playback must not continue unseen).
pub const fn must_stop(state: SessionState, pipeline_running: bool, hidden: bool) -> bool {
    hidden || can_start(state, pipeline_running).is_err()
}

/// Status line of the test.
pub const fn phase_text(phase: MicTestPhase) -> &'static str {
    match phase {
        MicTestPhase::Starting => "Mikrofon açılıyor…",
        MicTestPhase::Running => "Test sürüyor. Bir şeyler söyleyin.",
        MicTestPhase::Finished(MicTestEnd::TimeUp) => "Test bitti (10 saniye doldu).",
        MicTestPhase::Finished(MicTestEnd::Stopped) => "Test durduruldu.",
        MicTestPhase::Finished(MicTestEnd::NoBackend) => {
            "Ses sistemi başlatılamadı. Uygulamayı yeniden açmayı deneyin."
        }
        MicTestPhase::Finished(MicTestEnd::CaptureFailed) => {
            "Mikrofon açılamadı. Seçili mikrofonun takılı olduğunu ve Windows gizlilik \
             ayarlarında mikrofon iznini kontrol edin."
        }
        MicTestPhase::Finished(MicTestEnd::Failed) => "Test sırasında ses cihazı hata verdi.",
    }
}

/// Shown when the output could not be opened (level only).
pub const NO_LOOPBACK: &str = "Kulaklık/hoparlör açılamadı; yalnız mikrofon seviyesi gösteriliyor.";

/// Whole seconds left (rounded up), for the countdown.
pub fn remaining_secs(started: Instant, now: Instant, max: Duration) -> u64 {
    let left = max.saturating_sub(now.saturating_duration_since(started));
    left.as_millis()
        .div_ceil(1000)
        .try_into()
        .unwrap_or(u64::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const ALL: [SessionState; 8] = [
        SessionState::Idle,
        SessionState::Listening,
        SessionState::Connecting,
        SessionState::Authenticating,
        SessionState::ConnectedProvisional,
        SessionState::Connected,
        SessionState::Reconnecting,
        SessionState::NewInviteRequired,
    ];

    #[test]
    fn never_during_a_call() {
        for s in ALL {
            let idle = matches!(
                s,
                SessionState::Idle | SessionState::Listening | SessionState::NewInviteRequired
            );
            assert_eq!(can_start(s, false).is_ok(), idle, "{s:?}");
            // Audio pipeline running (a call's devices are open): never.
            assert_eq!(can_start(s, true), Err(BLOCKED_IN_CALL), "{s:?}");
            assert_eq!(must_stop(s, false, false), !idle, "{s:?}");
            assert!(must_stop(s, true, false), "{s:?}");
            assert!(must_stop(s, false, true), "hidden: {s:?}");
        }
    }

    #[test]
    fn texts_are_plain_and_promise_no_recording() {
        assert!(PRIVACY_NOTE.contains("kaydedilmez"));
        assert!(PRIVACY_NOTE.contains("diske"));
        assert!(LOOPBACK_HINT.contains("kulaklık"));
        assert!(AB_HINT.contains("ayarınız değişmez"));
        for p in [
            MicTestPhase::Starting,
            MicTestPhase::Running,
            MicTestPhase::Finished(MicTestEnd::TimeUp),
            MicTestPhase::Finished(MicTestEnd::Stopped),
            MicTestPhase::Finished(MicTestEnd::NoBackend),
            MicTestPhase::Finished(MicTestEnd::CaptureFailed),
            MicTestPhase::Finished(MicTestEnd::Failed),
        ] {
            assert!(!phase_text(p).is_empty());
        }
    }

    #[test]
    fn countdown() {
        let t0 = Instant::now();
        let max = Duration::from_secs(10);
        assert_eq!(remaining_secs(t0, t0, max), 10);
        assert_eq!(remaining_secs(t0, t0 + Duration::from_millis(100), max), 10);
        assert_eq!(
            remaining_secs(t0, t0 + Duration::from_millis(9_001), max),
            1
        );
        assert_eq!(remaining_secs(t0, t0 + Duration::from_secs(10), max), 0);
        assert_eq!(remaining_secs(t0, t0 + Duration::from_secs(99), max), 0);
    }
}
