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
//! - T018 (macOS trial): the stored code stays the Windows virtual key; the Mac event tap
//!   translates it with `sv_platform::mac_tap::mac_key`. Keys a Mac does not have or that lock
//!   (Insert, F21–F24, Caps/Num/Scroll Lock) are refused with a text saying why, Command takes
//!   the place of the Windows key, and Alt is named Option ([`hotkey_label`]).

use std::time::{Duration, Instant};

use sv_core::settings::{Hotkey, VoiceSettings};
use sv_platform::mac_tap::{MacKeyRefusal, binding_usable, mac_key};
use sv_platform::settings_store::hotkey_is_valid;

use super::caps::{Caps, pick};
use super::i18n::{
    KEY_BACKSPACE, KEY_DOWN, KEY_LALT, KEY_LCTRL, KEY_LEFT, KEY_LOPTION, KEY_LSHIFT,
    KEY_MOUSE_MIDDLE, KEY_MOUSE_N, KEY_MOUSE_SIDE1, KEY_MOUSE_SIDE2, KEY_NOT_ON_MAC, KEY_OTHER,
    KEY_RALT, KEY_RCTRL, KEY_RIGHT, KEY_ROPTION, KEY_RSHIFT, KEY_SPACE, KEY_UP, Lang,
    MOVED_FROM_OTHER, PTT_NEEDS_KEY, REFUSE_CMD, REFUSE_KEY, REFUSE_KEY_MAC, REFUSE_LEFT_RIGHT,
    REFUSE_MAC_LOCK, REFUSE_MAC_MISSING, REFUSE_WIN, SLOT_DEAFEN, SLOT_MUTE, SLOT_PTT, Text, fill,
};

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
    pub const fn label(self) -> Text {
        match self {
            Self::Ptt => SLOT_PTT,
            Self::Mute => SLOT_MUTE,
            Self::Deafen => SLOT_DEAFEN,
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
    Refused(Text),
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

    /// Feeds one input. `c`: the build (T018: the Mac refuses keys its keyboard does not have
    /// or that lock, with Mac wording).
    pub fn input(&mut self, i: AssignInput<'_>, c: Caps) -> AssignOutcome {
        let Some((slot, _)) = self.waiting else {
            return AssignOutcome::Idle;
        };
        let refuse_key = pick(c, REFUSE_KEY, REFUSE_KEY_MAC);
        let key = match i {
            AssignInput::Key("Escape") => {
                self.waiting = None;
                return AssignOutcome::Cancelled;
            }
            AssignInput::Key("SuperLeft" | "SuperRight") => {
                return AssignOutcome::Refused(pick(c, REFUSE_WIN, REFUSE_CMD));
            }
            AssignInput::Key(name) => match vk_from_key_name(name) {
                Some(vk) => Hotkey::Keyboard(vk),
                None => return AssignOutcome::Refused(refuse_key),
            },
            AssignInput::Mouse(1 | 2) => return AssignOutcome::Refused(REFUSE_LEFT_RIGHT),
            AssignInput::Mouse(b) => Hotkey::Mouse(b),
        };
        if !hotkey_is_valid(key) {
            return AssignOutcome::Refused(refuse_key);
        }
        if let Some(t) = mac_refusal(c, key) {
            return AssignOutcome::Refused(t);
        }
        self.waiting = None;
        AssignOutcome::Assigned { slot, key }
    }
}

/// T018: why a key cannot be used by this build (`None`: usable, and always on Windows).
pub const fn mac_refusal(c: Caps, k: Hotkey) -> Option<Text> {
    if !c.mac_input {
        return None;
    }
    match k {
        Hotkey::Keyboard(vk) => match mac_key(vk) {
            Ok(_) => None,
            Err(MacKeyRefusal::Locking) => Some(REFUSE_MAC_LOCK),
            Err(MacKeyRefusal::NotOnMac) => Some(REFUSE_MAC_MISSING),
        },
        Hotkey::Mouse(_) if binding_usable(k) => None,
        Hotkey::Mouse(_) => Some(REFUSE_KEY_MAC),
    }
}

/// T018: note under a stored key this build cannot use (a settings file written on Windows:
/// e.g. Caps Lock or Insert on the Mac). `None` on Windows and for usable keys.
pub const fn stored_key_note(c: Caps, k: Hotkey) -> Option<Text> {
    if c.mac_input && !binding_usable(k) {
        Some(KEY_NOT_ON_MAC)
    } else {
        None
    }
}

/// T018-D5: push-to-talk's stored key cannot be used by this build (macOS trial: a key from
/// a Windows settings file the Mac does not have or that locks). Always `false` on Windows and
/// without a key.
pub const fn ptt_key_unusable(c: Caps, ptt_key: Option<Hotkey>) -> bool {
    match ptt_key {
        Some(k) => stored_key_note(c, k).is_some(),
        None => false,
    }
}

/// Writes an assignment into the settings. A key used by another slot is removed there
/// (`Some(note)`). Mirrors `settings_store::sanitize_hotkeys` (one key, one slot).
pub fn apply(v: &mut VoiceSettings, slot: KeySlot, key: Hotkey) -> Option<Text> {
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

/// PTT on/off switch.
pub fn set_ptt_enabled(v: &mut VoiceSettings, on: bool) -> Result<(), Text> {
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

/// Display name of a key in `lang` (window only; never logged). Names that are the same in
/// both languages (letters, digits, F keys, Tab, Enter, Ctrl …) are written here as they are.
/// T018: on the Mac (`c.mac_input`) Alt is named Option.
pub fn hotkey_label(k: Hotkey, lang: Lang, c: Caps) -> String {
    let l = |t: Text| t.get(lang).to_owned();
    match k {
        Hotkey::Mouse(3) => l(KEY_MOUSE_MIDDLE),
        Hotkey::Mouse(4) => l(KEY_MOUSE_SIDE1),
        Hotkey::Mouse(5) => l(KEY_MOUSE_SIDE2),
        Hotkey::Mouse(n) => fill(KEY_MOUSE_N.get(lang), &[("n", &n.to_string())]),
        Hotkey::Keyboard(vk) => match vk {
            0x30..=0x39 | 0x41..=0x5A => char::from(u8::try_from(vk).unwrap_or(b'?')).to_string(),
            0x70..=0x87 => format!("F{}", vk - 0x6F),
            0x20 => l(KEY_SPACE),
            0x09 => "Tab".to_owned(),
            0x0D => "Enter".to_owned(),
            0x08 => l(KEY_BACKSPACE),
            0x2D => "Insert".to_owned(),
            0x2E => "Delete".to_owned(),
            0x24 => "Home".to_owned(),
            0x23 => "End".to_owned(),
            0x21 => "Page Up".to_owned(),
            0x22 => "Page Down".to_owned(),
            0x25 => l(KEY_LEFT),
            0x26 => l(KEY_UP),
            0x27 => l(KEY_RIGHT),
            0x28 => l(KEY_DOWN),
            0x10 => "Shift".to_owned(),
            0x11 => "Ctrl".to_owned(),
            0x12 if c.mac_input => "Option".to_owned(),
            0x12 => "Alt".to_owned(),
            0xA0 => l(KEY_LSHIFT),
            0xA1 => l(KEY_RSHIFT),
            0xA2 => l(KEY_LCTRL),
            0xA3 => l(KEY_RCTRL),
            0xA4 => l(pick(c, KEY_LALT, KEY_LOPTION)),
            0xA5 => l(pick(c, KEY_RALT, KEY_ROPTION)),
            0x14 => "Caps Lock".to_owned(),
            0x90 => "Num Lock".to_owned(),
            0x91 => "Scroll Lock".to_owned(),
            other => fill(KEY_OTHER.get(lang), &[("code", &format!("{other:02X}"))]),
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::vm::caps::{MAC_TRIAL, WINDOWS};
    use sv_platform::settings_store::sanitize_hotkeys;

    #[test]
    fn assignment_state_machine() {
        let t0 = Instant::now();
        let mut a = KeyAssign::default();
        assert_eq!(
            a.input(AssignInput::Key("A"), WINDOWS),
            AssignOutcome::Idle,
            "not waiting"
        );
        a.start(KeySlot::Ptt, t0);
        assert_eq!(a.waiting(), Some(KeySlot::Ptt));
        assert_eq!(
            a.input(AssignInput::Mouse(1), WINDOWS),
            AssignOutcome::Refused(REFUSE_LEFT_RIGHT)
        );
        assert_eq!(
            a.input(AssignInput::Key("Comma"), WINDOWS),
            AssignOutcome::Refused(REFUSE_KEY)
        );
        assert_eq!(
            a.input(AssignInput::Key("SuperLeft"), WINDOWS),
            AssignOutcome::Refused(REFUSE_WIN)
        );
        assert_eq!(a.waiting(), Some(KeySlot::Ptt), "refusal keeps waiting");
        assert_eq!(
            a.input(AssignInput::Mouse(4), WINDOWS),
            AssignOutcome::Assigned {
                slot: KeySlot::Ptt,
                key: Hotkey::Mouse(4)
            }
        );
        assert_eq!(a.waiting(), None);
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Key("Escape"), WINDOWS),
            AssignOutcome::Cancelled
        );
        assert_eq!(a.waiting(), None, "Escape ends the wait");
        a.start(KeySlot::Deafen, t0);
        assert_eq!(a.tick(t0 + ASSIGN_TIMEOUT / 2), AssignOutcome::Idle);
        assert_eq!(a.tick(t0 + ASSIGN_TIMEOUT), AssignOutcome::TimedOut);
        assert_eq!(a.waiting(), None);
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Key("F13"), WINDOWS),
            AssignOutcome::Assigned {
                slot: KeySlot::Mute,
                key: Hotkey::Keyboard(0x7C)
            }
        );
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Mouse(6), WINDOWS),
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
                !hotkey_label(Hotkey::Keyboard(vk), Lang::Tr, WINDOWS).starts_with("Tuş 0x"),
                "{n}"
            );
            assert!(
                !hotkey_label(Hotkey::Keyboard(vk), Lang::En, WINDOWS).starts_with("Key 0x"),
                "{n}"
            );
        }
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0x70), Lang::Tr, WINDOWS),
            "F1"
        );
        assert_eq!(hotkey_label(Hotkey::Keyboard(0x41), Lang::Tr, WINDOWS), "A");
        assert_eq!(
            hotkey_label(Hotkey::Mouse(4), Lang::Tr, WINDOWS),
            "Fare yan tuşu 1 (geri)"
        );
        // T019: English names; formatted names keep their number.
        assert_eq!(
            hotkey_label(Hotkey::Mouse(4), Lang::En, WINDOWS),
            "Mouse side button 1 (back)"
        );
        assert_eq!(
            hotkey_label(Hotkey::Mouse(7), Lang::Tr, WINDOWS),
            "Fare tuşu 7"
        );
        assert_eq!(
            hotkey_label(Hotkey::Mouse(7), Lang::En, WINDOWS),
            "Mouse button 7"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0x07), Lang::Tr, WINDOWS),
            "Tuş 0x07"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0xFE), Lang::En, WINDOWS),
            "Key 0xFE"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0x20), Lang::En, WINDOWS),
            "Space"
        );
    }

    /// T018: on the Mac the keys it does not have or that lock are refused with their reason,
    /// Command replaces the Windows key, Alt is named Option; Windows is unchanged.
    #[test]
    fn mac_refuses_keys_it_cannot_use() {
        let t0 = Instant::now();
        let mut a = KeyAssign::default();
        for (name, why) in [
            ("CapsLock", REFUSE_MAC_LOCK),
            ("NumLock", REFUSE_MAC_LOCK),
            ("ScrollLock", REFUSE_MAC_LOCK),
            ("Insert", REFUSE_MAC_MISSING),
            ("F21", REFUSE_MAC_MISSING),
            ("F24", REFUSE_MAC_MISSING),
            ("SuperLeft", REFUSE_CMD),
            ("Comma", REFUSE_KEY_MAC),
        ] {
            a.start(KeySlot::Ptt, t0);
            assert_eq!(
                a.input(AssignInput::Key(name), MAC_TRIAL),
                AssignOutcome::Refused(why),
                "{name}"
            );
            assert_eq!(a.waiting(), Some(KeySlot::Ptt), "refusal keeps waiting");
        }
        // The same keys are accepted on Windows (unchanged), except the Windows key.
        for name in ["CapsLock", "Insert", "F21"] {
            a.start(KeySlot::Ptt, t0);
            assert!(
                matches!(
                    a.input(AssignInput::Key(name), WINDOWS),
                    AssignOutcome::Assigned { .. }
                ),
                "{name}"
            );
        }
        a.start(KeySlot::Ptt, t0);
        assert_eq!(
            a.input(AssignInput::Key("SuperLeft"), WINDOWS),
            AssignOutcome::Refused(REFUSE_WIN)
        );
        // Every key the Mac accepts maps to a Mac key; every refused one has a reason.
        for name in [
            "A",
            "9",
            "F13",
            "F20",
            "Space",
            "Delete",
            "AltRight",
            "ShiftLeft",
            "PageDown",
        ] {
            a.start(KeySlot::Mute, t0);
            assert!(
                matches!(
                    a.input(AssignInput::Key(name), MAC_TRIAL),
                    AssignOutcome::Assigned { .. }
                ),
                "{name}"
            );
        }
        a.start(KeySlot::Mute, t0);
        assert_eq!(
            a.input(AssignInput::Mouse(4), MAC_TRIAL),
            AssignOutcome::Assigned {
                slot: KeySlot::Mute,
                key: Hotkey::Mouse(4)
            }
        );
        assert_eq!(mac_refusal(WINDOWS, Hotkey::Keyboard(0x14)), None);
        assert_eq!(
            mac_refusal(MAC_TRIAL, Hotkey::Mouse(9)),
            Some(REFUSE_KEY_MAC)
        );
        assert_eq!(mac_refusal(MAC_TRIAL, Hotkey::Mouse(5)), None);
        // A key stored on Windows that the Mac cannot use gets a note under it.
        assert_eq!(
            stored_key_note(MAC_TRIAL, Hotkey::Keyboard(0x14)),
            Some(KEY_NOT_ON_MAC)
        );
        assert_eq!(stored_key_note(MAC_TRIAL, Hotkey::Keyboard(0x41)), None);
        assert_eq!(stored_key_note(WINDOWS, Hotkey::Keyboard(0x14)), None);
        // T018-D5: the PTT banner input follows the same rule (Windows never).
        for k in [
            Hotkey::Keyboard(0x14),
            Hotkey::Keyboard(0x2D),
            Hotkey::Mouse(9),
        ] {
            assert!(ptt_key_unusable(MAC_TRIAL, Some(k)), "{k:?}");
            assert!(!ptt_key_unusable(WINDOWS, Some(k)), "{k:?}");
        }
        for k in [
            Hotkey::Keyboard(0x41),
            Hotkey::Keyboard(0x12),
            Hotkey::Mouse(4),
        ] {
            assert!(!ptt_key_unusable(MAC_TRIAL, Some(k)), "{k:?}");
        }
        assert!(!ptt_key_unusable(MAC_TRIAL, None));
        // Mac key names.
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0xA5), Lang::Tr, MAC_TRIAL),
            "Sağ Option"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0xA4), Lang::En, MAC_TRIAL),
            "Left Option"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0x12), Lang::En, MAC_TRIAL),
            "Option"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0xA5), Lang::Tr, WINDOWS),
            "Sağ Alt (AltGr)"
        );
        assert_eq!(
            hotkey_label(Hotkey::Keyboard(0x12), Lang::En, WINDOWS),
            "Alt"
        );
        for x in [
            REFUSE_MAC_LOCK,
            REFUSE_MAC_MISSING,
            REFUSE_CMD,
            REFUSE_KEY_MAC,
            KEY_NOT_ON_MAC,
        ] {
            assert!(
                !x.tr.contains("Windows") && !x.en.contains("Windows"),
                "{x:?}"
            );
        }
        assert!(!REFUSE_KEY_MAC.en.contains("Alt"));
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
