//! Diagnostics view (REVIEW T011-D8, T011-D6, T011 `hotkey_status`): forced PTT release
//! counters, hotkey registration status, elevated-foreground hint, settings-file note. Plain
//! numbers and fixed texts only (no key code, path, device or address).

use sv_engine::events::HotkeyStatus;
use sv_platform::message_window::ReleaseCounts;
use sv_platform::settings_store::LoadNote;

use super::format::DASH;

/// Inputs (all real state).
#[derive(Debug, Clone, Copy)]
pub struct DiagInput {
    /// Release counters (`None`: no platform thread).
    pub releases: Option<ReleaseCounts>,
    /// Hotkey health from the platform hub.
    pub hotkey: HotkeyStatus,
    /// A hotkey is bound (PTT, mute or deafen).
    pub any_hotkey: bool,
    /// PTT mode effective (key + switch).
    pub ptt_mode: bool,
    /// TX applies an open PTT gate (`None`: no session).
    pub ptt_applied: Option<bool>,
    /// Tray icon exists.
    pub tray: bool,
    /// How the settings file was loaded.
    pub load_note: LoadNote,
    /// Last settings save failed.
    pub save_failed: bool,
    /// UI events dropped (`None`: no session).
    pub dropped_events: Option<u64>,
    /// This build offers hotkeys at all (`false`: macOS trial, `vm::caps`).
    pub hotkeys_offered: bool,
}

/// One row.
pub type Row = (&'static str, String);

const fn yes_no(b: bool) -> &'static str {
    if b { "evet" } else { "hayır" }
}

/// Hotkey registration text.
pub const fn hotkey_text(i: &DiagInput) -> &'static str {
    if !i.hotkeys_offered {
        super::caps::NOT_IN_MAC_TRIAL
    } else if i.releases.is_none() {
        "kısayol altyapısı çalışmıyor"
    } else if !i.any_hotkey {
        "atanmış kısayol yok"
    } else if i.hotkey.registration_failed {
        "KAYIT BAŞARISIZ — kısayollar çalışmıyor"
    } else {
        "kayıtlı"
    }
}

/// Settings note text.
pub const fn load_note_text(n: LoadNote) -> &'static str {
    match n {
        LoadNote::Ok => "okundu",
        LoadNote::Missing => "yoktu, varsayılanlar yazıldı",
        LoadNote::Sanitized => "okundu, bazı değerler düzeltildi",
        LoadNote::NsModeReset => "okundu, gürültü azaltma ayarı tanınmadı (Hafif)",
        LoadNote::TooNew => "daha yeni sürümün dosyası — varsayılanlar, dosyaya dokunulmadı",
        LoadNote::Invalid => "bozuk — varsayılanlar kullanılıyor",
        LoadNote::TooLarge => "çok büyük — varsayılanlar kullanılıyor",
        LoadNote::Unreadable => "erişilemedi — varsayılanlar kullanılıyor",
    }
}

/// Rows of the diagnostics view.
pub fn rows(i: &DiagInput) -> Vec<Row> {
    let n = |f: fn(&ReleaseCounts) -> u32| {
        i.releases
            .map_or_else(|| DASH.to_owned(), |r| f(&r).to_string())
    };
    vec![
        ("Kısayollar", hotkey_text(i).to_owned()),
        (
            "Ön plandaki program yönetici olarak çalışıyor",
            if i.releases.is_some() {
                yes_no(i.hotkey.elevated_foreground).to_owned()
            } else {
                DASH.to_owned()
            },
        ),
        ("Bas-konuş kipi", yes_no(i.ptt_mode).to_owned()),
        (
            "Bas-konuş şu an gönderiyor",
            i.ptt_applied
                .filter(|_| i.ptt_mode)
                .map_or_else(|| DASH.to_owned(), |b| yes_no(b).to_owned()),
        ),
        ("Bas-konuş zorla bırakıldı: tuş bekçisi", n(|r| r.watchdog)),
        ("… masaüstü değişimi (UAC)", n(|r| r.desktop_switch)),
        ("… oturum kilidi / kapanış", n(|r| r.session_change)),
        (
            "… yönetici olarak çalışan program",
            n(|r| r.elevated_foreground),
        ),
        ("… kısayol kaydı başarısız", n(|r| r.registration_failed)),
        ("… kısayollar yeniden kaydedildi", n(|r| r.rebind)),
        ("Tepsi simgesi", yes_no(i.tray).to_owned()),
        ("Ayar dosyası", load_note_text(i.load_note).to_owned()),
        (
            "Son ayar kaydı",
            if i.save_failed {
                "BAŞARISIZ"
            } else {
                "sorun yok"
            }
            .to_owned(),
        ),
        (
            "Gösterilemeyen bildirim",
            i.dropped_events
                .map_or_else(|| DASH.to_owned(), |n| n.to_string()),
        ),
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn base() -> DiagInput {
        DiagInput {
            releases: Some(ReleaseCounts::default()),
            hotkey: HotkeyStatus::default(),
            any_hotkey: true,
            ptt_mode: true,
            ptt_applied: Some(false),
            tray: true,
            load_note: LoadNote::Ok,
            save_failed: false,
            dropped_events: Some(0),
            hotkeys_offered: true,
        }
    }

    fn value<'a>(rows: &'a [Row], label: &str) -> &'a str {
        rows.iter()
            .find(|(l, _)| *l == label)
            .map(|(_, v)| v.as_str())
            .unwrap()
    }

    #[test]
    fn release_counters_are_shown_per_reason() {
        let mut i = base();
        i.releases = Some(ReleaseCounts {
            watchdog: 3,
            desktop_switch: 1,
            session_change: 0,
            elevated_foreground: 7,
            registration_failed: 2,
            rebind: 5,
        });
        let r = rows(&i);
        assert_eq!(value(&r, "Bas-konuş zorla bırakıldı: tuş bekçisi"), "3");
        assert_eq!(value(&r, "… masaüstü değişimi (UAC)"), "1");
        assert_eq!(value(&r, "… oturum kilidi / kapanış"), "0");
        assert_eq!(value(&r, "… yönetici olarak çalışan program"), "7");
        assert_eq!(value(&r, "… kısayol kaydı başarısız"), "2");
        assert_eq!(value(&r, "… kısayollar yeniden kaydedildi"), "5");
    }

    #[test]
    fn without_platform_thread_counters_are_dashes() {
        let mut i = base();
        i.releases = None;
        let r = rows(&i);
        assert_eq!(value(&r, "Kısayollar"), "kısayol altyapısı çalışmıyor");
        assert_eq!(value(&r, "Bas-konuş zorla bırakıldı: tuş bekçisi"), DASH);
        assert_eq!(
            value(&r, "Ön plandaki program yönetici olarak çalışıyor"),
            DASH
        );
    }

    /// T015-B: the macOS trial says hotkeys are not offered (not "not running").
    #[test]
    fn mac_trial_hotkeys_row() {
        let mut i = base();
        i.releases = None;
        i.hotkeys_offered = false;
        assert_eq!(
            value(&rows(&i), "Kısayollar"),
            crate::vm::caps::NOT_IN_MAC_TRIAL
        );
    }

    #[test]
    fn hotkey_status_and_ptt_state() {
        let mut i = base();
        i.hotkey.registration_failed = true;
        i.hotkey.elevated_foreground = true;
        let r = rows(&i);
        assert_eq!(
            value(&r, "Kısayollar"),
            "KAYIT BAŞARISIZ — kısayollar çalışmıyor"
        );
        assert_eq!(
            value(&r, "Ön plandaki program yönetici olarak çalışıyor"),
            "evet"
        );
        assert_eq!(value(&r, "Bas-konuş şu an gönderiyor"), "hayır");
        i.ptt_mode = false;
        assert_eq!(value(&rows(&i), "Bas-konuş şu an gönderiyor"), DASH);
        i.any_hotkey = false;
        i.hotkey.registration_failed = false;
        assert_eq!(value(&rows(&i), "Kısayollar"), "atanmış kısayol yok");
        i.load_note = LoadNote::Invalid;
        i.save_failed = true;
        let r = rows(&i);
        assert_eq!(
            value(&r, "Ayar dosyası"),
            "bozuk — varsayılanlar kullanılıyor"
        );
        assert_eq!(value(&r, "Son ayar kaydı"), "BAŞARISIZ");
    }
}
