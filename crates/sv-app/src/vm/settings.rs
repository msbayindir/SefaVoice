//! Settings screen: validation, quality mode (single source of truth), load-note warning.
//!
//! - **Quality (T008A-F10):** the outgoing processing mode lives in exactly one place, the
//!   settings file field `voice.ns_mode`. The app copies it into the lock-free `DspControl`
//!   the TX chain reads (at start and on every change) and never sends `SetNsMode` (the chain
//!   factory ignores the controller's copy). `Ham`, `Hafif` and `Güçlü` (T008-B1) exist; a
//!   file that says `High` (not built yet) or an unknown value runs as `Hafif` and is shown as
//!   such (the unknown value is mapped by `sv-core`'s `NsMode` deserialiser, so the rest of the
//!   file still loads).
//! - **Load note (T011-D6):** a settings file that was invalid, unreadable, too large or written
//!   by a newer version makes the app run on defaults — PTT and hotkeys off, i.e. an **open
//!   microphone**. The window says so.

use sv_core::pipeline::NsMode;
use sv_platform::autostart::AutostartState;
use sv_platform::settings_store::LoadNote;

/// Fixed UDP port used when the settings do not name one (T006 behaviour).
pub const DEFAULT_PORT: u16 = 47_820;

/// Outgoing modes offered, in display order (no "High (AI)": not built yet).
pub const OFFERED_MODES: [NsMode; 3] = [NsMode::Raw, NsMode::Light, NsMode::Strong];

/// Effective mode of a stored value (`High` is not available → `Light`).
pub const fn effective_mode(stored: NsMode) -> NsMode {
    match stored {
        NsMode::Raw => NsMode::Raw,
        NsMode::Strong => NsMode::Strong,
        NsMode::Light | NsMode::High => NsMode::Light,
    }
}

/// Mode name.
pub const fn mode_label(m: NsMode) -> &'static str {
    match effective_mode(m) {
        NsMode::Raw => "Ham (işlem yok)",
        NsMode::Strong => "Güçlü (klavye ve fare sesini de kısar)",
        NsMode::Light | NsMode::High => "Hafif (gürültü azaltma)",
    }
}

/// Mode explanation (one line under each option).
pub const fn mode_hint(m: NsMode) -> &'static str {
    match effective_mode(m) {
        NsMode::Raw => "Sesiniz hiç işlenmeden gider. Sesiniz tuhaf gelirse bunu deneyin.",
        NsMode::Strong => {
            "Konuşmadığınız anlarda klavye, fare ve arka plan seslerini kısar (tamamen yok \
             etmez). Konuşurken basılan tuşlar yine duyulabilir. 's', 'f', 'p', 't' gibi \
             seslerle ya da çok alçak sesle başlayan kelimelerin ilk anı kısılabilir; uzun \
             süren sesler (sürükleme, hışırtı) yalnızca biraz kısılır. Sesiniz karşıya \
             yaklaşık 10 ms daha geç gider."
        }
        NsMode::Light | NsMode::High => "Fan, uğultu ve oda gürültüsünü azaltır (önerilen).",
    }
}

/// T016-B "Hazır bekle" switch label.
pub const STANDBY_LABEL: &str = "Hazır bekle";

/// T016-B explanation shown under the switch (user-approved wording, 2026-12-14).
pub const STANDBY_EXPLAIN: &str = "Açıkken, uygulama açık olduğu sürece eşleştiğiniz kişinin aramasını bekler ve bağlantı yolunu açık tutmak için 20 saniyede bir çok küçük bir paket gönderir. Arama gelince çalar; siz kabul etmeden ses başlamaz. 'Dış adresimi otomatik bul' da açıksa, uygulama hazır beklemeye başlarken ve ağınız ya da bağlantınız değiştiğinde (ör. uykudan dönüşte) dış adresinizi o sunucuya sorar. Karşı tarafta da güncel sürüm olmalı. Kapalıyken ikinizin de 'Ara'ya basması gerekir.";

/// T016-C (T016B-D7): macOS variant of [`STANDBY_EXPLAIN`]. The macOS trial gets no network
/// change or wake notifications (ADR-011), so the sentence about asking again when the network
/// changes or after sleep is left out; the rest is the same.
pub const STANDBY_EXPLAIN_MAC: &str = "Açıkken, uygulama açık olduğu sürece eşleştiğiniz kişinin aramasını bekler ve bağlantı yolunu açık tutmak için 20 saniyede bir çok küçük bir paket gönderir. Arama gelince çalar; siz kabul etmeden ses başlamaz. 'Dış adresimi otomatik bul' da açıksa, uygulama hazır beklemeye başlarken dış adresinizi o sunucuya sorar. Karşı tarafta da güncel sürüm olmalı. Kapalıyken ikinizin de 'Ara'ya basması gerekir.";

/// T016-B: record the standby choice in the settings (`network.standby`, default off).
/// `true`: the value changed (the caller saves the file and tells the engine).
pub const fn record_standby(net: &mut sv_core::settings::NetworkSettings, on: bool) -> bool {
    if net.standby == on {
        return false;
    }
    net.standby = on;
    true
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
        LoadNote::NsModeReset => Some(
            "Kayıtlı gürültü azaltma ayarı tanınmadı; Hafif kullanılıyor. Ayarlar'dan yeniden \
             seçebilirsiniz.",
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
/// The registry state could not be read (the checkbox cannot be toggled).
pub const AUTOSTART_UNREADABLE: &str = "Windows ile başlatma ayarı okunamadı.";
/// The user's last change could not be written (T012E-D6); the checkbox shows the state read
/// back afterwards and can be used again.
pub const AUTOSTART_CHANGE_FAILED: &str = "Windows ile başlatma ayarı değiştirilemedi. Kutu \
şu anki gerçek durumu gösteriyor; yeniden deneyebilirsiniz.";
/// Explains what the checkbox does (no system-wide change).
pub const AUTOSTART_HINT: &str = "Yalnız sizin Windows hesabınız için geçerlidir; yönetici \
izni gerekmez. Kutuyu kaldırınca kayıt silinir.";

/// "Start with Windows" as the UI holds it: the registry state (the single source, read at
/// start and **re-read after every change, also a failed one**) and, separately, whether the
/// user's last change failed (T012E-D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutostartUi {
    /// State read from the registry (`None`: could not be read).
    pub state: Option<AutostartState>,
    /// The last enable/disable failed (cleared by the next successful one).
    pub change_failed: bool,
}

impl AutostartUi {
    /// At start: only the state read.
    pub const fn loaded(state: Option<AutostartState>) -> Self {
        Self {
            state,
            change_failed: false,
        }
    }

    /// After the user's change: `changed` is the result of the write/delete, `read_back` the
    /// state read afterwards (whether or not the change worked).
    pub const fn after_change(changed: bool, read_back: Option<AutostartState>) -> Self {
        Self {
            state: read_back,
            change_failed: !changed,
        }
    }
}

/// What the checkbox shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutostartView {
    pub checked: bool,
    /// The checkbox can be toggled (the state is known).
    pub enabled: bool,
    /// About the state (unreadable / another folder's copy).
    pub note: Option<&'static str>,
    /// The last change failed.
    pub change_note: Option<&'static str>,
}

/// Checkbox view. The registry is the single source: unknown state (could not be read) shows
/// unchecked and disabled with a note; a failed change shows the state read back (still
/// usable for a retry) plus its own note.
pub const fn autostart_view(a: AutostartUi) -> AutostartView {
    let (checked, enabled, note) = match a.state {
        None => (false, false, Some(AUTOSTART_UNREADABLE)),
        Some(AutostartState::Off) => (false, true, None),
        Some(AutostartState::On) => (true, true, None),
        Some(AutostartState::OtherProgram) => (true, true, Some(AUTOSTART_OTHER)),
    };
    AutostartView {
        checked,
        enabled,
        note,
        change_note: if a.change_failed {
            Some(AUTOSTART_CHANGE_FAILED)
        } else {
            None
        },
    }
}

/// STUN consent text (T016-A: off by default; the choice is saved with the server it was given
/// for and can be withdrawn at any time by unticking the box).
pub const STUN_CONSENT: &str = "Açarsanız oda açarken, davete katılırken ya da kardeşinizi \
ararken bu sunucuya tek bir istek gönderilir. Sunucu yalnız dış IP adresinizi ve zamanı görür; \
ses oradan geçmez. Seçiminiz kaydedilir; kutuyu kaldırarak istediğiniz zaman geri alabilirsiniz.";

/// The STUN server text could not be understood (the box stays unticked).
pub const STUN_SERVER_INVALID: &str = "Sunucu adresi anlaşılamadı. Örnek: stun.cloudflare.com:3478";

/// Persisted STUN consent (T016-A), read at start: `Some(server)` only when the box was ticked
/// **and** the stored server passes the same validation as the engine (`StunConfig`, length and
/// character limits). Anything else (never ticked, unticked, missing or invalid server) is no
/// consent: the app starts with the box unticked and sends nothing.
pub fn stun_consent(net: &sv_core::settings::NetworkSettings) -> Option<String> {
    if !net.stun_enabled {
        return None;
    }
    let server = net.stun_server.as_ref()?.expose();
    if server.trim().is_empty() {
        return None;
    }
    sv_net::discovery::stun::StunConfig::enabled(server)
        .ok()
        .and_then(|c| c.server().map(str::to_owned))
}

/// Text for the server field at start: the stored server if it is valid, else the default.
pub fn stun_server_text(net: &sv_core::settings::NetworkSettings) -> String {
    net.stun_server
        .as_ref()
        .and_then(|s| sv_net::discovery::stun::StunConfig::enabled(s.expose()).ok())
        .and_then(|c| c.server().map(str::to_owned))
        .unwrap_or_else(|| String::from(sv_net::discovery::stun::DEFAULT_STUN_SERVER))
}

/// Records the user's STUN choice in the settings (T016-A). Ticking validates the server text
/// (empty = the suggested default) and stores the consent with the normalised server; an invalid
/// server stores nothing and returns [`STUN_SERVER_INVALID`]. Unticking withdraws the consent
/// (the server name is kept only to prefill the field; it is not a consent). Returns whether
/// the settings changed (save needed).
pub fn record_stun_choice(
    net: &mut sv_core::settings::NetworkSettings,
    on: bool,
    server_text: &str,
) -> Result<bool, &'static str> {
    if !on {
        let changed = net.stun_enabled;
        net.stun_enabled = false;
        return Ok(changed);
    }
    let cfg = sv_net::discovery::stun::StunConfig::enabled(server_text)
        .map_err(|_| STUN_SERVER_INVALID)?;
    let server = cfg.server().ok_or(STUN_SERVER_INVALID)?.to_owned();
    let new = Some(sv_core::redact::Redacted::new(server));
    let changed = !net.stun_enabled || net.stun_server != new;
    net.stun_enabled = true;
    net.stun_server = new;
    Ok(changed)
}

/// What the screen shows after a STUN box change (T016-A M3): the screen, the settings file and
/// the engine always agree on the consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunBoxOutcome {
    /// Whether the box is ticked (= a consent is saved in the settings).
    pub enabled: bool,
    /// Text for the server field.
    pub server_field: String,
    /// The settings changed (save needed).
    pub save: bool,
    /// Error to show, if any.
    pub error: Option<&'static str>,
}

/// Applies a STUN box change (T016-A M3). Valid choice: recorded as [`record_stun_choice`] does.
/// Invalid server while a consent is saved: the saved consent stays as it is (box ticked, the
/// saved server back in the field, the engine keeps using it, nothing written) and
/// [`STUN_SERVER_INVALID`] is shown. Invalid server without a saved consent: the box stays
/// unticked, nothing saved, the typed text stays in the field so it can be corrected.
pub fn stun_box_change(
    net: &mut sv_core::settings::NetworkSettings,
    on: bool,
    server_text: &str,
) -> StunBoxOutcome {
    match record_stun_choice(net, on, server_text) {
        Ok(save) => {
            let consent = stun_consent(net);
            StunBoxOutcome {
                enabled: consent.is_some(),
                server_field: consent.unwrap_or_else(|| server_text.to_owned()),
                save,
                error: None,
            }
        }
        Err(msg) => match stun_consent(net) {
            Some(saved) => StunBoxOutcome {
                enabled: true,
                server_field: saved,
                save: false,
                error: Some(msg),
            },
            None => StunBoxOutcome {
                enabled: false,
                server_field: server_text.to_owned(),
                save: false,
                error: Some(msg),
            },
        },
    }
}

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
        assert_eq!(effective_mode(NsMode::Strong), NsMode::Strong);
        assert!(!OFFERED_MODES.contains(&NsMode::High));
        assert_eq!(
            OFFERED_MODES,
            [NsMode::Raw, NsMode::Light, NsMode::Strong],
            "Ham / Hafif / Güçlü, in this order"
        );
        // Every offered mode runs as itself and has its own name and explanation.
        for m in OFFERED_MODES {
            assert_eq!(effective_mode(m), m);
            for o in OFFERED_MODES.iter().filter(|o| **o != m) {
                assert_ne!(mode_label(m), mode_label(*o));
                assert_ne!(mode_hint(m), mode_hint(*o));
            }
        }
        assert!(mode_label(NsMode::Strong).starts_with("Güçlü"));
        assert!(mode_hint(NsMode::Strong).contains("Konuşurken basılan tuşlar yine duyulabilir"));
        // T008-B1 fix 1 (variant G): the extra 480 samples (10 ms; pinned at compile time in
        // `sv-dsp/src/chain.rs`) are stated.
        assert!(mode_hint(NsMode::Strong).contains("yaklaşık 10 ms daha geç"));
        // T008-B1 text follow-up (review 3): every measured caveat is stated, and nothing
        // claims the sounds are removed.
        let h = mode_hint(NsMode::Strong);
        assert!(h.contains("kısar (tamamen yok etmez)"), "{h}");
        assert!(h.contains("'s', 'f', 'p', 't'"), "{h}");
        assert!(
            h.contains("çok alçak sesle başlayan kelimelerin ilk anı"),
            "{h}"
        );
        assert!(h.contains("uzun süren sesler"), "{h}");
        assert!(!h.contains("yok eder") && !h.contains("siler"), "{h}");
        let mut f = SettingsFile::default();
        assert_eq!(f.settings.voice.ns_mode, NsMode::Light, "default");
        for m in [NsMode::Raw, NsMode::Strong, NsMode::Light] {
            f.settings.voice.ns_mode = m;
            let back = parse(&to_text(&f).unwrap());
            assert_eq!(back.note, LoadNote::Ok);
            assert_eq!(back.file.settings.voice.ns_mode, m);
        }
        assert_eq!(
            mode_label(effective_mode(NsMode::High)),
            mode_label(NsMode::Light)
        );
        for t in NOT_YET {
            assert!(t.ends_with("henüz yok"), "{t}");
        }
    }

    /// T008-B1: files written before `Güçlü` existed still load; a stored `High` (never
    /// offered) and an unknown or damaged mode value run as `Hafif` **without** discarding the
    /// rest of the file (PTT and hotkeys stay as the user set them, no "defaults in use" note).
    /// T008-B1 fix 1 (LOW-1) and text follow-up: an unknown value is reported with its own
    /// neutral note (`NsModeReset`), not silently `Ok` and not as the PTT/hotkey "values
    /// corrected" warning.
    #[test]
    fn stored_mode_values_old_unknown_and_strong() {
        let file = |mode: &str| {
            format!("version = 1\n[voice]\nns_mode = {mode}\n[voice.ptt]\nenabled = true\n")
        };
        for (text, want, known) in [
            ("\"Raw\"", NsMode::Raw, true),
            ("\"Light\"", NsMode::Light, true),
            ("\"Strong\"", NsMode::Strong, true),
            ("\"High\"", NsMode::High, true),
            ("\"Ultra\"", NsMode::Light, false),
            ("\"\"", NsMode::Light, false),
            ("\"strong\"", NsMode::Light, false),
            ("3", NsMode::Light, false),
            ("true", NsMode::Light, false),
            ("[\"Strong\"]", NsMode::Light, false),
            ("{ a = 1 }", NsMode::Light, false),
        ] {
            let back = parse(&file(text));
            let note = if known {
                LoadNote::Ok
            } else {
                LoadNote::NsModeReset
            };
            assert_eq!(back.note, note, "{text}");
            assert_eq!(back.file.settings.voice.ns_mode, want, "{text}");
            assert!(
                back.file.settings.voice.ptt.enabled,
                "{text}: rest of file kept"
            );
            let eff = effective_mode(back.file.settings.voice.ns_mode);
            assert!(OFFERED_MODES.contains(&eff), "{text}");
        }
        // A file without the field (older than T008-A) gets the default.
        let back = parse("version = 1\n[voice.ptt]\nenabled = true\n");
        assert_eq!(back.note, LoadNote::Ok);
        assert_eq!(back.file.settings.voice.ns_mode, NsMode::Light);
    }

    /// T011-D6: every "defaults in use" note warns, and says the microphone is open.
    #[test]
    fn load_warning_mentions_open_microphone_when_defaults_are_used() {
        assert_eq!(load_warning(LoadNote::Ok), None);
        assert_eq!(load_warning(LoadNote::Missing), None);
        assert!(load_warning(LoadNote::Sanitized).is_some());
        // T008-B1 text follow-up: the unknown-NS-mode note is its own, neutral text.
        assert_eq!(
            load_warning(LoadNote::NsModeReset),
            Some(
                "Kayıtlı gürültü azaltma ayarı tanınmadı; Hafif kullanılıyor. Ayarlar'dan \
                 yeniden seçebilirsiniz."
            )
        );
        assert_ne!(
            load_warning(LoadNote::NsModeReset),
            load_warning(LoadNote::Sanitized)
        );
        assert!(
            !load_warning(LoadNote::NsModeReset)
                .unwrap()
                .contains("Bas-konuş")
        );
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
        assert!(f.settings.network.stun_server.is_none());
        assert_eq!(stun_consent(&f.settings.network), None);
        assert!(STUN_CONSENT.contains("kaydedilir"));
        assert!(STUN_CONSENT.contains("geri alabilirsiniz"));
        assert!(!STUN_CONSENT.contains("kaydedilmez"));
    }

    /// T016-A: the consent is saved with its server, survives a save/load round trip, and is
    /// withdrawn by unticking; nothing but the server name is stored.
    /// T016-B: standby is off by default, recorded only on change, and the explanation says
    /// what the user agreed to (listening while open, 20 s probe, ring, no audio before accept).
    #[test]
    fn standby_switch_default_off_and_change_detection() {
        let mut net = sv_core::settings::NetworkSettings::default();
        assert!(!net.standby);
        assert!(!record_standby(&mut net, false));
        assert!(record_standby(&mut net, true));
        assert!(net.standby);
        assert!(!record_standby(&mut net, true));
        assert!(record_standby(&mut net, false));
        assert!(!net.standby);
        for needle in [
            "20 saniyede",
            "çalar",
            "kabul etmeden ses başlamaz",
            "ikinizin de",
            "Dış adresimi otomatik bul",
            "bağlantınız değiştiğinde",
        ] {
            assert!(STANDBY_EXPLAIN.contains(needle), "{needle}");
        }
        assert!(!STANDBY_EXPLAIN.contains("Windows"));
    }

    /// T016-C (T016B-D7): the macOS text has no network-change/wake sentence (those events do
    /// not exist there); otherwise it is the same explanation.
    #[test]
    fn standby_explain_mac_has_no_network_change_sentence() {
        use super::super::caps::{MAC_TRIAL, WINDOWS, pick};
        for needle in [
            "20 saniyede",
            "çalar",
            "kabul etmeden ses başlamaz",
            "ikinizin de",
            "Dış adresimi otomatik bul",
            "hazır beklemeye başlarken",
        ] {
            assert!(STANDBY_EXPLAIN_MAC.contains(needle), "{needle}");
        }
        for gone in ["bağlantınız değiştiğinde", "uykudan", "Windows"] {
            assert!(!STANDBY_EXPLAIN_MAC.contains(gone), "{gone}");
        }
        assert_eq!(
            pick(WINDOWS, STANDBY_EXPLAIN, STANDBY_EXPLAIN_MAC),
            STANDBY_EXPLAIN
        );
        assert_eq!(
            pick(MAC_TRIAL, STANDBY_EXPLAIN, STANDBY_EXPLAIN_MAC),
            STANDBY_EXPLAIN_MAC
        );
    }

    #[test]
    fn stun_consent_round_trip_and_revocation() {
        use sv_net::discovery::stun::DEFAULT_STUN_SERVER;
        let mut f = SettingsFile::default();
        let net = &mut f.settings.network;
        assert_eq!(stun_server_text(net), DEFAULT_STUN_SERVER);
        // Tick with the suggested default (empty field).
        assert_eq!(record_stun_choice(net, true, ""), Ok(true));
        assert_eq!(stun_consent(net).as_deref(), Some(DEFAULT_STUN_SERVER));
        assert_eq!(record_stun_choice(net, true, ""), Ok(false), "no change");
        let text = to_text(&f).unwrap();
        assert!(text.contains("stun_enabled = true"), "{text}");
        assert!(text.contains(DEFAULT_STUN_SERVER), "{text}");
        let back = parse(&text);
        assert_eq!(back.file, f);
        assert_eq!(
            stun_consent(&back.file.settings.network).as_deref(),
            Some(DEFAULT_STUN_SERVER)
        );
        // Another server: stored with the consent.
        let net = &mut f.settings.network;
        assert_eq!(
            record_stun_choice(net, true, " stun.example.org:3478 "),
            Ok(true)
        );
        assert_eq!(stun_consent(net).as_deref(), Some("stun.example.org:3478"));
        // Untick: consent gone (also after a round trip); the field keeps the server text.
        assert_eq!(record_stun_choice(net, false, "ignored"), Ok(true));
        assert_eq!(record_stun_choice(net, false, "ignored"), Ok(false));
        assert_eq!(stun_consent(net), None);
        let back = parse(&to_text(&f).unwrap());
        assert_eq!(stun_consent(&back.file.settings.network), None);
        assert_eq!(
            stun_server_text(&back.file.settings.network),
            "stun.example.org:3478"
        );
        // Invalid server: nothing stored, explicit error.
        let mut net = sv_core::settings::NetworkSettings::default();
        for bad in ["bad server name", "a/b:1", &"x".repeat(300)] {
            assert_eq!(
                record_stun_choice(&mut net, true, bad),
                Err(STUN_SERVER_INVALID)
            );
            assert!(!net.stun_enabled && net.stun_server.is_none());
        }
        // The `Debug` of the settings does not show the server.
        assert_eq!(
            record_stun_choice(&mut net, true, "stun.example.org"),
            Ok(true)
        );
        assert!(!format!("{net:?}").contains("example"));
    }

    /// T016-A M3: an invalid server never makes the screen and the file disagree. With a saved
    /// consent it stays (box ticked, saved server back in the field, nothing written, the file
    /// still holds the same consent after a restart); without one the box stays off.
    #[test]
    fn invalid_server_keeps_saved_consent_and_screen_in_step() {
        let mut net = sv_core::settings::NetworkSettings::default();
        let o = stun_box_change(&mut net, true, "stun.example.org:3478");
        assert!(o.enabled && o.save && o.error.is_none());
        assert_eq!(o.server_field, "stun.example.org:3478");
        let saved = net.clone();
        for bad in ["bad server name", "a/b:1", &"x".repeat(300)] {
            let o = stun_box_change(&mut net, true, bad);
            assert_eq!(
                o,
                StunBoxOutcome {
                    enabled: true,
                    server_field: "stun.example.org:3478".into(),
                    save: false,
                    error: Some(STUN_SERVER_INVALID),
                }
            );
            assert_eq!(net, saved, "settings changed on an invalid server");
            // What the engine is given and what a restart reads: the saved consent.
            assert_eq!(stun_consent(&net).as_deref(), Some("stun.example.org:3478"));
        }
        // The file round trip agrees with the screen (box ticked).
        let mut file = SettingsFile::default();
        file.settings.network = net.clone();
        let back = parse(&to_text(&file).unwrap());
        assert_eq!(
            stun_consent(&back.file.settings.network).as_deref(),
            Some("stun.example.org:3478")
        );
        // Unticking still withdraws the consent.
        let o = stun_box_change(&mut net, false, "stun.example.org:3478");
        assert!(!o.enabled && o.save && o.error.is_none());
        assert_eq!(stun_consent(&net), None);
        // No saved consent: an invalid server leaves the box off and saves nothing; the typed
        // text stays so it can be corrected.
        let mut net = sv_core::settings::NetworkSettings::default();
        let before = net.clone();
        let o = stun_box_change(&mut net, true, "bad server name");
        assert_eq!(
            o,
            StunBoxOutcome {
                enabled: false,
                server_field: "bad server name".into(),
                save: false,
                error: Some(STUN_SERVER_INVALID),
            }
        );
        assert_eq!(net, before);
        assert_eq!(stun_consent(&net), None);
    }

    /// T016-A: a hand-edited or damaged file cannot switch STUN on: a missing, empty, too long
    /// or malformed server is no consent.
    #[test]
    fn invalid_stored_stun_server_is_no_consent() {
        for server in [
            None,
            Some(String::new()),
            Some("  ".to_owned()),
            Some("x".repeat(400)),
            Some("evil host:3478".to_owned()),
            Some("a\"b".to_owned()),
        ] {
            let net = sv_core::settings::NetworkSettings {
                stun_enabled: true,
                stun_server: server.clone().map(sv_core::redact::Redacted::new),
                ..sv_core::settings::NetworkSettings::default()
            };
            assert_eq!(stun_consent(&net), None, "{server:?}");
            assert_eq!(
                stun_server_text(&net),
                sv_net::discovery::stun::DEFAULT_STUN_SERVER
            );
        }
        // Server stored but box unticked: no consent.
        let net = sv_core::settings::NetworkSettings {
            stun_enabled: false,
            stun_server: Some(sv_core::redact::Redacted::new(
                "stun.example.org:3478".into(),
            )),
            ..sv_core::settings::NetworkSettings::default()
        };
        assert_eq!(stun_consent(&net), None);
        // From TOML text as a user could write it.
        let f = parse(
            "version = 1\n[network]\nstun_enabled = true\nstun_server = \"no spaces allowed\"\n",
        );
        assert_eq!(stun_consent(&f.file.settings.network), None);
    }

    /// T012-E: the checkbox mirrors the registry (single source); default off; unknown state
    /// cannot be toggled; a moved portable copy is explained.
    #[test]
    fn autostart_checkbox_follows_registry() {
        let v = |s| autostart_view(AutostartUi::loaded(s));
        let view = |checked, enabled, note| AutostartView {
            checked,
            enabled,
            note,
            change_note: None,
        };
        assert_eq!(v(Some(AutostartState::Off)), view(false, true, None));
        assert_eq!(v(Some(AutostartState::On)), view(true, true, None));
        assert_eq!(
            v(Some(AutostartState::OtherProgram)),
            view(true, true, Some(AUTOSTART_OTHER))
        );
        assert_eq!(v(None), view(false, false, Some(AUTOSTART_UNREADABLE)));
        assert_eq!(AutostartUi::default(), AutostartUi::loaded(None));
        assert!(AUTOSTART_HINT.contains("yönetici"));
        assert!(!AUTOSTART_LABEL.contains("henüz yok"));
    }

    /// T012E-D6: after a failed change the checkbox shows the state read back (the truth),
    /// stays usable for a retry, and the failure is a separate note; a later success clears it.
    #[test]
    fn failed_autostart_change_shows_truth_and_allows_retry() {
        // Enabling failed; the registry still says off.
        let failed = AutostartUi::after_change(false, Some(AutostartState::Off));
        assert_eq!(
            autostart_view(failed),
            AutostartView {
                checked: false,
                enabled: true,
                note: None,
                change_note: Some(AUTOSTART_CHANGE_FAILED),
            }
        );
        // Disabling failed; the registry still says on (this copy) / another copy.
        let v = autostart_view(AutostartUi::after_change(false, Some(AutostartState::On)));
        assert!(v.checked && v.enabled);
        assert_eq!(v.change_note, Some(AUTOSTART_CHANGE_FAILED));
        let v = autostart_view(AutostartUi::after_change(
            false,
            Some(AutostartState::OtherProgram),
        ));
        assert_eq!(
            (v.checked, v.enabled, v.note, v.change_note),
            (
                true,
                true,
                Some(AUTOSTART_OTHER),
                Some(AUTOSTART_CHANGE_FAILED)
            )
        );
        // Failed and the read-back failed too: unknown, not toggleable, both notes.
        let v = autostart_view(AutostartUi::after_change(false, None));
        assert_eq!(
            (v.checked, v.enabled, v.note, v.change_note),
            (
                false,
                false,
                Some(AUTOSTART_UNREADABLE),
                Some(AUTOSTART_CHANGE_FAILED)
            )
        );
        // Retry succeeded: the failure note goes away.
        let ok = AutostartUi::after_change(true, Some(AutostartState::On));
        assert!(!ok.change_failed);
        assert_eq!(autostart_view(ok).change_note, None);
        assert!(AUTOSTART_CHANGE_FAILED.contains("yeniden deneyebilirsiniz"));
    }
}
