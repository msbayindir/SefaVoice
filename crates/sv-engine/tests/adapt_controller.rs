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
use sv_engine::adapt::{AdaptSettings, RateConfig, RateController, RateInput};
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
        assert!(changes_per_min <= 10.0, "{log:?}");
        // Kalıcı taşma yok: oturduktan sonra kayıp ve kuyruklu süre sınırlı (yalnız denemeler).
        assert!(tail_loss < 2.0, "{cap}: kayıp {tail_loss}");
        assert!(tail_queued < 20.0, "{cap}: kuyruk {tail_queued}");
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

    // Kısa darboğaz (70 kbps, 15 s; ≤ 1 başarısız deneme): toparlanma ≤ 5 s.
    // Uzun darboğaz (70 kbps, 120 s; çok sayıda başarısız deneme → geri çekilme): toparlanma
    // en çok `up_hold_max_ms` + algılama (ödünleşim, raporlanır).
    for (end_s, bound_ms) in [(20u64, 5_000u64), (125, 30_000 + 3_000)] {
        let end = end_s * 1_000;
        let (_, log, _) = bottleneck_run(end_s + 60, |now| if now <= end { 70.0 } else { 1_000.0 });
        let first_up = log
            .iter()
            .zip(log.iter().skip(1))
            .find(|(a, b)| b.0 > end && b.1.bitrate_bps > a.1.bitrate_bps)
            .map(|(_, b)| b.0)
            .unwrap();
        println!(
            "70 kbps darboğaz {} s: toparlanma {} ms sonra (sınır {bound_ms} ms)",
            end_s - 5,
            first_up - end
        );
        assert!(first_up - end <= bound_ms, "{log:?}");
    }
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
