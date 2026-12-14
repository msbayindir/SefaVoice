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

/// First entry (Windows).
pub const FOLLOW_DEFAULT_WINDOWS: &str = "Windows varsayılanı (önerilen)";
/// First entry (macOS trial, T015-B).
pub const FOLLOW_DEFAULT_MAC: &str = "Sistem varsayılanı (önerilen)";
/// First entry of this build.
pub const FOLLOW_DEFAULT: &str = pick(CURRENT, FOLLOW_DEFAULT_WINDOWS, FOLLOW_DEFAULT_MAC);
/// The stored device is not connected now.
pub const MISSING: &str = "Seçili cihaz (şu an bağlı değil)";
/// Warning for a missing stored device (Windows).
pub const MISSING_WARNING_WINDOWS: &str = "Seçtiğiniz cihaz şu an bağlı değil. Bağlayın ya \
da \"Windows varsayılanı\"nı seçin; yoksa ses açılamayabilir.";
/// Warning for a missing stored device (macOS trial).
pub const MISSING_WARNING_MAC: &str = "Seçtiğiniz cihaz şu an bağlı değil. Bağlayın ya da \
\"Sistem varsayılanı\"nı seçin; yoksa ses açılamayabilir.";
/// Warning for a missing stored device (this build).
pub const MISSING_WARNING: &str = pick(CURRENT, MISSING_WARNING_WINDOWS, MISSING_WARNING_MAC);
/// No microphone found (Windows).
pub const NO_MIC_WINDOWS: &str = "Mikrofon bulunamadı. Bağlı olduğundan ve Windows gizlilik \
ayarlarında mikrofon izninin açık olduğundan emin olun.";
/// No microphone found (macOS trial): the permission lives in System Settings.
pub const NO_MIC_MAC: &str = "Mikrofon bulunamadı. Bağlı olduğundan ve Sistem Ayarları → \
Gizlilik ve Güvenlik → Mikrofon bölümünde SefaVoice'a izin verildiğinden emin olun.";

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
/// stored choice is shown without a "missing" claim).
pub fn menu(list: Option<&[DeviceInfo]>, dir: Direction, stored: Option<&DeviceId>) -> DeviceMenu {
    let mut choices = vec![DeviceChoice {
        id: None,
        label: FOLLOW_DEFAULT.to_owned(),
    }];
    for d in list.unwrap_or(&[]).iter().filter(|d| d.direction == dir) {
        let name = d.name.expose();
        let name = if name.trim().is_empty() {
            "Adsız cihaz"
        } else {
            name.as_str()
        };
        let label = if d.is_default {
            format!("{name} (şu an varsayılan)")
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
            MISSING.to_owned()
        } else {
            "Seçili cihaz".to_owned()
        },
    });
    DeviceMenu {
        selected: choices.len() - 1,
        missing: list.is_some(),
        choices,
    }
}

/// Text when no device of a direction was found.
pub const fn none_found(dir: Direction) -> &'static str {
    match dir {
        Direction::Capture => pick(CURRENT, NO_MIC_WINDOWS, NO_MIC_MAC),
        _ => "Kulaklık/hoparlör bulunamadı.",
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
        let m = menu(Some(&list), Direction::Capture, None);
        assert_eq!(m.choices.len(), 3);
        assert_eq!(m.choices[0].label, FOLLOW_DEFAULT);
        assert_eq!(m.choices[0].id, None);
        assert_eq!(m.choices[1].label, "USB Mikrofon (şu an varsayılan)");
        assert_eq!(m.choices[2].label, "Adsız cihaz");
        assert_eq!(m.selected, 0);
        assert!(!m.missing);
        let id = DeviceId::new("m2".into());
        let m = menu(Some(&list), Direction::Capture, Some(&id));
        assert_eq!(m.selected, 2);
        let r = menu(Some(&list), Direction::Render, None);
        assert_eq!(r.choices.len(), 2, "only render devices");
    }

    #[test]
    fn stored_device_missing_is_flagged_only_after_listing() {
        let id = DeviceId::new("gone".into());
        let m = menu(Some(&[]), Direction::Capture, Some(&id));
        assert!(m.missing);
        assert_eq!(m.choices[m.selected].label, MISSING);
        assert_eq!(m.choices[m.selected].id.as_ref(), Some(&id));
        let m = menu(None, Direction::Capture, Some(&id));
        assert!(!m.missing, "not listed yet: no claim");
        assert_eq!(m.selected, 1);
    }

    /// T015-B: the Windows texts are unchanged; the macOS variants name the system default
    /// and System Settings, never Windows; this build picks by target.
    #[test]
    fn texts_per_platform() {
        assert_eq!(FOLLOW_DEFAULT_WINDOWS, "Windows varsayılanı (önerilen)");
        for t in [FOLLOW_DEFAULT_MAC, MISSING_WARNING_MAC, NO_MIC_MAC] {
            assert!(!t.contains("Windows"), "{t}");
        }
        assert!(MISSING_WARNING_MAC.contains("Sistem varsayılanı"));
        assert!(NO_MIC_MAC.contains("Sistem Ayarları"));
        let mac = cfg!(target_os = "macos");
        assert_eq!(FOLLOW_DEFAULT == FOLLOW_DEFAULT_MAC, mac);
        assert_eq!(MISSING_WARNING == MISSING_WARNING_MAC, mac);
        assert_eq!(none_found(Direction::Capture) == NO_MIC_MAC, mac);
        assert_eq!(none_found(Direction::Capture) == NO_MIC_WINDOWS, !mac);
    }

    #[test]
    fn debug_hides_names_and_ids() {
        let list = [dev("SECRET-ID", "Gizli Ad", Direction::Capture, false)];
        let m = menu(Some(&list), Direction::Capture, None);
        let d = format!("{m:?}");
        assert!(!d.contains("SECRET") && !d.contains("Gizli"), "{d}");
    }
}
