//! Ön-yetki sınırları: bekleyen el sıkışma, token bucket, Retry. Sahibi: T004.
//!
//! Kimliği doğrulanmamış yüzeyin sayısal sınırları (TEST_PLAN §7 "El sıkışma seli" bu
//! değerlerle sınanır):
//!
//! | Sınır | Değer | Not |
//! |---|---|---|
//! | `Incoming` token bucket | [`INCOMING_RATE_PER_SEC`]/s, patlama [`INCOMING_BURST`] | fazlası sessizce yok sayılır |
//! | Doğrulanmamış adres | QUIC Retry (durumsuz) | adres sahipliği kanıtlanmadan el sıkışma yok |
//! | Eşzamanlı bekleyen el sıkışma | [`sv_core::net::limits::MAX_PENDING_HANDSHAKES`] = 4 | fazlası `refuse` |
//! | IP başına bekleyen el sıkışma | [`MAX_PENDING_PER_IP`] | |
//! | El sıkışma süresi | [`HANDSHAKE_DEADLINE`] | dolunca bağlantı düşürülür |
//! | Auth bekleyen (davet kipi) bağlantı | [`MAX_AWAITING_AUTH`] | sabitlenmiş eş bu sınıra takılmaz |
//! | Auth süresi | [`sv_core::net::limits::AUTH_TIMEOUT_MS`] = 5 s | |
//! | quinn `max_incoming` / tampon | 16 / 8 KiB / toplam 64 KiB | `tls` modülü |
//! | Kontrol mesajı hızı | 20/s, patlama 40 | aşım `RateLimited` ile kapatır |

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sv_core::net::limits::{
    CONTROL_MESSAGE_BURST, CONTROL_MESSAGES_PER_SEC, MAX_PENDING_HANDSHAKES,
};

/// Kabul edilen `Incoming` hızı (/s).
pub const INCOMING_RATE_PER_SEC: u32 = 10;
/// `Incoming` patlama kapasitesi.
pub const INCOMING_BURST: u32 = 10;
/// Aynı kaynak IP'den eşzamanlı bekleyen el sıkışma.
pub const MAX_PENDING_PER_IP: u32 = 2;
/// TLS el sıkışmasının tamamlanması için süre.
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(3);
/// Davet kipinde TLS'i tamamlamış ama Auth'u bekleyen eşzamanlı bağlantı.
pub const MAX_AWAITING_AUTH: u32 = 2;

/// Tamsayı token bucket (milli-token çözünürlüklü). Kilit içermez; paylaşım çağıranın işidir.
#[derive(Debug, Clone, Copy)]
pub struct TokenBucket {
    rate_per_sec: u64,
    capacity_milli: u64,
    tokens_milli: u64,
    last: Instant,
}

impl TokenBucket {
    /// Dolu başlayan kova.
    pub fn new(rate_per_sec: u32, burst: u32, now: Instant) -> Self {
        let capacity_milli = u64::from(burst.max(1)).saturating_mul(1000);
        Self {
            rate_per_sec: u64::from(rate_per_sec),
            capacity_milli,
            tokens_milli: capacity_milli,
            last: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last);
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        if elapsed_ms == 0 {
            return;
        }
        // rate/s × ms = milli-token.
        let add = self.rate_per_sec.saturating_mul(elapsed_ms);
        self.tokens_milli = self
            .tokens_milli
            .saturating_add(add)
            .min(self.capacity_milli);
        self.last = now;
    }

    /// Bir token almaya çalışır.
    pub fn try_take(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens_milli >= 1000 {
            self.tokens_milli = self.tokens_milli.saturating_sub(1000);
            true
        } else {
            false
        }
    }
}

/// Kontrol stream'i mesaj hızı sınırlayıcısı (20/s, patlama 40).
pub fn control_rate_limiter(now: Instant) -> TokenBucket {
    TokenBucket::new(CONTROL_MESSAGES_PER_SEC, CONTROL_MESSAGE_BURST, now)
}

/// `Incoming` için karar.
#[derive(Debug)]
pub enum Admission {
    /// El sıkışmaya başla; yuva `PendingSlot` düşene kadar tutulur.
    Accept(PendingSlot),
    /// Adres doğrulanmadı: durumsuz Retry gönder.
    Retry,
    /// Sınır dolu: `CONNECTION_REFUSED`.
    Refuse,
    /// Hız sınırı: sessizce yok say.
    Ignore,
}

/// Kapı istatistikleri (testler ve tanılama; adres içermez).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GateStats {
    /// `Accept` sayısı.
    pub accepted: u64,
    /// Retry sayısı.
    pub retried: u64,
    /// `Refuse` sayısı.
    pub refused: u64,
    /// Hız sınırıyla yok sayılan.
    pub ignored: u64,
    /// Görülen en yüksek eşzamanlı bekleyen el sıkışma.
    pub max_pending: u32,
    /// Şu an bekleyen el sıkışma.
    pub pending: u32,
    /// Görülen en yüksek eşzamanlı Auth bekleyen bağlantı.
    pub max_awaiting_auth: u32,
    /// Auth yuvası dolu olduğu için kapatılan bağlantı.
    pub auth_slots_exhausted: u64,
}

struct GateInner {
    bucket: TokenBucket,
    per_ip: HashMap<IpAddr, u32>,
    awaiting_auth: u32,
    stats: GateStats,
}

/// Paylaşılan el sıkışma kapısı.
#[derive(Clone)]
pub struct HandshakeGate {
    inner: Arc<Mutex<GateInner>>,
}

impl core::fmt::Debug for HandshakeGate {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("HandshakeGate")
            .field("stats", &self.stats())
            .finish()
    }
}

impl HandshakeGate {
    /// Ürün sınırlarıyla kapı.
    pub fn new(now: Instant) -> Self {
        Self::with_rate(INCOMING_RATE_PER_SEC, INCOMING_BURST, now)
    }

    /// Verilen hızla kapı (testler).
    pub fn with_rate(rate: u32, burst: u32, now: Instant) -> Self {
        Self {
            inner: Arc::new(Mutex::new(GateInner {
                bucket: TokenBucket::new(rate, burst, now),
                per_ip: HashMap::new(),
                awaiting_auth: 0,
                stats: GateStats::default(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, GateInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Güncel istatistikler.
    pub fn stats(&self) -> GateStats {
        self.lock().stats
    }

    /// Yeni `Incoming` için karar.
    pub fn admit(&self, ip: IpAddr, address_validated: bool, now: Instant) -> Admission {
        let mut g = self.lock();
        if !g.bucket.try_take(now) {
            g.stats.ignored = g.stats.ignored.saturating_add(1);
            return Admission::Ignore;
        }
        if !address_validated {
            g.stats.retried = g.stats.retried.saturating_add(1);
            return Admission::Retry;
        }
        let per_ip = g.per_ip.get(&ip).copied().unwrap_or(0);
        if g.stats.pending >= MAX_PENDING_HANDSHAKES || per_ip >= MAX_PENDING_PER_IP {
            g.stats.refused = g.stats.refused.saturating_add(1);
            return Admission::Refuse;
        }
        g.per_ip.insert(ip, per_ip.saturating_add(1));
        g.stats.pending = g.stats.pending.saturating_add(1);
        g.stats.max_pending = g.stats.max_pending.max(g.stats.pending);
        g.stats.accepted = g.stats.accepted.saturating_add(1);
        Admission::Accept(PendingSlot {
            gate: self.clone(),
            ip,
        })
    }

    /// Davet kipinde Auth bekleme yuvası ister; doluysa `None`.
    pub fn try_auth_slot(&self) -> Option<AuthSlot> {
        let mut g = self.lock();
        if g.awaiting_auth >= MAX_AWAITING_AUTH {
            g.stats.auth_slots_exhausted = g.stats.auth_slots_exhausted.saturating_add(1);
            return None;
        }
        g.awaiting_auth = g.awaiting_auth.saturating_add(1);
        g.stats.max_awaiting_auth = g.stats.max_awaiting_auth.max(g.awaiting_auth);
        Some(AuthSlot { gate: self.clone() })
    }

    fn release_pending(&self, ip: IpAddr) {
        let mut g = self.lock();
        g.stats.pending = g.stats.pending.saturating_sub(1);
        if let Some(n) = g.per_ip.get_mut(&ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                g.per_ip.remove(&ip);
            }
        }
    }

    fn release_auth(&self) {
        let mut g = self.lock();
        g.awaiting_auth = g.awaiting_auth.saturating_sub(1);
    }

    /// İzlenen IP sayısı (yalnızca bekleyen el sıkışması olanlar; ≤ 4).
    pub fn tracked_ips(&self) -> usize {
        self.lock().per_ip.len()
    }
}

/// Bekleyen el sıkışma yuvası; düşerken bırakılır.
pub struct PendingSlot {
    gate: HandshakeGate,
    ip: IpAddr,
}

impl core::fmt::Debug for PendingSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PendingSlot")
    }
}

impl Drop for PendingSlot {
    fn drop(&mut self) {
        self.gate.release_pending(self.ip);
    }
}

/// Auth bekleme yuvası; düşerken bırakılır.
pub struct AuthSlot {
    gate: HandshakeGate,
}

impl core::fmt::Debug for AuthSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("AuthSlot")
    }
}

impl Drop for AuthSlot {
    fn drop(&mut self) {
        self.gate.release_auth();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn token_bucket_rate_and_burst() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10, 3, t0);
        assert!(b.try_take(t0));
        assert!(b.try_take(t0));
        assert!(b.try_take(t0));
        assert!(!b.try_take(t0));
        assert!(!b.try_take(t0 + Duration::from_millis(99)));
        assert!(b.try_take(t0 + Duration::from_millis(100)));
        // Uzun bekleme kapasiteyi aşmaz.
        let t1 = t0 + Duration::from_secs(100);
        let n = (0..10).filter(|_| b.try_take(t1)).count();
        assert_eq!(n, 3);
    }

    #[test]
    fn gate_limits_pending_globally_and_per_ip() {
        let t0 = Instant::now();
        let gate = HandshakeGate::with_rate(1000, 1000, t0);
        let ips: Vec<IpAddr> = (1..=6).map(|i| IpAddr::from([127, 0, 0, i])).collect();
        assert!(matches!(gate.admit(ips[0], false, t0), Admission::Retry));
        let mut slots = Vec::new();
        for _ in 0..2 {
            match gate.admit(ips[0], true, t0) {
                Admission::Accept(s) => slots.push(s),
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(gate.admit(ips[0], true, t0), Admission::Refuse));
        for ip in &ips[1..3] {
            match gate.admit(*ip, true, t0) {
                Admission::Accept(s) => slots.push(s),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(gate.stats().pending, 4);
        assert!(matches!(gate.admit(ips[4], true, t0), Admission::Refuse));
        drop(slots.pop());
        assert!(matches!(gate.admit(ips[4], true, t0), Admission::Accept(_)));
        let s = gate.stats();
        assert_eq!(s.max_pending, 4);
        assert!(gate.tracked_ips() <= 4);
        drop(slots);
        assert_eq!(gate.stats().pending, 0);
        assert_eq!(gate.tracked_ips(), 0);
    }

    #[test]
    fn gate_rate_limit_ignores() {
        let t0 = Instant::now();
        let gate = HandshakeGate::with_rate(10, 2, t0);
        let ip = IpAddr::from([127, 0, 0, 1]);
        assert!(matches!(gate.admit(ip, false, t0), Admission::Retry));
        assert!(matches!(gate.admit(ip, false, t0), Admission::Retry));
        assert!(matches!(gate.admit(ip, false, t0), Admission::Ignore));
        assert_eq!(gate.stats().ignored, 1);
    }

    #[test]
    fn auth_slots_bounded() {
        let gate = HandshakeGate::new(Instant::now());
        let a = gate.try_auth_slot().unwrap();
        let _b = gate.try_auth_slot().unwrap();
        assert!(gate.try_auth_slot().is_none());
        drop(a);
        assert!(gate.try_auth_slot().is_some());
        assert_eq!(gate.stats().auth_slots_exhausted, 1);
    }
}
