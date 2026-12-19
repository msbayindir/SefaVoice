//! macOS trial (T018, ADR-011 addendum 2026-12-19): push-to-talk and the mute/deafen hotkeys
//! through a **listen-only** `CGEventTap` (`kCGEventTapOptionListenOnly`).
//!
//! - The tap never consumes a key: the game in front still sees it. It needs the macOS
//!   "Input Monitoring" permission, which is only **checked** ([`listen_access`]) here; the
//!   system request ([`request_listen_access`]) is made only on an explicit user action (the
//!   button in Settings → Shortcuts). Without a binding no tap exists and nothing is checked
//!   or requested; without the permission no tap is created.
//! - The stored key format does not change (`sv-core` untouched): the Windows virtual-key code
//!   of the settings file is translated by the pure table [`mac_key`]. Keys that do not exist
//!   on a Mac keyboard or lock (Caps Lock, Insert, Num/Scroll Lock, F21–F24) are refused
//!   ([`MacKeyRefusal`]).
//! - The event mask holds only the event classes the bindings need ([`tap_mask`]): no keyboard
//!   binding → no keyboard events; no mouse binding → no mouse events; a modifier binding →
//!   only "flags changed"; ordinary keys → key down/up.
//! - The callback reads only the key code, the auto-repeat field, the modifier flags and the
//!   mouse button number, compares them at once with the bound codes ([`MacMap`]) and feeds a
//!   match into the same [`InputGuard`] (→ [`crate::raw_input::KeyFilter`]) as Windows. It
//!   never reads characters (no `CGEventKeyboardGetUnicodeString`), stores nothing else,
//!   allocates nothing, takes no lock and logs nothing. Resulting events wait in a fixed array
//!   ([`EdgeBuf`]) until the run loop returns; only then does the thread hand them to the
//!   [`PlatformSink`] (hub + mailbox, which may wake the UI).
//! - Fail closed: if the system disables the tap (`TapDisabledByTimeout`/`…ByUserInput`), it is
//!   re-enabled and everything held is released ([`InputGuard::input_lost`]); a full edge
//!   buffer also releases. The PTT watchdog confirms a held key every 250 ms with
//!   `CGEventSourceKeyState`/`CGEventSourceButtonState` and releases after
//!   [`crate::message_window::WATCHDOG_MISSES`] "not down" reads (≈500 ms), exactly as on
//!   Windows.
//! - T018-O1: the thread never ignores how a run-loop slice ended ([`SliceGuard`]). If the run
//!   loop has no source left, the port or source became invalid, the tap stays disabled after
//!   being enabled again, early returns repeat, or the callback caught a panic, the thread
//!   does not spin: it releases everything, tears the tap down, leaves its loop, marks the
//!   handle lost and posts `HotkeyRegistration { ok: false }` (which wakes the UI); the bridge
//!   then drops the tap and falls back to the open microphone with a truthful banner.
//! - Threading: the thread `sv-hotkey-tap` (normal priority) creates the tap, owns its run loop
//!   source and spins its **own** `CFRunLoop` in slices of at most [`POLL`]
//!   (`CFRunLoopRunInMode`, return after a handled source), checking an atomic stop flag in
//!   between. `CFRunLoop`/`CFMachPort` never leave that thread. Rebinding = stop this thread
//!   and start a new one with the new mask (the caller does it; the sink is handed back).
//!
//! `DOĞRULANMADI` (UNVERIFIED; T018-GC on the user's M1): every macOS key code in
//! [`mac_key`] and the mouse button numbers (written from memory of the Carbon `kVK_*`
//! constants, never checked on a device); which permission the tap really asks for and whether
//! the app must be restarted after granting it; whether a rebuilt unsigned app keeps it;
//! whether `CFRunLoopRunInMode(…, true)` returns right after a mach-port source (otherwise an
//! edge waits at most [`POLL`]); whether `CGEventSourceKeyState` needs the permission or reads
//! keys while another app is in front; event delivery in full-screen games and password fields
//! (Secure Event Input).
//!
//! Everything above the `mac` module is pure and unit-tested on every OS.

use sv_core::settings::Hotkey;

use crate::message_window::PlatformEvent;
use crate::raw_input::KeyBindings;

/// Longest slice the tap thread spins its run loop before it checks the stop flag, the
/// watchdog and the sink timer.
pub const POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Why a stored key cannot be used on the Mac.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacKeyRefusal {
    /// A locking key (Caps Lock, Num Lock, Scroll Lock): it toggles a state instead of
    /// reporting press and release.
    Locking,
    /// The key does not exist on a Mac keyboard (Insert, F21–F24, Windows keys) or is not in
    /// the table.
    NotOnMac,
}

/// One physical Mac key of a binding: its macOS key code and the side-specific Windows
/// virtual key fed into the shared filter. `Debug` prints no code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MacCode {
    /// macOS virtual key code (`kVK_*`; UNVERIFIED).
    pub mac: u16,
    /// Side-specific Windows virtual key the filter understands.
    pub vk: u16,
}

impl core::fmt::Debug for MacCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("MacCode(..)")
    }
}

/// The Mac keys of one stored Windows key: one, or two for the generic Shift/Ctrl/Alt (left
/// and right; the slot is released when the last of them goes up).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MacKey {
    /// Physical keys (first always set).
    pub codes: [Option<MacCode>; 2],
}

impl core::fmt::Debug for MacKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("MacKey(..)")
    }
}

const fn one(mac: u16, vk: u16) -> MacKey {
    MacKey {
        codes: [Some(MacCode { mac, vk }), None],
    }
}

const fn two(l: (u16, u16), r: (u16, u16)) -> MacKey {
    MacKey {
        codes: [
            Some(MacCode { mac: l.0, vk: l.1 }),
            Some(MacCode { mac: r.0, vk: r.1 }),
        ],
    }
}

// macOS key codes of the modifier keys (`kVK_Shift` …; UNVERIFIED).
const MAC_LSHIFT: u16 = 0x38;
const MAC_RSHIFT: u16 = 0x3C;
const MAC_LCTRL: u16 = 0x3B;
const MAC_RCTRL: u16 = 0x3E;
const MAC_LOPTION: u16 = 0x3A;
const MAC_ROPTION: u16 = 0x3D;

/// Stored Windows virtual key → Mac key(s).
///
/// **`DOĞRULANMADI` (UNVERIFIED):** the macOS key codes are the Carbon `kVK_*` values written
/// from memory (ANSI layout positions; letters and digits are by position, which is what the
/// Windows virtual key of a letter means as well only on a US layout). They are to be checked
/// on the user's M1 (T018-GC). Accepted keys: letters, digits, F1–F20, Space, Tab, Return,
/// Escape, Backspace ("delete"), forward Delete, Home, End, Page Up/Down, arrows, Shift/Ctrl/
/// Alt(=Option) generic or by side. Refused: [`MacKeyRefusal`].
pub const fn mac_key(vk: u16) -> Result<MacKey, MacKeyRefusal> {
    let mac = match vk {
        // Letters A–Z (`kVK_ANSI_*`).
        0x41 => 0x00,
        0x42 => 0x0B,
        0x43 => 0x08,
        0x44 => 0x02,
        0x45 => 0x0E,
        0x46 => 0x03,
        0x47 => 0x05,
        0x48 => 0x04,
        0x49 => 0x22,
        0x4A => 0x26,
        0x4B => 0x28,
        0x4C => 0x25,
        0x4D => 0x2E,
        0x4E => 0x2D,
        0x4F => 0x1F,
        0x50 => 0x23,
        0x51 => 0x0C,
        0x52 => 0x0F,
        0x53 => 0x01,
        0x54 => 0x11,
        0x55 => 0x20,
        0x56 => 0x09,
        0x57 => 0x0D,
        0x58 => 0x07,
        0x59 => 0x10,
        0x5A => 0x06,
        // Digits 0–9 (top row).
        0x30 => 0x1D,
        0x31 => 0x12,
        0x32 => 0x13,
        0x33 => 0x14,
        0x34 => 0x15,
        0x35 => 0x17,
        0x36 => 0x16,
        0x37 => 0x1A,
        0x38 => 0x1C,
        0x39 => 0x19,
        // F1–F20.
        0x70 => 0x7A,
        0x71 => 0x78,
        0x72 => 0x63,
        0x73 => 0x76,
        0x74 => 0x60,
        0x75 => 0x61,
        0x76 => 0x62,
        0x77 => 0x64,
        0x78 => 0x65,
        0x79 => 0x6D,
        0x7A => 0x67,
        0x7B => 0x6F,
        0x7C => 0x69,
        0x7D => 0x6B,
        0x7E => 0x71,
        0x7F => 0x6A,
        0x80 => 0x40,
        0x81 => 0x4F,
        0x82 => 0x50,
        0x83 => 0x5A,
        // Editing and navigation.
        0x20 => 0x31, // Space
        0x09 => 0x30, // Tab
        0x0D => 0x24, // Return
        0x1B => 0x35, // Escape
        0x08 => 0x33, // Backspace = Mac "delete"
        0x2E => 0x75, // Delete = Mac "forward delete"
        0x24 => 0x73, // Home
        0x23 => 0x77, // End
        0x21 => 0x74, // Page Up
        0x22 => 0x79, // Page Down
        0x25 => 0x7B, // Left
        0x26 => 0x7E, // Up
        0x27 => 0x7C, // Right
        0x28 => 0x7D, // Down
        // Modifiers by side.
        0xA0 => MAC_LSHIFT,
        0xA1 => MAC_RSHIFT,
        0xA2 => MAC_LCTRL,
        0xA3 => MAC_RCTRL,
        0xA4 => MAC_LOPTION,
        0xA5 => MAC_ROPTION,
        // Generic modifiers: both sides.
        0x10 => return Ok(two((MAC_LSHIFT, 0xA0), (MAC_RSHIFT, 0xA1))),
        0x11 => return Ok(two((MAC_LCTRL, 0xA2), (MAC_RCTRL, 0xA3))),
        0x12 => return Ok(two((MAC_LOPTION, 0xA4), (MAC_ROPTION, 0xA5))),
        // Caps Lock, Num Lock, Scroll Lock.
        0x14 | 0x90 | 0x91 => return Err(MacKeyRefusal::Locking),
        _ => return Err(MacKeyRefusal::NotOnMac),
    };
    Ok(one(mac, vk))
}

/// Whether a stored binding can be used on the Mac (keyboard: [`mac_key`]; mouse: buttons
/// 1–5).
pub const fn binding_usable(k: Hotkey) -> bool {
    match k {
        Hotkey::Keyboard(vk) => mac_key(vk).is_ok(),
        Hotkey::Mouse(n) => mac_button(n).is_some(),
    }
}

/// Mouse button of a binding (1 = left … 5 = second side button) → the CoreGraphics button
/// number (0 = left, 1 = right, 2 = centre, 3/4 = side buttons; UNVERIFIED for the side
/// buttons).
pub const fn mac_button(n: u8) -> Option<u32> {
    match n {
        1..=5 => Some(n as u32 - 1),
        _ => None,
    }
}

/// Raw Input button flags (`RI_MOUSE_*`) for a CoreGraphics button number, so the shared
/// filter decodes Mac clicks exactly like Windows reports. 0 for buttons the filter does not
/// know (6 and up).
pub const fn raw_mouse_flags(cg_button: i64, down: bool) -> u16 {
    if cg_button < 0 || cg_button > 4 {
        return 0;
    }
    let down_bit = 1u16 << (cg_button as u16 * 2);
    if down { down_bit } else { down_bit << 1 }
}

// `CGEventFlags`: generic masks (from the generated bindings) and the device-dependent
// left/right bits (`NX_DEVICE*KEYMASK`, IOKit `IOLLEvent.h`; UNVERIFIED).
const FLAG_SHIFT: u64 = 0x0002_0000;
const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_ALTERNATE: u64 = 0x0008_0000;
const DEV_LCTL: u64 = 0x0000_0001;
const DEV_LSHIFT: u64 = 0x0000_0002;
const DEV_RSHIFT: u64 = 0x0000_0004;
const DEV_LCMD: u64 = 0x0000_0008;
const DEV_RCMD: u64 = 0x0000_0010;
const DEV_LALT: u64 = 0x0000_0020;
const DEV_RALT: u64 = 0x0000_0040;
const DEV_RCTL: u64 = 0x0000_2000;
const DEV_ALL: u64 =
    DEV_LCTL | DEV_LSHIFT | DEV_RSHIFT | DEV_LCMD | DEV_RCMD | DEV_LALT | DEV_RALT | DEV_RCTL;

/// The modifier group of a macOS key code: its device bit, the generic flag of the group and
/// the group's two key codes (left, right). `None`: not a modifier this decoder knows.
const fn modifier_group(mac_code: u16) -> Option<(u64, u64, [u16; 2])> {
    const SHIFT: [u16; 2] = [MAC_LSHIFT, MAC_RSHIFT];
    const CTRL: [u16; 2] = [MAC_LCTRL, MAC_RCTRL];
    const OPTION: [u16; 2] = [MAC_LOPTION, MAC_ROPTION];
    Some(match mac_code {
        MAC_LSHIFT => (DEV_LSHIFT, FLAG_SHIFT, SHIFT),
        MAC_RSHIFT => (DEV_RSHIFT, FLAG_SHIFT, SHIFT),
        MAC_LCTRL => (DEV_LCTL, FLAG_CONTROL, CTRL),
        MAC_RCTRL => (DEV_RCTL, FLAG_CONTROL, CTRL),
        MAC_LOPTION => (DEV_LALT, FLAG_ALTERNATE, OPTION),
        MAC_ROPTION => (DEV_RALT, FLAG_ALTERNATE, OPTION),
        _ => return None,
    })
}

/// Modifier decoder for a "flags changed" event of a bound modifier key: is **that** key down
/// now? The side-specific device bit decides. If the event carries no device bit at all (some
/// keyboards, injected events) only the generic mask is known: the key then reads "down" for
/// as long as **either** side of its modifier is held, so the release of one side while the
/// other is held is not seen here. [`decode`] closes that gap: once the generic flag clears,
/// it releases **every** bound key of the modifier ([`TapInput::KeyboardRelease`]) instead of
/// only the key of the event. `None`: not a modifier key this decoder knows.
pub const fn modifier_down(mac_code: u16, flags: u64) -> Option<bool> {
    let Some((dev, generic, _)) = modifier_group(mac_code) else {
        return None;
    };
    Some(if flags & DEV_ALL == 0 {
        flags & generic != 0
    } else {
        flags & dev != 0
    })
}

const fn is_modifier(mac_code: u16) -> bool {
    modifier_down(mac_code, 0).is_some()
}

// `CGEventType` values (from the generated bindings).
/// `kCGEventLeftMouseDown`.
pub const EV_LEFT_DOWN: u32 = 1;
/// `kCGEventLeftMouseUp`.
pub const EV_LEFT_UP: u32 = 2;
/// `kCGEventRightMouseDown`.
pub const EV_RIGHT_DOWN: u32 = 3;
/// `kCGEventRightMouseUp`.
pub const EV_RIGHT_UP: u32 = 4;
/// `kCGEventKeyDown`.
pub const EV_KEY_DOWN: u32 = 10;
/// `kCGEventKeyUp`.
pub const EV_KEY_UP: u32 = 11;
/// `kCGEventFlagsChanged`.
pub const EV_FLAGS_CHANGED: u32 = 12;
/// `kCGEventOtherMouseDown`.
pub const EV_OTHER_DOWN: u32 = 25;
/// `kCGEventOtherMouseUp`.
pub const EV_OTHER_UP: u32 = 26;

const fn bit(ev: u32) -> u64 {
    1u64 << ev
}

/// Event mask a tap for these bindings needs (`CGEventMaskBit` of each class). `None`: no
/// usable binding — then **no tap is created** (and no permission is checked or requested).
pub fn tap_mask(b: &KeyBindings) -> Option<u64> {
    let mut mask = 0u64;
    for k in [b.ptt, b.mute, b.deafen].into_iter().flatten() {
        match k {
            Hotkey::Keyboard(vk) => {
                if let Ok(m) = mac_key(vk) {
                    for c in m.codes.into_iter().flatten() {
                        mask |= if is_modifier(c.mac) {
                            bit(EV_FLAGS_CHANGED)
                        } else {
                            bit(EV_KEY_DOWN) | bit(EV_KEY_UP)
                        };
                    }
                }
            }
            Hotkey::Mouse(n) => {
                mask |= match mac_button(n) {
                    Some(0) => bit(EV_LEFT_DOWN) | bit(EV_LEFT_UP),
                    Some(1) => bit(EV_RIGHT_DOWN) | bit(EV_RIGHT_UP),
                    Some(_) => bit(EV_OTHER_DOWN) | bit(EV_OTHER_UP),
                    None => 0,
                };
            }
        }
    }
    (mask != 0).then_some(mask)
}

/// Maximum Mac keys of all bindings (three slots, two keys each for a generic modifier).
const MAX_CODES: usize = 6;

/// How the watchdog reads the physical state of the PTT binding.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// No usable PTT binding (a held PTT is released at once).
    None,
    /// Keyboard: down if any of these macOS key codes reads down.
    Keys([Option<u16>; 2]),
    /// Mouse: CoreGraphics button number.
    Button(u32),
}

impl core::fmt::Debug for Probe {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Keys(_) => "Keys(..)",
            Self::Button(_) => "Button(..)",
        })
    }
}

/// The bound Mac key codes (only these are ever compared; built once per tap). `Debug`
/// prints no code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MacMap {
    codes: [Option<MacCode>; MAX_CODES],
    ptt_probe: Probe,
}

impl core::fmt::Debug for MacMap {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MacMap")
            .field("keys", &self.codes.iter().flatten().count())
            .finish_non_exhaustive()
    }
}

impl MacMap {
    /// From the bindings (unusable keys are left out).
    pub fn new(b: &KeyBindings) -> Self {
        let mut codes = [None; MAX_CODES];
        let mut n = 0usize;
        for k in [b.ptt, b.mute, b.deafen].into_iter().flatten() {
            if let Hotkey::Keyboard(vk) = k
                && let Ok(m) = mac_key(vk)
            {
                for c in m.codes.into_iter().flatten() {
                    if let Some(slot) = codes.get_mut(n) {
                        *slot = Some(c);
                        n += 1;
                    }
                }
            }
        }
        let ptt_probe = match b.ptt {
            Some(Hotkey::Keyboard(vk)) => match mac_key(vk) {
                Ok(m) => Probe::Keys(m.codes.map(|c| c.map(|c| c.mac))),
                Err(_) => Probe::None,
            },
            Some(Hotkey::Mouse(n)) => match mac_button(n) {
                Some(b) => Probe::Button(b),
                None => Probe::None,
            },
            None => Probe::None,
        };
        Self { codes, ptt_probe }
    }

    /// Side-specific Windows virtual key of a bound macOS key code (`None`: not bound — the
    /// event is dropped without being stored).
    pub fn vk_for(&self, mac_code: u16) -> Option<u16> {
        self.codes
            .iter()
            .flatten()
            .find(|c| c.mac == mac_code)
            .map(|c| c.vk)
    }

    /// Watchdog probe of the PTT binding.
    pub const fn ptt_probe(&self) -> Probe {
        self.ptt_probe
    }
}

/// What a tap event means for the shared filter (decoded from the four fields the callback
/// reads; nothing else of the event is looked at).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TapInput {
    /// Feed `InputGuard::keyboard(vk, 0, flags)`.
    Keyboard {
        /// Side-specific Windows virtual key.
        vk: u16,
        /// `RI_KEY_BREAK` for a release, 0 for a press.
        flags: u16,
    },
    /// A modifier is fully up (its generic flag cleared): feed
    /// `InputGuard::keyboard(vk, 0, RI_KEY_BREAK)` for each bound key of it (left and right).
    /// A release of a key the filter does not hold makes no edge.
    KeyboardRelease {
        /// Side-specific Windows virtual keys of the bound keys of the modifier.
        vks: [Option<u16>; 2],
    },
    /// Feed `InputGuard::mouse(button_flags)`.
    Mouse {
        /// Raw Input button flags.
        button_flags: u16,
    },
    /// The system disabled the tap: re-enable and release everything.
    Disabled,
    /// Not a bound key / auto-repeat / unknown: dropped.
    Ignore,
}

impl core::fmt::Debug for TapInput {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Keyboard { .. } => "Keyboard(..)",
            Self::KeyboardRelease { .. } => "KeyboardRelease(..)",
            Self::Mouse { .. } => "Mouse(..)",
            Self::Disabled => "Disabled",
            Self::Ignore => "Ignore",
        })
    }
}

/// `kCGEventTapDisabledByTimeout`.
pub const EV_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
/// `kCGEventTapDisabledByUserInput`.
pub const EV_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

/// Decodes one tap event. `key_code`, `autorepeat`, `flags` and `button` are read lazily by the
/// caller only for the event types that use them (closures), so a mouse event never has its
/// key code read and vice versa. Auto-repeat produces nothing (the filter would drop it too).
pub fn decode(
    map: &MacMap,
    event_type: u32,
    key_code: impl FnOnce() -> i64,
    autorepeat: impl FnOnce() -> bool,
    flags: impl FnOnce() -> u64,
    button: impl FnOnce() -> i64,
) -> TapInput {
    const BREAK: u16 = crate::raw_input::RI_KEY_BREAK;
    match event_type {
        EV_TAP_DISABLED_BY_TIMEOUT | EV_TAP_DISABLED_BY_USER_INPUT => TapInput::Disabled,
        EV_KEY_DOWN | EV_KEY_UP => {
            let Ok(code) = u16::try_from(key_code()) else {
                return TapInput::Ignore;
            };
            let Some(vk) = map.vk_for(code) else {
                return TapInput::Ignore;
            };
            if event_type == EV_KEY_DOWN && autorepeat() {
                return TapInput::Ignore;
            }
            TapInput::Keyboard {
                vk,
                flags: if event_type == EV_KEY_UP { BREAK } else { 0 },
            }
        }
        EV_FLAGS_CHANGED => {
            let Ok(code) = u16::try_from(key_code()) else {
                return TapInput::Ignore;
            };
            let Some(vk) = map.vk_for(code) else {
                return TapInput::Ignore;
            };
            let Some((_, generic, sides)) = modifier_group(code) else {
                return TapInput::Ignore;
            };
            let f = flags();
            if f & generic == 0 {
                // The whole modifier is up: release every bound key of it, so a generic
                // binding on a keyboard without device bits (left down, right down, left up,
                // right up) is not left held.
                return TapInput::KeyboardRelease {
                    vks: [map.vk_for(sides[0]), map.vk_for(sides[1])],
                };
            }
            match modifier_down(code, f) {
                Some(down) => TapInput::Keyboard {
                    vk,
                    flags: if down { 0 } else { BREAK },
                },
                None => TapInput::Ignore,
            }
        }
        EV_LEFT_DOWN | EV_LEFT_UP => TapInput::Mouse {
            button_flags: raw_mouse_flags(0, event_type == EV_LEFT_DOWN),
        },
        EV_RIGHT_DOWN | EV_RIGHT_UP => TapInput::Mouse {
            button_flags: raw_mouse_flags(1, event_type == EV_RIGHT_DOWN),
        },
        EV_OTHER_DOWN | EV_OTHER_UP => TapInput::Mouse {
            button_flags: raw_mouse_flags(button(), event_type == EV_OTHER_DOWN),
        },
        _ => TapInput::Ignore,
    }
}

/// Capacity of [`EdgeBuf`]: far more than one run-loop slice produces (each event yields at
/// most a few edges and the loop drains after every handled source).
pub const EDGE_CAPACITY: usize = 32;

/// Fixed buffer between the callback and the thread loop: no allocation. When full, further
/// events are dropped and [`Self::take_overflow`] makes the loop release everything (fail
/// closed: a lost release edge must never keep the microphone open).
#[derive(Debug, Clone, Copy)]
pub struct EdgeBuf {
    items: [Option<PlatformEvent>; EDGE_CAPACITY],
    len: usize,
    overflow: bool,
}

impl Default for EdgeBuf {
    fn default() -> Self {
        Self {
            items: [None; EDGE_CAPACITY],
            len: 0,
            overflow: false,
        }
    }
}

impl EdgeBuf {
    /// Stores one event (no allocation).
    pub fn push(&mut self, ev: PlatformEvent) {
        match self.items.get_mut(self.len) {
            Some(slot) => {
                *slot = Some(ev);
                self.len += 1;
            }
            None => self.overflow = true,
        }
    }

    /// Hands the stored events to `out` in order and empties the buffer.
    pub fn drain(&mut self, out: &mut dyn FnMut(PlatformEvent)) {
        for slot in self.items.iter_mut().take(self.len) {
            if let Some(ev) = slot.take() {
                out(ev);
            }
        }
        self.len = 0;
    }

    /// The buffer overflowed since the last call (and clears the flag).
    pub fn take_overflow(&mut self) -> bool {
        core::mem::take(&mut self.overflow)
    }
}

// `CFRunLoopRunResult` values (from the generated bindings).
/// `kCFRunLoopRunFinished`: the mode has no source or timer left (returns at once, every time).
pub const RUN_FINISHED: i32 = 1;
/// `kCFRunLoopRunStopped`: `CFRunLoopStop` was called.
pub const RUN_STOPPED: i32 = 2;
/// `kCFRunLoopRunTimedOut`: the slice ran its full time.
pub const RUN_TIMED_OUT: i32 = 3;
/// `kCFRunLoopRunHandledSource`: a source (the tap) was handled.
pub const RUN_HANDLED_SOURCE: i32 = 4;

/// Back-to-back slices that return early without handling the tap (stopped / unknown
/// result) before the loop gives up: a run loop that keeps returning at once must not spin a
/// core (T018-O1). A real `CFRunLoopStop` from elsewhere happens once, not 20 times in a row.
pub const MAX_EARLY_SLICES: u32 = 20;

/// Slices in a row the tap may be found disabled (each time it is enabled again) before the
/// loop gives up: the system refuses to enable it (e.g. the permission was taken back while
/// running — UNVERIFIED).
pub const MAX_DISABLED_SLICES: u32 = 2;

/// What the tap thread does after one run-loop slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceAction {
    /// Healthy: go on.
    Continue,
    /// The tap is disabled: enable it again and release everything held (events may have
    /// been missed).
    ReEnable,
    /// The tap cannot work any more: release everything, tear down, leave the loop and report
    /// it (fail closed; the bridge falls back to the open microphone and says why).
    FailClosed,
}

/// Facts about the tap after one run-loop slice (all read on the tap thread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct SliceFacts {
    /// `CFRunLoopRunInMode` result ([`RUN_FINISHED`] …).
    pub result: i32,
    /// `CFMachPortIsValid` of the tap's port.
    pub port_valid: bool,
    /// `CFRunLoopSourceIsValid` of its run-loop source.
    pub source_valid: bool,
    /// `CGEventTapIsEnabled`.
    pub tap_enabled: bool,
    /// The callback caught a panic (its state may be half updated).
    pub panicked: bool,
}

/// Pure decision after each run-loop slice (T018-O1): the loop never ignores the run-loop
/// result. Holds only two counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SliceGuard {
    early: u32,
    disabled: u32,
}

impl SliceGuard {
    /// Decides after one slice.
    ///
    /// - invalid port or source, "finished" (no source left: every later slice would return at
    ///   once) or a caught panic → [`SliceAction::FailClosed`];
    /// - stopped / unknown result → counted; [`MAX_EARLY_SLICES`] in a row → fail closed;
    /// - tap disabled → [`SliceAction::ReEnable`], at most [`MAX_DISABLED_SLICES`] slices in a
    ///   row; disabled once more → fail closed;
    /// - otherwise (handled a source / timed out, tap enabled) → continue.
    pub fn after_slice(&mut self, f: SliceFacts) -> SliceAction {
        if !f.port_valid || !f.source_valid || f.panicked || f.result == RUN_FINISHED {
            return SliceAction::FailClosed;
        }
        if f.result == RUN_HANDLED_SOURCE || f.result == RUN_TIMED_OUT {
            self.early = 0;
        } else {
            self.early = self.early.saturating_add(1);
            if self.early >= MAX_EARLY_SLICES {
                return SliceAction::FailClosed;
            }
        }
        if f.tap_enabled {
            self.disabled = 0;
            return SliceAction::Continue;
        }
        self.disabled = self.disabled.saturating_add(1);
        if self.disabled > MAX_DISABLED_SLICES {
            SliceAction::FailClosed
        } else {
            SliceAction::ReEnable
        }
    }
}

/// Why the tap did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TapError {
    /// No usable binding: no tap is needed.
    #[error("no usable hotkey bound")]
    NothingBound,
    /// The Input Monitoring permission is not granted (nothing was requested).
    #[error("input monitoring permission missing")]
    NoPermission,
    /// `CGEventTapCreate` failed although the permission check passed.
    #[error("event tap could not be created")]
    CreateFailed,
    /// The thread could not be started or did not answer.
    #[error("hotkey thread did not start")]
    Thread,
}

#[cfg(target_os = "macos")]
pub use self::mac::{TapHandle, listen_access, request_listen_access};

#[cfg(target_os = "macos")]
mod mac {
    use core::ffi::c_void;
    use core::ptr::NonNull;
    use std::panic::AssertUnwindSafe;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
        CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType, CGMouseButton,
        CGPreflightListenEventAccess, CGRequestListenEventAccess,
    };

    use super::{
        EdgeBuf, MacMap, POLL, Probe, SliceAction, SliceFacts, SliceGuard, TapError, TapInput,
        decode, tap_mask,
    };
    use crate::message_window::{
        GuardConfig, InputGuard, PlatformEvent, PlatformSink, ReleaseCounters,
    };
    use crate::raw_input::{KeyBindings, RI_KEY_BREAK};

    /// The Input Monitoring permission is granted (`CGPreflightListenEventAccess`; a check
    /// only, never shows a dialog — UNVERIFIED on the user's macOS).
    pub fn listen_access() -> bool {
        CGPreflightListenEventAccess()
    }

    /// Asks macOS for the Input Monitoring permission (`CGRequestListenEventAccess`). Call
    /// **only** on an explicit user action. Returns whether it is granted now (usually `false`
    /// on the first call: the dialog is asynchronous; UNVERIFIED).
    pub fn request_listen_access() -> bool {
        CGRequestListenEventAccess()
    }

    /// State shared by the callback and the loop of the tap thread. Lives on that thread only
    /// (created and freed there); the callback runs on the same thread inside
    /// `CFRunLoopRunInMode`, while the loop touches it only between run-loop slices.
    struct TapState {
        guard: InputGuard,
        map: MacMap,
        buf: EdgeBuf,
        /// The tap's port, for re-enabling it from the callback.
        port: Option<CFRetained<CFMachPort>>,
        /// The callback caught a panic: the loop fails closed after the slice.
        panicked: bool,
    }

    /// Runs `f` on the state behind `p`.
    ///
    /// # Safety
    /// `p` must come from `Box::into_raw` in [`run`] and not be freed yet, and no other
    /// reference to the state may be live while `f` runs. [`run`] guarantees both: it frees
    /// the state only after the tap can no longer call back (port invalidated, source removed
    /// or never added), and the callback and the loop run on the same thread, never at the
    /// same time (the loop calls this only outside `CFRunLoopRunInMode`; the callback only
    /// inside it, and `f` never enters the run loop).
    unsafe fn with_state<R>(p: *mut TapState, f: impl FnOnce(&mut TapState) -> R) -> R {
        // SAFETY: the caller guarantees the preconditions above, so `p` points to a live
        // `TapState` and this `&mut` is the only reference for the duration of `f`.
        f(unsafe { &mut *p })
    }

    /// Body of the callback (inside `catch_unwind`). Reads only the event type, key code,
    /// auto-repeat field, modifier flags and mouse button number ([`decode`] reads each only
    /// for the event types that use it).
    fn handle(s: &mut TapState, event_type: u32, ev: &CGEvent) {
        let input = decode(
            &s.map,
            event_type,
            || CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventKeycode),
            || CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventAutorepeat) != 0,
            || CGEvent::flags(Some(ev)).0,
            || CGEvent::integer_value_field(Some(ev), CGEventField::MouseEventButtonNumber),
        );
        let now = Instant::now();
        let TapState {
            guard, buf, port, ..
        } = s;
        let mut out = |e: PlatformEvent| buf.push(e);
        match input {
            TapInput::Keyboard { vk, flags } => guard.keyboard(vk, 0, flags, now, &mut out),
            TapInput::KeyboardRelease { vks } => {
                for vk in vks.into_iter().flatten() {
                    guard.keyboard(vk, 0, RI_KEY_BREAK, now, &mut out);
                }
            }
            TapInput::Mouse { button_flags } => guard.mouse(button_flags, now, &mut out),
            TapInput::Disabled => {
                if let Some(p) = port.as_deref() {
                    CGEvent::tap_enable(p, true);
                }
                guard.input_lost(&mut out);
            }
            TapInput::Ignore => {}
        }
    }

    /// The tap callback: [`handle`] behind `catch_unwind`, so a panic never unwinds into
    /// CoreGraphics (the normal path allocates nothing for it: `catch_unwind` costs no call
    /// unless a panic happens). A caught panic marks the state; the loop then fails closed.
    /// No allocation, lock, log or character read on the normal path. The event is returned
    /// unchanged (listen-only: never consumed).
    unsafe extern "C-unwind" fn tap_callback(
        _proxy: CGEventTapProxy,
        event_type: CGEventType,
        event: NonNull<CGEvent>,
        user_info: *mut c_void,
    ) -> *mut CGEvent {
        if user_info.is_null() {
            return event.as_ptr();
        }
        let st = user_info.cast::<TapState>();
        let caught = std::panic::catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: CoreGraphics passes an event that is valid for the duration of this
            // call.
            let ev: &CGEvent = unsafe { event.as_ref() };
            // SAFETY: `user_info` is the state pointer `run` gave `CGEventTapCreate`; the
            // callback runs only inside `CFRunLoopRunInMode` on the tap thread, while the
            // state is alive and the loop holds no reference to it (`with_state` contract).
            unsafe { with_state(st, |s| handle(s, event_type.0, ev)) };
        }));
        if caught.is_err() {
            // SAFETY: as above; the reference of the panicking call ended with the unwind.
            unsafe { with_state(st, |s| s.panicked = true) };
        }
        event.as_ptr()
    }

    /// Watchdog read of the physical PTT state (`None`: nothing to read → release).
    fn probe_down(p: Probe) -> Option<bool> {
        let state = CGEventSourceStateID::CombinedSessionState;
        match p {
            Probe::None => None,
            Probe::Keys(codes) => Some(
                codes
                    .into_iter()
                    .flatten()
                    .any(|c| CGEventSource::key_state(state, c)),
            ),
            Probe::Button(b) => Some(CGEventSource::button_state(state, CGMouseButton(b))),
        }
    }

    /// Hands buffered events to the sink; an overflow releases everything.
    ///
    /// # Safety
    /// As [`with_state`]: called by [`run`] outside `CFRunLoopRunInMode` only.
    unsafe fn deliver(st: *mut TapState, sink: &mut dyn PlatformSink, now: Instant) {
        // SAFETY: the caller upholds the `with_state` contract.
        unsafe {
            with_state(st, |s| {
                s.buf.drain(&mut |e| sink.event(e, now));
                if s.buf.take_overflow() {
                    s.guard.input_lost(&mut |e| sink.event(e, now));
                }
            });
        }
    }

    /// Running tap thread. Dropping it stops the thread (held keys are released first).
    pub struct TapHandle {
        stop: Arc<AtomicBool>,
        rebind: Arc<AtomicBool>,
        /// Set by the thread when it gave up on its own (T018-O1): the tap no longer works.
        lost: Arc<AtomicBool>,
        thread: Option<JoinHandle<Box<dyn PlatformSink>>>,
    }

    impl core::fmt::Debug for TapHandle {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("TapHandle").finish_non_exhaustive()
        }
    }

    impl TapHandle {
        /// Starts the tap thread for `bindings`; edges go to `sink`, forced releases are
        /// counted in `counters`. Nothing is created without a usable binding, and nothing
        /// without the permission (checked, never requested). On failure the sink comes back.
        pub fn start(
            bindings: KeyBindings,
            sink: Box<dyn PlatformSink>,
            counters: Arc<ReleaseCounters>,
        ) -> Result<Self, (TapError, Box<dyn PlatformSink>)> {
            let Some(mask) = tap_mask(&bindings) else {
                return Err((TapError::NothingBound, sink));
            };
            if !listen_access() {
                return Err((TapError::NoPermission, sink));
            }
            let stop = Arc::new(AtomicBool::new(false));
            let rebind = Arc::new(AtomicBool::new(false));
            let lost = Arc::new(AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
            // The sink is handed over only once the thread exists, so a failed spawn keeps it.
            let (sink_tx, sink_rx) = std::sync::mpsc::sync_channel::<Box<dyn PlatformSink>>(1);
            let flags = Flags {
                stop: stop.clone(),
                rebind: rebind.clone(),
                lost: lost.clone(),
            };
            let spawned = std::thread::Builder::new()
                .name("sv-hotkey-tap".to_owned())
                .spawn(move || {
                    let sink: Box<dyn PlatformSink> = match sink_rx.recv() {
                        Ok(s) => s,
                        Err(_) => Box::new(NullSink),
                    };
                    run(bindings, mask, sink, counters, &flags, &tx)
                });
            let thread = match spawned {
                Ok(t) => t,
                Err(_) => return Err((TapError::Thread, sink)),
            };
            if let Err(e) = sink_tx.send(sink) {
                stop.store(true, Ordering::Release);
                let _ = thread.join();
                return Err((TapError::Thread, e.0));
            }
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(true) => Ok(Self {
                    stop,
                    rebind,
                    lost,
                    thread: Some(thread),
                }),
                Ok(false) => match thread.join() {
                    Ok(sink) => Err((TapError::CreateFailed, sink)),
                    Err(_) => Err((TapError::Thread, Box::new(NullSink))),
                },
                Err(_) => {
                    stop.store(true, Ordering::Release);
                    match thread.join() {
                        Ok(sink) => Err((TapError::Thread, sink)),
                        Err(_) => Err((TapError::Thread, Box::new(NullSink))),
                    }
                }
            }
        }

        /// The thread gave up on its own (run loop without source, invalid port, tap that
        /// cannot be enabled again, caught panic): everything held was released and
        /// `HotkeyRegistration { ok: false }` was posted (which wakes the UI). The owner
        /// should [`Self::stop`] it to get the sink back.
        pub fn lost(&self) -> bool {
            self.lost.load(Ordering::Acquire)
        }

        /// Stops the thread (at most [`POLL`] later) and returns the sink. `rebind`: the stop
        /// is a rebinding (a held PTT release is counted as `Rebind`); otherwise app exit.
        pub fn stop(mut self, rebind: bool) -> Option<Box<dyn PlatformSink>> {
            self.rebind.store(rebind, Ordering::Release);
            self.stop.store(true, Ordering::Release);
            self.thread.take().and_then(|t| t.join().ok())
        }
    }

    impl Drop for TapHandle {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// The thread's view of the handle's flags.
    struct Flags {
        stop: Arc<AtomicBool>,
        rebind: Arc<AtomicBool>,
        lost: Arc<AtomicBool>,
    }

    /// Stand-in sink, only if the real one was lost with a panicking thread (no code path of
    /// the thread panics; library code has no `unwrap`/`expect`).
    struct NullSink;

    impl PlatformSink for NullSink {
        fn event(&mut self, _ev: PlatformEvent, _now: Instant) {}
        fn timer(&mut self, _now: Instant) {}
        fn next_deadline(&self) -> Option<Instant> {
            None
        }
    }

    /// Body of `sv-hotkey-tap`. Returns the sink.
    #[allow(clippy::too_many_lines)]
    fn run(
        bindings: KeyBindings,
        mask: u64,
        mut sink: Box<dyn PlatformSink>,
        counters: Arc<ReleaseCounters>,
        flags: &Flags,
        started: &std::sync::mpsc::SyncSender<bool>,
    ) -> Box<dyn PlatformSink> {
        let state = Box::into_raw(Box::new(TapState {
            guard: InputGuard::with_counters(bindings, GuardConfig::default(), counters),
            map: MacMap::new(&bindings),
            buf: EdgeBuf::default(),
            port: None,
            panicked: false,
        }));
        // SAFETY: `tap_callback` matches `CGEventTapCallBack` and only touches the state behind
        // `user_info` (see `with_state`); `state` stays valid until after the port is
        // invalidated below. Listen-only: events are observed, never modified or consumed.
        let port = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                mask,
                Some(tap_callback),
                state.cast::<c_void>(),
            )
        };
        let source = port
            .as_deref()
            .and_then(|p| CFMachPort::new_run_loop_source(None, Some(p), 0));
        let run_loop = CFRunLoop::current();
        // SAFETY: reading an immutable CoreFoundation constant (`kCFRunLoopDefaultMode`).
        let mode = unsafe { kCFRunLoopDefaultMode };
        let (port, source, run_loop) = match (port, source, run_loop) {
            (Some(p), Some(s), Some(r)) => (p, s, r),
            (port, _, _) => {
                let _ = started.send(false);
                // The tap may exist although its run-loop source could not be made: disable
                // and invalidate it before its state is freed.
                if let Some(p) = port {
                    CGEvent::tap_enable(&p, false);
                    p.invalidate();
                }
                // SAFETY: from `Box::into_raw` above. Its source was never added to a run loop
                // (and the tap, if any, is now invalidated), so the callback — which runs only
                // from this thread's run loop — never ran and cannot run any more.
                drop(unsafe { Box::from_raw(state) });
                return sink;
            }
        };
        // SAFETY: (this and every later `with_state`/`deliver` call of this function) `state`
        // is live until the end of this function and is only touched here between run-loop
        // slices, never inside one (the callback is the only other user).
        unsafe { with_state(state, |s| s.port = Some(port.clone())) };
        run_loop.add_source(Some(&source), mode);
        CGEvent::tap_enable(&port, true);
        sink.event(
            PlatformEvent::HotkeyRegistration { ok: true },
            Instant::now(),
        );
        let _ = started.send(true);

        let mut slices = SliceGuard::default();
        let mut gave_up = false;
        while !flags.stop.load(Ordering::Acquire) {
            let now = Instant::now();
            let mut until = POLL;
            // SAFETY: see above (outside a run-loop slice).
            let next = [
                unsafe { with_state(state, |s| s.guard.next_probe()) },
                sink.next_deadline(),
            ];
            for t in next.into_iter().flatten() {
                until = until.min(t.saturating_duration_since(now));
            }
            let secs = until.max(Duration::from_millis(1)).as_secs_f64();
            let result = CFRunLoop::run_in_mode(mode, secs, true);
            let now = Instant::now();
            // SAFETY: see above.
            unsafe { deliver(state, sink.as_mut(), now) };
            // T018-O1: never ignore how the slice ended.
            let facts = SliceFacts {
                result: result.0,
                port_valid: port.is_valid(),
                source_valid: source.is_valid(),
                tap_enabled: CGEvent::tap_is_enabled(&port),
                // SAFETY: see above.
                panicked: unsafe { with_state(state, |s| s.panicked) },
            };
            match slices.after_slice(facts) {
                SliceAction::Continue => {}
                SliceAction::ReEnable => {
                    CGEvent::tap_enable(&port, true);
                    // SAFETY: see above.
                    unsafe {
                        with_state(state, |s| {
                            let TapState { guard, buf, .. } = s;
                            guard.input_lost(&mut |e| buf.push(e));
                        });
                        deliver(state, sink.as_mut(), now);
                    }
                }
                SliceAction::FailClosed => {
                    gave_up = true;
                    break;
                }
            }
            // PTT watchdog.
            // SAFETY: see above.
            let due =
                unsafe { with_state(state, |s| s.guard.next_probe().is_some_and(|t| now >= t)) };
            if due {
                // SAFETY: see above.
                let probe = unsafe { with_state(state, |s| s.map.ptt_probe()) };
                let down = probe_down(probe);
                // SAFETY: see above.
                unsafe {
                    with_state(state, |s| {
                        let TapState { guard, buf, .. } = s;
                        guard.probe(now, down, &mut |e| buf.push(e));
                    });
                    deliver(state, sink.as_mut(), now);
                }
            }
            if sink.next_deadline().is_some_and(|t| now >= t) {
                sink.timer(now);
            }
        }

        // Teardown: no callback after this point.
        CGEvent::tap_enable(&port, false);
        run_loop.remove_source(Some(&source), mode);
        port.invalidate();
        let now = Instant::now();
        // SAFETY: see above; the tap can no longer call back.
        unsafe {
            deliver(state, sink.as_mut(), now);
            with_state(state, |s| {
                s.port = None;
                if !gave_up && flags.rebind.load(Ordering::Acquire) {
                    s.guard
                        .set_bindings(KeyBindings::default(), &mut |e| sink.event(e, now));
                } else {
                    s.guard.input_lost(&mut |e| sink.event(e, now));
                }
            });
        }
        if gave_up {
            // Fail closed and say so: the flag first (the bridge reads it once woken), then
            // the status, which releases everything in the hub too and wakes the UI.
            flags.lost.store(true, Ordering::Release);
            sink.event(PlatformEvent::HotkeyRegistration { ok: false }, now);
        }
        // SAFETY: from `Box::into_raw` above; the tap is disabled, invalidated and removed from
        // the run loop, so the callback can no longer run.
        drop(unsafe { Box::from_raw(state) });
        sink
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::message_window::{GuardConfig, InputGuard};
    use crate::raw_input::{RI_KEY_BREAK, Slot};

    /// Every key the settings window can assign (`sv-app` `vm::hotkey::vk_from_key_name`) plus
    /// the generic modifiers a settings file may hold.
    fn assignable() -> Vec<u16> {
        let mut v: Vec<u16> = (0x41..=0x5A)
            .chain(0x30..=0x39)
            .chain(0x70..=0x87)
            .collect();
        v.extend([
            0x20, 0x09, 0x0D, 0x08, 0x2D, 0x2E, 0x24, 0x23, 0x21, 0x22, 0x25, 0x26, 0x27, 0x28,
            0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x14, 0x90, 0x91, 0x10, 0x11, 0x12, 0x1B,
        ]);
        v
    }

    /// Every accepted key is either mapped (to distinct macOS codes) or refused, with the
    /// locking keys and the keys a Mac does not have refused for their reason.
    #[test]
    fn key_table_maps_or_refuses_every_key() {
        let mut seen = std::collections::HashMap::new();
        for vk in assignable() {
            match mac_key(vk) {
                Ok(m) => {
                    let first = m.codes[0].unwrap();
                    assert!(first.mac <= 0x7F, "{vk:#x}");
                    for c in m.codes.into_iter().flatten() {
                        // Generic modifiers share their codes with the side-specific ones.
                        if !matches!(vk, 0x10..=0x12) {
                            assert_eq!(seen.insert(c.mac, vk), None, "code reused: {vk:#x}");
                        }
                    }
                }
                Err(r) => assert!(
                    matches!(
                        (vk, r),
                        (0x14 | 0x90 | 0x91, MacKeyRefusal::Locking)
                            | (0x2D | 0x84..=0x87, MacKeyRefusal::NotOnMac)
                    ),
                    "{vk:#x} {r:?}"
                ),
            }
        }
        assert_eq!(mac_key(0x14), Err(MacKeyRefusal::Locking), "Caps Lock");
        assert_eq!(mac_key(0x2D), Err(MacKeyRefusal::NotOnMac), "Insert");
        assert_eq!(mac_key(0x5B), Err(MacKeyRefusal::NotOnMac), "Windows key");
        assert_eq!(mac_key(0x87), Err(MacKeyRefusal::NotOnMac), "F24");
        // Spot checks of the (UNVERIFIED) values.
        assert_eq!(mac_key(0x41).unwrap().codes[0].unwrap().mac, 0x00, "A");
        assert_eq!(mac_key(0x20).unwrap().codes[0].unwrap().mac, 0x31, "Space");
        assert_eq!(mac_key(0x7C).unwrap().codes[0].unwrap().mac, 0x69, "F13");
        assert_eq!(
            mac_key(0xA5).unwrap().codes[0].unwrap().mac,
            0x3D,
            "right Option"
        );
        let alt = mac_key(0x12).unwrap();
        assert_eq!(alt.codes[0].unwrap().vk, 0xA4);
        assert_eq!(alt.codes[1].unwrap().vk, 0xA5);
        assert!(mac_key(0xA4).unwrap().codes[1].is_none());
        assert!(binding_usable(Hotkey::Mouse(4)) && !binding_usable(Hotkey::Mouse(6)));
        assert!(binding_usable(Hotkey::Keyboard(0x41)));
        assert!(!binding_usable(Hotkey::Keyboard(0x14)));
    }

    #[test]
    fn modifier_decoder_by_side() {
        let shift = 0x0002_0000;
        // Left shift down (device bit 0x02).
        assert_eq!(modifier_down(MAC_LSHIFT, shift | DEV_LSHIFT), Some(true));
        assert_eq!(modifier_down(MAC_RSHIFT, shift | DEV_LSHIFT), Some(false));
        // Both down, left released: only the right device bit is left.
        assert_eq!(modifier_down(MAC_LSHIFT, shift | DEV_RSHIFT), Some(false));
        assert_eq!(modifier_down(MAC_RSHIFT, shift | DEV_RSHIFT), Some(true));
        // All up.
        assert_eq!(modifier_down(MAC_RSHIFT, 0), Some(false));
        // No device bits at all: the generic mask decides.
        assert_eq!(modifier_down(MAC_LOPTION, FLAG_ALTERNATE), Some(true));
        assert_eq!(modifier_down(MAC_LOPTION, 0), Some(false));
        assert_eq!(
            modifier_down(MAC_RCTRL, FLAG_CONTROL | DEV_RCTL),
            Some(true)
        );
        assert_eq!(
            modifier_down(MAC_LCTRL, FLAG_CONTROL | DEV_RCTL),
            Some(false)
        );
        // Another modifier's device bit does not count as this key.
        assert_eq!(
            modifier_down(MAC_LOPTION, FLAG_SHIFT | DEV_LSHIFT),
            Some(false)
        );
        assert_eq!(modifier_down(0x00, shift), None, "A is no modifier");
    }

    fn guard(b: KeyBindings) -> (InputGuard, MacMap) {
        (InputGuard::new(b, GuardConfig::default()), MacMap::new(&b))
    }

    /// Feeds one decoded event like the callback does; returns the hotkey edges.
    fn feed(g: &mut InputGuard, i: TapInput) -> Vec<(Slot, bool)> {
        let mut v = Vec::new();
        let mut out = |e| {
            if let PlatformEvent::Hotkey { slot, pressed } = e {
                v.push((slot, pressed));
            }
        };
        let now = Instant::now();
        match i {
            TapInput::Keyboard { vk, flags } => g.keyboard(vk, 0, flags, now, &mut out),
            TapInput::KeyboardRelease { vks } => {
                for vk in vks.into_iter().flatten() {
                    g.keyboard(vk, 0, RI_KEY_BREAK, now, &mut out);
                }
            }
            TapInput::Mouse { button_flags } => g.mouse(button_flags, now, &mut out),
            TapInput::Disabled => g.input_lost(&mut out),
            TapInput::Ignore => {}
        }
        v
    }

    fn key(map: &MacMap, ty: u32, code: i64, repeat: bool, flags: u64) -> TapInput {
        decode(map, ty, || code, || repeat, || flags, || -1)
    }

    /// The generic Alt binding through the Mac decoder: left/right Option, the last one up
    /// releases.
    #[test]
    fn generic_modifier_last_release_releases() {
        let (mut g, map) = guard(KeyBindings {
            ptt: Some(Hotkey::Keyboard(0x12)),
            ..KeyBindings::default()
        });
        let alt = FLAG_ALTERNATE;
        let fc = EV_FLAGS_CHANGED;
        let l = i64::from(MAC_LOPTION);
        let r = i64::from(MAC_ROPTION);
        assert_eq!(
            feed(&mut g, key(&map, fc, l, false, alt | DEV_LALT)),
            [(Slot::Ptt, true)]
        );
        assert_eq!(
            feed(&mut g, key(&map, fc, r, false, alt | DEV_LALT | DEV_RALT)),
            []
        );
        assert_eq!(
            feed(&mut g, key(&map, fc, l, false, alt | DEV_RALT)),
            [],
            "right held"
        );
        assert_eq!(
            feed(&mut g, key(&map, fc, r, false, 0)),
            [(Slot::Ptt, false)]
        );
        // An unbound modifier (Shift) is not even decoded.
        assert_eq!(
            key(&map, fc, i64::from(MAC_LSHIFT), false, FLAG_SHIFT),
            TapInput::Ignore
        );
    }

    /// Auto-repeat makes no edge; unbound keys are dropped before anything else is read.
    #[test]
    fn repeat_makes_no_edge_and_unbound_keys_read_nothing_more() {
        let (mut g, map) = guard(KeyBindings {
            mute: Some(Hotkey::Keyboard(0x7C)), // F13
            ..KeyBindings::default()
        });
        let f13 = 0x69;
        assert_eq!(
            feed(&mut g, key(&map, EV_KEY_DOWN, f13, false, 0)),
            [(Slot::Mute, true)]
        );
        assert_eq!(
            key(&map, EV_KEY_DOWN, f13, true, 0),
            TapInput::Ignore,
            "repeat"
        );
        assert_eq!(
            feed(&mut g, key(&map, EV_KEY_DOWN, f13, false, 0)),
            [],
            "held"
        );
        assert_eq!(
            key(&map, EV_KEY_UP, f13, false, 0),
            TapInput::Keyboard {
                vk: 0x7C,
                flags: RI_KEY_BREAK
            }
        );
        assert_eq!(
            feed(&mut g, key(&map, EV_KEY_UP, f13, false, 0)),
            [(Slot::Mute, false)]
        );
        // 'A' (not bound): neither the repeat field nor the flags are read.
        let i = decode(
            &map,
            EV_KEY_DOWN,
            || 0x00,
            || panic!("repeat read"),
            || panic!("flags read"),
            || panic!("button read"),
        );
        assert_eq!(i, TapInput::Ignore);
        // A mouse event never reads the key code.
        let i = decode(
            &map,
            EV_OTHER_DOWN,
            || panic!("key code read"),
            || panic!("repeat read"),
            || panic!("flags read"),
            || 3,
        );
        assert_eq!(
            i,
            TapInput::Mouse {
                button_flags: 0x0040
            }
        );
        assert_eq!(
            key(&map, 99, f13, false, 0),
            TapInput::Ignore,
            "other event type"
        );
        assert_eq!(key(&map, EV_KEY_DOWN, -1, false, 0), TapInput::Ignore);
        assert_eq!(
            key(&map, EV_TAP_DISABLED_BY_TIMEOUT, 0, false, 0),
            TapInput::Disabled
        );
        assert_eq!(
            key(&map, EV_TAP_DISABLED_BY_USER_INPUT, 0, false, 0),
            TapInput::Disabled
        );
    }

    #[test]
    fn mouse_buttons_map_like_windows_reports() {
        assert_eq!(mac_button(1), Some(0));
        assert_eq!(mac_button(3), Some(2));
        assert_eq!(mac_button(4), Some(3));
        assert_eq!(mac_button(5), Some(4));
        assert_eq!(mac_button(0), None);
        assert_eq!(mac_button(6), None);
        // XBUTTON1/2 flags of Raw Input.
        assert_eq!(raw_mouse_flags(3, true), 0x0040);
        assert_eq!(raw_mouse_flags(3, false), 0x0080);
        assert_eq!(raw_mouse_flags(4, true), 0x0100);
        assert_eq!(raw_mouse_flags(4, false), 0x0200);
        assert_eq!(raw_mouse_flags(2, true), 0x0010);
        assert_eq!(raw_mouse_flags(0, false), 0x0002);
        assert_eq!(raw_mouse_flags(5, true), 0);
        assert_eq!(raw_mouse_flags(-1, true), 0);
        let (mut g, map) = guard(KeyBindings {
            ptt: Some(Hotkey::Mouse(4)),
            deafen: Some(Hotkey::Mouse(5)),
            ..KeyBindings::default()
        });
        let click = |ty, b| decode(&map, ty, || 0, || false, || 0, || b);
        assert_eq!(feed(&mut g, click(EV_OTHER_DOWN, 3)), [(Slot::Ptt, true)]);
        assert_eq!(
            feed(&mut g, click(EV_OTHER_DOWN, 2)),
            [],
            "middle not bound"
        );
        assert_eq!(
            feed(&mut g, click(EV_OTHER_DOWN, 4)),
            [(Slot::Deafen, true)]
        );
        assert_eq!(feed(&mut g, click(EV_OTHER_UP, 3)), [(Slot::Ptt, false)]);
        assert_eq!(feed(&mut g, click(EV_OTHER_UP, 4)), [(Slot::Deafen, false)]);
        assert_eq!(map.ptt_probe(), Probe::Button(3));
    }

    #[test]
    fn mask_has_only_the_bound_classes() {
        assert_eq!(
            tap_mask(&KeyBindings::default()),
            None,
            "nothing bound: no tap"
        );
        let kb = bit(EV_KEY_DOWN) | bit(EV_KEY_UP);
        let mouse_other = bit(EV_OTHER_DOWN) | bit(EV_OTHER_UP);
        // Only a mouse side button: no keyboard bit at all.
        let m = tap_mask(&KeyBindings {
            ptt: Some(Hotkey::Mouse(4)),
            ..KeyBindings::default()
        })
        .unwrap();
        assert_eq!(m, mouse_other);
        // Only a letter: key down/up, no flags-changed, no mouse.
        let m = tap_mask(&KeyBindings {
            mute: Some(Hotkey::Keyboard(0x41)),
            ..KeyBindings::default()
        })
        .unwrap();
        assert_eq!(m, kb);
        // Only a modifier: only flags-changed.
        let m = tap_mask(&KeyBindings {
            ptt: Some(Hotkey::Keyboard(0xA5)),
            ..KeyBindings::default()
        })
        .unwrap();
        assert_eq!(m, bit(EV_FLAGS_CHANGED));
        // Left/right clicks (only possible from a hand-edited file) get their own classes.
        let m = tap_mask(&KeyBindings {
            ptt: Some(Hotkey::Mouse(1)),
            mute: Some(Hotkey::Mouse(2)),
            deafen: Some(Hotkey::Mouse(3)),
        })
        .unwrap();
        assert_eq!(
            m,
            bit(EV_LEFT_DOWN)
                | bit(EV_LEFT_UP)
                | bit(EV_RIGHT_DOWN)
                | bit(EV_RIGHT_UP)
                | mouse_other
        );
        // Unusable keys only (Caps Lock, Insert): no tap.
        assert_eq!(
            tap_mask(&KeyBindings {
                ptt: Some(Hotkey::Keyboard(0x14)),
                mute: Some(Hotkey::Keyboard(0x2D)),
                deafen: Some(Hotkey::Mouse(9)),
            }),
            None
        );
        // Everything at once.
        let m = tap_mask(&KeyBindings {
            ptt: Some(Hotkey::Keyboard(0x10)),
            mute: Some(Hotkey::Keyboard(0x7C)),
            deafen: Some(Hotkey::Mouse(5)),
        })
        .unwrap();
        assert_eq!(m, bit(EV_FLAGS_CHANGED) | kb | mouse_other);
    }

    #[test]
    fn watchdog_probe_of_the_ptt_binding() {
        let map = |ptt| {
            MacMap::new(&KeyBindings {
                ptt,
                ..KeyBindings::default()
            })
        };
        assert_eq!(map(None).ptt_probe(), Probe::None);
        assert_eq!(map(Some(Hotkey::Keyboard(0x14))).ptt_probe(), Probe::None);
        assert_eq!(map(Some(Hotkey::Mouse(9))).ptt_probe(), Probe::None);
        assert_eq!(
            map(Some(Hotkey::Keyboard(0x10))).ptt_probe(),
            Probe::Keys([Some(MAC_LSHIFT), Some(MAC_RSHIFT)])
        );
        assert_eq!(
            map(Some(Hotkey::Keyboard(0x41))).ptt_probe(),
            Probe::Keys([Some(0x00), None])
        );
        assert_eq!(map(Some(Hotkey::Mouse(3))).ptt_probe(), Probe::Button(2));
    }

    #[test]
    fn edge_buffer_is_bounded_and_reports_overflow() {
        let mut b = EdgeBuf::default();
        let ev = PlatformEvent::Hotkey {
            slot: Slot::Ptt,
            pressed: true,
        };
        for _ in 0..EDGE_CAPACITY + 3 {
            b.push(ev);
        }
        let mut n = 0;
        b.drain(&mut |_| n += 1);
        assert_eq!(n, EDGE_CAPACITY);
        assert!(b.take_overflow());
        assert!(!b.take_overflow(), "cleared");
        let mut n = 0;
        b.drain(&mut |_| n += 1);
        assert_eq!(n, 0, "empty after drain");
        b.push(PlatformEvent::InputLost);
        let mut got = Vec::new();
        b.drain(&mut |e| got.push(e));
        assert_eq!(got, [PlatformEvent::InputLost]);
        assert!(!b.take_overflow());
    }

    /// No `Debug` output of the Mac types holds a key code or button number (T018-D2): every
    /// output is pinned exactly, and none contains any of the real codes behind it in decimal
    /// or hexadecimal (either case, with or without `0x`).
    #[test]
    fn debug_has_no_key_codes() {
        let b = KeyBindings {
            ptt: Some(Hotkey::Keyboard(0x7C)),  // F13
            mute: Some(Hotkey::Keyboard(0x10)), // generic Shift: two Mac keys
            deafen: Some(Hotkey::Mouse(4)),
        };
        let map = MacMap::new(&b);
        let f13 = mac_key(0x7C).unwrap();
        let shift = mac_key(0x10).unwrap();
        let mouse_map = MacMap::new(&KeyBindings {
            ptt: Some(Hotkey::Mouse(4)),
            ..KeyBindings::default()
        });
        let outputs: Vec<(String, &str)> = vec![
            (format!("{map:?}"), "MacMap { keys: 3, .. }"),
            (format!("{f13:?}"), "MacKey(..)"),
            (format!("{shift:?}"), "MacKey(..)"),
            (format!("{:?}", shift.codes[0].unwrap()), "MacCode(..)"),
            (format!("{:?}", shift.codes[1]), "Some(MacCode(..))"),
            (format!("{:?}", map.ptt_probe()), "Keys(..)"),
            (format!("{:?}", mouse_map.ptt_probe()), "Button(..)"),
            (
                format!("{:?}", TapInput::Keyboard { vk: 0x7C, flags: 0 }),
                "Keyboard(..)",
            ),
            (
                format!(
                    "{:?}",
                    TapInput::KeyboardRelease {
                        vks: [Some(0xA0), Some(0xA1)]
                    }
                ),
                "KeyboardRelease(..)",
            ),
            (
                format!(
                    "{:?}",
                    TapInput::Mouse {
                        button_flags: 0x0040
                    }
                ),
                "Mouse(..)",
            ),
        ];
        for (got, want) in &outputs {
            assert_eq!(got, want);
        }
        // The real codes behind those values (Mac and Windows), in every spelling.
        let mut codes: Vec<u64> = Vec::new();
        for k in [f13, shift] {
            for c in k.codes.into_iter().flatten() {
                codes.extend([u64::from(c.mac), u64::from(c.vk)]);
            }
        }
        codes.extend([0x7C, 0x10, 0x40]);
        let all: String = outputs
            .iter()
            .map(|(g, _)| g.replace("keys: 3", ""))
            .collect::<Vec<_>>()
            .join(" ");
        for c in codes {
            for needle in [
                format!("{c}"),
                format!("{c:x}"),
                format!("{c:X}"),
                format!("{c:#x}"),
                format!("{c:#X}"),
            ] {
                // Single characters (e.g. "8" of 0x08) would also match the type names.
                if needle.len() > 1 {
                    assert!(!all.contains(&needle), "{needle} in {all}");
                }
            }
        }
        // The mouse button number of the probe (3) and of the binding (4) appear nowhere but
        // in the pinned key count.
        assert!(!all.contains('3') && !all.contains('4'), "{all}");
    }

    /// T018-D1: a generic modifier on a keyboard that sends no left/right device bits — left
    /// down, right down, left up, right up with only the generic flag — is released when the
    /// flag clears (not held until the watchdog).
    #[test]
    fn generic_modifier_without_device_bits_releases_when_flag_clears() {
        for (vk, generic, l, r) in [
            (0x10, FLAG_SHIFT, MAC_LSHIFT, MAC_RSHIFT),
            (0x11, FLAG_CONTROL, MAC_LCTRL, MAC_RCTRL),
            (0x12, FLAG_ALTERNATE, MAC_LOPTION, MAC_ROPTION),
        ] {
            for slot in [Slot::Ptt, Slot::Mute] {
                let mut b = KeyBindings::default();
                match slot {
                    Slot::Ptt => b.ptt = Some(Hotkey::Keyboard(vk)),
                    _ => b.mute = Some(Hotkey::Keyboard(vk)),
                }
                let (mut g, map) = guard(b);
                let fc = EV_FLAGS_CHANGED;
                let (l, r) = (i64::from(l), i64::from(r));
                assert_eq!(
                    feed(&mut g, key(&map, fc, l, false, generic)),
                    [(slot, true)]
                );
                assert_eq!(feed(&mut g, key(&map, fc, r, false, generic)), []);
                assert_eq!(
                    feed(&mut g, key(&map, fc, l, false, generic)),
                    [],
                    "left up, right still down: generic flag still set"
                );
                assert_eq!(
                    feed(&mut g, key(&map, fc, r, false, 0)),
                    [(slot, false)],
                    "{vk:#x}: released when the flag clears"
                );
                // Pressed again: a new edge (nothing was left held).
                assert_eq!(
                    feed(&mut g, key(&map, fc, r, false, generic)),
                    [(slot, true)]
                );
                assert_eq!(feed(&mut g, key(&map, fc, r, false, 0)), [(slot, false)]);
            }
        }
        // The release names every bound key of the modifier, and only bound ones.
        let map = MacMap::new(&KeyBindings {
            ptt: Some(Hotkey::Keyboard(0x12)),
            ..KeyBindings::default()
        });
        assert_eq!(
            key(&map, EV_FLAGS_CHANGED, i64::from(MAC_LOPTION), false, 0),
            TapInput::KeyboardRelease {
                vks: [Some(0xA4), Some(0xA5)]
            }
        );
        let map = MacMap::new(&KeyBindings {
            ptt: Some(Hotkey::Keyboard(0xA5)),
            mute: Some(Hotkey::Keyboard(0x10)),
            ..KeyBindings::default()
        });
        assert_eq!(
            key(
                &map,
                EV_FLAGS_CHANGED,
                i64::from(MAC_ROPTION),
                false,
                FLAG_SHIFT
            ),
            TapInput::KeyboardRelease {
                vks: [None, Some(0xA5)]
            },
            "Option up (Shift still down): only the bound Option key"
        );
        // Side-specific bindings in two slots: both released when the modifier is fully up.
        let (mut g, map) = guard(KeyBindings {
            ptt: Some(Hotkey::Keyboard(0xA0)),
            mute: Some(Hotkey::Keyboard(0xA1)),
            ..KeyBindings::default()
        });
        let fc = EV_FLAGS_CHANGED;
        let (l, r) = (i64::from(MAC_LSHIFT), i64::from(MAC_RSHIFT));
        assert_eq!(
            feed(&mut g, key(&map, fc, l, false, FLAG_SHIFT)),
            [(Slot::Ptt, true)]
        );
        assert_eq!(
            feed(&mut g, key(&map, fc, r, false, FLAG_SHIFT)),
            [(Slot::Mute, true)]
        );
        let mut both = feed(&mut g, key(&map, fc, l, false, 0));
        both.sort_by_key(|(s, _)| *s as u8);
        assert_eq!(both, [(Slot::Ptt, false), (Slot::Mute, false)]);
    }

    /// T018-D3: an unbound "flags changed" event reads no flags; left/right clicks read
    /// neither the button field nor the key code (they are decoded from the event type).
    #[test]
    fn unbound_modifiers_and_left_right_clicks_read_nothing_more() {
        let map = MacMap::new(&KeyBindings {
            ptt: Some(Hotkey::Keyboard(0x12)), // Option
            mute: Some(Hotkey::Mouse(1)),
            deafen: Some(Hotkey::Mouse(2)),
        });
        for code in [
            MAC_LSHIFT, MAC_RSHIFT, MAC_LCTRL, 0x37, /* Command */
            0x00,
        ] {
            let i = decode(
                &map,
                EV_FLAGS_CHANGED,
                || i64::from(code),
                || panic!("repeat read"),
                || panic!("flags read"),
                || panic!("button read"),
            );
            assert_eq!(i, TapInput::Ignore, "{code:#x}");
        }
        for (ty, want) in [
            (EV_LEFT_DOWN, raw_mouse_flags(0, true)),
            (EV_LEFT_UP, raw_mouse_flags(0, false)),
            (EV_RIGHT_DOWN, raw_mouse_flags(1, true)),
            (EV_RIGHT_UP, raw_mouse_flags(1, false)),
        ] {
            let i = decode(
                &map,
                ty,
                || panic!("key code read"),
                || panic!("repeat read"),
                || panic!("flags read"),
                || panic!("button read"),
            );
            assert_eq!(i, TapInput::Mouse { button_flags: want }, "{ty}");
        }
        let (mut g, _) = guard(KeyBindings {
            mute: Some(Hotkey::Mouse(1)),
            deafen: Some(Hotkey::Mouse(2)),
            ..KeyBindings::default()
        });
        let click = |ty| decode(&map, ty, || 0, || false, || 0, || 0);
        assert_eq!(feed(&mut g, click(EV_RIGHT_DOWN)), [(Slot::Deafen, true)]);
        assert_eq!(feed(&mut g, click(EV_LEFT_DOWN)), [(Slot::Mute, true)]);
        assert_eq!(feed(&mut g, click(EV_RIGHT_UP)), [(Slot::Deafen, false)]);
        assert_eq!(feed(&mut g, click(EV_LEFT_UP)), [(Slot::Mute, false)]);
    }

    fn facts(result: i32) -> SliceFacts {
        SliceFacts {
            result,
            port_valid: true,
            source_valid: true,
            tap_enabled: true,
            panicked: false,
        }
    }

    /// T018-O1: the run-loop result is never ignored. A loop with no source left, an invalid
    /// port/source or a caught panic gives up at once; early returns give up after a bound;
    /// a tap that stays disabled is re-enabled a bounded number of times, then given up.
    #[test]
    fn slice_guard_fails_closed_instead_of_spinning() {
        let mut g = SliceGuard::default();
        for r in [RUN_HANDLED_SOURCE, RUN_TIMED_OUT] {
            assert_eq!(g.after_slice(facts(r)), SliceAction::Continue, "{r}");
        }
        // No source left: every later slice would return at once.
        assert_eq!(
            SliceGuard::default().after_slice(facts(RUN_FINISHED)),
            SliceAction::FailClosed
        );
        for f in [
            SliceFacts {
                port_valid: false,
                ..facts(RUN_TIMED_OUT)
            },
            SliceFacts {
                source_valid: false,
                ..facts(RUN_HANDLED_SOURCE)
            },
            SliceFacts {
                panicked: true,
                ..facts(RUN_HANDLED_SOURCE)
            },
            SliceFacts {
                port_valid: false,
                tap_enabled: false,
                ..facts(RUN_TIMED_OUT)
            },
        ] {
            assert_eq!(
                SliceGuard::default().after_slice(f),
                SliceAction::FailClosed,
                "{f:?}"
            );
        }
        // Stopped / unknown results: tolerated a bounded number of times in a row only.
        for early in [RUN_STOPPED, 0, 7, -1] {
            let mut g = SliceGuard::default();
            for n in 1..MAX_EARLY_SLICES {
                assert_eq!(g.after_slice(facts(early)), SliceAction::Continue, "{n}");
            }
            assert_eq!(g.after_slice(facts(early)), SliceAction::FailClosed);
        }
        // A normal slice in between resets the count.
        let mut g = SliceGuard::default();
        for _ in 0..3 {
            for _ in 1..MAX_EARLY_SLICES {
                assert_eq!(g.after_slice(facts(RUN_STOPPED)), SliceAction::Continue);
            }
            assert_eq!(g.after_slice(facts(RUN_TIMED_OUT)), SliceAction::Continue);
        }
        // Disabled tap: re-enabled, then given up if it stays disabled.
        let disabled = SliceFacts {
            tap_enabled: false,
            ..facts(RUN_TIMED_OUT)
        };
        let mut g = SliceGuard::default();
        for _ in 0..MAX_DISABLED_SLICES {
            assert_eq!(g.after_slice(disabled), SliceAction::ReEnable);
        }
        assert_eq!(g.after_slice(disabled), SliceAction::FailClosed);
        // Enabled again in between: the count starts over.
        let mut g = SliceGuard::default();
        for _ in 0..5 {
            assert_eq!(g.after_slice(disabled), SliceAction::ReEnable);
            assert_eq!(g.after_slice(facts(RUN_TIMED_OUT)), SliceAction::Continue);
        }
        const { assert!(MAX_EARLY_SLICES >= 2 && MAX_DISABLED_SLICES >= 1) };
    }
}
