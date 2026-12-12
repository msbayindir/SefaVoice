//! QUIC ile STUN'u aynı UDP soketinde ayıran soket sarmalayıcısı (T010).
//!
//! quinn soketin tek sahibidir; STUN sorgusunun **aynı** soketten çıkması gerekir (NAT
//! eşlemesi QUIC'inkiyle aynı olsun). [`DemuxSocket`] quinn'e soyut soket olarak verilir ve
//! her şeyi iç sokete devreder; tek fark:
//! - **Gönderim:** [`DemuxSocket::send_raw`] STUN isteğini iç soketten yollar.
//! - **Alım:** yalnız bekleyen bir STUN işlemi varken (atomik bayrak; yoksa paket başına ek iş
//!   yok, kilit yok), STUN gibi görünen (ilk iki bit 0 + sihirli çerez) **ve** işlem kimliği
//!   ile kaynak adresi bekleyen sorguyla eşleşen datagram quinn'e verilmez, sorguya iletilir.
//!   QUIC paketleri ilk baytta sabit biti taşır; "grease" ile sabit bit 0 olsa bile çerez ve
//!   96 bit işlem kimliği eşleşmesi gerekir.
//!
//! Bu yol ses sıcak yolu değildir (ağ çalışma zamanının G/Ç görevidir); yine de STUN kapalıyken
//! yalnız bir atomik okuma eklenir.

use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};

use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use tokio::sync::oneshot;

use crate::discovery::stun::{
    MAX_STUN_MESSAGE_LEN, TransactionId, looks_like_stun, transaction_id,
};

/// Ayrılan STUN yanıtı (sabit tampon).
pub(crate) struct StunReply {
    pub(crate) buf: [u8; MAX_STUN_MESSAGE_LEN],
    pub(crate) len: usize,
}

struct Waiter {
    txid: TransactionId,
    server: SocketAddr,
    tx: Option<oneshot::Sender<StunReply>>,
}

/// QUIC + STUN ayırıcı soket.
pub struct DemuxSocket {
    inner: Arc<dyn AsyncUdpSocket>,
    pending: AtomicBool,
    waiter: Mutex<Option<Waiter>>,
    diverted: AtomicU64,
    sent_raw: AtomicU64,
}

impl fmt::Debug for DemuxSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DemuxSocket")
            .field("diverted", &self.diverted.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl DemuxSocket {
    /// Sarar.
    pub fn new(inner: Arc<dyn AsyncUdpSocket>) -> Self {
        Self {
            inner,
            pending: AtomicBool::new(false),
            waiter: Mutex::new(None),
            diverted: AtomicU64::new(0),
            sent_raw: AtomicU64::new(0),
        }
    }

    /// QUIC dışı gönderilen datagram sayısı (STUN istekleri; tanılama/test).
    pub fn raw_sent(&self) -> u64 {
        self.sent_raw.load(Ordering::Relaxed)
    }

    /// QUIC'ten ayrılıp STUN sorgusuna verilen datagram sayısı.
    pub fn diverted(&self) -> u64 {
        self.diverted.load(Ordering::Relaxed)
    }

    /// Bekleyen STUN işlemini kaydeder (öncekinin yerini alır).
    pub(crate) fn register(
        &self,
        txid: TransactionId,
        server: SocketAddr,
    ) -> oneshot::Receiver<StunReply> {
        let (tx, rx) = oneshot::channel();
        *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = Some(Waiter {
            txid,
            server,
            tx: Some(tx),
        });
        self.pending.store(true, Ordering::Release);
        rx
    }

    /// Bekleyen işlemi bırakır.
    pub(crate) fn unregister(&self) {
        self.pending.store(false, Ordering::Release);
        *self.waiter.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Ham datagram gönderir (STUN isteği). Soket meşgulse `WouldBlock` döner.
    pub(crate) fn send_raw(&self, dest: SocketAddr, data: &[u8]) -> io::Result<()> {
        let t = Transmit {
            destination: dest,
            ecn: None,
            contents: data,
            segment_size: None,
            src_ip: None,
        };
        self.inner.try_send(&t)?;
        self.sent_raw.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Bekleyen sorguya aitse datagramı alır (`true`).
    fn try_divert(&self, data: &[u8], from: SocketAddr) -> bool {
        if !looks_like_stun(data) || data.len() > MAX_STUN_MESSAGE_LEN {
            return false;
        }
        let Some(id) = transaction_id(data) else {
            return false;
        };
        let mut g = self.waiter.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(w) = g.as_mut() else {
            return false;
        };
        if w.txid != id || w.server != from {
            return false;
        }
        let mut reply = StunReply {
            buf: [0u8; MAX_STUN_MESSAGE_LEN],
            len: data.len(),
        };
        if let Some(dst) = reply.buf.get_mut(..data.len()) {
            dst.copy_from_slice(data);
        }
        if let Some(tx) = w.tx.take() {
            let _ = tx.send(reply);
        }
        self.diverted.fetch_add(1, Ordering::Relaxed);
        true
    }
}

impl AsyncUdpSocket for DemuxSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.inner.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        self.inner.try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        loop {
            let n = match self.inner.poll_recv(cx, bufs, meta) {
                Poll::Ready(Ok(n)) => n,
                other => return other,
            };
            if !self.pending.load(Ordering::Acquire) {
                return Poll::Ready(Ok(n));
            }
            let mut kept = 0usize;
            for i in 0..n {
                let Some(m) = meta.get(i).copied() else {
                    break;
                };
                let divert = bufs
                    .get(i)
                    .and_then(|b| b.get(..m.len))
                    .is_some_and(|d| m.stride >= m.len && self.try_divert(d, m.addr));
                if divert {
                    continue;
                }
                if kept != i {
                    // Sonraki girdiyi boşalan yere taşı (iki ayrı tampon).
                    let (head, tail) = bufs.split_at_mut(i);
                    if let (Some(dst), Some(src)) = (head.get_mut(kept), tail.first())
                        && let (Some(d), Some(s)) = (dst.get_mut(..m.len), src.get(..m.len))
                    {
                        d.copy_from_slice(s);
                    }
                    if let Some(slot) = meta.get_mut(kept) {
                        *slot = m;
                    }
                }
                kept = kept.saturating_add(1);
            }
            if kept > 0 {
                return Poll::Ready(Ok(kept));
            }
            // Hepsi STUN'du: yeniden yokla (iç soket boşsa `Pending` + uyandırıcı kaydı).
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}
