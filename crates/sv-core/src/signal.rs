//! Thread'ler arası uyandırma sinyali.

/// Başka bir thread'i uyandıran sinyal (ör. render thread'i → RX pipeline thread'i,
/// ADR-006 "RX render talebiyle sürülür"; ağ runtime'ı → motor denetleyicisi).
///
/// **Gerçek zamanlı sözleşme:** `wake` allocation yapmaz, kilit almaz, bloklamaz ve
/// tekrarlı çağrılara dayanıklıdır (birden çok `wake` tek uyanmaya birleşebilir).
/// Uygulama tek bir bloklamayan çekirdek çağrısı yapabilir (ör. Win32 `SetEvent`);
/// RT yolunda izin verilen **tek** sistem çağrısı budur ve uygulamada belgelenir.
///
/// ```
/// use std::sync::atomic::{AtomicU32, Ordering};
/// use sv_core::signal::WakeSignal;
///
/// struct Counter(AtomicU32);
/// impl WakeSignal for Counter {
///     fn wake(&self) {
///         self.0.fetch_add(1, Ordering::Release);
///     }
/// }
///
/// let s = Counter(AtomicU32::new(0));
/// s.wake();
/// assert_eq!(s.0.load(Ordering::Acquire), 1);
/// ```
pub trait WakeSignal: Send + Sync {
    /// Bekleyen thread'i uyandırır.
    fn wake(&self);
}
