//! Raw Input (`RIDEV_INPUTSINK`) push-to-talk and hotkeys. Owner: T011.
//!
//! - Registration is per device class and **only if a configured binding needs it**: no
//!   hotkey configured (the default) → no Raw Input registration at all; only mouse bindings →
//!   only the mouse is registered. Keys are not consumed (`RIDEV_NOLEGACY` is not used), so the
//!   game still receives them.
//! - Every report is reduced by [`KeyFilter`] immediately, on the platform thread: a report
//!   that does not match a configured binding is dropped without being stored, counted or
//!   logged. What leaves this module is only `(Slot, pressed)`.
//! - Mouse side buttons (XBUTTON1/2 = `Hotkey::Mouse(4/5)`) report press and release.
//! - Generic modifier bindings (`VK_SHIFT`, `VK_CONTROL`, `VK_MENU`) match both left and right
//!   keys; the slot is released when the last matching key goes up.
//! - Raw Input from an **elevated** foreground process does not reach a non-elevated
//!   application (UIPI). SefaVoice is never elevated; see [`crate::message_window`] for the
//!   elevated-foreground detection.
//! - **Registration is per process and per device class (HID usage), not per window.** The
//!   last `RegisterRawInputDevices` call for a class in this process wins, and `RIDEV_REMOVE`
//!   removes the class for the whole process. winit (eframe) registers keyboard and mouse for
//!   its own window when its event loop is created (`DeviceEvents::WhenFocused`). Ordering
//!   dependency: the platform thread is started from the eframe creation callback, i.e.
//!   **after** winit registered, so our `RIDEV_INPUTSINK` registration replaces winit's for the
//!   classes a binding needs (winit then gets no raw device events for them; egui does not
//!   need them). If winit re-registered later (e.g. a device-event filter change), ours would
//!   be replaced and no hotkey would arrive — the PTT watchdog
//!   ([`crate::message_window::InputGuard`]) still closes a held PTT. On rebinding or exit a
//!   class is removed **only if the current registration targets our window**
//!   ([`rebind_plan`]): a registration the app did not create is never removed.
//!
//! [`KeyFilter`] and the decoders are pure and unit-tested on every OS.

use sv_core::settings::Hotkey;

/// Hotkey slot (what a matching key does).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// Push-to-talk.
    Ptt,
    /// Mute toggle.
    Mute,
    /// Deafen toggle.
    Deafen,
}

const SLOTS: [Slot; 3] = [Slot::Ptt, Slot::Mute, Slot::Deafen];

/// Configured bindings (already validated by the settings store).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyBindings {
    /// PTT key (only set when PTT mode is on).
    pub ptt: Option<Hotkey>,
    /// Mute toggle.
    pub mute: Option<Hotkey>,
    /// Deafen toggle.
    pub deafen: Option<Hotkey>,
}

impl core::fmt::Debug for KeyBindings {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Key codes are not printed.
        f.debug_struct("KeyBindings")
            .field("ptt", &self.ptt.is_some())
            .field("mute", &self.mute.is_some())
            .field("deafen", &self.deafen.is_some())
            .finish()
    }
}

impl KeyBindings {
    /// From settings: PTT is bound only when PTT mode is enabled.
    pub fn from_settings(v: &sv_core::settings::VoiceSettings) -> Self {
        Self {
            ptt: v.ptt_key.filter(|_| v.ptt.enabled),
            mute: v.mute_key,
            deafen: v.deafen_key,
        }
    }

    fn get(&self, s: Slot) -> Option<Hotkey> {
        match s {
            Slot::Ptt => self.ptt,
            Slot::Mute => self.mute,
            Slot::Deafen => self.deafen,
        }
    }

    /// A keyboard binding exists.
    pub fn needs_keyboard(&self) -> bool {
        SLOTS
            .iter()
            .any(|s| matches!(self.get(*s), Some(Hotkey::Keyboard(_))))
    }

    /// A mouse binding exists.
    pub fn needs_mouse(&self) -> bool {
        SLOTS
            .iter()
            .any(|s| matches!(self.get(*s), Some(Hotkey::Mouse(_))))
    }
}

/// Device classes a set of bindings needs Raw Input for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceClasses {
    /// Keyboard (HID generic desktop / keyboard).
    pub keyboard: bool,
    /// Mouse (HID generic desktop / mouse).
    pub mouse: bool,
}

impl DeviceClasses {
    /// Neither class.
    pub const NONE: Self = Self {
        keyboard: false,
        mouse: false,
    };

    /// Any class.
    pub const fn any(self) -> bool {
        self.keyboard || self.mouse
    }
}

impl KeyBindings {
    /// Device classes these bindings need.
    pub fn classes(&self) -> DeviceClasses {
        DeviceClasses {
            keyboard: self.needs_keyboard(),
            mouse: self.needs_mouse(),
        }
    }
}

/// What to (un)register when bindings change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RebindPlan {
    /// Register (or re-register: overwrites, so no removal is needed) for our window.
    pub register: DeviceClasses,
    /// Remove (`RIDEV_REMOVE`, process-wide).
    pub remove: DeviceClasses,
}

/// Rebinding decision. `old`/`new`: classes needed before/after; `owned`: classes whose
/// current process-wide registration targets **our** window. A class is removed only if it is
/// no longer needed **and** we own its registration (removing someone else's, e.g. winit's,
/// would silently break it).
pub const fn rebind_plan(
    old: DeviceClasses,
    new: DeviceClasses,
    owned: DeviceClasses,
) -> RebindPlan {
    RebindPlan {
        register: new,
        remove: DeviceClasses {
            keyboard: old.keyboard && !new.keyboard && owned.keyboard,
            mouse: old.mouse && !new.mouse && owned.mouse,
        },
    }
}

/// Virtual key whose physical state confirms a held binding (`GetAsyncKeyState`; PTT
/// watchdog). Mouse buttons 1–5 → `VK_LBUTTON`, `VK_RBUTTON`, `VK_MBUTTON`, `VK_XBUTTON1/2`;
/// keyboard keys → themselves (generic modifiers report either side). `None`: no valid key.
pub const fn probe_vk(k: Hotkey) -> Option<u16> {
    match k {
        Hotkey::Mouse(1) => Some(0x01),
        Hotkey::Mouse(2) => Some(0x02),
        Hotkey::Mouse(3) => Some(0x04),
        Hotkey::Mouse(4) => Some(0x05),
        Hotkey::Mouse(5) => Some(0x06),
        Hotkey::Mouse(_) => None,
        Hotkey::Keyboard(vk) if vk >= 0x07 && vk <= 0xFE => Some(vk),
        Hotkey::Keyboard(_) => None,
    }
}

/// Alt keys (`VK_MENU`, `VK_LMENU`, `VK_RMENU`; normalised reports are side-specific).
pub const fn is_alt_vk(vk: u16) -> bool {
    matches!(vk, VK_MENU | VK_LMENU | VK_RMENU)
}

/// One decoded Raw Input report (stack value, dropped right after filtering). `Debug` prints
/// no key code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RawReport {
    /// `RAWKEYBOARD` fields.
    Keyboard {
        /// `VKey`.
        vkey: u16,
        /// `MakeCode`.
        make_code: u16,
        /// `Flags`.
        flags: u16,
    },
    /// `RAWMOUSE.usButtonFlags`.
    Mouse {
        /// Button transition flags.
        button_flags: u16,
    },
}

impl core::fmt::Debug for RawReport {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Keyboard { .. } => "Keyboard(..)",
            Self::Mouse { .. } => "Mouse(..)",
        })
    }
}

/// `VK_SHIFT`, `VK_CONTROL`, `VK_MENU` and their left/right variants.
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;
/// Right-shift scan code (`VK_SHIFT` reports do not say which side).
const SC_RSHIFT: u16 = 0x36;

/// `RAWKEYBOARD.Flags` bits.
pub const RI_KEY_BREAK: u16 = 0x01;
/// `RAWKEYBOARD.Flags`: E0 prefix.
pub const RI_KEY_E0: u16 = 0x02;

/// Normalises a raw keyboard report to a side-specific virtual key. `None` for fake/invalid
/// reports (`VKey` 0xFF is sent for escape-sequence parts).
pub const fn normalize_vk(vkey: u16, make_code: u16, flags: u16) -> Option<u16> {
    let e0 = flags & RI_KEY_E0 != 0;
    match vkey {
        0 | 0xFF => None,
        VK_SHIFT => Some(if make_code == SC_RSHIFT {
            VK_RSHIFT
        } else {
            VK_LSHIFT
        }),
        VK_CONTROL => Some(if e0 { VK_RCONTROL } else { VK_LCONTROL }),
        VK_MENU => Some(if e0 { VK_RMENU } else { VK_LMENU }),
        v => Some(v),
    }
}

/// Bit for a normalised key within a binding: generic modifiers have two physical keys.
const fn key_bit(binding_vk: u16, vk: u16) -> Option<u8> {
    if binding_vk == vk {
        return Some(1);
    }
    match (binding_vk, vk) {
        (VK_SHIFT, VK_LSHIFT) | (VK_CONTROL, VK_LCONTROL) | (VK_MENU, VK_LMENU) => Some(1),
        (VK_SHIFT, VK_RSHIFT) | (VK_CONTROL, VK_RCONTROL) | (VK_MENU, VK_RMENU) => Some(2),
        _ => None,
    }
}

/// `RAWMOUSE.usButtonFlags` down bit for button `n` (1–5); the up bit is the next one.
const fn mouse_down_bit(n: u8) -> u16 {
    1u16 << ((n.saturating_sub(1) as u16) * 2)
}

/// Reduces raw reports to slot edges. Holds only a per-slot "which matching key is down"
/// bitmask; nothing about other keys.
#[derive(Debug, Clone, Default)]
pub struct KeyFilter {
    bindings: KeyBindings,
    held: [u8; 3],
}

const fn idx(s: Slot) -> usize {
    match s {
        Slot::Ptt => 0,
        Slot::Mute => 1,
        Slot::Deafen => 2,
    }
}

impl KeyFilter {
    /// New filter.
    pub fn new(bindings: KeyBindings) -> Self {
        Self {
            bindings,
            held: [0; 3],
        }
    }

    /// Current bindings.
    pub const fn bindings(&self) -> KeyBindings {
        self.bindings
    }

    /// Forgets held keys (input lost / re-registration).
    pub fn reset(&mut self) {
        self.held = [0; 3];
    }

    fn update(&mut self, s: Slot, bit: u8, down: bool, out: &mut dyn FnMut(Slot, bool)) {
        let Some(h) = self.held.get_mut(idx(s)) else {
            return;
        };
        let was = *h != 0;
        if down {
            *h |= bit;
        } else {
            *h &= !bit;
        }
        let now = *h != 0;
        if was != now {
            out(s, now);
        }
    }

    /// A configured slot is held (as far as this filter saw).
    pub fn held(&self, s: Slot) -> bool {
        self.held.get(idx(s)).is_some_and(|h| *h != 0)
    }

    /// A raw keyboard report (`RAWKEYBOARD` fields). Edges of configured slots go to `out`;
    /// auto-repeat produces no edge.
    pub fn keyboard(
        &mut self,
        vkey: u16,
        make_code: u16,
        flags: u16,
        out: &mut dyn FnMut(Slot, bool),
    ) {
        let Some(vk) = normalize_vk(vkey, make_code, flags) else {
            return;
        };
        let down = flags & RI_KEY_BREAK == 0;
        for s in SLOTS {
            if let Some(Hotkey::Keyboard(b)) = self.bindings.get(s)
                && let Some(bit) = key_bit(b, vk)
            {
                self.update(s, bit, down, out);
            }
        }
    }

    /// A raw mouse report (`RAWMOUSE.usButtonFlags`). Movement-only reports cost one branch.
    pub fn mouse(&mut self, button_flags: u16, out: &mut dyn FnMut(Slot, bool)) {
        if button_flags == 0 {
            return;
        }
        for s in SLOTS {
            if let Some(Hotkey::Mouse(n)) = self.bindings.get(s)
                && (1..=5).contains(&n)
            {
                let down = mouse_down_bit(n);
                let up = down << 1;
                if button_flags & down != 0 {
                    self.update(s, 1, true, out);
                }
                if button_flags & up != 0 {
                    self.update(s, 1, false, out);
                }
            }
        }
    }
}

#[cfg(windows)]
pub use self::win::{owned_classes, read_input, rebind};

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::Input::{
        GetRawInputData, GetRegisteredRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
        RegisterRawInputDevices,
    };

    use super::{DeviceClasses, KeyBindings, RawReport, rebind_plan};

    /// HID usage page "generic desktop" and usages mouse / keyboard.
    const PAGE_GENERIC: u16 = 0x01;
    const USAGE_MOUSE: u16 = 0x02;
    const USAGE_KEYBOARD: u16 = 0x06;

    fn devices(c: DeviceClasses, hwnd: HWND, remove: bool) -> Vec<RAWINPUTDEVICE> {
        let mut v = Vec::with_capacity(2);
        let flags = if remove {
            RIDEV_REMOVE
        } else {
            RIDEV_INPUTSINK
        };
        // With RIDEV_REMOVE the target must be null.
        let target = if remove { HWND::default() } else { hwnd };
        if c.keyboard {
            v.push(RAWINPUTDEVICE {
                usUsagePage: PAGE_GENERIC,
                usUsage: USAGE_KEYBOARD,
                dwFlags: flags,
                hwndTarget: target,
            });
        }
        if c.mouse {
            v.push(RAWINPUTDEVICE {
                usUsagePage: PAGE_GENERIC,
                usUsage: USAGE_MOUSE,
                dwFlags: flags,
                hwndTarget: target,
            });
        }
        v
    }

    fn call(list: &[RAWINPUTDEVICE]) -> bool {
        if list.is_empty() {
            return true;
        }
        let Ok(size) = u32::try_from(core::mem::size_of::<RAWINPUTDEVICE>()) else {
            return false;
        };
        // SAFETY: `list` is a valid slice of initialised RAWINPUTDEVICE for the call.
        unsafe { RegisterRawInputDevices(list, size) }.is_ok()
    }

    /// Classes whose current process-wide registration targets `hwnd`.
    pub fn owned_classes(hwnd: HWND) -> DeviceClasses {
        let mut list = [RAWINPUTDEVICE::default(); 16];
        let mut n = u32::try_from(list.len()).unwrap_or(0);
        let Ok(size) = u32::try_from(core::mem::size_of::<RAWINPUTDEVICE>()) else {
            return DeviceClasses::NONE;
        };
        // SAFETY: `list` is writable for `n` entries of `size` bytes; on success the call
        // writes at most `n` entries and returns their count (`u32::MAX` on failure, e.g. more
        // than 16 registrations: then nothing is treated as ours and nothing is removed).
        let got = unsafe { GetRegisteredRawInputDevices(Some(list.as_mut_ptr()), &mut n, size) };
        let mut owned = DeviceClasses::NONE;
        if got == u32::MAX {
            return owned;
        }
        for d in list.iter().take(got as usize) {
            if d.usUsagePage == PAGE_GENERIC && d.hwndTarget == hwnd {
                if d.usUsage == USAGE_KEYBOARD {
                    owned.keyboard = true;
                } else if d.usUsage == USAGE_MOUSE {
                    owned.mouse = true;
                }
            }
        }
        owned
    }

    /// Moves the registration from `old` to `new` bindings for `hwnd`: registers what `new`
    /// needs, removes only what is no longer needed **and** still ours ([`rebind_plan`]).
    /// Returns whether the registration of `new` succeeded.
    pub fn rebind(old: &KeyBindings, new: &KeyBindings, hwnd: HWND) -> bool {
        let plan = rebind_plan(old.classes(), new.classes(), owned_classes(hwnd));
        let _ = call(&devices(plan.remove, HWND::default(), true));
        call(&devices(plan.register, hwnd, false))
    }

    /// Decodes one `WM_INPUT` (`lparam` = `HRAWINPUT`). The report lives in a stack buffer
    /// and is discarded by the caller after filtering.
    pub fn read_input(lparam: LPARAM) -> Option<RawReport> {
        let mut raw = RAWINPUT::default();
        let mut size = u32::try_from(core::mem::size_of::<RAWINPUT>()).ok()?;
        let header = u32::try_from(core::mem::size_of::<RAWINPUTHEADER>()).ok()?;
        // SAFETY: `raw` is a writable RAWINPUT of `size` bytes (keyboard and mouse reports fit;
        // HID reports, which may be larger, are not registered). The call fails rather than
        // overflow if the report does not fit.
        let n = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as *mut core::ffi::c_void),
                RID_INPUT,
                Some((&raw mut raw).cast()),
                &mut size,
                header,
            )
        };
        if n == u32::MAX || n == 0 {
            return None;
        }
        match raw.header.dwType {
            t if t == RIM_TYPEKEYBOARD.0 => {
                // SAFETY: the header says the union holds a keyboard report.
                let k = unsafe { raw.data.keyboard };
                Some(RawReport::Keyboard {
                    vkey: k.VKey,
                    make_code: k.MakeCode,
                    flags: k.Flags,
                })
            }
            t if t == RIM_TYPEMOUSE.0 => {
                // SAFETY: the header says the union holds a mouse report; the button-flags
                // view of the inner union is always initialised for mouse reports.
                let button_flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags };
                Some(RawReport::Mouse { button_flags })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn run(f: &mut KeyFilter, steps: &[(u16, u16, u16)]) -> Vec<(Slot, bool)> {
        let mut v = Vec::new();
        for (vk, make, flags) in steps {
            f.keyboard(*vk, *make, *flags, &mut |s, p| v.push((s, p)));
        }
        v
    }

    const F13: u16 = 0x7C;
    const DOWN: u16 = 0;
    const UP: u16 = RI_KEY_BREAK;

    #[test]
    fn default_settings_register_nothing() {
        let b = KeyBindings::from_settings(&sv_core::settings::VoiceSettings::default());
        assert!(!b.needs_keyboard() && !b.needs_mouse());
        // A PTT key without PTT mode is not bound.
        let v = sv_core::settings::VoiceSettings {
            ptt_key: Some(Hotkey::Keyboard(F13)),
            ..Default::default()
        };
        assert_eq!(KeyBindings::from_settings(&v).ptt, None);
    }

    #[test]
    fn only_configured_keys_produce_edges_and_repeat_is_suppressed() {
        let mut f = KeyFilter::new(KeyBindings {
            ptt: Some(Hotkey::Keyboard(F13)),
            ..KeyBindings::default()
        });
        let out = run(
            &mut f,
            &[
                (0x41, 0x1E, DOWN), // 'A' — ignored
                (F13, 0x64, DOWN),
                (F13, 0x64, DOWN), // auto-repeat
                (F13, 0x64, DOWN),
                (0x41, 0x1E, UP),
                (F13, 0x64, UP),
                (F13, 0x64, UP), // stray
                (0xFF, 0, DOWN), // fake key
            ],
        );
        assert_eq!(out, [(Slot::Ptt, true), (Slot::Ptt, false)]);
    }

    #[test]
    fn generic_modifier_matches_both_sides() {
        let mut f = KeyFilter::new(KeyBindings {
            ptt: Some(Hotkey::Keyboard(VK_CONTROL)),
            ..KeyBindings::default()
        });
        let out = run(
            &mut f,
            &[
                (VK_CONTROL, 0x1D, DOWN),           // left ctrl
                (VK_CONTROL, 0x1D, RI_KEY_E0),      // right ctrl down
                (VK_CONTROL, 0x1D, UP),             // left up: still held
                (VK_CONTROL, 0x1D, RI_KEY_E0 | UP), // right up: released
            ],
        );
        assert_eq!(out, [(Slot::Ptt, true), (Slot::Ptt, false)]);
        // Side-specific binding: only that side.
        let mut f = KeyFilter::new(KeyBindings {
            mute: Some(Hotkey::Keyboard(VK_RSHIFT)),
            ..KeyBindings::default()
        });
        let out = run(
            &mut f,
            &[
                (VK_SHIFT, 0x2A, DOWN),
                (VK_SHIFT, SC_RSHIFT, DOWN),
                (VK_SHIFT, SC_RSHIFT, UP),
            ],
        );
        assert_eq!(out, [(Slot::Mute, true), (Slot::Mute, false)]);
    }

    /// L7: with a generic modifier binding, "left up while right still held" keeps the slot
    /// held; only the last matching key going up releases it (checked step by step).
    #[test]
    fn generic_modifier_left_up_while_right_held_keeps_slot() {
        let mut f = KeyFilter::new(KeyBindings {
            ptt: Some(Hotkey::Keyboard(VK_MENU)),
            ..KeyBindings::default()
        });
        assert_eq!(run(&mut f, &[(VK_MENU, 0x38, DOWN)]), [(Slot::Ptt, true)]);
        assert_eq!(run(&mut f, &[(VK_MENU, 0x38, RI_KEY_E0)]), []);
        assert_eq!(
            run(&mut f, &[(VK_MENU, 0x38, UP)]),
            [],
            "left up, right still held"
        );
        assert!(f.held(Slot::Ptt));
        assert_eq!(
            run(&mut f, &[(VK_MENU, 0x38, RI_KEY_E0 | UP)]),
            [(Slot::Ptt, false)]
        );
        assert!(!f.held(Slot::Ptt));
        // Same the other way round (right up first).
        run(&mut f, &[(VK_MENU, 0x38, DOWN), (VK_MENU, 0x38, RI_KEY_E0)]);
        assert_eq!(run(&mut f, &[(VK_MENU, 0x38, RI_KEY_E0 | UP)]), []);
        assert_eq!(run(&mut f, &[(VK_MENU, 0x38, UP)]), [(Slot::Ptt, false)]);
    }

    /// L4: only classes no longer needed **and** still ours are removed.
    #[test]
    fn rebind_never_removes_a_registration_we_do_not_own() {
        let kb = DeviceClasses {
            keyboard: true,
            mouse: false,
        };
        let ms = DeviceClasses {
            keyboard: false,
            mouse: true,
        };
        let both = DeviceClasses {
            keyboard: true,
            mouse: true,
        };
        let none = DeviceClasses::NONE;
        // Keyboard → mouse, keyboard registration still ours: removed.
        let p = rebind_plan(kb, ms, both);
        assert_eq!(p.register, ms);
        assert_eq!(p.remove, kb);
        // Keyboard registration was taken over (e.g. by winit): not removed.
        let p = rebind_plan(kb, ms, ms);
        assert_eq!(p.remove, none);
        // Still needed: re-registered (overwrite), never removed.
        let p = rebind_plan(both, both, both);
        assert_eq!(p.register, both);
        assert_eq!(p.remove, none);
        // Exit / no bindings: remove only what is ours.
        let p = rebind_plan(both, none, kb);
        assert_eq!(p.register, none);
        assert_eq!(p.remove, kb);
        assert!(!none.any() && kb.any() && ms.any());
        assert_eq!(
            KeyBindings {
                ptt: Some(Hotkey::Mouse(4)),
                mute: Some(Hotkey::Keyboard(F13)),
                deafen: None
            }
            .classes(),
            both
        );
    }

    #[test]
    fn probe_keys_for_the_watchdog() {
        assert_eq!(probe_vk(Hotkey::Mouse(1)), Some(0x01));
        assert_eq!(probe_vk(Hotkey::Mouse(3)), Some(0x04), "VK_MBUTTON");
        assert_eq!(probe_vk(Hotkey::Mouse(4)), Some(0x05), "VK_XBUTTON1");
        assert_eq!(probe_vk(Hotkey::Mouse(5)), Some(0x06), "VK_XBUTTON2");
        assert_eq!(probe_vk(Hotkey::Mouse(6)), None);
        assert_eq!(probe_vk(Hotkey::Keyboard(F13)), Some(F13));
        assert_eq!(probe_vk(Hotkey::Keyboard(VK_SHIFT)), Some(VK_SHIFT));
        assert_eq!(probe_vk(Hotkey::Keyboard(0)), None);
        assert_eq!(probe_vk(Hotkey::Keyboard(0x01)), None);
        assert_eq!(probe_vk(Hotkey::Keyboard(0xFF)), None);
        assert!(is_alt_vk(VK_MENU) && is_alt_vk(VK_LMENU) && is_alt_vk(VK_RMENU));
        assert!(!is_alt_vk(VK_CONTROL) && !is_alt_vk(F13));
    }

    #[test]
    fn mouse_side_buttons() {
        let mut f = KeyFilter::new(KeyBindings {
            ptt: Some(Hotkey::Mouse(4)),
            deafen: Some(Hotkey::Mouse(5)),
            ..KeyBindings::default()
        });
        let mut v = Vec::new();
        let mut push = |s, p| v.push((s, p));
        f.mouse(0, &mut push); // movement only
        f.mouse(0x0001 | 0x0002, &mut push); // left click down+up: not bound
        f.mouse(0x0040, &mut push); // XBUTTON1 down
        f.mouse(0x0100, &mut push); // XBUTTON2 down
        f.mouse(0x0080 | 0x0200, &mut push); // both up in one report
        assert_eq!(
            v,
            [
                (Slot::Ptt, true),
                (Slot::Deafen, true),
                (Slot::Ptt, false),
                (Slot::Deafen, false)
            ]
        );
        let b = f.bindings();
        assert!(b.needs_mouse() && !b.needs_keyboard());
    }

    #[test]
    fn reset_forgets_held_keys() {
        let mut f = KeyFilter::new(KeyBindings {
            ptt: Some(Hotkey::Keyboard(F13)),
            ..KeyBindings::default()
        });
        assert_eq!(run(&mut f, &[(F13, 0x64, DOWN)]), [(Slot::Ptt, true)]);
        f.reset();
        // The next down is a fresh press; the missed up is not invented here (the hub
        // releases PTT on InputLost).
        assert_eq!(run(&mut f, &[(F13, 0x64, DOWN)]), [(Slot::Ptt, true)]);
    }

    #[test]
    fn normalisation() {
        assert_eq!(normalize_vk(VK_SHIFT, 0x2A, 0), Some(VK_LSHIFT));
        assert_eq!(normalize_vk(VK_SHIFT, SC_RSHIFT, 0), Some(VK_RSHIFT));
        assert_eq!(normalize_vk(VK_CONTROL, 0x1D, RI_KEY_E0), Some(VK_RCONTROL));
        assert_eq!(normalize_vk(VK_MENU, 0x38, 0), Some(VK_LMENU));
        assert_eq!(normalize_vk(0xFF, 0, 0), None);
        assert_eq!(normalize_vk(F13, 0x64, 0), Some(F13));
    }

    #[test]
    fn debug_hides_key_codes() {
        let b = KeyBindings {
            ptt: Some(Hotkey::Keyboard(0x7C)),
            mute: Some(Hotkey::Mouse(4)),
            deafen: None,
        };
        let s = format!("{b:?} {:?}", KeyFilter::new(b));
        assert!(
            !s.contains("124") && !s.contains("7C") && !s.contains("Keyboard"),
            "{s}"
        );
        assert!(!s.contains("Mouse("), "{s}");
    }
}
