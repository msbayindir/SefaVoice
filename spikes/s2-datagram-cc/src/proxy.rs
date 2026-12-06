//! Surec ici UDP bozma vekili (yalnizca 127.0.0.1). A <-> [front|back] <-> B.
//! Yon basina: sabit tek yon gecikme, tohumlu kayip (Bernoulli veya
//! Gilbert-Elliott patlama), istege bagli 2 s takilma (at/tut). Hassas zamanlama
//! icin std thread + std::thread::sleep kullanilir (Windows'ta yuksek
//! cozunurluklu bekleme zamanlayicisi). Paket icerigi cozulmez; yalnizca QUIC
//! baslik bicimi (uzun/kisa, CID uzunluklari) ve boyut okunur.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Clone, Copy, Debug)]
pub enum Loss {
    None,
    Bernoulli(f64),
    /// Gilbert-Elliott: iyi->kotu p_gb, kotu->iyi p_bg; kotu durumda tum paketler kaybolur.
    Burst {
        p_gb: f64,
        p_bg: f64,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum StallMode {
    Drop,
    Hold,
}

#[derive(Clone, Copy, Debug)]
pub struct Stall {
    pub at: Duration,
    pub dur: Duration,
    pub mode: StallMode,
}

#[derive(Clone, Copy, Debug)]
pub struct Impair {
    pub one_way: Duration,
    pub loss: Loss,
    pub stall: Option<Stall>,
}

#[derive(Default)]
pub struct DirStats {
    pub rx: AtomicU64,
    pub rx_active: AtomicU64,
    pub dropped_loss: AtomicU64,
    pub dropped_stall: AtomicU64,
    pub held: AtomicU64,
    pub fwd: AtomicU64,
    /// Etkinlestirmeden sonra kisa baslikli (1-RTT) paket boyutlari.
    pub short_sizes: Mutex<BTreeMap<usize, u64>>,
    /// Uzun baslikli paketlerde (DCID uzunlugu, SCID uzunlugu).
    pub long_cids: Mutex<BTreeSet<(u8, u8)>>,
}

impl DirStats {
    pub fn modal_short_size(&self) -> Option<(usize, u64)> {
        lock(&self.short_sizes)
            .iter()
            .max_by_key(|(_, c)| **c)
            .map(|(s, c)| (*s, *c))
    }

    pub fn top_sizes(&self, k: usize) -> Vec<(usize, u64)> {
        let mut v: Vec<(usize, u64)> = lock(&self.short_sizes)
            .iter()
            .map(|(s, c)| (*s, *c))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.truncate(k);
        v
    }

    pub fn cids(&self) -> Vec<(u8, u8)> {
        lock(&self.long_cids).iter().copied().collect()
    }
}

struct Shared {
    active_at: Mutex<Option<Instant>>,
    stop: AtomicBool,
}

enum Target {
    Fixed(SocketAddr),
    Learned(Arc<Mutex<Option<SocketAddr>>>),
}

pub struct Proxy {
    pub front: SocketAddr,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    pub a2b: Arc<DirStats>,
    pub b2a: Arc<DirStats>,
}

type Pkt = (Instant, Vec<u8>);

impl Proxy {
    pub fn start(b_addr: SocketAddr, imp: Impair, seed: u64) -> std::io::Result<Proxy> {
        let front = UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let back = UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        front.set_read_timeout(Some(Duration::from_millis(50)))?;
        back.set_read_timeout(Some(Duration::from_millis(50)))?;
        let front_addr = front.local_addr()?;
        let shared = Arc::new(Shared {
            active_at: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        let a_addr: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let a2b = Arc::new(DirStats::default());
        let b2a = Arc::new(DirStats::default());
        let mut threads = Vec::new();

        let (tx1, rx1) = mpsc::channel::<Pkt>();
        {
            let sock = front.try_clone()?;
            let shared = shared.clone();
            let st = a2b.clone();
            let learn = a_addr.clone();
            threads.push(std::thread::spawn(move || {
                recv_loop(sock, Some(learn), tx1, imp, seed ^ 0xA2B0, shared, st)
            }));
        }
        {
            let sock = back.try_clone()?;
            let shared = shared.clone();
            let st = a2b.clone();
            threads.push(std::thread::spawn(move || {
                send_loop(sock, Target::Fixed(b_addr), rx1, shared, st)
            }));
        }
        let (tx2, rx2) = mpsc::channel::<Pkt>();
        {
            let sock = back;
            let shared = shared.clone();
            let st = b2a.clone();
            threads.push(std::thread::spawn(move || {
                recv_loop(sock, None, tx2, imp, seed ^ 0xB2A0, shared, st)
            }));
        }
        {
            let sock = front;
            let shared = shared.clone();
            let st = b2a.clone();
            threads.push(std::thread::spawn(move || {
                send_loop(sock, Target::Learned(a_addr), rx2, shared, st)
            }));
        }
        Ok(Proxy {
            front: front_addr,
            shared,
            threads,
            a2b,
            b2a,
        })
    }

    /// Kayip ve takilma yalnizca etkinlestirmeden sonra uygulanir (gecikme her zaman).
    pub fn activate(&self) -> Instant {
        let now = Instant::now();
        *lock(&self.shared.active_at) = Some(now);
        now
    }

    pub fn stop(self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for t in self.threads {
            let _ = t.join();
        }
    }
}

fn record_header(p: &[u8], st: &DirStats, active: bool) {
    if p.is_empty() {
        return;
    }
    if p[0] & 0x80 != 0 {
        // Uzun baslik: [0]=bayrak, [1..5]=surum, [5]=DCID uzunlugu, DCID, SCID uzunlugu
        if p.len() > 6 {
            let dl = p[5] as usize;
            if p.len() > 6 + dl {
                let sl = p[6 + dl];
                lock(&st.long_cids).insert((p[5], sl));
            }
        }
    } else if active {
        *lock(&st.short_sizes).entry(p.len()).or_insert(0) += 1;
    }
}

fn recv_loop(
    sock: UdpSocket,
    learn: Option<Arc<Mutex<Option<SocketAddr>>>>,
    tx: mpsc::Sender<Pkt>,
    imp: Impair,
    seed: u64,
    shared: Arc<Shared>,
    st: Arc<DirStats>,
) {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut bad = false;
    let mut buf = vec![0u8; 65_536];
    while !shared.stop.load(Ordering::SeqCst) {
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(x) => x,
            Err(_) => continue, // zaman asimi / WSAECONNRESET
        };
        if let Some(l) = &learn {
            let mut g = lock(l);
            if g.is_none() {
                *g = Some(from);
            }
        }
        let now = Instant::now();
        st.rx.fetch_add(1, Ordering::Relaxed);
        let active = *lock(&shared.active_at);
        let pkt = buf[..n].to_vec();
        record_header(&pkt, &st, active.is_some());
        let mut deliver = now + imp.one_way;
        if let Some(t0) = active {
            st.rx_active.fetch_add(1, Ordering::Relaxed);
            if let Some(s) = imp.stall {
                let s_start = t0 + s.at;
                let s_end = s_start + s.dur;
                if now >= s_start && now < s_end {
                    match s.mode {
                        StallMode::Drop => {
                            st.dropped_stall.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        StallMode::Hold => {
                            st.held.fetch_add(1, Ordering::Relaxed);
                            deliver = s_end + imp.one_way;
                        }
                    }
                }
            }
            let drop = match imp.loss {
                Loss::None => false,
                Loss::Bernoulli(p) => rng.gen_bool(p),
                Loss::Burst { p_gb, p_bg } => {
                    if bad {
                        if rng.gen_bool(p_bg) {
                            bad = false;
                        }
                    } else if rng.gen_bool(p_gb) {
                        bad = true;
                    }
                    bad
                }
            };
            if drop {
                st.dropped_loss.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        }
        if tx.send((deliver, pkt)).is_err() {
            break;
        }
    }
}

fn send_loop(
    sock: UdpSocket,
    target: Target,
    rx: mpsc::Receiver<Pkt>,
    shared: Arc<Shared>,
    st: Arc<DirStats>,
) {
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let (at, pkt) = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(x) => x,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let now = Instant::now();
        if at > now {
            std::thread::sleep(at - now);
        }
        let dst = match &target {
            Target::Fixed(a) => Some(*a),
            Target::Learned(l) => *lock(l),
        };
        if let Some(d) = dst {
            if sock.send_to(&pkt, d).is_ok() {
                st.fwd.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_with_delay_and_loss_counts() {
        let b = UdpSocket::bind("127.0.0.1:0").expect("b");
        b.set_read_timeout(Some(Duration::from_millis(500)))
            .expect("t");
        let imp = Impair {
            one_way: Duration::from_millis(30),
            loss: Loss::Bernoulli(0.5),
            stall: None,
        };
        let p = Proxy::start(b.local_addr().expect("a"), imp, 1).expect("proxy");
        let a = UdpSocket::bind("127.0.0.1:0").expect("a");
        p.activate();
        let t = Instant::now();
        for _ in 0..200 {
            a.send_to(&[0x40, 1, 2, 3], p.front).expect("send");
        }
        let mut got = 0;
        let mut buf = [0u8; 16];
        let mut first = None;
        while let Ok((n, _)) = b.recv_from(&mut buf) {
            if first.is_none() {
                first = Some(t.elapsed());
            }
            assert_eq!(n, 4);
            got += 1;
        }
        let dropped = p.a2b.dropped_loss.load(Ordering::Relaxed);
        assert_eq!(got + dropped, 200);
        assert!(got > 50 && got < 150, "got={got}");
        assert!(first.expect("first") >= Duration::from_millis(29));
        p.stop();
    }
}
