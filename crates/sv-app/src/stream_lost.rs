//! macOS trial (T015-B, ADR-011): "an audio stream ended by itself" → engine.
//!
//! Windows learns about lost devices from `sv_audio_io::events::DeviceWatcher` (platform
//! bridge, `platform.rs`), which posts `EngineEvent`s that the UI thread forwards to the
//! session; the controller then reopens the stream (`Controller::handle_engine`). macOS has no
//! device watcher; instead the CoreAudio backend calls `CpalConfig::on_stream_lost` on the
//! stream's owner thread (not the real-time thread) when a running stream ends with an error.
//!
//! This module carries that call to the same place:
//! - [`StreamLostMailbox::post`] (hook side): one `fetch_or` on an atomic bit per direction and
//!   one wake of the UI (`egui::Context::request_repaint`, the same wake the Windows mailbox and
//!   the engine notifier use). No allocation, no lock of our own, no log, no device id.
//! - [`StreamLostForwarder::forward`] (UI thread): takes the bits and sends
//!   `EngineEvent::AudioStreamLost { direction }` to the session through the same bounded
//!   [`EngineEventRetry`] the Windows bridge uses. Without a session, or while the microphone
//!   test owns the device (it ends on a stream error by itself), the bits are dropped — the
//!   same rule as on Windows ("nothing to reopen").
//!
//! The logic is plain Rust and is unit-tested on every OS; only macOS installs the hook.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use core::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use sv_core::audio::Direction;
use sv_core::engine::EngineEvent;
use sv_engine::events::EngineEventRetry;

/// Wake callback (the UI's `request_repaint`).
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

const CAPTURE: u8 = 1;
const RENDER: u8 = 2;

const fn bit(d: Direction) -> u8 {
    match d {
        Direction::Capture => CAPTURE,
        Direction::Render => RENDER,
    }
}

/// Lost-stream flags shared by the backend hook and the UI thread.
pub struct StreamLostMailbox {
    bits: AtomicU8,
    wake: OnceLock<Wake>,
}

impl core::fmt::Debug for StreamLostMailbox {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StreamLostMailbox")
            .field("bits", &self.bits.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Default for StreamLostMailbox {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamLostMailbox {
    /// Empty, no wake yet.
    pub const fn new() -> Self {
        Self {
            bits: AtomicU8::new(0),
            wake: OnceLock::new(),
        }
    }

    /// Sets the UI wake once (later calls are ignored).
    pub fn set_wake(&self, wake: Wake) {
        let _ = self.wake.set(wake);
    }

    /// Hook side: marks `direction` lost and wakes the UI once. Non-blocking on our side.
    pub fn post(&self, direction: Direction) {
        let _ = self.bits.fetch_or(bit(direction), Ordering::AcqRel);
        if let Some(w) = self.wake.get() {
            w();
        }
    }

    /// UI side: the directions marked since the last call (capture first).
    pub fn take(&self) -> Lost {
        Lost(self.bits.swap(0, Ordering::AcqRel))
    }
}

/// Directions taken from the mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lost(u8);

impl Lost {
    /// Nothing lost.
    #[cfg(test)]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The `AudioStreamLost` events, capture first (at most two).
    pub fn events(self) -> impl Iterator<Item = EngineEvent> {
        [(CAPTURE, Direction::Capture), (RENDER, Direction::Render)]
            .into_iter()
            .filter(move |(b, _)| self.0 & b != 0)
            .map(|(_, direction)| EngineEvent::AudioStreamLost { direction })
    }
}

/// UI-thread forwarder (one per app).
#[derive(Debug, Default)]
pub struct StreamLostForwarder {
    retry: EngineEventRetry,
}

impl StreamLostForwarder {
    /// Empty.
    pub fn new() -> Self {
        Self {
            retry: EngineEventRetry::new(),
        }
    }

    /// Sends `lost` (and anything still pending) to the session. `send` is `None` when there
    /// is no session or the microphone test owns the device: everything is dropped. Returns
    /// `true` while rejected events wait for another call (the caller schedules one).
    pub fn forward(
        &mut self,
        lost: Lost,
        send: Option<&mut dyn FnMut(EngineEvent) -> bool>,
    ) -> bool {
        match send {
            Some(send) => {
                self.retry.flush(send);
                for ev in lost.events() {
                    self.retry.dispatch(ev, send);
                }
            }
            None => self.retry = EngineEventRetry::new(),
        }
        self.retry.has_pending()
    }
}

/// The app's mailbox (the backend factory is a plain `fn`, so the hook reaches it statically).
pub static MAILBOX: StreamLostMailbox = StreamLostMailbox::new();

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    fn lost(d: Direction) -> EngineEvent {
        EngineEvent::AudioStreamLost { direction: d }
    }

    #[test]
    fn post_marks_direction_wakes_and_take_clears() {
        let m = StreamLostMailbox::new();
        assert!(m.take().is_empty());
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        m.set_wake(Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        }));
        m.post(Direction::Render);
        m.post(Direction::Render);
        m.post(Direction::Capture);
        assert_eq!(wakes.load(Ordering::Relaxed), 3);
        let t = m.take();
        assert_eq!(
            t.events().collect::<Vec<_>>(),
            [lost(Direction::Capture), lost(Direction::Render)]
        );
        assert!(m.take().is_empty(), "taken once");
        assert!(format!("{m:?}").starts_with("StreamLostMailbox"));
    }

    #[test]
    fn post_without_wake_only_marks() {
        let m = StreamLostMailbox::new();
        m.post(Direction::Capture);
        assert_eq!(
            m.take().events().collect::<Vec<_>>(),
            [lost(Direction::Capture)]
        );
        assert!(m.take().is_empty(), "take clears the bits");
    }

    #[test]
    fn forwarder_sends_retries_and_drops_without_session() {
        let m = StreamLostMailbox::new();
        let mut f = StreamLostForwarder::new();
        let mut sent = Vec::new();

        // Session present: sent in order.
        m.post(Direction::Capture);
        let mut ok = |e: EngineEvent| {
            sent.push(e);
            true
        };
        assert!(!f.forward(m.take(), Some(&mut ok)));
        assert_eq!(sent, [lost(Direction::Capture)]);

        // Queue full: kept for the next call, then delivered.
        m.post(Direction::Render);
        let mut full = |_: EngineEvent| false;
        assert!(f.forward(m.take(), Some(&mut full)), "pending");
        let mut sent2 = Vec::new();
        let mut ok2 = |e: EngineEvent| {
            sent2.push(e);
            true
        };
        assert!(!f.forward(Lost::default(), Some(&mut ok2)));
        assert_eq!(sent2, [lost(Direction::Render)]);

        // No session (or mic test): dropped, pending cleared too.
        m.post(Direction::Render);
        assert!(f.forward(m.take(), Some(&mut full)));
        assert!(!f.forward(Lost::default(), None));
        let mut sent3 = Vec::new();
        let mut ok3 = |e: EngineEvent| {
            sent3.push(e);
            true
        };
        assert!(!f.forward(m.take(), Some(&mut ok3)));
        assert!(sent3.is_empty(), "nothing left after a drop");
    }
}
