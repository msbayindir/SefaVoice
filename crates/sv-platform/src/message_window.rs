//! Platform thread: message-only window + message pump. Owner: T011.
//!
//! Everything Windows-specific of T011 is serviced here, on one ordinary (non-real-time,
//! normal priority) thread:
//! - Raw Input (`WM_INPUT`, [`crate::raw_input`]) for the configured hotkeys only,
//! - optional LL hook fallback ([`crate::ll_hook`], default off) posting `WM_SV_HOTKEY`,
//! - suspend/resume ([`crate::power`]) and network changes ([`crate::network`]) posted by
//!   system callbacks,
//! - session lock (`WM_WTSSESSION_CHANGE`) → [`PlatformEvent::InputLost`] (a key-up may
//!   never arrive while the secure desktop has the input),
//! - tray icon and menu ([`crate::tray`]),
//! - requests from other threads through [`PlatformProxy`] (`PostMessageW`, non-blocking):
//!   device events from `sv_audio_io::events::DeviceWatcher`, single-instance "show", tray
//!   state, rebinding, shutdown,
//! - elevated-foreground detection (`EVENT_SYSTEM_FOREGROUND`) while a hotkey is bound: Raw
//!   Input from an elevated window does not reach this non-elevated process (UIPI); the edge
//!   is reported as [`PlatformEvent::ElevatedForeground`] and logged without the process name.
//!
//! Decoded events go to a [`PlatformSink`] (in the app: `sv_engine::events::EventHub` + the
//! lock-free mailbox). The sink runs on this thread and must not block. Nothing here is on the
//! audio path: if this thread stalls, audio continues; only hotkeys/tray are late.
//!
//! The event types, the sink trait and the request codecs are pure and unit-tested on every
//! OS; the window itself is `cfg(windows)`.

use std::time::Instant;

use sv_core::audio::Direction;
use sv_core::engine::{DeviceChange, EngineEvent};

use crate::power::PowerEvent;
use crate::raw_input::Slot;
use crate::tray::TrayItem;

/// Posted messages (`WM_APP` range).
pub const WM_APP: u32 = 0x8000;
/// Power callback → window (`wparam` = `PBT_*`).
pub const WM_SV_POWER: u32 = WM_APP + 1;
/// Network callback → window.
pub const WM_SV_NETWORK: u32 = WM_APP + 2;
/// Tray handler → window (`wparam` = [`TrayItem::code`]).
pub const WM_SV_TRAY: u32 = WM_APP + 3;
/// LL hook → window (`wparam` = [`slot_code`], `lparam` = pressed).
pub const WM_SV_HOTKEY: u32 = WM_APP + 4;
/// Device watcher → window (`wparam` = [`encode_device`]).
pub const WM_SV_DEVICE: u32 = WM_APP + 5;
/// Single instance → window.
pub const WM_SV_SHOW: u32 = WM_APP + 6;
/// Tray state (`wparam` bit 0 = muted, bit 1 = deafened).
pub const WM_SV_TRAY_STATE: u32 = WM_APP + 7;
/// New bindings waiting in the proxy slot.
pub const WM_SV_BINDINGS: u32 = WM_APP + 8;
/// Stop the thread.
pub const WM_SV_SHUTDOWN: u32 = WM_APP + 9;

/// Decoded platform event (no key code, device id/name, address or process name inside).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlatformEvent {
    /// A configured hotkey slot went down/up.
    Hotkey {
        /// Slot.
        slot: Slot,
        /// Down or up.
        pressed: bool,
    },
    /// Input may have been lost (session locked, hotkeys re-registered).
    InputLost,
    /// Suspend / resume.
    Power(PowerEvent),
    /// IP interface or address changed (raw, not debounced).
    NetworkChanged,
    /// Audio device event (`AudioDevice` / `BluetoothEndpoint`).
    Device(EngineEvent),
    /// Tray command.
    Tray(TrayItem),
    /// A second instance asked to show the window.
    ShowRequested,
    /// The foreground window belongs to an elevated process (`true`) / no longer (`false`).
    /// Hotkeys may not work while `true`.
    ElevatedForeground(bool),
}

/// Receives decoded events on the platform thread. Must return quickly and never block.
pub trait PlatformSink: Send + 'static {
    /// One event.
    fn event(&mut self, ev: PlatformEvent, now: Instant);
    /// The timer requested by [`Self::next_deadline`] fired.
    fn timer(&mut self, now: Instant);
    /// When the platform thread should call [`Self::timer`] next.
    fn next_deadline(&self) -> Option<Instant>;
}

/// LL hook / proxy code of a slot.
pub const fn slot_code(s: Slot) -> usize {
    match s {
        Slot::Ptt => 1,
        Slot::Mute => 2,
        Slot::Deafen => 3,
    }
}

/// Slot from a posted code.
pub const fn slot_from_code(c: usize) -> Option<Slot> {
    match c {
        1 => Some(Slot::Ptt),
        2 => Some(Slot::Mute),
        3 => Some(Slot::Deafen),
        _ => None,
    }
}

const fn dir_bit(d: Direction) -> usize {
    match d {
        Direction::Capture => 0,
        Direction::Render => 1,
    }
}

const fn dir_from_bit(b: usize) -> Option<Direction> {
    match b {
        0 => Some(Direction::Capture),
        1 => Some(Direction::Render),
        _ => None,
    }
}

const fn change_code(c: DeviceChange) -> usize {
    match c {
        DeviceChange::Added => 0,
        DeviceChange::Removed => 1,
        DeviceChange::DefaultChanged => 2,
        DeviceChange::FormatChanged => 3,
    }
}

const fn change_from_code(c: usize) -> Option<DeviceChange> {
    match c {
        0 => Some(DeviceChange::Added),
        1 => Some(DeviceChange::Removed),
        2 => Some(DeviceChange::DefaultChanged),
        3 => Some(DeviceChange::FormatChanged),
        _ => None,
    }
}

/// Encodes a device event for `PostMessageW` (`None` for other events: they cannot be
/// injected through the proxy).
pub const fn encode_device(ev: EngineEvent) -> Option<usize> {
    match ev {
        EngineEvent::AudioDevice { direction, change } => {
            Some(0x100 | (dir_bit(direction) << 4) | change_code(change))
        }
        EngineEvent::BluetoothEndpoint { direction } => Some(0x200 | (dir_bit(direction) << 4)),
        _ => None,
    }
}

/// Decodes [`encode_device`] (`None` for anything malformed).
pub const fn decode_device(code: usize) -> Option<EngineEvent> {
    let Some(direction) = dir_from_bit((code >> 4) & 0xF) else {
        return None;
    };
    match code & !0xFF {
        0x100 => match change_from_code(code & 0xF) {
            Some(change) => Some(EngineEvent::AudioDevice { direction, change }),
            None => None,
        },
        0x200 if code & 0xF == 0 => Some(EngineEvent::BluetoothEndpoint { direction }),
        _ => None,
    }
}

#[cfg(windows)]
pub use self::win::{PlatformConfig, PlatformError, PlatformHandle, PlatformProxy};

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_FOREGROUND,
        GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HWND_MESSAGE, KillTimer, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, WINDOW_EX_STYLE,
        WINDOW_STYLE, WINEVENT_OUTOFCONTEXT, WM_INPUT, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW,
        WTS_SESSION_LOCK,
    };
    use windows::core::w;

    use super::{
        PlatformEvent, PlatformSink, WM_SV_BINDINGS, WM_SV_DEVICE, WM_SV_HOTKEY, WM_SV_NETWORK,
        WM_SV_POWER, WM_SV_SHOW, WM_SV_SHUTDOWN, WM_SV_TRAY, WM_SV_TRAY_STATE, decode_device,
        encode_device, slot_from_code,
    };
    use crate::ll_hook::LlHook;
    use crate::network::NetworkRegistration;
    use crate::power::{self, PowerRegistration};
    use crate::raw_input::{self, KeyBindings, KeyFilter};
    use crate::tray::{Tray, TrayItem, TrayState};

    const TIMER_ID: usize = 1;

    /// Platform thread start options.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct PlatformConfig {
        /// Hotkey bindings (PTT only if PTT mode is on). Default: none → no Raw Input.
        pub bindings: KeyBindings,
        /// LL hook fallback (default **off**).
        pub ll_hook: bool,
        /// Show the tray icon.
        pub tray: bool,
    }

    /// Start failure.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
    pub enum PlatformError {
        /// Thread could not be spawned.
        #[error("platform: thread spawn failed")]
        Spawn,
        /// Window class/window creation failed.
        #[error("platform: message window failed")]
        Window,
    }

    /// Thread-safe handle for posting requests to the platform thread (non-blocking).
    #[derive(Clone)]
    pub struct PlatformProxy {
        hwnd: isize,
        bindings: Arc<Mutex<Option<KeyBindings>>>,
        alive: Arc<AtomicBool>,
    }

    impl core::fmt::Debug for PlatformProxy {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("PlatformProxy").finish_non_exhaustive()
        }
    }

    impl PlatformProxy {
        fn post(&self, msg: u32, w: usize, l: isize) -> bool {
            if !self.alive.load(Ordering::Acquire) {
                return false;
            }
            // SAFETY: posting to the platform window by handle value; fails harmlessly if the
            // window is gone. Non-blocking.
            unsafe {
                PostMessageW(
                    Some(HWND(self.hwnd as *mut core::ffi::c_void)),
                    msg,
                    WPARAM(w),
                    LPARAM(l),
                )
            }
            .is_ok()
        }

        /// Device event from the device watcher (`AudioDevice` / `BluetoothEndpoint` only).
        pub fn device(&self, ev: sv_core::engine::EngineEvent) -> bool {
            encode_device(ev).is_some_and(|c| self.post(WM_SV_DEVICE, c, 0))
        }

        /// The single-instance server received "show".
        pub fn show_requested(&self) -> bool {
            self.post(WM_SV_SHOW, 0, 0)
        }

        /// Reflect mute/deafen in the tray icon.
        pub fn set_tray_state(&self, s: TrayState) -> bool {
            self.post(
                WM_SV_TRAY_STATE,
                usize::from(s.muted) | (usize::from(s.deafened) << 1),
                0,
            )
        }

        /// New hotkey bindings (re-registers Raw Input; held keys are released).
        pub fn set_bindings(&self, b: KeyBindings) -> bool {
            match self.bindings.lock() {
                Ok(mut slot) => *slot = Some(b),
                Err(_) => return false,
            }
            self.post(WM_SV_BINDINGS, 0, 0)
        }

        /// Asks the thread to stop.
        pub fn shutdown(&self) -> bool {
            self.post(WM_SV_SHUTDOWN, 0, 0)
        }
    }

    /// Running platform thread. Dropping it stops and joins the thread.
    pub struct PlatformHandle {
        proxy: PlatformProxy,
        thread: Option<JoinHandle<()>>,
    }

    impl core::fmt::Debug for PlatformHandle {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("PlatformHandle").finish_non_exhaustive()
        }
    }

    impl PlatformHandle {
        /// Starts the platform thread.
        pub fn start(
            cfg: PlatformConfig,
            sink: Box<dyn PlatformSink>,
        ) -> Result<Self, PlatformError> {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Option<isize>>(1);
            let bindings = Arc::new(Mutex::new(None));
            let alive = Arc::new(AtomicBool::new(false));
            let (b2, a2) = (bindings.clone(), alive.clone());
            let thread = std::thread::Builder::new()
                .name("sv-platform".to_owned())
                .spawn(move || run(cfg, sink, &b2, &a2, &tx))
                .map_err(|_| PlatformError::Spawn)?;
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Some(hwnd)) => Ok(Self {
                    proxy: PlatformProxy {
                        hwnd,
                        bindings,
                        alive,
                    },
                    thread: Some(thread),
                }),
                _ => {
                    let _ = thread.join();
                    Err(PlatformError::Window)
                }
            }
        }

        /// Proxy for other threads.
        pub fn proxy(&self) -> PlatformProxy {
            self.proxy.clone()
        }
    }

    impl Drop for PlatformHandle {
        fn drop(&mut self) {
            let _ = self.proxy.shutdown();
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Per-thread state reached from the window procedure.
    struct State {
        hwnd: HWND,
        sink: Box<dyn PlatformSink>,
        filter: KeyFilter,
        registered: KeyBindings,
        ll_enabled: bool,
        ll: Option<LlHook>,
        tray: Option<Tray>,
        pending_bindings: Arc<Mutex<Option<KeyBindings>>>,
        timer_armed: bool,
        elevated_fg: bool,
        fg_hook: Option<HWINEVENTHOOK>,
        _power: Option<PowerRegistration>,
        _network: Option<NetworkRegistration>,
        wts: bool,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    fn with_state(f: impl FnOnce(&mut State)) {
        STATE.with(|s| {
            // Re-entrant dispatch (a modal loop inside a handler) is skipped, not aliased.
            if let Ok(mut g) = s.try_borrow_mut()
                && let Some(st) = g.as_mut()
            {
                f(st);
            }
        });
    }

    impl State {
        fn emit(&mut self, ev: PlatformEvent) {
            self.sink.event(ev, Instant::now());
            self.rearm();
        }

        fn rearm(&mut self) {
            match self.sink.next_deadline() {
                Some(t) => {
                    let ms = t
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .clamp(1, u128::from(u32::MAX >> 1));
                    let ms = u32::try_from(ms).unwrap_or(u32::MAX >> 1);
                    // SAFETY: own window on this thread; replaces any existing timer 1.
                    unsafe { SetTimer(Some(self.hwnd), TIMER_ID, ms, None) };
                    self.timer_armed = true;
                }
                None if self.timer_armed => {
                    // SAFETY: own window and timer id on this thread.
                    let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_ID) };
                    self.timer_armed = false;
                }
                None => {}
            }
        }

        fn apply_bindings(&mut self, b: KeyBindings) {
            let _ = raw_input::unregister(&self.registered);
            self.ll = None;
            self.filter = KeyFilter::new(b);
            self.registered = b;
            if !raw_input::register(&b, self.hwnd) {
                tracing::warn!("platform: raw input registration failed");
            }
            if self.ll_enabled && (b.needs_keyboard() || b.needs_mouse()) {
                self.ll = LlHook::start(b, self.hwnd);
                if self.ll.is_none() {
                    tracing::warn!("platform: ll hook fallback not started");
                }
            }
            self.update_fg_hook();
            // Held keys may never report their release under the new bindings.
            self.emit(PlatformEvent::InputLost);
        }

        fn update_fg_hook(&mut self) {
            let want = self.registered.needs_keyboard() || self.registered.needs_mouse();
            match (want, self.fg_hook) {
                (true, None) => {
                    // SAFETY: out-of-context hook delivered on this thread while it pumps
                    // messages; unhooked on drop/rebind.
                    let h = unsafe {
                        SetWinEventHook(
                            EVENT_SYSTEM_FOREGROUND,
                            EVENT_SYSTEM_FOREGROUND,
                            None,
                            Some(on_foreground),
                            0,
                            0,
                            WINEVENT_OUTOFCONTEXT,
                        )
                    };
                    if !h.is_invalid() {
                        self.fg_hook = Some(h);
                    }
                    self.check_foreground();
                }
                (false, Some(h)) => {
                    // SAFETY: hook handle from `SetWinEventHook`, removed once.
                    let _ = unsafe { UnhookWinEvent(h) };
                    self.fg_hook = None;
                    if self.elevated_fg {
                        self.elevated_fg = false;
                        self.emit(PlatformEvent::ElevatedForeground(false));
                    }
                }
                _ => {}
            }
        }

        fn check_foreground(&mut self) {
            let Some(elevated) = foreground_elevated() else {
                return;
            };
            if elevated != self.elevated_fg {
                self.elevated_fg = elevated;
                if elevated {
                    tracing::info!(
                        "platform: foreground application runs elevated; hotkeys may not reach SefaVoice"
                    );
                }
                self.emit(PlatformEvent::ElevatedForeground(elevated));
            }
        }
    }

    impl Drop for State {
        fn drop(&mut self) {
            if let Some(h) = self.fg_hook.take() {
                // SAFETY: hook handle from `SetWinEventHook`, removed once.
                let _ = unsafe { UnhookWinEvent(h) };
            }
            if self.wts {
                // SAFETY: own window, registered in `run`.
                let _ = unsafe { WTSUnRegisterSessionNotification(self.hwnd) };
            }
            let _ = raw_input::unregister(&self.registered);
        }
    }

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: handle from a successful Open* call, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Whether the foreground window's process is elevated. `Some(true)` also when its token
    /// cannot be opened (access denied: elevated or protected). `None`: unknown.
    fn foreground_elevated() -> Option<bool> {
        // SAFETY: plain query calls; handles are wrapped and closed.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == GetCurrentProcessId() {
                return Some(false);
            }
            let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => OwnedHandle(h),
                Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => return Some(true),
                Err(_) => return None,
            };
            let mut token = HANDLE::default();
            if let Err(e) = OpenProcessToken(process.0, TOKEN_QUERY, &mut token) {
                return (e.code() == ERROR_ACCESS_DENIED.to_hresult()).then_some(true);
            }
            let token = OwnedHandle(token);
            let mut te = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some((&raw mut te).cast()),
                u32::try_from(core::mem::size_of::<TOKEN_ELEVATION>()).ok()?,
                &mut len,
            )
            .ok()?;
            Some(te.TokenIsElevated != 0)
        }
    }

    unsafe extern "system" fn on_foreground(
        _hook: HWINEVENTHOOK,
        _event: u32,
        _hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        with_state(State::check_foreground);
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let mut handled = true;
        match msg {
            WM_INPUT => with_state(|st| {
                let mut edges: [Option<(crate::raw_input::Slot, bool)>; 6] = [None; 6];
                let mut n = 0usize;
                raw_input::read_input(l, &mut st.filter, &mut |s, p| {
                    if let Some(e) = edges.get_mut(n) {
                        *e = Some((s, p));
                        n += 1;
                    }
                });
                for (slot, pressed) in edges.into_iter().flatten() {
                    st.emit(PlatformEvent::Hotkey { slot, pressed });
                }
                // WM_INPUT must still reach DefWindowProc (system cleanup of the report).
                handled = false;
            }),
            WM_SV_HOTKEY => with_state(|st| {
                if let Some(slot) = slot_from_code(w.0) {
                    st.emit(PlatformEvent::Hotkey {
                        slot,
                        pressed: l.0 != 0,
                    });
                }
            }),
            WM_SV_POWER => with_state(|st| {
                if let Some(p) = u32::try_from(w.0).ok().and_then(power::decode) {
                    st.emit(PlatformEvent::Power(p));
                }
            }),
            WM_SV_NETWORK => with_state(|st| st.emit(PlatformEvent::NetworkChanged)),
            WM_SV_TRAY => with_state(|st| {
                if let Some(item) = TrayItem::from_code(w.0) {
                    st.emit(PlatformEvent::Tray(item));
                }
            }),
            WM_SV_DEVICE => with_state(|st| {
                if let Some(ev) = decode_device(w.0) {
                    st.emit(PlatformEvent::Device(ev));
                }
            }),
            WM_SV_SHOW => with_state(|st| st.emit(PlatformEvent::ShowRequested)),
            WM_SV_TRAY_STATE => with_state(|st| {
                if let Some(t) = st.tray.as_mut() {
                    t.set_state(TrayState {
                        muted: w.0 & 1 != 0,
                        deafened: w.0 & 2 != 0,
                    });
                }
            }),
            WM_SV_BINDINGS => with_state(|st| {
                let next = st.pending_bindings.lock().ok().and_then(|mut s| s.take());
                if let Some(b) = next {
                    st.apply_bindings(b);
                }
            }),
            WM_WTSSESSION_CHANGE => {
                if u32::try_from(w.0).is_ok_and(|c| c == WTS_SESSION_LOCK) {
                    with_state(|st| {
                        st.filter.reset();
                        st.emit(PlatformEvent::InputLost);
                    });
                }
            }
            WM_TIMER if w.0 == TIMER_ID => with_state(|st| {
                st.timer_armed = false;
                // SAFETY: own window and timer id on this thread (timers repeat; re-armed
                // below only if needed).
                let _ = unsafe { KillTimer(Some(st.hwnd), TIMER_ID) };
                st.sink.timer(Instant::now());
                st.rearm();
            }),
            WM_SV_SHUTDOWN => {
                // SAFETY: own window on this thread.
                let _ = unsafe { DestroyWindow(hwnd) };
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
            }
            _ => handled = false,
        }
        if handled {
            LRESULT(0)
        } else {
            // SAFETY: default processing for messages this procedure does not handle.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
    }

    fn create_window() -> Option<HWND> {
        // SAFETY: module handle of this executable; class registered once per process (a
        // second registration fails with "class exists", which `CreateWindowExW` tolerates).
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: w!("SefaVoicePlatform"),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("SefaVoicePlatform"),
                w!(""),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )
            .ok()
        }
    }

    fn run(
        cfg: PlatformConfig,
        sink: Box<dyn PlatformSink>,
        pending: &Arc<Mutex<Option<KeyBindings>>>,
        alive: &AtomicBool,
        ready: &std::sync::mpsc::SyncSender<Option<isize>>,
    ) {
        let Some(hwnd) = create_window() else {
            let _ = ready.send(None);
            return;
        };
        let power = PowerRegistration::register(hwnd);
        if power.is_none() {
            tracing::warn!("platform: suspend/resume notification not registered");
        }
        let network = NetworkRegistration::register(hwnd);
        if network.is_none() {
            tracing::warn!("platform: network change notification not registered");
        }
        // SAFETY: own window; unregistered in `State::drop`.
        let wts = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) }.is_ok();
        let tray = if cfg.tray { Tray::create(hwnd) } else { None };
        if cfg.tray && tray.is_none() {
            tracing::warn!("platform: tray icon not created");
        }
        let mut state = State {
            hwnd,
            sink,
            filter: KeyFilter::default(),
            registered: KeyBindings::default(),
            ll_enabled: cfg.ll_hook,
            ll: None,
            tray,
            pending_bindings: pending.clone(),
            timer_armed: false,
            elevated_fg: false,
            fg_hook: None,
            _power: power,
            _network: network,
            wts,
        };
        state.apply_bindings(cfg.bindings);
        STATE.with(|s| *s.borrow_mut() = Some(state));
        alive.store(true, Ordering::Release);
        let _ = ready.send(Some(hwnd.0 as isize));
        tracing::info!("platform: thread started");
        let mut msg = MSG::default();
        loop {
            // SAFETY: standard message loop on the thread that owns the window.
            let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if r.0 <= 0 {
                break;
            }
            // SAFETY: `msg` was filled by `GetMessageW`.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        alive.store(false, Ordering::Release);
        // Drop the state (tray, registrations) on this thread.
        STATE.with(|s| s.borrow_mut().take());
        tracing::info!("platform: thread stopped");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn device_codec_round_trips_and_rejects_others() {
        for direction in [Direction::Capture, Direction::Render] {
            for change in [
                DeviceChange::Added,
                DeviceChange::Removed,
                DeviceChange::DefaultChanged,
                DeviceChange::FormatChanged,
            ] {
                let ev = EngineEvent::AudioDevice { direction, change };
                assert_eq!(decode_device(encode_device(ev).unwrap()), Some(ev));
            }
            let bt = EngineEvent::BluetoothEndpoint { direction };
            assert_eq!(decode_device(encode_device(bt).unwrap()), Some(bt));
        }
        // Session/network events cannot be injected through the device channel.
        assert_eq!(encode_device(EngineEvent::NetworkChanged), None);
        assert_eq!(encode_device(EngineEvent::ResumedFromSleep), None);
        for bad in [0, 1, 0x104, 0x120, 0x201, 0x300, usize::MAX] {
            assert_eq!(decode_device(bad), None, "{bad:#x}");
        }
    }

    #[test]
    fn slot_codes() {
        for s in [Slot::Ptt, Slot::Mute, Slot::Deafen] {
            assert_eq!(slot_from_code(slot_code(s)), Some(s));
        }
        assert_eq!(slot_from_code(0), None);
        assert_eq!(slot_from_code(4), None);
    }

    #[test]
    fn event_debug_has_no_codes() {
        let s = format!(
            "{:?}",
            PlatformEvent::Hotkey {
                slot: Slot::Ptt,
                pressed: true
            }
        );
        assert_eq!(s, "Hotkey { slot: Ptt, pressed: true }");
    }
}
