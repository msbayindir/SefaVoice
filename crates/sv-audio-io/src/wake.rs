//! [`WakeSignal`] uygulaması: render thread'i → RX (ya da herhangi bir) thread'i uyandırır.
//!
//! `wake` bir atomik bayrak yazar ve hedef thread'i `Thread::unpark` ile uyandırır
//! (Windows'ta `WakeByAddressSingle`, Linux'ta futex: tek bloklamayan çekirdek çağrısı;
//! `sv_core::signal::WakeSignal` sözleşmesinde izin verilen tek RT sistem çağrısı).
//! Allocation ve kilit yoktur. Birden çok `wake` tek uyanmaya birleşir.

use core::sync::atomic::{AtomicBool, Ordering};
use std::thread::Thread;
use std::time::Duration;

use sv_core::signal::WakeSignal;

/// Belirli bir thread'i uyandıran sinyal. Bekleyen thread [`ThreadWake::wait`]'i çağırır.
#[derive(Debug)]
pub struct ThreadWake {
    thread: Thread,
    pending: AtomicBool,
}

impl ThreadWake {
    /// Çağıran thread'i hedef alan sinyal (bekleyecek thread'de oluşturulur).
    pub fn for_current_thread() -> Self {
        Self {
            thread: std::thread::current(),
            pending: AtomicBool::new(false),
        }
    }

    /// Hedef thread'de çağrılır: bekleyen bir `wake` varsa hemen döner, yoksa en çok
    /// `timeout` kadar bekler. Sahte uyanmalar mümkündür (çağıran durumu yeniden denetler).
    /// Dönüş: bir `wake` tüketildiyse `true`.
    pub fn wait(&self, timeout: Duration) -> bool {
        if self.pending.swap(false, Ordering::Acquire) {
            return true;
        }
        std::thread::park_timeout(timeout);
        self.pending.swap(false, Ordering::Acquire)
    }
}

impl WakeSignal for ThreadWake {
    fn wake(&self) {
        self.pending.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Instant;

    #[test]
    fn wake_before_wait_is_not_lost() {
        let w = ThreadWake::for_current_thread();
        w.wake();
        w.wake();
        let t = Instant::now();
        assert!(w.wait(Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_secs(1));
        // İki wake tek uyanmaya birleşti.
        assert!(!w.wait(Duration::from_millis(1)));
    }

    #[test]
    fn wakes_other_thread() {
        let (tx, rx) = mpsc::channel();
        let h = std::thread::spawn(move || {
            let w = Arc::new(ThreadWake::for_current_thread());
            tx.send(Arc::clone(&w)).unwrap();
            let t = Instant::now();
            let mut woke = false;
            while t.elapsed() < Duration::from_secs(5) {
                if w.wait(Duration::from_secs(5)) {
                    woke = true;
                    break;
                }
            }
            woke
        });
        let w = rx.recv().unwrap();
        crate::processor::rt_section(|| w.wake());
        assert!(h.join().unwrap());
    }
}
