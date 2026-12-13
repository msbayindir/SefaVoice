//! Platform events → engine (T011). Owner: T011.
//!
//! Platform-independent logic between the Windows platform thread (`sv-platform`, Raw Input,
//! tray, power/network notifications, single instance) and the engine. Everything here is
//! deterministic and driven by an explicit `now: Instant`, so it is unit-tested on any OS with
//! a fake event source and a fake clock. The Win32 side is a thin shell that only decodes OS
//! messages into [`HubInput`].
//!
//! Flow:
//! ```text
//! sv-platform (platform thread)          sv-engine::events                    app / session
//!   Raw Input → configured slot only ──► EventHub ──► HubOutput ─┬─► PttSink (Controller::set_ptt_gate)
//!   power / network / device / tray  ──►   (router, debounce)    └─► Mailbox ──► app thread:
//!                                                                     EngineEventRetry → SessionHandle::engine_event
//!                                                                     MediaToggle → SessionCommand::SetMuted/SetDeafened
//! ```
//!
//! Rules (CLAUDE.md, T011):
//! - **Keystrokes are never stored or logged.** The platform shell filters raw input down to
//!   the configured bindings *before* anything reaches this module; here only the abstract
//!   [`Binding`] slot and a pressed flag exist. `Debug` of every input type prints no key code.
//!   This module logs nothing at all.
//! - **Nothing here runs on the audio path.** The platform thread and the app thread are
//!   ordinary threads; the mailbox is lock-free and never blocks the writer.
//! - **PTT** goes to [`PttSink`] (the engine side is `Controller::set_ptt_gate`; the release is
//!   retried there, the press is not — late-opening microphone is not fail-safe). Pre-roll
//!   (~20 ms) and tail (~150–200 ms) are applied by the TX pipeline from `PttConfig`; this
//!   module only produces clean press/release edges (auto-repeat suppressed, release forced on
//!   suspend / session lock / desktop switch / elevated foreground / failed registration /
//!   PTT watchdog / rebinding / quit — **every way of losing input ends with the gate closed**).
//!   [`PttForwarder`] retries a rejected release on the app thread and stops when the session
//!   is gone.
//! - **Mute/deafen hotkeys** do not bypass the controller: they become
//!   `SessionCommand::SetMuted`/`SetDeafened` (the controller applies them to the pipeline *and*
//!   announces them to the peer). [`MediaToggle`] resolves "toggle" against the last request so
//!   two quick presses do not collapse into one.
//! - **Rejected `engine_event`s are retried, not dropped** (REVIEW T006-D6): [`EngineEventRetry`].

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sv_core::audio::Direction;
use sv_core::engine::{DeviceChange, EngineEvent};

use crate::controller::Controller;

// ---------------------------------------------------------------------------------------------
// Inputs and outputs
// ---------------------------------------------------------------------------------------------

/// Hotkey slot. The platform shell maps a physical key/button to a slot only if it is the
/// configured binding; unconfigured keys never leave the platform shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Binding {
    /// Push-to-talk (hold).
    Ptt,
    /// Mute toggle (press).
    Mute,
    /// Deafen toggle (press).
    Deafen,
}

/// Tray menu command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayCommand {
    /// Show (and focus) the main window.
    Show,
    /// Toggle mute.
    ToggleMute,
    /// Toggle deafen.
    ToggleDeafen,
    /// Quit the application.
    Quit,
}

/// One platform input for [`EventHub`]. Carries no key code, device name/id or address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HubInput {
    /// A configured hotkey went down (`true`) or up (`false`). Keyboard auto-repeat may
    /// deliver repeated `true`s; they are suppressed here.
    Hotkey {
        /// Which slot.
        binding: Binding,
        /// Down or up.
        pressed: bool,
    },
    /// Input may have been lost (session locked, raw input re-registered, focus to a secure
    /// desktop, the PTT watchdog found the key up): every held key is treated as released.
    InputLost,
    /// The foreground window belongs to an elevated process (`true`) / no longer (`false`).
    /// Raw Input from it does not reach this non-elevated process (UIPI), so a held key's
    /// release may never arrive: `true` releases everything (fail closed), like
    /// [`Self::InputLost`]. Also reported in [`HotkeyStatus`].
    ElevatedForeground(bool),
    /// Result of (re)registering the hotkeys with the OS (Raw Input). `ok = false` while a
    /// hotkey is bound: hotkeys do not work (in PTT mode the microphone stays closed); reported
    /// in [`HotkeyStatus`] so the UI can show a hint (T012).
    HotkeyRegistration {
        /// Registration succeeded (or nothing needed registering).
        ok: bool,
    },
    /// The tray icon exists (`true`) / is gone (`false`, e.g. the platform thread stopped).
    /// `false` shows the window: a hidden window without a tray icon could not be brought back.
    TrayAvailable(bool),
    /// The system is suspending (`PBT_APMSUSPEND`).
    Suspending,
    /// The system resumed (`PBT_APMRESUMEAUTOMATIC` / `PBT_APMRESUMESUSPEND`; duplicates are
    /// merged).
    Resumed,
    /// An IP interface or unicast address changed (bursty; debounced here).
    NetworkChanged,
    /// Audio device event, already filtered and coalesced by `sv_audio_io::events`
    /// (`AudioDevice` or `BluetoothEndpoint`). Other variants are ignored.
    Device(EngineEvent),
    /// Tray menu.
    Tray(TrayCommand),
    /// The single-instance channel asked to show the window (a second instance was started).
    ShowRequested,
}

/// Sink of [`EventHub`] decisions. Implementations must not block (the hub runs on the
/// platform thread, which also pumps Raw Input).
pub trait HubOutput {
    /// PTT gate edge.
    fn ptt(&mut self, pressed: bool);
    /// Toggle mute (resolved later by [`MediaToggle`]).
    fn toggle_mute(&mut self);
    /// Toggle deafen.
    fn toggle_deafen(&mut self);
    /// Engine event for the session (`SessionHandle::engine_event`).
    fn engine(&mut self, ev: EngineEvent);
    /// Show and focus the main window.
    fn show_window(&mut self);
    /// Quit the application.
    fn quit(&mut self);
    /// Hotkey health changed (for a UI hint; T012). Default: ignored.
    fn hotkey_status(&mut self, _status: HotkeyStatus) {}
}

/// Hotkey health, for a UI hint (T012). Default: healthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HotkeyStatus {
    /// Registering the bound hotkeys with the OS failed: they do not work.
    pub registration_failed: bool,
    /// The foreground application runs elevated: hotkeys may not reach SefaVoice.
    pub elevated_foreground: bool,
}

impl HotkeyStatus {
    const fn bits(self) -> u8 {
        (self.registration_failed as u8) | ((self.elevated_foreground as u8) << 1)
    }

    const fn from_bits(b: u8) -> Self {
        Self {
            registration_failed: b & 1 != 0,
            elevated_foreground: b & 2 != 0,
        }
    }
}

/// Hub timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubConfig {
    /// Network notifications arrive in bursts (one per interface/address/family). One
    /// `NetworkChanged` is emitted after this much quiet …
    pub network_quiet: Duration,
    /// … but at most this long after the first notification of the burst (the recovery
    /// target is < 5 s end to end).
    pub network_max_delay: Duration,
    /// A second resume notification within this window (without a suspend in between) is the
    /// same resume (`PBT_APMRESUMESUSPEND` follows `PBT_APMRESUMEAUTOMATIC`).
    pub resume_dedupe: Duration,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            network_quiet: Duration::from_millis(500),
            network_max_delay: Duration::from_millis(2_000),
            resume_dedupe: Duration::from_secs(5),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Hotkey router
// ---------------------------------------------------------------------------------------------

/// Which hotkeys are active. Built from `sv_core::settings::VoiceSettings`; the platform shell
/// registers Raw Input only for the device classes these need (none by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HotkeyBindings {
    /// PTT mode on and a PTT key configured. Default: off (open microphone).
    pub ptt: bool,
    /// Mute toggle key configured.
    pub mute: bool,
    /// Deafen toggle key configured.
    pub deafen: bool,
}

impl HotkeyBindings {
    /// From settings: PTT is active only if PTT mode is enabled **and** a key is set.
    pub fn from_settings(v: &sv_core::settings::VoiceSettings) -> Self {
        Self {
            ptt: v.ptt.enabled && v.ptt_key.is_some(),
            mute: v.mute_key.is_some(),
            deafen: v.deafen_key.is_some(),
        }
    }

    const fn active(self, b: Binding) -> bool {
        match b {
            Binding::Ptt => self.ptt,
            Binding::Mute => self.mute,
            Binding::Deafen => self.deafen,
        }
    }

    /// Any hotkey active (otherwise no Raw Input registration at all).
    pub const fn any(self) -> bool {
        self.ptt || self.mute || self.deafen
    }
}

/// Hotkey action decided by [`HotkeyRouter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    /// PTT gate edge.
    Ptt(bool),
    /// Toggle mute.
    ToggleMute,
    /// Toggle deafen.
    ToggleDeafen,
}

/// Turns slot down/up reports into clean actions: auto-repeat suppressed, toggles fire on
/// the press edge only, PTT release forced when input may be lost or bindings change.
#[derive(Debug, Clone, Default)]
pub struct HotkeyRouter {
    bindings: HotkeyBindings,
    ptt_down: bool,
    mute_down: bool,
    deafen_down: bool,
}

impl HotkeyRouter {
    /// New router.
    pub fn new(bindings: HotkeyBindings) -> Self {
        Self {
            bindings,
            ..Self::default()
        }
    }

    /// Active bindings.
    pub const fn bindings(&self) -> HotkeyBindings {
        self.bindings
    }

    /// PTT currently held (as seen by the router).
    pub const fn ptt_held(&self) -> bool {
        self.ptt_down
    }

    /// A slot went down/up.
    pub fn on_hotkey(&mut self, binding: Binding, pressed: bool) -> Option<HotkeyAction> {
        if !self.bindings.active(binding) {
            return None;
        }
        let (down, action) = match binding {
            Binding::Ptt => (&mut self.ptt_down, HotkeyAction::Ptt(pressed)),
            Binding::Mute => (&mut self.mute_down, HotkeyAction::ToggleMute),
            Binding::Deafen => (&mut self.deafen_down, HotkeyAction::ToggleDeafen),
        };
        if *down == pressed {
            // Auto-repeat (down, down, …) or a stray up.
            return None;
        }
        *down = pressed;
        match action {
            HotkeyAction::Ptt(_) => Some(action),
            // Toggles act on the press edge only.
            _ if pressed => Some(action),
            _ => None,
        }
    }

    /// Input may have been lost: everything is released. Returns the PTT release if PTT was
    /// held (toggles never fire on release).
    pub fn release_all(&mut self) -> Option<HotkeyAction> {
        self.mute_down = false;
        self.deafen_down = false;
        if std::mem::take(&mut self.ptt_down) {
            Some(HotkeyAction::Ptt(false))
        } else {
            None
        }
    }

    /// New bindings (settings changed). A held PTT is released first (the key that is now
    /// held may no longer be the PTT key, and its release would be filtered out).
    pub fn set_bindings(&mut self, bindings: HotkeyBindings) -> Option<HotkeyAction> {
        let released = self.release_all();
        self.bindings = bindings;
        released
    }
}

// ---------------------------------------------------------------------------------------------
// Event hub
// ---------------------------------------------------------------------------------------------

/// Platform-thread state machine: hotkeys, power, debounced network notifications, devices,
/// tray and single-instance requests → [`HubOutput`].
#[derive(Debug, Clone)]
pub struct EventHub {
    cfg: HubConfig,
    router: HotkeyRouter,
    suspended: bool,
    last_resume: Option<Instant>,
    /// Pending network burst: (first notification, last notification).
    net_pending: Option<(Instant, Instant)>,
    status: HotkeyStatus,
}

impl EventHub {
    /// New hub.
    pub fn new(bindings: HotkeyBindings, cfg: HubConfig) -> Self {
        Self {
            cfg,
            router: HotkeyRouter::new(bindings),
            suspended: false,
            last_resume: None,
            net_pending: None,
            status: HotkeyStatus::default(),
        }
    }

    /// Current hotkey health.
    pub const fn hotkey_status(&self) -> HotkeyStatus {
        self.status
    }

    fn set_status(&mut self, status: HotkeyStatus, out: &mut dyn HubOutput) {
        if status != self.status {
            self.status = status;
            out.hotkey_status(status);
        }
    }

    fn release_all(&mut self, out: &mut dyn HubOutput) {
        if let Some(a) = self.router.release_all() {
            Self::emit_hotkey(a, out);
        }
    }

    /// Hotkey router (read only).
    pub const fn router(&self) -> &HotkeyRouter {
        &self.router
    }

    /// Between `Suspending` and `Resumed`.
    pub const fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// New bindings; a held PTT is released.
    pub fn set_bindings(&mut self, bindings: HotkeyBindings, out: &mut dyn HubOutput) {
        if let Some(a) = self.router.set_bindings(bindings) {
            Self::emit_hotkey(a, out);
        }
    }

    fn emit_hotkey(a: HotkeyAction, out: &mut dyn HubOutput) {
        match a {
            HotkeyAction::Ptt(p) => out.ptt(p),
            HotkeyAction::ToggleMute => out.toggle_mute(),
            HotkeyAction::ToggleDeafen => out.toggle_deafen(),
        }
    }

    /// One input. Afterwards the caller should arm a timer for [`Self::next_deadline`] and call
    /// [`Self::tick`] when it fires.
    pub fn input(&mut self, ev: HubInput, now: Instant, out: &mut dyn HubOutput) {
        match ev {
            HubInput::Hotkey { binding, pressed } => {
                if let Some(a) = self.router.on_hotkey(binding, pressed) {
                    Self::emit_hotkey(a, out);
                }
            }
            HubInput::InputLost => self.release_all(out),
            HubInput::ElevatedForeground(elevated) => {
                // Fail closed: the key-up from an elevated window may never reach us.
                if elevated {
                    self.release_all(out);
                }
                let s = HotkeyStatus {
                    elevated_foreground: elevated,
                    ..self.status
                };
                self.set_status(s, out);
            }
            HubInput::HotkeyRegistration { ok } => {
                if !ok {
                    self.release_all(out);
                }
                let s = HotkeyStatus {
                    registration_failed: !ok,
                    ..self.status
                };
                self.set_status(s, out);
            }
            HubInput::TrayAvailable(available) => {
                if !available {
                    out.show_window();
                }
            }
            HubInput::Suspending => {
                // The key-up may never arrive across a sleep: release first (privacy).
                self.release_all(out);
                // A pending network burst is superseded by the resume (the session refreshes
                // candidates on `ResumedFromSleep`).
                self.net_pending = None;
                if !self.suspended {
                    self.suspended = true;
                    out.engine(EngineEvent::Suspending);
                }
            }
            HubInput::Resumed => {
                let duplicate = !self.suspended
                    && self
                        .last_resume
                        .is_some_and(|t| now.saturating_duration_since(t) < self.cfg.resume_dedupe);
                self.suspended = false;
                if duplicate {
                    return;
                }
                self.last_resume = Some(now);
                // Resume implies a candidate refresh; a network burst already pending is
                // covered by it.
                self.net_pending = None;
                out.engine(EngineEvent::ResumedFromSleep);
            }
            HubInput::NetworkChanged => {
                self.net_pending = Some(match self.net_pending {
                    Some((first, _)) => (first, now),
                    None => (now, now),
                });
                self.tick(now, out);
            }
            HubInput::Device(e) => {
                if matches!(
                    e,
                    EngineEvent::AudioDevice { .. } | EngineEvent::BluetoothEndpoint { .. }
                ) {
                    out.engine(e);
                }
            }
            HubInput::Tray(TrayCommand::Show) | HubInput::ShowRequested => out.show_window(),
            HubInput::Tray(TrayCommand::ToggleMute) => out.toggle_mute(),
            HubInput::Tray(TrayCommand::ToggleDeafen) => out.toggle_deafen(),
            HubInput::Tray(TrayCommand::Quit) => {
                self.release_all(out);
                out.quit();
            }
        }
    }

    /// When [`Self::tick`] must be called next (`None`: nothing pending).
    pub fn next_deadline(&self) -> Option<Instant> {
        let (first, last) = self.net_pending?;
        if self.suspended {
            return None;
        }
        let quiet = last.checked_add(self.cfg.network_quiet)?;
        let max = first.checked_add(self.cfg.network_max_delay)?;
        Some(quiet.min(max))
    }

    /// Timer: emits the debounced `NetworkChanged` when due.
    pub fn tick(&mut self, now: Instant, out: &mut dyn HubOutput) {
        if self.suspended {
            return;
        }
        if let Some(due) = self.next_deadline()
            && now >= due
        {
            self.net_pending = None;
            out.engine(EngineEvent::NetworkChanged);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// PTT sink
// ---------------------------------------------------------------------------------------------

/// Where PTT edges go. The engine implementation is [`Controller::set_ptt_gate`].
pub trait PttSink {
    /// Applies a PTT edge. `false`: not accepted now (the controller retries a release by
    /// itself; a press is intentionally not retried).
    fn set_ptt_gate(&mut self, pressed: bool) -> bool;
}

impl PttSink for Controller {
    fn set_ptt_gate(&mut self, pressed: bool) -> bool {
        Controller::set_ptt_gate(self, pressed).is_ok()
    }
}

// ---------------------------------------------------------------------------------------------
// Lock-free mailbox: platform thread → app thread
// ---------------------------------------------------------------------------------------------

/// Engine-event ring capacity (bursts are already coalesced upstream).
pub const MAILBOX_EVENTS: usize = 64;

#[derive(Debug, Default)]
struct MailShared {
    ptt_pressed: AtomicBool,
    ptt_edges: AtomicU32,
    mute_toggles: AtomicU32,
    deafen_toggles: AtomicU32,
    show: AtomicBool,
    quit: AtomicBool,
    /// [`HotkeyStatus`] bits and a "changed since the last drain" flag.
    hotkey_status: AtomicU8,
    hotkey_status_changed: AtomicBool,
    /// The event ring was full: the reader emits a safe "resync" set instead.
    overflowed: AtomicBool,
    overflow_count: AtomicU64,
}

/// Wake-up of the reader (e.g. `egui::Context::request_repaint`). Called at most once per
/// [`MailboxWriter::flush`].
pub type MailboxWake = Arc<dyn Fn() + Send + Sync>;

/// Writer end (platform thread). Never blocks; nothing is ever lost permanently:
/// PTT is a level (last edge wins), toggles are counters, show/quit are flags, engine events
/// go through a bounded ring whose overflow degrades to a resync set.
pub struct MailboxWriter {
    events: rtrb::Producer<EngineEvent>,
    shared: Arc<MailShared>,
    wake: Option<MailboxWake>,
    dirty: bool,
}

impl core::fmt::Debug for MailboxWriter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MailboxWriter").finish_non_exhaustive()
    }
}

/// Reader end (app thread).
pub struct MailboxReader {
    events: rtrb::Consumer<EngineEvent>,
    shared: Arc<MailShared>,
    seen_ptt_edges: u32,
}

impl core::fmt::Debug for MailboxReader {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MailboxReader").finish_non_exhaustive()
    }
}

/// New mailbox.
pub fn mailbox(wake: Option<MailboxWake>) -> (MailboxWriter, MailboxReader) {
    let (p, c) = rtrb::RingBuffer::new(MAILBOX_EVENTS);
    let shared = Arc::new(MailShared::default());
    (
        MailboxWriter {
            events: p,
            shared: shared.clone(),
            wake,
            dirty: false,
        },
        MailboxReader {
            events: c,
            shared,
            seen_ptt_edges: 0,
        },
    )
}

impl MailboxWriter {
    /// Wakes the reader once if anything was posted since the last flush.
    pub fn flush(&mut self) {
        if std::mem::take(&mut self.dirty)
            && let Some(w) = self.wake.as_ref()
        {
            w();
        }
    }
}

impl HubOutput for MailboxWriter {
    fn ptt(&mut self, pressed: bool) {
        self.shared.ptt_pressed.store(pressed, Ordering::Release);
        self.shared.ptt_edges.fetch_add(1, Ordering::AcqRel);
        self.dirty = true;
    }

    fn toggle_mute(&mut self) {
        self.shared.mute_toggles.fetch_add(1, Ordering::AcqRel);
        self.dirty = true;
    }

    fn toggle_deafen(&mut self) {
        self.shared.deafen_toggles.fetch_add(1, Ordering::AcqRel);
        self.dirty = true;
    }

    fn engine(&mut self, ev: EngineEvent) {
        if self.events.push(ev).is_err() {
            self.shared.overflowed.store(true, Ordering::Release);
            self.shared.overflow_count.fetch_add(1, Ordering::AcqRel);
        }
        self.dirty = true;
    }

    fn show_window(&mut self) {
        self.shared.show.store(true, Ordering::Release);
        self.dirty = true;
    }

    fn quit(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.dirty = true;
    }

    fn hotkey_status(&mut self, status: HotkeyStatus) {
        self.shared
            .hotkey_status
            .store(status.bits(), Ordering::Release);
        self.shared
            .hotkey_status_changed
            .store(true, Ordering::Release);
        self.dirty = true;
    }
}

/// What the reader found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MailBatch {
    /// PTT level, if at least one edge happened since the last drain.
    pub ptt: Option<bool>,
    /// Mute toggles requested (apply `n % 2`; see [`MediaToggle::toggle_n`]).
    pub mute_toggles: u32,
    /// Deafen toggles requested.
    pub deafen_toggles: u32,
    /// Show the window.
    pub show: bool,
    /// Quit.
    pub quit: bool,
    /// Hotkey health, if it changed since the last drain.
    pub hotkey_status: Option<HotkeyStatus>,
    /// Engine events in arrival order (after an overflow: followed by the resync set).
    pub events: Vec<EngineEvent>,
}

impl MailBatch {
    /// Nothing to do.
    pub fn is_empty(&self) -> bool {
        self.ptt.is_none()
            && self.mute_toggles == 0
            && self.deafen_toggles == 0
            && !self.show
            && !self.quit
            && self.hotkey_status.is_none()
            && self.events.is_empty()
    }
}

/// Events that recover every engine-visible state after an overflow: candidate refresh (also
/// after a lost resume notification) and a reopen of both streams. (Only reached if the app
/// did not drain 64 coalesced events.)
pub const RESYNC_EVENTS: [EngineEvent; 4] = [
    EngineEvent::NetworkChanged,
    EngineEvent::ResumedFromSleep,
    EngineEvent::AudioDevice {
        direction: Direction::Capture,
        change: DeviceChange::DefaultChanged,
    },
    EngineEvent::AudioDevice {
        direction: Direction::Render,
        change: DeviceChange::DefaultChanged,
    },
];

impl MailboxReader {
    /// Takes everything posted so far (app thread; not real-time).
    pub fn drain(&mut self) -> MailBatch {
        let edges = self.shared.ptt_edges.load(Ordering::Acquire);
        let ptt = (edges != self.seen_ptt_edges).then(|| {
            self.seen_ptt_edges = edges;
            self.shared.ptt_pressed.load(Ordering::Acquire)
        });
        let mut events = Vec::with_capacity(self.events.slots());
        while let Ok(e) = self.events.pop() {
            events.push(e);
        }
        if self.shared.overflowed.swap(false, Ordering::AcqRel) {
            events.extend_from_slice(&RESYNC_EVENTS);
        }
        MailBatch {
            ptt,
            mute_toggles: self.shared.mute_toggles.swap(0, Ordering::AcqRel),
            deafen_toggles: self.shared.deafen_toggles.swap(0, Ordering::AcqRel),
            show: self.shared.show.swap(false, Ordering::AcqRel),
            quit: self.shared.quit.swap(false, Ordering::AcqRel),
            hotkey_status: self
                .shared
                .hotkey_status_changed
                .swap(false, Ordering::AcqRel)
                .then(|| {
                    HotkeyStatus::from_bits(self.shared.hotkey_status.load(Ordering::Acquire))
                }),
            events,
        }
    }

    /// Engine events lost to a full ring (replaced by [`RESYNC_EVENTS`]).
    pub fn overflow_count(&self) -> u64 {
        self.shared.overflow_count.load(Ordering::Acquire)
    }
}

// ---------------------------------------------------------------------------------------------
// Retry of rejected engine events (REVIEW T006-D6)
// ---------------------------------------------------------------------------------------------

/// Pending engine events at most (a full session queue is transient; beyond this the oldest
/// is dropped and counted).
pub const RETRY_CAPACITY: usize = 32;

/// `SessionHandle::engine_event` returns `false` when the bounded control queue is full. The
/// event is kept here (in order) and re-sent on the next [`Self::flush`] instead of being
/// dropped. A repeat of the newest pending event is merged.
#[derive(Debug, Default)]
pub struct EngineEventRetry {
    pending: VecDeque<EngineEvent>,
    dropped: u64,
}

impl EngineEventRetry {
    /// Empty.
    pub fn new() -> Self {
        Self {
            pending: VecDeque::with_capacity(RETRY_CAPACITY),
            dropped: 0,
        }
    }

    /// Sends `ev` after anything still pending (order kept). `send` returns `false` when the
    /// receiver rejected the event.
    pub fn dispatch(&mut self, ev: EngineEvent, send: &mut dyn FnMut(EngineEvent) -> bool) {
        if self.pending.back() != Some(&ev) {
            if self.pending.len() >= RETRY_CAPACITY {
                let _ = self.pending.pop_front();
                self.dropped = self.dropped.saturating_add(1);
            }
            self.pending.push_back(ev);
        }
        self.flush(send);
    }

    /// Re-sends pending events in order until one is rejected.
    pub fn flush(&mut self, send: &mut dyn FnMut(EngineEvent) -> bool) {
        while let Some(ev) = self.pending.front().copied() {
            if !send(ev) {
                return;
            }
            let _ = self.pending.pop_front();
        }
    }

    /// Events waiting for a retry (the caller schedules another flush).
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Pending count.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Events dropped because more than [`RETRY_CAPACITY`] were pending.
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }
}

// ---------------------------------------------------------------------------------------------
// Mute / deafen toggle resolution
// ---------------------------------------------------------------------------------------------

/// How long the last requested value is trusted over the published status (the status is
/// published by the session thread a tick later).
pub const TOGGLE_TRUST: Duration = Duration::from_millis(1_000);

/// Resolves a "toggle" into an absolute `SetMuted(x)`/`SetDeafened(x)` value. Two quick
/// presses before the session publishes the first must toggle twice, not send the same value
/// twice.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaToggle {
    last: Option<(bool, Instant)>,
}

impl MediaToggle {
    /// Next value for one toggle. `published`: the session's last published request
    /// (`StatusView::user_muted` / `user_deafened`).
    pub fn toggle(&mut self, published: bool, now: Instant) -> bool {
        self.toggle_n(published, 1, now).unwrap_or(published)
    }

    /// Next value for `n` toggles; `None` if `n` is even (no change).
    pub fn toggle_n(&mut self, published: bool, n: u32, now: Instant) -> Option<bool> {
        if n == 0 {
            return None;
        }
        let base = match self.last {
            Some((v, t)) if now.saturating_duration_since(t) < TOGGLE_TRUST => v,
            _ => published,
        };
        let next = if n % 2 == 1 { !base } else { base };
        self.last = Some((next, now));
        (n % 2 == 1).then_some(next)
    }

    /// Forget the last request (e.g. the session restarted).
    pub fn reset(&mut self) {
        self.last = None;
    }
}

// ---------------------------------------------------------------------------------------------
// PTT forwarding to the session (app thread)
// ---------------------------------------------------------------------------------------------

/// Outcome of offering a PTT edge to the session (`SessionHandle::try_set_ptt_gate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateSend {
    /// Queued for the session thread.
    Accepted,
    /// The bounded control queue is full (transient): a release must be retried.
    Full,
    /// The session thread is gone: nothing transmits any more, the gate counts as closed and
    /// nothing is retried.
    Closed,
}

/// App-side PTT forwarding: a rejected **release** is retried (the microphone must not stay
/// open), a rejected **press** is not (a late-opening microphone is not fail-safe), and a
/// session that is gone ends the retry (no endless repaint loop, REVIEW T011 L3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PttForwarder {
    release_pending: bool,
}

impl PttForwarder {
    /// A release is waiting for a retry (the caller schedules another call soon).
    pub const fn release_pending(&self) -> bool {
        self.release_pending
    }

    /// No session: nothing to release.
    pub fn reset(&mut self) {
        self.release_pending = false;
    }

    fn release(&mut self, send: &mut dyn FnMut(bool) -> GateSend) {
        self.release_pending = send(false) == GateSend::Full;
    }

    /// Applies the PTT level from the mailbox (`None`: no new edge; a pending release is
    /// retried).
    pub fn edge(&mut self, pressed: Option<bool>, send: &mut dyn FnMut(bool) -> GateSend) {
        match pressed {
            Some(true) => {
                // A pending release goes first (order kept); while it is still rejected the
                // press is not sent.
                if self.release_pending {
                    self.release(send);
                }
                if !self.release_pending {
                    let _ = send(true);
                }
            }
            Some(false) => self.release(send),
            None if self.release_pending => self.release(send),
            None => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Window visibility vs. tray (app thread)
// ---------------------------------------------------------------------------------------------

/// The window may be hidden (start hidden / close to tray) only if the user wants it **and** a
/// tray icon really exists; otherwise it could never be brought back.
pub const fn may_hide_window(tray_active: bool, wanted: bool) -> bool {
    tray_active && wanted
}

/// A hidden window must be shown again once the tray icon is gone.
pub const fn must_reveal_window(hidden: bool, tray_active: bool) -> bool {
    hidden && !tray_active
}

// ---------------------------------------------------------------------------------------------
// Settings → engine (app start)
// ---------------------------------------------------------------------------------------------

/// Adaptation settings for the session's chain factories from the settings-file switch
/// (`[platform] adaptive_network`, default on; REVIEW T009 O1): `true` →
/// [`AdaptSettings::default`] (adaptive jitter + encoder adaptation), `false` →
/// [`AdaptSettings::disabled`] (T003 fixed behaviour). Read once at app start.
pub fn adapt_settings(adaptive_network: bool) -> crate::adapt::AdaptSettings {
    if adaptive_network {
        crate::adapt::AdaptSettings::default()
    } else {
        crate::adapt::AdaptSettings::disabled()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct Rec {
        out: Vec<String>,
    }

    impl HubOutput for Rec {
        fn ptt(&mut self, pressed: bool) {
            self.out.push(format!("ptt:{pressed}"));
        }
        fn toggle_mute(&mut self) {
            self.out.push("mute".into());
        }
        fn toggle_deafen(&mut self) {
            self.out.push("deafen".into());
        }
        fn engine(&mut self, ev: EngineEvent) {
            self.out.push(format!("{ev:?}"));
        }
        fn show_window(&mut self) {
            self.out.push("show".into());
        }
        fn quit(&mut self) {
            self.out.push("quit".into());
        }
        fn hotkey_status(&mut self, s: HotkeyStatus) {
            self.out.push(format!(
                "status:reg_failed={},elevated={}",
                s.registration_failed, s.elevated_foreground
            ));
        }
    }

    const ALL: HotkeyBindings = HotkeyBindings {
        ptt: true,
        mute: true,
        deafen: true,
    };

    fn key(binding: Binding, pressed: bool) -> HubInput {
        HubInput::Hotkey { binding, pressed }
    }

    #[test]
    fn defaults_are_open_mic_and_no_hotkeys() {
        let v = sv_core::settings::VoiceSettings::default();
        let b = HotkeyBindings::from_settings(&v);
        assert_eq!(b, HotkeyBindings::default());
        assert!(!b.any());
        // PTT key configured but PTT mode off: still open mic, no PTT binding.
        let v = sv_core::settings::VoiceSettings {
            ptt_key: Some(sv_core::settings::Hotkey::Mouse(4)),
            ..v
        };
        assert!(!HotkeyBindings::from_settings(&v).ptt);
    }

    #[test]
    fn auto_repeat_is_suppressed_and_edges_are_clean() {
        let mut r = HotkeyRouter::new(ALL);
        assert_eq!(
            r.on_hotkey(Binding::Ptt, true),
            Some(HotkeyAction::Ptt(true))
        );
        for _ in 0..30 {
            assert_eq!(r.on_hotkey(Binding::Ptt, true), None, "auto-repeat");
        }
        assert!(r.ptt_held());
        assert_eq!(
            r.on_hotkey(Binding::Ptt, false),
            Some(HotkeyAction::Ptt(false))
        );
        assert_eq!(r.on_hotkey(Binding::Ptt, false), None, "stray up");
        // Toggles fire on press only, once per press.
        assert_eq!(
            r.on_hotkey(Binding::Mute, true),
            Some(HotkeyAction::ToggleMute)
        );
        assert_eq!(r.on_hotkey(Binding::Mute, true), None);
        assert_eq!(r.on_hotkey(Binding::Mute, false), None);
        assert_eq!(
            r.on_hotkey(Binding::Deafen, true),
            Some(HotkeyAction::ToggleDeafen)
        );
    }

    #[test]
    fn inactive_bindings_are_ignored() {
        let mut r = HotkeyRouter::new(HotkeyBindings {
            mute: true,
            ..HotkeyBindings::default()
        });
        assert_eq!(r.on_hotkey(Binding::Ptt, true), None);
        assert_eq!(r.on_hotkey(Binding::Deafen, true), None);
        assert_eq!(
            r.on_hotkey(Binding::Mute, true),
            Some(HotkeyAction::ToggleMute)
        );
    }

    #[test]
    fn ptt_released_on_input_loss_suspend_rebind_and_quit() {
        let t0 = Instant::now();
        for lose in [
            HubInput::InputLost,
            HubInput::Suspending,
            HubInput::Tray(TrayCommand::Quit),
        ] {
            let mut hub = EventHub::new(ALL, HubConfig::default());
            let mut rec = Rec::default();
            hub.input(key(Binding::Ptt, true), t0, &mut rec);
            hub.input(lose, t0, &mut rec);
            assert_eq!(rec.out[0], "ptt:true");
            assert_eq!(rec.out[1], "ptt:false", "{lose:?}: {:?}", rec.out);
            // The late real key-up is a stray up: no second release.
            hub.input(key(Binding::Ptt, false), t0, &mut rec);
            assert_eq!(
                rec.out.iter().filter(|s| *s == "ptt:false").count(),
                1,
                "{lose:?}"
            );
        }
        let mut hub = EventHub::new(ALL, HubConfig::default());
        let mut rec = Rec::default();
        hub.input(key(Binding::Ptt, true), t0, &mut rec);
        hub.set_bindings(HotkeyBindings::default(), &mut rec);
        assert_eq!(rec.out, ["ptt:true", "ptt:false"]);
        hub.input(key(Binding::Ptt, true), t0, &mut rec);
        assert_eq!(rec.out.len(), 2, "PTT no longer bound");
    }

    #[test]
    fn suspend_resume_are_deduplicated() {
        let t0 = Instant::now();
        let mut hub = EventHub::new(HotkeyBindings::default(), HubConfig::default());
        let mut rec = Rec::default();
        hub.input(HubInput::Suspending, t0, &mut rec);
        hub.input(HubInput::Suspending, t0, &mut rec);
        assert!(hub.is_suspended());
        let t1 = t0 + Duration::from_secs(600);
        hub.input(HubInput::Resumed, t1, &mut rec); // RESUMEAUTOMATIC
        hub.input(HubInput::Resumed, t1 + Duration::from_millis(800), &mut rec); // RESUMESUSPEND
        assert_eq!(rec.out, ["Suspending", "ResumedFromSleep"]);
        // A later, separate resume (without suspend notification, e.g. modern standby) counts.
        hub.input(HubInput::Resumed, t1 + Duration::from_secs(60), &mut rec);
        assert_eq!(rec.out.len(), 3);
    }

    #[test]
    fn network_burst_is_debounced_with_fake_clock() {
        let cfg = HubConfig::default();
        let t0 = Instant::now();
        let mut hub = EventHub::new(HotkeyBindings::default(), cfg);
        let mut rec = Rec::default();
        // 10 notifications 100 ms apart (one burst).
        for i in 0..10u64 {
            let t = t0 + Duration::from_millis(100 * i);
            hub.input(HubInput::NetworkChanged, t, &mut rec);
            hub.tick(t, &mut rec);
        }
        assert!(rec.out.is_empty());
        let last = t0 + Duration::from_millis(900);
        // Max delay (2 s after the first) is later than quiet (500 ms after the last).
        assert_eq!(hub.next_deadline(), Some(last + cfg.network_quiet));
        hub.tick(last + Duration::from_millis(499), &mut rec);
        assert!(rec.out.is_empty());
        hub.tick(last + cfg.network_quiet, &mut rec);
        assert_eq!(rec.out, ["NetworkChanged"]);
        assert_eq!(hub.next_deadline(), None);
    }

    #[test]
    fn endless_network_burst_is_capped_by_max_delay() {
        let cfg = HubConfig::default();
        let t0 = Instant::now();
        let mut hub = EventHub::new(HotkeyBindings::default(), cfg);
        let mut rec = Rec::default();
        let mut t = t0;
        while t < t0 + Duration::from_secs(5) {
            hub.input(HubInput::NetworkChanged, t, &mut rec);
            if let Some(d) = hub.next_deadline()
                && d <= t
            {
                hub.tick(t, &mut rec);
            }
            t += Duration::from_millis(200);
        }
        // One emission per ≤ 2 s, never starved.
        let n = rec.out.iter().filter(|s| *s == "NetworkChanged").count();
        assert!((2..=3).contains(&n), "{n}: {:?}", rec.out);
    }

    #[test]
    fn network_during_suspend_is_folded_into_resume() {
        let t0 = Instant::now();
        let mut hub = EventHub::new(HotkeyBindings::default(), HubConfig::default());
        let mut rec = Rec::default();
        hub.input(HubInput::NetworkChanged, t0, &mut rec);
        hub.input(HubInput::Suspending, t0, &mut rec);
        hub.input(HubInput::NetworkChanged, t0, &mut rec);
        assert_eq!(hub.next_deadline(), None, "no timer while suspended");
        hub.tick(t0 + Duration::from_secs(10), &mut rec);
        hub.input(HubInput::Resumed, t0 + Duration::from_secs(20), &mut rec);
        hub.tick(t0 + Duration::from_secs(30), &mut rec);
        assert_eq!(rec.out, ["Suspending", "ResumedFromSleep"]);
        // A network change after resume is reported (Wi-Fi reconnects seconds later).
        let t = t0 + Duration::from_secs(31);
        hub.input(HubInput::NetworkChanged, t, &mut rec);
        hub.tick(t + Duration::from_secs(1), &mut rec);
        assert_eq!(rec.out.last().unwrap(), "NetworkChanged");
    }

    #[test]
    fn device_tray_and_show_mapping() {
        let t0 = Instant::now();
        let mut hub = EventHub::new(HotkeyBindings::default(), HubConfig::default());
        let mut rec = Rec::default();
        let dev = EngineEvent::AudioDevice {
            direction: Direction::Capture,
            change: DeviceChange::Removed,
        };
        hub.input(HubInput::Device(dev), t0, &mut rec);
        hub.input(
            HubInput::Device(EngineEvent::BluetoothEndpoint {
                direction: Direction::Capture,
            }),
            t0,
            &mut rec,
        );
        // Not a device event: ignored (the platform cannot inject session events).
        hub.input(HubInput::Device(EngineEvent::NetworkChanged), t0, &mut rec);
        hub.input(HubInput::Tray(TrayCommand::Show), t0, &mut rec);
        hub.input(HubInput::ShowRequested, t0, &mut rec);
        hub.input(HubInput::Tray(TrayCommand::ToggleMute), t0, &mut rec);
        hub.input(HubInput::Tray(TrayCommand::ToggleDeafen), t0, &mut rec);
        hub.input(HubInput::Tray(TrayCommand::Quit), t0, &mut rec);
        assert_eq!(
            rec.out,
            [
                "AudioDevice { direction: Capture, change: Removed }",
                "BluetoothEndpoint { direction: Capture }",
                "show",
                "show",
                "mute",
                "deafen",
                "quit"
            ]
        );
    }

    #[test]
    fn mailbox_keeps_final_state_and_wakes_once() {
        let wakes = Arc::new(AtomicU32::new(0));
        let w = wakes.clone();
        let (mut tx, mut rx) = mailbox(Some(Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        })));
        tx.ptt(true);
        tx.ptt(false);
        tx.ptt(true);
        tx.toggle_mute();
        tx.toggle_mute();
        tx.toggle_mute();
        tx.toggle_deafen();
        tx.show_window();
        tx.engine(EngineEvent::Suspending);
        tx.engine(EngineEvent::ResumedFromSleep);
        tx.flush();
        tx.flush();
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        let b = rx.drain();
        assert_eq!(b.ptt, Some(true));
        assert_eq!(b.mute_toggles, 3);
        assert_eq!(b.deafen_toggles, 1);
        assert!(b.show && !b.quit);
        assert_eq!(
            b.events,
            [EngineEvent::Suspending, EngineEvent::ResumedFromSleep]
        );
        assert!(rx.drain().is_empty());
        // Release only: level false is still delivered.
        tx.ptt(false);
        assert_eq!(rx.drain().ptt, Some(false));
    }

    #[test]
    fn mailbox_overflow_degrades_to_resync() {
        let (mut tx, mut rx) = mailbox(None);
        for _ in 0..(MAILBOX_EVENTS + 10) {
            tx.engine(EngineEvent::NetworkChanged);
        }
        let b = rx.drain();
        assert_eq!(b.events.len(), MAILBOX_EVENTS + RESYNC_EVENTS.len());
        assert_eq!(&b.events[MAILBOX_EVENTS..], &RESYNC_EVENTS);
        assert_eq!(rx.overflow_count(), 10);
        assert!(rx.drain().events.is_empty());
    }

    #[test]
    fn rejected_engine_events_are_retried_in_order() {
        let mut retry = EngineEventRetry::new();
        let mut accepted = Vec::new();
        let mut open = false;
        let mut send = |e: EngineEvent| {
            if open {
                accepted.push(e);
            }
            open
        };
        retry.dispatch(EngineEvent::Suspending, &mut send);
        retry.dispatch(EngineEvent::ResumedFromSleep, &mut send);
        retry.dispatch(EngineEvent::ResumedFromSleep, &mut send); // merged
        assert_eq!(retry.pending_len(), 2);
        assert!(retry.has_pending());
        open = true;
        let mut send = |e: EngineEvent| {
            accepted.push(e);
            open
        };
        retry.flush(&mut send);
        assert!(!retry.has_pending());
        assert_eq!(
            accepted,
            [EngineEvent::Suspending, EngineEvent::ResumedFromSleep]
        );
        assert_eq!(retry.dropped(), 0);
    }

    #[test]
    fn retry_is_bounded() {
        let mut retry = EngineEventRetry::new();
        let mut reject = |_e: EngineEvent| false;
        for i in 0..(RETRY_CAPACITY + 5) {
            let ev = if i % 2 == 0 {
                EngineEvent::Suspending
            } else {
                EngineEvent::ResumedFromSleep
            };
            retry.dispatch(ev, &mut reject);
        }
        assert_eq!(retry.pending_len(), RETRY_CAPACITY);
        assert_eq!(retry.dropped(), 5);
    }

    #[test]
    fn media_toggle_uses_last_request_then_published_state() {
        let t0 = Instant::now();
        let mut m = MediaToggle::default();
        // Published: not muted. Two quick presses: mute, then unmute.
        assert!(m.toggle(false, t0));
        assert!(!m.toggle(false, t0 + Duration::from_millis(50)));
        // Long after: the published state is the truth again (e.g. muted from the UI).
        assert!(!m.toggle(true, t0 + Duration::from_secs(5)));
        assert_eq!(m.toggle_n(false, 2, t0 + Duration::from_secs(10)), None);
        assert_eq!(
            m.toggle_n(false, 3, t0 + Duration::from_secs(20)),
            Some(true)
        );
        m.reset();
        assert!(m.toggle(false, t0 + Duration::from_secs(20)));
    }

    /// H1: every way of losing input ends with the gate closed; no spurious release edges.
    #[test]
    fn elevated_foreground_and_desktop_switch_close_the_gate() {
        let t0 = Instant::now();
        let mut hub = EventHub::new(ALL, HubConfig::default());
        let mut rec = Rec::default();
        // Press → an elevated window takes the foreground → released.
        hub.input(key(Binding::Ptt, true), t0, &mut rec);
        hub.input(HubInput::ElevatedForeground(true), t0, &mut rec);
        assert_eq!(
            rec.out,
            [
                "ptt:true",
                "ptt:false",
                "status:reg_failed=false,elevated=true"
            ]
        );
        assert!(!hub.router().ptt_held());
        // The real key-up arriving later is a stray up; leaving the elevated window releases
        // nothing (no spurious edge).
        hub.input(key(Binding::Ptt, false), t0, &mut rec);
        hub.input(HubInput::ElevatedForeground(false), t0, &mut rec);
        hub.input(HubInput::ElevatedForeground(true), t0, &mut rec);
        assert_eq!(
            rec.out[3..],
            [
                "status:reg_failed=false,elevated=false",
                "status:reg_failed=false,elevated=true"
            ]
        );
        assert!(hub.hotkey_status().elevated_foreground);
        // Press → desktop switch (UAC / secure desktop; the platform shell reports it as
        // InputLost) → released exactly once.
        let mut rec = Rec::default();
        hub.input(key(Binding::Ptt, true), t0, &mut rec);
        hub.input(HubInput::InputLost, t0, &mut rec);
        hub.input(HubInput::InputLost, t0, &mut rec);
        assert_eq!(rec.out, ["ptt:true", "ptt:false"]);
        // Toggles held across the loss do not fire again and do not re-fire on release.
        let mut rec = Rec::default();
        hub.input(key(Binding::Mute, true), t0, &mut rec);
        hub.input(HubInput::ElevatedForeground(false), t0, &mut rec);
        hub.input(HubInput::ElevatedForeground(true), t0, &mut rec);
        hub.input(key(Binding::Mute, false), t0, &mut rec);
        assert_eq!(rec.out.iter().filter(|s| *s == "mute").count(), 1);
        assert!(
            !rec.out.iter().any(|s| s.starts_with("ptt")),
            "{:?}",
            rec.out
        );
    }

    #[test]
    fn registration_failure_releases_and_is_reported() {
        let t0 = Instant::now();
        let mut hub = EventHub::new(ALL, HubConfig::default());
        let mut rec = Rec::default();
        hub.input(HubInput::HotkeyRegistration { ok: true }, t0, &mut rec);
        assert!(rec.out.is_empty(), "healthy is the default: {:?}", rec.out);
        hub.input(key(Binding::Ptt, true), t0, &mut rec);
        hub.input(HubInput::HotkeyRegistration { ok: false }, t0, &mut rec);
        hub.input(HubInput::HotkeyRegistration { ok: false }, t0, &mut rec);
        assert_eq!(
            rec.out,
            [
                "ptt:true",
                "ptt:false",
                "status:reg_failed=true,elevated=false"
            ]
        );
        hub.input(HubInput::HotkeyRegistration { ok: true }, t0, &mut rec);
        assert_eq!(
            rec.out.last().unwrap(),
            "status:reg_failed=false,elevated=false"
        );
    }

    #[test]
    fn tray_loss_shows_the_window() {
        let t0 = Instant::now();
        let mut hub = EventHub::new(HotkeyBindings::default(), HubConfig::default());
        let mut rec = Rec::default();
        hub.input(HubInput::TrayAvailable(true), t0, &mut rec);
        assert!(rec.out.is_empty());
        hub.input(HubInput::TrayAvailable(false), t0, &mut rec);
        assert_eq!(rec.out, ["show"]);
    }

    #[test]
    fn mailbox_delivers_hotkey_status_once() {
        let (mut tx, mut rx) = mailbox(None);
        assert_eq!(rx.drain().hotkey_status, None);
        let s = HotkeyStatus {
            registration_failed: true,
            elevated_foreground: false,
        };
        tx.hotkey_status(s);
        let b = rx.drain();
        assert!(!b.is_empty());
        assert_eq!(b.hotkey_status, Some(s));
        assert!(rx.drain().is_empty());
        let s = HotkeyStatus {
            registration_failed: false,
            elevated_foreground: true,
        };
        tx.hotkey_status(s);
        assert_eq!(rx.drain().hotkey_status, Some(s));
    }

    #[test]
    fn resync_covers_resume_network_and_both_streams() {
        assert!(RESYNC_EVENTS.contains(&EngineEvent::ResumedFromSleep));
        assert!(RESYNC_EVENTS.contains(&EngineEvent::NetworkChanged));
        for direction in [Direction::Capture, Direction::Render] {
            assert!(RESYNC_EVENTS.contains(&EngineEvent::AudioDevice {
                direction,
                change: DeviceChange::DefaultChanged
            }));
        }
    }

    /// L3: a full queue retries the release; a gone session ends the retry (no endless loop)
    /// and counts as closed; a press is never retried and never overtakes a pending release.
    #[test]
    fn ptt_forwarder_retries_release_until_accepted_or_session_gone() {
        let mut sent = Vec::new();
        let mut f = PttForwarder::default();
        let mut reply = GateSend::Full;
        f.edge(Some(false), &mut |p| {
            sent.push(p);
            reply
        });
        assert!(f.release_pending());
        // A press while the release is still rejected: not sent.
        f.edge(Some(true), &mut |p| {
            sent.push(p);
            reply
        });
        assert_eq!(sent, [false, false]);
        assert!(f.release_pending());
        // Retry on the next poll; accepted.
        reply = GateSend::Accepted;
        f.edge(None, &mut |p| {
            sent.push(p);
            reply
        });
        assert!(!f.release_pending());
        f.edge(None, &mut |p| {
            sent.push(p);
            reply
        });
        assert_eq!(sent, [false, false, false], "nothing more once accepted");
        // Pending release then press, both accepted: release first, then press.
        reply = GateSend::Full;
        f.edge(Some(false), &mut |p| {
            sent.push(p);
            reply
        });
        reply = GateSend::Accepted;
        f.edge(Some(true), &mut |p| {
            sent.push(p);
            reply
        });
        assert_eq!(sent[3..], [false, false, true]);
        // Session gone: the release is not retried forever.
        sent.clear();
        f.edge(Some(false), &mut |p| {
            sent.push(p);
            GateSend::Closed
        });
        assert!(!f.release_pending(), "disconnected must not loop");
        f.edge(None, &mut |p| {
            sent.push(p);
            GateSend::Closed
        });
        assert_eq!(sent, [false]);
        // A rejected press is never retried.
        sent.clear();
        f.edge(Some(true), &mut |p| {
            sent.push(p);
            GateSend::Full
        });
        f.edge(None, &mut |p| {
            sent.push(p);
            GateSend::Accepted
        });
        assert_eq!(sent, [true]);
        f.edge(Some(false), &mut |_| GateSend::Full);
        f.reset();
        assert!(!f.release_pending());
    }

    /// M1: hidden only with a real tray icon; shown again once it is gone.
    #[test]
    fn window_hides_only_with_a_tray_and_reappears_without_one() {
        assert!(may_hide_window(true, true));
        assert!(!may_hide_window(false, true), "no tray: never hide");
        assert!(!may_hide_window(true, false));
        assert!(must_reveal_window(true, false));
        assert!(!must_reveal_window(true, true));
        assert!(!must_reveal_window(false, false));
    }

    /// L7: an even count refreshes the trust window, so a quick single toggle after it
    /// toggles the last request, not the stale published state.
    #[test]
    fn media_toggle_even_count_then_quick_single_toggle() {
        let t0 = Instant::now();
        let mut m = MediaToggle::default();
        // Published state stays `false` (the session has not published yet).
        assert!(m.toggle(false, t0)); // request: muted
        assert_eq!(
            m.toggle_n(false, 2, t0 + Duration::from_millis(900)),
            None,
            "even: no change"
        );
        // 1.5 s after the first toggle (beyond TOGGLE_TRUST from it) but 600 ms after the
        // even pair: the base is still the last request (muted) → unmute.
        assert!(!m.toggle(false, t0 + Duration::from_millis(1_500)));
    }

    /// T009 O1: the settings switch maps to adaptation on (default settings) / off (the T003
    /// fixed behaviour: fixed jitter target, no encoder adapter).
    #[test]
    fn adapt_settings_follow_the_switch() {
        use crate::adapt::AdaptSettings;
        let on = adapt_settings(true);
        assert_eq!(on, AdaptSettings::default());
        assert!(on.enabled);
        assert!(on.encoder_adapter().is_some());
        let off = adapt_settings(false);
        assert_eq!(off, AdaptSettings::disabled());
        assert!(!off.enabled);
        assert!(
            off.encoder_adapter().is_none(),
            "off: encoder parameters fixed"
        );
    }

    #[test]
    fn hub_input_debug_has_no_key_code() {
        let s = format!(
            "{:?} {:?}",
            key(Binding::Ptt, true),
            HubInput::Tray(TrayCommand::Show)
        );
        assert_eq!(s, "Hotkey { binding: Ptt, pressed: true } Tray(Show)");
    }
}
