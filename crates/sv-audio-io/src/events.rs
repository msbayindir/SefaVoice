//! Audio device notifications → `EngineEvent` (T011). Owner: T011.
//!
//! - Platform-independent part ([`DeviceCoalescer`], [`DeviceTracker`]): decides which raw
//!   endpoint notifications concern the devices **in use** and merges bursts into one event per
//!   direction. Driven by an explicit `now`, unit-tested with a fake clock on any OS.
//! - Windows part ([`DeviceWatcher`], `cfg(windows)`): registers an `IMMNotificationClient`
//!   through `wasapi::DeviceEnumerator::register_notification_callback`. The COM callbacks run
//!   on a Windows audio-service thread; they only `try_send` a small record into a bounded
//!   channel and return. A worker thread (COM MTA, not real-time) does the rest: relevance,
//!   Bluetooth check, coalescing, and calling the sink.
//!
//! Endpoint ids are compared in memory only; **no device id or name is logged at any level**
//! and none leaves this module (the emitted [`EngineEvent`]s carry only direction and kind).
//! The engine side (`Controller::handle_engine`) reopens the stream on `Removed`,
//! `DefaultChanged` and `FormatChanged`; `Added` is informational.
//!
//! Bluetooth: a capture endpoint on a Bluetooth enumerator is always a hands-free (HFP)
//! microphone (A2DP has no microphone) → [`EngineEvent::BluetoothEndpoint`]; for render only the
//! hands-free enumerator is reported. The enumerator-name property read on the *endpoint*
//! property store is `DOĞRULANMADI` (UNVERIFIED) on real hardware (T011-GC).

use std::time::{Duration, Instant};

use sv_core::audio::Direction;
use sv_core::engine::{DeviceChange, EngineEvent};

/// Raw endpoint notification kind (already resolved to a direction by [`DeviceTracker`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RawDeviceKind {
    /// The device in use (or the configured one) appeared / became active.
    Added,
    /// The device in use disappeared / became inactive (unplugged, disabled, not present).
    Removed,
    /// The Windows default endpoint (console role) changed while we follow the default.
    DefaultChanged,
    /// The engine mix format of the device in use changed.
    FormatChanged,
}

impl RawDeviceKind {
    const fn change(self) -> DeviceChange {
        match self {
            Self::Added => DeviceChange::Added,
            Self::Removed => DeviceChange::Removed,
            Self::DefaultChanged => DeviceChange::DefaultChanged,
            Self::FormatChanged => DeviceChange::FormatChanged,
        }
    }

    /// Merge priority inside one burst: the strongest kind wins (all of the last three cause
    /// exactly one stream reopen; `Added` alone causes none).
    const fn rank(self) -> u8 {
        match self {
            Self::Added => 0,
            Self::FormatChanged => 1,
            Self::DefaultChanged => 2,
            Self::Removed => 3,
        }
    }
}

/// Coalescing timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoalesceConfig {
    /// Emit after this much quiet (a plug event produces added + state + default + format
    /// notifications within tens of ms) …
    pub quiet: Duration,
    /// … but no later than this after the first notification of the burst.
    pub max_delay: Duration,
}

impl Default for CoalesceConfig {
    fn default() -> Self {
        Self {
            quiet: Duration::from_millis(250),
            max_delay: Duration::from_millis(1_000),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    first: Instant,
    last: Instant,
    kind: RawDeviceKind,
    bluetooth: bool,
}

/// Merges bursts of relevant notifications into at most one `AudioDevice` event (plus one
/// `BluetoothEndpoint` warning) per direction.
#[derive(Debug, Clone, Default)]
pub struct DeviceCoalescer {
    cfg: CoalesceConfig,
    pending: [Option<Pending>; 2],
}

const fn slot(d: Direction) -> usize {
    match d {
        Direction::Capture => 0,
        Direction::Render => 1,
    }
}

const DIRECTIONS: [Direction; 2] = [Direction::Capture, Direction::Render];

impl DeviceCoalescer {
    /// New coalescer.
    pub fn new(cfg: CoalesceConfig) -> Self {
        Self {
            cfg,
            pending: [None, None],
        }
    }

    /// One relevant notification. `bluetooth`: the (new) device in use is a Bluetooth
    /// hands-free endpoint.
    pub fn push(
        &mut self,
        direction: Direction,
        kind: RawDeviceKind,
        bluetooth: bool,
        now: Instant,
    ) {
        let Some(p) = self.pending.get_mut(slot(direction)) else {
            return;
        };
        *p = Some(match *p {
            None => Pending {
                first: now,
                last: now,
                kind,
                bluetooth,
            },
            Some(old) => Pending {
                first: old.first,
                last: now,
                kind: if kind.rank() >= old.kind.rank() {
                    kind
                } else {
                    old.kind
                },
                bluetooth: old.bluetooth || bluetooth,
            },
        });
    }

    /// Raw notifications were lost (the bounded queue between the COM callback and the worker
    /// was full): what changed is unknown, so both directions are treated as "default changed"
    /// (one stream reopen each, merged with any pending burst). `bluetooth`: per direction
    /// ([`Direction::Capture`], [`Direction::Render`]), whether the device now in use is a
    /// Bluetooth hands-free endpoint.
    pub fn push_resync(&mut self, bluetooth: [bool; 2], now: Instant) {
        for (d, bt) in DIRECTIONS.into_iter().zip(bluetooth) {
            self.push(d, RawDeviceKind::DefaultChanged, bt, now);
        }
    }

    fn due(&self, p: &Pending) -> Option<Instant> {
        let quiet = p.last.checked_add(self.cfg.quiet)?;
        let max = p.first.checked_add(self.cfg.max_delay)?;
        Some(quiet.min(max))
    }

    /// Next time [`Self::poll`] has something to emit.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .iter()
            .flatten()
            .filter_map(|p| self.due(p))
            .min()
    }

    /// Emits due events into `out` (capture first).
    pub fn poll(&mut self, now: Instant, out: &mut dyn FnMut(EngineEvent)) {
        for d in DIRECTIONS {
            let i = slot(d);
            let Some(p) = self.pending.get(i).copied().flatten() else {
                continue;
            };
            if self.due(&p).is_some_and(|t| now >= t) {
                if let Some(s) = self.pending.get_mut(i) {
                    *s = None;
                }
                out(EngineEvent::AudioDevice {
                    direction: d,
                    change: p.kind.change(),
                });
                if p.bluetooth && p.kind != RawDeviceKind::Removed {
                    out(EngineEvent::BluetoothEndpoint { direction: d });
                }
            }
        }
    }
}

/// Notices new drops in a monotonically increasing "dropped" counter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DropWatch {
    seen: u64,
}

impl DropWatch {
    /// `true` if `total` grew since the last call (a resync is needed).
    pub fn new_drops(&mut self, total: u64) -> bool {
        let grew = total > self.seen;
        self.seen = self.seen.max(total);
        grew
    }
}

/// Raw notification as delivered by the OS (ids are opaque endpoint ids; never logged).
#[derive(Clone, PartialEq, Eq)]
pub enum RawNotification {
    /// `OnDeviceAdded`.
    Added(String),
    /// `OnDeviceRemoved`.
    Removed(String),
    /// `OnDeviceStateChanged`: `active` = `DEVICE_STATE_ACTIVE`.
    State {
        /// Endpoint id.
        id: String,
        /// New state is active.
        active: bool,
    },
    /// `OnDefaultDeviceChanged` for the console role (other roles are dropped at the source).
    Default {
        /// Flow.
        direction: Direction,
        /// New default (`None`: no device of this flow left).
        id: Option<String>,
    },
    /// `OnPropertyValueChanged` for `PKEY_AudioEngine_DeviceFormat`.
    Format(String),
}

impl core::fmt::Debug for RawNotification {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Ids are redacted.
        match self {
            Self::Added(_) => f.write_str("Added(..)"),
            Self::Removed(_) => f.write_str("Removed(..)"),
            Self::State { active, .. } => write!(f, "State {{ active: {active} }}"),
            Self::Default { direction, id } => {
                write!(f, "Default {{ {direction:?}, some: {} }}", id.is_some())
            }
            Self::Format(_) => f.write_str("Format(..)"),
        }
    }
}

/// Which endpoints are "in use": the configured device per direction (`None` = follow the
/// Windows default) and the current default (console role) per direction.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct DeviceTracker {
    configured: [Option<String>; 2],
    default: [Option<String>; 2],
}

impl core::fmt::Debug for DeviceTracker {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeviceTracker")
            .field(
                "configured",
                &[self.configured[0].is_some(), self.configured[1].is_some()],
            )
            .field(
                "default_known",
                &[self.default[0].is_some(), self.default[1].is_some()],
            )
            .finish()
    }
}

impl DeviceTracker {
    /// `capture`/`render`: configured endpoint ids (`None` = follow the default).
    pub fn new(capture: Option<String>, render: Option<String>) -> Self {
        Self {
            configured: [capture, render],
            default: [None, None],
        }
    }

    /// Sets the current default (initial query).
    pub fn set_default(&mut self, direction: Direction, id: Option<String>) {
        if let Some(s) = self.default.get_mut(slot(direction)) {
            *s = id;
        }
    }

    fn configured(&self, d: Direction) -> Option<&str> {
        self.configured.get(slot(d)).and_then(|o| o.as_deref())
    }

    fn default_id(&self, d: Direction) -> Option<&str> {
        self.default.get(slot(d)).and_then(|o| o.as_deref())
    }

    /// The endpoint the engine actually uses for `d`.
    pub fn in_use(&self, d: Direction) -> Option<&str> {
        self.configured(d).or_else(|| self.default_id(d))
    }

    fn directions_using(&self, id: &str) -> impl Iterator<Item = Direction> + '_ {
        let id = id.to_owned();
        DIRECTIONS
            .into_iter()
            .filter(move |d| self.in_use(*d) == Some(id.as_str()))
    }

    /// Resolves a raw notification to `(direction, kind)` pairs that concern the devices in
    /// use; everything else is dropped. Updates the tracked default.
    pub fn resolve(&mut self, n: &RawNotification) -> Vec<(Direction, RawDeviceKind)> {
        match n {
            RawNotification::Default { direction, id } => {
                let follows = self.configured(*direction).is_none();
                let changed = self.default_id(*direction) != id.as_deref();
                self.set_default(*direction, id.clone());
                if follows && changed {
                    vec![(*direction, RawDeviceKind::DefaultChanged)]
                } else {
                    Vec::new()
                }
            }
            RawNotification::Removed(id) | RawNotification::State { id, active: false } => self
                .directions_using(id)
                .map(|d| (d, RawDeviceKind::Removed))
                .collect(),
            RawNotification::Added(id) | RawNotification::State { id, active: true } => {
                // Only the configured device coming back matters (when following the default,
                // Windows reports a default change if the new device becomes default).
                DIRECTIONS
                    .into_iter()
                    .filter(|d| self.configured(*d) == Some(id.as_str()))
                    .map(|d| (d, RawDeviceKind::Added))
                    .collect()
            }
            RawNotification::Format(id) => self
                .directions_using(id)
                .map(|d| (d, RawDeviceKind::FormatChanged))
                .collect(),
        }
    }
}

/// Bluetooth classification from the endpoint's enumerator name (`PKEY_Device_EnumeratorName`).
/// Capture on any Bluetooth enumerator is hands-free; render only on the hands-free one.
pub fn is_bluetooth_handsfree(direction: Direction, enumerator: &str) -> bool {
    let e = enumerator.trim().to_ascii_uppercase();
    match direction {
        Direction::Capture => matches!(e.as_str(), "BTHENUM" | "BTHHFENUM" | "BTHLEDEVICE"),
        Direction::Render => e == "BTHHFENUM",
    }
}

#[cfg(windows)]
pub use self::win::{DeviceSink, DeviceWatcher, WatcherError};

#[cfg(windows)]
mod win {
    //! Windows shell: wasapi notification client + worker thread.

    use core::marker::PhantomData;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use sv_core::audio::Direction;
    use sv_core::engine::EngineEvent;
    use wasapi::{DeviceEnumerator, DeviceEventCallbacks, DeviceState, Role};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_EnumeratorName;
    use windows::Win32::Media::Audio::PKEY_AudioEngine_DeviceFormat;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Com::STGM_READ;
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PropVariantToStringAlloc,
    };

    use super::{CoalesceConfig, DeviceCoalescer, DeviceTracker, DropWatch, RawNotification};

    /// Called on the watcher's worker thread with coalesced events. Must not block for long.
    pub type DeviceSink = Box<dyn FnMut(EngineEvent) + Send>;

    /// Raw notifications buffered between the COM callback and the worker.
    const RAW_QUEUE: usize = 64;
    /// Worker idle wake-up (stop flag check).
    const IDLE: Duration = Duration::from_millis(500);

    /// Watcher start failure (no id/name inside).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WatcherError {
        /// COM or enumerator initialisation failed.
        Init,
        /// Registering the notification client failed.
        Register,
        /// The worker thread could not be spawned.
        Spawn,
    }

    impl core::fmt::Display for WatcherError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str(match self {
                Self::Init => "device watcher: COM/enumerator init failed",
                Self::Register => "device watcher: notification registration failed",
                Self::Spawn => "device watcher: thread spawn failed",
            })
        }
    }

    impl std::error::Error for WatcherError {}

    /// Running device watcher. Dropping it unregisters the callback and joins the worker.
    pub struct DeviceWatcher {
        stop: Arc<AtomicBool>,
        dropped: Arc<AtomicU64>,
        thread: Option<JoinHandle<()>>,
    }

    impl core::fmt::Debug for DeviceWatcher {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("DeviceWatcher").finish_non_exhaustive()
        }
    }

    /// This thread's COM (MTA) initialisation, balanced on drop on the same thread.
    struct ComGuard {
        _not_send: PhantomData<*const ()>,
    }

    impl ComGuard {
        fn init_mta() -> Option<Self> {
            wasapi::initialize_mta().is_ok().then_some(Self {
                _not_send: PhantomData,
            })
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            // SAFETY: balances the successful `initialize_mta` on this thread (`ComGuard` only
            // exists after success and is `!Send`, so it drops on the same thread after every
            // COM object of the worker function, which are locals declared after it).
            unsafe { wasapi::deinitialize() };
        }
    }

    impl DeviceWatcher {
        /// Starts watching. `capture`/`render`: configured endpoint ids (`None` = follow the
        /// Windows default). Coalesced events go to `sink`.
        pub fn start(
            capture: Option<String>,
            render: Option<String>,
            sink: DeviceSink,
        ) -> Result<Self, WatcherError> {
            let stop = Arc::new(AtomicBool::new(false));
            let dropped = Arc::new(AtomicU64::new(0));
            let (ready_tx, ready_rx) = sync_channel::<Result<(), WatcherError>>(1);
            let st = stop.clone();
            let dr = dropped.clone();
            let thread = std::thread::Builder::new()
                .name("sv-device-watch".to_owned())
                .spawn(move || {
                    worker(
                        DeviceTracker::new(capture, render),
                        sink,
                        &st,
                        &dr,
                        &ready_tx,
                    );
                })
                .map_err(|_| WatcherError::Spawn)?;
            let mut w = Self {
                stop,
                dropped,
                thread: Some(thread),
            };
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(w),
                Ok(Err(e)) => {
                    w.shutdown();
                    Err(e)
                }
                Err(_) => {
                    w.shutdown();
                    Err(WatcherError::Init)
                }
            }
        }

        /// Raw notifications dropped because the worker was behind (bounded queue).
        pub fn dropped(&self) -> u64 {
            self.dropped.load(Ordering::Acquire)
        }

        fn shutdown(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    impl Drop for DeviceWatcher {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    fn post(tx: &SyncSender<RawNotification>, dropped: &AtomicU64, n: RawNotification) {
        if let Err(TrySendError::Full(_)) = tx.try_send(n) {
            dropped.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn callbacks(
        tx: &SyncSender<RawNotification>,
        dropped: &Arc<AtomicU64>,
    ) -> DeviceEventCallbacks {
        let mut cb = DeviceEventCallbacks::new();
        let (t, d) = (tx.clone(), dropped.clone());
        cb.set_device_added_callback(move |id| post(&t, &d, RawNotification::Added(id)));
        let (t, d) = (tx.clone(), dropped.clone());
        cb.set_device_removed_callback(move |id| post(&t, &d, RawNotification::Removed(id)));
        let (t, d) = (tx.clone(), dropped.clone());
        cb.set_device_state_callback(move |id, state| {
            let active = matches!(state, DeviceState::Active);
            post(&t, &d, RawNotification::State { id, active });
        });
        let (t, d) = (tx.clone(), dropped.clone());
        cb.set_default_device_callback(move |direction, role, id| {
            // The backend opens the console-role default (wasapi_backend.rs).
            if role != Role::Console {
                return;
            }
            let direction = match direction {
                wasapi::Direction::Capture => Direction::Capture,
                wasapi::Direction::Render => Direction::Render,
            };
            post(&t, &d, RawNotification::Default { direction, id });
        });
        let (t, d) = (tx.clone(), dropped.clone());
        cb.set_property_value_callback(move |id, key| {
            if key.fmtid == PKEY_AudioEngine_DeviceFormat.fmtid
                && key.pid == PKEY_AudioEngine_DeviceFormat.pid
            {
                post(&t, &d, RawNotification::Format(id));
            }
        });
        cb
    }

    fn query_default(en: &DeviceEnumerator, d: Direction) -> Option<String> {
        let dir = match d {
            Direction::Capture => wasapi::Direction::Capture,
            Direction::Render => wasapi::Direction::Render,
        };
        en.get_default_device_for_role(dir, Role::Console)
            .ok()
            .and_then(|dev| dev.get_id().ok())
    }

    /// Reads `PKEY_Device_EnumeratorName` of an endpoint (`None` on any failure).
    fn enumerator_name(en: &DeviceEnumerator, id: &str) -> Option<String> {
        let dev = en.get_device(id).ok()?;
        // SAFETY: COM calls on an `IMMDevice` created on this (MTA) thread; the store and the
        // PROPVARIANT are locals of this thread. `PropVariantToStringAlloc` returns a
        // CoTaskMem string that is freed exactly once below; the PROPVARIANT is cleared once.
        unsafe {
            let store = dev.as_immdevice().OpenPropertyStore(STGM_READ).ok()?;
            let mut pv = store.GetValue(&PKEY_Device_EnumeratorName).ok()?;
            let s = PropVariantToStringAlloc(&pv).ok();
            let _ = PropVariantClear(&mut pv);
            let s = s?;
            let out = s.to_string().ok();
            CoTaskMemFree(Some(s.0 as *const core::ffi::c_void));
            out
        }
    }

    fn worker(
        mut tracker: DeviceTracker,
        mut sink: DeviceSink,
        stop: &AtomicBool,
        dropped: &Arc<AtomicU64>,
        ready: &SyncSender<Result<(), WatcherError>>,
    ) {
        let Some(_com) = ComGuard::init_mta() else {
            let _ = ready.send(Err(WatcherError::Init));
            return;
        };
        let Ok(en) = DeviceEnumerator::new() else {
            let _ = ready.send(Err(WatcherError::Init));
            return;
        };
        // Callbacks must not call into this enumerator; a second one serves the queries.
        let Ok(query) = DeviceEnumerator::new() else {
            let _ = ready.send(Err(WatcherError::Init));
            return;
        };
        for d in [Direction::Capture, Direction::Render] {
            tracker.set_default(d, query_default(&query, d));
        }
        let (tx, rx): (SyncSender<RawNotification>, Receiver<RawNotification>) =
            sync_channel(RAW_QUEUE);
        let Ok(_registration) = en.register_notification_callback(callbacks(&tx, dropped)) else {
            let _ = ready.send(Err(WatcherError::Register));
            return;
        };
        drop(tx);
        let _ = ready.send(Ok(()));
        tracing::info!("device watcher: started");
        let mut coalescer = DeviceCoalescer::new(CoalesceConfig::default());
        let mut drops = DropWatch::default();
        let bluetooth = |tracker: &DeviceTracker, d: Direction| {
            tracker
                .in_use(d)
                .and_then(|id| enumerator_name(&query, id))
                .is_some_and(|e| super::is_bluetooth_handsfree(d, &e))
        };
        while !stop.load(Ordering::Acquire) {
            let now = Instant::now();
            let wait = coalescer
                .next_deadline()
                .map_or(IDLE, |t| t.saturating_duration_since(now).min(IDLE));
            match rx.recv_timeout(wait) {
                Ok(n) => {
                    let now = Instant::now();
                    for (d, kind) in tracker.resolve(&n) {
                        let bt = kind != super::RawDeviceKind::Removed && bluetooth(&tracker, d);
                        coalescer.push(d, kind, bt, now);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // Notifications were dropped (queue full): the tracked defaults may be stale and
            // a change may have been missed. Re-query and reopen both streams (REVIEW T011 L6).
            if drops.new_drops(dropped.load(Ordering::Acquire)) {
                for d in [Direction::Capture, Direction::Render] {
                    tracker.set_default(d, query_default(&query, d));
                }
                let bt = [
                    bluetooth(&tracker, Direction::Capture),
                    bluetooth(&tracker, Direction::Render),
                ];
                coalescer.push_resync(bt, Instant::now());
            }
            coalescer.poll(Instant::now(), &mut |e| sink(e));
        }
        tracing::info!("device watcher: stopped");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn collect(c: &mut DeviceCoalescer, now: Instant) -> Vec<EngineEvent> {
        let mut v = Vec::new();
        c.poll(now, &mut |e| v.push(e));
        v
    }

    #[test]
    fn plug_burst_becomes_one_event_per_direction() {
        let cfg = CoalesceConfig::default();
        let t0 = Instant::now();
        let mut c = DeviceCoalescer::new(cfg);
        let ms = |n: u64| t0 + Duration::from_millis(n);
        // Headset plugged: render + capture default change, format, added.
        c.push(Direction::Render, RawDeviceKind::Added, false, ms(0));
        c.push(
            Direction::Render,
            RawDeviceKind::DefaultChanged,
            false,
            ms(20),
        );
        c.push(
            Direction::Capture,
            RawDeviceKind::DefaultChanged,
            false,
            ms(30),
        );
        c.push(
            Direction::Render,
            RawDeviceKind::FormatChanged,
            false,
            ms(40),
        );
        assert!(collect(&mut c, ms(100)).is_empty());
        assert_eq!(c.next_deadline(), Some(ms(30) + cfg.quiet));
        let out = collect(&mut c, ms(300));
        assert_eq!(
            out,
            [
                EngineEvent::AudioDevice {
                    direction: Direction::Capture,
                    change: DeviceChange::DefaultChanged
                },
                EngineEvent::AudioDevice {
                    direction: Direction::Render,
                    change: DeviceChange::DefaultChanged
                },
            ]
        );
        assert_eq!(c.next_deadline(), None);
    }

    #[test]
    fn removed_wins_and_max_delay_caps_bursts() {
        let cfg = CoalesceConfig::default();
        let t0 = Instant::now();
        let mut c = DeviceCoalescer::new(cfg);
        let mut out = Vec::new();
        for i in 0..20u64 {
            let t = t0 + Duration::from_millis(100 * i);
            let kind = if i == 3 {
                RawDeviceKind::Removed
            } else {
                RawDeviceKind::FormatChanged
            };
            c.push(Direction::Capture, kind, false, t);
            c.poll(t, &mut |e| out.push(e));
        }
        // Max delay 1 s after the first: emitted while the burst still goes on.
        assert_eq!(
            out.first(),
            Some(&EngineEvent::AudioDevice {
                direction: Direction::Capture,
                change: DeviceChange::Removed
            })
        );
        assert!(out.len() <= 2, "{out:?}");
    }

    #[test]
    fn bluetooth_warning_follows_device_event() {
        let t0 = Instant::now();
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        c.push(Direction::Capture, RawDeviceKind::DefaultChanged, true, t0);
        let out = collect(&mut c, t0 + Duration::from_secs(2));
        assert_eq!(
            out,
            [
                EngineEvent::AudioDevice {
                    direction: Direction::Capture,
                    change: DeviceChange::DefaultChanged
                },
                EngineEvent::BluetoothEndpoint {
                    direction: Direction::Capture
                }
            ]
        );
    }

    /// L7: a burst that ends in `Removed` carries no Bluetooth warning (the device is gone),
    /// even if an earlier notification of the burst was a Bluetooth endpoint.
    #[test]
    fn no_bluetooth_warning_on_removed() {
        let t0 = Instant::now();
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        c.push(Direction::Capture, RawDeviceKind::DefaultChanged, true, t0);
        c.push(
            Direction::Capture,
            RawDeviceKind::Removed,
            false,
            t0 + Duration::from_millis(10),
        );
        let out = collect(&mut c, t0 + Duration::from_secs(2));
        assert_eq!(
            out,
            [EngineEvent::AudioDevice {
                direction: Direction::Capture,
                change: DeviceChange::Removed
            }]
        );
    }

    /// L6: dropped raw notifications trigger one reopen of both streams.
    #[test]
    fn dropped_notifications_trigger_a_resync() {
        let mut w = DropWatch::default();
        assert!(!w.new_drops(0));
        assert!(w.new_drops(3));
        assert!(!w.new_drops(3), "same count: no second resync");
        assert!(w.new_drops(4));
        let t0 = Instant::now();
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        // A pending FormatChanged is merged with the resync (DefaultChanged ranks higher).
        c.push(Direction::Render, RawDeviceKind::FormatChanged, false, t0);
        c.push_resync([false, true], t0);
        let out = collect(&mut c, t0 + Duration::from_secs(2));
        assert_eq!(
            out,
            [
                EngineEvent::AudioDevice {
                    direction: Direction::Capture,
                    change: DeviceChange::DefaultChanged
                },
                EngineEvent::AudioDevice {
                    direction: Direction::Render,
                    change: DeviceChange::DefaultChanged
                },
                EngineEvent::BluetoothEndpoint {
                    direction: Direction::Render
                },
            ]
        );
    }

    #[test]
    fn tracker_reports_only_devices_in_use() {
        let mut t = DeviceTracker::new(None, Some("R-CONF".to_owned()));
        t.set_default(Direction::Capture, Some("C-DEF".to_owned()));
        t.set_default(Direction::Render, Some("R-DEF".to_owned()));
        // Unrelated device unplugged: nothing.
        assert!(
            t.resolve(&RawNotification::Removed("OTHER".into()))
                .is_empty()
        );
        assert!(
            t.resolve(&RawNotification::State {
                id: "OTHER".into(),
                active: false
            })
            .is_empty()
        );
        // Default capture unplugged.
        assert_eq!(
            t.resolve(&RawNotification::State {
                id: "C-DEF".into(),
                active: false
            }),
            [(Direction::Capture, RawDeviceKind::Removed)]
        );
        // Render follows a configured device: a default change is irrelevant, the default
        // render device being removed is irrelevant too.
        assert!(
            t.resolve(&RawNotification::Default {
                direction: Direction::Render,
                id: Some("R-NEW".into())
            })
            .is_empty()
        );
        assert!(
            t.resolve(&RawNotification::Removed("R-NEW".into()))
                .is_empty()
        );
        assert_eq!(
            t.resolve(&RawNotification::Removed("R-CONF".into())),
            [(Direction::Render, RawDeviceKind::Removed)]
        );
        assert_eq!(
            t.resolve(&RawNotification::Added("R-CONF".into())),
            [(Direction::Render, RawDeviceKind::Added)]
        );
        // Capture follows the default.
        assert_eq!(
            t.resolve(&RawNotification::Default {
                direction: Direction::Capture,
                id: Some("C-2".into())
            }),
            [(Direction::Capture, RawDeviceKind::DefaultChanged)]
        );
        // Same default reported again (other role duplicates are dropped at the source, but a
        // repeat must not reopen twice).
        assert!(
            t.resolve(&RawNotification::Default {
                direction: Direction::Capture,
                id: Some("C-2".into())
            })
            .is_empty()
        );
        assert_eq!(
            t.resolve(&RawNotification::Format("C-2".into())),
            [(Direction::Capture, RawDeviceKind::FormatChanged)]
        );
        assert!(
            t.resolve(&RawNotification::Format("C-DEF".into()))
                .is_empty()
        );
        // Added device that is not configured: nothing (a default change follows if needed).
        assert!(t.resolve(&RawNotification::Added("C-3".into())).is_empty());
        // Last capture device gone: default becomes None → change.
        assert_eq!(
            t.resolve(&RawNotification::Default {
                direction: Direction::Capture,
                id: None
            }),
            [(Direction::Capture, RawDeviceKind::DefaultChanged)]
        );
    }

    #[test]
    fn ids_are_not_in_debug() {
        let mut t = DeviceTracker::new(Some("{SECRET-CAP}".into()), None);
        t.set_default(Direction::Render, Some("{SECRET-REN}".into()));
        let n = [
            RawNotification::Added("{SECRET-1}".into()),
            RawNotification::Removed("{SECRET-2}".into()),
            RawNotification::State {
                id: "{SECRET-3}".into(),
                active: true,
            },
            RawNotification::Default {
                direction: Direction::Render,
                id: Some("{SECRET-4}".into()),
            },
            RawNotification::Format("{SECRET-5}".into()),
        ];
        let s = format!("{t:?} {n:?} {t:#?} {n:#?}");
        assert!(!s.contains("SECRET"), "{s}");
    }

    #[test]
    fn bluetooth_classification() {
        assert!(is_bluetooth_handsfree(Direction::Capture, "BTHENUM"));
        assert!(is_bluetooth_handsfree(Direction::Capture, "bthhfenum"));
        assert!(is_bluetooth_handsfree(Direction::Render, "BTHHFENUM"));
        assert!(
            !is_bluetooth_handsfree(Direction::Render, "BTHENUM"),
            "A2DP"
        );
        assert!(!is_bluetooth_handsfree(Direction::Capture, "USB"));
        assert!(!is_bluetooth_handsfree(Direction::Render, "HDAUDIO"));
    }
}
