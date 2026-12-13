//! Hotkey assignment (PTT, mute, deafen) at runtime.
//!
//! State machine: "Tuş ata" → waiting for one key or mouse button inside the SefaVoice window
//! (Escape cancels, [`ASSIGN_TIMEOUT`] gives up) → validated → written into the settings
//! (`sv_core::settings::VoiceSettings`) → the app re-registers the bindings on the platform
//! thread (`PlatformProxy::set_bindings`, held keys are released) and saves the file.
//!
//! - Keys are captured from egui's **logical** key name (`egui::Key::name()`), mapped to a
//!   Windows virtual-key code here. Only layout-independent keys are accepted (letters,
//!   digits, F1–F24, navigation, modifiers by side, Caps/Scroll/Num Lock); punctuation keys are
//!   refused because their virtual-key code depends on the keyboard layout (Turkish Q/F vs US).
//! - Mouse: middle and the two side buttons. Left/right click are refused (the window itself
//!   is clicked with them).
//! - One key serves one slot: assigning a key that another slot uses moves it (and says so).
//! - Key codes are shown in the window only, never logged; `Debug` prints no key code.

use std::time::{Duration, Instant};

use sv_core::settings::{Hotkey, VoiceSettings};
use sv_platform::settings_store::hotkey_is_valid;

/// Waiting for a key gives up after this long.
pub const ASSIGN_TIMEOUT: Duration = Duration::from_secs(10);

/// A hotkey slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySlot {
    /// Push-to-talk.
    Ptt,
    /// Mute toggle.
    Mute,
    /// Deafen toggle.
    Deafen,
}

impl KeySlot {
    /// Slot name in the window.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ptt => "Bas-konuş tuşu",
            Self::Mute => "Mikrofonu kapat/aç kısayolu",
            Self::Deafen => "Sesi kapat/aç (sağırlaştır) kısayolu",
        }
    }

    fn get(self, v: &VoiceSettings) -> Option<Hotkey> {
        match self {
            Self::Ptt => v.ptt_key,
            Self::Mute => v.mute_key,
            Self::Deafen => v.deafen_key,
        }
    }

    fn set(self, v: &mut VoiceSettings, k: Option<Hotkey>) {
        match self {
            Self::Ptt => v.ptt_key = k,
            Self::Mute => v.mute_key = k,
            Self::Deafen => v.deafen_key = k,
        }
    }
}

const SLOTS: [KeySlot; 3] = [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen];

/// One input while waiting.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AssignInput<'a> {
    /// A key went down (egui logical key name).
    Key(&'a str),
    /// A mouse button went down (1 = left … 5 = second side button).
    Mouse(u8),
}

impl core::fmt::Debug for AssignInput<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Key(_) => "Key([REDACTED])",
            Self::Mouse(_) => "Mouse([REDACTED])",
        })
    }
}

/// Result of feeding an input.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AssignOutcome {
    /// Not waiting / input ignored.
    Idle,
    /// Assigned (still to be applied with [`apply`]).
    Assigned {
        /// Slot.
        slot: KeySlot,
        /// Key.
        key: Hotkey,
    },
    /// Cancelled with Escape.
    Cancelled,
    /// Refused; keep waiting. Text explains why.
    Refused(&'static str),
    /// Nothing pressed in time.
    TimedOut,
}

impl core::fmt::Debug for AssignOutcome {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Idle => f.write_str("Idle"),
            Self::Assigned { slot, .. } => f
                .debug_struct("Assigned")
                .field("slot", slot)
                .finish_non_exhaustive(),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Refused(t) => f.debug_tuple("Refused").field(t).finish(),
            Self::TimedOut => f.write_str("TimedOut"),
        }
    }
}

/// Refusal texts.
pub const REFUSE_LEFT_RIGHT: &str =
    "Sol ve sağ fare tuşu atanamaz. Orta tuş ya da yan tuşlardan birini deneyin.";
/// Layout-dependent or unknown key.
pub const REFUSE_KEY: &str =
    "Bu tuş atanamaz. Bir harf, rakam, F tuşu, Ctrl/Shift/Alt ya da fare yan tuşu deneyin.";
/// Windows key.
pub const REFUSE_WIN: &str = "Windows tuşu atanamaz.";

/// Waiting state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyAssign {
    waiting: Option<(KeySlot, Instant)>,
}

impl KeyAssign {
    /// "Tuş ata" for `slot` (replaces another wait).
    pub fn start(&mut self, slot: KeySlot, now: Instant) {
        self.waiting = Some((slot, now));
    }

    /// The slot waiting for a key.
    pub fn waiting(&self) -> Option<KeySlot> {
        self.waiting.map(|(s, _)| s)
    }

    /// Cancel button.
    pub fn cancel(&mut self) {
        self.waiting = None;
    }

    /// Timeout check (call every frame while waiting).
    pub fn tick(&mut self, now: Instant) -> AssignOutcome {
        match self.waiting {
            Some((_, t)) if now.saturating_duration_since(t) >= ASSIGN_TIMEOUT => {
                self.waiting = None;
                AssignOutcome::TimedOut
            }
            _ => AssignOutcome::Idle,
        }
    }

    /// Feeds one input.
    pub fn input(&mut self, i: AssignInput<'_>) -> AssignOutcome {
        let Some((slot, _)) = self.waiting else {
            return AssignOutcome::Idle;
        };
        let key = match i {
            AssignInput::Key("Escape") => {
                self.waiting = None;
                return AssignOutcome::Cancelled;
            }
            AssignInput::Key("SuperLeft" | "SuperRight") => {
                return AssignOutcome::Refused(REFUSE_WIN);
            }
            AssignInput::Key(name) => match vk_from_key_name(name) {
                Some(vk) => Hotkey::Keyboard(vk),
                None => return AssignOutcome::Refused(REFUSE_KEY),
            },
            AssignInput::Mouse(1 | 2) => return AssignOutcome::Refused(REFUSE_LEFT_RIGHT),
            AssignInput::Mouse(b) => Hotkey::Mouse(b),
        };
        if !hotkey_is_valid(key) {
            return AssignOutcome::Refused(REFUSE_KEY);
        }
        self.waiting = None;
        AssignOutcome::Assigned { slot, key }
    }
}

/// Note shown when the key was taken from another slot.
pub const MOVED_FROM_OTHER: &str = "Bu tuş başka bir kısayolda kullanılıyordu; oradan kaldırıldı.";

/// Writes an assignment into the settings. A key used by another slot is removed there
/// (`Some(note)`). Mirrors `settings_store::sanitize_hotkeys` (one key, one slot).
pub fn apply(v: &mut VoiceSettings, slot: KeySlot, key: Hotkey) -> Option<&'static str> {
    let mut moved = false;
    for other in SLOTS {
        if other != slot && other.get(v) == Some(key) {
            other.set(v, None);
            moved = true;
        }
    }
    slot.set(v, Some(key));
    moved.then_some(MOVED_FROM_OTHER)
}

/// Removes a key. Removing the PTT key also turns PTT mode off (PTT without a key would keep
/// the microphone closed; the session gets the open-microphone default).
pub fn clear(v: &mut VoiceSettings, slot: KeySlot) {
    slot.set(v, None);
    if slot == KeySlot::Ptt {
        v.ptt.enabled = false;
    }
}

/// PTT on needs a key first.
pub const PTT_NEEDS_KEY: &str = "Önce bir bas-konuş tuşu atayın.";

/// PTT on/off switch.
pub fn set_ptt_enabled(v: &mut VoiceSettings, on: bool) -> Result<(), &'static str> {
    if on && v.ptt_key.is_none() {
        return Err(PTT_NEEDS_KEY);
    }
    v.ptt.enabled = on;
    Ok(())
}

/// Current key of a slot.
pub fn key_of(v: &VoiceSettings, slot: KeySlot) -> Option<Hotkey> {
    slot.get(v)
}

/// egui logical key name → Windows virtual-key code (layout-independent keys only).
pub fn vk_from_key_name(name: &str) -> Option<u16> {
    let b = name.as_bytes();
    // Single letter or digit.
    if let [c] = b {
        return match c {
            b'A'..=b'Z' | b'0'..=b'9' => Some(u16::from(*c)),
            _ => None,
        };
    }
    if let Some(n) = name.strip_prefix('F').and_then(|r| r.parse::<u16>().ok()) {
        // "F" followed by digits only (parse rejects signs/spaces).
        return (1..=24)
            .contains(&n)
            .then(|| 0x70 + n - 1)
            .filter(|_| name[1..].bytes().all(|c| c.is_ascii_digit()));
    }
    let vk = match name {
        "Space" => 0x20,
        "Tab" => 0x09,
        "Enter" => 0x0D,
        "Backspace" => 0x08,
        "Insert" => 0x2D,
        "Delete" => 0x2E,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        "Left" => 0x25,
        "Up" => 0x26,
        "Right" => 0x27,
        "Down" => 0x28,
        "ShiftLeft" => 0xA0,
        "ShiftRight" => 0xA1,
        "ControlLeft" => 0xA2,
        "ControlRight" => 0xA3,
        "AltLeft" => 0xA4,
        "AltRight" => 0xA5,
        "CapsLock" => 0x14,
        "NumLock" => 0x90,
        "ScrollLock" => 0x91,
        _ => return None,
    };
    Some(vk)
}

/// Display name of a key (window only; never logged).
pub fn hotkey_label(k: Hotkey) -> String {
    match k {
        Hotkey::Mouse(3) => "Fare orta tuşu".to_owned(),
        Hotkey::Mouse(4) => "Fare yan tuşu 1 (geri)".to_owned(),
        Hotkey::Mouse(5) => "Fare yan tuşu 2 (ileri)".to_owned(),
        Hotkey::Mouse(n) => format!("Fare tuşu {n}"),
        Hotkey::Keyboard(vk) => match vk {
            0x30..=0x39 | 0x41..=0x5A => char::from(u8::try_from(vk).unwrap_or(b'?')).to_string(),
            0x70..=0x87 => format!("F{}", vk - 0x6F),
            0x20 => "Boşluk".to_owned(),
            0x09 => "Tab".to_owned(),
            0x0D => "Enter".to_owned(),
            0x08 => "Geri silme".to_owned(),
            0x2D => "Insert".to_owned(),
            0x2E => "Delete".to_owned(),
            0x24 => "Home".to_owned(),
            0x23 => "End".to_owned(),
            0x21 => "Page Up".to_owned(),
            0x22 => "Page Down".to_owned(),
            0x25 => "Sol ok".to_owned(),
            0x26 => "Yukarı ok".to_owned(),
            0x27 => "Sağ ok".to_owned(),
            0x28 => "Aşağı ok".to_owned(),
            0x10 => "Shift".to_owned(),
            0x11 => "Ctrl".to_owned(),
            0x12 => "Alt".to_owned(),
            0xA0 => "Sol Shift".to_owned(),
            0xA1 => "Sağ Shift".to_owned(),
            0xA2 => "Sol Ctrl".to_owned(),
            0xA3 => "Sağ Ctrl".to_owned(),
            0xA4 => "Sol Alt".to_owned(),
            0xA5 => "Sağ Alt (AltGr)".to_owned(),
            0x14 => "Caps Lock".to_owned(),
            0x90 => "Num Lock".to_owned(),
            0x91 => "Scroll Lock".to_owned(),
            other => format!("Tuş 0x{other:02X}"),
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_platform::settings_store::sanitize_hotkeys;

    #[test]
    fn assignment_state_machine() {
        let t0 = Instant::now();
        let mut a = KeyAssign::default();
        assert_eq!(
            a.input(AssignInput::Key("A")),
            AssignOutcome::Idle,
            "not waiting"
        );
        a.start(KeySlot::Ptt, t0);
        assert_eq!(a.waiting(), Some(KeySlot::Ptt));
        assert_eq!(
            a.input(AssignInput::Mouse(1)),
            AssignOutcome::Refused(REFUSE_LEFT_RIGHT)
        );
        assert_eq!(
            a.input(AssignInput::Key("Comma")),
            AssignOutcome::Refused(REFUSE_KEY)
        );
        assert_eq!(
            a.input(AssignInput::Key("SuperLeft")),
            AssignOutcome::Refused(REFUSE_WIN)
        );
        assert_eq!(a.waiting(), Some(KeySlot::Ptt), "refusal keeps waiting");
        assert_eq!(
            a.input(AssignInput::Mouse(4)),
            AssignOutcome::Assigned {
                slot: KeySlot::Ptt,
                key: Hotkey::Mouse(4)
            }
        );
        assert_eq!(a.waiting(), None);
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Key("Escape")),
            AssignOutcome::Cancelled
        );
        assert_eq!(a.waiting(), None, "Escape ends the wait");
        a.start(KeySlot::Deafen, t0);
        assert_eq!(a.tick(t0 + ASSIGN_TIMEOUT / 2), AssignOutcome::Idle);
        assert_eq!(a.tick(t0 + ASSIGN_TIMEOUT), AssignOutcome::TimedOut);
        assert_eq!(a.waiting(), None);
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Key("F13")),
            AssignOutcome::Assigned {
                slot: KeySlot::Mute,
                key: Hotkey::Keyboard(0x7C)
            }
        );
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Mouse(6)),
            AssignOutcome::Refused(REFUSE_KEY),
            "outside the valid mouse range"
        );
    }

    #[test]
    fn one_key_one_slot_and_consistent_with_the_store_rule() {
        let mut v = VoiceSettings::default();
        assert_eq!(apply(&mut v, KeySlot::Ptt, Hotkey::Mouse(4)), None);
        assert_eq!(apply(&mut v, KeySlot::Mute, Hotkey::Keyboard(0x7B)), None);
        assert_eq!(
            apply(&mut v, KeySlot::Deafen, Hotkey::Mouse(4)),
            Some(MOVED_FROM_OTHER)
        );
        assert_eq!(v.ptt_key, None);
        assert_eq!(v.deafen_key, Some(Hotkey::Mouse(4)));
        assert_eq!(v.mute_key, Some(Hotkey::Keyboard(0x7B)));
        // The settings store would not change anything (no duplicates left).
        let mut s = sv_core::settings::Settings {
            voice: v.clone(),
            ..Default::default()
        };
        assert!(!sanitize_hotkeys(&mut s));
    }

    #[test]
    fn ptt_needs_a_key_and_clearing_the_key_turns_ptt_off() {
        let mut v = VoiceSettings::default();
        assert_eq!(set_ptt_enabled(&mut v, true), Err(PTT_NEEDS_KEY));
        assert!(!v.ptt.enabled);
        apply(&mut v, KeySlot::Ptt, Hotkey::Keyboard(0x41));
        assert_eq!(set_ptt_enabled(&mut v, true), Ok(()));
        assert!(v.ptt.enabled);
        clear(&mut v, KeySlot::Mute);
        assert!(v.ptt.enabled, "other slot");
        clear(&mut v, KeySlot::Ptt);
        assert!(!v.ptt.enabled);
        assert_eq!(key_of(&v, KeySlot::Ptt), None);
        assert_eq!(set_ptt_enabled(&mut v, false), Ok(()));
    }

    #[test]
    fn key_name_mapping() {
        assert_eq!(vk_from_key_name("A"), Some(0x41));
        assert_eq!(vk_from_key_name("Z"), Some(0x5A));
        assert_eq!(vk_from_key_name("0"), Some(0x30));
        assert_eq!(vk_from_key_name("F1"), Some(0x70));
        assert_eq!(vk_from_key_name("F24"), Some(0x87));
        assert_eq!(vk_from_key_name("F25"), None);
        assert_eq!(vk_from_key_name("F0"), None);
        assert_eq!(vk_from_key_name("F+1"), None);
        assert_eq!(vk_from_key_name("ShiftLeft"), Some(0xA0));
        assert_eq!(vk_from_key_name("AltRight"), Some(0xA5));
        assert_eq!(vk_from_key_name("CapsLock"), Some(0x14));
        for refused in [
            "Comma", "Period", "Minus", "Backtick", "Quote", "a", "", "Escape",
        ] {
            assert_eq!(vk_from_key_name(refused), None, "{refused}");
        }
        // Every accepted key is valid for the settings store and has a readable label.
        let names = [
            "A",
            "M",
            "9",
            "F1",
            "F12",
            "F24",
            "Space",
            "Tab",
            "Enter",
            "Backspace",
            "Insert",
            "Delete",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "Left",
            "Up",
            "Right",
            "Down",
            "ShiftLeft",
            "ShiftRight",
            "ControlLeft",
            "ControlRight",
            "AltLeft",
            "AltRight",
            "CapsLock",
            "NumLock",
            "ScrollLock",
        ];
        for n in names {
            let vk = vk_from_key_name(n).unwrap();
            assert!(hotkey_is_valid(Hotkey::Keyboard(vk)), "{n}");
            assert!(
                !hotkey_label(Hotkey::Keyboard(vk)).starts_with("Tuş 0x"),
                "{n}"
            );
        }
        assert_eq!(hotkey_label(Hotkey::Keyboard(0x70)), "F1");
        assert_eq!(hotkey_label(Hotkey::Keyboard(0x41)), "A");
        assert_eq!(hotkey_label(Hotkey::Mouse(4)), "Fare yan tuşu 1 (geri)");
    }

    #[test]
    fn debug_has_no_key_code() {
        let d = format!(
            "{:?} {:?}",
            AssignInput::Key("F7"),
            AssignOutcome::Assigned {
                slot: KeySlot::Ptt,
                key: Hotkey::Keyboard(0x76)
            }
        );
        assert!(
            !d.contains("F7") && !d.contains("118") && !d.contains("76"),
            "{d}"
        );
    }
}
