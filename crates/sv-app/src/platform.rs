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

#[cfg(not(windows))]
use sv_engine::session::SessionHandle;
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

#[cfg(windows)]
pub use self::win::{PlatformBridge, ShowSlot};

#[cfg(windows)]
mod win {
    use std::sync::{Arc, OnceLock};
    use std::time::Instant;

    use sv_audio_io::events::DeviceWatcher;
    use sv_core::engine::EngineEvent;
    use sv_engine::events::{
        Binding, EngineEventRetry, EventHub, HotkeyBindings, HubConfig, HubInput, MailboxReader,
        MailboxWake, MailboxWriter, TrayCommand, mailbox,
    };
    use sv_engine::session::{SessionHandle, StatusView};
    use sv_platform::message_window::{
        PlatformConfig, PlatformEvent, PlatformHandle, PlatformProxy, PlatformSink,
    };
    use sv_platform::power::PowerEvent;
    use sv_platform::raw_input::{KeyBindings, Slot};
    use sv_platform::settings_store::SettingsFile;
    use sv_platform::tray::{TrayItem, TrayState};

    use super::UiActions;

    /// Filled once the platform thread runs; the single-instance server posts "show" through
    /// it (requests before that are dropped: the window is being created and shown anyway).
    pub type ShowSlot = Arc<OnceLock<PlatformProxy>>;

    /// Runs on the platform thread: decode → hub → mailbox (never blocks).
    struct HubSink {
        hub: EventHub,
        out: MailboxWriter,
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
            let sink = HubSink {
                hub: EventHub::new(HotkeyBindings::from_settings(voice), HubConfig::default()),
                out: writer,
            };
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
            // `None`/`None`: the WASAPI backend follows the Windows default endpoints.
            let watcher = match DeviceWatcher::start(
                None,
                None,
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
            }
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

/// Non-Windows development stub.
#[cfg(not(windows))]
pub type ShowSlot = std::sync::Arc<()>;

/// Non-Windows development stub: no platform thread.
#[cfg(not(windows))]
#[derive(Debug, Default)]
pub struct PlatformBridge;

#[cfg(not(windows))]
impl PlatformBridge {
    pub const fn tray_active(&self) -> bool {
        false
    }
    pub fn poll(&mut self, _session: Option<&SessionHandle>) -> UiActions {
        UiActions::default()
    }
    pub const fn retry_pending(&self) -> bool {
        false
    }
    pub fn sync_tray(&mut self, _status: &sv_engine::session::StatusView) {}
}
