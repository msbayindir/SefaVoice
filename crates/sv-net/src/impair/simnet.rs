//! Süreç içi sanal UDP ağı ve NAT benzetimi (T010; **yalnız test aracı**, ürün yolunda yok).
//!
//! [`SimNet`] sanal adreslere (`SocketAddr`) bağlı [`SimSocket`]'ler arasında datagram taşır.
//! [`SimSocket`] quinn'in [`quinn::AsyncUdpSocket`]'ini uygular: gerçek [`crate::transport::
//! SvEndpoint`] ([`crate::transport::SvEndpoint::with_abstract_socket`]) bu ağda çalışır; QUIC
//! el sıkışması, yeniden gönderimler ve STUN aynı kod yolundan geçer.
//!
//! **NAT türleri** (RFC 4787 terimleri):
//! - [`NatKind::FullCone`]: uç noktadan bağımsız eşleme, filtre yok.
//! - [`NatKind::PortRestricted`]: uç noktadan bağımsız eşleme, adres+port bağımlı filtre (yalnız
//!   içeriden daha önce paket gönderilmiş uzak adres:port'tan gelen kabul).
//! - [`NatKind::Symmetric`]: adres+port bağımlı eşleme (her hedef için ayrı dış port) ve
//!   adres+port bağımlı filtre.
//!
//! Benzetim tek-thread kilitlidir (test aracı); kayıp yok, gecikme yok (QUIC zamanlayıcıları
//! gerçek saatle çalışır). Kara delik: [`SimNet::set_blackhole`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};

/// NAT türü.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatKind {
    /// Eşleme sabit, filtre yok.
    FullCone,
    /// Eşleme sabit, adres+port bağımlı filtre.
    PortRestricted,
    /// Hedef başına eşleme, adres+port bağımlı filtre.
    Symmetric,
}

/// Bir sokette bekletilen en çok datagram (taşmada yeni datagram atılır).
pub const SIM_INBOX_CAPACITY: usize = 1024;

#[derive(Default)]
struct Inbox {
    queue: VecDeque<(Vec<u8>, SocketAddr)>,
    waker: Option<Waker>,
}

struct Nat {
    public_ip: IpAddr,
    kind: NatKind,
    next_port: u16,
    /// (iç adres, hedef — konide `None`) → dış port.
    out: HashMap<(SocketAddr, Option<SocketAddr>), u16>,
    /// dış port → iç adres.
    back: HashMap<u16, SocketAddr>,
    /// (dış port, uzak adres) izinleri.
    allowed: HashSet<(u16, SocketAddr)>,
}

#[derive(Default)]
struct Net {
    sockets: HashMap<SocketAddr, Arc<Mutex<Inbox>>>,
    /// İç ip → NAT dizini.
    behind: HashMap<IpAddr, usize>,
    nats: Vec<Nat>,
    blackhole: bool,
    delivered: u64,
    dropped: u64,
}

/// Sanal ağ.
#[derive(Clone, Default)]
pub struct SimNet {
    inner: Arc<Mutex<Net>>,
}

impl fmt::Debug for SimNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SimNet")
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SimNet {
    /// Boş ağ.
    pub fn new() -> Self {
        Self::default()
    }

    /// `public_ip` dış adresli bir NAT ekler; `inside` iç ip'leri bu NAT'ın arkasındadır.
    pub fn add_nat(&self, public_ip: IpAddr, kind: NatKind, inside: &[IpAddr]) {
        let mut n = lock(&self.inner);
        let idx = n.nats.len();
        n.nats.push(Nat {
            public_ip,
            kind,
            next_port: 40_000,
            out: HashMap::new(),
            back: HashMap::new(),
            allowed: HashSet::new(),
        });
        for ip in inside {
            n.behind.insert(*ip, idx);
        }
    }

    /// Sanal soket açar.
    pub fn bind(&self, addr: SocketAddr) -> Arc<SimSocket> {
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        lock(&self.inner).sockets.insert(addr, inbox.clone());
        Arc::new(SimSocket {
            net: self.clone(),
            local: addr,
            inbox,
        })
    }

    /// Kara delik: açıkken her datagram atılır.
    pub fn set_blackhole(&self, on: bool) {
        lock(&self.inner).blackhole = on;
    }

    /// (teslim edilen, atılan) datagram sayısı.
    pub fn counts(&self) -> (u64, u64) {
        let n = lock(&self.inner);
        (n.delivered, n.dropped)
    }

    fn route(&self, from: SocketAddr, to: SocketAddr, data: &[u8]) {
        let mut n = lock(&self.inner);
        let Some((src, dst_inbox)) = n.translate(from, to) else {
            n.dropped = n.dropped.saturating_add(1);
            return;
        };
        n.delivered = n.delivered.saturating_add(1);
        drop(n);
        let mut ib = lock(&dst_inbox);
        if ib.queue.len() < SIM_INBOX_CAPACITY {
            ib.queue.push_back((data.to_vec(), src));
        }
        if let Some(w) = ib.waker.take() {
            w.wake();
        }
    }
}

impl Net {
    /// Kaynak çevirisi + hedef çözümü; teslim edilemezse `None`.
    fn translate(
        &mut self,
        from: SocketAddr,
        to: SocketAddr,
    ) -> Option<(SocketAddr, Arc<Mutex<Inbox>>)> {
        if self.blackhole {
            return None;
        }
        // Çıkış: kaynak NAT arkasındaysa dış adrese çevir ve izni kaydet.
        let src = match self.behind.get(&from.ip()).copied() {
            Some(i) => {
                let nat = self.nats.get_mut(i)?;
                let key = match nat.kind {
                    NatKind::Symmetric => (from, Some(to)),
                    _ => (from, None),
                };
                let port = match nat.out.get(&key) {
                    Some(p) => *p,
                    None => {
                        let p = nat.next_port;
                        nat.next_port = nat.next_port.wrapping_add(1);
                        nat.out.insert(key, p);
                        nat.back.insert(p, from);
                        p
                    }
                };
                nat.allowed.insert((port, to));
                SocketAddr::new(nat.public_ip, port)
            }
            None => from,
        };
        // Giriş: hedef bir NAT'ın dış adresiyse iç adrese çevir (filtre).
        let dst = match self.nats.iter().find(|n| n.public_ip == to.ip()) {
            Some(nat) => {
                let inner = *nat.back.get(&to.port())?;
                let ok = match nat.kind {
                    NatKind::FullCone => true,
                    NatKind::PortRestricted | NatKind::Symmetric => {
                        nat.allowed.contains(&(to.port(), src))
                    }
                };
                if !ok {
                    return None;
                }
                inner
            }
            None => to,
        };
        let inbox = self.sockets.get(&dst)?.clone();
        Some((src, inbox))
    }
}

/// Sanal soket.
pub struct SimSocket {
    net: SimNet,
    local: SocketAddr,
    inbox: Arc<Mutex<Inbox>>,
}

impl fmt::Debug for SimSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SimSocket")
    }
}

impl SimSocket {
    /// Ham gönderim (sahte STUN sunucusu vb.).
    pub fn send_to(&self, data: &[u8], to: SocketAddr) {
        self.net.route(self.local, to, data);
    }

    /// Ham alım.
    pub async fn recv_from(&self) -> (Vec<u8>, SocketAddr) {
        std::future::poll_fn(|cx| {
            let mut ib = lock(&self.inbox);
            match ib.queue.pop_front() {
                Some(x) => Poll::Ready(x),
                None => {
                    ib.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

#[derive(Debug)]
struct AlwaysWritable;

impl UdpPoller for AlwaysWritable {
    fn poll_writable(self: Pin<&mut Self>, _cx: &mut Context) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncUdpSocket for SimSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(AlwaysWritable)
    }

    fn try_send(&self, t: &Transmit) -> io::Result<()> {
        match t.segment_size {
            Some(seg) if seg > 0 => {
                for chunk in t.contents.chunks(seg) {
                    self.net.route(self.local, t.destination, chunk);
                }
            }
            _ => self.net.route(self.local, t.destination, t.contents),
        }
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut ib = lock(&self.inbox);
        let mut n = 0usize;
        for (buf, m) in bufs.iter_mut().zip(meta.iter_mut()) {
            let Some((data, from)) = ib.queue.pop_front() else {
                break;
            };
            let len = data.len().min(buf.len());
            if let (Some(d), Some(s)) = (buf.get_mut(..len), data.get(..len)) {
                d.copy_from_slice(s);
            }
            *m = RecvMeta {
                addr: from,
                len,
                stride: len,
                ecn: None,
                dst_ip: None,
            };
            n = n.saturating_add(1);
        }
        if n > 0 {
            return Poll::Ready(Ok(n));
        }
        ib.waker = Some(cx.waker().clone());
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}
