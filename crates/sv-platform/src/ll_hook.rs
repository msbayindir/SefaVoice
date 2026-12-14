//! Optional low-level hook fallback (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`). **Default off**
//! (`[platform] ll_hook_fallback = false`). Owner: T011.
//!
//! Only for games where Raw Input does not deliver (`DOĞRULANMADI`, T011-GC). Runs on its own
//! thread with its own message loop (LL hooks are called on the installing thread). The hook
//! procedure reduces the report with the same [`KeyFilter`] as Raw Input, posts a matching
//! edge to the platform window (`PostMessageW`, non-blocking) and **always** calls
//! `CallNextHookEx` — keys are never consumed, nothing is stored or logged, and the procedure
//! does O(1) work so it stays far below the system's `LowLevelHooksTimeout`. Raw Input stays
//! registered as well; duplicate edges are merged by `sv_engine::events::HotkeyRouter`.
//! When the platform thread declares input lost (lock, desktop switch, elevated foreground, PTT
//! watchdog) it posts [`crate::message_window::WM_SV_LL_RESET`] so this filter forgets held
//! keys as well (otherwise the next press would look like auto-repeat).

/// Converts low-level keyboard flags (`KBDLLHOOKSTRUCT.flags`) into Raw Input keyboard flags
/// (`RI_KEY_BREAK`, `RI_KEY_E0`).
pub const fn ll_to_raw_flags(ll_flags: u32) -> u16 {
    const LLKHF_EXTENDED: u32 = 0x01;
    const LLKHF_UP: u32 = 0x80;
    let mut f = 0u16;
    if ll_flags & LLKHF_UP != 0 {
        f |= crate::raw_input::RI_KEY_BREAK;
    }
    if ll_flags & LLKHF_EXTENDED != 0 {
        f |= crate::raw_input::RI_KEY_E0;
    }
    f
}

/// Converts a low-level mouse message (`WM_*BUTTON*`, `mouseData` high word for X buttons) into
/// Raw Input button flags (`RI_MOUSE_*`). 0 for other messages.
pub const fn ll_mouse_to_raw_flags(msg: u32, mouse_data: u32) -> u16 {
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONDOWN: u32 = 0x0204;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_MBUTTONDOWN: u32 = 0x0207;
    const WM_MBUTTONUP: u32 = 0x0208;
    const WM_XBUTTONDOWN: u32 = 0x020B;
    const WM_XBUTTONUP: u32 = 0x020C;
    let x = (mouse_data >> 16) & 0xFFFF;
    match msg {
        WM_LBUTTONDOWN => 0x0001,
        WM_LBUTTONUP => 0x0002,
        WM_RBUTTONDOWN => 0x0004,
        WM_RBUTTONUP => 0x0008,
        WM_MBUTTONDOWN => 0x0010,
        WM_MBUTTONUP => 0x0020,
        WM_XBUTTONDOWN if x == 1 => 0x0040,
        WM_XBUTTONUP if x == 1 => 0x0080,
        WM_XBUTTONDOWN if x == 2 => 0x0100,
        WM_XBUTTONUP if x == 2 => 0x0200,
        _ => 0,
    }
}

#[cfg(windows)]
pub(crate) use self::win::LlHook;

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::thread::JoinHandle;
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
        PostMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
    };

    use super::{ll_mouse_to_raw_flags, ll_to_raw_flags};
    use crate::message_window::{WM_SV_HOTKEY, WM_SV_LL_RESET, slot_code};
    use crate::raw_input::{KeyBindings, KeyFilter, Slot};

    const HC_ACTION: i32 = 0;

    struct HookState {
        target: isize,
        filter: KeyFilter,
    }

    thread_local! {
        static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    fn forward(target: isize, s: Slot, pressed: bool) {
        // SAFETY: posting to the platform window by handle value; non-blocking, fails
        // harmlessly if the window is gone.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(target as *mut core::ffi::c_void)),
                WM_SV_HOTKEY,
                WPARAM(slot_code(s)),
                LPARAM(isize::from(pressed)),
            )
        };
    }

    unsafe extern "system" fn keyboard_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code == HC_ACTION && l.0 != 0 {
            // SAFETY: for HC_ACTION, `lparam` points to a KBDLLHOOKSTRUCT valid for this call.
            let k = unsafe { *(l.0 as *const KBDLLHOOKSTRUCT) };
            HOOK.with(|h| {
                if let Ok(mut g) = h.try_borrow_mut()
                    && let Some(st) = g.as_mut()
                {
                    let target = st.target;
                    let vk = u16::try_from(k.vkCode).unwrap_or(0);
                    let make = u16::try_from(k.scanCode).unwrap_or(0);
                    st.filter
                        .keyboard(vk, make, ll_to_raw_flags(k.flags.0), &mut |s, p| {
                            forward(target, s, p);
                        });
                }
            });
        }
        // SAFETY: always pass the event on (never consumed).
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    unsafe extern "system" fn mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        if code == HC_ACTION && l.0 != 0 {
            // SAFETY: for HC_ACTION, `lparam` points to an MSLLHOOKSTRUCT valid for this call.
            let m = unsafe { *(l.0 as *const MSLLHOOKSTRUCT) };
            let flags = u32::try_from(w.0).map_or(0, |msg| ll_mouse_to_raw_flags(msg, m.mouseData));
            if flags != 0 {
                HOOK.with(|h| {
                    if let Ok(mut g) = h.try_borrow_mut()
                        && let Some(st) = g.as_mut()
                    {
                        let target = st.target;
                        st.filter.mouse(flags, &mut |s, p| forward(target, s, p));
                    }
                });
            }
        }
        // SAFETY: always pass the event on (never consumed).
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    /// Running hook thread; dropping it removes the hooks and joins the thread.
    pub(crate) struct LlHook {
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    }

    impl LlHook {
        /// Installs the hooks needed by `b` on a new thread; edges are posted to `target`.
        pub(crate) fn start(b: KeyBindings, target: HWND) -> Option<Self> {
            let raw = target.0 as isize;
            let (tx, rx) = std::sync::mpsc::sync_channel::<Option<u32>>(1);
            let thread = std::thread::Builder::new()
                .name("sv-ll-hook".to_owned())
                .spawn(move || {
                    HOOK.with(|h| {
                        *h.borrow_mut() = Some(HookState {
                            target: raw,
                            filter: KeyFilter::new(b),
                        });
                    });
                    // SAFETY: hooks installed on this thread with this module's procedures;
                    // removed below before the thread ends.
                    let (kb, ms) = unsafe {
                        let module = GetModuleHandleW(None).ok();
                        let kb: Option<HHOOK> = if b.needs_keyboard() {
                            SetWindowsHookExW(
                                WH_KEYBOARD_LL,
                                Some(keyboard_proc),
                                module.map(Into::into),
                                0,
                            )
                            .ok()
                        } else {
                            None
                        };
                        let ms: Option<HHOOK> = if b.needs_mouse() {
                            SetWindowsHookExW(
                                WH_MOUSE_LL,
                                Some(mouse_proc),
                                module.map(Into::into),
                                0,
                            )
                            .ok()
                        } else {
                            None
                        };
                        (kb, ms)
                    };
                    if kb.is_none() && ms.is_none() {
                        let _ = tx.send(None);
                        return;
                    }
                    // SAFETY: plain query.
                    let _ = tx.send(Some(unsafe { GetCurrentThreadId() }));
                    let mut msg = MSG::default();
                    // SAFETY: message loop of this thread (required for LL hooks).
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                        if msg.hwnd.is_invalid() && msg.message == WM_SV_LL_RESET {
                            HOOK.with(|h| {
                                if let Ok(mut g) = h.try_borrow_mut()
                                    && let Some(st) = g.as_mut()
                                {
                                    st.filter.reset();
                                }
                            });
                            continue;
                        }
                        // SAFETY: `msg` filled by `GetMessageW`.
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    for h in [kb, ms].into_iter().flatten() {
                        // SAFETY: hook installed above on this thread, removed once.
                        let _ = unsafe { UnhookWindowsHookEx(h) };
                    }
                    HOOK.with(|h| h.borrow_mut().take());
                })
                .ok()?;
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Some(thread_id)) => Some(Self {
                    thread_id,
                    thread: Some(thread),
                }),
                _ => {
                    let _ = thread.join();
                    None
                }
            }
        }
    }

    impl LlHook {
        /// Input lost: the hook thread forgets held keys (non-blocking post).
        pub(crate) fn reset(&self) {
            // SAFETY: thread message to the hook thread; fails harmlessly if it has ended.
            let _ =
                unsafe { PostThreadMessageW(self.thread_id, WM_SV_LL_RESET, WPARAM(0), LPARAM(0)) };
        }
    }

    impl Drop for LlHook {
        fn drop(&mut self) {
            // SAFETY: ends the hook thread's message loop; non-blocking.
            let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw_input::{RI_KEY_BREAK, RI_KEY_E0};

    #[test]
    fn ll_flags_map_to_raw_flags() {
        assert_eq!(ll_to_raw_flags(0), 0);
        assert_eq!(ll_to_raw_flags(0x80), RI_KEY_BREAK);
        assert_eq!(ll_to_raw_flags(0x01), RI_KEY_E0);
        assert_eq!(ll_to_raw_flags(0x81 | 0x10), RI_KEY_BREAK | RI_KEY_E0);
    }

    #[test]
    fn ll_mouse_messages_map_to_raw_flags() {
        assert_eq!(ll_mouse_to_raw_flags(0x020B, 1 << 16), 0x0040);
        assert_eq!(ll_mouse_to_raw_flags(0x020C, 1 << 16), 0x0080);
        assert_eq!(ll_mouse_to_raw_flags(0x020B, 2 << 16), 0x0100);
        assert_eq!(ll_mouse_to_raw_flags(0x020C, 2 << 16), 0x0200);
        assert_eq!(ll_mouse_to_raw_flags(0x020B, 3 << 16), 0);
        assert_eq!(ll_mouse_to_raw_flags(0x0200, 0), 0, "WM_MOUSEMOVE");
        assert_eq!(ll_mouse_to_raw_flags(0x0201, 0), 0x0001);
    }
}
