//! Warnings shown at the top of the window (from real state only). The texts, and the fixed
//! help texts of the diagnostics page, are in [`super::i18n`].

use sv_engine::events::HotkeyStatus;
use sv_engine::session::{AddressInputError, OwnCodeWarning};

use super::i18n::{
    ADDRESS_FIX_INVALID, ADDRESS_FIX_UNUSABLE, BLUETOOTH, ELEVATED_PTT, HOTKEYS_FAILED,
    NS_FALLBACK, OWN_CODE_LAN_ONLY, PORT_FALLBACK, PTT_NOT_IN_MAC_TRIAL, PTT_UNAVAILABLE,
    SAVE_FAILED, STUN_FAILED, Text,
};

/// T017 follow-up LOW-2: the banner text for an internet address from Settings → Advanced
/// that cannot be used. It says where to fix it; the engine's detailed text (format, reason)
/// is drawn under the field itself, on the Advanced page.
pub const fn address_input_text(e: AddressInputError) -> Text {
    match e {
        AddressInputError::Invalid => ADDRESS_FIX_INVALID,
        AddressInputError::Unusable | AddressInputError::PortZero => ADDRESS_FIX_UNUSABLE,
    }
}

/// Whether the session listens on another port than the one it asked for (T016-A). `wanted`
/// is the configured port (`0` = any, never a fallback); `local` the port the engine reports
/// (`0` = not known yet).
pub const fn port_fell_back(wanted: u16, local: u16) -> bool {
    wanted != 0 && local != 0 && wanted != local
}

/// Text for the engine's own-code warning.
pub const fn own_code_text(w: OwnCodeWarning) -> Text {
    match w {
        OwnCodeWarning::LanOnlyStunOff => OWN_CODE_LAN_ONLY,
        OwnCodeWarning::StunFailed => STUN_FAILED,
    }
}

/// Inputs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct WarnInput {
    /// The platform reported a Bluetooth capture endpoint this run.
    pub bluetooth_capture: bool,
    /// Hotkey health.
    pub hotkey: HotkeyStatus,
    /// A hotkey is bound.
    pub any_hotkey: bool,
    /// PTT mode effective.
    pub ptt_mode: bool,
    /// An audio stream was lost and not yet reported as working again.
    pub audio_lost: bool,
    /// Last settings save failed.
    pub save_failed: bool,
    /// The settings ask for push-to-talk (enabled and a key bound).
    pub ptt_configured: bool,
    /// The hotkey/platform thread is running (push-to-talk can work at all).
    pub hotkeys_running: bool,
    /// Noise reduction fell back during this call (deadline guard).
    pub ns_fallback: bool,
    /// This build does not offer push-to-talk at all (macOS trial, `vm::caps`).
    pub ptt_not_offered: bool,
    /// T016-A: warning about my current invite/response code (engine, while the code is in use).
    pub own_code: Option<OwnCodeWarning>,
    /// T016-A: the fixed port could not be used this run.
    pub port_fallback: bool,
}

/// Active warnings, most important first.
pub fn active(i: &WarnInput) -> Vec<Text> {
    let mut out = Vec::new();
    if i.audio_lost {
        // Windows text unchanged; the macOS trial promises no automatic reopening (`vm::caps`).
        out.push(super::caps::audio_lost_text(super::caps::CURRENT));
    }
    // The microphone is open although the user chose push-to-talk: as important as a lost
    // device (privacy), so right after it.
    if i.ptt_configured && !i.hotkeys_running {
        out.push(if i.ptt_not_offered {
            PTT_NOT_IN_MAC_TRIAL
        } else {
            PTT_UNAVAILABLE
        });
    }
    // Connection problems the user can still fix before sharing the code / calling.
    if let Some(w) = i.own_code {
        out.push(own_code_text(w));
    }
    if i.port_fallback {
        out.push(PORT_FALLBACK);
    }
    if i.any_hotkey && i.hotkey.registration_failed {
        out.push(HOTKEYS_FAILED);
    }
    if i.ptt_mode && i.hotkey.elevated_foreground {
        out.push(ELEVATED_PTT);
    }
    if i.ns_fallback {
        out.push(NS_FALLBACK);
    }
    if i.bluetooth_capture {
        out.push(BLUETOOTH);
    }
    if i.save_failed {
        out.push(SAVE_FAILED);
    }
    out
}

/// Per-call noise-reduction fallback state (UI thread). The engine's counter
/// (`sv_engine::meter::NsWatch::fallbacks`) lives as long as the app; a warning is about the
/// current call only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NsFallbackTracker {
    in_call: bool,
    baseline: u64,
    event: bool,
}

impl NsFallbackTracker {
    /// `fallbacks`: the engine's counter now; `event`: an `EngineEvent::NsFallback` arrived
    /// since the previous call. Returns whether the warning shows.
    pub fn update(&mut self, in_call: bool, fallbacks: u64, event: bool) -> bool {
        if in_call && !self.in_call {
            self.baseline = fallbacks;
            self.event = false;
        }
        if !in_call {
            self.event = false;
        }
        self.in_call = in_call;
        self.event |= in_call && event;
        in_call && (fallbacks > self.baseline || self.event)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::vm::i18n::{
        DIAG_PORT_MAPPED_DIFFERS, HELP_ELEVATED_GAME, HELP_FIREWALL, HELP_SMART_APP_CONTROL,
    };

    /// The lost-device text this build shows (Windows text on Windows/Linux, `vm::caps`).
    const LOST: Text = super::super::caps::audio_lost_text(super::super::caps::CURRENT);

    #[test]
    fn warnings_follow_state_only() {
        assert!(active(&WarnInput::default()).is_empty());
        let mut i = WarnInput {
            hotkey: HotkeyStatus {
                registration_failed: true,
                elevated_foreground: true,
            },
            ..WarnInput::default()
        };
        // No hotkey bound / no PTT: nothing to warn about.
        assert!(active(&i).is_empty());
        i.any_hotkey = true;
        assert_eq!(active(&i), [HOTKEYS_FAILED]);
        i.ptt_mode = true;
        assert_eq!(active(&i), [HOTKEYS_FAILED, ELEVATED_PTT]);
        i.bluetooth_capture = true;
        i.audio_lost = true;
        i.save_failed = true;
        assert_eq!(
            active(&i),
            [LOST, HOTKEYS_FAILED, ELEVATED_PTT, BLUETOOTH, SAVE_FAILED]
        );
    }

    /// T012 LOW-6: push-to-talk chosen but no hotkey thread → a top banner (the mic is open).
    #[test]
    fn ptt_without_hotkey_thread_is_a_top_banner() {
        let mut i = WarnInput {
            ptt_configured: true,
            hotkeys_running: true,
            ..WarnInput::default()
        };
        assert!(active(&i).is_empty(), "PTT works");
        i.hotkeys_running = false;
        assert_eq!(active(&i), [PTT_UNAVAILABLE]);
        // Open-mic mode chosen: nothing to warn about even without the thread.
        i.ptt_configured = false;
        assert!(active(&i).is_empty());
        // Ordered right after a lost device, before the other warnings.
        let i = WarnInput {
            ptt_configured: true,
            audio_lost: true,
            bluetooth_capture: true,
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [LOST, PTT_UNAVAILABLE, BLUETOOTH]);
        assert!(PTT_UNAVAILABLE.tr.contains("sürekli açık"));
        assert!(PTT_UNAVAILABLE.en.contains("always on"));
    }

    /// T015-B: on the macOS trial a settings file asking for push-to-talk shows the "open
    /// microphone" banner with the trial wording (never the "restart" advice).
    #[test]
    fn ptt_in_settings_on_mac_trial_is_an_open_mic_banner() {
        let mut i = WarnInput {
            ptt_configured: true,
            hotkeys_running: false,
            ptt_not_offered: true,
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [PTT_NOT_IN_MAC_TRIAL]);
        assert!(PTT_NOT_IN_MAC_TRIAL.tr.contains("sürekli açık"));
        assert!(PTT_NOT_IN_MAC_TRIAL.en.contains("always on"));
        assert!(!PTT_NOT_IN_MAC_TRIAL.tr.contains("Windows"));
        // Open-mic mode chosen: nothing to say.
        i.ptt_configured = false;
        assert!(active(&i).is_empty());
        // Windows wording unchanged when PTT is offered.
        i.ptt_configured = true;
        i.ptt_not_offered = false;
        assert_eq!(active(&i), [PTT_UNAVAILABLE]);
    }

    /// T012-E: the noise-reduction fallback is a visible warning while it applies (this
    /// call), and only then.
    #[test]
    fn ns_fallback_warning() {
        let mut i = WarnInput::default();
        assert!(active(&i).is_empty());
        i.ns_fallback = true;
        assert_eq!(active(&i), [NS_FALLBACK]);
        i.bluetooth_capture = true;
        i.audio_lost = true;
        assert_eq!(active(&i), [LOST, NS_FALLBACK, BLUETOOTH]);
        assert!(NS_FALLBACK.tr.contains("devam ediyor"));
    }

    /// The app decides `ns_fallback` per call from the engine's counter.
    #[test]
    fn ns_fallback_follows_the_call() {
        let mut t = NsFallbackTracker::default();
        // Before any call: nothing.
        assert!(!t.update(false, 0, false));
        // Fallbacks from an earlier call are not this call's.
        assert!(!t.update(false, 3, false));
        assert!(!t.update(true, 3, false), "call starts: baseline 3");
        assert!(!t.update(true, 3, false));
        assert!(t.update(true, 4, false), "fell back in this call");
        assert!(t.update(true, 4, false), "stays for the rest of the call");
        assert!(!t.update(false, 4, false), "call ended");
        assert!(!t.update(true, 4, false), "new call, new baseline");
        // An engine event alone also warns, for the current call only.
        assert!(t.update(true, 4, true));
        assert!(t.update(true, 4, false), "event is sticky within the call");
        assert!(!t.update(false, 4, false));
        assert!(!t.update(true, 4, false));
    }

    /// T016-A: the connection warnings follow engine/app state only, in a fixed order, and
    /// never contain an address or a port number.
    /// LOW-2: every address input error is told with where to fix it.
    #[test]
    fn address_input_errors_name_the_place() {
        for e in [
            AddressInputError::Invalid,
            AddressInputError::Unusable,
            AddressInputError::PortZero,
        ] {
            let t = address_input_text(e);
            assert!(t.tr.contains("Ayarlar → Gelişmiş"), "{e:?}");
            assert!(t.en.contains("Settings → Advanced"), "{e:?}");
        }
        assert_eq!(
            address_input_text(AddressInputError::Invalid),
            ADDRESS_FIX_INVALID
        );
        assert_eq!(
            address_input_text(AddressInputError::PortZero),
            ADDRESS_FIX_UNUSABLE
        );
    }

    #[test]
    fn connection_warnings() {
        let mut i = WarnInput {
            own_code: Some(OwnCodeWarning::LanOnlyStunOff),
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [OWN_CODE_LAN_ONLY]);
        i.own_code = Some(OwnCodeWarning::StunFailed);
        assert_eq!(active(&i), [STUN_FAILED]);
        i.port_fallback = true;
        i.audio_lost = true;
        i.bluetooth_capture = true;
        assert_eq!(active(&i), [LOST, STUN_FAILED, PORT_FALLBACK, BLUETOOTH]);
        i.own_code = None;
        assert_eq!(active(&i), [LOST, PORT_FALLBACK, BLUETOOTH]);
        for t in [
            OWN_CODE_LAN_ONLY,
            STUN_FAILED,
            PORT_FALLBACK,
            DIAG_PORT_MAPPED_DIFFERS,
        ] {
            for s in [t.tr, t.en] {
                assert!(!s.bytes().any(|b| b.is_ascii_digit()), "{s}");
            }
        }
        assert!(OWN_CODE_LAN_ONLY.tr.contains("Dış adresimi otomatik bul"));
        assert!(STUN_FAILED.tr.starts_with("Dış adres bulunamadı"));
        // T016-A DÜŞÜK-5: no absolute claim; the option is the easy way and typing the modem's
        // address by hand comes last, marked as advanced.
        assert!(
            OWN_CODE_LAN_ONLY
                .tr
                .contains("büyük olasılıkla bağlanılamaz")
        );
        let easy = OWN_CODE_LAN_ONLY
            .tr
            .find("Dış adresimi otomatik bul")
            .unwrap();
        let manual = OWN_CODE_LAN_ONLY.tr.find("İleri düzey").unwrap();
        assert!(easy < manual);
        let easy = OWN_CODE_LAN_ONLY
            .en
            .find("Find my outside address")
            .unwrap();
        let manual = OWN_CODE_LAN_ONLY.en.find("Advanced").unwrap();
        assert!(easy < manual);
        assert!(OWN_CODE_LAN_ONLY.en.contains("most likely"));
        assert!(OWN_CODE_LAN_ONLY.tr.ends_with("girebilirsin.)"));
        assert!(DIAG_PORT_MAPPED_DIFFERS.tr.ends_with("yine kurulabilir."));
        assert!(!DIAG_PORT_MAPPED_DIFFERS.tr.contains("çoğu zaman"));
    }

    #[test]
    fn port_fallback_detection() {
        assert!(!port_fell_back(47_820, 47_820));
        assert!(port_fell_back(47_820, 51_234));
        assert!(!port_fell_back(0, 51_234), "any port asked: no fallback");
        assert!(!port_fell_back(47_820, 0), "unknown yet");
    }

    #[test]
    fn help_texts_promise_no_system_change() {
        assert!(HELP_FIREWALL.tr.contains("kuralı eklemez"));
        assert!(HELP_FIREWALL.en.contains("adds no firewall rule"));
        assert!(HELP_SMART_APP_CONTROL.tr.contains("değiştirmez"));
        assert!(HELP_SMART_APP_CONTROL.en.contains("does not change it"));
        assert!(HELP_ELEVATED_GAME.tr.contains("yönetici olarak çalışmaz"));
        assert!(
            HELP_ELEVATED_GAME
                .en
                .contains("never runs as administrator")
        );
    }
}
