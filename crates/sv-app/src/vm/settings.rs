//! Settings screen: validation, quality mode (single source of truth), load-note warning.
//!
//! - **Quality (T008A-F10):** the outgoing processing mode lives in exactly one place, the
//!   settings file field `voice.ns_mode`. The app copies it into the lock-free `DspControl`
//!   the TX chain reads (at start and on every change) and never sends `SetNsMode` (the chain
//!   factory ignores the controller's copy). Only `Ham` and `Hafif` exist today; a file that
//!   says `High` (not built yet) runs as `Hafif` and is shown as such.
//! - **Load note (T011-D6):** a settings file that was invalid, unreadable, too large or written
//!   by a newer version makes the app run on defaults — PTT and hotkeys off, i.e. an **open
//!   microphone**. The window says so.

use sv_core::pipeline::NsMode;
use sv_platform::autostart::AutostartState;
use sv_platform::settings_store::LoadNote;

/// Fixed UDP port used when the settings do not name one (T006 behaviour).
pub const DEFAULT_PORT: u16 = 47_820;

/// Outgoing modes offered (no "High (AI)": not built yet).
pub const OFFERED_MODES: [NsMode; 2] = [NsMode::Raw, NsMode::Light];

/// Effective mode of a stored value (`High` is not available → `Light`).
pub const fn effective_mode(stored: NsMode) -> NsMode {
    match stored {
        NsMode::Raw => NsMode::Raw,
        _ => NsMode::Light,
    }
}

/// Mode name.
pub const fn mode_label(m: NsMode) -> &'static str {
    match m {
        NsMode::Raw => "Ham (işlem yok)",
        _ => "Hafif (gürültü azaltma)",
    }
}

/// Mode explanation.
pub const fn mode_hint(m: NsMode) -> &'static str {
    match m {
        NsMode::Raw => "Sesiniz hiç işlenmeden gider. Sesiniz tuhaf gelirse bunu deneyin.",
        _ => "Fan, uğultu ve oda gürültüsünü azaltır (önerilen).",
    }
}

/// Features shown as "not yet available" (disabled), never as working.
pub const NOT_YET: [&str; 3] = [
    "Yüksek (yapay zekâ ile gürültü bastırma) — henüz yok",
    "Yankı giderme (\"hoparlör kullanıyorum\") — henüz yok",
    "Gelen sesi işleme — henüz yok",
];

/// Warning for the way the settings file was loaded (`None`: nothing to say).
pub const fn load_warning(note: LoadNote) -> Option<&'static str> {
    match note {
        LoadNote::Ok | LoadNote::Missing => None,
        LoadNote::Sanitized => Some(
            "Ayar dosyasındaki bazı değerler geçersizdi ve düzeltildi (ör. aynı tuş iki işe \
             atanmıştı). Bas-konuş ve kısayol ayarlarınızı kontrol edin.",
        ),
        LoadNote::TooNew => Some(
            "Ayar dosyası bu sürümden daha yeni bir SefaVoice ile yazılmış. Varsayılan \
             ayarlar kullanılıyor: bas-konuş ve kısayollar kapalı, mikrofonunuz sürekli açık. \
             Dosyaya dokunulmaz; burada yaptığınız değişiklikler kaydedilmez.",
        ),
        LoadNote::Invalid | LoadNote::TooLarge => Some(
            "Ayar dosyası bozuk olduğu için okunamadı. Varsayılan ayarlar kullanılıyor: \
             bas-konuş ve kısayollar kapalı, mikrofonunuz sürekli açık. Bir ayarı \
             değiştirdiğinizde eski dosya \"settings.toml.invalid\" adıyla saklanır.",
        ),
        LoadNote::Unreadable => Some(
            "Ayar dosyasına erişilemedi. Varsayılan ayarlar kullanılıyor: bas-konuş ve \
             kısayollar kapalı, mikrofonunuz sürekli açık. Bu çalıştırmada değişiklikler \
             kaydedilmez.",
        ),
    }
}

/// Changes cannot be saved in this run.
pub const fn save_blocked(read_only: bool) -> Option<&'static str> {
    if read_only {
        Some("Bu çalıştırmada ayar değişiklikleri kaydedilmez (yalnız şimdilik geçerli).")
    } else {
        None
    }
}

/// Listening-port field error.
pub const PORT_INVALID: &str =
    "Port 1 ile 65535 arasında bir sayı olmalı. Boş bırakırsanız 47820 kullanılır.";

/// Parses the port field: empty → `None` (default), `1..=65535` → `Some`.
pub fn parse_port(text: &str) -> Result<Option<u16>, &'static str> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    if !t.bytes().all(|b| b.is_ascii_digit()) || t.len() > 5 {
        return Err(PORT_INVALID);
    }
    match t.parse::<u16>() {
        Ok(0) | Err(_) => Err(PORT_INVALID),
        Ok(p) => Ok(Some(p)),
    }
}

/// Port the session binds.
pub fn effective_port(listen_port: Option<u16>) -> u16 {
    listen_port.filter(|p| *p != 0).unwrap_or(DEFAULT_PORT)
}

/// Note for settings that apply at the next start (port, devices) once the session runs.
pub const fn restart_note(session_started: bool) -> Option<&'static str> {
    if session_started {
        Some("Bu değişiklik uygulama yeniden açılınca geçerli olur.")
    } else {
        None
    }
}

/// "Start with Windows" checkbox label (T012-E). Off by default; written only when the user
/// ticks it (`HKCU\...\Run`, no administrator rights), removed when unticked.
pub const AUTOSTART_LABEL: &str = "Windows açılınca SefaVoice'u başlat";
/// Shown when the registry entry starts a SefaVoice in another folder (moved portable copy).
pub const AUTOSTART_OTHER: &str = "Windows başka bir klasördeki SefaVoice'u başlatıyor. Bu \
kopyanın başlaması için kutuyu kaldırıp yeniden işaretleyin.";
/// The registry could not be read or written.
pub const AUTOSTART_FAILED: &str = "Windows ile başlatma ayarı okunamadı ya da değiştirilemedi.";
/// Explains what the checkbox does (no system-wide change).
pub const AUTOSTART_HINT: &str = "Yalnız sizin Windows hesabınız için geçerlidir; yönetici \
izni gerekmez. Kutuyu kaldırınca kayıt silinir.";

/// Checkbox state: (checked, enabled, note). The registry is the single source: unknown
/// (`None`, could not be read) shows unchecked and disabled with a note.
pub const fn autostart_view(state: Option<AutostartState>) -> (bool, bool, Option<&'static str>) {
    match state {
        None => (false, false, Some(AUTOSTART_FAILED)),
        Some(AutostartState::Off) => (false, true, None),
        Some(AutostartState::On) => (true, true, None),
        Some(AutostartState::OtherProgram) => (true, true, Some(AUTOSTART_OTHER)),
    }
}

/// STUN consent text (T010: off by default, enabled per run, never saved).
pub const STUN_CONSENT: &str = "Açarsanız oda açarken ya da davete katılırken bu sunucuya tek \
bir istek gönderilir. Sunucu yalnız dış IP adresinizi ve zamanı görür; ses oradan geçmez. \
Bu seçim kaydedilmez, uygulama her açılışta kapalı başlar.";

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_platform::settings_store::{SettingsFile, parse, to_text};

    /// T008A-F10: the stored mode is the single source; `High` is not offered and runs as
    /// `Light`; the choice survives a save/load round trip.
    #[test]
    fn quality_mode_single_source_and_persistence() {
        assert_eq!(effective_mode(NsMode::Raw), NsMode::Raw);
        assert_eq!(effective_mode(NsMode::Light), NsMode::Light);
        assert_eq!(effective_mode(NsMode::High), NsMode::Light);
        assert!(!OFFERED_MODES.contains(&NsMode::High));
        let mut f = SettingsFile::default();
        assert_eq!(f.settings.voice.ns_mode, NsMode::Light, "default");
        f.settings.voice.ns_mode = NsMode::Raw;
        let back = parse(&to_text(&f).unwrap());
        assert_eq!(back.file.settings.voice.ns_mode, NsMode::Raw);
        assert_eq!(
            mode_label(effective_mode(NsMode::High)),
            mode_label(NsMode::Light)
        );
        for t in NOT_YET {
            assert!(t.ends_with("henüz yok"), "{t}");
        }
    }

    /// T011-D6: every "defaults in use" note warns, and says the microphone is open.
    #[test]
    fn load_warning_mentions_open_microphone_when_defaults_are_used() {
        assert_eq!(load_warning(LoadNote::Ok), None);
        assert_eq!(load_warning(LoadNote::Missing), None);
        assert!(load_warning(LoadNote::Sanitized).is_some());
        for n in [
            LoadNote::TooNew,
            LoadNote::Invalid,
            LoadNote::TooLarge,
            LoadNote::Unreadable,
        ] {
            let w = load_warning(n).unwrap();
            assert!(w.contains("mikrofonunuz sürekli açık"), "{n:?}");
        }
        assert!(save_blocked(true).is_some());
        assert!(save_blocked(false).is_none());
    }

    #[test]
    fn port_field() {
        assert_eq!(parse_port(""), Ok(None));
        assert_eq!(parse_port("  "), Ok(None));
        assert_eq!(parse_port("47820"), Ok(Some(47_820)));
        assert_eq!(parse_port(" 1 "), Ok(Some(1)));
        assert_eq!(parse_port("65535"), Ok(Some(65_535)));
        for bad in ["0", "65536", "-1", "+5", "12a", "1.5", "999999", "000000"] {
            assert_eq!(parse_port(bad), Err(PORT_INVALID), "{bad}");
        }
        assert_eq!(effective_port(None), DEFAULT_PORT);
        assert_eq!(effective_port(Some(0)), DEFAULT_PORT);
        assert_eq!(effective_port(Some(5000)), 5000);
    }

    #[test]
    fn safe_defaults() {
        let f = SettingsFile::default();
        assert!(!f.settings.network.stun_enabled);
        assert!(!f.settings.voice.ptt.enabled);
        assert!(!f.settings.ui.start_hidden);
        assert!(STUN_CONSENT.contains("kaydedilmez"));
    }

    /// T012-E: the checkbox mirrors the registry (single source); default off; unknown state
    /// cannot be toggled; a moved portable copy is explained.
    #[test]
    fn autostart_checkbox_follows_registry() {
        assert_eq!(
            autostart_view(Some(AutostartState::Off)),
            (false, true, None)
        );
        assert_eq!(autostart_view(Some(AutostartState::On)), (true, true, None));
        assert_eq!(
            autostart_view(Some(AutostartState::OtherProgram)),
            (true, true, Some(AUTOSTART_OTHER))
        );
        assert_eq!(autostart_view(None), (false, false, Some(AUTOSTART_FAILED)));
        assert!(AUTOSTART_HINT.contains("yönetici"));
        assert!(!AUTOSTART_LABEL.contains("henüz yok"));
    }
}
