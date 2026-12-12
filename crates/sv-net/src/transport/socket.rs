//! QUIC ile STUN'u aynı UDP soketinde ayıran soket sarmalayıcısı (T010).
//!
//! quinn soketin tek sahibidir; STUN sorgusunun **aynı** soketten çıkması gerekir (NAT
//! eşlemesi QUIC'inkiyle aynı olsun). [`DemuxSocket`] quinn'e soyut soket olarak verilir ve
//! her şeyi iç sokete devreder; tek fark:
//! - **Gönderim:** [`DemuxSocket::send_raw`] STUN isteğini iç soketten yollar.
//! - **Alım:** yalnız bekleyen bir STUN işlemi varken (atomik bayrak; yoksa paket başına ek iş
//!   yok, kilit yok), STUN gibi görünen (ilk iki bit 0 + sihirli çerez) **ve** işlem kimliği
//!   ile kaynak adresi bekleyen sorguyla eşleşen datagram quinn'e verilmez, sorguya iletilir.
//!   İşlem kimliğinin ilk 8 baytı atomik olarak da tutulur: eşleşmeyen datagram kilide hiç
//!   dokunmadan elenir. Eşleşen tek datagram için kilit **beklemeden** (`try_lock`) alınır;
//!   kilit o an kayıt/silme ile tutuluyorsa datagram quinn'e bırakılır (QUIC olmadığı için
//!   atılır) ve STUN sorgusu yeniden gönderimle telafi eder (T010 inceleme DÜŞÜK-1).
//! - **Kayıt:** aynı anda tek bekleyen işlem vardır; yeni kayıt öncekinin yerini alır (önceki
//!   sorgu `StunFailed` ile biter) ve her sorgu yalnız **kendi** kaydını siler (DÜŞÜK-2).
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
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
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
    /// Bekleyen işlem kimliğinin ilk 8 baytı (kilitsiz ön eleme).
    pending_tag: AtomicU64,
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
            pending_tag: AtomicU64::new(0),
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

    /// Bekleyen STUN işlemini kaydeder (öncekinin yerini alır; önceki sorgunun alıcısı
    /// kapanır ve o sorgu `StunFailed` ile biter).
    pub(crate) fn register(
        &self,
        txid: TransactionId,
        server: SocketAddr,
    ) -> oneshot::Receiver<StunReply> {
        let (tx, rx) = oneshot::channel();
        let mut g = self.waiter.lock().unwrap_or_else(PoisonError::into_inner);
        *g = Some(Waiter {
            txid,
            server,
            tx: Some(tx),
        });
        self.pending_tag.store(txid_tag(&txid), Ordering::Release);
        self.pending.store(true, Ordering::Release);
        drop(g);
        rx
    }

    /// Bekleyen işlemi bırakır — yalnız kayıt hâlâ `txid`'ye aitse (eşzamanlı ikinci sorgu
    /// kendi kaydını korur).
    pub(crate) fn unregister(&self, txid: &TransactionId) {
        let mut g = self.waiter.lock().unwrap_or_else(PoisonError::into_inner);
        if g.as_ref().is_some_and(|w| w.txid == *txid) {
            *g = None;
            self.pending.store(false, Ordering::Release);
        }
    }

    /// Şu an kayıtlı işlem kimliği (yalnız testler).
    #[cfg(test)]
    fn registered(&self) -> Option<TransactionId> {
        self.waiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|w| w.txid)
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
        // Kilitsiz ön eleme: başka bir işlemin (ya da rastgele) datagramı kilide dokunmaz.
        if txid_tag(&id) != self.pending_tag.load(Ordering::Acquire) {
            return false;
        }
        // Bekletmeyen kilit: tutuluyorsa (kayıt/silme anı) datagram bırakılır.
        let mut g = match self.waiter.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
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

/// İşlem kimliğinin ilk 8 baytı (ön eleme etiketi).
fn txid_tag(id: &TransactionId) -> u64 {
    let mut b = [0u8; 8];
    for (d, s) in b.iter_mut().zip(id.iter()) {
        *d = *s;
    }
    u64::from_be_bytes(b)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::discovery::stun::encode_binding_success;
    use crate::impair::simnet::SimNet;

    fn demux() -> DemuxSocket {
        let net = SimNet::new();
        DemuxSocket::new(net.bind("10.0.0.1:5000".parse().unwrap()))
    }

    /// DÜŞÜK-2: ikinci sorgu kaydı birincinin yerini alır; birincinin silmesi ikincinin
    /// kaydını **silmez**, ikincinin silmesi siler.
    #[test]
    fn unregister_only_removes_own_transaction() {
        let d = demux();
        let server: SocketAddr = "192.0.2.1:3478".parse().unwrap();
        let (a, b) = ([1u8; 12], [2u8; 12]);
        let mut rx_a = d.register(a, server);
        let _rx_b = d.register(b, server);
        // Birincinin alıcısı kapandı (sorgusu `StunFailed` ile biter).
        assert!(rx_a.try_recv().is_err());
        d.unregister(&a);
        assert_eq!(d.registered(), Some(b));
        assert!(d.pending.load(Ordering::Acquire));
        d.unregister(&b);
        assert_eq!(d.registered(), None);
        assert!(!d.pending.load(Ordering::Acquire));
    }

    /// DÜŞÜK-1: eşleşen yanıt ayrılır; kilit tutuluyken alım yolu beklemez (datagram
    /// bırakılır); başka işlem kimliği kilide dokunmadan elenir.
    #[test]
    fn divert_never_blocks_on_the_waiter_lock() {
        let d = demux();
        let server: SocketAddr = "192.0.2.1:3478".parse().unwrap();
        let txid = [7u8; 12];
        let mut rx = d.register(txid, server);
        let mut buf = [0u8; MAX_STUN_MESSAGE_LEN];
        let n = encode_binding_success(&txid, "203.0.113.9:4000".parse().unwrap(), &[], &mut buf)
            .unwrap();
        let mut other = [0u8; MAX_STUN_MESSAGE_LEN];
        let m = encode_binding_success(&[8u8; 12], server, &[], &mut other).unwrap();
        {
            // Kilit başka thread'deymiş gibi tutulurken: eşleşen datagram bile beklemeden
            // bırakılır.
            let _g = d.waiter.lock().unwrap();
            assert!(!d.try_divert(&buf[..n], server));
            assert!(!d.try_divert(&other[..m], server));
        }
        assert!(!d.try_divert(&other[..m], server), "başka işlem");
        assert!(
            !d.try_divert(&buf[..n], "192.0.2.2:3478".parse().unwrap()),
            "başka kaynak"
        );
        assert!(d.try_divert(&buf[..n], server));
        assert_eq!(rx.try_recv().unwrap().len, n);
        assert_eq!(d.diverted(), 1);
    }
}
