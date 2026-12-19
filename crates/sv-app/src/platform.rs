//! Platform bridge (T011): connects the `sv-platform` thread (Raw Input hotkeys, tray,
//! power/network notifications, single-instance "show") and the audio device watcher to the
//! UI thread and the session.
//!
//! - The platform thread decides (`sv_engine::events::EventHub`) and posts into a lock-free
//!   mailbox; the writer wakes the UI **once** per batch with `request_repaint`
//!   (ADR-007 Ek A: no other repaint is requested while hidden).
//! - The UI thread (`logic`) drains the mailbox: engine events go to the session through a
//!   bounded retry (REVIEW T006-D6), toggles come back as counts, show/quit as flags.
//! - Nothing here runs on the audio path. Nothing logs key codes, device ids/names or
//!   addresses.
//! - PTT (optional; default open microphone): bound only when `voice.ptt.enabled` and a PTT
//!   key are set. Edges come back as [`UiActions::ptt`]; the app sends them through
//!   `sv_engine::events::PttForwarder` with `SessionHandle::try_set_ptt_gate`
//!   (→ `Controller::set_ptt_gate`). Mute/deafen always win. Every way of losing input
//!   (lock, desktop switch, elevated foreground, PTT watchdog, platform thread exit) arrives as
//!   a release (fail closed).
//! - The window is hidden only while a tray icon really exists ([`PlatformBridge::tray_active`]:
//!   the real creation result, false once the platform thread stops).
//! - T012: hotkeys are re-bound at runtime ([`PlatformBridge::set_bindings`]): the Raw Input
//!   registration through `PlatformProxy::set_bindings` (held keys are released), the hub's
//!   router through a lock-free cell the sink reads before routing the next input. The
//!   forced-release counters (T011-D8) and Bluetooth/audio-loss hints are exposed for the
//!   diagnostics view and warnings.
//!
//! T018 (ADR-011 addendum 2026-12-19): on the macOS trial there is no platform thread (no
//! tray, power/network notifications or device watcher, T015-B). The bridge there owns only
//! the hotkey path: the same hub and mailbox as on Windows, fed by a listen-only event tap
//! (`sv_platform::mac_tap`) that runs **only** while a key usable on the Mac is bound and the
//! "Input Monitoring" permission is granted. The permission is checked (never requested) every
//! [`PERMISSION_CHECK`] while it is needed and missing; it is requested only from the
//! "Ask for permission" button ([`PlatformBridge::request_permission`]). Without a running
//! tap push-to-talk is not applied (open microphone + banner; nothing pretends to work).
//! The code shared by both bridges (the hub sink) is in `mod hub`, moved unchanged out of the
//! Windows module.

use sv_platform::settings_store::SettingsFile;

/// What the UI must do after a drain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiActions {
    /// PTT level after the last edge since the previous drain (`None`: no edge).
    pub ptt: Option<bool>,
    /// Mute toggles requested (hotkey or tray).
    pub mute_toggles: u32,
    /// Deafen toggles requested.
    pub deafen_toggles: u32,
    /// Show and focus the window (tray, second instance).
    pub show: bool,
    /// Quit (tray).
    pub quit: bool,
    /// Hotkey health changed (registration failed / elevated foreground; UI hint in T012).
    pub hotkey_status: Option<sv_engine::events::HotkeyStatus>,
    /// A Bluetooth capture endpoint was reported (hands-free quality warning, T012).
    pub bluetooth_capture: bool,
}

/// PTT configuration the session gets: PTT mode only if a PTT key is bound too (PTT without a
/// key would keep the microphone closed for good). Otherwise the default (open microphone).
pub fn effective_ptt(file: &SettingsFile) -> sv_core::pipeline::PttConfig {
    let v = &file.settings.voice;
    if v.ptt.enabled && v.ptt_key.is_some() {
        v.ptt
    } else {
        sv_core::pipeline::PttConfig::default()
    }
}

/// Adaptation settings the session's chain factories get (`[platform] adaptive_network`,
/// default on; REVIEW T009 O1). The mapping itself is `sv_engine::events::adapt_settings`
/// (unit-tested on every OS).
pub fn effective_adapt(file: &SettingsFile) -> sv_engine::adapt::AdaptSettings {
    sv_engine::events::adapt_settings(file.platform.adaptive_network)
}

/// "Start with Windows" (T012-E): the current state, read from the registry (the single
/// source; nothing is written here). `None`: the state could not be read. The executable
/// path is never logged.
#[cfg(windows)]
pub fn autostart_state() -> Option<sv_platform::autostart::AutostartState> {
    use sv_platform::autostart;
    let cmd = autostart::current_exe_command().ok()?;
    match autostart::query(autostart::PRODUCT, &cmd) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(error = %e, "app: autostart state unreadable");
            None
        }
    }
}

/// Applies the user's explicit choice: on → writes this executable's quoted path to
/// `HKCU\...\Run\SefaVoice`; off → deletes that value. Only the per-user hive; no elevation.
/// T012E-D6: the state is **always** read back afterwards — also when the change failed — so
/// the checkbox shows the truth and can be used again; the failure is a separate flag.
#[cfg(windows)]
pub fn set_autostart(on: bool) -> crate::vm::settings::AutostartUi {
    use sv_platform::autostart;
    let result = if on {
        autostart::current_exe_command().and_then(|cmd| autostart::enable(autostart::PRODUCT, &cmd))
    } else {
        autostart::disable(autostart::PRODUCT)
    };
    let changed = match result {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(error = %e, on, "app: autostart change failed");
            false
        }
    };
    crate::vm::settings::AutostartUi::after_change(changed, autostart_state())
}

/// macOS trial: no autostart (not offered; `vm::caps` never calls this). Nothing is read.
#[cfg(not(windows))]
pub const fn autostart_state() -> Option<sv_platform::autostart::AutostartState> {
    None
}

/// macOS trial: no autostart; nothing is written and the change is reported as failed (the
/// checkbox is disabled, `SefaApp::set_autostart` returns before calling this).
#[cfg(not(windows))]
pub const fn set_autostart(_on: bool) -> crate::vm::settings::AutostartUi {
    crate::vm::settings::AutostartUi::after_change(false, None)
}

#[cfg(windows)]
pub use self::win::{PlatformBridge, ShowSlot};

#[cfg(target_os = "macos")]
pub use self::mac::PlatformBridge;

/// T018: how often the macOS permission is checked while it is needed and missing (a check,
/// `CGPreflightListenEventAccess`, never a request).
#[cfg(target_os = "macos")]
pub const PERMISSION_CHECK: std::time::Duration = std::time::Duration::from_secs(2);

/// Shared by the Windows and macOS bridges (moved unchanged out of the Windows module, T018):
/// the sink that turns platform events into hub decisions and mailbox posts.
mod hub {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::time::Instant;

    use sv_core::settings::VoiceSettings;
    use sv_engine::events::{
        Binding, EventHub, HotkeyBindings, HubConfig, HubInput, MailboxWriter, TrayCommand,
    };
    use sv_platform::message_window::{PlatformEvent, PlatformSink};
    use sv_platform::power::PowerEvent;
    use sv_platform::raw_input::Slot;
    use sv_platform::tray::TrayItem;

    /// Pending hub bindings (T012 runtime rebinding): bit 3 = pending, bits 0..2 = PTT, mute,
    /// deafen. Written by the UI thread, taken by the platform thread before it routes the
    /// next input (lock-free; no key code inside).
    pub type PendingHubBindings = Arc<AtomicU8>;

    const PENDING: u8 = 1 << 3;

    const fn pack_hub(b: HotkeyBindings) -> u8 {
        PENDING | (b.ptt as u8) | ((b.mute as u8) << 1) | ((b.deafen as u8) << 2)
    }

    const fn unpack_hub(v: u8) -> HotkeyBindings {
        HotkeyBindings {
            ptt: v & 1 != 0,
            mute: v & 2 != 0,
            deafen: v & 4 != 0,
        }
    }

    /// UI thread: new bindings for the hub's router (taken before the next input).
    pub fn store_pending(pending: &PendingHubBindings, voice: &VoiceSettings) {
        pending.store(
            pack_hub(HotkeyBindings::from_settings(voice)),
            Ordering::Release,
        );
    }

    /// Runs on the platform thread: decode → hub → mailbox (never blocks).
    pub struct HubSink {
        hub: EventHub,
        out: MailboxWriter,
        pending: PendingHubBindings,
    }

    impl HubSink {
        pub fn new(voice: &VoiceSettings, out: MailboxWriter, pending: PendingHubBindings) -> Self {
            Self {
                hub: EventHub::new(HotkeyBindings::from_settings(voice), HubConfig::default()),
                out,
                pending,
            }
        }

        /// New bindings from the UI apply before the next input is routed.
        fn take_bindings(&mut self) {
            let v = self.pending.swap(0, Ordering::AcqRel);
            if v & PENDING != 0 {
                self.hub.set_bindings(unpack_hub(v), &mut self.out);
            }
        }
    }

    const fn binding(s: Slot) -> Binding {
        match s {
            Slot::Ptt => Binding::Ptt,
            Slot::Mute => Binding::Mute,
            Slot::Deafen => Binding::Deafen,
        }
    }

    const fn tray_command(t: TrayItem) -> TrayCommand {
        match t {
            TrayItem::Show => TrayCommand::Show,
            TrayItem::ToggleMute => TrayCommand::ToggleMute,
            TrayItem::ToggleDeafen => TrayCommand::ToggleDeafen,
            TrayItem::Quit => TrayCommand::Quit,
        }
    }

    impl PlatformSink for HubSink {
        fn event(&mut self, ev: PlatformEvent, now: Instant) {
            self.take_bindings();
            let input = match ev {
                PlatformEvent::Hotkey { slot, pressed } => HubInput::Hotkey {
                    binding: binding(slot),
                    pressed,
                },
                PlatformEvent::InputLost => HubInput::InputLost,
                PlatformEvent::Power(PowerEvent::Suspending) => HubInput::Suspending,
                PlatformEvent::Power(PowerEvent::Resumed) => HubInput::Resumed,
                PlatformEvent::NetworkChanged => HubInput::NetworkChanged,
                PlatformEvent::Device(e) => HubInput::Device(e),
                PlatformEvent::Tray(t) => HubInput::Tray(tray_command(t)),
                PlatformEvent::ShowRequested => HubInput::ShowRequested,
                PlatformEvent::ElevatedForeground(e) => {
                    // No window title, process name or id.
                    tracing::debug!(elevated = e, "platform: foreground elevation changed");
                    HubInput::ElevatedForeground(e)
                }
                PlatformEvent::HotkeyRegistration { ok } => HubInput::HotkeyRegistration { ok },
                PlatformEvent::TrayAvailable(a) => HubInput::TrayAvailable(a),
                _ => return,
            };
            self.hub.input(input, now, &mut self.out);
            self.out.flush();
        }

        fn timer(&mut self, now: Instant) {
            self.take_bindings();
            self.hub.tick(now, &mut self.out);
            self.out.flush();
        }

        fn next_deadline(&self) -> Option<Instant> {
            self.hub.next_deadline()
        }
    }

    /// Mailbox batch → UI actions, engine events → the session through the bounded retry
    /// (shared by both bridges; unchanged from the Windows bridge).
    pub fn drain(
        reader: &mut sv_engine::events::MailboxReader,
        retry: &mut sv_engine::events::EngineEventRetry,
        session: Option<&sv_engine::session::SessionHandle>,
    ) -> super::UiActions {
        use sv_core::audio::Direction;
        use sv_core::engine::EngineEvent;
        let batch = reader.drain();
        let bluetooth_capture = batch.events.iter().any(|e| {
            matches!(
                e,
                EngineEvent::BluetoothEndpoint {
                    direction: Direction::Capture
                }
            )
        });
        match session {
            Some(h) => {
                let mut send = |e: EngineEvent| h.engine_event(e);
                retry.flush(&mut send);
                for ev in batch.events {
                    retry.dispatch(ev, &mut send);
                }
            }
            None => *retry = sv_engine::events::EngineEventRetry::new(),
        }
        super::UiActions {
            ptt: batch.ptt,
            mute_toggles: batch.mute_toggles,
            deafen_toggles: batch.deafen_toggles,
            show: batch.show,
            quit: batch.quit,
            hotkey_status: batch.hotkey_status,
            bluetooth_capture,
        }
    }
}

/// macOS trial (T018): the hotkey path only (see the module documentation).
#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU8;
    use std::time::Instant;

    use sv_core::settings::VoiceSettings;
    use sv_engine::events::{EngineEventRetry, MailboxReader, MailboxWake, mailbox};
    use sv_engine::session::{SessionHandle, StatusView};
    use sv_platform::mac_tap::{
        TapError, TapHandle, binding_usable, listen_access, request_listen_access, tap_mask,
    };
    use sv_platform::message_window::{
        PlatformEvent, PlatformSink, ReleaseCounters, ReleaseCounts,
    };
    use sv_platform::raw_input::KeyBindings;
    use sv_platform::settings_store::SettingsFile;

    use super::hub::{self, HubSink, PendingHubBindings};
    use super::{PERMISSION_CHECK, UiActions};
    use crate::vm::caps::{PermissionInput, tap_lost_plan};

    /// UI-thread side. Dropping it stops the tap thread (held keys are released first).
    pub struct PlatformBridge {
        // Field order = drop order (T018-D7): the tap thread first — it owns the sink while it
        // runs and posts its last releases into the mailbox while the reader still exists.
        tap: Option<TapHandle>,
        reader: MailboxReader,
        retry: EngineEventRetry,
        pending: PendingHubBindings,
        counters: Arc<ReleaseCounters>,
        /// The sink while no tap runs.
        sink: Option<Box<dyn PlatformSink>>,
        bindings: KeyBindings,
        /// Last permission check said "granted".
        granted: bool,
        /// "Ask for permission" was pressed in this run.
        requested: bool,
        last_check: Option<Instant>,
        /// The tap could not be created although permitted: not retried on its own (no
        /// thread every few seconds); the next rebinding tries again.
        failed: bool,
    }

    impl core::fmt::Debug for PlatformBridge {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("PlatformBridge")
                .field("tap_running", &self.tap.is_some())
                .finish_non_exhaustive()
        }
    }

    impl PlatformBridge {
        /// Builds the bridge; the tap starts only if a usable key is bound and the permission
        /// is already granted (nothing is requested here). Always `Some` (the `Option` keeps
        /// the Windows signature).
        pub fn start(file: &SettingsFile, wake: MailboxWake) -> Option<Self> {
            let voice = &file.settings.voice;
            let (writer, reader) = mailbox(Some(wake));
            let pending: PendingHubBindings = Arc::new(AtomicU8::new(0));
            let sink = HubSink::new(voice, writer, pending.clone());
            let mut b = Self {
                tap: None,
                reader,
                retry: EngineEventRetry::new(),
                pending,
                counters: Arc::new(ReleaseCounters::default()),
                sink: Some(Box::new(sink)),
                bindings: KeyBindings::from_settings(voice),
                granted: false,
                requested: false,
                last_check: None,
                failed: false,
            };
            b.try_start(Instant::now());
            Some(b)
        }

        /// A usable key is bound (a tap is needed at all).
        fn needed(&self) -> bool {
            tap_mask(&self.bindings).is_some()
        }

        /// Starts the tap for the current bindings if needed and permitted (permission
        /// checked, never requested). `true`: it runs now.
        fn try_start(&mut self, now: Instant) -> bool {
            if self.tap.is_some() {
                return true;
            }
            if !self.needed() {
                return false;
            }
            self.last_check = Some(now);
            self.granted = listen_access();
            if !self.granted {
                return false;
            }
            let Some(sink) = self.sink.take() else {
                return false;
            };
            match TapHandle::start(self.bindings, sink, self.counters.clone()) {
                Ok(t) => {
                    self.tap = Some(t);
                    true
                }
                Err((e, mut sink)) => {
                    if e == TapError::CreateFailed || e == TapError::Thread {
                        self.failed = true;
                        // The registration failed although the permission is there: the
                        // usual "shortcuts failed" warning (no key code, no details).
                        tracing::warn!(error = %e, "platform: macOS event tap not started");
                        sink.event(PlatformEvent::HotkeyRegistration { ok: false }, now);
                    }
                    self.sink = Some(sink);
                    false
                }
            }
        }

        /// Stops the tap (if any) and takes the sink back. `rebind`: held keys are released
        /// as a rebinding.
        fn stop_tap(&mut self, rebind: bool) {
            if let Some(t) = self.tap.take()
                && let Some(sink) = t.stop(rebind)
            {
                self.sink = Some(sink);
            }
        }

        /// No tray on the macOS trial.
        pub const fn tray_active(&self) -> bool {
            false
        }

        /// Drains the mailbox (UI thread); see the Windows bridge.
        pub fn poll(&mut self, session: Option<&SessionHandle>) -> UiActions {
            hub::drain(&mut self.reader, &mut self.retry, session)
        }

        /// New hotkey bindings at runtime: the tap is stopped (held keys released, counted as
        /// `Rebind`) and started again for the new keys if any is usable and the permission
        /// is granted. `false`: the hotkey path is lost (the sink did not come back).
        pub fn set_bindings(&mut self, voice: &VoiceSettings) -> bool {
            hub::store_pending(&self.pending, voice);
            self.stop_tap(true);
            self.bindings = KeyBindings::from_settings(voice);
            self.failed = false;
            if self.sink.is_none() {
                return false;
            }
            self.try_start(Instant::now());
            true
        }

        /// Forced PTT releases per reason (plain counts).
        pub fn release_counts(&self) -> ReleaseCounts {
            self.counters.snapshot()
        }

        /// Rejected engine events wait for another `poll`.
        pub fn retry_pending(&self) -> bool {
            self.retry.has_pending()
        }

        /// No tray on the macOS trial.
        pub fn sync_tray(&mut self, _status: &StatusView) {}

        /// Push-to-talk can work for `voice`: the tap runs and the PTT key is usable on the
        /// Mac. Otherwise the session gets the open microphone.
        pub fn ptt_possible_for(&self, voice: &VoiceSettings) -> bool {
            self.tap.is_some() && voice.ptt_key.is_some_and(binding_usable)
        }

        /// Permission state for Settings and the banners (`needed`: a usable key is bound).
        pub fn permission(&self) -> Option<PermissionInput> {
            Some(PermissionInput {
                needed: self.needed(),
                granted: self.granted || self.tap.is_some(),
                requested: self.requested,
                running: self.tap.is_some(),
            })
        }

        /// "Ask for permission" (explicit user action, the only place the system request is
        /// made). Starts the tap at once if it is granted already.
        pub fn request_permission(&mut self) {
            if !self.needed() || self.tap.is_some() {
                return;
            }
            self.requested = true;
            self.granted = request_listen_access();
            self.try_start(Instant::now());
        }

        /// T018-O1: the tap thread gave up on its own (it already released everything and
        /// posted "shortcuts failed", which woke the UI). The tap is dropped and the sink taken
        /// back; push-to-talk falls back to the open microphone. The permission is checked
        /// again so the banner tells the truth: still granted → "shortcuts could not be
        /// started" stays (no automatic retry, like a failed start); missing (e.g. taken back
        /// while running) → the permission banner instead, and the tap starts again once the
        /// permission is back. `true`: the tap was dropped.
        fn drop_lost_tap(&mut self, now: Instant) -> bool {
            if !self.tap.as_ref().is_some_and(TapHandle::lost) {
                return false;
            }
            self.stop_tap(false);
            self.last_check = Some(now);
            self.granted = listen_access();
            let plan = tap_lost_plan(self.granted);
            self.failed = !plan.retry_when_permitted;
            tracing::warn!(
                permission = self.granted,
                "platform: macOS event tap stopped working; shortcuts off"
            );
            if !plan.keep_failed_status
                && let Some(sink) = self.sink.as_mut()
            {
                // The cause is the missing permission, which has its own banner; the
                // "could not be started, quit and open again" status would mislead.
                sink.event(PlatformEvent::HotkeyRegistration { ok: true }, now);
            }
            true
        }

        /// Called every UI pass: drops a tap that stopped working on its own
        /// ([`Self::drop_lost_tap`]); while a usable key is bound and no tap runs, checks the
        /// permission every [`PERMISSION_CHECK`] and starts the tap once it is granted.
        /// `true`: the tap started or was dropped (push-to-talk must follow). `next`: when to
        /// call again.
        pub fn maintain(&mut self, now: Instant) -> (bool, Option<Instant>) {
            if self.drop_lost_tap(now) {
                let next = (!self.failed && self.needed())
                    .then(|| self.last_check.map(|t| t + PERMISSION_CHECK))
                    .flatten();
                return (true, next);
            }
            if self.tap.is_some() || !self.needed() || self.sink.is_none() || self.failed {
                return (false, None);
            }
            let due = self
                .last_check
                .is_none_or(|t| now.saturating_duration_since(t) >= PERMISSION_CHECK);
            let started = due && self.try_start(now);
            let next = (!started)
                .then(|| self.last_check.map(|t| t + PERMISSION_CHECK))
                .flatten();
            (started, next)
        }
    }
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::AtomicU8;
    use std::sync::{Arc, OnceLock};

    use sv_audio_io::events::DeviceWatcher;
    use sv_core::engine::EngineEvent;
    use sv_core::settings::VoiceSettings;
    use sv_engine::events::{EngineEventRetry, MailboxReader, MailboxWake, mailbox};
    use sv_engine::session::{SessionHandle, StatusView};
    use sv_platform::message_window::{
        PlatformConfig, PlatformHandle, PlatformProxy, ReleaseCounts,
    };
    use sv_platform::raw_input::KeyBindings;
    use sv_platform::settings_store::SettingsFile;
    use sv_platform::tray::{TrayLabels, TrayState};

    use crate::vm::caps::PermissionInput;
    use crate::vm::i18n as tx;

    use super::UiActions;
    use super::hub::{self, HubSink, PendingHubBindings};

    /// Filled once the platform thread runs; the single-instance server posts "show" through
    /// it (requests before that are dropped: the window is being created and shown anyway).
    pub type ShowSlot = Arc<OnceLock<PlatformProxy>>;

    /// UI-thread side. Dropping it stops the device watcher, then the platform thread (tray
    /// icon removed, hooks/registrations released).
    pub struct PlatformBridge {
        reader: MailboxReader,
        retry: EngineEventRetry,
        tray_state: Option<TrayState>,
        pending: PendingHubBindings,
        // Field order = drop order: the watcher posts through the proxy, stop it first.
        _watcher: Option<DeviceWatcher>,
        handle: PlatformHandle,
    }

    impl core::fmt::Debug for PlatformBridge {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("PlatformBridge").finish_non_exhaustive()
        }
    }

    impl PlatformBridge {
        /// Starts the platform thread and the device watcher. `None`: the platform thread could
        /// not start (the app runs without tray/hotkeys; the error is logged without details).
        pub fn start(file: &SettingsFile, wake: MailboxWake, show: &ShowSlot) -> Option<Self> {
            let voice = &file.settings.voice;
            let (writer, reader) = mailbox(Some(wake));
            let pending: PendingHubBindings = Arc::new(AtomicU8::new(0));
            let sink = HubSink::new(voice, writer, pending.clone());
            // T019: tray menu texts in the language at launch (the menu is not relabelled
            // when the language is changed later in this run).
            let lang = tx::resolve(file.settings.ui.language, crate::app::os_lang());
            let _ = sv_platform::tray::set_labels(TrayLabels {
                show: lang.t(tx::TRAY_SHOW).to_owned(),
                mute: lang.t(tx::MUTE).to_owned(),
                deafen: lang.t(tx::TRAY_DEAFEN).to_owned(),
                quit: lang.t(tx::TRAY_QUIT).to_owned(),
            });
            let cfg = PlatformConfig {
                bindings: KeyBindings::from_settings(voice),
                ll_hook: file.platform.ll_hook_fallback,
                tray: true,
            };
            let handle = match PlatformHandle::start(cfg, Box::new(sink)) {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!(error = %e, "platform: not started");
                    return None;
                }
            };
            let proxy = handle.proxy();
            let _ = show.set(proxy.clone());
            // `None`: the WASAPI backend follows the Windows default endpoint; a device chosen in
            // the settings (T012) is watched by id (never logged).
            let audio = &file.settings.audio;
            let watcher = match DeviceWatcher::start(
                audio.input_device.as_ref().map(|d| d.expose().to_owned()),
                audio.output_device.as_ref().map(|d| d.expose().to_owned()),
                Box::new(move |ev: EngineEvent| {
                    let _ = proxy.device(ev);
                }),
            ) {
                Ok(w) => Some(w),
                Err(e) => {
                    tracing::warn!(error = %e, "platform: device watcher not started");
                    None
                }
            };
            Some(Self {
                reader,
                retry: EngineEventRetry::new(),
                tray_state: None,
                pending,
                _watcher: watcher,
                handle,
            })
        }

        /// A tray icon was really created and the platform thread still runs (hiding the
        /// window is safe only then: it can be brought back).
        pub fn tray_active(&self) -> bool {
            self.handle.tray_active()
        }

        /// Drains the mailbox (UI thread). Engine events go to the session in order; rejected
        /// ones stay in the bounded retry. Without a session they are dropped (nothing to
        /// reopen; a new session reads the current devices and addresses itself).
        pub fn poll(&mut self, session: Option<&SessionHandle>) -> UiActions {
            hub::drain(&mut self.reader, &mut self.retry, session)
        }

        /// T012: new hotkey bindings at runtime (PTT only if PTT mode is on and a key is
        /// set). Re-registers Raw Input (held keys are released, counted as `Rebind`) and
        /// updates the hub's router. `false`: the platform thread is gone.
        pub fn set_bindings(&mut self, voice: &VoiceSettings) -> bool {
            hub::store_pending(&self.pending, voice);
            self.handle
                .proxy()
                .set_bindings(KeyBindings::from_settings(voice))
        }

        /// Forced PTT releases per reason (T011-D8; plain counts).
        pub fn release_counts(&self) -> ReleaseCounts {
            self.handle.release_counts()
        }

        /// Rejected engine events wait for another `poll` (the caller schedules one).
        pub fn retry_pending(&self) -> bool {
            self.retry.has_pending()
        }

        /// Mirrors mute/deafen in the tray icon (posted only on change).
        pub fn sync_tray(&mut self, status: &StatusView) {
            let s = TrayState {
                muted: status.user_muted,
                deafened: status.user_deafened,
            };
            if self.tray_state != Some(s) && self.handle.proxy().set_tray_state(s) {
                self.tray_state = Some(s);
            }
        }

        /// T018: push-to-talk can work whenever the platform thread runs (unchanged).
        #[allow(clippy::unused_self)]
        pub const fn ptt_possible_for(&self, _voice: &VoiceSettings) -> bool {
            true
        }

        /// T018: no permission on Windows.
        #[allow(clippy::unused_self)]
        pub const fn permission(&self) -> Option<PermissionInput> {
            None
        }

        /// T018: nothing to ask on Windows.
        #[allow(clippy::unused_self)]
        pub const fn request_permission(&mut self) {}

        /// T018: nothing to maintain on Windows.
        #[allow(clippy::unused_self)]
        pub const fn maintain(
            &mut self,
            _now: std::time::Instant,
        ) -> (bool, Option<std::time::Instant>) {
            (false, None)
        }
    }
}
