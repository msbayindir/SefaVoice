//! Bozma katmanı: tohumlu kayıp/burst/gecikme/jitter/yeniden sıralama/çoğaltma/hız sınırı/kopma. Sahibi: T004.
//!
//! **Yalnızca test ve ölçüm aracıdır** (ürün yolunda kullanılmaz; saat okur ve ayırma yapar).
//! Üç parça:
//! - [`Impairment`]: saf, tohumlu karar motoru (aynı tohum + aynı girdi → aynı karar).
//! - [`ImpairProxy`]: loopback UDP vekili `istemci ↔ vekil ↔ hedef`; QUIC'in kendisi bozulmayı
//!   görür (tıkanıklık denetimi, kayıp algılama). S2 spike'ındaki yöntemin ürün sürümü.
//! - [`ImpairedTransport`]: `sv_core` `Transport` sarmalayıcısı; ses datagramı **alım** ucuna
//!   bozma uygular (ağsız pipeline testleri, T005), gönderim ucuna kayıp/kopma uygular.
//!
//! Vekil yalnızca verilen adreslere (testlerde loopback) paket gönderir.
//!
//! **Vekil varsayımı — "ilk gönderen = istemci":** [`ImpairProxy`] ön sokete ilk paket
//! gönderen adresi tek istemci olarak sabitler; sonraki başka kaynaklı paketler sessizce
//! atılır, hedeften gelen yanıtlar yalnızca bu istemciye iletilir. Bu nedenle vekil tek bir
//! istemci–hedef akışı içindir; ön adresi istemci bağlanmadan başka bir sürece/teste
//! açılmamalıdır (ör. bir saldırgan istemciden önce paket gönderirse vekili "kaçırır" — test
//! aracı olduğu için kabul edilen sınırlama). Hedef, vekilin arka soketini (loopback, geçici
//! port) görür; istemcinin gerçek adresini görmez.
//!
//! Zaman hesapları taşmaz: `Instant`/`Duration` toplamaları `checked_add`/`saturating_*` ile
//! yapılır (D11).

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sv_core::error::TransportError;
use sv_core::net::CloseCode;
use sv_core::net::control::ControlMessage;
use sv_core::net::datagram::MAX_DATAGRAM_LEN;
use sv_core::net::transport::{
    DatagramChannels, DatagramReceiver, DatagramSender, PathStats, SendOutcome, Transport,
    TransportEvent,
};
use sv_core::redact::PublicKey;
use sv_core::signal::WakeSignal;

use crate::error::NetError;

pub mod simnet;

/// Gilbert–Elliott patlamalı kayıp modeli.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GilbertElliott {
    /// İyi → kötü geçiş olasılığı (paket başına).
    pub p_good_to_bad: f64,
    /// Kötü → iyi geçiş olasılığı (paket başına).
    pub p_bad_to_good: f64,
    /// Kötü durumda kayıp olasılığı.
    pub loss_in_bad: f64,
}

/// Bozma ayarları (bir yön).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImpairConfig {
    /// Tohum.
    pub seed: u64,
    /// Bağımsız (Bernoulli) kayıp olasılığı.
    pub loss: f64,
    /// Patlamalı kayıp (Bernoulli'ye ek).
    pub burst: Option<GilbertElliott>,
    /// Sabit tek yön gecikme.
    pub delay: Duration,
    /// Düzgün dağılımlı ek gecikme `[0, jitter)`.
    pub jitter: Duration,
    /// Yeniden sıralama olasılığı: paket `reorder_delay` kadar ek bekletilir.
    pub reorder: f64,
    /// Yeniden sıralanan pakete eklenen gecikme.
    pub reorder_delay: Duration,
    /// Çoğaltma olasılığı.
    pub duplicate: f64,
    /// Hız sınırı (bayt/s); aşan paket atılır.
    pub rate_limit_bytes_per_sec: Option<u64>,
    /// Kopma: başlangıçtan `start` sonra `len` boyunca her paket atılır.
    pub outage: Option<(Duration, Duration)>,
    /// Bozmanın devreye girmesinden önceki süre (el sıkışma temiz geçsin).
    pub warmup: Duration,
}

impl Default for ImpairConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            loss: 0.0,
            burst: None,
            delay: Duration::ZERO,
            jitter: Duration::ZERO,
            reorder: 0.0,
            reorder_delay: Duration::from_millis(30),
            duplicate: 0.0,
            rate_limit_bytes_per_sec: None,
            outage: None,
            warmup: Duration::ZERO,
        }
    }
}

/// Bir paket için karar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// At.
    Drop,
    /// Verilen gecikmelerle teslim et (ikinci değer çoğaltma).
    Deliver(Duration, Option<Duration>),
}

/// Bozma sayaçları.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImpairStats {
    /// Görülen paket.
    pub seen: u64,
    /// Kayıp (Bernoulli + patlama).
    pub lost: u64,
    /// Kopma sırasında atılan.
    pub outage_dropped: u64,
    /// Hız sınırıyla atılan.
    pub rate_dropped: u64,
    /// Çoğaltılan.
    pub duplicated: u64,
    /// Yeniden sıralanan.
    pub reordered: u64,
}

/// SplitMix64 (deterministik, kriptografik değil; yalnızca test).
#[derive(Debug, Clone, Copy)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// `[0, 1)`.
    fn unit(&mut self) -> f64 {
        // 53 bit mantis.
        let v = self.next_u64() >> 11;
        #[allow(clippy::cast_precision_loss)]
        let f = v as f64 / (1u64 << 53) as f64;
        f
    }
}

/// Tohumlu karar motoru.
#[derive(Debug, Clone)]
pub struct Impairment {
    cfg: ImpairConfig,
    rng: Rng,
    bad: bool,
    start: Instant,
    rate_tokens: f64,
    rate_last: Instant,
    stats: ImpairStats,
}

impl Impairment {
    /// `start` = bozmanın zaman kökeni (kopma ve ısınma buna göre).
    pub fn new(cfg: ImpairConfig, start: Instant) -> Self {
        #[allow(clippy::cast_precision_loss)]
        let cap = cfg.rate_limit_bytes_per_sec.unwrap_or(0) as f64 / 10.0;
        Self {
            cfg,
            rng: Rng(cfg.seed),
            bad: false,
            start,
            rate_tokens: cap,
            rate_last: start,
            stats: ImpairStats::default(),
        }
    }

    /// Sayaçlar.
    pub fn stats(&self) -> ImpairStats {
        self.stats
    }

    /// Paket için karar.
    pub fn decide(&mut self, len: usize, now: Instant) -> Verdict {
        self.stats.seen = self.stats.seen.saturating_add(1);
        let since = now.saturating_duration_since(self.start);
        if since < self.cfg.warmup {
            return Verdict::Deliver(Duration::ZERO, None);
        }
        let t = since.saturating_sub(self.cfg.warmup);
        if let Some((start, len_o)) = self.cfg.outage
            && t >= start
            && t < start.saturating_add(len_o)
        {
            self.stats.outage_dropped = self.stats.outage_dropped.saturating_add(1);
            return Verdict::Drop;
        }
        if let Some(rate) = self.cfg.rate_limit_bytes_per_sec {
            #[allow(clippy::cast_precision_loss)]
            let (rate_f, len_f) = (rate as f64, len as f64);
            let dt = now.saturating_duration_since(self.rate_last).as_secs_f64();
            self.rate_last = now;
            // Kova kapasitesi 100 ms'lik hız.
            self.rate_tokens = (self.rate_tokens + dt * rate_f).clamp(0.0, rate_f / 10.0);
            if self.rate_tokens < len_f {
                self.stats.rate_dropped = self.stats.rate_dropped.saturating_add(1);
                return Verdict::Drop;
            }
            self.rate_tokens = (self.rate_tokens - len_f).max(0.0);
        }
        let mut lost = self.rng.unit() < self.cfg.loss;
        if let Some(ge) = self.cfg.burst {
            let p = self.rng.unit();
            self.bad = if self.bad {
                p >= ge.p_bad_to_good
            } else {
                p < ge.p_good_to_bad
            };
            if self.bad && self.rng.unit() < ge.loss_in_bad {
                lost = true;
            }
        }
        if lost {
            self.stats.lost = self.stats.lost.saturating_add(1);
            return Verdict::Drop;
        }
        let mut delay = self.cfg.delay;
        if !self.cfg.jitter.is_zero() {
            delay = delay.saturating_add(self.cfg.jitter.mul_f64(self.rng.unit()));
        }
        if self.cfg.reorder > 0.0 && self.rng.unit() < self.cfg.reorder {
            self.stats.reordered = self.stats.reordered.saturating_add(1);
            delay = delay.saturating_add(self.cfg.reorder_delay);
        }
        let dup = if self.cfg.duplicate > 0.0 && self.rng.unit() < self.cfg.duplicate {
            self.stats.duplicated = self.stats.duplicated.saturating_add(1);
            Some(delay.saturating_add(Duration::from_millis(1)))
        } else {
            None
        };
        Verdict::Deliver(delay, dup)
    }
}

/// Loopback UDP bozma vekili (tek istemci eşlemesi).
pub struct ImpairProxy {
    front_addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
    up: Arc<std::sync::Mutex<Impairment>>,
    down: Arc<std::sync::Mutex<Impairment>>,
    forwarded: Arc<AtomicU64>,
    blackhole: Arc<std::sync::atomic::AtomicBool>,
}

impl core::fmt::Debug for ImpairProxy {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ImpairProxy")
    }
}

impl Drop for ImpairProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Vekilde aynı anda bekletilen en çok paket (sınırsız birikme yok).
pub const PROXY_MAX_IN_FLIGHT: u64 = 4096;

impl ImpairProxy {
    /// `front` adresinde dinler; **ilk göndereni istemci sayar** (bkz. modül belgesi); `target`'a
    /// iletir.
    /// `up` = istemci → hedef, `down` = hedef → istemci.
    pub async fn start(
        front: SocketAddr,
        target: SocketAddr,
        up: ImpairConfig,
        down: ImpairConfig,
    ) -> Result<Self, NetError> {
        let front_sock = Arc::new(
            tokio::net::UdpSocket::bind(front)
                .await
                .map_err(|e| NetError::Io(e.kind()))?,
        );
        let back_bind: SocketAddr = if target.is_ipv6() {
            (std::net::Ipv6Addr::LOCALHOST, 0).into()
        } else {
            (std::net::Ipv4Addr::LOCALHOST, 0).into()
        };
        let back_sock = Arc::new(
            tokio::net::UdpSocket::bind(back_bind)
                .await
                .map_err(|e| NetError::Io(e.kind()))?,
        );
        let front_addr = front_sock
            .local_addr()
            .map_err(|e| NetError::Io(e.kind()))?;
        let now = Instant::now();
        let up = Arc::new(std::sync::Mutex::new(Impairment::new(up, now)));
        let down = Arc::new(std::sync::Mutex::new(Impairment::new(down, now)));
        let in_flight = Arc::new(AtomicU64::new(0));
        let forwarded = Arc::new(AtomicU64::new(0));
        let blackhole = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = tokio::spawn(proxy_loop(
            front_sock,
            back_sock,
            target,
            ProxyShared {
                up: up.clone(),
                down: down.clone(),
                in_flight,
                forwarded: forwarded.clone(),
                blackhole: blackhole.clone(),
            },
        ));
        Ok(Self {
            front_addr,
            task,
            up,
            down,
            forwarded,
            blackhole,
        })
    }

    /// Kara delik (T010): açıkken iki yönde de her paket sessizce atılır (ICMP yok); kapatınca
    /// iletim sürer. Yol ölümü/NAT eşlemesinin düşmesi benzetimi.
    pub fn set_blackhole(&self, on: bool) {
        self.blackhole.store(on, Ordering::Release);
    }

    /// İstemcinin bağlanacağı adres.
    pub fn front_addr(&self) -> SocketAddr {
        self.front_addr
    }

    /// İstemci → hedef sayaçları.
    pub fn up_stats(&self) -> ImpairStats {
        self.up.lock().map(|g| g.stats()).unwrap_or_default()
    }

    /// Hedef → istemci sayaçları.
    pub fn down_stats(&self) -> ImpairStats {
        self.down.lock().map(|g| g.stats()).unwrap_or_default()
    }

    /// İletilen paket sayısı (iki yön).
    pub fn forwarded(&self) -> u64 {
        self.forwarded.load(Ordering::Relaxed)
    }
}

fn schedule(
    sock: Arc<tokio::net::UdpSocket>,
    to: SocketAddr,
    data: Vec<u8>,
    delay: Duration,
    in_flight: Arc<AtomicU64>,
    forwarded: Arc<AtomicU64>,
) {
    if in_flight.fetch_add(1, Ordering::AcqRel) >= PROXY_MAX_IN_FLIGHT {
        in_flight.fetch_sub(1, Ordering::AcqRel);
        return;
    }
    tokio::spawn(async move {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if sock.send_to(&data, to).await.is_ok() {
            forwarded.fetch_add(1, Ordering::Relaxed);
        }
        in_flight.fetch_sub(1, Ordering::AcqRel);
    });
}

struct ProxyShared {
    up: Arc<std::sync::Mutex<Impairment>>,
    down: Arc<std::sync::Mutex<Impairment>>,
    in_flight: Arc<AtomicU64>,
    forwarded: Arc<AtomicU64>,
    blackhole: Arc<std::sync::atomic::AtomicBool>,
}

async fn proxy_loop(
    front: Arc<tokio::net::UdpSocket>,
    back: Arc<tokio::net::UdpSocket>,
    target: SocketAddr,
    sh: ProxyShared,
) {
    let ProxyShared {
        up,
        down,
        in_flight,
        forwarded,
        blackhole,
    } = sh;
    let mut client: Option<SocketAddr> = None;
    let mut buf_f = vec![0u8; 65536];
    let mut buf_b = vec![0u8; 65536];
    loop {
        tokio::select! {
            r = front.recv_from(&mut buf_f) => {
                let Ok((n, from)) = r else { break };
                client.get_or_insert(from);
                if client != Some(from) || blackhole.load(Ordering::Acquire) {
                    continue;
                }
                let v = up.lock().map(|mut g| g.decide(n, Instant::now())).unwrap_or(Verdict::Drop);
                if let Verdict::Deliver(d, dup) = v {
                    let data = buf_f.get(..n).unwrap_or(&[]).to_vec();
                    if let Some(d2) = dup {
                        schedule(back.clone(), target, data.clone(), d2, in_flight.clone(), forwarded.clone());
                    }
                    schedule(back.clone(), target, data, d, in_flight.clone(), forwarded.clone());
                }
            }
            r = back.recv_from(&mut buf_b) => {
                let Ok((n, from)) = r else { break };
                let Some(c) = client else { continue };
                if from != target || blackhole.load(Ordering::Acquire) {
                    continue;
                }
                let v = down.lock().map(|mut g| g.decide(n, Instant::now())).unwrap_or(Verdict::Drop);
                if let Verdict::Deliver(d, dup) = v {
                    let data = buf_b.get(..n).unwrap_or(&[]).to_vec();
                    if let Some(d2) = dup {
                        schedule(front.clone(), c, data.clone(), d2, in_flight.clone(), forwarded.clone());
                    }
                    schedule(front.clone(), c, data, d, in_flight.clone(), forwarded.clone());
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Transport sarmalayıcısı
// ---------------------------------------------------------------------------------------

/// Alım ucundaki gecikme hattının kapasitesi.
pub const DELAY_LINE_CAPACITY: usize = 64;

#[derive(Clone, Copy)]
struct Delayed {
    due: Instant,
    order: u64,
    len: usize,
    data: [u8; MAX_DATAGRAM_LEN],
}

/// Bozulmuş alım ucu: içteki alıcıdan çeker, karar motorunu uygular, vadesi gelen en erken
/// datagramı verir (gecikme farkları yeniden sıralama üretir).
pub struct ImpairedReceiver {
    inner: Box<dyn DatagramReceiver>,
    imp: Impairment,
    line: Vec<Delayed>,
    order: u64,
    overflow: u64,
}

impl ImpairedReceiver {
    /// Sarmalar.
    pub fn new(inner: Box<dyn DatagramReceiver>, cfg: ImpairConfig, start: Instant) -> Self {
        Self {
            inner,
            imp: Impairment::new(cfg, start),
            line: Vec::with_capacity(DELAY_LINE_CAPACITY),
            order: 0,
            overflow: 0,
        }
    }

    fn push(&mut self, due: Instant, data: &[u8]) {
        if self.line.len() >= DELAY_LINE_CAPACITY {
            self.overflow = self.overflow.saturating_add(1);
            return;
        }
        let mut d = Delayed {
            due,
            order: self.order,
            len: data.len(),
            data: [0; MAX_DATAGRAM_LEN],
        };
        if let Some(dst) = d.data.get_mut(..data.len()) {
            dst.copy_from_slice(data);
        }
        self.order = self.order.wrapping_add(1);
        self.line.push(d);
    }
}

impl DatagramReceiver for ImpairedReceiver {
    fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
        let now = Instant::now();
        let mut tmp = [0u8; MAX_DATAGRAM_LEN];
        while let Some(n) = self.inner.try_recv(&mut tmp) {
            let data = tmp.get(..n).unwrap_or(&[]);
            if let Verdict::Deliver(d, dup) = self.imp.decide(n, now) {
                self.push(now.checked_add(d).unwrap_or(now), data);
                if let Some(d2) = dup {
                    self.push(now.checked_add(d2).unwrap_or(now), data);
                }
            }
        }
        let idx = self
            .line
            .iter()
            .enumerate()
            .filter(|(_, d)| d.due <= now)
            .min_by_key(|(_, d)| (d.due, d.order))
            .map(|(i, _)| i)?;
        let d = self.line.swap_remove(idx);
        out.get_mut(..d.len)?.copy_from_slice(d.data.get(..d.len)?);
        Some(d.len)
    }
}

/// Bozulmuş gönderim ucu: kayıp/kopma (gecikme alım ucunda uygulanır).
pub struct ImpairedSender {
    inner: Box<dyn DatagramSender>,
    imp: Impairment,
}

impl DatagramSender for ImpairedSender {
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
        match self.imp.decide(datagram.len(), Instant::now()) {
            // Ağda kaybolmuş gibi: üretici için "kuyruğa alındı".
            Verdict::Drop => SendOutcome::Queued,
            Verdict::Deliver(..) => self.inner.try_send(datagram),
        }
    }
}

/// `Transport` sarmalayıcısı: datagram uçlarına bozma uygular, gerisini iletir.
pub struct ImpairedTransport<T: Transport> {
    inner: T,
    tx: ImpairConfig,
    rx: ImpairConfig,
    start: Instant,
}

impl<T: Transport> ImpairedTransport<T> {
    /// Sarmalar.
    pub fn new(inner: T, tx: ImpairConfig, rx: ImpairConfig) -> Self {
        Self {
            inner,
            tx,
            rx,
            start: Instant::now(),
        }
    }

    /// İçteki transport.
    pub fn inner(&self) -> &T {
        &self.inner
    }
}

impl<T: Transport> Transport for ImpairedTransport<T> {
    fn take_datagram_channels(&mut self) -> Option<DatagramChannels> {
        let ch = self.inner.take_datagram_channels()?;
        Some(DatagramChannels {
            sender: Box::new(ImpairedSender {
                inner: ch.sender,
                imp: Impairment::new(self.tx, self.start),
            }),
            receiver: Box::new(ImpairedReceiver::new(ch.receiver, self.rx, self.start)),
        })
    }

    fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError> {
        self.inner.send_control(message)
    }

    fn poll_event(&mut self) -> Option<TransportEvent> {
        self.inner.poll_event()
    }

    fn set_event_signal(&mut self, signal: Arc<dyn WakeSignal>) {
        self.inner.set_event_signal(signal);
    }

    fn peer_public_key(&self) -> Option<PublicKey> {
        self.inner.peer_public_key()
    }

    fn path_stats(&self) -> PathStats {
        self.inner.path_stats()
    }

    fn close(&mut self, code: CloseCode) {
        self.inner.close(code);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_for_same_seed() {
        let cfg = ImpairConfig {
            seed: 42,
            loss: 0.1,
            jitter: Duration::from_millis(10),
            duplicate: 0.05,
            reorder: 0.05,
            ..ImpairConfig::default()
        };
        let t0 = Instant::now();
        let mut a = Impairment::new(cfg, t0);
        let mut b = Impairment::new(cfg, t0);
        for i in 0..1000 {
            let now = t0 + Duration::from_millis(i * 20);
            assert_eq!(a.decide(200, now), b.decide(200, now));
        }
        let s = a.stats();
        assert!(s.lost > 50 && s.lost < 150, "{s:?}");
        assert!(s.duplicated > 10, "{s:?}");
    }

    #[test]
    fn outage_warmup_and_rate_limit() {
        let t0 = Instant::now();
        let mut imp = Impairment::new(
            ImpairConfig {
                warmup: Duration::from_millis(100),
                outage: Some((Duration::from_millis(100), Duration::from_millis(200))),
                ..ImpairConfig::default()
            },
            t0,
        );
        assert!(matches!(imp.decide(10, t0), Verdict::Deliver(..)));
        assert!(matches!(
            imp.decide(10, t0 + Duration::from_millis(150)),
            Verdict::Deliver(..)
        ));
        assert_eq!(
            imp.decide(10, t0 + Duration::from_millis(250)),
            Verdict::Drop
        );
        assert!(matches!(
            imp.decide(10, t0 + Duration::from_millis(450)),
            Verdict::Deliver(..)
        ));

        let mut rl = Impairment::new(
            ImpairConfig {
                rate_limit_bytes_per_sec: Some(10_000),
                ..ImpairConfig::default()
            },
            t0,
        );
        // 1000 B/100 ms kapasite; 10 × 200 B'nin ancak 5'i geçer.
        let passed = (0..10)
            .filter(|_| matches!(rl.decide(200, t0), Verdict::Deliver(..)))
            .count();
        assert_eq!(passed, 5);
    }

    #[test]
    fn burst_loss_clusters() {
        let t0 = Instant::now();
        let mut imp = Impairment::new(
            ImpairConfig {
                seed: 7,
                burst: Some(GilbertElliott {
                    p_good_to_bad: 0.01,
                    p_bad_to_good: 0.2,
                    loss_in_bad: 1.0,
                }),
                ..ImpairConfig::default()
            },
            t0,
        );
        let mut runs = Vec::new();
        let mut cur = 0;
        for _ in 0..20_000 {
            if imp.decide(100, t0) == Verdict::Drop {
                cur += 1;
            } else if cur > 0 {
                runs.push(cur);
                cur = 0;
            }
        }
        let mean = runs.iter().sum::<i32>() as f64 / runs.len() as f64;
        assert!(mean > 2.5, "ortalama patlama uzunluğu {mean}");
    }

    struct VecRx(std::collections::VecDeque<Vec<u8>>);
    impl DatagramReceiver for VecRx {
        fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
            let v = self.0.pop_front()?;
            out[..v.len()].copy_from_slice(&v);
            Some(v.len())
        }
    }

    #[test]
    fn impaired_receiver_delays_and_reorders() {
        let mut q = std::collections::VecDeque::new();
        for i in 0..20u8 {
            q.push_back(vec![i]);
        }
        let mut rx = ImpairedReceiver::new(
            Box::new(VecRx(q)),
            ImpairConfig {
                seed: 3,
                delay: Duration::from_millis(5),
                reorder: 0.3,
                reorder_delay: Duration::from_millis(10),
                ..ImpairConfig::default()
            },
            Instant::now(),
        );
        let mut out = [0u8; MAX_DATAGRAM_LEN];
        // Gecikme dolmadan hiçbir şey yok.
        assert_eq!(rx.try_recv(&mut out), None);
        std::thread::sleep(Duration::from_millis(30));
        let mut got = Vec::new();
        while let Some(n) = rx.try_recv(&mut out) {
            assert_eq!(n, 1);
            got.push(out[0]);
        }
        assert_eq!(got.len(), 20);
        let mut sorted = got.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..20).collect::<Vec<u8>>());
        assert_ne!(got, sorted, "yeniden sıralama bekleniyordu");
    }
}
