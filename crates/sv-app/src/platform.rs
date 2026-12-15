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
//! The bridge itself is Windows only. T015-B (ADR-011): on the macOS trial there is no
//! platform thread at all — [`PlatformBridge`] is an uninhabited type there, so the app's
//! `Option<PlatformBridge>` is always `None` (open microphone, no tray, no hotkeys); nothing
//! pretends to work.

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

#[cfg(not(windows))]
pub use self::none::PlatformBridge;

/// macOS trial (T015-B): no platform thread. The bridge cannot be constructed (no variants),
/// so every method below is statically unreachable.
#[cfg(not(windows))]
mod none {
    use sv_core::settings::VoiceSettings;
    use sv_engine::session::{SessionHandle, StatusView};
    use sv_platform::message_window::ReleaseCounts;

    use super::UiActions;

    /// Never constructed on this platform.
    #[derive(Debug)]
    pub enum PlatformBridge {}

    impl PlatformBridge {
        pub const fn tray_active(&self) -> bool {
            match *self {}
        }

        pub fn poll(&mut self, _session: Option<&SessionHandle>) -> UiActions {
            match *self {}
        }

        pub fn set_bindings(&mut self, _voice: &VoiceSettings) -> bool {
            match *self {}
        }

        pub const fn release_counts(&self) -> ReleaseCounts {
            match *self {}
        }

        pub const fn retry_pending(&self) -> bool {
            match *self {}
        }

        pub fn sync_tray(&mut self, _status: &StatusView) {
            match *self {}
        }
    }
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::Instant;

    use sv_audio_io::events::DeviceWatcher;
    use sv_core::audio::Direction;
    use sv_core::engine::EngineEvent;
    use sv_core::settings::VoiceSettings;
    use sv_engine::events::{
        Binding, EngineEventRetry, EventHub, HotkeyBindings, HubConfig, HubInput, MailboxReader,
        MailboxWake, MailboxWriter, TrayCommand, mailbox,
    };
    use sv_engine::session::{SessionHandle, StatusView};
    use sv_platform::message_window::{
        PlatformConfig, PlatformEvent, PlatformHandle, PlatformProxy, PlatformSink, ReleaseCounts,
    };
    use sv_platform::power::PowerEvent;
    use sv_platform::raw_input::{KeyBindings, Slot};
    use sv_platform::settings_store::SettingsFile;
    use sv_platform::tray::{TrayItem, TrayLabels, TrayState};

    use crate::vm::i18n as tx;

    use super::UiActions;

    /// Filled once the platform thread runs; the single-instance server posts "show" through
    /// it (requests before that are dropped: the window is being created and shown anyway).
    pub type ShowSlot = Arc<OnceLock<PlatformProxy>>;

    /// Pending hub bindings (T012 runtime rebinding): bit 3 = pending, bits 0..2 = PTT, mute,
    /// deafen. Written by the UI thread, taken by the platform thread before it routes the
    /// next input (lock-free; no key code inside).
    type PendingHubBindings = Arc<AtomicU8>;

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

    /// Runs on the platform thread: decode → hub → mailbox (never blocks).
    struct HubSink {
        hub: EventHub,
        out: MailboxWriter,
        pending: PendingHubBindings,
    }

    impl HubSink {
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
            let sink = HubSink {
                hub: EventHub::new(HotkeyBindings::from_settings(voice), HubConfig::default()),
                out: writer,
                pending: pending.clone(),
            };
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
            let batch = self.reader.drain();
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
                    self.retry.flush(&mut send);
                    for ev in batch.events {
                        self.retry.dispatch(ev, &mut send);
                    }
                }
                None => self.retry = EngineEventRetry::new(),
            }
            UiActions {
                ptt: batch.ptt,
                mute_toggles: batch.mute_toggles,
                deafen_toggles: batch.deafen_toggles,
                show: batch.show,
                quit: batch.quit,
                hotkey_status: batch.hotkey_status,
                bluetooth_capture,
            }
        }

        /// T012: new hotkey bindings at runtime (PTT only if PTT mode is on and a key is
        /// set). Re-registers Raw Input (held keys are released, counted as `Rebind`) and
        /// updates the hub's router. `false`: the platform thread is gone.
        pub fn set_bindings(&mut self, voice: &VoiceSettings) -> bool {
            self.pending.store(
                pack_hub(HotkeyBindings::from_settings(voice)),
                Ordering::Release,
            );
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
    }
}
