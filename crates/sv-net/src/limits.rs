//! Ön-yetki sınırları: Retry, token bucket, bekleyen el sıkışma, Auth yuvaları. Sahibi: T004.
//!
//! Kimliği doğrulanmamış yüzeyin sayısal sınırları (TEST_PLAN §7 "El sıkışma seli" bu
//! değerlerle sınanır):
//!
//! | Sınır | Değer | Not |
//! |---|---|---|
//! | Doğrulanmamış adres | QUIC Retry (durumsuz, **kovadan bağımsız**) | sahte kaynaklı sel kovayı tüketemez |
//! | Adresi doğrulanmış `Incoming` token bucket | [`INCOMING_RATE_PER_SEC`]/s, patlama [`INCOMING_BURST`] | fazlası sessizce yok sayılır |
//! | Eşzamanlı bekleyen el sıkışma | [`sv_core::net::limits::MAX_PENDING_HANDSHAKES`] = 4 | fazlası `refuse` |
//! | Kaynak öneki başına bekleyen el sıkışma | [`MAX_PENDING_PER_PREFIX`] | önek: IPv4 adres, IPv6 /64 (IPv4-mapped → IPv4) |
//! | El sıkışma süresi | [`HANDSHAKE_DEADLINE`] | dolunca bağlantı düşürülür |
//! | Auth bekleyen (davet kipi) aday | toplam [`MAX_AWAITING_AUTH`], önek başına [`MAX_AWAITING_AUTH_PER_PREFIX`] | sabitlenmiş eş bu sınıra takılmaz |
//! | Auth süresi | [`sv_core::net::limits::AUTH_TIMEOUT_MS`] = 5 s | |
//! | quinn `max_incoming` / tampon | 16 / 8 KiB / toplam 64 KiB | `tls` modülü |
//! | Kontrol mesajı hızı | 20/s, patlama 40 | aşım `RateLimited` ile kapatır |
//!
//! Retry durumsuzdur (sunucu durum ayırmaz) ve Initial'dan küçüktür: yükseltmeli yansıtma
//! yok. Kova yalnızca adres sahipliği kanıtlanmış `Incoming`'e uygulanır; böylece sahte
//! kaynaklı Initial seli meşru eşin jetonlarını tüketemez.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sv_core::net::limits::{
    CONTROL_MESSAGE_BURST, CONTROL_MESSAGES_PER_SEC, MAX_PENDING_HANDSHAKES,
};

/// Adresi doğrulanmış `Incoming` kabul hızı (/s).
pub const INCOMING_RATE_PER_SEC: u32 = 10;
/// Doğrulanmış `Incoming` patlama kapasitesi.
pub const INCOMING_BURST: u32 = 10;
/// Aynı kaynak önekinden eşzamanlı bekleyen el sıkışma. 1: tek önekli saldırgan 4 yuvanın
/// yalnızca birini tutabilir (meşru eşin bir önekten aynı anda tek el sıkışması olur).
pub const MAX_PENDING_PER_PREFIX: u32 = 1;
/// TLS el sıkışmasının tamamlanması için süre.
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(3);
/// Davet kipinde TLS'i tamamlamış ama Auth'u bekleyen eşzamanlı aday.
pub const MAX_AWAITING_AUTH: u32 = 2;
/// Kaynak öneki başına Auth bekleyen aday.
pub const MAX_AWAITING_AUTH_PER_PREFIX: u32 = 1;

/// Kaynak öneki: IPv4 adres; IPv6 /64; IPv4-mapped IPv6 → IPv4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourcePrefix(IpAddr);

impl SourcePrefix {
    /// Adresi önekine indirger.
    pub fn of(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => Self(IpAddr::V4(v4)),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => Self(IpAddr::V4(v4)),
                None => {
                    let bits = u128::from(v6) & !(u128::from(u64::MAX));
                    Self(IpAddr::V6(Ipv6Addr::from(bits)))
                }
            },
        }
    }
}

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
    /// Adres doğrulanmadı: durumsuz Retry gönder (kova harcanmaz).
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
    /// Hız sınırıyla yok sayılan (yalnızca adresi doğrulanmış `Incoming`).
    pub ignored: u64,
    /// Görülen en yüksek eşzamanlı bekleyen el sıkışma.
    pub max_pending: u32,
    /// Şu an bekleyen el sıkışma.
    pub pending: u32,
    /// Görülen en yüksek eşzamanlı Auth bekleyen aday.
    pub max_awaiting_auth: u32,
    /// Auth yuvası (toplam ya da önek başına) dolu olduğu için kapatılan aday.
    pub auth_slots_exhausted: u64,
}

struct GateInner {
    bucket: TokenBucket,
    pending_by_prefix: HashMap<SourcePrefix, u32>,
    auth_by_prefix: HashMap<SourcePrefix, u32>,
    awaiting_auth: u32,
    stats: GateStats,
}

fn dec(map: &mut HashMap<SourcePrefix, u32>, p: SourcePrefix) {
    if let Some(n) = map.get_mut(&p) {
        *n = n.saturating_sub(1);
        if *n == 0 {
            map.remove(&p);
        }
    }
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
                pending_by_prefix: HashMap::new(),
                auth_by_prefix: HashMap::new(),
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

    /// Yeni `Incoming` için karar. Doğrulanmamış adres → Retry (kova harcanmaz).
    pub fn admit(&self, ip: IpAddr, address_validated: bool, now: Instant) -> Admission {
        let mut g = self.lock();
        if !address_validated {
            g.stats.retried = g.stats.retried.saturating_add(1);
            return Admission::Retry;
        }
        if !g.bucket.try_take(now) {
            g.stats.ignored = g.stats.ignored.saturating_add(1);
            return Admission::Ignore;
        }
        let prefix = SourcePrefix::of(ip);
        let n = g.pending_by_prefix.get(&prefix).copied().unwrap_or(0);
        if g.stats.pending >= MAX_PENDING_HANDSHAKES || n >= MAX_PENDING_PER_PREFIX {
            g.stats.refused = g.stats.refused.saturating_add(1);
            return Admission::Refuse;
        }
        g.pending_by_prefix.insert(prefix, n.saturating_add(1));
        g.stats.pending = g.stats.pending.saturating_add(1);
        g.stats.max_pending = g.stats.max_pending.max(g.stats.pending);
        g.stats.accepted = g.stats.accepted.saturating_add(1);
        Admission::Accept(PendingSlot {
            gate: self.clone(),
            prefix,
        })
    }

    /// Davet kipinde Auth bekleme yuvası ister (toplam ve önek başına sınır); doluysa `None`.
    pub fn try_auth_slot(&self, ip: IpAddr) -> Option<AuthSlot> {
        let mut g = self.lock();
        let prefix = SourcePrefix::of(ip);
        let n = g.auth_by_prefix.get(&prefix).copied().unwrap_or(0);
        if g.awaiting_auth >= MAX_AWAITING_AUTH || n >= MAX_AWAITING_AUTH_PER_PREFIX {
            g.stats.auth_slots_exhausted = g.stats.auth_slots_exhausted.saturating_add(1);
            return None;
        }
        g.auth_by_prefix.insert(prefix, n.saturating_add(1));
        g.awaiting_auth = g.awaiting_auth.saturating_add(1);
        g.stats.max_awaiting_auth = g.stats.max_awaiting_auth.max(g.awaiting_auth);
        Some(AuthSlot {
            gate: self.clone(),
            prefix,
        })
    }

    fn release_pending(&self, prefix: SourcePrefix) {
        let mut g = self.lock();
        g.stats.pending = g.stats.pending.saturating_sub(1);
        dec(&mut g.pending_by_prefix, prefix);
    }

    fn release_auth(&self, prefix: SourcePrefix) {
        let mut g = self.lock();
        g.awaiting_auth = g.awaiting_auth.saturating_sub(1);
        dec(&mut g.auth_by_prefix, prefix);
    }

    /// İzlenen önek kaydı sayısı (bekleyen el sıkışma + Auth yuvası; ≤ 4 + 2).
    pub fn tracked_prefixes(&self) -> usize {
        let g = self.lock();
        g.pending_by_prefix
            .len()
            .saturating_add(g.auth_by_prefix.len())
    }
}

/// Bekleyen el sıkışma yuvası; düşerken bırakılır.
pub struct PendingSlot {
    gate: HandshakeGate,
    prefix: SourcePrefix,
}

impl core::fmt::Debug for PendingSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PendingSlot")
    }
}

impl Drop for PendingSlot {
    fn drop(&mut self) {
        self.gate.release_pending(self.prefix);
    }
}

/// Auth bekleme yuvası; düşerken bırakılır.
pub struct AuthSlot {
    gate: HandshakeGate,
    prefix: SourcePrefix,
}

impl core::fmt::Debug for AuthSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("AuthSlot")
    }
}

impl Drop for AuthSlot {
    fn drop(&mut self) {
        self.gate.release_auth(self.prefix);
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
    fn prefix_masks_ipv6_64_and_unmaps_ipv4() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff:1:2:3".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(SourcePrefix::of(a), SourcePrefix::of(b));
        assert_ne!(SourcePrefix::of(a), SourcePrefix::of(c));
        let m: IpAddr = "::ffff:192.0.2.7".parse().unwrap();
        let v4: IpAddr = "192.0.2.7".parse().unwrap();
        assert_eq!(SourcePrefix::of(m), SourcePrefix::of(v4));
        let v4b: IpAddr = "192.0.2.8".parse().unwrap();
        assert_ne!(SourcePrefix::of(v4), SourcePrefix::of(v4b));
    }

    #[test]
    fn gate_limits_pending_globally_and_per_prefix() {
        let t0 = Instant::now();
        let gate = HandshakeGate::with_rate(1000, 1000, t0);
        let ips: Vec<IpAddr> = (1..=6).map(|i| IpAddr::from([127, 0, 0, i])).collect();
        assert!(matches!(gate.admit(ips[0], false, t0), Admission::Retry));
        let mut slots = Vec::new();
        match gate.admit(ips[0], true, t0) {
            Admission::Accept(s) => slots.push(s),
            other => panic!("{other:?}"),
        }
        assert!(matches!(gate.admit(ips[0], true, t0), Admission::Refuse));
        for ip in &ips[1..4] {
            match gate.admit(*ip, true, t0) {
                Admission::Accept(s) => slots.push(s),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(gate.stats().pending, 4);
        assert!(matches!(gate.admit(ips[4], true, t0), Admission::Refuse));
        drop(slots.pop());
        assert!(matches!(gate.admit(ips[4], true, t0), Admission::Accept(_)));
        assert_eq!(gate.stats().max_pending, 4);
        drop(slots);
        assert_eq!(gate.stats().pending, 0);
        assert_eq!(gate.tracked_prefixes(), 0);
    }

    #[test]
    fn same_64_counts_as_one_source() {
        let t0 = Instant::now();
        let gate = HandshakeGate::with_rate(1000, 1000, t0);
        let a: IpAddr = "2001:db8:5:6::1".parse().unwrap();
        let b: IpAddr = "2001:db8:5:6::2".parse().unwrap();
        let other: IpAddr = "2001:db8:5:7::1".parse().unwrap();
        let _s = match gate.admit(a, true, t0) {
            Admission::Accept(s) => s,
            o => panic!("{o:?}"),
        };
        assert!(matches!(gate.admit(b, true, t0), Admission::Refuse));
        assert!(matches!(gate.admit(other, true, t0), Admission::Accept(_)));
        let _x = gate.try_auth_slot(a).unwrap();
        assert!(gate.try_auth_slot(b).is_none());
        // IPv4-mapped ile düz IPv4 aynı kaynak.
        let m: IpAddr = "::ffff:10.1.2.3".parse().unwrap();
        let v4: IpAddr = "10.1.2.3".parse().unwrap();
        let _y = gate.try_auth_slot(m).unwrap();
        assert!(gate.try_auth_slot(v4).is_none());
    }

    #[test]
    fn unvalidated_initials_do_not_spend_bucket() {
        let t0 = Instant::now();
        let gate = HandshakeGate::with_rate(10, 2, t0);
        let ips: Vec<IpAddr> = (1..=3).map(|i| IpAddr::from([127, 0, 0, i])).collect();
        for _ in 0..1000 {
            assert!(matches!(gate.admit(ips[0], false, t0), Admission::Retry));
        }
        let _a = gate.admit(ips[0], true, t0);
        let _b = gate.admit(ips[1], true, t0);
        assert!(matches!(_a, Admission::Accept(_)));
        assert!(matches!(_b, Admission::Accept(_)));
        assert!(matches!(gate.admit(ips[2], true, t0), Admission::Ignore));
        assert_eq!(gate.stats().ignored, 1);
        assert_eq!(gate.stats().retried, 1000);
    }

    #[test]
    fn auth_slots_bounded_total_and_per_prefix() {
        let gate = HandshakeGate::new(Instant::now());
        let p1 = IpAddr::from([127, 0, 0, 1]);
        let p2 = IpAddr::from([127, 0, 0, 2]);
        let p3 = IpAddr::from([127, 0, 0, 3]);
        let a = gate.try_auth_slot(p1).unwrap();
        assert!(gate.try_auth_slot(p1).is_none());
        let _b = gate.try_auth_slot(p2).unwrap();
        assert!(gate.try_auth_slot(p3).is_none());
        drop(a);
        assert!(gate.try_auth_slot(p3).is_some());
        assert_eq!(gate.stats().auth_slots_exhausted, 2);
    }
}
