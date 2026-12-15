//! Microphone test (T012-E): when it may start, when it must stop, and its texts.
//!
//! The test opens the selected microphone without any network, shows its level and can play
//! it back live into the headphones ("hear yourself"). Nothing is recorded or written to
//! disk; it ends by itself after `sv_engine::mic_test::MAX_DURATION` (10 s). It is started
//! and stopped only by the user, never during a call, and it is stopped as soon as a call
//! starts or the window is hidden. It starts in the saved outgoing mode (`Ham`, `Hafif` or
//! `Güçlü`, T008-B1) so the user hears what the sibling would hear; the A/B switch offers the
//! same modes and does not change the saved setting.
//!
//! T012E-D3/D4: the app asks for the (non-blocking) stop **at the moment** the reason
//! appears — when the window is hidden or closed to the tray, when the Settings page (where
//! the test lives) is left, when a state event leaves the idle states and when a command that
//! starts a call is handed to the session — instead of waiting for a later UI pass (which,
//! while hidden, may not come until the test ends by itself).

use std::time::{Duration, Instant};

use sv_core::engine::{SessionCommand, SessionState};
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

/// A running test must stop: a call is starting/running (its audio takes over), the window
/// was hidden (nobody sees the meter; the playback must not continue unseen) or the Settings
/// page — the only place that shows the test and its stop button — is no longer the page.
pub const fn must_stop(
    state: SessionState,
    pipeline_running: bool,
    hidden: bool,
    on_settings_page: bool,
) -> bool {
    hidden || !on_settings_page || can_start(state, pipeline_running).is_err()
}

/// The command starts (or restarts) a call: the session will open the audio devices, so a
/// running test is stopped as the command is handed over (not when the state event arrives).
/// `CreateRoom` only listens (the test may go on, as in [`can_start`]); mute, deafen, NS mode
/// and SAS answers do not open devices.
pub const fn command_starts_call(cmd: &SessionCommand) -> bool {
    matches!(
        cmd,
        SessionCommand::JoinWithInvite(_)
            | SessionCommand::AcceptInviteResponse(_)
            | SessionCommand::CallPairedPeer
            | SessionCommand::ReconnectNow
            // T016-B: accepting a ringing call opens the call's devices.
            | SessionCommand::AcceptCall
    )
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
        MicTestPhase::Finished(MicTestEnd::CaptureFailed) => super::caps::pick(
            super::caps::CURRENT,
            CAPTURE_FAILED_WINDOWS,
            CAPTURE_FAILED_MAC,
        ),
        MicTestPhase::Finished(MicTestEnd::Failed) => "Test sırasında ses cihazı hata verdi.",
    }
}

/// The microphone could not be opened (Windows).
pub const CAPTURE_FAILED_WINDOWS: &str = "Mikrofon açılamadı. Seçili mikrofonun takılı \
olduğunu ve Windows gizlilik ayarlarında mikrofon iznini kontrol edin.";
/// The microphone could not be opened (macOS trial, T015-B).
/// The first open can fail or time out while the macOS permission prompt is still on screen.
pub const CAPTURE_FAILED_MAC: &str = "Mikrofon açılamadı. macOS mikrofon izni sorduysa \
\"İzin Ver\"e basın ve testi yeniden deneyin. İzni daha önce reddettiyseniz Sistem Ayarları → \
Gizlilik ve Güvenlik → Mikrofon bölümünde SefaVoice'u açın, sonra yeniden deneyin. Seçili \
mikrofonun takılı olduğunu da kontrol edin.";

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

    const ALL: [SessionState; 10] = [
        SessionState::Idle,
        SessionState::Listening,
        SessionState::Connecting,
        SessionState::Authenticating,
        SessionState::ConnectedProvisional,
        SessionState::Connected,
        SessionState::Reconnecting,
        SessionState::NewInviteRequired,
        SessionState::Ringing { incoming: true },
        SessionState::Ringing { incoming: false },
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
            assert_eq!(must_stop(s, false, false, true), !idle, "{s:?}");
            assert!(must_stop(s, true, false, true), "{s:?}");
            assert!(must_stop(s, false, true, true), "hidden: {s:?}");
        }
    }

    /// T012E-D3/D4: hidden/closed to tray, leaving Settings, and leaving idle each stop the
    /// test on their own; only idle + visible + on Settings keeps it running.
    #[test]
    fn stops_when_hidden_off_settings_or_leaving_idle() {
        for s in ALL {
            let idle = matches!(
                s,
                SessionState::Idle | SessionState::Listening | SessionState::NewInviteRequired
            );
            for pipeline in [false, true] {
                for hidden in [false, true] {
                    for on_settings in [false, true] {
                        let keep = idle && !pipeline && !hidden && on_settings;
                        assert_eq!(
                            must_stop(s, pipeline, hidden, on_settings),
                            !keep,
                            "{s:?} pipeline={pipeline} hidden={hidden} settings={on_settings}"
                        );
                    }
                }
            }
        }
        // Leaving Settings alone (idle, visible) stops it.
        assert!(must_stop(SessionState::Idle, false, false, false));
        assert!(!must_stop(SessionState::Idle, false, false, true));
    }

    /// T012E-D3: commands that open the call's audio devices stop the test when sent.
    #[test]
    fn call_starting_commands_stop_the_test() {
        use sv_core::pipeline::NsMode;
        use sv_core::redact::SecretString;
        for c in [
            SessionCommand::JoinWithInvite(SecretString::new(String::from("x"))),
            SessionCommand::AcceptInviteResponse(SecretString::new(String::from("x"))),
            SessionCommand::CallPairedPeer,
            SessionCommand::ReconnectNow,
            SessionCommand::AcceptCall,
        ] {
            assert!(command_starts_call(&c), "{c:?}");
        }
        for c in [
            SessionCommand::CreateRoom,
            SessionCommand::CancelInvite,
            SessionCommand::ConfirmSas(true),
            SessionCommand::HangUp,
            SessionCommand::ForgetPeer,
            SessionCommand::RenewIdentity,
            SessionCommand::SetMuted(true),
            SessionCommand::SetDeafened(true),
            SessionCommand::SetNsMode(NsMode::Light),
            SessionCommand::RejectCall,
        ] {
            assert!(!command_starts_call(&c), "{c:?}");
        }
    }

    /// T008-B1: the test chain is built exactly as `SefaApp::start_mic_test` builds it
    /// (`effective_mode(saved)` into the test's own `DspControl`, then `build_tx_chain` with the
    /// default config), so it runs in the saved mode, `Güçlü` included; the A/B switch
    /// (`set_mic_mode` → the same control) changes the running chain's mode in place.
    /// `sv-dsp` is a dependency of the windowed app only, so this runs on Windows and macOS.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn test_chain_runs_in_the_saved_mode_and_follows_ab() {
        use crate::vm::settings::{OFFERED_MODES, effective_mode};
        use sv_core::pipeline::NsMode;
        use sv_dsp::chain::{DspConfig, DspControl, build_tx_chain};
        for saved in [NsMode::Raw, NsMode::Light, NsMode::Strong, NsMode::High] {
            let dsp = DspControl::new(NsMode::Light);
            dsp.set_mode(effective_mode(saved));
            let chain = build_tx_chain(&DspConfig::default(), &dsp).unwrap();
            let ns = chain.noise_suppressor.as_ref().unwrap();
            assert_eq!(ns.mode(), effective_mode(saved), "{saved:?}");
            for ab in OFFERED_MODES {
                dsp.set_mode(effective_mode(ab));
                assert_eq!(ns.mode(), ab, "A/B {saved:?} -> {ab:?}");
            }
        }
    }

    /// T008-B1 (all platforms): every saved mode starts the test in an offered mode, the saved
    /// `Güçlü` stays `Güçlü`, and every A/B choice is one of the offered modes.
    #[test]
    fn test_start_mode_is_the_saved_offered_mode() {
        use crate::vm::settings::{OFFERED_MODES, effective_mode};
        use sv_core::pipeline::NsMode;
        assert_eq!(effective_mode(NsMode::Strong), NsMode::Strong);
        for saved in [NsMode::Raw, NsMode::Light, NsMode::Strong, NsMode::High] {
            assert!(OFFERED_MODES.contains(&effective_mode(saved)), "{saved:?}");
        }
        assert!(OFFERED_MODES.contains(&NsMode::Strong));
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

    /// T015-B: the "microphone could not be opened" text names the right settings place.
    #[test]
    fn capture_failed_text_per_platform() {
        let t = phase_text(MicTestPhase::Finished(MicTestEnd::CaptureFailed));
        let mac = cfg!(target_os = "macos");
        assert_eq!(t == CAPTURE_FAILED_MAC, mac);
        assert_eq!(t == CAPTURE_FAILED_WINDOWS, !mac);
        assert!(!CAPTURE_FAILED_MAC.contains("Windows"));
        assert!(CAPTURE_FAILED_MAC.contains("Sistem Ayarları"));
        assert!(CAPTURE_FAILED_MAC.contains("İzin Ver"));
        assert!(CAPTURE_FAILED_MAC.contains("yeniden deneyin"));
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
