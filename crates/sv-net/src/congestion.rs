//! Ses için tabanı olan tıkanıklık denetleyicisi (ADR-001 Ek A). Sahibi: T004.
//!
//! S2 ölçümü (runner loopback): RTT 200 ms + %5 kayıpta Cubic penceresi ~3 kB'a iner ve
//! gönderim tamponunda %1.33–%4.87 ek ses atımı üretir; aynı koşulda 16000 B pencere tabanı
//! atımı %0–%0.73'e indirdi. Karar: ses için tabanı olan denetleyici.
//!
//! **Uygulama (sapma, raporlandı):** quinn 0.11 `Controller::on_ack` imzasındaki
//! `RttEstimator` tipi `quinn` tarafından yeniden dışa aktarılmıyor; Cubic'i sarmalayıp
//! ack'leri iletmek için doğrudan `quinn-proto` bağımlılığı gerekir (workspace'te yok →
//! entegratör isteği). Bu yüzden denetleyici **sabit pencere = taban** uygular. Ses akışı
//! uygulama-sınırlıdır (50 paket/s); S2'de Cubic penceresi kayıp altında tabanın hep
//! altındaydı, yani ölçülen "Cubic + taban" davranışı bu rejimde sabit tabanla aynıdır.
//! Fark yalnızca tabanın üstüne çıkması gereken patlamalarda olurdu (kontrol mesajları
//! ≤1 KiB ve hız sınırlı — gerekmez). Bitrate uyarlaması T009'un işidir.
//!
//! **Taban değeri [`AUDIO_WINDOW_FLOOR_BYTES`] = 16000 B gerekçesi:** 128 kbps sesin tel
//! paketi ≈ 320 + 8 + 36 = 364 B × 50/s ≈ 18.2 kB/s; 16000 B, 2 × 1452 B MTU payı
//! düşüldükten sonra bu hızda ~0.72 s RTT'yi, 64 kbps'de (204 B × 50/s) ~1.3 s RTT'yi
//! kesintisiz taşır. S2'de ölçülmüş tek değerdir (RTT 200 ms + %5 kayıp: %0 atım, run 2).

use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use quinn::congestion::{Controller, ControllerFactory};

/// Ses bağlantısı için pencere tabanı (B).
pub const AUDIO_WINDOW_FLOOR_BYTES: u64 = 16_000;

/// [`AudioFloorController`] üreticisi.
#[derive(Debug, Clone, Copy)]
pub struct AudioFloorFactory {
    floor: u64,
}

impl AudioFloorFactory {
    /// Verilen tabanla (B). En az 2 × 1200 B (QUIC asgari pencere) uygulanır.
    pub fn new(floor: u64) -> Self {
        Self {
            floor: floor.max(2 * 1200),
        }
    }

    /// Taban (B).
    pub fn floor(&self) -> u64 {
        self.floor
    }
}

impl Default for AudioFloorFactory {
    fn default() -> Self {
        Self::new(AUDIO_WINDOW_FLOOR_BYTES)
    }
}

impl ControllerFactory for AudioFloorFactory {
    fn build(self: Arc<Self>, _now: Instant, _current_mtu: u16) -> Box<dyn Controller> {
        Box::new(AudioFloorController { window: self.floor })
    }
}

/// Sabit pencere (= taban) denetleyicisi. Kayıp/tıkanıklık olayı pencereyi tabanın altına
/// indirmez; ses hızı uygulama tarafında (T009) uyarlanır.
#[derive(Debug, Clone, Copy)]
pub struct AudioFloorController {
    window: u64,
}

impl Controller for AudioFloorController {
    fn on_congestion_event(
        &mut self,
        _now: Instant,
        _sent: Instant,
        _is_persistent_congestion: bool,
        _lost_bytes: u64,
    ) {
        // Bilerek boş: pencere tabanın altına inmez (ADR-001 Ek A).
    }

    fn on_mtu_update(&mut self, _new_mtu: u16) {}

    fn window(&self) -> u64 {
        self.window
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(*self)
    }

    fn initial_window(&self) -> u64 {
        self.window
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn window_never_drops_below_floor() {
        let f = Arc::new(AudioFloorFactory::default());
        let now = Instant::now();
        let mut c = f.clone().build(now, 1200);
        assert_eq!(c.window(), AUDIO_WINDOW_FLOOR_BYTES);
        assert_eq!(c.initial_window(), AUDIO_WINDOW_FLOOR_BYTES);
        for _ in 0..100 {
            c.on_congestion_event(now, now, true, 10_000);
        }
        c.on_mtu_update(1452);
        assert_eq!(c.window(), AUDIO_WINDOW_FLOOR_BYTES);
        assert_eq!(c.clone_box().window(), AUDIO_WINDOW_FLOOR_BYTES);
        assert_eq!(AudioFloorFactory::new(10).floor(), 2400);
    }
}
