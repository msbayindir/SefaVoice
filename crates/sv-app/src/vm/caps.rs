//! What this build offers (T015-B, ADR-011): Windows has everything; the macOS trial has no
//! push-to-talk / global hotkeys (they need the Input Monitoring permission), no tray / hide
//! to tray, no "start with Windows", no single-instance check and no power/network
//! notifications. A missing feature is **never faked**: its controls are shown disabled with
//! [`NOT_IN_MAC_TRIAL`], and texts that only make sense on Windows get a macOS variant.
//!
//! Every decision is a pure function of a [`Caps`] value so both variants are unit-tested on
//! every OS; [`CURRENT`] picks the one for the build target.

use sv_platform::autostart::AutostartState;

use super::settings::{AUTOSTART_HINT, AUTOSTART_LABEL, AutostartUi, AutostartView};

/// Shown next to every control the macOS trial does not offer.
pub const NOT_IN_MAC_TRIAL: &str = "Mac deneme sürümünde yok";

/// Windows: the hotkey/platform thread did not start in this run.
pub const HOTKEYS_NOT_STARTED: &str =
    "Kısayol altyapısı başlatılamadı: kısayollar ve bas-konuş bu çalıştırmada çalışmaz.";

/// macOS: the "start at login" label (disabled; the Windows label names Windows).
pub const AUTOSTART_LABEL_MAC: &str = "Oturum açılınca SefaVoice'u başlat";

/// macOS: shown before the first network action (the Windows variant is the firewall note in
/// `ui.rs`). macOS asks for the microphone and — for calls on the same network — the Local
/// Network permission; neither is granted or changed by SefaVoice itself.
pub const MAC_FIRST_USE_NOTE: &str = "SefaVoice görüşme için bu bilgisayarda bir UDP portu \
açar. macOS birazdan izin sorabilir:\n\n\
• \"SefaVoice mikrofona erişmek istiyor\": görüşme için \"İzin Ver\"e basın.\n\
• \"SefaVoice yerel ağınızdaki aygıtları bulmak ve onlara bağlanmak istiyor\": aynı evdeki \
ağda görüşecekseniz \"İzin Ver\"e basın.\n\
• Güvenlik duvarı açıksa gelen bağlantılar için izin isteyebilir: \"İzin Ver\".\n\n\
Bu deneme sürümü imzasız olduğu için bu sorular her yeni sürümde yeniden gelebilir. \
SefaVoice güvenlik duvarı kuralı eklemez, yönetici izni istemez ve modem ayarlarına dokunmaz.";

/// After copying an invite/response code (Windows: the three exclusion formats).
pub const COPIED_WINDOWS: &str = "Kopyalandı (pano geçmişine ve buluta alınmaz).";
/// After copying on macOS: marked `org.nspasteboard.ConcealedType`, which clipboard managers
/// that follow the convention skip; nothing more is promised.
pub const COPIED_MAC: &str = "Kopyalandı (pano geçmişi uygulamalarına \"gizli\" diye işaretlendi).";

/// macOS help: permissions (System Settings, Privacy & Security).
pub const HELP_MAC_PERMISSIONS: &str = "Mikrofon ya da aynı ağdaki görüşme çalışmıyorsa: \
Sistem Ayarları → Gizlilik ve Güvenlik → Mikrofon ve Yerel Ağ bölümlerinde SefaVoice'un açık \
olduğunu kontrol edin. SefaVoice bu ayarları kendisi değiştirmez.";
/// macOS help: Keychain prompt.
pub const HELP_MAC_KEYCHAIN: &str = "Kimliğiniz ve eşleşmiş kardeşiniz Anahtar Zinciri'nde \
saklanır. macOS SefaVoice'un Anahtar Zinciri'ni kullanmasına izin isterse \"Her Zaman İzin \
Ver\"i seçin; reddederseniz eşleşme hatırlanmaz.";
/// macOS help: what the trial does not have.
pub const HELP_MAC_TRIAL: &str = "Mac deneme sürümünde bas-konuş ve kısayol tuşları, menü \
çubuğu/tepsi simgesi ve oturum açılınca başlatma yoktur. Pencereyi kapatınca uygulama \
kapanır.";

/// Capabilities of a build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Caps {
    /// Push-to-talk and global mute/deafen hotkeys.
    pub hotkeys: bool,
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
    hotkeys: true,
    tray: true,
    autostart: true,
    windows_texts: true,
    wgpu_default: false,
};

/// macOS trial (ADR-011).
pub const MAC_TRIAL: Caps = Caps {
    hotkeys: false,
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
pub const fn pick(c: Caps, windows: &'static str, mac: &'static str) -> &'static str {
    if c.windows_texts { windows } else { mac }
}

/// A group of controls: usable or not, and the note shown under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlsView {
    pub enabled: bool,
    pub note: Option<&'static str>,
}

/// Push-to-talk checkbox and "assign key" buttons. Windows keeps its behaviour (usable; a
/// warning when the platform thread did not start); macOS: disabled, "not in the Mac trial".
pub const fn hotkeys_view(c: Caps, platform_running: bool) -> ControlsView {
    if !c.hotkeys {
        ControlsView {
            enabled: false,
            note: Some(NOT_IN_MAC_TRIAL),
        }
    } else if !platform_running {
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
/// unchecked where it is not (macOS trial: tray, start hidden, push-to-talk). Only the shown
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
pub const fn autostart_label(c: Caps) -> &'static str {
    pick(c, AUTOSTART_LABEL, AUTOSTART_LABEL_MAC)
}

/// Hint under the autostart checkbox (`None` on macOS: nothing to explain).
pub const fn autostart_hint(c: Caps) -> Option<&'static str> {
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

/// Environment variable that selects the fallback renderer on macOS (`glow`).
pub const RENDERER_ENV: &str = "SEFAVOICE_RENDERER";

/// eframe renderer (mapped to `eframe::Renderer` in `main.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renderer {
    Glow,
    Wgpu,
}

/// Renderer for this run. Windows: glow, always (unchanged; the variable is ignored). macOS:
/// wgpu (Metal) unless [`RENDERER_ENV`] is `glow` (any case, surrounding spaces ignored) —
/// the fallback if a Mac cannot start wgpu. Any other value keeps the default.
pub fn renderer(c: Caps, env: Option<&std::ffi::OsStr>) -> Renderer {
    if !c.wgpu_default {
        return Renderer::Glow;
    }
    match env.and_then(std::ffi::OsStr::to_str) {
        Some(v) if v.trim().eq_ignore_ascii_case("glow") => Renderer::Glow,
        _ => Renderer::Wgpu,
    }
}

/// macOS: the session could not open the audio device (engine `text::AUDIO_FAILED` names
/// Windows). The first microphone open can fail or time out while macOS still shows its
/// permission prompt, so the text says to allow it and try again.
pub const AUDIO_FAILED_MAC: &str = "Ses aygıtı açılamadı. macOS mikrofon izni sorduysa \"İzin Ver\"e basın ve yeniden deneyin. İzni daha önce reddettiyseniz Sistem Ayarları → Gizlilik ve Güvenlik → Mikrofon bölümünde SefaVoice'u açın, sonra yeniden deneyin. Mikrofon/hoparlör bağlantısını da kontrol edin.";

/// macOS: the secret store (Keychain) could not be read or written. The engine's
/// `text::STORE_FAILED` talks about a record file, which is the Windows DPAPI store.
pub const STORE_FAILED_MAC: &str = "Anahtar Zinciri'ne erişilemedi. macOS izin sorarsa \
\"Her Zaman İzin Ver\"i seçin ve SefaVoice'u yeniden açın.";

/// macOS (T016-C, T016-D10): [`sv_engine::session::text::PEER_INVITE_LAN_ONLY`] with the
/// neutral "güvenlik duvarı" instead of "Windows güvenlik duvarı".
pub const PEER_INVITE_LAN_ONLY_MAC: &str = "Karşı tarafa ulaşılamadı: davet kodunda yalnız ev içi adres var. Aynı evdeyseniz güvenlik duvarı engelliyor olabilir. Ayrı evlerdeyseniz bu kodla bağlanılamaz; karşı taraf \"Dış adresimi otomatik bul\"u açıp yeni bir davet oluştursun.";

/// macOS (T016-C, T016-D10): [`sv_engine::session::text::RESPONSE_LAN_ONLY`] with the neutral
/// "güvenlik duvarı".
pub const RESPONSE_LAN_ONLY_MAC: &str = "Yanıt kodundaki adreslere ulaşılamadı: kodda yalnız ev içi adres var. Oda açık. Aynı evdeyseniz güvenlik duvarı engelliyor olabilir. Ayrı evlerdeyseniz karşı taraf \"Dış adresimi otomatik bul\"u açıp davete yeniden katılsın ve yeni yanıt kodunu göndersin.";

/// An engine text as this build shows it: unchanged on Windows; on macOS the texts that name
/// Windows (or its record file) are replaced by their macOS variant.
pub fn engine_text(c: Caps, m: &'static str) -> &'static str {
    use sv_engine::session::text;
    if c.windows_texts {
        m
    } else if m == text::AUDIO_FAILED {
        AUDIO_FAILED_MAC
    } else if m == text::STORE_FAILED {
        STORE_FAILED_MAC
    } else if m == text::PEER_INVITE_LAN_ONLY {
        PEER_INVITE_LAN_ONLY_MAC
    } else if m == text::RESPONSE_LAN_ONLY {
        RESPONSE_LAN_ONLY_MAC
    } else {
        m
    }
}

/// macOS (T015 fix 2, L2): an audio stream ended by itself. Unlike the Windows text
/// (`warnings::AUDIO_STREAM_LOST`) it promises no automatic reopening: on macOS that path is
/// not verified on a real device yet (ADR-011), so the text says what the user can do.
pub const AUDIO_STREAM_LOST_MAC: &str = "Ses cihazı kayboldu. Ses geri gelmezse görüşmeyi \
bitirip yeniden başlatın; mikrofonun ve hoparlörün bağlı olduğunu kontrol edin.";

/// The lost-audio-device warning as this build shows it (Windows text unchanged).
pub const fn audio_lost_text(c: Caps) -> &'static str {
    pick(c, super::warnings::AUDIO_STREAM_LOST, AUDIO_STREAM_LOST_MAC)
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
pub const fn help_texts(c: Caps) -> &'static [&'static str] {
    if c.windows_texts {
        &[
            super::warnings::HELP_FIREWALL,
            super::warnings::HELP_SMART_APP_CONTROL,
            super::warnings::HELP_ELEVATED_GAME,
        ]
    } else {
        &[HELP_MAC_PERMISSIONS, HELP_MAC_KEYCHAIN, HELP_MAC_TRIAL]
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::vm::settings::AUTOSTART_UNREADABLE;

    #[test]
    fn current_matches_target() {
        assert_eq!(CURRENT == MAC_TRIAL, cfg!(target_os = "macos"));
        assert_eq!(pick(WINDOWS, "w", "m"), "w");
        assert_eq!(pick(MAC_TRIAL, "w", "m"), "m");
    }

    /// Windows: the hotkey controls behave as before (usable; warning only when the platform
    /// thread did not start). macOS: disabled with the trial note, whatever the thread.
    #[test]
    fn hotkeys_disabled_on_mac_only() {
        assert_eq!(
            hotkeys_view(WINDOWS, true),
            ControlsView {
                enabled: true,
                note: None
            }
        );
        assert_eq!(
            hotkeys_view(WINDOWS, false),
            ControlsView {
                enabled: true,
                note: Some(HOTKEYS_NOT_STARTED)
            }
        );
        for running in [false, true] {
            assert_eq!(
                hotkeys_view(MAC_TRIAL, running),
                ControlsView {
                    enabled: false,
                    note: Some(NOT_IN_MAC_TRIAL)
                }
            );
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
        assert!(!autostart_label(MAC_TRIAL).contains("Windows"));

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
        assert_eq!(engine_text(WINDOWS, w), w, "Windows unchanged");
        assert_eq!(engine_text(MAC_TRIAL, w), AUDIO_FAILED_MAC);
        let other = sv_engine::session::text::RESPONSE_ACCEPTED;
        assert_eq!(engine_text(MAC_TRIAL, other), other);
        assert!(!AUDIO_FAILED_MAC.contains("Windows"));
        assert!(AUDIO_FAILED_MAC.contains("İzin Ver"));
        assert!(AUDIO_FAILED_MAC.contains("Sistem Ayarları"));
        assert!(AUDIO_FAILED_MAC.contains("yeniden deneyin"));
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
            assert!(
                core::ptr::eq(engine_text(WINDOWS, w), w),
                "Windows unchanged"
            );
            assert_eq!(engine_text(MAC_TRIAL, w), m);
            assert!(w.contains("Windows güvenlik duvarı"));
            assert!(!m.contains("Windows"));
            assert!(m.contains("güvenlik duvarı engelliyor olabilir"));
            assert_eq!(w.replace("Windows güvenlik duvarı", "güvenlik duvarı"), m);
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
            assert!(!engine_text(MAC_TRIAL, t).contains("Windows"), "{t}");
        }
    }

    #[test]
    fn engine_text_store_failed_per_platform() {
        let w = sv_engine::session::text::STORE_FAILED;
        assert_eq!(engine_text(WINDOWS, w), w, "Windows unchanged");
        assert!(
            core::ptr::eq(engine_text(WINDOWS, w), w),
            "same bytes on Windows"
        );
        assert_eq!(engine_text(MAC_TRIAL, w), STORE_FAILED_MAC);
        assert!(
            !STORE_FAILED_MAC.contains("dosya"),
            "no record file on macOS"
        );
        assert!(STORE_FAILED_MAC.contains("Anahtar Zinciri"));
        assert!(STORE_FAILED_MAC.contains("Her Zaman İzin Ver"));
    }

    #[test]
    fn unoffered_features_show_unchecked() {
        for stored in [false, true] {
            // Windows: the stored value, unchanged.
            assert_eq!(shown_checked(WINDOWS.tray, stored), stored);
            assert_eq!(shown_checked(WINDOWS.hotkeys, stored), stored);
            // macOS trial: never checked, whatever the settings file says.
            assert!(!shown_checked(MAC_TRIAL.tray, stored));
            assert!(!shown_checked(MAC_TRIAL.hotkeys, stored));
        }
        // Autostart already renders unchecked on macOS (and nothing is read).
        assert!(!autostart_view(MAC_TRIAL, AutostartUi::loaded(None)).checked);
    }

    #[test]
    fn renderer_choice() {
        use std::ffi::OsStr;
        for v in [None, Some("glow"), Some("wgpu")] {
            assert_eq!(
                renderer(WINDOWS, v.map(OsStr::new)),
                Renderer::Glow,
                "{v:?}"
            );
        }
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

    /// macOS texts never name Windows (and say what is missing); the Windows help is as
    /// before.
    #[test]
    fn mac_texts_do_not_name_windows() {
        assert_eq!(help_texts(WINDOWS).len(), 3);
        for t in help_texts(MAC_TRIAL).iter().chain([
            &MAC_FIRST_USE_NOTE,
            &AUTOSTART_LABEL_MAC,
            &NOT_IN_MAC_TRIAL,
            &COPIED_MAC,
        ]) {
            assert!(!t.contains("Windows"), "{t}");
        }
        assert!(MAC_FIRST_USE_NOTE.contains("mikrofon"));
        assert!(MAC_FIRST_USE_NOTE.contains("yerel ağ"));
        assert!(MAC_FIRST_USE_NOTE.contains("kuralı eklemez"));
        assert!(HELP_MAC_KEYCHAIN.contains("Her Zaman İzin"));
        assert!(HELP_MAC_TRIAL.contains("bas-konuş"));
    }

    /// L2: Windows keeps its text byte for byte; macOS gets a text that promises no automatic
    /// reopening and tells the user to end and restart the call.
    #[test]
    fn audio_lost_text_per_build() {
        assert_eq!(
            audio_lost_text(WINDOWS),
            "Ses cihazı kayboldu ya da kapandı. Cihazı yeniden bağlayın; SefaVoice yeniden açmayı dener."
        );
        let mac = audio_lost_text(MAC_TRIAL);
        assert_eq!(mac, AUDIO_STREAM_LOST_MAC);
        assert!(!mac.contains("yeniden açmayı dener"), "{mac}");
        assert!(!mac.contains("Windows"), "{mac}");
        assert!(mac.contains("bitirip yeniden başlatın"), "{mac}");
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
