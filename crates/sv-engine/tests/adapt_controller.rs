//! T009: hız denetleyicisinin histerezis/salınımsızlık, toparlanma ve kötü niyetli rapor
//! sınırları (sahte saat, ağsız); jitter tamponunun düşman varışlara karşı sınırları; ve
//! `EncoderAdapter` → gerçek pipeline uçtan uca bağlantısı (sahte ses aygıtı, bellek döngüsü).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_codec::profile;
use sv_core::net::datagram::{AudioFlags, AudioPacket, ReceiverReport};
use sv_core::net::transport::PathStats;
use sv_core::pipeline::{CodecProfile, EncoderParams, FrameDuration};
use sv_engine::adapt::{
    AdaptSettings, RESEND_AFTER_MISMATCHED_EVALS, RateConfig, RateController, RateInput,
    ReportFreshness,
};
use sv_engine::controller::Controller;
use sv_engine::pipeline::PipelineConfig;
use sv_jitter::buffer::{JitterBuffer, JitterConfig};
use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn report(loss_permille: u32) -> ReceiverReport {
    let expected = 50u16;
    let lost = (u32::from(expected) * loss_permille).div_ceil(1000) as u16;
    ReceiverReport {
        interval_ms: 1000,
        expected,
        received: expected - lost.min(expected),
        ..ReceiverReport::default()
    }
}

/// Bir parametre kümesinin ADR-004 Ek A sınırlarında olduğunu doğrular.
fn assert_on_ladder(p: &EncoderParams) {
    p.validate().unwrap();
    assert_eq!(p.frame, FrameDuration::Ms20, "{p:?}");
    match p.profile {
        CodecProfile::Resilient => {
            assert!(p.fec, "{p:?}");
            assert!((32_000..=40_000).contains(&p.bitrate_bps), "{p:?}");
            assert!((10..=100).contains(&p.packet_loss_perc), "{p:?}");
        }
        CodecProfile::Quality => {
            assert!(!p.fec, "{p:?}");
            assert!(
                profile::BITRATE_LADDER_BPS.contains(&p.bitrate_bps),
                "{p:?}"
            );
        }
    }
}

/// Değişiklik geçmişi: (ms, parametre).
fn drive(
    c: &mut RateController,
    seconds: u64,
    mut input: impl FnMut(u64) -> RateInput,
) -> Vec<(u64, EncoderParams)> {
    let mut log = Vec::new();
    for s in 1..=seconds {
        let now = s * 1_000;
        if let Some(p) = c.tick(now, &input(now)) {
            assert_on_ladder(&p);
            if let Some((t, _)) = log.last() {
                assert!(now - t >= 1_000, "T005-D6: değişiklikler ≥ 1 s arayla");
            }
            log.push((now, p));
        }
    }
    log
}

/// Histerezis: kayıp FEC açma (%3) ile kapama (%1) eşikleri arasında gidip gelirken FEC bir
/// kez açılır ve açık kalır; eşiğin hemen altındaki sabit kayıp hiçbir değişiklik yapmaz.
#[test]
fn loss_between_thresholds_does_not_oscillate() {
    // %2 sabit: hiç değişiklik yok.
    let mut c = RateController::new(RateConfig::default());
    let log = drive(&mut c, 600, |_| RateInput {
        report: Some(report(20)),
        path: None,
    });
    assert!(log.is_empty(), "{log:?}");

    // %1.5 ↔ %4 dönüşümlü (ortalama %2.75 — eşiğe yakın): FEC açılır, 10 dk boyunca kapanmaz.
    let mut c = RateController::new(RateConfig::default());
    let log = drive(&mut c, 600, |now| RateInput {
        report: Some(report(if (now / 1_000) % 2 == 0 { 15 } else { 40 })),
        path: None,
    });
    println!("eşik çevresi kayıp: {} değişiklik: {log:?}", log.len());
    assert!(log.len() <= 2, "{log:?}");
    assert_eq!(c.stats().fec_off, 0);

    // Kuyruk gecikmesi açma (80 ms) ile temiz (30 ms) arasında: kademe değişmez.
    let mut c = RateController::new(RateConfig::default());
    let mut rng = Rng(5);
    let log = drive(&mut c, 600, |now| RateInput {
        report: Some(report(0)),
        path: Some(PathStats {
            rtt_us: 40_000 + 31_000 + (rng.next() % 48_000) as u32,
            min_rtt_us: 40_000,
            sent_packets: now / 20,
            ..PathStats::default()
        }),
    });
    assert!(log.is_empty(), "{log:?}");
}

/// Basit darboğaz modeli: tel hızı (opus + 25.6 kbps başlık) kapasiteyi aşarsa kuyruk büyür,
/// 250 ms'yi aşınca atar (kayıp). Kapasite `cap(now)`. Darboğaz 5. saniyede başlar (bağlantı
/// kurulurken RTT temiz: QUIC el sıkışması gibi).
/// Dönüş: denetleyici, değişiklik geçmişi ve 60. saniyeden sonraki (kayıp %, kuyruk ≥ 100 ms
/// olan saniye %).
fn bottleneck_run(
    seconds: u64,
    cap_kbps: impl Fn(u64) -> f64,
) -> (RateController, Vec<(u64, EncoderParams)>, (f64, f64)) {
    let mut c = RateController::new(RateConfig::default());
    let mut queue_ms = 0.0f64;
    let (mut sent, mut lost) = (0u64, 0u64);
    let (mut tail_sent, mut tail_lost, mut tail_queued, mut tail_s) = (0u64, 0u64, 0u64, 0u64);
    let log = {
        let mut log = Vec::new();
        for s in 1..=seconds {
            let now = s * 1_000;
            let wire = f64::from(c.current().bitrate_bps) / 1000.0 + 25.6;
            let cap = if now <= 5_000 { 1_000.0 } else { cap_kbps(now) };
            queue_ms = (queue_ms + (wire - cap) / cap * 1000.0).max(0.0);
            let mut lost_now = 0;
            if queue_ms > 250.0 {
                // Fazla kısım atılır.
                lost_now = (((queue_ms - 250.0) / 1000.0 * cap / wire) * 50.0).ceil() as u64;
                queue_ms = 250.0;
            }
            sent += 50;
            lost += lost_now.min(50);
            if now > 60_000 {
                tail_s += 1;
                tail_sent += 50;
                tail_lost += lost_now.min(50);
                if queue_ms >= 100.0 {
                    tail_queued += 1;
                }
            }
            let input = RateInput {
                report: Some(report((lost_now.min(50) * 20) as u32)),
                path: Some(PathStats {
                    rtt_us: 40_000 + (queue_ms * 1000.0) as u32,
                    min_rtt_us: 40_000,
                    sent_packets: sent,
                    lost_packets: lost,
                    ..PathStats::default()
                }),
            };
            if let Some(p) = c.tick(now, &input) {
                assert_on_ladder(&p);
                if let Some((t, _)) = log.last() {
                    assert!(now - t >= 1_000);
                }
                log.push((now, p));
            }
        }
        log
    };
    let tail = (
        100.0 * tail_lost as f64 / tail_sent.max(1) as f64,
        100.0 * tail_queued as f64 / tail_s.max(1) as f64,
    );
    (c, log, tail)
}

/// Kalıcı darboğaz 5 dk (modelde tel = nominal bitrate + 25.6 kbps): 70 kbps'te 40 kbps
/// `Dayanıklı` (65.6) sığar, 48 kbps `Kalite` (73.6) sığmaz; 60 kbps'te yalnız 32 kbps
/// `Dayanıklı` (57.6) sığar. Denetleyici sığan kademeye iner, yukarıyı sınırlı sıklıkta dener
/// (bedel raporlanır) ve kayıp-yalnız durumda 24 kbps'e (FEC'siz) inmez.
#[test]
fn persistent_bottleneck_probe_rate_is_bounded() {
    for cap in [70.0, 60.0] {
        let (c, log, (tail_loss, tail_queued)) = bottleneck_run(300, |_| cap);
        let changes_per_min = log.len() as f64 / 5.0;
        let probes = c.stats().steps_up;
        println!(
            "kalıcı {cap} kbps darboğaz, 5 dk: {} değişiklik (dakikada {changes_per_min:.1}), {} yukarı deneme, {} aşağı adım; \
         60 s sonrası kayıp %{tail_loss:.2}, kuyruk ≥ 100 ms olan süre %{tail_queued:.1}; son {:?}",
            log.len(),
            probes,
            c.stats().steps_down,
            c.current()
        );
        assert!(log.iter().all(|(_, p)| p.bitrate_bps >= 32_000), "{log:?}");
        // M3 (up_hold_max 30 → 16 s) denemeleri sıklaştırdı; bedel raporlanır (T013 girdisi).
        // Önceki sınırlar: dakikada ≤ 10 değişiklik, kuyruk ≥ 100 ms süre < %20.
        assert!(changes_per_min <= 13.0, "{log:?}");
        // Kalıcı taşma yok: oturduktan sonra kayıp ve kuyruklu süre sınırlı (yalnız denemeler).
        assert!(tail_loss < 2.0, "{cap}: kayıp {tail_loss}");
        assert!(tail_queued < 25.0, "{cap}: kuyruk {tail_queued}");
    }
}

/// Bozulma kalkınca toparlanma ≤ 5 s içinde başlar (kabul 3): kayıp ve darboğaz için.
#[test]
fn recovery_starts_within_5_s_after_impairment_ends() {
    // %10 kayıp 60 s, sonra temiz.
    let mut c = RateController::new(RateConfig::default());
    let log = drive(&mut c, 120, |now| RateInput {
        report: Some(report(if now <= 60_000 { 100 } else { 0 })),
        path: None,
    });
    let down = log.iter().find(|(_, p)| p.fec).map(|l| l.0).unwrap();
    let up = log
        .iter()
        .find(|(t, p)| *t > 60_000 && p.bitrate_bps > 40_000)
        .map(|l| l.0)
        .unwrap();
    println!(
        "kayıp: FEC {down} ms'de açıldı, toparlanma {} ms sonra; {log:?}",
        up - 60_000
    );
    assert!(up - 60_000 <= 5_000, "{log:?}");

    // 40 kbps tel darboğazı 60 s (birkaç başarısız deneme dahil), sonra kalkar.
    let (_, log, _) = bottleneck_run(120, |now| if now <= 60_000 { 45.0 } else { 1_000.0 });
    let first_up = log
        .iter()
        .zip(log.iter().skip(1))
        .find(|(a, b)| b.0 > 60_000 && b.1.bitrate_bps > a.1.bitrate_bps)
        .map(|(_, b)| b.0)
        .unwrap();
    println!(
        "darboğaz: toparlanma {} ms sonra; {log:?}",
        first_up - 60_000
    );
    assert!(first_up - 60_000 <= 5_000, "{log:?}");

    // Kabul 3 (entegratör kararıyla düzeltilmiş): ≈ 30 s'den kısa bozulmalardan sonra
    // toparlanma ≤ 5 s içinde başlar; uzun darboğazdan sonra ≤ `up_hold_max_ms` + 3 s.
    let long_bound = u64::from(RateConfig::default().up_hold_max_ms) + 3_000;
    assert_eq!(long_bound, 19_000);
    for cap in [70.0, 60.0, 45.0] {
        for (dur_s, bound_ms) in [
            (5u64, 5_000u64),
            (10, 5_000),
            (15, 5_000),
            (20, 5_000),
            (25, 5_000),
            (60, long_bound),
            (120, long_bound),
            (300, long_bound),
        ] {
            let end = (5 + dur_s) * 1_000;
            let (_, log, _) =
                bottleneck_run(5 + dur_s + 60, |now| if now <= end { cap } else { 1_000.0 });
            let first_up = log
                .iter()
                .zip(log.iter().skip(1))
                .find(|(a, b)| b.0 > end && b.1.bitrate_bps > a.1.bitrate_bps)
                .map(|(_, b)| b.0);
            // Hiç inmediyse (kısa bozulma, tek adım) toparlanacak bir şey yok.
            let Some(first_up) = first_up else {
                assert!(
                    log.last()
                        .is_none_or(|l| l.1.bitrate_bps == 64_000 && !l.1.fec),
                    "{cap} kbps {dur_s} s: toparlanma yok {log:?}"
                );
                continue;
            };
            println!(
                "{cap} kbps darboğaz {dur_s} s: toparlanma {} ms sonra (sınır {bound_ms} ms)",
                first_up - end
            );
            assert!(first_up - end <= bound_ms, "{cap} kbps {dur_s} s: {log:?}");
        }
    }
}

/// M3: başarılı yukarı deneme (pencere boyunca tıkanıklık yok) yukarı beklemeyi yarıya indirir;
/// uzun darboğazdan sonra bekleme 16 s'de takılı kalmaz, 60 s sakinlik beklenmeden tabana iner.
#[test]
fn successful_probe_halves_up_hold() {
    let (c, log, _) = bottleneck_run(240, |now| if now <= 125_000 { 70.0 } else { 1_000.0 });
    let st = c.stats();
    println!(
        "uzun darboğaz sonrası: {st:?}; son {:?}; {log:?}",
        c.current()
    );
    assert!(st.probe_failures >= 2, "{st:?}");
    assert!(st.probe_successes >= 2, "{st:?}");
    assert_eq!(c.current(), profile::quality(), "{log:?}");
    // Darboğaz kalktıktan sonra 64 kbps'e dönüş: ilk adım ≤ 19 s, sonraki adımlar arası < 16 s
    // (bekleme yarıya indi; yalnız 60 s sakinlikle sıfırlansaydı her adım 16 s beklerdi).
    let ups: Vec<u64> = log
        .iter()
        .zip(log.iter().skip(1))
        .filter(|(a, b)| b.0 > 125_000 && b.1.bitrate_bps > a.1.bitrate_bps)
        .map(|(_, b)| b.0)
        .collect();
    assert!(ups.len() >= 2, "{log:?}");
    for w in ups.windows(2) {
        assert!(w[1] - w[0] < 16_000, "{ups:?} {log:?}");
    }
    let back = log
        .iter()
        .find(|(t, p)| *t > 125_000 && p.bitrate_bps == 64_000 && !p.fec)
        .map(|l| l.0)
        .unwrap();
    println!(
        "64 kbps'e dönüş: darboğaz bitiminden {} ms sonra",
        back - 125_000
    );
    assert!(back - 125_000 <= 45_000, "{log:?}");
    // Kontrollü: 60 s sakinlikte de tabana döner (2 s).
    assert_eq!(c.up_hold_ms(), RateConfig::default().up_hold_ms);
}

/// L1: 250 ms'lik turlarla sürekli tıkanıklık (atım + yüksek kuyruk + kayıp): ardışık
/// parametre değişiklikleri arası her zaman ≥ 1 s (T005-D6). Asgari bekleme kaldırılırsa
/// değişiklikler 250 ms arayla gelir ve test düşer.
#[test]
fn min_dwell_holds_with_250_ms_ticks() {
    let mut c = RateController::new(RateConfig::default());
    let mut last: Option<u64> = None;
    let mut changes = 0;
    let mut sent = 0u64;
    for k in 1..=200u64 {
        let now = k * 250;
        sent += 13;
        let input = RateInput {
            report: Some(report(if k % 3 == 0 { 300 } else { 120 })),
            path: Some(PathStats {
                rtt_us: 40_000 + (k as u32 % 7) * 60_000,
                min_rtt_us: 40_000,
                sent_packets: sent,
                lost_packets: sent / 5,
                datagrams_dropped_send_buffer: k,
                ..PathStats::default()
            }),
        };
        if let Some(p) = c.tick(now, &input) {
            assert_on_ladder(&p);
            if let Some(t) = last {
                assert!(now - t >= 1_000, "{} ms arayla değişiklik", now - t);
            }
            last = Some(now);
            changes += 1;
        }
    }
    println!("250 ms turlar: {changes} değişiklik; {:?}", c.stats());
    assert!(changes >= 3, "test tıkanıklık üretmedi");
    assert!(c.stats().deferred > 0, "asgari bekleme hiç devreye girmedi");
}

/// L1: FEC kapanınca kademe FEC'li bitrate'in hemen üstüne (48 kbps `Kalite`) çekilir; 64'e
/// ancak bir sonraki temiz süreyle çıkılır (doğrudan sıçrama yok).
#[test]
fn fec_off_goes_through_48_kbps() {
    let mut c = RateController::new(RateConfig::default());
    let log = drive(&mut c, 60, |now| RateInput {
        report: Some(report(if now <= 20_000 { 100 } else { 0 })),
        path: None,
    });
    println!("{log:?}");
    let fec_off = log
        .iter()
        .position(|(_, p)| !p.fec && p.profile == CodecProfile::Quality)
        .expect("FEC kapanmadı");
    let (t48, p48) = log[fec_off];
    assert!(log[fec_off - 1].1.fec, "{log:?}");
    assert_eq!(
        p48.bitrate_bps, 48_000,
        "FEC kapanınca 48 kbps ara adım yok: {log:?}"
    );
    let (t64, p64) = log[fec_off + 1];
    assert_eq!(p64, profile::quality(), "{log:?}");
    assert!(
        t64 - t48 >= u64::from(RateConfig::default().up_hold_ms),
        "{log:?}"
    );
}

/// L1: FEC açıkken `packet_loss_perc`'in küçük (< 5 puan) oynamaları parametre değişikliği
/// üretmez; büyük değişim (≥ 5 puan) üretir.
#[test]
fn small_packet_loss_perc_changes_are_suppressed() {
    let mut c = RateController::new(RateConfig::default());
    // 50 paketlik raporda kayıp binde 20'lik adımlarla: %12 ↔ %14 ↔ %16 (plp farkı ≤ 4).
    let pattern = [120u32, 140, 160, 140, 120, 160];
    let log = drive(&mut c, 60, |now| RateInput {
        report: Some(report(pattern[(now / 1_000) as usize % pattern.len()])),
        path: None,
    });
    println!("{log:?}");
    let fec_changes: Vec<_> = log.iter().filter(|(_, p)| p.fec).collect();
    assert_eq!(
        fec_changes.len(),
        1,
        "küçük plp oynaması gönderildi: {log:?}"
    );
    // Büyük değişim gönderilir.
    let p = c
        .tick(
            61_000,
            &RateInput {
                report: Some(report(400)),
                path: None,
            },
        )
        .expect("büyük plp değişimi gönderilmedi");
    assert!(p.fec && p.packet_loss_perc >= 40, "{p:?}");
}

/// M1: donmuş rapor (pipeline sayacı artmıyor, aynı rapor duruyor) karara yalnız bir kez girer;
/// sayacın her artışında yeni rapor girer. `EncoderAdapter` ve bozma matrisi bu kapıyı kullanır.
#[test]
fn frozen_report_counts_once() {
    let lossy = report(200);
    let mut g = ReportFreshness::default();
    assert_eq!(g.select(1, Some(lossy)), Some(lossy));
    for _ in 0..10 {
        assert_eq!(g.select(1, Some(lossy)), None);
    }
    assert_eq!(g.stale_evals(), 10);
    assert_eq!(g.select(2, Some(lossy)), Some(lossy));
    // Rapor hiç yoksa bayat sayılmaz.
    let mut h = ReportFreshness::default();
    assert_eq!(h.select(0, None), None);
    assert_eq!(h.stale_evals(), 0);

    // Denetleyici düzeyinde: donmuş %20'lik rapor kapıdan geçerken FEC bir kez açılır ve temiz
    // yerel yolla kapanır (rapor sonsuza dek kaybı sabitlemez).
    let mut c = RateController::new(RateConfig::default());
    let mut g = ReportFreshness::default();
    let mut sent = 0u64;
    let log = drive(&mut c, 30, |_| {
        sent += 50;
        RateInput {
            report: g.select(1, Some(lossy)),
            path: Some(PathStats {
                rtt_us: 20_000,
                min_rtt_us: 20_000,
                sent_packets: sent,
                ..PathStats::default()
            }),
        }
    });
    println!("donmuş rapor: {log:?}");
    assert!(log.first().is_some_and(|l| l.1.fec), "{log:?}");
    assert_eq!(c.current(), profile::quality(), "{log:?}");
    assert_eq!(c.stats().fec_on, 1);
}

/// Kötü niyetli karşı: rastgele (tutarsız dahil) raporlar ve geri giden yol sayaçları,
/// 200 000 tur. Çıktı her zaman merdivende, FEC'te `packet_loss_perc` 10..=100, frame 20 ms,
/// değişiklikler ≥ 1 s arayla. Kötü niyetli rapor en çok kaliteyi düşürebilir.
#[test]
fn hostile_reports_cannot_push_params_off_the_ladder() {
    let mut rng = Rng(0xBAD);
    let mut c = RateController::new(RateConfig::default());
    let mut last_change: Option<u64> = None;
    let mut seen = std::collections::BTreeSet::new();
    for s in 1..=200_000u64 {
        let now = s * 1_000;
        let r = ReceiverReport {
            interval_ms: rng.next() as u16,
            expected: rng.next() as u16,
            received: rng.next() as u16,
            late: rng.next() as u16,
            concealed: rng.next() as u16,
            fec_recovered: rng.next() as u16,
            jitter_ms: rng.next() as u16,
            buffer_depth_ms: rng.next() as u16,
        };
        let path = PathStats {
            rtt_us: rng.next() as u32,
            min_rtt_us: rng.next() as u32,
            sent_packets: rng.next() % 1_000,
            lost_packets: rng.next() % 2_000,
            datagrams_dropped_send_buffer: rng.next() % 3,
            ..PathStats::default()
        };
        let input = RateInput {
            report: (!rng.next().is_multiple_of(4)).then_some(r),
            path: (!rng.next().is_multiple_of(3)).then_some(path),
        };
        if let Some(p) = c.tick(now, &input) {
            assert_on_ladder(&p);
            if let Some(t) = last_change {
                assert!(now - t >= 1_000);
            }
            last_change = Some(now);
            seen.insert((p.profile == CodecProfile::Resilient, p.bitrate_bps));
        }
    }
    println!(
        "düşman girdi: {:?}; görülen (FEC, bitrate): {seen:?}",
        c.stats()
    );
    assert!(c.stats().reports_ignored > 0);
}

/// Düşman varışlar (rastgele seq/zaman damgası/varış zamanı, boyut sınırında yük): tampon ve
/// uyarlamalı hedef her an sınırda; tampon kapasitesi aşılmaz.
#[test]
fn hostile_arrivals_keep_adaptive_buffer_bounded() {
    let mut rng = Rng(0xF00D);
    let cfg = JitterConfig::default();
    let mut jb = JitterBuffer::new(
        cfg,
        Box::new(AdaptivePolicy::new(AdaptiveConfig::default())),
    )
    .unwrap();
    let payload = [0xF8u8, 0x01, 0x02];
    let mut now = 0u64;
    let mut max_target = 0;
    for i in 0..300_000u64 {
        now += rng.next() % 30_000;
        if !rng.next().is_multiple_of(3) {
            let seq = if i % 2 == 0 {
                i as u16
            } else {
                rng.next() as u16
            };
            let p = AudioPacket {
                flags: AudioFlags::from_bits((rng.next() % 8) as u8).unwrap(),
                seq,
                timestamp: if rng.next().is_multiple_of(5) {
                    rng.next() as u32
                } else {
                    (i as u32).wrapping_mul(960)
                },
                payload: &payload,
            };
            let _ = jb.push(&p, now);
        }
        let _ = jb.pop(now);
        let t = jb.target_delay_ms();
        max_target = max_target.max(t);
        assert!((20..=200).contains(&t));
        assert!(jb.depth_frames() <= cfg.capacity_frames as u32);
        assert!(jb.buffered_frames() <= cfg.capacity_frames as u32);
    }
    println!(
        "düşman varış: en büyük hedef {max_target} ms; {:?}; {:?}",
        jb.stats(),
        jb.time_scale_stats()
    );
}

/// Uçtan uca: `AdaptSettings` → denetleyici (jitter politika kurucusu) + `EncoderAdapter` →
/// gerçek pipeline thread'leri (sahte aygıt, bellek döngüsü). Yerel QUIC kaybı %20 iken
/// encoder `Dayanıklı`ya (40 kbps, FEC) geçer; temizlenince 64 kbps'e döner. Kapatma ayarı
/// sabit davranışa döner (adaptör yok, hedef 40 ms).
#[test]
fn adapter_drives_real_pipeline_encoder() {
    let settings = AdaptSettings {
        jitter: AdaptiveConfig {
            min_target_ms: 60,
            ..AdaptiveConfig::default()
        },
        ..AdaptSettings::default()
    };
    let mut ctl = Controller::new();
    ctl.set_jitter_policy_factory(settings.jitter_policy_factory())
        .unwrap();
    let mut backend = FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    let cfg = PipelineConfig {
        mmcss: false,
        ..PipelineConfig::default()
    };
    ctl.start_pipeline(&mut backend, mem_loop(), None, cfg)
        .unwrap();
    let mut adapter = settings.encoder_adapter().unwrap();
    let t5 = Duration::from_secs(5);
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .jitter_target_ms
        == 60));
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .tx_frames
        > 10));

    // Sahte zaman: her tur 1 s ileri. Yol: %20 kayıp.
    let t0 = Instant::now();
    let mut sent = 0u64;
    let mut lost = 0u64;
    for s in 0..4u64 {
        sent += 100;
        lost += 20;
        let path = PathStats {
            rtt_us: 20_000,
            min_rtt_us: 20_000,
            sent_packets: sent,
            lost_packets: lost,
            ..PathStats::default()
        };
        adapter.tick(t0 + Duration::from_secs(s), &mut ctl, Some(path));
    }
    assert!(adapter.controller().fec());
    assert!(wait_until(t5, || {
        let s = ctl.pipeline().unwrap().snapshot();
        s.encoder_bitrate_bps == 40_000 && s.tx_fec_frames > 0
    }));
    // Temiz yol: ≤ 5 s içinde 64'e doğru toparlanır.
    for s in 4..14u64 {
        sent += 100;
        let path = PathStats {
            rtt_us: 20_000,
            min_rtt_us: 20_000,
            sent_packets: sent,
            lost_packets: lost,
            ..PathStats::default()
        };
        adapter.tick(t0 + Duration::from_secs(s), &mut ctl, Some(path));
    }
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .encoder_bitrate_bps
        == 64_000));
    assert_eq!(adapter.send_failures(), 0);
    // (Yukarıdaki turlar duvar saatinde beklemeden verildi: TX'in uygulaması bir sonraki
    // sahte saniyeye yetişmemiş olabilir; o yeniden gönderimler zararsızdır, sayılmaz.)
    let resends_before = adapter.param_resends();

    // L4: encoder'ın etkin bitrate'i uyarlayıcının bilmediği bir yolla değişirse (komut
    // kayboldu/reddedildi benzetimi) uyarlayıcı en çok iki karar turu sonra son parametreleri
    // yeniden gönderir; tur arası çağrılar yeniden göndermez (meşgul döngü yok).
    ctl.pipeline_mut()
        .unwrap()
        .send(sv_core::pipeline::PipelineCommand::SetEncoderParams(
            profile::for_rung(3, false, 0),
        ))
        .unwrap();
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .encoder_bitrate_bps
        == 24_000));
    let mut s = 14u64;
    let mut clean = || {
        sent += 100;
        Some(PathStats {
            rtt_us: 20_000,
            min_rtt_us: 20_000,
            sent_packets: sent,
            lost_packets: lost,
            ..PathStats::default()
        })
    };
    for _ in 0..u64::from(RESEND_AFTER_MISMATCHED_EVALS) {
        // Tur arası çağrılar (100 ms) hiçbir şey göndermez.
        for k in 1..10u64 {
            adapter.tick(
                t0 + Duration::from_secs(s) + Duration::from_millis(k * 100),
                &mut ctl,
                clean(),
            );
        }
        s += 1;
        adapter.tick(t0 + Duration::from_secs(s), &mut ctl, clean());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(adapter.param_resends() - resends_before, 1);
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .encoder_bitrate_bps
        == 64_000));
    ctl.stop_pipeline();

    // Tek ayar kapalı: adaptör yok, politika T003 sabit 40 ms.
    let off = AdaptSettings::disabled();
    assert!(off.encoder_adapter().is_none());
    let mut ctl = Controller::new();
    ctl.set_jitter_policy_factory(off.jitter_policy_factory())
        .unwrap();
    let cfg = PipelineConfig {
        mmcss: false,
        ..PipelineConfig::default()
    };
    ctl.start_pipeline(&mut backend, mem_loop(), None, cfg)
        .unwrap();
    assert!(wait_until(t5, || ctl
        .pipeline()
        .unwrap()
        .snapshot()
        .jitter_target_ms
        == 40));
    ctl.stop_pipeline();
}
