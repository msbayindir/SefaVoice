//! Microphone / headphone choice.
//!
//! The list comes from `AudioBackend::list_devices` (WASAPI, run on a short-lived worker
//! thread — never on the UI thread). The choice is stored in `audio.input_device` /
//! `audio.output_device` (`None` = follow the system default) and given to the session's
//! pipeline configuration when the session starts (the engine has no "switch device during a
//! call" command; a change applies at the next start, [`super::settings::restart_note`]).
//! Device names are shown, never logged; ids never leave this process.

use sv_core::audio::{DeviceId, DeviceInfo, Direction};

use super::caps::{CURRENT, pick};
use super::i18n::{
    DEVICE_IS_DEFAULT, DEVICE_MISSING, DEVICE_SELECTED, DEVICE_UNNAMED, FOLLOW_DEFAULT_MAC,
    FOLLOW_DEFAULT_WINDOWS, Lang, MISSING_WARNING_MAC, MISSING_WARNING_WINDOWS, NO_MIC_MAC,
    NO_MIC_WINDOWS, NO_SPEAKER, Text, fill,
};

/// One entry of the combo box.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceChoice {
    /// `None`: the system default.
    pub id: Option<DeviceId>,
    /// Text shown.
    pub label: String,
}

impl core::fmt::Debug for DeviceChoice {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("DeviceChoice([REDACTED])")
    }
}

/// First entry of this build.
pub const FOLLOW_DEFAULT: Text = pick(CURRENT, FOLLOW_DEFAULT_WINDOWS, FOLLOW_DEFAULT_MAC);
/// Warning for a missing stored device (this build).
pub const MISSING_WARNING: Text = pick(CURRENT, MISSING_WARNING_WINDOWS, MISSING_WARNING_MAC);

/// Combo box model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceMenu {
    /// Entries (default first).
    pub choices: Vec<DeviceChoice>,
    /// Index of the current choice.
    pub selected: usize,
    /// The stored device is not in the list.
    pub missing: bool,
}

/// Builds the menu for one direction from the last enumeration (`None`: not listed yet; the
/// stored choice is shown without a "missing" claim). Labels are in `lang`; device names are
/// shown as the system gives them.
pub fn menu(
    list: Option<&[DeviceInfo]>,
    dir: Direction,
    stored: Option<&DeviceId>,
    lang: Lang,
) -> DeviceMenu {
    let mut choices = vec![DeviceChoice {
        id: None,
        label: FOLLOW_DEFAULT.get(lang).to_owned(),
    }];
    for d in list.unwrap_or(&[]).iter().filter(|d| d.direction == dir) {
        let name = d.name.expose();
        let name = if name.trim().is_empty() {
            DEVICE_UNNAMED.get(lang)
        } else {
            name.as_str()
        };
        let label = if d.is_default {
            fill(DEVICE_IS_DEFAULT.get(lang), &[("name", name)])
        } else {
            name.to_owned()
        };
        choices.push(DeviceChoice {
            id: Some(d.id.clone()),
            label,
        });
    }
    let Some(stored) = stored else {
        return DeviceMenu {
            choices,
            selected: 0,
            missing: false,
        };
    };
    if let Some(i) = choices.iter().position(|c| c.id.as_ref() == Some(stored)) {
        return DeviceMenu {
            choices,
            selected: i,
            missing: false,
        };
    }
    choices.push(DeviceChoice {
        id: Some(stored.clone()),
        label: if list.is_some() {
            DEVICE_MISSING.get(lang).to_owned()
        } else {
            DEVICE_SELECTED.get(lang).to_owned()
        },
    });
    DeviceMenu {
        selected: choices.len() - 1,
        missing: list.is_some(),
        choices,
    }
}

/// Text when no device of a direction was found.
pub const fn none_found(dir: Direction) -> Text {
    match dir {
        Direction::Capture => pick(CURRENT, NO_MIC_WINDOWS, NO_MIC_MAC),
        _ => NO_SPEAKER,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_core::redact::Redacted;

    fn dev(id: &str, name: &str, dir: Direction, default: bool) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(id.to_owned()),
            name: Redacted::new(name.to_owned()),
            direction: dir,
            is_default: default,
            likely_bluetooth: false,
        }
    }

    #[test]
    fn default_first_and_stored_choice_selected() {
        let list = [
            dev("m1", "USB Mikrofon", Direction::Capture, true),
            dev("m2", "", Direction::Capture, false),
            dev("h1", "Kulaklık", Direction::Render, true),
        ];
        let m = menu(Some(&list), Direction::Capture, None, Lang::Tr);
        assert_eq!(m.choices.len(), 3);
        assert_eq!(m.choices[0].label, FOLLOW_DEFAULT.tr);
        assert_eq!(m.choices[0].id, None);
        assert_eq!(m.choices[1].label, "USB Mikrofon (şu an varsayılan)");
        assert_eq!(m.choices[2].label, "Adsız cihaz");
        assert_eq!(m.selected, 0);
        assert!(!m.missing);
        let id = DeviceId::new("m2".into());
        let m = menu(Some(&list), Direction::Capture, Some(&id), Lang::Tr);
        assert_eq!(m.selected, 2);
        let r = menu(Some(&list), Direction::Render, None, Lang::Tr);
        assert_eq!(r.choices.len(), 2, "only render devices");
    }

    #[test]
    fn stored_device_missing_is_flagged_only_after_listing() {
        let id = DeviceId::new("gone".into());
        let m = menu(Some(&[]), Direction::Capture, Some(&id), Lang::Tr);
        assert!(m.missing);
        assert_eq!(m.choices[m.selected].label, DEVICE_MISSING.tr);
        assert_eq!(m.choices[m.selected].id.as_ref(), Some(&id));
        let m = menu(None, Direction::Capture, Some(&id), Lang::Tr);
        assert!(!m.missing, "not listed yet: no claim");
        assert_eq!(m.selected, 1);
    }

    /// T015-B: the Windows texts are unchanged; the macOS variants name the system default
    /// and System Settings, never Windows; this build picks by target.
    #[test]
    fn texts_per_platform() {
        assert_eq!(FOLLOW_DEFAULT_WINDOWS.tr, "Windows varsayılanı (önerilen)");
        for t in [FOLLOW_DEFAULT_MAC, MISSING_WARNING_MAC, NO_MIC_MAC] {
            assert!(
                !t.tr.contains("Windows") && !t.en.contains("Windows"),
                "{t:?}"
            );
        }
        assert!(MISSING_WARNING_MAC.tr.contains("Sistem varsayılanı"));
        assert!(
            MISSING_WARNING_MAC
                .en
                .contains(FOLLOW_DEFAULT_MAC.en.split(" (").next().unwrap())
        );
        assert!(MISSING_WARNING_WINDOWS.en.contains("Windows default"));
        assert!(NO_MIC_MAC.tr.contains("Sistem Ayarları"));
        let mac = cfg!(target_os = "macos");
        assert_eq!(FOLLOW_DEFAULT == FOLLOW_DEFAULT_MAC, mac);
        assert_eq!(MISSING_WARNING == MISSING_WARNING_MAC, mac);
        assert_eq!(none_found(Direction::Capture) == NO_MIC_MAC, mac);
        assert_eq!(none_found(Direction::Capture) == NO_MIC_WINDOWS, !mac);
    }

    #[test]
    fn debug_hides_names_and_ids() {
        let list = [dev("SECRET-ID", "Gizli Ad", Direction::Capture, false)];
        let m = menu(Some(&list), Direction::Capture, None, Lang::Tr);
        let d = format!("{m:?}");
        assert!(!d.contains("SECRET") && !d.contains("Gizli"), "{d}");
    }

    /// T019: menu labels in English; device names are shown as the system gives them.
    #[test]
    fn english_labels() {
        let list = [
            dev("m1", "USB Mikrofon", Direction::Capture, true),
            dev("m2", " ", Direction::Capture, false),
        ];
        let m = menu(Some(&list), Direction::Capture, None, Lang::En);
        assert_eq!(m.choices[0].label, FOLLOW_DEFAULT.en);
        assert_eq!(m.choices[1].label, "USB Mikrofon (current default)");
        assert_eq!(m.choices[2].label, "Unnamed device");
        let id = DeviceId::new("gone".into());
        let m = menu(Some(&[]), Direction::Capture, Some(&id), Lang::En);
        assert_eq!(
            m.choices[m.selected].label,
            "Selected device (not connected now)"
        );
        let m = menu(None, Direction::Capture, Some(&id), Lang::En);
        assert_eq!(m.choices[m.selected].label, "Selected device");
        assert_eq!(
            none_found(Direction::Render).en,
            "No headphones or speakers found."
        );
    }
}
