//! Ön-yetki sınırları: Retry, token bucket, bekleyen el sıkışma, Auth yuvaları. Sahibi: T004.
//!
//! Kimliği doğrulanmamış yüzeyin sayısal sınırları (TEST_PLAN §7 "El sıkışma seli" bu
//! değerlerle sınanır):
//!
//! | Sınır | Değer | Not |
//! |---|---|---|
//! | Doğrulanmamış adres | QUIC Retry (durumsuz, **kovadan bağımsız**) | sahte kaynaklı sel kovayı tüketemez |
//! | Adresi doğrulanmış `Incoming` token bucket | [`INCOMING_RATE_PER_SEC`]/s, patlama [`INCOMING_BURST`] | fazlası sessizce yok sayılır |
//! | Eşzamanlı bekleyen el sıkışma | [`sv_core::net::limits::MAX_PENDING_HANDSHAKES`] = 4 | doluysa: başka önekten gelen yeni doğrulanmış `Incoming`, [`EVICT_MIN_AGE`]'den yaşlı **en eski** bekleyeni çıkarır; yoksa `refuse` |
//! | Kaynak öneki başına bekleyen el sıkışma | [`MAX_PENDING_PER_PREFIX`] | önek: IPv4 adres, IPv6 /64 (IPv4-mapped → IPv4) |
//! | El sıkışma süresi | [`HANDSHAKE_DEADLINE`] | dolunca bağlantı düşürülür |
//! | Auth bekleyen (davet kipi) aday | toplam [`MAX_AWAITING_AUTH`], önek başına [`MAX_AWAITING_AUTH_PER_PREFIX`]; doluysa başka önekten gelen aday [`EVICT_MIN_AGE`]'den yaşlı **en eski** adayı çıkarır (N-1) | sabitlenmiş eş bu sınıra takılmaz |
//! | Auth yuvası alındıktan sonra Hello + Auth | [`INVITE_AUTH_DEADLINE`] (2 s; sv-core `AUTH_TIMEOUT_MS` 5 s'nin içinde) | dolunca `AuthTimeout` |
//! | Auth süresi | [`sv_core::net::limits::AUTH_TIMEOUT_MS`] = 5 s | |
//! | quinn `max_incoming` / tampon | 16 / 8 KiB / toplam 64 KiB | `tls` modülü |
//! | Kontrol mesajı hızı | 20/s, patlama 40 | aşım `RateLimited` ile kapatır |
//!
//! Retry durumsuzdur (sunucu durum ayırmaz) ve Initial'dan küçüktür: yükseltmeli yansıtma
//! yok. Kova yalnızca adres sahipliği kanıtlanmış `Incoming`'e uygulanır; böylece sahte
//! kaynaklı Initial seli meşru eşin jetonlarını tüketemez.
//!
//! ## Yaşlı bekleyeni çıkarma (O3 kararı, seçenek a)
//! Havuz (4) doluyken, **bekleyen el sıkışması olmayan** bir önekten adresi doğrulanmış yeni
//! `Incoming` gelirse, yaşı [`EVICT_MIN_AGE`]'i (500 ms) aşan **en eski** bekleyen el sıkışma
//! kapatılır ve yuvası yeni gelene verilir; daha genç olanlar korunur. Önek başına 1 sınırı
//! aynen geçerlidir (aynı önekten ikinci girişim çıkarma yapamaz, `refuse` alır).
//!
//! **Eşik gerekçesi:** yuva yalnızca Retry'dan *sonra* (adres doğrulanmış Initial) alınır;
//! bundan sonra sunucu tarafında el sıkışma ~1 RTT + imza doğrulamasıdır: loopback/LAN'da
//! milisaniye, kıtalar arası (RTT ≤ ~250 ms) kayıpsız yolda < 500 ms. 3 s'lik
//! [`HANDSHAKE_DEADLINE`] kayıplı yollar için kalır; çıkarma yalnızca havuz doluyken (saldırı
//! altında) devreye girer.
//!
//! **Saldırgan çıkarmayı meşru eşe karşı kullanabilir mi?**
//! - Meşru el sıkışma 500 ms'den kısa sürüyorsa hayır: o süre boyunca korunur ve en eski
//!   bekleyen (saldırganın yuvaları daha yaşlıdır) önce çıkarılır.
//! - Meşru el sıkışma 500 ms'yi aşarsa (yüksek RTT + Initial/Handshake kaybı), ≥ 2 önekli bir
//!   saldırgan havuz doluyken onu çıkarabilir; meşru istemci bağlantı hatası görür ve yeniden
//!   dener (yeni denemede genç olduğu için korunur). Kalıcı engelleme değil, gecikmedir.
//! - Bütün yuvaları sürekli < 500 ms yaşta tutmak için saldırganın 4 yuvayı her 500 ms'de
//!   tazelemesi, yani ≥ 8 doğrulanmış `Incoming`/s göndermesi gerekir; bu, kovanın tamamına
//!   (10/s) yakındır ve aşağıdaki artık riskle aynı sınıftadır.
//!
//! ## Auth yuvalarında çıkarma (N-1)
//! Aynı kural Auth bekleyen adaylara uygulanır: toplam (2) doluyken, Auth bekleyeni olmayan bir
//! önekten TLS'i tamamlamış yeni aday gelirse [`EVICT_MIN_AGE`]'den yaşlı **en eski** aday
//! `AuthTimeout` ile kapatılır ve yuvası yeni adaya verilir; genç olanlar korunur; önek başına 1
//! aynen. Eşik aynı gerekçeyle 500 ms: meşru katılımcı `Hello` ve `Auth`'u TLS tamamlanır
//! tamamlanmaz aynı uçuşta gönderir; sunucu yuvayı kendi el sıkışması bittiğinde (istemcinin
//! `Finished`'ı geldiğinde) alır, `Hello`/`Auth` en geç ~½–1 RTT sonra gelir. Ek olarak yuva
//! alındıktan sonra `Hello` + `Auth` [`INVITE_AUTH_DEADLINE`] (2 s) içinde gelmelidir: 500 ms'yi
//! aşan RTT'li ve birkaç yeniden iletimli yolu kapsar; Auth göndermeyen bir yabancının yuvayı
//! tutma süresini 5 s'den 2 s'ye indirir. Saldırgan çıkarmayı meşru katılımcıya karşı ancak
//! meşru adayın Auth'u 500 ms içinde ulaşmazsa (yüksek RTT + kayıp) kullanabilir; meşru
//! katılımcı yeniden dener ve yeni denemesi genç olduğundan korunur.
//!
//! **Artık risk (SECURITY #8, hacimsel DoS sınıfı):** adres sahipliğini kanıtlamış (gerçek
//! adresli) bir saldırgan saniyede [`INCOMING_RATE_PER_SEC`]'ten fazla doğrulanmış Initial
//! göndererek küresel kovayı tüketebilir; meşru eşin `Incoming`'i de `ignore` edilir. Önek
//! başına ikinci kova bilinçli olarak eklenmedi (karar). Saldırgan gerçek adres kullanmak
//! zorunda olduğundan izlenebilir ve ağ düzeyinde engellenebilir.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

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
/// Havuz doluyken çıkarılabilecek bekleyen el sıkışmanın / Auth adayının asgari yaşı
/// (gerekçe modül belgesinde).
pub const EVICT_MIN_AGE: Duration = Duration::from_millis(500);
/// Davet adayının Auth yuvasını aldıktan sonra `Hello` + `Auth` için süresi.
pub const INVITE_AUTH_DEADLINE: Duration = Duration::from_secs(2);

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
    /// Havuz doluyken yaşlı olduğu için çıkarılan bekleyen el sıkışma.
    pub evicted: u64,
    /// Auth yuvaları doluyken yaşlı olduğu için çıkarılan aday.
    pub auth_evicted: u64,
    /// Şu an Auth bekleyen aday.
    pub awaiting_auth: u32,
    /// Auth yuvası (toplam ya da önek başına) dolu olduğu için kapatılan aday.
    pub auth_slots_exhausted: u64,
}

struct PendingEntry {
    prefix: SourcePrefix,
    started: Instant,
    cancel: Arc<Notify>,
}

struct GateInner {
    bucket: TokenBucket,
    next_id: u64,
    pending: HashMap<u64, PendingEntry>,
    pending_by_prefix: HashMap<SourcePrefix, u32>,
    auth: HashMap<u64, PendingEntry>,
    auth_by_prefix: HashMap<SourcePrefix, u32>,
    stats: GateStats,
}

/// [`EVICT_MIN_AGE`]'den yaşlı en eski kayıt (eşitlikte küçük kimlik).
fn oldest_evictable(map: &HashMap<u64, PendingEntry>, now: Instant) -> Option<u64> {
    map.iter()
        .filter(|(_, e)| now.saturating_duration_since(e.started) >= EVICT_MIN_AGE)
        .min_by_key(|(id, e)| (e.started, **id))
        .map(|(id, _)| *id)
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
                next_id: 0,
                pending: HashMap::new(),
                pending_by_prefix: HashMap::new(),
                auth: HashMap::new(),
                auth_by_prefix: HashMap::new(),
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

    /// Yeni `Incoming` için karar. Doğrulanmamış adres → Retry (kova harcanmaz). Havuz
    /// doluysa ve bu önekin bekleyeni yoksa [`EVICT_MIN_AGE`]'den yaşlı en eski bekleyen
    /// çıkarılır (iptal sinyali gönderilir, yuvası yeni gelene verilir).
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
        if n >= MAX_PENDING_PER_PREFIX {
            g.stats.refused = g.stats.refused.saturating_add(1);
            return Admission::Refuse;
        }
        if g.stats.pending >= MAX_PENDING_HANDSHAKES {
            let victim = oldest_evictable(&g.pending, now);
            let Some(victim) = victim else {
                g.stats.refused = g.stats.refused.saturating_add(1);
                return Admission::Refuse;
            };
            if let Some(e) = g.pending.remove(&victim) {
                dec(&mut g.pending_by_prefix, e.prefix);
                g.stats.pending = g.stats.pending.saturating_sub(1);
                g.stats.evicted = g.stats.evicted.saturating_add(1);
                // Kilit altında yalnızca izin bırakır (bekleyen yoksa saklanır).
                e.cancel.notify_one();
            }
        }
        let id = g.next_id;
        g.next_id = g.next_id.wrapping_add(1);
        let cancel = Arc::new(Notify::new());
        g.pending.insert(
            id,
            PendingEntry {
                prefix,
                started: now,
                cancel: cancel.clone(),
            },
        );
        g.pending_by_prefix.insert(prefix, n.saturating_add(1));
        g.stats.pending = g.stats.pending.saturating_add(1);
        g.stats.max_pending = g.stats.max_pending.max(g.stats.pending);
        g.stats.accepted = g.stats.accepted.saturating_add(1);
        Admission::Accept(PendingSlot {
            gate: self.clone(),
            id,
            cancel,
        })
    }

    /// Davet kipinde Auth bekleme yuvası ister (toplam ve önek başına sınır). Toplam doluysa ve
    /// bu önekin adayı yoksa [`EVICT_MIN_AGE`]'den yaşlı en eski aday çıkarılır (iptal sinyali);
    /// yoksa `None`.
    pub fn try_auth_slot(&self, ip: IpAddr, now: Instant) -> Option<AuthSlot> {
        let mut g = self.lock();
        let prefix = SourcePrefix::of(ip);
        let n = g.auth_by_prefix.get(&prefix).copied().unwrap_or(0);
        if n >= MAX_AWAITING_AUTH_PER_PREFIX {
            g.stats.auth_slots_exhausted = g.stats.auth_slots_exhausted.saturating_add(1);
            return None;
        }
        if g.stats.awaiting_auth >= MAX_AWAITING_AUTH {
            let victim = oldest_evictable(&g.auth, now);
            let Some(victim) = victim else {
                g.stats.auth_slots_exhausted = g.stats.auth_slots_exhausted.saturating_add(1);
                return None;
            };
            if let Some(e) = g.auth.remove(&victim) {
                dec(&mut g.auth_by_prefix, e.prefix);
                g.stats.awaiting_auth = g.stats.awaiting_auth.saturating_sub(1);
                g.stats.auth_evicted = g.stats.auth_evicted.saturating_add(1);
                e.cancel.notify_one();
            }
        }
        let id = g.next_id;
        g.next_id = g.next_id.wrapping_add(1);
        let cancel = Arc::new(Notify::new());
        g.auth.insert(
            id,
            PendingEntry {
                prefix,
                started: now,
                cancel: cancel.clone(),
            },
        );
        g.auth_by_prefix.insert(prefix, n.saturating_add(1));
        g.stats.awaiting_auth = g.stats.awaiting_auth.saturating_add(1);
        g.stats.max_awaiting_auth = g.stats.max_awaiting_auth.max(g.stats.awaiting_auth);
        Some(AuthSlot {
            gate: self.clone(),
            id,
            cancel,
        })
    }

    fn release_pending(&self, id: u64) {
        let mut g = self.lock();
        // Çıkarılmış yuva zaten bırakılmıştır.
        if let Some(e) = g.pending.remove(&id) {
            g.stats.pending = g.stats.pending.saturating_sub(1);
            dec(&mut g.pending_by_prefix, e.prefix);
        }
    }

    fn release_auth(&self, id: u64) {
        let mut g = self.lock();
        // Çıkarılmış aday zaten bırakılmıştır.
        if let Some(e) = g.auth.remove(&id) {
            g.stats.awaiting_auth = g.stats.awaiting_auth.saturating_sub(1);
            dec(&mut g.auth_by_prefix, e.prefix);
        }
    }

    /// İzlenen önek kaydı sayısı (bekleyen el sıkışma + Auth yuvası; ≤ 4 + 2).
    pub fn tracked_prefixes(&self) -> usize {
        let g = self.lock();
        g.pending_by_prefix
            .len()
            .saturating_add(g.auth_by_prefix.len())
    }
}

/// Bekleyen el sıkışma yuvası; düşerken bırakılır. Kapı bu yuvayı çıkarırsa
/// [`PendingSlot::evicted`] tamamlanır; el sıkışma görevi bağlantıyı bırakmalıdır.
pub struct PendingSlot {
    gate: HandshakeGate,
    id: u64,
    cancel: Arc<Notify>,
}

impl PendingSlot {
    /// Yuva çıkarılınca tamamlanır.
    pub async fn evicted(&self) {
        self.cancel.notified().await;
    }
}

impl core::fmt::Debug for PendingSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("PendingSlot")
    }
}

impl Drop for PendingSlot {
    fn drop(&mut self) {
        self.gate.release_pending(self.id);
    }
}

/// Auth bekleme yuvası; düşerken bırakılır. Kapı adayı çıkarırsa [`AuthSlot::evicted`]
/// tamamlanır; oturum görevi bağlantıyı `AuthTimeout` ile kapatmalıdır.
pub struct AuthSlot {
    gate: HandshakeGate,
    id: u64,
    cancel: Arc<Notify>,
}

impl AuthSlot {
    /// Aday çıkarılınca tamamlanır.
    pub async fn evicted(&self) {
        self.cancel.notified().await;
    }
}

impl core::fmt::Debug for AuthSlot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("AuthSlot")
    }
}

impl Drop for AuthSlot {
    fn drop(&mut self) {
        self.gate.release_auth(self.id);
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
    fn full_pool_evicts_oldest_old_enough_from_other_prefix() {
        let t0 = Instant::now();
        let gate = HandshakeGate::with_rate(1000, 1000, t0);
        let ip = |i: u8| IpAddr::from([127, 0, 0, i]);
        let mut slots = Vec::new();
        for i in 1..=4u8 {
            let t = t0 + Duration::from_millis(u64::from(i) * 10);
            match gate.admit(ip(i), true, t) {
                Admission::Accept(s) => slots.push(s),
                o => panic!("{o:?}"),
            }
        }
        // Eşikten genç: korunur → ret.
        let young = t0 + Duration::from_millis(400);
        assert!(matches!(gate.admit(ip(9), true, young), Admission::Refuse));
        // Aynı önekten (bekleyeni var) girişim çıkarma yapamaz.
        let old = t0 + Duration::from_millis(600);
        assert!(matches!(gate.admit(ip(1), true, old), Admission::Refuse));
        // Yeni önek: eşiği aşanlardan en eskisi (ip 1) çıkarılır.
        let s9 = match gate.admit(ip(9), true, old) {
            Admission::Accept(s) => s,
            o => panic!("{o:?}"),
        };
        let st = gate.stats();
        assert_eq!((st.pending, st.evicted), (4, 1), "{st:?}");
        // Çıkarılanın sinyali tetiklendi (izin saklanır), diğerlerininki değil.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            assert!(
                tokio::time::timeout(Duration::from_millis(50), slots[0].evicted())
                    .await
                    .is_ok()
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(50), slots[1].evicted())
                    .await
                    .is_err()
            );
        });
        // Çıkarılan yuvanın düşmesi çift bırakma yapmaz; önek 1 artık serbest.
        drop(slots.remove(0));
        assert_eq!(gate.stats().pending, 4);
        let at = t0 + Duration::from_millis(1000);
        // Önek 1 serbest; en eski (ip 2, 20 ms) çıkarılır.
        assert!(matches!(gate.admit(ip(1), true, at), Admission::Accept(_)));
        assert_eq!(gate.stats().evicted, 2);
        drop(s9);
        drop(slots);
        assert_eq!(gate.stats().pending, 0);
        assert_eq!(gate.tracked_prefixes(), 0);
    }

    /// N-1: Auth yuvaları doluyken başka önekten gelen aday, eşikten yaşlı en eski adayı çıkarır;
    /// genç olanlar korunur; aynı önek çıkaramaz; çıkarılanın düşmesi çift bırakma yapmaz.
    #[test]
    fn full_auth_slots_evict_oldest_old_enough_and_counts_stay_consistent() {
        let t0 = Instant::now();
        let gate = HandshakeGate::new(t0);
        let ip = |i: u8| IpAddr::from([127, 0, 0, i]);
        let a = gate.try_auth_slot(ip(1), t0).unwrap();
        let b = gate
            .try_auth_slot(ip(2), t0 + Duration::from_millis(100))
            .unwrap();
        // Genç: korunur.
        assert!(
            gate.try_auth_slot(ip(3), t0 + Duration::from_millis(400))
                .is_none()
        );
        // Aynı önek çıkaramaz (yaşlı olsa da).
        let t1 = t0 + Duration::from_millis(700);
        assert!(gate.try_auth_slot(ip(2), t1).is_none());
        // Yeni önek: en eski (a) çıkarılır.
        let c = gate.try_auth_slot(ip(3), t1).unwrap();
        let st = gate.stats();
        assert_eq!((st.awaiting_auth, st.auth_evicted), (2, 1), "{st:?}");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let w = Duration::from_millis(50);
            assert!(tokio::time::timeout(w, a.evicted()).await.is_ok());
            assert!(tokio::time::timeout(w, b.evicted()).await.is_err());
            assert!(tokio::time::timeout(w, c.evicted()).await.is_err());
        });
        // Çıkarılanın düşmesi sayaçları değiştirmez.
        drop(a);
        assert_eq!(gate.stats().awaiting_auth, 2);
        // Önek 1 serbest: b (100 ms) artık yaşlı → çıkarılır.
        let d = gate
            .try_auth_slot(ip(1), t0 + Duration::from_millis(800))
            .unwrap();
        assert_eq!(gate.stats().auth_evicted, 2);
        drop(b);
        drop(c);
        drop(d);
        let st = gate.stats();
        assert_eq!(st.awaiting_auth, 0, "{st:?}");
        assert_eq!(st.max_awaiting_auth, 2);
        assert_eq!(gate.tracked_prefixes(), 0);
    }

    #[test]
    fn same_64_counts_as_one_source() {
        let t0 = Instant::now();
        let t_auth = t0;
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
        let _x = gate.try_auth_slot(a, t_auth).unwrap();
        assert!(gate.try_auth_slot(b, t_auth).is_none());
        // IPv4-mapped ile düz IPv4 aynı kaynak.
        let m: IpAddr = "::ffff:10.1.2.3".parse().unwrap();
        let v4: IpAddr = "10.1.2.3".parse().unwrap();
        let _y = gate.try_auth_slot(m, t_auth).unwrap();
        assert!(gate.try_auth_slot(v4, t_auth).is_none());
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
        let t_auth = Instant::now();
        let gate = HandshakeGate::new(t_auth);
        let p1 = IpAddr::from([127, 0, 0, 1]);
        let p2 = IpAddr::from([127, 0, 0, 2]);
        let p3 = IpAddr::from([127, 0, 0, 3]);
        let a = gate.try_auth_slot(p1, t_auth).unwrap();
        assert!(gate.try_auth_slot(p1, t_auth).is_none());
        let _b = gate.try_auth_slot(p2, t_auth).unwrap();
        assert!(gate.try_auth_slot(p3, t_auth).is_none());
        drop(a);
        assert!(gate.try_auth_slot(p3, t_auth).is_some());
        assert_eq!(gate.stats().auth_slots_exhausted, 2);
    }
}
