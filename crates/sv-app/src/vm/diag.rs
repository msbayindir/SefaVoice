//! Diagnostics view (REVIEW T011-D8, T011-D6, T011 `hotkey_status`): forced PTT release
//! counters, hotkey registration status, elevated-foreground hint, settings-file note. Plain
//! numbers and fixed texts only (no key code, path, device or address).

use sv_engine::events::HotkeyStatus;
use sv_platform::message_window::ReleaseCounts;
use sv_platform::settings_store::LoadNote;

use super::format::DASH;
use super::i18n::{
    DIAG_ELEVATED, DIAG_HOTKEYS, DIAG_LAST_SAVE, DIAG_PTT_MODE, DIAG_PTT_SENDING, DIAG_REL_DESKTOP,
    DIAG_REL_ELEVATED, DIAG_REL_REBIND, DIAG_REL_REG_FAILED, DIAG_REL_SESSION, DIAG_REL_WATCHDOG,
    DIAG_SAVE_FAILED, DIAG_SAVE_OK, DIAG_SETTINGS_FILE, DIAG_TRAY, DROPPED_EVENTS, HK_FAILED,
    HK_NO_PERMISSION, HK_NONE, HK_NOT_RUNNING, HK_OK, LN_INVALID, LN_MISSING, LN_NS_RESET, LN_OK,
    LN_SANITIZED, LN_TOO_LARGE, LN_TOO_NEW, LN_UNREADABLE, Lang, NO, Text, YES,
};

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
    /// T018: a usable key is bound but the macOS "Input Monitoring" permission is missing
    /// (macOS trial only; always `false` on Windows).
    pub needs_permission: bool,
}

/// One row.
pub type Row = (&'static str, String);

const fn yes_no(b: bool) -> Text {
    if b { YES } else { NO }
}

/// Hotkey registration text.
pub const fn hotkey_text(i: &DiagInput) -> Text {
    if i.needs_permission {
        HK_NO_PERMISSION
    } else if i.releases.is_none() {
        HK_NOT_RUNNING
    } else if !i.any_hotkey {
        HK_NONE
    } else if i.hotkey.registration_failed {
        HK_FAILED
    } else {
        HK_OK
    }
}

/// Settings note text.
pub const fn load_note_text(n: LoadNote) -> Text {
    match n {
        LoadNote::Ok => LN_OK,
        LoadNote::Missing => LN_MISSING,
        LoadNote::Sanitized => LN_SANITIZED,
        LoadNote::NsModeReset => LN_NS_RESET,
        LoadNote::TooNew => LN_TOO_NEW,
        LoadNote::Invalid => LN_INVALID,
        LoadNote::TooLarge => LN_TOO_LARGE,
        LoadNote::Unreadable => LN_UNREADABLE,
    }
}

/// Rows of the diagnostics view in `lang`.
pub fn rows(i: &DiagInput, lang: Lang) -> Vec<Row> {
    let n = |f: fn(&ReleaseCounts) -> u32| {
        i.releases
            .map_or_else(|| DASH.to_owned(), |r| f(&r).to_string())
    };
    let l = |t: Text| t.get(lang);
    vec![
        (l(DIAG_HOTKEYS), l(hotkey_text(i)).to_owned()),
        (
            l(DIAG_ELEVATED),
            if i.releases.is_some() {
                l(yes_no(i.hotkey.elevated_foreground)).to_owned()
            } else {
                DASH.to_owned()
            },
        ),
        (l(DIAG_PTT_MODE), l(yes_no(i.ptt_mode)).to_owned()),
        (
            l(DIAG_PTT_SENDING),
            i.ptt_applied
                .filter(|_| i.ptt_mode)
                .map_or_else(|| DASH.to_owned(), |b| l(yes_no(b)).to_owned()),
        ),
        (l(DIAG_REL_WATCHDOG), n(|r| r.watchdog)),
        (l(DIAG_REL_DESKTOP), n(|r| r.desktop_switch)),
        (l(DIAG_REL_SESSION), n(|r| r.session_change)),
        (l(DIAG_REL_ELEVATED), n(|r| r.elevated_foreground)),
        (l(DIAG_REL_REG_FAILED), n(|r| r.registration_failed)),
        (l(DIAG_REL_REBIND), n(|r| r.rebind)),
        (l(DIAG_TRAY), l(yes_no(i.tray)).to_owned()),
        (
            l(DIAG_SETTINGS_FILE),
            l(load_note_text(i.load_note)).to_owned(),
        ),
        (
            l(DIAG_LAST_SAVE),
            l(if i.save_failed {
                DIAG_SAVE_FAILED
            } else {
                DIAG_SAVE_OK
            })
            .to_owned(),
        ),
        (
            l(DROPPED_EVENTS),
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
            needs_permission: false,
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
        let r = rows(&i, Lang::Tr);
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
        let r = rows(&i, Lang::Tr);
        assert_eq!(value(&r, "Kısayollar"), "kısayol altyapısı çalışmıyor");
        assert_eq!(value(&r, "Bas-konuş zorla bırakıldı: tuş bekçisi"), DASH);
        assert_eq!(
            value(&r, "Ön plandaki program yönetici olarak çalışıyor"),
            DASH
        );
    }

    /// T018: the macOS trial says the "Input Monitoring" permission is missing (not "not
    /// running" or "failed"), whatever the other state is.
    #[test]
    fn mac_trial_hotkeys_row() {
        let mut i = base();
        i.needs_permission = true;
        assert_eq!(
            value(&rows(&i, Lang::Tr), "Kısayollar"),
            HK_NO_PERMISSION.tr
        );
        assert_eq!(
            value(&rows(&i, Lang::En), DIAG_HOTKEYS.en),
            HK_NO_PERMISSION.en
        );
        i.hotkey.registration_failed = true;
        assert_eq!(hotkey_text(&i), HK_NO_PERMISSION);
        assert!(HK_NO_PERMISSION.tr.contains("Girdi İzleme"));
        assert!(HK_NO_PERMISSION.en.contains("Input Monitoring"));
        i.needs_permission = false;
        assert_eq!(hotkey_text(&i), HK_FAILED);
    }

    #[test]
    fn hotkey_status_and_ptt_state() {
        let mut i = base();
        i.hotkey.registration_failed = true;
        i.hotkey.elevated_foreground = true;
        let r = rows(&i, Lang::Tr);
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
        assert_eq!(
            value(&rows(&i, Lang::Tr), "Bas-konuş şu an gönderiyor"),
            DASH
        );
        i.any_hotkey = false;
        i.hotkey.registration_failed = false;
        assert_eq!(
            value(&rows(&i, Lang::Tr), "Kısayollar"),
            "atanmış kısayol yok"
        );
        i.load_note = LoadNote::Invalid;
        i.save_failed = true;
        let r = rows(&i, Lang::Tr);
        assert_eq!(
            value(&r, "Ayar dosyası"),
            "bozuk — varsayılanlar kullanılıyor"
        );
        assert_eq!(value(&r, "Son ayar kaydı"), "BAŞARISIZ");
    }

    /// T019: the same rows in English (labels and words), numbers unchanged.
    #[test]
    fn english_rows() {
        let mut i = base();
        i.load_note = LoadNote::TooLarge;
        let r = rows(&i, Lang::En);
        assert_eq!(r.len(), rows(&i, Lang::Tr).len());
        assert_eq!(value(&r, "Shortcuts"), "registered");
        assert_eq!(value(&r, "Push-to-talk mode"), "yes");
        assert_eq!(value(&r, "Push-to-talk sending now"), "no");
        assert_eq!(value(&r, "Settings file"), "too large — defaults in use");
        assert_eq!(value(&r, "Last settings save"), "no problem");
        assert_eq!(value(&r, "… desktop switch (UAC)"), "0");
    }
}
