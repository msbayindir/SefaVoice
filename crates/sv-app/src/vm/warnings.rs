//! Warnings shown at the top of the window (from real state only). The texts, and the fixed
//! help texts of the diagnostics page, are in [`super::i18n`].

use std::net::SocketAddr;

use sv_engine::events::HotkeyStatus;
use sv_engine::session::{
    AddressInputError, InternetAddress, OwnCodeWarning, parse_internet_address_with,
};
use sv_net::transport::Ipv6State;

use super::i18n::{
    ADDRESS_FIX_INVALID, ADDRESS_FIX_UNUSABLE, ADDRESS_FORMAT, ADDRESS_IPV6, BLUETOOTH,
    ELEVATED_PTT, IPV6_AFTER_RESTART, IPV6_STATUS_UNAVAILABLE, NS_FALLBACK, NS_HIGH_FAILED,
    OWN_CODE_LAN_ONLY, OWN_CODE_V6_ONLY, PORT_FALLBACK, PTT_KEY_UNUSABLE_MAC, PTT_NEEDS_PERMISSION,
    PTT_UNAVAILABLE, SAVE_FAILED, STUN_FAILED, Text,
};

/// T017 follow-up LOW-2: the banner text for an internet address from Settings → Advanced
/// that cannot be used. It says where to fix it; the engine's detailed text (format, reason)
/// is drawn under the field itself, on the Advanced page.
pub const fn address_input_text(e: AddressInputError) -> Text {
    match e {
        AddressInputError::Invalid => ADDRESS_FIX_INVALID,
        AddressInputError::Unusable
        | AddressInputError::PortZero
        | AddressInputError::Ipv6Unsupported => ADDRESS_FIX_UNUSABLE,
    }
}

/// T024: whether an IPv6 address may be typed by hand now. It needs a running IPv6 socket;
/// otherwise the code would carry an address nobody listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualV6 {
    /// The setting is on and the session's IPv6 socket is open.
    Allowed,
    /// The setting is off.
    SettingOff,
    /// Just turned on: the running session started without IPv6.
    AfterRestart,
    /// The session could not open the IPv6 socket.
    Unavailable,
    /// The setting is on and no session runs yet: the socket is opened when it starts. The
    /// input is accepted for now and checked again then (`SefaApp::start_session`).
    NotStarted,
}

impl ManualV6 {
    /// `on`: the saved setting; `state`: the running session's socket (`None` = no session).
    pub const fn new(on: bool, state: Option<Ipv6State>) -> Self {
        match state {
            _ if !on => Self::SettingOff,
            Some(Ipv6State::Active) => Self::Allowed,
            Some(Ipv6State::Off) => Self::AfterRestart,
            Some(Ipv6State::Unavailable) => Self::Unavailable,
            None => Self::NotStarted,
        }
    }

    /// Why an IPv6 address is refused (`None`: it is not).
    pub const fn refusal(self) -> Option<Text> {
        match self {
            Self::Allowed | Self::NotStarted => None,
            Self::SettingOff => Some(ADDRESS_IPV6),
            Self::AfterRestart => Some(IPV6_AFTER_RESTART),
            Self::Unavailable => Some(IPV6_STATUS_UNAVAILABLE),
        }
    }

    /// The reason to show for `input` when only the missing socket refuses it: a usable IPv6
    /// address while the setting is on. With the setting off the engine's own text is shown.
    pub fn socket_refusal(self, input: &str) -> Option<Text> {
        if self == Self::SettingOff {
            return None;
        }
        match parse_internet_address_with(input, true) {
            Ok(Some(a)) if a.peer_addr().expose().ip().to_canonical().is_ipv6() => self.refusal(),
            _ => None,
        }
    }
}

/// My own internet address as typed in Settings → Advanced (goes into my codes).
pub fn parse_own_address(input: &str, v6: ManualV6) -> Result<Option<InternetAddress>, Text> {
    if let Some(t) = v6.socket_refusal(input) {
        return Err(t);
    }
    parse_internet_address_with(input, v6 != ManualV6::SettingOff).map_err(address_input_text)
}

/// The other side's address as typed in Settings → Advanced (`IP:port`). Empty = `Ok(None)`.
/// An IPv6 address (`[address]:port`, not IPv4-mapped) is accepted only as `v6` allows
/// (T024; else its [`ManualV6::refusal`]), and only if it can be reached from outside this
/// computer (not loopback, link-local, multicast or port 0: [`ADDRESS_FORMAT`]). Anything else that is not `IP:port` is [`ADDRESS_FORMAT`].
pub fn parse_peer_address(input: &str, v6: ManualV6) -> Result<Option<SocketAddr>, Text> {
    let text = input.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<SocketAddr>() {
        Ok(a) if a.ip().to_canonical().is_ipv6() => {
            if let Some(t) = v6.refusal() {
                return Err(t);
            }
            match parse_internet_address_with(text, true) {
                Ok(Some(_)) => Ok(Some(a)),
                Ok(None) | Err(_) => Err(ADDRESS_FORMAT),
            }
        }
        Ok(a) => Ok(Some(a)),
        Err(_) => Err(ADDRESS_FORMAT),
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
        OwnCodeWarning::V6OnlyStunOff => OWN_CODE_V6_ONLY,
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
    /// The hotkey/platform thread is running (push-to-talk can work at all; on the macOS
    /// trial: the event tap runs).
    pub hotkeys_running: bool,
    /// Noise reduction fell back during this call (deadline guard).
    pub ns_fallback: bool,
    /// T025: `Yüksek (yapay zekâ)` could not be loaded or broke (`DspControl::high_failed`);
    /// said instead of `ns_fallback`, whose reason (a busy computer) would be wrong.
    pub ns_high_failed: bool,
    /// T018: push-to-talk waits for the macOS "Input Monitoring" permission (macOS trial only;
    /// always `false` on Windows).
    pub ptt_needs_permission: bool,
    /// T018-D5: push-to-talk is set but its stored key cannot be used by this build (macOS
    /// trial: e.g. Caps Lock or Insert from a Windows settings file; always `false` on
    /// Windows). Neither the permission nor a restart helps: another key must be set.
    pub ptt_key_unusable: bool,
    /// T016-A: warning about my current invite/response code (engine, while the code is in use).
    pub own_code: Option<OwnCodeWarning>,
    /// T016-A: the fixed port could not be used this run.
    pub port_fallback: bool,
}

/// Note about the noise reduction, the same for a call and for the microphone test (T025-D4):
/// `Yüksek` broke, or it (or another mode) fell back because the computer could not keep up.
pub const fn ns_note(high_failed: bool, fell_back: bool) -> Option<Text> {
    if high_failed {
        Some(NS_HIGH_FAILED)
    } else if fell_back {
        Some(NS_FALLBACK)
    } else {
        None
    }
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
        out.push(if i.ptt_key_unusable {
            PTT_KEY_UNUSABLE_MAC
        } else if i.ptt_needs_permission {
            PTT_NEEDS_PERMISSION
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
        // Windows text unchanged; the macOS trial names no Windows reason (`vm::caps`).
        out.push(super::caps::hotkeys_failed_text(super::caps::CURRENT));
    }
    if i.ptt_mode && i.hotkey.elevated_foreground {
        out.push(ELEVATED_PTT);
    }
    out.extend(ns_note(i.ns_high_failed, i.ns_fallback));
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
        HOTKEYS_FAILED_MAC,
    };

    /// The lost-device text this build shows (Windows text on Windows/Linux, `vm::caps`).
    const LOST: Text = super::super::caps::audio_lost_text(super::super::caps::CURRENT);
    /// The shortcut-failure text this build shows (Windows text on Windows/Linux).
    const HOTKEYS_FAILED: Text =
        super::super::caps::hotkeys_failed_text(super::super::caps::CURRENT);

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

    /// T018: on the macOS trial, push-to-talk waiting for the "Input Monitoring" permission
    /// shows the "open microphone" banner saying where to give it (never the "restart" advice).
    #[test]
    fn ptt_waiting_for_mac_permission_is_an_open_mic_banner() {
        let mut i = WarnInput {
            ptt_configured: true,
            hotkeys_running: false,
            ptt_needs_permission: true,
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [PTT_NEEDS_PERMISSION]);
        assert!(PTT_NEEDS_PERMISSION.tr.contains("sürekli açık"));
        assert!(PTT_NEEDS_PERMISSION.en.contains("always on"));
        assert!(
            PTT_NEEDS_PERMISSION
                .tr
                .contains("Ayarlar → Bas-konuş ve kısayollar")
        );
        assert!(
            PTT_NEEDS_PERMISSION
                .en
                .contains("Settings → Push-to-talk and shortcuts")
        );
        assert!(!PTT_NEEDS_PERMISSION.tr.contains("Windows"));
        assert!(!PTT_NEEDS_PERMISSION.en.contains("Windows"));
        // The permission was given and the tap runs: nothing to say.
        i.hotkeys_running = true;
        assert!(active(&i).is_empty());
        // Open-mic mode chosen: nothing to say.
        i.hotkeys_running = false;
        i.ptt_configured = false;
        assert!(active(&i).is_empty());
        // Windows wording unchanged when no permission is involved.
        i.ptt_configured = true;
        i.ptt_needs_permission = false;
        assert_eq!(active(&i), [PTT_UNAVAILABLE]);
        // The Mac shortcut-failure text names no Windows reason.
        assert!(!HOTKEYS_FAILED_MAC.tr.contains("Windows"));
        assert!(HOTKEYS_FAILED_MAC.tr.contains("kapatıp yeniden aç"));
    }

    /// T018-D5: push-to-talk is set but its stored key cannot be used on the Mac. Whether no
    /// other key is bound (no tap, no permission needed) or another key needs the missing
    /// permission, or even runs, the banner says to set another key — never "restart" or
    /// "needs permission", which would not help.
    #[test]
    fn unusable_mac_ptt_key_asks_for_another_key() {
        // Case 1: only the unusable PTT key is bound: no tap is needed, nothing runs.
        let alone = WarnInput {
            ptt_configured: true,
            hotkeys_running: false,
            ptt_needs_permission: false,
            ptt_key_unusable: true,
            ..WarnInput::default()
        };
        assert_eq!(active(&alone), [PTT_KEY_UNUSABLE_MAC]);
        // Case 2: another (usable) shortcut is bound and the permission is missing.
        let other_needs_permission = WarnInput {
            ptt_needs_permission: true,
            any_hotkey: true,
            ..alone
        };
        assert_eq!(active(&other_needs_permission), [PTT_KEY_UNUSABLE_MAC]);
        // The other shortcut runs (permission given): PTT still cannot work.
        let other_runs = WarnInput {
            ptt_needs_permission: false,
            any_hotkey: true,
            ..alone
        };
        assert_eq!(active(&other_runs), [PTT_KEY_UNUSABLE_MAC]);
        // Open-mic mode chosen: nothing to say about the key here.
        assert!(
            active(&WarnInput {
                ptt_configured: false,
                ..alone
            })
            .is_empty()
        );
        let t = PTT_KEY_UNUSABLE_MAC;
        assert!(t.tr.contains("sürekli açık") && t.en.contains("always on"));
        assert!(t.tr.contains("başka bir tuş ata") && t.en.contains("Set another key"));
        assert!(t.tr.contains("Ayarlar → Bas-konuş ve kısayollar"));
        assert!(t.en.contains("Settings → Push-to-talk and shortcuts"));
        for w in ["yeniden başlat", "kapatıp yeniden aç", "izin", "Windows"] {
            assert!(!t.tr.contains(w), "{w}");
        }
        for w in ["restart", "open it again", "permission", "Windows"] {
            assert!(!t.en.contains(w), "{w}");
        }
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
        // T025: a broken engine is not blamed on a busy computer.
        i.ns_high_failed = true;
        assert_eq!(active(&i), [LOST, NS_HIGH_FAILED, BLUETOOTH]);
        assert!(NS_HIGH_FAILED.tr.contains("devam ediyor"));
        // T025-D4: the microphone test shows the same notes (nothing is sent there).
        assert_eq!(ns_note(false, false), None);
        assert_eq!(ns_note(false, true), Some(NS_FALLBACK));
        assert_eq!(ns_note(true, false), Some(NS_HIGH_FAILED));
        assert_eq!(ns_note(true, true), Some(NS_HIGH_FAILED));
        for t in [NS_FALLBACK, NS_HIGH_FAILED] {
            assert!(
                !t.tr.contains("görüşme") && !t.tr.contains("gitme"),
                "{t:?}"
            );
            assert!(!t.en.contains("call") && !t.en.contains("sent"), "{t:?}");
        }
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

    /// LOW-2: every address input error is told with where to fix it.
    #[test]
    fn address_input_errors_name_the_place() {
        for e in [
            AddressInputError::Invalid,
            AddressInputError::Unusable,
            AddressInputError::PortZero,
            AddressInputError::Ipv6Unsupported,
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
            address_input_text(AddressInputError::Unusable),
            ADDRESS_FIX_UNUSABLE
        );
        assert_eq!(
            address_input_text(AddressInputError::PortZero),
            ADDRESS_FIX_UNUSABLE
        );
        assert_eq!(
            address_input_text(AddressInputError::Ipv6Unsupported),
            ADDRESS_FIX_UNUSABLE
        );
    }

    /// With the IPv6 setting off a manual IPv6 peer address is refused with a plain text that
    /// says where to turn it on; IPv4 (also IPv4-mapped) passes unchanged; empty is no address;
    /// anything else is a format error.
    #[test]
    fn peer_address_refuses_ipv6_when_off() {
        let parse_peer_address = |s: &str| super::parse_peer_address(s, ManualV6::SettingOff);
        assert_eq!(parse_peer_address("   "), Ok(None));
        let v4: SocketAddr = "192.168.1.20:47820".parse().unwrap();
        assert_eq!(parse_peer_address(" 192.168.1.20:47820 "), Ok(Some(v4)));
        let mapped: SocketAddr = "[::ffff:203.0.113.7]:47820".parse().unwrap();
        assert_eq!(
            parse_peer_address("[::ffff:203.0.113.7]:47820"),
            Ok(Some(mapped))
        );
        for v6 in ["[2001:db8::7]:47820", "[fe80::1]:5000", "[::1]:47820"] {
            assert_eq!(parse_peer_address(v6), Err(ADDRESS_IPV6), "{v6}");
        }
        for bad in ["192.168.1.20", "2001:db8::7", "example.com:47820", "abc"] {
            assert_eq!(parse_peer_address(bad), Err(ADDRESS_FORMAT), "{bad}");
        }
        assert!(ADDRESS_IPV6.tr.starts_with("IPv6 kapalı."));
        assert!(ADDRESS_IPV6.tr.contains("Ayarlar → Bağlantı"));
        assert!(ADDRESS_IPV6.en.starts_with("IPv6 is off."));
        assert!(ADDRESS_IPV6.en.contains("Settings → Connection"));
        for t in [ADDRESS_IPV6, ADDRESS_FORMAT] {
            assert!(!t.tr.contains("2001") && !t.en.contains("2001"));
        }
    }

    /// T024 M-2: IPv6 by hand needs the running session's IPv6 socket, not just the setting;
    /// each refusal says the true reason, in both address fields. IPv4 never depends on it.
    #[test]
    fn manual_ipv6_follows_the_socket() {
        use Ipv6State::{Active, Off, Unavailable};
        const V6: &str = "[2a02:e0::9]:57980";
        for (on, state, refusal) in [
            (true, Some(Active), None),
            (true, None, None),
            (true, Some(Off), Some(IPV6_AFTER_RESTART)),
            (true, Some(Unavailable), Some(IPV6_STATUS_UNAVAILABLE)),
            (false, Some(Off), Some(ADDRESS_IPV6)),
            (false, Some(Active), Some(ADDRESS_IPV6)),
            (false, None, Some(ADDRESS_IPV6)),
        ] {
            let g = ManualV6::new(on, state);
            assert_eq!(g.refusal(), refusal, "{on} {state:?}");
            let peer = parse_peer_address(V6, g);
            let own = parse_own_address(V6, g);
            match refusal {
                None => {
                    assert_eq!(peer, Ok(Some(V6.parse().unwrap())));
                    let own = own.unwrap().unwrap();
                    assert_eq!(own.peer_addr().expose(), V6.parse().unwrap());
                    assert_eq!(g.socket_refusal(V6), None);
                }
                Some(t) => {
                    assert_eq!(peer, Err(t), "{on} {state:?}");
                    // Setting off: the banner points to the field, where the engine's text says
                    // it can be turned on.
                    let banner = if on { t } else { ADDRESS_FIX_UNUSABLE };
                    assert_eq!(own, Err(banner), "{on} {state:?}");
                    assert_eq!(g.socket_refusal(V6), on.then_some(t));
                }
            }
            // IPv4 and mistakes: the same answer in every state.
            for s in ["", "203.0.113.7", "203.0.113.7:0", "abc", "[::1]:5"] {
                assert_eq!(
                    parse_own_address(s, g),
                    parse_internet_address_with(s, false).map_err(address_input_text),
                    "{s}"
                );
                assert_eq!(g.socket_refusal(s), None, "{s}");
            }
        }
        assert!(IPV6_AFTER_RESTART.tr.contains("yeniden aç"));
        assert!(IPV6_AFTER_RESTART.en.contains("open the app again"));
        // Another program may hold the port: the text must not blame the computer.
        assert!(IPV6_STATUS_UNAVAILABLE.tr.contains("açılamadı"));
        assert!(IPV6_STATUS_UNAVAILABLE.en.contains("could not be opened"));
        // The window asks the socket, not only the setting (app.rs and ui.rs are not compiled
        // on Linux, so their source is checked).
        for (name, src) in [
            ("app.rs", include_str!("../app.rs")),
            ("ui.rs", include_str!("../ui.rs")),
        ] {
            assert!(!src.contains("parse_internet_address_with(&"), "{name}");
            assert!(!src.contains("ManualV6::Allowed"), "{name}");
        }
        let app: String = include_str!("../app.rs").split_whitespace().collect();
        assert!(app.contains(
            "ManualV6::new(self.ipv6_on(),self.handle.as_ref().map(SessionHandle::ipv6_state),)"
        ));
    }

    /// T024: with the setting on, `[address]:port` passes; the port stays required, unusable
    /// IPv6 addresses are refused, and IPv4 answers do not change.
    #[test]
    fn peer_address_accepts_ipv6_when_on() {
        for v6 in ["[2001:db8::7]:47820", " [fd12::7]:5000 "] {
            let want: SocketAddr = v6.trim().parse().unwrap();
            assert_eq!(
                parse_peer_address(v6, ManualV6::Allowed),
                Ok(Some(want)),
                "{v6}"
            );
            assert_eq!(
                parse_peer_address(v6, ManualV6::SettingOff),
                Err(ADDRESS_IPV6),
                "{v6}"
            );
        }
        for bad in [
            "2001:db8::7",
            "[2001:db8::7]",
            "[2001:db8::7]:0",
            "[fe80::1]:5000",
            "[::1]:47820",
            "[::]:47820",
            "[ff02::1]:47820",
        ] {
            assert_eq!(
                parse_peer_address(bad, ManualV6::Allowed),
                Err(ADDRESS_FORMAT),
                "{bad}"
            );
        }
        for s in [
            "",
            "192.168.1.20:47820",
            "192.168.1.20",
            "[::ffff:203.0.113.7]:47820",
            "example.com:1",
        ] {
            assert_eq!(
                parse_peer_address(s, ManualV6::Allowed),
                parse_peer_address(s, ManualV6::SettingOff)
            );
        }
    }

    /// T016-A: the connection warnings follow engine/app state only, in a fixed order, and
    /// never contain an address or a port number.
    #[test]
    fn connection_warnings() {
        let mut i = WarnInput {
            own_code: Some(OwnCodeWarning::LanOnlyStunOff),
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [OWN_CODE_LAN_ONLY]);
        i.own_code = Some(OwnCodeWarning::StunFailed);
        assert_eq!(active(&i), [STUN_FAILED]);
        i.own_code = Some(OwnCodeWarning::V6OnlyStunOff);
        assert_eq!(active(&i), [OWN_CODE_V6_ONLY]);
        i.own_code = Some(OwnCodeWarning::StunFailed);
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
