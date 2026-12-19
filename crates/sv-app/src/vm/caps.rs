//! What this build offers (T015-B, ADR-011): Windows has everything; the macOS trial has no
//! tray / hide to tray, no "start with Windows", no single-instance check and no power/network
//! notifications. Push-to-talk and the shortcut keys exist on both (T018, ADR-011 addendum
//! 2026-12-19): on the Mac they go through a listen-only event tap that needs the "Input
//! Monitoring" permission ([`permission_view`]) and a Mac key table (`vm::hotkey`). A missing
//! feature is **never faked**: it is shown as one line ([`unavailable_note`]) or its controls
//! are disabled with [`NOT_IN_MAC_TRIAL`], and texts that only make sense on Windows get a
//! macOS variant (the texts themselves are in [`super::i18n`]).
//!
//! Every decision is a pure function of a [`Caps`] value so both variants are unit-tested on
//! every OS; [`CURRENT`] picks the one for the build target.

use sv_platform::autostart::AutostartState;

use super::i18n::{
    AUDIO_STREAM_LOST, AUDIO_STREAM_LOST_MAC, AUTOSTART_HINT, AUTOSTART_LABEL, AUTOSTART_LABEL_MAC,
    HELP_ELEVATED_GAME, HELP_FIREWALL, HELP_MAC_INPUT_MONITORING, HELP_MAC_KEYCHAIN,
    HELP_MAC_PERMISSIONS, HELP_MAC_TRIAL, HELP_SMART_APP_CONTROL, HOTKEYS_FAILED,
    HOTKEYS_FAILED_MAC, HOTKEYS_NOT_STARTED, MAC_NO_AUTOSTART, MAC_NO_TRAY, NOT_IN_MAC_TRIAL,
    PERM_NEEDED, PERM_NOT_RUNNING, PERM_OK, PERM_REQUESTED, Text,
};
use super::settings::{AutostartUi, AutostartView};

/// Capabilities of a build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Caps {
    /// Hotkeys go through the macOS event tap (T018): Mac key table, Mac key names and the
    /// "Input Monitoring" permission. `false`: Windows Raw Input (unchanged).
    pub mac_input: bool,
    /// Tray icon, hide to tray, start hidden.
    pub tray: bool,
    /// Start with the operating system.
    pub autostart: bool,
    /// Texts name Windows (`false`: macOS wording).
    pub windows_texts: bool,
    /// Default renderer is wgpu (Metal on macOS); `false`: glow (Windows, unchanged).
    pub wgpu_default: bool,
}

/// Windows (the product).
pub const WINDOWS: Caps = Caps {
    mac_input: false,
    tray: true,
    autostart: true,
    windows_texts: true,
    wgpu_default: false,
};

/// macOS trial (ADR-011).
pub const MAC_TRIAL: Caps = Caps {
    mac_input: true,
    tray: false,
    autostart: false,
    windows_texts: false,
    wgpu_default: true,
};

/// This build. Linux (view-model tests only) uses the Windows texts.
pub const CURRENT: Caps = if cfg!(target_os = "macos") {
    MAC_TRIAL
} else {
    WINDOWS
};

/// Text for this build: the Windows wording or its macOS variant.
pub const fn pick(c: Caps, windows: Text, mac: Text) -> Text {
    if c.windows_texts { windows } else { mac }
}

/// A feature group some builds do not offer (T017).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// Tray icon, close to tray, start hidden.
    Tray,
    /// Start with the operating system.
    Autostart,
}

/// T017 (design principle 4): a feature this build does not offer is shown as one line of
/// text instead of greyed-out controls. `Some(line)`: draw only the line; `None`: draw the
/// controls.
pub const fn unavailable_note(c: Caps, f: Feature) -> Option<Text> {
    match f {
        Feature::Tray if !c.tray => Some(MAC_NO_TRAY),
        Feature::Autostart if !c.autostart => Some(MAC_NO_AUTOSTART),
        Feature::Tray | Feature::Autostart => None,
    }
}

/// A group of controls: usable or not, and the note shown under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlsView {
    pub enabled: bool,
    pub note: Option<Text>,
}

/// Push-to-talk checkbox and "assign key" buttons: usable; a warning when the platform bridge
/// did not start (Windows behaviour unchanged; T018: the same on the Mac, whose permission
/// state is shown separately by [`permission_view`]).
pub const fn hotkeys_view(platform_running: bool) -> ControlsView {
    if !platform_running {
        ControlsView {
            enabled: true,
            note: Some(HOTKEYS_NOT_STARTED),
        }
    } else {
        ControlsView {
            enabled: true,
            note: None,
        }
    }
}

/// Tray checkboxes ("close to tray", "start hidden"). Windows: usable only while a tray icon
/// really exists (unchanged, no note); macOS: disabled, "not in the Mac trial".
pub const fn tray_view(c: Caps, tray_active: bool) -> ControlsView {
    if c.tray {
        ControlsView {
            enabled: tray_active,
            note: None,
        }
    } else {
        ControlsView {
            enabled: false,
            note: Some(NOT_IN_MAC_TRIAL),
        }
    }
}

/// Value a feature checkbox shows: the stored setting where the feature is offered; always
/// unchecked where it is not (macOS trial: tray, start hidden). Only the shown
/// value changes — the stored setting is kept as it is and never rewritten (the box is
/// disabled, so it cannot report a change).
pub const fn shown_checked(offered: bool, stored: bool) -> bool {
    offered && stored
}

/// "Start with the system" checkbox: Windows → the registry view (unchanged); macOS →
/// unchecked, disabled, "not in the Mac trial" (nothing is read or written).
pub const fn autostart_view(c: Caps, a: AutostartUi) -> AutostartView {
    if c.autostart {
        super::settings::autostart_view(a)
    } else {
        AutostartView {
            checked: false,
            enabled: false,
            note: Some(NOT_IN_MAC_TRIAL),
            change_note: None,
        }
    }
}

/// Label of the autostart checkbox.
pub const fn autostart_label(c: Caps) -> Text {
    pick(c, AUTOSTART_LABEL, AUTOSTART_LABEL_MAC)
}

/// Hint under the autostart checkbox (`None` on macOS: nothing to explain).
pub const fn autostart_hint(c: Caps) -> Option<Text> {
    if c.autostart {
        Some(AUTOSTART_HINT)
    } else {
        None
    }
}

/// Autostart state to read at start: only where the feature exists (macOS reads nothing).
pub fn autostart_initial(c: Caps, read: impl FnOnce() -> Option<AutostartState>) -> AutostartUi {
    AutostartUi::loaded(if c.autostart { read() } else { None })
}

/// Environment variable that selects the non-default renderer: `glow` on macOS (fallback),
/// `wgpu` on Windows (T020: screenshot runner without OpenGL 2.0). Not a user setting.
pub const RENDERER_ENV: &str = "SEFAVOICE_RENDERER";

/// eframe renderer (mapped to `eframe::Renderer` in `main.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    Glow,
    Wgpu,
}

/// Renderer for this run; [`RENDERER_ENV`] is compared with surrounding spaces ignored and in
/// any case. Windows: glow (unchanged) unless the variable is `wgpu` (T020: the screenshot
/// workflow's hosted runner has no OpenGL 2.0); absent or any other value → glow. macOS:
/// wgpu (Metal) unless the variable is `glow` — the fallback if a Mac cannot start wgpu; any
/// other value keeps the default.
pub fn renderer(c: Caps, env: Option<&std::ffi::OsStr>) -> Renderer {
    let is = |name: &str| {
        env.and_then(std::ffi::OsStr::to_str)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(name))
    };
    if c.wgpu_default {
        if is("glow") {
            Renderer::Glow
        } else {
            Renderer::Wgpu
        }
    } else if is("wgpu") {
        Renderer::Wgpu
    } else {
        Renderer::Glow
    }
}

/// The lost-audio-device warning as this build shows it (Windows text unchanged).
pub const fn audio_lost_text(c: Caps) -> Text {
    pick(c, AUDIO_STREAM_LOST, AUDIO_STREAM_LOST_MAC)
}

/// macOS (T015 fix 2, L1): whether a "stream ended by itself" bit goes to the session. Only
/// while a session exists, its pipeline is running and the microphone test does not own the
/// device; otherwise the bit is dropped (nothing of the session's is open to reopen, and a
/// late bit must not reach a pipeline that starts afterwards).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const fn forward_stream_lost(
    has_session: bool,
    pipeline_running: bool,
    mic_test: bool,
) -> bool {
    has_session && pipeline_running && !mic_test
}

/// Fixed help texts of the diagnostics page.
pub const fn help_texts(c: Caps) -> &'static [Text] {
    if c.windows_texts {
        &[HELP_FIREWALL, HELP_SMART_APP_CONTROL, HELP_ELEVATED_GAME]
    } else {
        &[
            HELP_MAC_PERMISSIONS,
            HELP_MAC_INPUT_MONITORING,
            HELP_MAC_KEYCHAIN,
            HELP_MAC_TRIAL,
        ]
    }
}

/// "Shortcut keys could not be registered/started" banner for this build (Windows text
/// unchanged).
pub const fn hotkeys_failed_text(c: Caps) -> Text {
    pick(c, HOTKEYS_FAILED, HOTKEYS_FAILED_MAC)
}

/// macOS Input Monitoring state (T018), from real state only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct PermissionInput {
    /// A shortcut usable on the Mac is set. Without one nothing is checked, requested or
    /// shown.
    pub needed: bool,
    /// The last permission check (`CGPreflightListenEventAccess`) said "granted".
    pub granted: bool,
    /// The user pressed "Ask for permission" in this run.
    pub requested: bool,
    /// The event tap runs (the shortcuts work).
    pub running: bool,
}

/// What Settings → Push-to-talk and shortcuts shows about the permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionView {
    /// Status line.
    pub status: Text,
    /// Everything works (drawn as a normal line, not a warning).
    pub ok: bool,
    /// Show the "Ask for permission" button (an explicit user action is the only way the
    /// system request is made).
    pub ask_button: bool,
}

/// Permission line of the shortcut settings. `None`: nothing to show (Windows, no bridge, or
/// no usable shortcut set). The "may be needed again with every new version" note is drawn
/// under every `Some` (unsigned trial; UNVERIFIED).
pub const fn permission_view(c: Caps, i: Option<PermissionInput>) -> Option<PermissionView> {
    let Some(i) = i else {
        return None;
    };
    if !c.mac_input || !i.needed {
        return None;
    }
    Some(if i.running {
        PermissionView {
            status: PERM_OK,
            ok: true,
            ask_button: false,
        }
    } else if i.granted {
        PermissionView {
            status: PERM_NOT_RUNNING,
            ok: false,
            ask_button: false,
        }
    } else if i.requested {
        PermissionView {
            status: PERM_REQUESTED,
            ok: false,
            ask_button: true,
        }
    } else {
        PermissionView {
            status: PERM_NEEDED,
            ok: false,
            ask_button: true,
        }
    })
}

/// T018-O1: what the macOS bridge does once its event tap stopped working on its own (the tap
/// thread already released everything and reported "shortcuts failed"), decided from the
/// permission check made right then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct TapLostPlan {
    /// Keep the "shortcuts could not be started" status and do not retry on its own (the
    /// permission is there, so something else broke: like a failed start).
    pub keep_failed_status: bool,
    /// Check the permission every few seconds and start the tap again once it is back (it was
    /// taken back); the permission banner replaces the "failed" one.
    pub retry_when_permitted: bool,
}

/// [`TapLostPlan`] for the permission state found after the loss.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const fn tap_lost_plan(granted: bool) -> TapLostPlan {
    TapLostPlan {
        keep_failed_status: granted,
        retry_when_permitted: !granted,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::vm::i18n::{
        AUDIO_FAILED_MAC, AUTOSTART_UNREADABLE, COPIED_MAC, Lang, MAC_FIRST_USE_NOTE,
        PEER_INVITE_LAN_ONLY_MAC, RESPONSE_LAN_ONLY_MAC, STORE_FAILED_MAC, engine_text,
    };

    /// The engine text as the Turkish UI of a build shows it (T019: `i18n::engine_text`).
    fn engine_tr(c: Caps, m: &'static str) -> &'static str {
        engine_text(Lang::Tr, c, m)
    }

    #[test]
    fn current_matches_target() {
        assert_eq!(CURRENT == MAC_TRIAL, cfg!(target_os = "macos"));
        let w = Text { tr: "w", en: "W" };
        let m = Text { tr: "m", en: "M" };
        assert_eq!(pick(WINDOWS, w, m), w);
        assert_eq!(pick(MAC_TRIAL, w, m), m);
    }

    /// The hotkey controls are usable on both builds (T018); a warning only when the platform
    /// bridge did not start.
    #[test]
    fn hotkey_controls_are_usable() {
        assert_eq!(
            hotkeys_view(true),
            ControlsView {
                enabled: true,
                note: None
            }
        );
        assert_eq!(
            hotkeys_view(false),
            ControlsView {
                enabled: true,
                note: Some(HOTKEYS_NOT_STARTED)
            }
        );
        const { assert!(!WINDOWS.mac_input && MAC_TRIAL.mac_input) };
        assert_eq!(hotkeys_failed_text(WINDOWS), HOTKEYS_FAILED);
        assert_eq!(hotkeys_failed_text(MAC_TRIAL), HOTKEYS_FAILED_MAC);
        assert!(!HOTKEYS_FAILED_MAC.tr.contains("Windows"));
        assert!(!HOTKEYS_FAILED_MAC.en.contains("Windows"));
    }

    /// T018: the permission line follows the real state; nothing without a usable shortcut or
    /// on Windows; the "ask" button only while the permission is missing.
    #[test]
    fn permission_line_per_state() {
        let base = PermissionInput {
            needed: true,
            ..PermissionInput::default()
        };
        assert_eq!(permission_view(MAC_TRIAL, None), None);
        assert_eq!(
            permission_view(WINDOWS, Some(base)),
            None,
            "Windows: no permission"
        );
        assert_eq!(
            permission_view(
                MAC_TRIAL,
                Some(PermissionInput {
                    needed: false,
                    granted: true,
                    running: true,
                    requested: true,
                })
            ),
            None,
            "no usable shortcut: nothing shown"
        );
        let v = |i| {
            let v = permission_view(MAC_TRIAL, Some(i)).unwrap();
            (v.status, v.ok, v.ask_button)
        };
        assert_eq!(v(base), (PERM_NEEDED, false, true));
        let requested = PermissionInput {
            requested: true,
            ..base
        };
        assert_eq!(v(requested), (PERM_REQUESTED, false, true));
        let granted = PermissionInput {
            granted: true,
            ..requested
        };
        assert_eq!(v(granted), (PERM_NOT_RUNNING, false, false));
        let running = PermissionInput {
            running: true,
            ..granted
        };
        assert_eq!(v(running), (PERM_OK, true, false));
        // The texts tell the way: the System Settings path and "quit and open again".
        for t in [PERM_REQUESTED, PERM_NOT_RUNNING] {
            assert!(t.tr.contains("kapatıp yeniden aç"), "{t:?}");
            assert!(t.en.contains("open it again"), "{t:?}");
        }
        assert!(
            PERM_REQUESTED
                .tr
                .contains("Sistem Ayarları → Gizlilik ve Güvenlik → Girdi İzleme")
        );
        assert!(
            PERM_REQUESTED
                .en
                .contains("System Settings → Privacy & Security → Input Monitoring")
        );
        assert!(PERM_NEEDED.tr.contains("mikrofonun açık kalır"));
    }

    /// T018-O1: after the tap stopped working on its own, what the user sees is true: never
    /// "permission on, shortcuts work"; the microphone is open and the banner says why.
    #[test]
    fn lost_tap_falls_back_truthfully() {
        use super::super::warnings::{WarnInput, active};
        use crate::vm::i18n::{PTT_NEEDS_PERMISSION, PTT_UNAVAILABLE};
        use sv_engine::events::HotkeyStatus;
        for granted in [true, false] {
            let plan = tap_lost_plan(granted);
            assert_eq!(plan.keep_failed_status, granted);
            assert_eq!(plan.retry_when_permitted, !granted);
            // The bridge's state after the loss: no tap; the fresh permission check.
            let perm = PermissionInput {
                needed: true,
                granted,
                requested: false,
                running: false,
            };
            let view = permission_view(MAC_TRIAL, Some(perm)).unwrap();
            assert!(!view.ok, "never 'permission on' after a loss");
            assert_ne!(view.status, PERM_OK);
            let warn = WarnInput {
                ptt_configured: true,
                hotkeys_running: false,
                any_hotkey: true,
                ptt_needs_permission: !granted,
                hotkey: HotkeyStatus {
                    registration_failed: plan.keep_failed_status,
                    elevated_foreground: false,
                },
                ..WarnInput::default()
            };
            let shown = active(&warn);
            if granted {
                assert_eq!(view.status, PERM_NOT_RUNNING);
                assert_eq!(shown, [PTT_UNAVAILABLE, hotkeys_failed_text(CURRENT)]);
            } else {
                assert_eq!(view.status, PERM_NEEDED);
                assert!(view.ask_button);
                assert_eq!(shown, [PTT_NEEDS_PERMISSION], "no 'restart' banner on top");
            }
        }
    }

    #[test]
    fn tray_disabled_on_mac_only() {
        assert!(tray_view(WINDOWS, true).enabled);
        assert!(!tray_view(WINDOWS, false).enabled);
        assert_eq!(tray_view(WINDOWS, false).note, None, "Windows unchanged");
        for active in [false, true] {
            let v = tray_view(MAC_TRIAL, active);
            assert!(!v.enabled);
            assert_eq!(v.note, Some(NOT_IN_MAC_TRIAL));
        }
    }

    /// macOS never reads or shows an autostart state; Windows keeps the registry view.
    #[test]
    fn autostart_on_mac_is_disabled_and_never_read() {
        let mut read = false;
        let a = autostart_initial(MAC_TRIAL, || {
            read = true;
            Some(AutostartState::On)
        });
        assert!(!read, "macOS must not query autostart");
        let v = autostart_view(MAC_TRIAL, a);
        assert!(!v.checked && !v.enabled);
        assert_eq!(v.note, Some(NOT_IN_MAC_TRIAL));
        assert_eq!(autostart_hint(MAC_TRIAL), None);
        assert!(!autostart_label(MAC_TRIAL).tr.contains("Windows"));
        assert!(!autostart_label(MAC_TRIAL).en.contains("Windows"));

        let a = autostart_initial(WINDOWS, || Some(AutostartState::On));
        assert_eq!(a.state, Some(AutostartState::On));
        let v = autostart_view(WINDOWS, a);
        assert!(v.checked && v.enabled);
        assert_eq!(
            autostart_view(WINDOWS, AutostartUi::loaded(None)).note,
            Some(AUTOSTART_UNREADABLE)
        );
        assert_eq!(autostart_label(WINDOWS), AUTOSTART_LABEL);
        assert_eq!(autostart_hint(WINDOWS), Some(AUTOSTART_HINT));
    }

    #[test]
    fn engine_text_audio_failed_per_platform() {
        let w = sv_engine::session::text::AUDIO_FAILED;
        assert_eq!(engine_tr(WINDOWS, w), w, "Windows unchanged");
        assert_eq!(engine_tr(MAC_TRIAL, w), AUDIO_FAILED_MAC.tr);
        let other = sv_engine::session::text::RESPONSE_ACCEPTED;
        assert_eq!(engine_tr(MAC_TRIAL, other), other);
        assert!(!AUDIO_FAILED_MAC.tr.contains("Windows"));
        assert!(!AUDIO_FAILED_MAC.en.contains("Windows"));
        assert!(AUDIO_FAILED_MAC.tr.contains("İzin Ver"));
        assert!(AUDIO_FAILED_MAC.tr.contains("Sistem Ayarları"));
        assert!(AUDIO_FAILED_MAC.tr.contains("yeniden dene"));
    }

    /// T016-C (T016-D10): the firewall hint names Windows only on Windows; on macOS the
    /// neutral "güvenlik duvarı", otherwise the same text. No engine text shown on macOS
    /// names Windows.
    #[test]
    fn firewall_hints_are_neutral_on_mac() {
        use sv_engine::session::text;
        for (w, m) in [
            (text::PEER_INVITE_LAN_ONLY, PEER_INVITE_LAN_ONLY_MAC),
            (text::RESPONSE_LAN_ONLY, RESPONSE_LAN_ONLY_MAC),
        ] {
            assert!(core::ptr::eq(engine_tr(WINDOWS, w), w), "Windows unchanged");
            assert_eq!(engine_tr(MAC_TRIAL, w), m.tr);
            assert!(w.contains("Windows güvenlik duvarı"));
            assert!(!m.tr.contains("Windows") && !m.en.contains("Windows"));
            assert!(m.tr.contains("güvenlik duvarı engelliyor olabilir"));
            assert_eq!(
                w.replace("Windows güvenlik duvarı", "güvenlik duvarı"),
                m.tr
            );
        }
        for t in [
            text::AUDIO_FAILED,
            text::STORE_FAILED,
            text::PEER_INVITE_LAN_ONLY,
            text::RESPONSE_LAN_ONLY,
            text::FIREWALL,
            text::ADDRESS_CODE_INVALID,
            text::ADDRESS_CODE_ACCEPTED,
            text::ADDRESS_CODE_LAN_ONLY,
            text::ADDRESS_CODE_STUN_FAILED,
        ] {
            for lang in [Lang::Tr, Lang::En] {
                assert!(!engine_text(lang, MAC_TRIAL, t).contains("Windows"), "{t}");
            }
        }
    }

    #[test]
    fn engine_text_store_failed_per_platform() {
        let w = sv_engine::session::text::STORE_FAILED;
        assert_eq!(engine_tr(WINDOWS, w), w, "Windows unchanged");
        assert!(
            core::ptr::eq(engine_tr(WINDOWS, w), w),
            "same bytes on Windows"
        );
        assert_eq!(engine_tr(MAC_TRIAL, w), STORE_FAILED_MAC.tr);
        assert!(
            !STORE_FAILED_MAC.tr.contains("dosya"),
            "no record file on macOS"
        );
        assert!(
            !STORE_FAILED_MAC.en.contains("file"),
            "no record file on macOS"
        );
        assert!(STORE_FAILED_MAC.tr.contains("Anahtar Zinciri"));
        assert!(STORE_FAILED_MAC.tr.contains("Her Zaman İzin Ver"));
    }

    #[test]
    fn unoffered_features_show_unchecked() {
        for stored in [false, true] {
            // Windows: the stored value, unchanged.
            assert_eq!(shown_checked(WINDOWS.tray, stored), stored);
            // macOS trial: never checked, whatever the settings file says.
            assert!(!shown_checked(MAC_TRIAL.tray, stored));
        }
        // Autostart already renders unchecked on macOS (and nothing is read).
        assert!(!autostart_view(MAC_TRIAL, AutostartUi::loaded(None)).checked);
    }

    #[test]
    fn renderer_choice() {
        use std::ffi::OsStr;
        // Windows: glow unless the variable says `wgpu` (T020).
        assert_eq!(renderer(WINDOWS, None), Renderer::Glow);
        for v in [
            "", "glow", "GLOW", "opengl", "gl", "dx12", "wgpu2", "w gpu", "garbage",
        ] {
            assert_eq!(
                renderer(WINDOWS, Some(OsStr::new(v))),
                Renderer::Glow,
                "{v:?}"
            );
        }
        for v in ["wgpu", "WGPU", " WGPU ", "\tWgpu\n"] {
            assert_eq!(
                renderer(WINDOWS, Some(OsStr::new(v))),
                Renderer::Wgpu,
                "{v:?}"
            );
        }
        // macOS: unchanged (wgpu unless `glow`).
        assert_eq!(renderer(MAC_TRIAL, None), Renderer::Wgpu);
        for v in ["glow", "GLOW", " Glow "] {
            assert_eq!(
                renderer(MAC_TRIAL, Some(OsStr::new(v))),
                Renderer::Glow,
                "{v}"
            );
        }
        for v in ["", "wgpu", "opengl", "gl"] {
            assert_eq!(
                renderer(MAC_TRIAL, Some(OsStr::new(v))),
                Renderer::Wgpu,
                "{v}"
            );
        }
    }

    /// T017: Windows draws every control; the Mac trial gets one line per missing feature
    /// (T018: push-to-talk and the shortcuts are no longer missing on the Mac).
    #[test]
    fn missing_features_are_one_line_notes() {
        for f in [Feature::Tray, Feature::Autostart] {
            assert_eq!(unavailable_note(WINDOWS, f), None, "{f:?}");
            let n = unavailable_note(MAC_TRIAL, f).unwrap();
            assert!(n.tr.contains("Mac deneme sürümünde"), "{n:?}");
            assert!(n.en.contains("Mac trial"), "{n:?}");
            assert!(!n.tr.contains('\n') && !n.en.contains('\n'));
        }
        assert_eq!(
            unavailable_note(MAC_TRIAL, Feature::Tray),
            Some(MAC_NO_TRAY)
        );
        assert_eq!(
            unavailable_note(MAC_TRIAL, Feature::Autostart),
            Some(MAC_NO_AUTOSTART)
        );
    }

    /// macOS texts never name Windows (and say what is missing); the Windows help is as
    /// before.
    #[test]
    fn mac_texts_do_not_name_windows() {
        assert_eq!(help_texts(WINDOWS).len(), 3);
        assert_eq!(help_texts(MAC_TRIAL).len(), 4);
        for t in help_texts(MAC_TRIAL).iter().chain([
            &MAC_FIRST_USE_NOTE,
            &AUTOSTART_LABEL_MAC,
            &NOT_IN_MAC_TRIAL,
            &COPIED_MAC,
        ]) {
            assert!(
                !t.tr.contains("Windows") && !t.en.contains("Windows"),
                "{t:?}"
            );
        }
        assert!(MAC_FIRST_USE_NOTE.tr.contains("mikrofon"));
        assert!(MAC_FIRST_USE_NOTE.tr.contains("yerel ağ"));
        assert!(MAC_FIRST_USE_NOTE.tr.contains("kuralı eklemez"));
        assert!(HELP_MAC_KEYCHAIN.tr.contains("Her Zaman İzin"));
        // T018: push-to-talk is no longer listed as missing; the Input Monitoring help names
        // the System Settings path and says what is (not) read.
        assert!(!HELP_MAC_TRIAL.tr.contains("bas-konuş"));
        assert!(!HELP_MAC_TRIAL.en.contains("push-to-talk"));
        assert!(
            HELP_MAC_INPUT_MONITORING
                .tr
                .contains("Gizlilik ve Güvenlik → Girdi İzleme")
        );
        assert!(HELP_MAC_INPUT_MONITORING.tr.contains("yazdıklarını okumaz"));
        assert!(
            HELP_MAC_INPUT_MONITORING
                .en
                .contains("does not read what you type")
        );
    }

    /// L2: Windows keeps its text byte for byte; macOS gets a text that promises no automatic
    /// reopening and tells the user to end and restart the call.
    #[test]
    fn audio_lost_text_per_build() {
        assert_eq!(
            audio_lost_text(WINDOWS).tr,
            "Ses cihazı kayboldu ya da kapandı. Cihazı yeniden bağla; SefaVoice yeniden açmayı dener."
        );
        assert_eq!(audio_lost_text(MAC_TRIAL), AUDIO_STREAM_LOST_MAC);
        let mac = audio_lost_text(MAC_TRIAL).tr;
        assert!(!mac.contains("yeniden açmayı dener"), "{mac}");
        assert!(!mac.contains("Windows"), "{mac}");
        assert!(mac.contains("bitirip yeniden başlat;"), "{mac}");
        assert!(mac.contains("bağlı olduğunu kontrol"), "{mac}");
    }

    /// L1: the lost-stream bit reaches the session only while its pipeline runs and the
    /// microphone test does not own the device; every other combination drops it.
    #[test]
    fn stream_lost_forwarded_only_while_pipeline_runs() {
        for has_session in [false, true] {
            for running in [false, true] {
                for mic_test in [false, true] {
                    assert_eq!(
                        forward_stream_lost(has_session, running, mic_test),
                        has_session && running && !mic_test,
                        "{has_session} {running} {mic_test}"
                    );
                }
            }
        }
        assert!(forward_stream_lost(true, true, false));
        assert!(!forward_stream_lost(true, false, false));
        assert!(!forward_stream_lost(false, true, false));
        assert!(!forward_stream_lost(true, true, true));
    }
}
