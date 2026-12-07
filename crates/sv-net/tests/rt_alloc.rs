//! Sıcak yol ölçümü: pipeline (RT) thread'inin gördüğü `DatagramSender::try_send` ve
//! `DatagramReceiver::try_recv` çağrıları **sıfır allocation** yapar (yalnızca o thread'de
//! sayılır). Pompa thread'i (`Bytes` + quinn) ve tokio RX görevi ölçüme dahil değildir.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::*;
use sv_core::net::datagram::{AudioFlags, MAX_DATAGRAM_LEN, encode_audio};
use sv_core::net::transport::{SendOutcome, Transport};

struct PerThread;

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}
static TRACKED_ALLOCS: AtomicU64 = AtomicU64::new(0);

// SAFETY: `System`'e devreder; yalnızca izlenen thread'de atomik sayaç artırılır.
unsafe impl GlobalAlloc for PerThread {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACK.try_with(Cell::get).unwrap_or(false) {
            TRACKED_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: Çağıranın sözleşmesi aynen aktarılır.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` bu ayırıcıdan aynı `layout` ile alınmıştır.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        if TRACK.try_with(Cell::get).unwrap_or(false) {
            TRACKED_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: Çağıranın sözleşmesi aynen aktarılır.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: PerThread = PerThread;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt_side_send_and_recv_do_not_allocate() {
    let mut p = pinned_pair().await;
    p.ta.set_media_enabled(true);
    p.tb.set_media_enabled(true);
    let mut ca = p.ta.take_datagram_channels().unwrap();
    let mut cb = p.tb.take_datagram_channels().unwrap();
    let wake = p.ta.tx_wake_signal().unwrap();
    const N: u16 = 500;
    let rt = std::thread::spawn(move || {
        let mut tx_buf = [0u8; MAX_DATAGRAM_LEN];
        let mut rx_buf = [0u8; MAX_DATAGRAM_LEN];
        let payload = [0x42u8; 80];
        let mut received = 0u32;
        let mut queued = 0u32;
        // Isınma (ilk dokunuşlar) ölçüm dışı.
        let n = encode_audio(AudioFlags::empty(), 0, 0, &payload, &mut tx_buf).unwrap();
        let _ = ca.sender.try_send(&tx_buf[..n]);
        std::thread::sleep(Duration::from_millis(20));
        let _ = cb.receiver.try_recv(&mut rx_buf);
        TRACK.with(|t| t.set(true));
        for i in 1..=N {
            let n = encode_audio(
                AudioFlags::empty(),
                i,
                u32::from(i) * 960,
                &payload,
                &mut tx_buf,
            )
            .unwrap();
            if ca.sender.try_send(&tx_buf[..n]) == SendOutcome::Queued {
                queued += 1;
            }
            wake.wake();
            // 2 ms aralık (gerçek 20 ms'den sık): alıcıyı aynı thread'de boşalt.
            let t0 = std::time::Instant::now();
            while t0.elapsed() < Duration::from_millis(2) {
                while cb.receiver.try_recv(&mut rx_buf).is_some() {
                    received += 1;
                }
                std::hint::spin_loop();
            }
        }
        TRACK.with(|t| t.set(false));
        (queued, received, ca, cb)
    });
    let (queued, received, _ca, _cb) = tokio::task::spawn_blocking(move || rt.join().unwrap())
        .await
        .unwrap();
    let allocs = TRACKED_ALLOCS.load(Ordering::Relaxed);
    eprintln!(
        "RT_ALLOC: {N} try_send ({queued} kuyruğa) + {received} try_recv + {N} wake → \
         RT thread allocation = {allocs}"
    );
    assert!(received > 0);
    assert_eq!(allocs, 0, "RT tarafında allocation var");
}
