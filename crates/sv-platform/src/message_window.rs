//! Platform thread: message-only window + message pump. Owner: T011.
//!
//! Everything Windows-specific of T011 is serviced here, on one ordinary (non-real-time,
//! normal priority) thread:
//! - Raw Input (`WM_INPUT`, [`crate::raw_input`]) for the configured hotkeys only,
//! - optional LL hook fallback ([`crate::ll_hook`], default off) posting `WM_SV_HOTKEY`,
//! - suspend/resume ([`crate::power`]) and network changes ([`crate::network`]) posted by
//!   system callbacks,
//! - session lock / logoff / console or remote disconnect (`WM_WTSSESSION_CHANGE`) and desktop
//!   switches (`EVENT_SYSTEM_DESKTOPSWITCH`: UAC prompt, secure desktop) →
//!   [`PlatformEvent::InputLost`] (a key-up may never arrive while another desktop has the
//!   input),
//! - tray icon and menu ([`crate::tray`]),
//! - requests from other threads through [`PlatformProxy`] (`PostMessageW`, non-blocking):
//!   device events from `sv_audio_io::events::DeviceWatcher`, single-instance "show", tray
//!   state, rebinding, shutdown,
//! - elevated-foreground detection (`EVENT_SYSTEM_FOREGROUND`) while a hotkey is bound: Raw
//!   Input from an elevated window does not reach this non-elevated process (UIPI); the edge
//!   is reported as [`PlatformEvent::ElevatedForeground`] (logged without the process name)
//!   and `true` first releases every held key (fail closed),
//! - the **PTT watchdog** ([`InputGuard`]): while PTT is held, every ~250 ms the physical key
//!   state is confirmed with `GetAsyncKeyState`; if it reads "up" on
//!   [`WATCHDOG_MISSES`] consecutive probes the key is released, at most ≈500 ms after the
//!   key-up was lost. One stale "up" read does not cut speech in a game. `GetAsyncKeyState`
//!   has no failure signal: across UIPI/desktop boundaries it simply reads "not down", so such
//!   reads count as ordinary misses (two in a row → release, ≈500 ms). The immediate-release
//!   path (`None` probe) is reached only when the binding has no probe key. It runs only while
//!   PTT is held and never stores or logs the key code.
//!
//! **Fail closed:** every way of losing input (lock, desktop switch, elevated foreground,
//! watchdog, rebinding, failed registration, platform thread exit) ends with
//! [`PlatformEvent::InputLost`], and the engine side closes the PTT gate on it. Only the
//! watchdog waits for a second probe; every other input-loss event releases immediately.
//!
//! **Release counters** ([`ReleaseCounters`], T011-D5): per reason, how often a forced release
//! hit a **held PTT key** (and how often hotkey registration failed), so a manual test can tell
//! why PTT was cut. Plain counts in atomics: no key code, no timestamp, no keystroke data.
//! Readable through `PlatformHandle`/`PlatformProxy`; logged once at thread exit at debug
//! level as plain numbers.
//!
//! Decoded events go to a [`PlatformSink`] (in the app: `sv_engine::events::EventHub` + the
//! lock-free mailbox). The sink runs on this thread and must not block. Nothing here is on the
//! audio path: if this thread stalls, audio continues; only hotkeys/tray are late.
//!
//! The event types, the sink trait and the request codecs are pure and unit-tested on every
//! OS; the window itself is `cfg(windows)`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use sv_core::audio::Direction;
use sv_core::engine::{DeviceChange, EngineEvent};

use crate::power::PowerEvent;
use sv_core::settings::Hotkey;

use crate::raw_input::{
    KeyBindings, KeyFilter, RI_KEY_BREAK, RawReport, Slot, is_alt_vk, normalize_vk, probe_vk,
};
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
/// Thread message to the LL hook thread: forget held keys (input lost).
pub const WM_SV_LL_RESET: u32 = WM_APP + 10;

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
    /// Input may have been lost (session locked, desktop switch, elevated foreground, PTT
    /// watchdog, hotkeys re-registered, platform thread stopping): release everything.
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
    /// Hotkeys may not work while `true`. Always preceded by [`Self::InputLost`] when `true`.
    ElevatedForeground(bool),
    /// Result of registering the bound hotkeys (`ok = false`: neither Raw Input nor the LL
    /// hook fallback is active although a hotkey is bound).
    HotkeyRegistration {
        /// Hotkeys can be received.
        ok: bool,
    },
    /// The tray icon exists (`true`) / is gone (`false`: the platform thread is stopping).
    TrayAvailable(bool),
}

/// `WM_WTSSESSION_CHANGE` codes after which held keys may never report their release:
/// session lock (7), logoff (6), console disconnect (2), remote disconnect (4).
pub const fn wts_loses_input(code: u32) -> bool {
    matches!(code, 2 | 4 | 6 | 7)
}

/// Consecutive watchdog probes that must read "not down" before PTT is released (integrator
/// decision, T011 small round): a single stale `GetAsyncKeyState` read must not cut speech in a
/// game. With the default 250 ms period the release comes at most ≈500 ms after a lost key-up.
/// Cross-desktop/UIPI reads also return "not down" and count as misses (`GetAsyncKeyState` has
/// no failure signal). Only a probe without a probe key (`None`) and every other input-loss
/// event release immediately.
pub const WATCHDOG_MISSES: u8 = 2;

/// Why a held PTT key was released by force (or why hotkeys stopped). No key code, no time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseReason {
    /// The PTT watchdog read "not down" [`WATCHDOG_MISSES`] times in a row, or PTT was held
    /// with no probe key to read.
    Watchdog,
    /// Desktop switch (UAC prompt, secure desktop).
    DesktopSwitch,
    /// Session lock / logoff / console or remote disconnect (`WM_WTSSESSION_CHANGE`).
    SessionChange,
    /// The foreground window became elevated.
    ElevatedForeground,
    /// Hotkey registration failed (neither Raw Input nor the LL hook is active).
    RegistrationFailed,
    /// Hotkeys were re-registered (new bindings).
    Rebind,
}

impl ReleaseReason {
    const COUNT: usize = 6;

    const fn index(self) -> usize {
        match self {
            Self::Watchdog => 0,
            Self::DesktopSwitch => 1,
            Self::SessionChange => 2,
            Self::ElevatedForeground => 3,
            Self::RegistrationFailed => 4,
            Self::Rebind => 5,
        }
    }
}

/// Snapshot of [`ReleaseCounters`]: plain numbers only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReleaseCounts {
    /// Watchdog releases of a held PTT key.
    pub watchdog: u32,
    /// Desktop-switch releases of a held PTT key.
    pub desktop_switch: u32,
    /// Session-change (lock, logoff, disconnect) releases of a held PTT key.
    pub session_change: u32,
    /// Elevated-foreground releases of a held PTT key.
    pub elevated_foreground: u32,
    /// Failed hotkey registrations (counted whether or not a key was held: hotkeys are dead).
    pub registration_failed: u32,
    /// Re-registration releases of a held PTT key.
    pub rebind: u32,
}

/// Lock-free per-reason counters shared between the platform thread (writer) and any reader.
/// Relaxed atomics: independent diagnostic counts, never used for synchronisation. Saturating
/// at `u32::MAX` is not needed in practice (one increment per forced release).
#[derive(Default)]
pub struct ReleaseCounters {
    counts: [AtomicU32; ReleaseReason::COUNT],
}

impl core::fmt::Debug for ReleaseCounters {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.snapshot().fmt(f)
    }
}

impl ReleaseCounters {
    /// Counts one release for `reason`.
    pub fn record(&self, reason: ReleaseReason) {
        if let Some(c) = self.counts.get(reason.index()) {
            c.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Count for one reason.
    pub fn get(&self, reason: ReleaseReason) -> u32 {
        self.counts
            .get(reason.index())
            .map_or(0, |c| c.load(Ordering::Relaxed))
    }

    /// All counts.
    pub fn snapshot(&self) -> ReleaseCounts {
        ReleaseCounts {
            watchdog: self.get(ReleaseReason::Watchdog),
            desktop_switch: self.get(ReleaseReason::DesktopSwitch),
            session_change: self.get(ReleaseReason::SessionChange),
            elevated_foreground: self.get(ReleaseReason::ElevatedForeground),
            registration_failed: self.get(ReleaseReason::RegistrationFailed),
            rebind: self.get(ReleaseReason::Rebind),
        }
    }
}

/// [`InputGuard`] timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardConfig {
    /// PTT watchdog period: while PTT is held, the physical key state is confirmed this often.
    pub probe_interval: Duration,
    /// After a "show window" request, Alt **presses** are ignored this long: winit's focus
    /// workaround injects an Alt press/release (`SendInput`) to obtain the foreground, which
    /// must not become a PTT/mute edge.
    pub focus_alt_suppress: Duration,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            probe_interval: Duration::from_millis(250),
            focus_alt_suppress: Duration::from_millis(1_000),
        }
    }
}

/// Edges one report can produce at most (down and up per slot).
const MAX_EDGES: usize = 6;

/// Pure input state of the platform thread: the Raw Input [`KeyFilter`], the PTT watchdog,
/// the elevated-foreground state and the focus-Alt suppression. Every way of losing input
/// goes through [`Self::input_lost`] (filter reset + [`PlatformEvent::InputLost`]); a forced
/// release of a held PTT key is counted per reason in [`ReleaseCounters`]. Holds no key code
/// beyond the configured bindings; logs nothing.
#[derive(Debug, Clone)]
pub struct InputGuard {
    cfg: GuardConfig,
    filter: KeyFilter,
    ptt_down: bool,
    next_probe: Option<Instant>,
    /// Consecutive watchdog probes that read "not down" (reset by any PTT edge or release).
    misses: u8,
    suppress_alt_until: Option<Instant>,
    elevated: bool,
    counters: Arc<ReleaseCounters>,
}

impl InputGuard {
    /// New guard with its own counters.
    pub fn new(bindings: KeyBindings, cfg: GuardConfig) -> Self {
        Self::with_counters(bindings, cfg, Arc::default())
    }

    /// New guard that counts forced releases into `counters` (shared with readers).
    pub fn with_counters(
        bindings: KeyBindings,
        cfg: GuardConfig,
        counters: Arc<ReleaseCounters>,
    ) -> Self {
        Self {
            cfg,
            filter: KeyFilter::new(bindings),
            ptt_down: false,
            next_probe: None,
            misses: 0,
            suppress_alt_until: None,
            elevated: false,
            counters,
        }
    }

    /// Forced-release counters.
    pub const fn counters(&self) -> &Arc<ReleaseCounters> {
        &self.counters
    }

    /// Current bindings.
    pub const fn bindings(&self) -> KeyBindings {
        self.filter.bindings()
    }

    /// PTT held (as far as this thread saw).
    pub const fn ptt_down(&self) -> bool {
        self.ptt_down
    }

    /// The foreground window is elevated.
    pub const fn elevated(&self) -> bool {
        self.elevated
    }

    /// When the watchdog must probe next (`None`: PTT not held, no timer).
    pub const fn next_probe(&self) -> Option<Instant> {
        self.next_probe
    }

    /// Key to probe with `GetAsyncKeyState` (`None`: no PTT binding).
    pub fn probe_key(&self) -> Option<u16> {
        self.filter.bindings().ptt.and_then(probe_vk)
    }

    fn alt_suppressed(&self, now: Instant) -> bool {
        self.suppress_alt_until.is_some_and(|t| now < t)
    }

    fn edge(
        &mut self,
        slot: Slot,
        pressed: bool,
        now: Instant,
        out: &mut dyn FnMut(PlatformEvent),
    ) {
        if slot == Slot::Ptt {
            self.ptt_down = pressed;
            self.misses = 0;
            self.next_probe = pressed
                .then(|| now.checked_add(self.cfg.probe_interval))
                .flatten();
        }
        out(PlatformEvent::Hotkey { slot, pressed });
    }

    fn edges(
        &mut self,
        edges: [Option<(Slot, bool)>; MAX_EDGES],
        now: Instant,
        out: &mut dyn FnMut(PlatformEvent),
    ) {
        for (slot, pressed) in edges.into_iter().flatten() {
            self.edge(slot, pressed, now, out);
        }
    }

    /// A raw keyboard report (`RAWKEYBOARD` fields).
    pub fn keyboard(
        &mut self,
        vkey: u16,
        make_code: u16,
        flags: u16,
        now: Instant,
        out: &mut dyn FnMut(PlatformEvent),
    ) {
        let down = flags & RI_KEY_BREAK == 0;
        if down
            && self.alt_suppressed(now)
            && normalize_vk(vkey, make_code, flags).is_some_and(is_alt_vk)
        {
            // Dropped before the filter: the matching (injected) release then finds nothing
            // held and produces no edge either.
            return;
        }
        let mut edges = [None; MAX_EDGES];
        let mut n = 0usize;
        self.filter.keyboard(vkey, make_code, flags, &mut |s, p| {
            if let Some(e) = edges.get_mut(n) {
                *e = Some((s, p));
                n += 1;
            }
        });
        self.edges(edges, now, out);
    }

    /// A raw mouse report (`RAWMOUSE.usButtonFlags`).
    pub fn mouse(&mut self, button_flags: u16, now: Instant, out: &mut dyn FnMut(PlatformEvent)) {
        let mut edges = [None; MAX_EDGES];
        let mut n = 0usize;
        self.filter.mouse(button_flags, &mut |s, p| {
            if let Some(e) = edges.get_mut(n) {
                *e = Some((s, p));
                n += 1;
            }
        });
        self.edges(edges, now, out);
    }

    /// A decoded Raw Input report.
    pub fn report(&mut self, r: RawReport, now: Instant, out: &mut dyn FnMut(PlatformEvent)) {
        match r {
            RawReport::Keyboard {
                vkey,
                make_code,
                flags,
            } => self.keyboard(vkey, make_code, flags, now, out),
            RawReport::Mouse { button_flags } => self.mouse(button_flags, now, out),
        }
    }

    /// An edge from the LL hook fallback (already filtered on the hook thread).
    pub fn hook_edge(
        &mut self,
        slot: Slot,
        pressed: bool,
        now: Instant,
        out: &mut dyn FnMut(PlatformEvent),
    ) {
        let alt_binding = match slot {
            Slot::Ptt => self.filter.bindings().ptt,
            Slot::Mute => self.filter.bindings().mute,
            Slot::Deafen => self.filter.bindings().deafen,
        }
        .is_some_and(|k| matches!(k, Hotkey::Keyboard(vk) if is_alt_vk(vk)));
        if pressed && alt_binding && self.alt_suppressed(now) {
            return;
        }
        self.edge(slot, pressed, now, out);
    }

    /// Input may be lost: forget held keys, stop the watchdog, release everything. Not
    /// counted (platform thread exit); the counted reasons use their own methods.
    pub fn input_lost(&mut self, out: &mut dyn FnMut(PlatformEvent)) {
        self.release(None, out);
    }

    fn release(&mut self, reason: Option<ReleaseReason>, out: &mut dyn FnMut(PlatformEvent)) {
        if self.ptt_down
            && let Some(r) = reason
        {
            self.counters.record(r);
        }
        self.filter.reset();
        self.ptt_down = false;
        self.next_probe = None;
        self.misses = 0;
        out(PlatformEvent::InputLost);
    }

    /// Desktop switch (UAC prompt, secure desktop, lock screen).
    pub fn desktop_switch(&mut self, out: &mut dyn FnMut(PlatformEvent)) {
        self.release(Some(ReleaseReason::DesktopSwitch), out);
    }

    /// Session lock / logoff / console or remote disconnect ([`wts_loses_input`]).
    pub fn session_change(&mut self, out: &mut dyn FnMut(PlatformEvent)) {
        self.release(Some(ReleaseReason::SessionChange), out);
    }

    /// Hotkey registration failed (the engine side releases on
    /// [`PlatformEvent::HotkeyRegistration`] `ok = false`); counted for diagnostics only.
    pub fn registration_failed(&self) {
        self.counters.record(ReleaseReason::RegistrationFailed);
    }

    /// Foreground elevation changed. `true` releases first (the key-up from an elevated window
    /// may never arrive); repeated values are ignored.
    pub fn elevated_foreground(&mut self, elevated: bool, out: &mut dyn FnMut(PlatformEvent)) {
        if elevated == self.elevated {
            return;
        }
        self.elevated = elevated;
        if elevated {
            self.release(Some(ReleaseReason::ElevatedForeground), out);
        }
        out(PlatformEvent::ElevatedForeground(elevated));
    }

    /// New bindings: held keys may never report their release under them.
    pub fn set_bindings(&mut self, bindings: KeyBindings, out: &mut dyn FnMut(PlatformEvent)) {
        self.filter = KeyFilter::new(bindings);
        self.release(Some(ReleaseReason::Rebind), out);
    }

    /// A "show window" request (tray, second instance, tray loss): start ignoring Alt presses
    /// for [`GuardConfig::focus_alt_suppress`].
    pub fn show_requested(&mut self, now: Instant) {
        self.suppress_alt_until = now.checked_add(self.cfg.focus_alt_suppress);
    }

    /// Watchdog timer. `key_down`: the physical state of [`Self::probe_key`]
    /// (`GetAsyncKeyState`), or `None` when there is no probe key (the binding has none).
    /// `GetAsyncKeyState` has no failure signal: a read across UIPI/desktop boundaries returns
    /// "not down" and is handled as an ordinary miss.
    /// - "still down": stays open, the miss count is cleared;
    /// - "not down" (including cross-desktop/UIPI reads): stays open until
    ///   [`WATCHDOG_MISSES`] consecutive probes agree, then releases (≈500 ms with the
    ///   default period; one stale read does not cut speech);
    /// - no probe key (`None`): releases at once (fail closed).
    ///
    /// Returns whether input was declared lost.
    pub fn probe(
        &mut self,
        now: Instant,
        key_down: Option<bool>,
        out: &mut dyn FnMut(PlatformEvent),
    ) -> bool {
        let Some(due) = self.next_probe else {
            return false;
        };
        if now < due {
            return false;
        }
        match key_down {
            Some(true) if self.ptt_down => {
                self.misses = 0;
                self.next_probe = now.checked_add(self.cfg.probe_interval);
                return false;
            }
            Some(false) if self.ptt_down => {
                self.misses = self.misses.saturating_add(1);
                if self.misses < WATCHDOG_MISSES {
                    self.next_probe = now.checked_add(self.cfg.probe_interval);
                    return false;
                }
            }
            _ => {}
        }
        self.release(Some(ReleaseReason::Watchdog), out);
        true
    }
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
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW,
        GetWindowThreadProcessId, HWND_MESSAGE, KillTimer, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SetTimer, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
        WINEVENT_OUTOFCONTEXT, WM_INPUT, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW,
        WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
    };
    use windows::core::w;

    use super::{
        GuardConfig, InputGuard, PlatformEvent, PlatformSink, ReleaseCounters, ReleaseCounts,
        WM_SV_BINDINGS, WM_SV_DEVICE, WM_SV_HOTKEY, WM_SV_NETWORK, WM_SV_POWER, WM_SV_SHOW,
        WM_SV_SHUTDOWN, WM_SV_TRAY, WM_SV_TRAY_STATE, decode_device, encode_device, slot_from_code,
        wts_loses_input,
    };
    use crate::ll_hook::LlHook;
    use crate::network::NetworkRegistration;
    use crate::power::{self, PowerRegistration};
    use crate::raw_input::{self, KeyBindings};
    use crate::tray::{Tray, TrayItem, TrayState};

    // The pure WTS decision covers exactly these Win32 codes.
    const _: () = assert!(
        wts_loses_input(WTS_SESSION_LOCK)
            && wts_loses_input(WTS_SESSION_LOGOFF)
            && wts_loses_input(WTS_CONSOLE_DISCONNECT)
            && wts_loses_input(WTS_REMOTE_DISCONNECT)
    );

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
        tray: Arc<AtomicBool>,
        counters: Arc<ReleaseCounters>,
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

        /// A tray icon was really created and the platform thread still runs (hiding the
        /// window is safe only then).
        pub fn tray_active(&self) -> bool {
            self.alive.load(Ordering::Acquire) && self.tray.load(Ordering::Acquire)
        }

        /// Forced PTT releases per reason so far (T011-D5; plain counts, lock-free).
        pub fn release_counts(&self) -> ReleaseCounts {
            self.counters.snapshot()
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
        /// Starts the platform thread. The tray-creation result is known when this returns
        /// ([`Self::tray_active`]).
        pub fn start(
            cfg: PlatformConfig,
            sink: Box<dyn PlatformSink>,
        ) -> Result<Self, PlatformError> {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Option<isize>>(1);
            let bindings = Arc::new(Mutex::new(None));
            let alive = Arc::new(AtomicBool::new(false));
            let tray = Arc::new(AtomicBool::new(false));
            let counters = Arc::new(ReleaseCounters::default());
            let shared = Shared {
                pending: bindings.clone(),
                alive: alive.clone(),
                tray: tray.clone(),
                counters: counters.clone(),
            };
            let thread = std::thread::Builder::new()
                .name("sv-platform".to_owned())
                .spawn(move || run(cfg, sink, &shared, &tx))
                .map_err(|_| PlatformError::Spawn)?;
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Some(hwnd)) => Ok(Self {
                    proxy: PlatformProxy {
                        hwnd,
                        bindings,
                        alive,
                        tray,
                        counters,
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

        /// See [`PlatformProxy::tray_active`].
        pub fn tray_active(&self) -> bool {
            self.proxy.tray_active()
        }

        /// See [`PlatformProxy::release_counts`].
        pub fn release_counts(&self) -> ReleaseCounts {
            self.proxy.release_counts()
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

    /// State shared between the handle and the thread.
    struct Shared {
        pending: Arc<Mutex<Option<KeyBindings>>>,
        alive: Arc<AtomicBool>,
        tray: Arc<AtomicBool>,
        counters: Arc<ReleaseCounters>,
    }

    /// Per-thread state reached from the window procedure.
    struct State {
        hwnd: HWND,
        sink: Box<dyn PlatformSink>,
        guard: InputGuard,
        registered: KeyBindings,
        ll_enabled: bool,
        ll: Option<LlHook>,
        tray: Option<Tray>,
        pending_bindings: Arc<Mutex<Option<KeyBindings>>>,
        timer_armed: bool,
        fg_hook: Option<HWINEVENTHOOK>,
        desktop_hook: Option<HWINEVENTHOOK>,
        power: Option<PowerRegistration>,
        network: Option<NetworkRegistration>,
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

    /// Physical state of a key (`GetAsyncKeyState`, most significant bit). Reads "up" across
    /// UIPI/desktop boundaries (there is no failure signal); the watchdog counts that as a miss
    /// and releases PTT after [`WATCHDOG_MISSES`] such reads (fail closed). The key code is not
    /// stored or logged.
    fn key_down(vk: u16) -> bool {
        // SAFETY: plain query without pointers.
        let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
        state < 0
    }

    impl State {
        fn emit(&mut self, ev: PlatformEvent) {
            self.sink.event(ev, Instant::now());
            self.rearm();
        }

        /// Runs `f` on the input guard with the sink as output; an `InputLost` also resets
        /// the LL hook's filter.
        fn with_guard(&mut self, f: impl FnOnce(&mut InputGuard, &mut dyn FnMut(PlatformEvent))) {
            let now = Instant::now();
            let mut lost = false;
            {
                let sink = &mut self.sink;
                let mut out = |ev: PlatformEvent| {
                    lost |= ev == PlatformEvent::InputLost;
                    sink.event(ev, now);
                };
                f(&mut self.guard, &mut out);
            }
            if lost && let Some(ll) = self.ll.as_ref() {
                ll.reset();
            }
            self.rearm();
        }

        fn rearm(&mut self) {
            let next = match (self.sink.next_deadline(), self.guard.next_probe()) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            match next {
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
            // Only classes that are ours and no longer needed are removed (L4).
            let raw_ok = raw_input::rebind(&self.registered, &b, self.hwnd);
            self.ll = None;
            self.registered = b;
            // Held keys may never report their release under the new bindings.
            self.with_guard(|g, out| g.set_bindings(b, out));
            if !raw_ok {
                tracing::warn!("platform: raw input registration failed");
            }
            if self.ll_enabled && b.classes().any() {
                self.ll = LlHook::start(b, self.hwnd);
                if self.ll.is_none() {
                    tracing::warn!("platform: ll hook fallback not started");
                }
            }
            self.update_hooks();
            let ok = !b.classes().any() || raw_ok || self.ll.is_some();
            if !ok {
                self.guard.registration_failed();
            }
            self.emit(PlatformEvent::HotkeyRegistration { ok });
        }

        fn update_hooks(&mut self) {
            let want = self.registered.classes().any();
            if want && self.fg_hook.is_none() {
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
            if want && self.desktop_hook.is_none() {
                // SAFETY: as above; `EVENT_SYSTEM_DESKTOPSWITCH` (UAC prompt, secure desktop).
                let h = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_DESKTOPSWITCH,
                        EVENT_SYSTEM_DESKTOPSWITCH,
                        None,
                        Some(on_desktop_switch),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                };
                if !h.is_invalid() {
                    self.desktop_hook = Some(h);
                }
            }
            if !want {
                self.unhook();
                if self.guard.elevated() {
                    self.with_guard(|g, out| g.elevated_foreground(false, out));
                }
            }
        }

        fn unhook(&mut self) {
            for h in [self.fg_hook.take(), self.desktop_hook.take()]
                .into_iter()
                .flatten()
            {
                // SAFETY: hook handle from `SetWinEventHook`, removed once.
                let _ = unsafe { UnhookWinEvent(h) };
            }
        }

        fn check_foreground(&mut self) {
            let Some(elevated) = foreground_elevated() else {
                return;
            };
            if elevated && !self.guard.elevated() {
                tracing::info!(
                    "platform: foreground application runs elevated; hotkeys may not reach SefaVoice"
                );
            }
            self.with_guard(|g, out| g.elevated_foreground(elevated, out));
        }

        fn show_requested(&mut self, ev: PlatformEvent) {
            // winit may inject an Alt press to take the foreground (L5).
            self.guard.show_requested(Instant::now());
            self.emit(ev);
        }

        fn on_timer(&mut self) {
            self.timer_armed = false;
            // SAFETY: own window and timer id on this thread (timers repeat; re-armed below
            // only if needed).
            let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_ID) };
            let now = Instant::now();
            if self.guard.next_probe().is_some_and(|t| now >= t) {
                let down = self.guard.probe_key().map(key_down);
                self.with_guard(|g, out| {
                    let _ = g.probe(now, down, out);
                });
            }
            self.sink.timer(now);
            self.rearm();
        }

        /// Ordered teardown while the window still exists (L1): release keys and report the
        /// tray gone, then unhook, unregister session/power/network notifications, stop the
        /// LL hook, remove our Raw Input registrations, remove the tray icon.
        fn teardown(&mut self) {
            self.with_guard(|g, out| g.input_lost(out));
            self.emit(PlatformEvent::TrayAvailable(false));
            self.unhook();
            if std::mem::take(&mut self.wts) {
                // SAFETY: own window (still alive), registered in `run`.
                let _ = unsafe { WTSUnRegisterSessionNotification(self.hwnd) };
            }
            self.power = None;
            self.network = None;
            self.ll = None;
            let _ = raw_input::rebind(&self.registered, &KeyBindings::default(), self.hwnd);
            self.registered = KeyBindings::default();
            self.tray = None;
            if std::mem::take(&mut self.timer_armed) {
                // SAFETY: own window and timer id on this thread.
                let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_ID) };
            }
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

    unsafe extern "system" fn on_desktop_switch(
        _hook: HWINEVENTHOOK,
        _event: u32,
        _hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        with_state(|st| st.with_guard(|g, out| g.desktop_switch(out)));
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let mut handled = true;
        match msg {
            WM_INPUT => {
                with_state(|st| {
                    // Decoded into a stack value; unconfigured keys are dropped by the filter.
                    if let Some(r) = raw_input::read_input(l) {
                        let now = Instant::now();
                        st.with_guard(|g, out| g.report(r, now, out));
                    }
                });
                // WM_INPUT must still reach DefWindowProc (system cleanup of the report).
                handled = false;
            }
            WM_SV_HOTKEY => with_state(|st| {
                if let Some(slot) = slot_from_code(w.0) {
                    let now = Instant::now();
                    st.with_guard(|g, out| g.hook_edge(slot, l.0 != 0, now, out));
                }
            }),
            WM_SV_POWER => with_state(|st| {
                if let Some(p) = u32::try_from(w.0).ok().and_then(power::decode) {
                    st.emit(PlatformEvent::Power(p));
                }
            }),
            WM_SV_NETWORK => with_state(|st| st.emit(PlatformEvent::NetworkChanged)),
            WM_SV_TRAY => with_state(|st| match TrayItem::from_code(w.0) {
                Some(TrayItem::Show) => st.show_requested(PlatformEvent::Tray(TrayItem::Show)),
                Some(item) => st.emit(PlatformEvent::Tray(item)),
                None => {}
            }),
            WM_SV_DEVICE => with_state(|st| {
                if let Some(ev) = decode_device(w.0) {
                    st.emit(PlatformEvent::Device(ev));
                }
            }),
            WM_SV_SHOW => with_state(|st| st.show_requested(PlatformEvent::ShowRequested)),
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
                if u32::try_from(w.0).is_ok_and(wts_loses_input) {
                    with_state(|st| st.with_guard(|g, out| g.session_change(out)));
                }
            }
            WM_TIMER if w.0 == TIMER_ID => with_state(State::on_timer),
            WM_SV_SHUTDOWN => {
                // Teardown and window destruction happen after the loop, in order (L1).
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
        shared: &Shared,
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
        // SAFETY: own window; unregistered in `State::teardown`.
        let wts = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) }.is_ok();
        let tray = if cfg.tray { Tray::create(hwnd) } else { None };
        if cfg.tray && tray.is_none() {
            tracing::warn!("platform: tray icon not created");
        }
        // The real result (M1): the app hides its window only if this is true.
        shared.tray.store(tray.is_some(), Ordering::Release);
        let mut state = State {
            hwnd,
            sink,
            guard: InputGuard::with_counters(
                KeyBindings::default(),
                GuardConfig::default(),
                shared.counters.clone(),
            ),
            registered: KeyBindings::default(),
            ll_enabled: cfg.ll_hook,
            ll: None,
            tray,
            pending_bindings: shared.pending.clone(),
            timer_armed: false,
            fg_hook: None,
            desktop_hook: None,
            power,
            network,
            wts,
        };
        state.apply_bindings(cfg.bindings);
        STATE.with(|s| *s.borrow_mut() = Some(state));
        shared.alive.store(true, Ordering::Release);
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
        // Proxies stop posting; the app no longer treats the tray as present.
        shared.alive.store(false, Ordering::Release);
        shared.tray.store(false, Ordering::Release);
        // L1: release keys, unregister everything and remove the tray icon while the window
        // still exists; destroy the window last.
        let state = STATE.with(|s| s.borrow_mut().take());
        if let Some(mut st) = state {
            st.teardown();
            drop(st);
        }
        // SAFETY: own window on this thread; destroyed once, after every registration that
        // targets it was removed.
        let _ = unsafe { DestroyWindow(hwnd) };
        // T011-D5: why PTT was cut during this run (plain counts; no key, no time).
        let c = shared.counters.snapshot();
        tracing::debug!(
            watchdog = c.watchdog,
            desktop_switch = c.desktop_switch,
            session_change = c.session_change,
            elevated_foreground = c.elevated_foreground,
            registration_failed = c.registration_failed,
            rebind = c.rebind,
            "platform: forced ptt releases"
        );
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

    use std::time::Duration;

    use crate::raw_input::{RI_KEY_BREAK, RI_KEY_E0};

    const F13: u16 = 0x7C;
    const VK_MENU: u16 = 0x12;
    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn guard(ptt: Hotkey) -> InputGuard {
        InputGuard::new(
            KeyBindings {
                ptt: Some(ptt),
                mute: None,
                deafen: None,
            },
            GuardConfig::default(),
        )
    }

    fn press(g: &mut InputGuard, now: Instant, out: &mut Vec<PlatformEvent>) {
        g.keyboard(F13, 0x64, 0, now, &mut |e| out.push(e));
    }

    const PTT_DOWN: PlatformEvent = PlatformEvent::Hotkey {
        slot: Slot::Ptt,
        pressed: true,
    };
    const PTT_UP: PlatformEvent = PlatformEvent::Hotkey {
        slot: Slot::Ptt,
        pressed: false,
    };

    /// H1(a): press → elevated foreground → InputLost first, and the filter is reset so the
    /// next physical press is a fresh edge (not taken as auto-repeat).
    #[test]
    fn elevated_foreground_releases_and_resets_the_filter() {
        let t0 = Instant::now();
        let mut g = guard(Hotkey::Keyboard(F13));
        let mut out = Vec::new();
        press(&mut g, t0, &mut out);
        g.elevated_foreground(true, &mut |e| out.push(e));
        assert_eq!(
            out,
            [
                PTT_DOWN,
                PlatformEvent::InputLost,
                PlatformEvent::ElevatedForeground(true)
            ]
        );
        assert!(
            !g.ptt_down() && g.next_probe().is_none(),
            "watchdog stopped"
        );
        // Repeated `true`: nothing (no spurious InputLost).
        g.elevated_foreground(true, &mut |e| out.push(e));
        assert_eq!(out.len(), 3);
        // The key is still physically down: Raw Input sends a repeat → a fresh press edge.
        press(&mut g, t0 + MS(50), &mut out);
        assert_eq!(out[3], PTT_DOWN);
        // Back to a normal window: no release edge is invented.
        g.elevated_foreground(false, &mut |e| out.push(e));
        assert_eq!(out[4..], [PlatformEvent::ElevatedForeground(false)]);
    }

    /// H1(b): press → desktop switch (UAC / secure desktop) → InputLost.
    #[test]
    fn desktop_switch_releases() {
        let t0 = Instant::now();
        let mut g = guard(Hotkey::Mouse(4));
        let mut out = Vec::new();
        g.mouse(0x0040, t0, &mut |e| out.push(e)); // XBUTTON1 down
        g.desktop_switch(&mut |e| out.push(e));
        assert_eq!(out, [PTT_DOWN, PlatformEvent::InputLost]);
        assert!(!g.ptt_down());
        // The late real up is not an edge (filter reset).
        g.mouse(0x0080, t0, &mut |e| out.push(e));
        assert_eq!(out.len(), 2);
    }

    /// H1(c): the watchdog runs only while PTT is held, keeps a still-held key open and
    /// releases when the key reads up on [`WATCHDOG_MISSES`] consecutive probes (or at once
    /// when it cannot be read).
    #[test]
    fn ptt_watchdog_confirms_or_releases() {
        assert_eq!(
            WATCHDOG_MISSES, 2,
            "integrator decision: two probes (≈500 ms)"
        );
        let t0 = Instant::now();
        let mut g = guard(Hotkey::Keyboard(F13));
        let mut out = Vec::new();
        assert_eq!(g.next_probe(), None, "not held: no timer");
        assert_eq!(g.probe_key(), Some(F13));
        press(&mut g, t0, &mut out);
        assert_eq!(g.next_probe(), Some(t0 + MS(250)));
        // Too early: nothing.
        assert!(!g.probe(t0 + MS(100), Some(false), &mut |e| out.push(e)));
        // Still down: stays open, re-armed, no edge.
        for i in 1..=8u64 {
            let t = t0 + MS(250 * i);
            assert!(!g.probe(t, Some(true), &mut |e| out.push(e)));
            assert_eq!(g.next_probe(), Some(t + MS(250)));
        }
        assert_eq!(out, [PTT_DOWN], "held key stays open, no spurious edge");
        // Key reads up (lost key-up): the first "up" is not trusted yet (stale read)...
        assert!(!g.probe(t0 + MS(2_250), Some(false), &mut |e| out.push(e)));
        assert_eq!(out, [PTT_DOWN], "one miss keeps the gate open");
        assert!(g.ptt_down());
        assert_eq!(
            g.next_probe(),
            Some(t0 + MS(2_500)),
            "re-armed after a miss"
        );
        // ...the second consecutive "up" releases.
        assert!(g.probe(t0 + MS(2_500), Some(false), &mut |e| out.push(e)));
        assert_eq!(out[1..], [PlatformEvent::InputLost]);
        assert_eq!(g.next_probe(), None, "stops when released");
        assert_eq!(g.counters().get(ReleaseReason::Watchdog), 1);
        // Misses must be consecutive: up, down, up does not release.
        press(&mut g, t0 + MS(2_600), &mut out);
        let n = out.len();
        assert!(!g.probe(t0 + MS(2_850), Some(false), &mut |e| out.push(e)));
        assert!(!g.probe(t0 + MS(3_100), Some(true), &mut |e| out.push(e)));
        assert!(!g.probe(t0 + MS(3_350), Some(false), &mut |e| out.push(e)));
        assert_eq!(out.len(), n, "non-consecutive misses keep the gate open");
        assert!(g.probe(t0 + MS(3_600), Some(false), &mut |e| out.push(e)));
        assert_eq!(out.last(), Some(&PlatformEvent::InputLost));
        // Unknown state releases at once (fail closed), even right after a miss.
        press(&mut g, t0 + MS(3_700), &mut out);
        let n = out.len();
        assert!(g.probe(t0 + MS(3_950), None, &mut |e| out.push(e)));
        assert_eq!(
            out[n..],
            [PlatformEvent::InputLost],
            "unreadable: no second probe"
        );
        press(&mut g, t0 + MS(4_000), &mut out);
        assert!(!g.probe(t0 + MS(4_250), Some(false), &mut |e| out.push(e)));
        assert!(g.probe(t0 + MS(4_500), None, &mut |e| out.push(e)));
        assert_eq!(out.last(), Some(&PlatformEvent::InputLost));
        assert_eq!(g.counters().get(ReleaseReason::Watchdog), 4);
        // Another input-loss event after one miss still releases immediately.
        press(&mut g, t0 + MS(5_000), &mut out);
        assert!(!g.probe(t0 + MS(5_250), Some(false), &mut |e| out.push(e)));
        let n = out.len();
        g.desktop_switch(&mut |e| out.push(e));
        assert_eq!(out[n..], [PlatformEvent::InputLost]);
        assert_eq!(g.next_probe(), None);
        // A miss before a release + new press is forgotten (the count restarts per press).
        press(&mut g, t0 + MS(5_500), &mut out);
        assert!(!g.probe(t0 + MS(5_750), Some(false), &mut |e| out.push(e)));
        g.keyboard(F13, 0x64, RI_KEY_BREAK, t0 + MS(5_800), &mut |e| {
            out.push(e)
        });
        press(&mut g, t0 + MS(5_900), &mut out);
        let n = out.len();
        assert!(!g.probe(t0 + MS(6_150), Some(false), &mut |e| out.push(e)));
        assert_eq!(out.len(), n, "miss count restarts with a new press");
        assert!(g.probe(t0 + MS(6_400), Some(false), &mut |e| out.push(e)));
        assert_eq!(out.last(), Some(&PlatformEvent::InputLost));
        // Normal release stops the watchdog.
        press(&mut g, t0 + MS(4_000), &mut out);
        g.keyboard(F13, 0x64, RI_KEY_BREAK, t0 + MS(4_100), &mut |e| {
            out.push(e)
        });
        assert_eq!(out.last(), Some(&PTT_UP));
        assert_eq!(g.next_probe(), None);
        let n = out.len();
        assert!(!g.probe(t0 + MS(5_000), Some(false), &mut |e| out.push(e)));
        assert_eq!(out.len(), n, "no probe after a normal release");
    }

    /// LL hook edges arm the watchdog too; mouse PTT probes the right virtual key.
    #[test]
    fn hook_edges_arm_the_watchdog() {
        let t0 = Instant::now();
        let mut g = guard(Hotkey::Mouse(5));
        assert_eq!(g.probe_key(), Some(0x06));
        let mut out = Vec::new();
        g.hook_edge(Slot::Ptt, true, t0, &mut |e| out.push(e));
        assert_eq!(g.next_probe(), Some(t0 + MS(250)));
        assert!(!g.probe(t0 + MS(250), Some(false), &mut |e| out.push(e)));
        assert!(g.probe(t0 + MS(500), Some(false), &mut |e| out.push(e)));
        assert_eq!(out, [PTT_DOWN, PlatformEvent::InputLost]);
    }

    /// T011-D5: every forced release of a **held** PTT key is counted under its own reason;
    /// releases with nothing held, normal key-ups and thread exit are not; registration
    /// failures are always counted. The counters are shared (readable from another owner).
    #[test]
    fn release_counters_per_reason() {
        let t0 = Instant::now();
        let counters = Arc::new(ReleaseCounters::default());
        let mut g = InputGuard::with_counters(
            KeyBindings {
                ptt: Some(Hotkey::Keyboard(F13)),
                mute: None,
                deafen: None,
            },
            GuardConfig::default(),
            counters.clone(),
        );
        let mut out = Vec::new();
        let mut sink = |e| out.push(e);
        // Nothing held: no count for any reason.
        g.desktop_switch(&mut sink);
        g.session_change(&mut sink);
        g.elevated_foreground(true, &mut sink);
        g.elevated_foreground(false, &mut sink);
        g.set_bindings(g.bindings(), &mut sink);
        g.input_lost(&mut sink);
        assert_eq!(counters.snapshot(), ReleaseCounts::default());
        // Held: one count per reason.
        let held = |g: &mut InputGuard, t: u64| {
            g.keyboard(F13, 0x64, 0, t0 + MS(t), &mut |_| {});
            assert!(g.ptt_down());
        };
        held(&mut g, 10);
        g.desktop_switch(&mut |_| {});
        held(&mut g, 20);
        g.session_change(&mut |_| {});
        held(&mut g, 30);
        g.session_change(&mut |_| {});
        held(&mut g, 40);
        g.elevated_foreground(true, &mut |_| {});
        g.elevated_foreground(false, &mut |_| {});
        held(&mut g, 50);
        g.set_bindings(g.bindings(), &mut |_| {});
        held(&mut g, 60);
        assert!(g.probe(t0 + MS(310), None, &mut |_| {}));
        // Normal release and thread exit: not counted.
        held(&mut g, 400);
        g.keyboard(F13, 0x64, RI_KEY_BREAK, t0 + MS(410), &mut |_| {});
        held(&mut g, 420);
        g.input_lost(&mut |_| {});
        g.registration_failed();
        g.registration_failed();
        assert_eq!(
            counters.snapshot(),
            ReleaseCounts {
                watchdog: 1,
                desktop_switch: 1,
                session_change: 2,
                elevated_foreground: 1,
                registration_failed: 2,
                rebind: 1,
            }
        );
        assert!(Arc::ptr_eq(g.counters(), &counters));
        // Debug is plain numbers (no key code, no time).
        let s = format!("{counters:?}");
        assert_eq!(
            s,
            "ReleaseCounts { watchdog: 1, desktop_switch: 1, session_change: 2, \
             elevated_foreground: 1, registration_failed: 2, rebind: 1 }"
        );
        assert!(!s.contains("124") && !s.contains("7C"));
    }

    /// Rebinding releases (held keys may never report their release under new bindings).
    #[test]
    fn rebinding_releases() {
        let t0 = Instant::now();
        let mut g = guard(Hotkey::Keyboard(F13));
        let mut out = Vec::new();
        press(&mut g, t0, &mut out);
        g.set_bindings(KeyBindings::default(), &mut |e| out.push(e));
        assert_eq!(out, [PTT_DOWN, PlatformEvent::InputLost]);
        assert_eq!(g.next_probe(), None);
        assert_eq!(g.probe_key(), None);
    }

    /// L5: winit's injected Alt (press + release, reported as right Alt because of
    /// KEYEVENTF_EXTENDEDKEY) right after a show request is not a PTT edge; other keys, later
    /// Alt presses and releases still pass.
    #[test]
    fn injected_focus_alt_is_not_an_edge() {
        let t0 = Instant::now();
        let mut g = InputGuard::new(
            KeyBindings {
                ptt: Some(Hotkey::Keyboard(VK_MENU)),
                mute: Some(Hotkey::Keyboard(F13)),
                deafen: None,
            },
            GuardConfig::default(),
        );
        let mut out = Vec::new();
        g.show_requested(t0);
        // Injected Alt down/up (E0 = extended) 30 ms later.
        g.keyboard(VK_MENU, 0x38, RI_KEY_E0, t0 + MS(30), &mut |e| out.push(e));
        g.keyboard(
            VK_MENU,
            0x38,
            RI_KEY_E0 | RI_KEY_BREAK,
            t0 + MS(31),
            &mut |e| out.push(e),
        );
        // Same through the LL hook path.
        g.hook_edge(Slot::Ptt, true, t0 + MS(32), &mut |e| out.push(e));
        assert!(out.is_empty(), "{out:?}");
        // T011-D1: a release through the LL hook path is never suppressed, not even inside
        // the focus-Alt window (fail closed). Nothing was held here (the press was dropped),
        // so the release reaches the engine as a plain up edge.
        g.hook_edge(Slot::Ptt, false, t0 + MS(33), &mut |e| out.push(e));
        assert_eq!(
            out,
            [PTT_UP],
            "hook release suppressed in the focus-Alt window"
        );
        out.clear();
        // Non-Alt keys are not suppressed.
        g.keyboard(F13, 0x64, 0, t0 + MS(40), &mut |e| out.push(e));
        assert_eq!(
            out,
            [PlatformEvent::Hotkey {
                slot: Slot::Mute,
                pressed: true
            }]
        );
        // After the window: a real Alt press is an edge.
        out.clear();
        g.keyboard(VK_MENU, 0x38, 0, t0 + MS(1_000), &mut |e| out.push(e));
        assert_eq!(out, [PTT_DOWN]);
        // A release is never suppressed (fail closed), even inside a new window.
        g.show_requested(t0 + MS(1_100));
        g.keyboard(VK_MENU, 0x38, RI_KEY_BREAK, t0 + MS(1_150), &mut |e| {
            out.push(e)
        });
        assert_eq!(out, [PTT_DOWN, PTT_UP]);
        // T011-D1, LL hook path: a real Alt press through the hook after the window, then a
        // new show request, then the hook's release inside it: the release passes and stops
        // the watchdog.
        out.clear();
        g.hook_edge(Slot::Ptt, true, t0 + MS(2_200), &mut |e| out.push(e));
        assert!(g.ptt_down());
        g.show_requested(t0 + MS(2_300));
        g.hook_edge(Slot::Ptt, false, t0 + MS(2_350), &mut |e| out.push(e));
        assert_eq!(out, [PTT_DOWN, PTT_UP], "hook release suppressed");
        assert!(!g.ptt_down());
        assert_eq!(g.next_probe(), None);
        // A press through the hook inside the window is still dropped.
        g.hook_edge(Slot::Ptt, true, t0 + MS(2_400), &mut |e| out.push(e));
        assert_eq!(out.len(), 2);
    }

    /// The guard's and the decoded report's `Debug` print no key code.
    #[test]
    fn guard_and_report_debug_have_no_key_codes() {
        // No press: no `Instant` inside (its digits would make the check flaky).
        let g = guard(Hotkey::Keyboard(F13));
        let r = RawReport::Keyboard {
            vkey: F13,
            make_code: 0x64,
            flags: 0,
        };
        let s = format!("{g:?} {r:?} {:?}", RawReport::Mouse { button_flags: 0x40 });
        for bad in [
            "124",
            "7C",
            "7c",
            "100",
            "64",
            "Keyboard(1",
            "Mouse(4",
            "64)",
        ] {
            assert!(!s.contains(bad), "{bad} in {s}");
        }
    }

    #[test]
    fn wts_codes_that_lose_input() {
        for c in [2u32, 4, 6, 7] {
            assert!(wts_loses_input(c), "{c}");
        }
        for c in [0u32, 1, 3, 5, 8, 9, 10, 11] {
            assert!(!wts_loses_input(c), "{c}");
        }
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
