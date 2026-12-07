//! Ses datagram yolu: TX kuyruğunda en eskiyi atma (T001-Y1), kopma sırasında eski sesin
//! sonradan teslim edilmemesi, bozulmuş yolda uçtan uca akış, çapraz bağlantıda bacak
//! seçimi (N7, ADR-002 Ek A). Yalnızca loopback.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::*;
use sv_core::net::CloseCode;
use sv_core::net::control::ControlMessage;
use sv_core::net::datagram::{DatagramHeader, MAX_DATAGRAM_LEN};
use sv_core::net::transport::{SendOutcome, Transport, TransportEvent};
use sv_net::impair::{GilbertElliott, ImpairConfig, ImpairProxy};
use sv_net::punch::{LegInfo, select_leg, sends_keep_leg};
use sv_net::transport::{QuicTransport, SvEndpoint, TxQueuePolicy};

const T5: Duration = Duration::from_secs(5);

fn header(d: &[u8]) -> DatagramHeader {
    DatagramHeader::decode(d).unwrap()
}

/// Kuyruğa hızla 8 datagram: tüketici bir uyanışta hepsini görürse hedef derinlik (3) dışında
/// kalan **en eski** 5'i atar. Pompa zamanlaması test edilemediğinden değişmezler her
/// denemede, "tek uyanışta 8" durumu en az bir denemede doğrulanır.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tx_queue_drops_oldest_by_depth() {
    let mut p = pinned_pair().await;
    p.ta.set_media_enabled(true);
    p.tb.set_media_enabled(true);
    let mut ca = p.ta.take_datagram_channels().unwrap();
    let mut cb = p.tb.take_datagram_channels().unwrap();
    let policy = TxQueuePolicy::default();
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    let mut full_batch_seen = false;
    let mut seq: u16 = 0;
    for trial in 0..30 {
        let dropped0 = p.ta.counters().tx_queue_dropped.load(Ordering::Relaxed);
        let given0 = p.ta.counters().tx_given.load(Ordering::Relaxed);
        let first = seq;
        for _ in 0..policy.capacity {
            let d = audio(seq, u32::from(seq) * 960, 5, 60);
            assert_eq!(ca.sender.try_send(&d), SendOutcome::Queued);
            seq = seq.wrapping_add(1);
        }
        let n = u64::try_from(policy.capacity).unwrap();
        assert!(
            wait_until(T5, || {
                let c = p.ta.counters();
                c.tx_queue_dropped.load(Ordering::Relaxed) - dropped0
                    + c.tx_given.load(Ordering::Relaxed)
                    - given0
                    == n
            })
            .await
        );
        let given = p.ta.counters().tx_given.load(Ordering::Relaxed) - given0;
        let mut got = Vec::new();
        assert!(
            wait_until(T5, || {
                while let Some(len) = cb.receiver.try_recv(&mut buf) {
                    got.push(header(&buf[..len]).seq);
                }
                got.len() as u64 == given
            })
            .await,
            "deneme {trial}: loopback'te kayıp beklenmez"
        );
        // Değişmezler: artan sıra, en yeni daima teslim.
        assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?}");
        assert_eq!(*got.last().unwrap(), seq.wrapping_sub(1));
        if given == u64::try_from(policy.target_depth).unwrap() {
            // Tek uyanış: yalnızca en yeni 3.
            let newest: Vec<u16> = (seq - 3..seq).collect();
            if got == newest {
                full_batch_seen = true;
            }
        }
        let _ = first;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(full_batch_seen, "tek uyanışta 8 datagram hiç görülmedi");
}

/// Yaşa göre atma: aynı uyanıştaki 100 ms eski datagram (derinlik sınırı içinde olsa da) atılır.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tx_queue_drops_stale_by_age() {
    let mut p = pinned_pair().await;
    p.ta.set_media_enabled(true);
    p.tb.set_media_enabled(true);
    let mut ca = p.ta.take_datagram_channels().unwrap();
    let mut cb = p.tb.take_datagram_channels().unwrap();
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    let mut seen_age_drop = false;
    for trial in 0..30u16 {
        let base = u32::from(trial) * 48_000;
        let d0 = p.ta.counters().tx_queue_dropped.load(Ordering::Relaxed);
        // 2 datagram: ilki 100 ms (4800 örnek) eski.
        ca.sender.try_send(&audio(trial * 2, base, 1, 40));
        ca.sender
            .try_send(&audio(trial * 2 + 1, base + 4800, 2, 40));
        let mut got = Vec::new();
        assert!(
            wait_until(T5, || {
                while let Some(len) = cb.receiver.try_recv(&mut buf) {
                    got.push(header(&buf[..len]).seq);
                }
                got.contains(&(trial * 2 + 1))
            })
            .await
        );
        let dropped = p.ta.counters().tx_queue_dropped.load(Ordering::Relaxed) - d0;
        if dropped == 1 {
            assert_eq!(got, vec![trial * 2 + 1]);
            seen_age_drop = true;
        } else {
            // Pompa iki datagramı ayrı uyanışlarda gördü: ikisi de gider.
            assert_eq!(dropped, 0);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen_age_drop, "yaşla atma hiç gözlenmedi");
}

async fn pinned_pair_via(
    proxy_up: ImpairConfig,
    proxy_down: ImpairConfig,
) -> (PinnedPair, ImpairProxy) {
    let a = endpoint(ident());
    let b = endpoint(ident());
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let proxy = ImpairProxy::start(lo(), b.local_addr().unwrap(), proxy_up, proxy_down)
        .await
        .unwrap();
    let (ta, acc) = tokio::join!(a.dial_pinned(proxy.front_addr(), b.public_key()), async {
        tokio::time::timeout(T5, b.accept()).await
    });
    let ta = ta.unwrap();
    let tb = acc.unwrap().unwrap().transport;
    (PinnedPair { a, b, ta, tb }, proxy)
}

/// 1 s kopma: kopma sırasında üretilen ses, yol geri gelince **teslim edilmez** (bayat ses
/// biriktirilmez; quinn gönderim tamponu ≤ 4 frame, datagramlar yeniden gönderilmez).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outage_does_not_deliver_stale_audio() {
    let up = ImpairConfig {
        seed: 7,
        warmup: Duration::from_millis(500),
        outage: Some((Duration::from_millis(500), Duration::from_millis(1000))),
        ..ImpairConfig::default()
    };
    let (mut p, proxy) = pinned_pair_via(up, ImpairConfig::default()).await;
    p.ta.set_media_enabled(true);
    p.tb.set_media_enabled(true);
    let mut ca = p.ta.take_datagram_channels().unwrap();
    let mut cb = p.tb.take_datagram_channels().unwrap();
    let wake = p.ta.tx_wake_signal().unwrap();
    // Gönderim zamanını zaman damgasına göm: ts = gönderimden bu yana 48 kHz örnek.
    let start = Instant::now();
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    let mut recv: Vec<(u32, Instant)> = Vec::new();
    let mut seq = 0u16;
    // Vekil başlangıcı ~ uç nokta kurulumundan önce; kopma penceresi gönderim saatine göre
    // vekil sayaçlarıyla doğrulanır.
    while start.elapsed() < Duration::from_millis(3500) {
        let ts = u32::try_from(start.elapsed().as_micros() * 48 / 1000).unwrap();
        ca.sender.try_send(&audio(seq, ts, 3, 120));
        wake.wake();
        seq = seq.wrapping_add(1);
        while let Some(len) = cb.receiver.try_recv(&mut buf) {
            recv.push((header(&buf[..len]).timestamp, Instant::now()));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let st = proxy.up_stats();
    assert!(st.outage_dropped > 20, "{st:?}");
    // Her teslim edilen datagramın yaşı (alış anı − gönderim anı) küçük olmalı: kopma
    // sırasında üretilenler sonradan gelmez.
    let mut max_age = Duration::ZERO;
    for (ts, at) in &recv {
        let sent = start + Duration::from_micros(u64::from(*ts) * 1000 / 48);
        max_age = max_age.max(at.saturating_duration_since(sent));
    }
    let gap = recv
        .windows(2)
        .map(|w| w[1].0.wrapping_sub(w[0].0))
        .max()
        .unwrap();
    eprintln!(
        "OUTAGE gönderilen={seq} alınan={} vekil={st:?} en_büyük_yaş={max_age:?} \
         en_büyük_ts_boşluğu={} ms tx_given={} tx_send_error={} path={:?}",
        recv.len(),
        gap / 48,
        p.ta.counters().tx_given.load(Ordering::Relaxed),
        p.ta.counters().tx_send_error.load(Ordering::Relaxed),
        p.ta.path_stats()
    );
    assert!(
        max_age < Duration::from_millis(150),
        "bayat ses teslim edildi: {max_age:?}"
    );
    assert!(gap / 48 >= 900, "kopma boşluğu görülmeli");
    // Bağlantı kopmadan sürer.
    assert!(p.tb.poll_event().is_none());
}

/// Sabit tohumlu bozma (kayıp + patlama + jitter + yeniden sıralama + çoğaltma) altında
/// uçtan uca akış; kontrol stream'i sırayla ve eksiksiz teslim edilir.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn impaired_end_to_end() {
    let cfg = |seed| ImpairConfig {
        seed,
        loss: 0.03,
        burst: Some(GilbertElliott {
            p_good_to_bad: 0.01,
            p_bad_to_good: 0.3,
            loss_in_bad: 0.5,
        }),
        delay: Duration::from_millis(10),
        jitter: Duration::from_millis(20),
        reorder: 0.02,
        duplicate: 0.01,
        warmup: Duration::from_millis(300),
        ..ImpairConfig::default()
    };
    let (mut p, proxy) = pinned_pair_via(cfg(11), cfg(12)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    p.ta.set_media_enabled(true);
    p.tb.set_media_enabled(true);
    let mut ca = p.ta.take_datagram_channels().unwrap();
    let mut cb = p.tb.take_datagram_channels().unwrap();
    let wake = p.ta.tx_wake_signal().unwrap();
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    let n: u16 = 400;
    let mut got = std::collections::BTreeSet::new();
    let mut dups = 0u32;
    for i in 0..n {
        ca.sender.try_send(&audio(i, u32::from(i) * 960, 9, 80));
        wake.wake();
        if i % 20 == 0 {
            p.ta.send_control(&ControlMessage::BitrateHint {
                max_bitrate_bps: 24_000 + u32::from(i),
            })
            .unwrap();
        }
        while let Some(len) = cb.receiver.try_recv(&mut buf) {
            if !got.insert(header(&buf[..len]).seq) {
                dups += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Some(len) = cb.receiver.try_recv(&mut buf) {
        if !got.insert(header(&buf[..len]).seq) {
            dups += 1;
        }
    }
    let mut hints = Vec::new();
    while let Some(ev) = next_event(&mut p.tb, Duration::from_millis(500)).await {
        if let TransportEvent::Control(ControlMessage::BitrateHint { max_bitrate_bps }) = ev {
            hints.push(max_bitrate_bps);
        }
    }
    let up = proxy.up_stats();
    let ratio = got.len() as f64 / f64::from(n);
    eprintln!(
        "IMPAIRED gönderilen={n} benzersiz_alınan={} oran={ratio:.3} yinelenen={dups} \
         vekil_up={up:?} rx_delivered={} rx_dropped={} tx_given={}",
        got.len(),
        p.tb.counters().rx_delivered.load(Ordering::Relaxed),
        p.tb.counters().rx_dropped.load(Ordering::Relaxed),
        p.ta.counters().tx_given.load(Ordering::Relaxed),
    );
    assert!(up.lost > 0 && up.reordered > 0, "{up:?}");
    assert!(ratio > 0.85 && ratio < 1.0, "oran {ratio}");
    // Kontrol: güvenilir, sıralı.
    assert_eq!(hints.len(), 20, "{hints:?}");
    assert!(hints.windows(2).all(|w| w[0] < w[1]));
    // Sayaç tutarlılığı: teslim = benzersiz + yinelenen.
    assert_eq!(
        p.tb.counters().rx_delivered.load(Ordering::Relaxed),
        got.len() as u64 + u64::from(dups)
    );
}

async fn accept_one(ep: &SvEndpoint) -> QuicTransport {
    tokio::time::timeout(T5, ep.accept())
        .await
        .unwrap()
        .unwrap()
        .transport
}

/// N7: iki sabitlenmiş eş aynı anda birbirini arar; iki taraf da bağımsız olarak **aynı**
/// bacağı seçer; küçük anahtarlı taraf `KeepLeg` gönderir, diğeri kendi seçimiyle karşılaştırır;
/// fazla bacak `DuplicateLeg` ile kapanır ve tutulan bacakta ses akar.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_dial_both_sides_keep_same_leg() {
    for round in 0..10 {
        let a = endpoint(ident());
        let b = endpoint(ident());
        a.set_pinned_peer(Some(b.public_key()));
        b.set_pinned_peer(Some(a.public_key()));
        a.set_listening(true);
        b.set_listening(true);
        let (aa, ba) = (a.local_addr().unwrap(), b.local_addr().unwrap());
        let (r_ab, r_ba, in_b, in_a) = tokio::join!(
            a.dial_pinned(ba, b.public_key()),
            b.dial_pinned(aa, a.public_key()),
            accept_one(&b),
            accept_one(&a),
        );
        // A: [giden, gelen]; B: [giden, gelen].
        let mut a_legs = vec![r_ab.unwrap(), in_a];
        let mut b_legs = vec![r_ba.unwrap(), in_b];
        let info = |legs: &Vec<QuicTransport>| -> Vec<LegInfo> {
            legs.iter()
                .map(|t| LegInfo {
                    id: t.leg_id().unwrap(),
                    initiated_locally: t.initiated_locally(),
                })
                .collect()
        };
        let (ia, ib) = (info(&a_legs), info(&b_legs));
        let sa = select_leg(&a.public_key(), &b.public_key(), &ia).unwrap();
        let sb = select_leg(&b.public_key(), &a.public_key(), &ib).unwrap();
        assert_eq!(ia[sa].id, ib[sb].id, "tur {round}: farklı bacak seçildi");
        // Küçük anahtarlı taraf KeepLeg gönderir.
        let (sender_legs, sender_idx, other_legs, other_idx) =
            if sends_keep_leg(&a.public_key(), &b.public_key()) {
                (&mut a_legs, sa, &mut b_legs, sb)
            } else {
                assert!(sends_keep_leg(&b.public_key(), &a.public_key()));
                (&mut b_legs, sb, &mut a_legs, sa)
            };
        let leg = sender_legs[sender_idx].leg_id().unwrap();
        sender_legs[sender_idx]
            .send_control(&ControlMessage::KeepLeg { leg })
            .unwrap();
        match next_event(&mut other_legs[other_idx], T5).await {
            Some(TransportEvent::Control(ControlMessage::KeepLeg { leg: got })) => {
                assert_eq!(got, other_legs[other_idx].leg_id().unwrap());
            }
            e => panic!("tur {round}: KeepLeg gelmedi: {e:?}"),
        }
        // Fazla bacağı iki taraf da kapatır.
        let drop_a = 1 - sa;
        let drop_b = 1 - sb;
        a_legs[drop_a].close(CloseCode::DuplicateLeg);
        b_legs[drop_b].close(CloseCode::DuplicateLeg);
        // Tutulan bacakta ses akar.
        let keep_a = &mut a_legs[sa];
        keep_a.set_media_enabled(true);
        let mut ch_a = keep_a.take_datagram_channels().unwrap();
        let keep_b = &mut b_legs[sb];
        keep_b.set_media_enabled(true);
        let mut ch_b = keep_b.take_datagram_channels().unwrap();
        assert_eq!(
            ch_a.sender.try_send(&audio(1, 960, 1, 30)),
            SendOutcome::Queued
        );
        let mut buf = [0u8; MAX_DATAGRAM_LEN];
        assert!(wait_until(T5, || ch_b.receiver.try_recv(&mut buf).is_some()).await);
        assert!(
            b_legs[sb].poll_event().is_none(),
            "tutulan bacak kapanmamalı"
        );
    }
}
