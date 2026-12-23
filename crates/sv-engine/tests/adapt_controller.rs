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
    AdaptSettings, AppliedObservation, DOUBT_ABORTS_MAX, FLOOR_DOUBT_PROBE_MS,
    FLOOR_HOLD_OWN_SAMPLES, FLOOR_REGAINED_MS, FLOOR_TREND_US, LOSS_SURGE_PERMILLE,
    MAX_PARAM_RESENDS, PROBE_EVIDENCE_HOLD_MS, RESEND_AFTER_MISMATCHED_EVALS, RateConfig,
    RateController, RateInput, ReportFreshness, ResendGate,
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

/// Basit darboğaz modeli (100 ms'lik adımlarla): tel hızı (opus + 25.6 kbps başlık) kapasiteyi
/// aşarsa kuyruk büyür, 250 ms'yi aşınca atar (kayıp). Kapasite `cap(now)`. Darboğaz 5.
/// saniyede başlar (bağlantı kurulurken RTT temiz: QUIC el sıkışması gibi). Denetleyici
/// `next_tick()` aralıklarla (ms; 100'ün katına yuvarlanır) örneklenir.
struct Bottleneck {
    c: RateController,
    log: Vec<(u64, EncoderParams)>,
    /// 60. saniyeden sonra kayıp (%).
    tail_loss_pct: f64,
    /// 60. saniyeden sonra kuyruğun ≥ 100 ms olduğu süre (%).
    tail_queued_pct: f64,
    /// Her 100 ms'lik adım: (ms, kuyruk ms, atılan paket). T023 ölçümleri için.
    trace: Vec<(u64, f64, u64)>,
}

fn bottleneck_sim(
    end_ms: u64,
    cap_kbps: impl Fn(u64) -> f64,
    next_tick: impl FnMut() -> u64,
) -> Bottleneck {
    bottleneck_sim_with(
        RateConfig::default(),
        MODEL_QUEUE_LIMIT_MS,
        end_ms,
        cap_kbps,
        next_tick,
    )
}

/// Modeldeki darboğaz tamponu (ms): üstü atılır.
const MODEL_QUEUE_LIMIT_MS: f64 = 250.0;

/// [`bottleneck_sim`], ayar ve tampon derinliği seçilebilir.
fn bottleneck_sim_with(
    cfg: RateConfig,
    queue_limit_ms: f64,
    end_ms: u64,
    cap_kbps: impl Fn(u64) -> f64,
    mut next_tick: impl FnMut() -> u64,
) -> Bottleneck {
    const STEP_MS: u64 = 100;
    let mut c = RateController::new(cfg);
    let mut trace = Vec::new();
    let mut queue_ms = 0.0f64;
    let (mut sent, mut lost) = (0u64, 0u64);
    let mut lost_frac = 0.0f64;
    let (mut tick_sent, mut tick_lost) = (0u64, 0u64);
    let (mut tail_sent, mut tail_lost, mut tail_queued, mut tail_steps) = (0u64, 0u64, 0u64, 0u64);
    let mut log = Vec::new();
    let mut tick_at = next_tick().div_ceil(STEP_MS) * STEP_MS;
    let mut now = 0u64;
    while now < end_ms {
        now += STEP_MS;
        let wire = f64::from(c.current().bitrate_bps) / 1000.0 + 25.6;
        let cap = if now <= 5_000 { 1_000.0 } else { cap_kbps(now) };
        queue_ms = (queue_ms + (wire - cap) / cap * STEP_MS as f64).max(0.0);
        // 100 ms'de 5 paket; 250 ms'yi aşan kuyruk paket olarak atılır (paket iletim süresi
        // 20 ms · tel / kapasite).
        let mut lost_now = 0u64;
        if queue_ms > queue_limit_ms {
            lost_frac += (queue_ms - queue_limit_ms) * cap / (wire * 20.0);
            queue_ms = queue_limit_ms;
            lost_now = (lost_frac.floor() as u64).min(5);
            lost_frac -= lost_frac.floor();
        }
        trace.push((now, queue_ms, lost_now));
        sent += 5;
        lost += lost_now;
        tick_sent += 5;
        tick_lost += lost_now;
        if now > 60_000 {
            tail_steps += 1;
            tail_sent += 5;
            tail_lost += lost_now;
            if queue_ms >= 100.0 {
                tail_queued += 1;
            }
        }
        if now < tick_at {
            continue;
        }
        tick_at = now + next_tick().div_ceil(STEP_MS) * STEP_MS;
        let loss_permille = (tick_lost * 1000 / tick_sent.max(1)) as u32;
        let input = RateInput {
            report: Some(report(loss_permille)),
            path: Some(PathStats {
                rtt_us: 40_000 + (queue_ms * 1000.0) as u32,
                min_rtt_us: 40_000,
                sent_packets: sent,
                lost_packets: lost,
                ..PathStats::default()
            }),
        };
        tick_sent = 0;
        tick_lost = 0;
        if let Some(p) = c.tick(now, &input) {
            assert_on_ladder(&p);
            if let Some((t, _)) = log.last() {
                assert!(now - t >= 1_000);
            }
            log.push((now, p));
        }
    }
    Bottleneck {
        c,
        log,
        tail_loss_pct: 100.0 * tail_lost as f64 / tail_sent.max(1) as f64,
        tail_queued_pct: 100.0 * tail_queued as f64 / tail_steps.max(1) as f64,
        trace,
    }
}

/// 1 s'lik karar turlarıyla darboğaz. Dönüş: denetleyici, değişiklik geçmişi ve 60. saniyeden
/// sonraki (kayıp %, kuyruk ≥ 100 ms olan süre %).
fn bottleneck_run(
    seconds: u64,
    cap_kbps: impl Fn(u64) -> f64,
) -> (RateController, Vec<(u64, EncoderParams)>, (f64, f64)) {
    let b = bottleneck_sim(seconds * 1_000, cap_kbps, || 1_000);
    (b.c, b.log, (b.tail_loss_pct, b.tail_queued_pct))
}

/// Kalıcı darboğaz 5 dk (modelde tel = nominal bitrate + 25.6 kbps): 75 kbps'te 48 kbps
/// `Kalite` (73.6) sığar; 70 kbps'te 40 kbps `Dayanıklı` (65.6) sığar, 48 kbps `Kalite` (73.6)
/// sığmaz; 60 kbps'te 32 kbps (57.6) sığar; 55 ve 50 kbps'te yalnız 24 kbps (49.6) sığar.
/// Denetleyici sığan kademeye iner, yukarıyı sınırlı sıklıkta dener (bedel raporlanır: T013
/// girdisi) ve kayıp-yalnız durumda 24 kbps'e (FEC'siz) inmez.
#[test]
fn persistent_bottleneck_probe_rate_is_bounded() {
    println!(
        "| darboğaz kbps | değişiklik/dk | yukarı deneme | 60 s sonrası kayıp % | kuyruk ≥ 100 ms süre % | son |\n|---|---|---|---|---|---|"
    );
    for cap in [75.0, 70.0, 60.0, 55.0, 50.0] {
        let (c, log, (tail_loss, tail_queued)) = bottleneck_run(300, |_| cap);
        let changes_per_min = log.len() as f64 / 5.0;
        println!(
            "| {cap} | {changes_per_min:.1} | {} | {tail_loss:.2} | {tail_queued:.1} | {:?} {} kbps |",
            c.stats().steps_up,
            c.current().profile,
            c.current().bitrate_bps / 1000
        );
        if cap >= 60.0 {
            // Kayıp-yalnız durumda 24 kbps'e inilmez (60 kbps'te 32 kbps sığar).
            assert!(log.iter().all(|(_, p)| p.bitrate_bps >= 32_000), "{log:?}");
        }
        // M3 (up_hold_max 30 → 16 s) denemeleri sıklaştırdı; bedel raporlanır (T013 girdisi).
        assert!(changes_per_min <= 13.0, "{cap}: {log:?}");
        // Kalıcı taşma yok: oturduktan sonra kayıp ve kuyruklu süre sınırlı (yalnız denemeler).
        // 50 kbps'te 24 kbps (49.6) kapasitenin %99'u: deneme kuyruğu çok yavaş boşalır (model
        // sınırı; 2. düzeltme turu öncesi %54.9) — yalnız gevşek sınır.
        assert!(tail_loss < 2.0, "{cap}: kayıp {tail_loss}");
        let queue_bound = if cap <= 50.0 { 35.0 } else { 25.0 };
        assert!(tail_queued < queue_bound, "{cap}: kuyruk {tail_queued}");
    }
}

/// Kabul 3 matrisi: (darboğaz kbps, süre s, sınır ms). ≈ 30 s'den kısa bozulmalardan sonra
/// toparlanma ≤ 5 s içinde başlar; uzun darboğazdan sonra ≤ `up_hold_max_ms` + 3 s.
fn recovery_cases() -> Vec<(f64, u64, u64)> {
    let long_bound = u64::from(RateConfig::default().up_hold_max_ms) + 3_000;
    assert_eq!(long_bound, 19_000);
    let mut v = Vec::new();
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
            v.push((cap, dur_s, bound_ms));
        }
    }
    v
}

/// Darboğaz `end` ms'de kalkar; ilk yukarı adımın gecikmesi (ms). Hiç inmediyse `None`.
fn first_up_after(log: &[(u64, EncoderParams)], end: u64) -> Option<u64> {
    log.iter()
        .zip(log.iter().skip(1))
        .find(|(a, b)| b.0 > end && b.1.bitrate_bps > a.1.bitrate_bps)
        .map(|(_, b)| b.0 - end)
}

/// Kabul 3 matrisini verilen karar aralığı üreteciyle koşar; en büyük kısa-bozulma gecikmesini
/// döndürür.
fn run_recovery_matrix(label: &str, mut tick: impl FnMut() -> u64) -> u64 {
    let mut worst_short = 0;
    for (cap, dur_s, bound_ms) in recovery_cases() {
        let end = (5 + dur_s) * 1_000;
        let b = bottleneck_sim(
            (5 + dur_s + 60) * 1_000,
            |now| if now <= end { cap } else { 1_000.0 },
            &mut tick,
        );
        let Some(delay) = first_up_after(&b.log, end) else {
            // Hiç inmediyse (kısa bozulma, tek adım) toparlanacak bir şey yok.
            assert!(
                b.log
                    .last()
                    .is_none_or(|l| l.1.bitrate_bps == 64_000 && !l.1.fec),
                "{label} {cap} kbps {dur_s} s: toparlanma yok {:?}",
                b.log
            );
            continue;
        };
        println!(
            "{label}: {cap} kbps darboğaz {dur_s} s: toparlanma {delay} ms sonra (sınır {bound_ms} ms)"
        );
        assert!(
            delay <= bound_ms,
            "{label} {cap} kbps {dur_s} s: {:?}",
            b.log
        );
        if bound_ms == 5_000 {
            worst_short = worst_short.max(delay);
        }
    }
    worst_short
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
    let first_up = first_up_after(&log, 60_000).unwrap();
    println!("darboğaz: toparlanma {first_up} ms sonra; {log:?}");
    assert!(first_up <= 5_000, "{log:?}");

    let worst = run_recovery_matrix("1 s turlar", || 1_000);
    // M3: kısa bozulmalarda pay (en kötü ≤ 4 s; 5 s sınırına en az bir tur pay).
    assert!(
        worst <= 4_000,
        "kısa bozulmada en kötü toparlanma {worst} ms"
    );
}

/// M3: karar aralığı oynak (1000–1100 ms, tohumlu; oturum turu ve rapor zamanlaması) iken de
/// kabul 3 sınırları tutar — kayıp ve darboğaz için.
#[test]
fn recovery_within_bounds_with_jittered_evaluation_interval() {
    let mut worst = 0;
    for seed in 1..=6u64 {
        let mut rng = Rng(seed);
        let mut tick = move || 1_000 + rng.next() % 101;
        // Kayıp: %10, 60 s, sonra temiz.
        let mut c = RateController::new(RateConfig::default());
        let mut now = 0u64;
        let mut log: Vec<(u64, EncoderParams)> = Vec::new();
        while now < 120_000 {
            now += tick();
            let loss = if now <= 60_000 { 100 } else { 0 };
            if let Some(p) = c.tick(
                now,
                &RateInput {
                    report: Some(report(loss)),
                    path: None,
                },
            ) {
                assert_on_ladder(&p);
                log.push((now, p));
            }
        }
        let up = log
            .iter()
            .find(|(t, p)| *t > 60_000 && p.bitrate_bps > 40_000)
            .map(|l| l.0 - 60_000)
            .unwrap();
        println!("tohum {seed}: kayıp sonrası toparlanma {up} ms");
        assert!(up <= 5_000, "tohum {seed}: {log:?}");
        worst = worst.max(run_recovery_matrix(&format!("tohum {seed}"), &mut tick));
    }
    println!("oynak aralıkta kısa bozulmalarda en kötü toparlanma: {worst} ms");
    // 5 s hedefine gerçek pay: oynak aralıkta bile en kötü kısa bozulma ≤ 4 s
    // (geri tarihleme olmadan 4,1 s ölçüldü; bu sınır onu yakalar).
    assert!(worst <= 4_000, "en kötü {worst} ms");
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
    let mut s = 13u64;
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
    // TX 64 kbps'i uyguladı: iki karar turu uyuşmayı görür (kapı sıfırlanır; üretimde karar
    // turları saniyede birdir). İlk tur, hızlı verilen önceki turlardan bu yana `Dayanıklı`
    // dönemin LBRR'lı frame'lerini de görebilir; ikincisi 100 ms'lik temiz aralığı görür.
    for _ in 0..2 {
        s += 1;
        adapter.tick(t0 + Duration::from_secs(s), &mut ctl, clean());
        std::thread::sleep(Duration::from_millis(100));
    }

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

// ---------------------------------------------------------------------------------------
// T009 2. düzeltme turu M2: mutasyon sabitleme testleri (sahte saat, senaryolu girdi)
// ---------------------------------------------------------------------------------------

/// Senaryolu yol girdisi: her çağrı bir karar turu; `queue_ms` kuyruk gecikmesi, `drops`
/// gönderim atımı (tek örnekte tıkanıklık). Rapor yok (yalnız yerel yol).
struct Script {
    c: RateController,
    sent: u64,
    dropped: u64,
}

/// Temiz değil, tıkalı değil, deneme kesmez (30 < 35 < 40 ms).
const NEUTRAL_Q: u32 = 35;

impl Script {
    fn new() -> Self {
        let mut s = Self {
            c: RateController::new(RateConfig::default()),
            sent: 0,
            dropped: 0,
        };
        // İlk tur yalnız yol tabanını kurar (örnek yok).
        assert_eq!(s.at(1_000, 0, false), None);
        s
    }

    fn at(&mut self, now: u64, queue_ms: u32, drops: bool) -> Option<EncoderParams> {
        self.sent += 50;
        if drops {
            self.dropped += 1;
        }
        let p = self.c.tick(
            now,
            &RateInput {
                report: None,
                path: Some(PathStats {
                    rtt_us: 40_000 + queue_ms * 1_000,
                    min_rtt_us: 40_000,
                    sent_packets: self.sent,
                    datagrams_dropped_send_buffer: self.dropped,
                    ..PathStats::default()
                }),
            },
        );
        if let Some(p) = p.as_ref() {
            assert_on_ladder(p);
        }
        p
    }

    fn bitrate(&self) -> u32 {
        self.c.current().bitrate_bps
    }

    /// `from..=to` (ms, 1 s adımlı) boyunca aynı kuyruk, atım yok.
    fn hold(&mut self, from: u64, to: u64, queue_ms: u32) {
        let mut t = from;
        while t <= to {
            let _ = self.at(t, queue_ms, false);
            t += 1_000;
        }
    }
}

/// M3: kısa bozulmadan sonra ilk temiz örnek önceki turdan beri temiz aralığı kanıtlar; ilk
/// yukarı adım ikinci temiz örnekte (bir tur erken). Bekleme üst sınırdayken uygulanmaz.
#[test]
fn first_up_step_after_short_impairment_is_one_eval_earlier() {
    let mut s = Script::new();
    assert!(s.at(2_000, 0, true).is_some()); // 64 → 48
    assert_eq!(s.bitrate(), 48_000);
    assert_eq!(s.at(3_000, 0, false), None);
    let up = s
        .at(4_000, 0, false)
        .expect("ikinci temiz örnekte yukarı adım yok");
    assert_eq!(up.bitrate_bps, 64_000);
}

/// Yoklama bedeli: deneme sürerken kuyruk denemeden önceki düzeyin 40 ms üstüne çıkınca deneme
/// ilk örnekte kesilir (eski kural iki ardışık ≥ 80 ms örnek bekliyordu); deneme öncesi düzeyin
/// altında kalan artış kesmez.
#[test]
fn probe_is_aborted_on_first_clearly_higher_queue_sample() {
    let mut s = Script::new();
    assert!(s.at(2_000, 0, true).is_some()); // 64 → 48
    assert!(s.at(4_000 - 1_000, 0, false).is_none());
    assert_eq!(s.at(4_000, 0, false).map(|p| p.bitrate_bps), Some(64_000)); // deneme
    // 39 ms: kesmez (temiz değil, tıkalı değil).
    assert_eq!(s.at(5_000, 39, false), None);
    // 45 ms (< 80 ms eşik, ama deneme öncesinin 40 ms üstünde): ilk örnekte kesilir.
    let down = s.at(6_000, 45, false).expect("deneme kesilmedi");
    assert_eq!(down.bitrate_bps, 48_000);
    assert_eq!(s.c.stats().probe_failures, 1);
}

/// M2 (mutasyon: `failed_probe_bps` koşulu kaldırıldı): darboğazın altındaki kademeye "başarılı"
/// dönüş (48 kbps, son başarısız deneme 64 kbps) beklemeyi kısaltmaz ve başarı sayılmaz.
#[test]
fn success_below_failed_bitrate_does_not_shorten_up_hold() {
    let mut s = Script::new();
    assert!(s.at(2_000, 0, true).is_some()); // 64 → 48
    s.hold(3_000, 3_000, 0);
    assert_eq!(s.at(4_000, 0, false).map(|p| p.bitrate_bps), Some(64_000)); // deneme 1
    assert!(s.at(5_000, 0, true).is_some()); // başarısız (dizi 5 s'de başlar)
    assert_eq!(s.bitrate(), 48_000);
    s.hold(6_000, 19_000, NEUTRAL_Q);
    s.hold(20_000, 20_000, 0);
    assert_eq!(s.at(21_000, 0, false).map(|p| p.bitrate_bps), Some(64_000)); // deneme 2
    assert!(s.at(22_000, 0, true).is_some()); // başarısız; dizi yaşı 17 s → bekleme 4 s
    assert_eq!(s.c.up_hold_ms(), 4_000);
    assert_eq!(s.c.stats().probe_failures, 2);
    // Deneme penceresi (8 s) dışında bir kademe daha (deneme başarısızlığı değil): 48 → 32.
    s.hold(23_000, 29_000, NEUTRAL_Q);
    assert!(s.at(30_000, 0, true).is_some());
    assert_eq!(s.bitrate(), 32_000);
    assert_eq!(s.c.stats().probe_failures, 2);
    // Temiz: 32 → 48 (4 s bekleme) — darboğazın altındaki kademeye deneme.
    s.hold(31_000, 33_000, 0);
    assert_eq!(s.at(34_000, 0, false).map(|p| p.bitrate_bps), Some(48_000));
    // Deneme penceresi tıkanmadan geçer (nötr kuyruk: yukarı adım da yok).
    s.hold(35_000, 43_000, NEUTRAL_Q);
    assert_eq!(s.bitrate(), 48_000);
    assert_eq!(s.c.stats().probe_successes, 0, "{:?}", s.c.stats());
    assert_eq!(s.c.up_hold_ms(), 4_000, "{:?}", s.c.stats());
}

/// M2 (mutasyon: tıkanıklıkta `probe_at` temizlenmiyor): deneme sırasında tıkanıklık olur ama
/// asgari bekleme yüzünden aşağı adım atılamazsa deneme yine de başarılı sayılmaz.
#[test]
fn congestion_during_probe_without_step_down_is_not_a_success() {
    let mut s = Script::new();
    assert!(s.at(2_000, 0, true).is_some()); // 64 → 48
    s.hold(3_000, 3_000, 0);
    assert_eq!(s.at(4_000, 0, false).map(|p| p.bitrate_bps), Some(64_000)); // deneme
    // 0,5 s sonra atım: tıkanıklık, ama asgari bekleme (1 s) dolmadı → adım yok.
    assert_eq!(s.at(4_500, 0, true), None);
    assert_eq!(s.bitrate(), 64_000);
    // Deneme penceresi (8 s) nötr kuyrukla geçer.
    s.hold(5_000, 14_000, NEUTRAL_Q);
    assert_eq!(s.c.stats().probe_successes, 0, "{:?}", s.c.stats());
}

/// M2 (mutasyon: başarılı denemede başarısızlık dizisi sıfırlanmıyor): başarısızlık, başarılı
/// deneme, 18 s sonra yeni başarısızlık → yeni dizi, bekleme tabanda (2 s) kalır.
#[test]
fn successful_probe_resets_the_failure_streak() {
    let mut s = Script::new();
    assert!(s.at(2_000, 0, true).is_some()); // 64 → 48
    s.hold(3_000, 3_000, 0);
    assert_eq!(s.at(4_000, 0, false).map(|p| p.bitrate_bps), Some(64_000));
    assert!(s.at(5_000, 0, true).is_some()); // başarısız (dizi 5 s'de)
    s.hold(6_000, 6_000, 0);
    assert_eq!(s.at(7_000, 0, false).map(|p| p.bitrate_bps), Some(64_000));
    // 8 s temiz: deneme başarılı.
    s.hold(8_000, 15_000, 0);
    assert_eq!(s.c.stats().probe_successes, 1, "{:?}", s.c.stats());
    // Yeni bozulma (deneme değil), yeni deneme ve başarısızlık: dizi 23 s'de yeniden başlar.
    assert!(s.at(20_000, 0, true).is_some()); // 64 → 48
    s.hold(21_000, 21_000, 0);
    assert_eq!(s.at(22_000, 0, false).map(|p| p.bitrate_bps), Some(64_000));
    assert!(s.at(23_000, 0, true).is_some());
    assert_eq!(s.c.stats().probe_failures, 2);
    assert_eq!(s.c.up_hold_ms(), 2_000, "dizi başarıyla sıfırlanmadı");
}

// --- Yeniden gönderim kapısı (L4 / 2. tur L3) ---

fn obs(bitrate_bps: u32) -> AppliedObservation {
    AppliedObservation {
        pending: false,
        bitrate_bps,
        lbrr_frames: 0,
    }
}

/// Kalıcı uyuşmazlık: ilk yeniden gönderim en geç 3. turda; sonraki iki turda ikincisi yok;
/// toplam en çok `MAX_PARAM_RESENDS` (3); sonra vazgeçilir ve bir kez sayılır.
#[test]
fn resend_gate_is_bounded_and_backs_off() {
    let want = profile::quality();
    let mut g = ResendGate::default();
    let fired: Vec<usize> = (1..=100)
        .filter(|_| g.observe(&obs(24_000), &want))
        .collect();
    println!("yeniden gönderim turları: {fired:?}");
    assert!(fired[0] <= 3, "{fired:?}");
    assert!(fired.len() >= 2 && fired[1] > fired[0] + 2, "{fired:?}");
    assert_eq!(fired.len(), usize::from(MAX_PARAM_RESENDS), "{fired:?}");
    assert!(fired.len() <= 3);
    assert_eq!(g.resends(), 3);
    assert_eq!(g.abandoned(), 1);
    // Uyuşma görülünce sıfırlanır; yeni uyuşmazlık yine en geç 3. turda gönderilir.
    assert!(!g.observe(&obs(64_000), &want));
    let again: Vec<usize> = (1..=3).filter(|_| g.observe(&obs(24_000), &want)).collect();
    assert_eq!(again.len(), 1, "{again:?}");
    // Yeni parametre de sıfırlar.
    g.on_new_params();
    assert!(!g.observe(&obs(24_000), &want));
    assert!(g.observe(&obs(24_000), &want));
}

/// M2 (mutasyon: uyuşmazlık denetimi bekleyen komutu yok sayıyor): komut gönderilmeyi
/// beklerken fark sayılmaz; bekleme bitince sayım baştan başlar.
#[test]
fn resend_gate_ignores_mismatch_while_command_pending() {
    let want = profile::quality();
    let mut g = ResendGate::default();
    let pending = AppliedObservation {
        pending: true,
        ..obs(24_000)
    };
    for _ in 0..20 {
        assert!(!g.observe(&pending, &want));
    }
    assert_eq!(g.resends(), 0);
    assert!(!g.observe(&obs(24_000), &want), "bekleyen turlar sayılmış");
    assert!(g.observe(&obs(24_000), &want));
}

/// L3 (2. tur): FEC kapalı istenirken LBRR'lı frame (bitrate aynı) uyuşmazlıktır; FEC açık
/// istenip LBRR görülmemesi kanıt sayılmaz (belgelenen sınır); bitrate bilinmiyorsa (0)
/// karşılaştırılmaz.
#[test]
fn resend_gate_detects_fec_only_mismatch() {
    let off = profile::quality();
    let mut g = ResendGate::default();
    let lbrr = AppliedObservation {
        lbrr_frames: 12,
        ..obs(64_000)
    };
    assert!(!g.observe(&lbrr, &off));
    assert!(g.observe(&lbrr, &off));
    let on = profile::for_rung(2, true, 10);
    let mut h = ResendGate::default();
    for _ in 0..20 {
        assert!(!h.observe(&obs(on.bitrate_bps), &on));
        assert!(!h.observe(&obs(0), &off));
    }
    assert_eq!(h.resends(), 0);
}

// ---------------------------------------------------------------------------------------
// T023: dar bantta kalıcı kuyruk (T009-D3)
// ---------------------------------------------------------------------------------------

/// Ölçüm penceresi: darboğaz 5. s'de başlar; yakınsama için sonraki 20 s dışarıda.
const T023_MEASURE_FROM_MS: u64 = 25_000;
/// 10 dk'lık darboğaz.
const T023_END_MS: u64 = 605_000;
/// En alt kademenin (24 kbps) modeldeki tel hızı (kbps): bunun altındaki hatta hiçbir kademe
/// sığmaz, kuyruk denetleyiciyle boşaltılamaz (basamak tablosu T023'te değişmez).
const LOWEST_WIRE_KBPS: f64 = 49.6;

/// Kural kapalı: T023 öncesi davranış ("önce" sütunları).
fn before_t023() -> RateConfig {
    RateConfig {
        standing_hold_ms: 0,
        ..RateConfig::default()
    }
}

#[derive(Debug, Clone, Copy)]
struct Steady {
    mean_queue_ms: f64,
    loss_pct: f64,
    /// Ölçüm penceresinde dakikadaki bitrate değişimi (FEC/plp değişimi sayılmaz).
    steps_per_min: f64,
    last_kbps: u32,
}

fn steady(cfg: RateConfig, cap: f64) -> Steady {
    let b = bottleneck_sim_with(cfg, MODEL_QUEUE_LIMIT_MS, T023_END_MS, |_| cap, || 1_000);
    let tail: Vec<_> = b
        .trace
        .iter()
        .filter(|t| t.0 > T023_MEASURE_FROM_MS)
        .collect();
    let n = tail.len() as f64;
    let mut prev = 64_000;
    let mut steps = 0u32;
    for (t, p) in &b.log {
        if p.bitrate_bps != prev && *t > T023_MEASURE_FROM_MS {
            steps += 1;
        }
        prev = p.bitrate_bps;
    }
    Steady {
        mean_queue_ms: tail.iter().map(|t| t.1).sum::<f64>() / n,
        // 100 ms'de 5 paket.
        loss_pct: tail.iter().map(|t| t.2).sum::<u64>() as f64 * 20.0 / n,
        steps_per_min: f64::from(steps) * 60_000.0 / (T023_END_MS - T023_MEASURE_FROM_MS) as f64,
        last_kbps: b.c.current().bitrate_bps / 1000,
    }
}

const T023_HEADER: &str = "| hat kbps | önce kuyruk ms | önce kayıp % | önce basamak/dk | önce kbps | sonra kuyruk ms | sonra kayıp % | sonra basamak/dk | sonra kbps |\n|---|---|---|---|---|---|---|---|---|";

fn t023_row(cap: f64, b: &Steady, a: &Steady) -> String {
    format!(
        "| {cap:.1} | {:.0} | {:.2} | {:.1} | {} | {:.0} | {:.2} | {:.1} | {} |",
        b.mean_queue_ms,
        b.loss_pct,
        b.steps_per_min,
        b.last_kbps,
        a.mean_queue_ms,
        a.loss_pct,
        a.steps_per_min,
        a.last_kbps
    )
}

/// Bilerek kilitli bırakılan noktalar (2. tur, F3): kuyruk saniyede ≤ 3 ms, kayıpsız ve
/// denemesiz dolar; taban onunla birlikte kayar. Bu iz geniş hattaki yavaş RTT artışından
/// (`wide_link_slow_rtt_rise`) ayırt edilemez ve öncelik geniş hattındır. Beklenen: T023
/// öncesinden kötü olmaması.
const STILL_LOCKED_KBPS: [f64; 3] = [73.4, 89.4, 89.5];

/// Kilitli değil ama ortalama kuyruk ölçütü aşan noktalar (kbps, izin verilen ms): her yukarı
/// denemenin kuyruğu yavaş boşalır (49,7: 2 ms/s; 58,8–58,9: ≈ 20 ms/s). 2. turda deneme
/// kanıtının bekleme süresi uzadığı için (Wi-Fi duraksaması) araya erken adım girmiyor.
const SLOW_DRAIN_KBPS: [(f64, f64); 3] = [(49.7, 150.0), (58.8, 66.0), (58.9, 66.0)];

/// 49,6 kbps altında yukarı denemenin kayıp bedeli (puan): deneme iki kayıplı tur sürer ve
/// ≈ 16 s'de bir yinelenir. 1. turda ≤ 0,5'ti (eski taban geri alınıyordu; F1 yüzünden kalktı).
/// 10 dakikalık pencerede geçerlidir: [`DOUBT_ABORTS_MAX`] dolunca (≈ 12 dk) bu hatlar yeniden
/// kilitlenir ve kayıp T023 öncesi düzeye döner.
const PROBE_LOSS_COST: f64 = 2.0;

/// Kabul 2'nin tek yerden denetimi. `b`: kural kapalı.
fn check_steady(name: &str, cap: f64, b: &Steady, a: &Steady) {
    let is = |k: f64| (k - cap).abs() < 0.05;
    if STILL_LOCKED_KBPS.iter().any(|&k| is(k)) {
        assert!(
            a.mean_queue_ms <= b.mean_queue_ms + 1.0 && a.loss_pct <= b.loss_pct + 0.05,
            "{name} {cap} öncekinden kötü: {b:?} → {a:?}"
        );
    } else if let Some((_, max)) = SLOW_DRAIN_KBPS.iter().find(|(k, _)| is(*k)) {
        assert!(
            a.mean_queue_ms <= *max && a.loss_pct <= 0.1,
            "{name} {cap}: {a:?}"
        );
    } else if cap >= 50.0 {
        assert!(
            a.mean_queue_ms <= 60.0 && a.loss_pct <= 3.0,
            "{name} {cap}: {a:?}"
        );
    } else if cap > LOWEST_WIRE_KBPS + 0.05 {
        assert!(
            a.mean_queue_ms <= 120.0 && a.loss_pct <= 0.1,
            "{name} {cap}: {a:?}"
        );
    } else {
        let unavoidable = 100.0 * (1.0 - cap / LOWEST_WIRE_KBPS);
        assert!(
            a.loss_pct <= unavoidable + PROBE_LOSS_COST,
            "{name} {cap}: {a:?}"
        );
    }
}

/// Kabul 2: 45–95 kbps, 0,1 kbps adım, 10 dk. En alt kademenin sığdığı her noktada (≥ 50 kbps)
/// ortalama kuyruk ≤ 60 ms **ve** kayıp ≤ %3.
///
/// **Fiziksel sınır (ölçütten sapma):** 49,6 kbps altında 24 kbps kademesi bile sığmaz; kuyruk
/// dolu kalır. Orada denetleyiciden beklenen en alt kademede kalıp kaybı kaçınılmaz değere
/// (1 − hat/49,6) indirmektir. 49,7–49,9 kbps'te kuyruk boşalır ama saniyede yalnız 2–6 ms.
#[test]
fn standing_queue_is_drained_across_45_to_95_kbps() {
    println!("{T023_HEADER}");
    for i in 450..=950u32 {
        let cap = f64::from(i) / 10.0;
        let (b, a) = (
            steady(before_t023(), cap),
            steady(RateConfig::default(), cap),
        );
        if i % 10 == 0 {
            println!("{}", t023_row(cap, &b, &a));
        }
        check_steady("tarama", cap, &b, &a);
        // Salınım bugünkü üst sınırda kalır: yalnız ≥ 16 s aralıklı yukarı denemeler. (T023
        // kabul 4'ün 2/dk ölçütü bununla karşılanmaz; `up_hold_max_ms` ayarına bağlıdır.)
        assert!(a.steps_per_min <= 8.0, "{cap}: {a:?}");
    }
}

/// Kabul 2: kayıtlı beş kilit bandı adıyla. Kural kapalıyken (önce) her bantta en az bir nokta
/// kilitlidir (test kilidi gerçekten üretiyor); açıkken yalnız [`STILL_LOCKED_KBPS`] kilitli kalır.
#[test]
fn named_lock_bands_are_released() {
    println!("{T023_HEADER}");
    let bands: [(&str, u32, u32); 5] = [
        ("65,0–65,8", 650, 658),
        ("57,1–57,7", 571, 577),
        ("73,3–73,6", 733, 736),
        ("89,4", 894, 894),
        ("49,0–49,7", 490, 497),
    ];
    for (name, from, to) in bands {
        let mut locked_before = 0;
        for i in from..=to {
            let cap = f64::from(i) / 10.0;
            let b = steady(before_t023(), cap);
            let a = steady(RateConfig::default(), cap);
            println!("{}", t023_row(cap, &b, &a));
            if b.mean_queue_ms > 150.0 {
                locked_before += 1;
            }
            check_steady(name, cap, &b, &a);
            if cap <= LOWEST_WIRE_KBPS + 0.15 {
                assert!(
                    b.loss_pct > 10.0 && a.loss_pct <= 3.2,
                    "{name} {cap}: {a:?}"
                );
                assert_eq!(a.last_kbps, 24, "{name} {cap}");
            }
        }
        assert!(locked_before > 0, "{name}: kilit üretilmedi");
    }
}

/// Kural başka tampon derinliklerinde ve oynak karar aralığında da çalışır (kayıpsız derin
/// tampon: kanıt ancak ilk yukarı denemeden gelir, yakınsama uzar).
#[test]
fn standing_queue_is_drained_with_other_buffer_depths_and_jittered_ticks() {
    for limit in [100.0, 500.0, 1_000.0] {
        for cap in [57.4, 58.0, 65.4, 65.9, 73.5, 73.8, 74.4, 89.4] {
            let mut rng = Rng(7);
            let b = bottleneck_sim_with(
                RateConfig::default(),
                limit,
                T023_END_MS,
                |_| cap,
                || 1_000 + rng.next() % 101,
            );
            // Yakınsama payı 2 dk: kayıpsız derin tamponda ilk kanıt taban unutulunca gelir.
            let tail: Vec<f64> = b
                .trace
                .iter()
                .filter(|t| t.0 > 125_000)
                .map(|t| t.1)
                .collect();
            let mean = tail.iter().sum::<f64>() / tail.len() as f64;
            println!("tampon {limit} ms, {cap} kbps: ortalama kuyruk {mean:.0} ms");
            // 89,4 kbps kilitli kalır: [`STILL_LOCKED_KBPS`] ile aynı neden
            // (kuyruk saniyede ≈ 2–3 ms, kanıtsız dolar).
            if cap != 89.4 {
                assert!(mean <= 70.0, "{limit} {cap}: {mean}");
            }
        }
    }
}

/// Kabul 3: sınır kalkınca ilk yukarı adım, kilit bantlarında, önce/sonra. Mevcut sınırlar
/// (kısa ≤ 5 s, uzun ≤ 19 s) korunur.
#[test]
fn recovery_after_lock_band_bottleneck() {
    println!(
        "| hat kbps | darboğaz s | önce ilk adım ms | önce 64 kbps ms | sonra ilk adım ms | sonra 64 kbps ms |\n|---|---|---|---|---|---|"
    );
    for cap in [49.7, 57.4, 65.0, 65.5, 73.5, 89.4] {
        for (dur_s, bound) in [(10u64, 5_000u64), (25, 5_000), (60, 19_000), (300, 19_000)] {
            let end = (5 + dur_s) * 1_000;
            let measure = |cfg| {
                let b = bottleneck_sim_with(
                    cfg,
                    MODEL_QUEUE_LIMIT_MS,
                    end + 120_000,
                    |now| if now <= end { cap } else { 1_000.0 },
                    || 1_000,
                );
                let full = b.log.last().map(|l| l.0.saturating_sub(end));
                assert_eq!(b.c.current(), profile::quality(), "{cap} {dur_s}");
                (first_up_after(&b.log, end), full)
            };
            let b = measure(before_t023());
            let a = measure(RateConfig::default());
            println!(
                "| {cap} | {dur_s} | {:?} | {:?} | {:?} | {:?} |",
                b.0, b.1, a.0, a.1
            );
            assert!(a.0.is_none_or(|d| d <= bound), "{cap} {dur_s}: {a:?}");
        }
    }
}

/// Kabul 5: temiz hatta (RTT 40 ms, 0–25 ms oynama, tek tük kayıp) 10 dk: hiç değişiklik yok.
#[test]
fn clean_link_stays_on_the_top_rung_for_10_minutes() {
    for seed in 1..=8u64 {
        let mut rng = Rng(seed);
        let mut c = RateController::new(RateConfig::default());
        let (mut sent, mut lost) = (0u64, 0u64);
        let log = drive(&mut c, 600, |_| {
            sent += 50;
            // ≈ %0,2 kayıp.
            lost += u64::from(rng.next().is_multiple_of(10));
            RateInput {
                report: Some(report(0)),
                path: Some(PathStats {
                    rtt_us: 40_000 + (rng.next() % 25_000) as u32,
                    min_rtt_us: 40_000,
                    sent_packets: sent,
                    lost_packets: lost,
                    ..PathStats::default()
                }),
            }
        });
        assert!(log.is_empty(), "tohum {seed}: {log:?}");
        assert_eq!(c.current(), profile::quality());
    }
    // Aynı şey darboğaz modelinde geniş hatta.
    for cap in [90.0, 95.0, 200.0, 1_000.0] {
        let b = bottleneck_sim(T023_END_MS, |_| cap, || 1_000);
        assert!(b.log.is_empty(), "{cap}: {:?}", b.log);
    }
}

/// İyi hatta davranış değişmez: yol değişimi (RTT bir kez sıçrar, sonra düz; geç kalan paketler
/// karşının raporunda kayıp görünür ama yerel yol kaybı yoktur) kalıcı kuyruk sayılmaz — karar
/// dizisi kural kapalıyken olanla birebir aynıdır.
#[test]
fn route_change_is_not_a_standing_queue() {
    for jump_ms in [60u32, 80, 120, 200, 400] {
        for seed in 1..=8u64 {
            let run = |cfg| {
                let mut rng = Rng(seed);
                let mut c = RateController::new(cfg);
                let log = drive(&mut c, 600, |now| {
                    let jumped = now >= 60_000;
                    RateInput {
                        report: Some(report(if now == 60_000 { 60 } else { 0 })),
                        path: Some(PathStats {
                            rtt_us: 40_000
                                + if jumped { jump_ms * 1_000 } else { 0 }
                                + (rng.next() % 15_000) as u32,
                            min_rtt_us: 40_000,
                            sent_packets: now / 20,
                            ..PathStats::default()
                        }),
                    }
                });
                (log, c.stats())
            };
            let (before, _) = run(before_t023());
            let (after, stats) = run(RateConfig::default());
            assert_eq!(before, after, "+{jump_ms} ms tohum {seed}");
            assert_eq!(stats.standing_steps, 0);
            // Küçük sıçramada (60 ms) hiç değişiklik olmaz.
            assert!(after.last().is_none_or(|l| l.1 == profile::quality()));
        }
    }
    // Olağan (sıfır olmayan) kayıpla da: tek tük kayıp paket kanıt değildir.
    println!("{WIDE_HEADER}");
    for p in [0.002, 0.01] {
        wide_not_worse(
            &format!("yol +100 ms, kayıp %{}", p * 100.0),
            1_200,
            &route_change(p),
        );
    }
}

/// Yanlış kanıt aşağıda tutmaz: geniş ama %2 rastgele kayıplı hatta yol değişimi (+100 ms;
/// yerel kayıp sıçraması kanıt sayılır). T023 öncesinde de 24 kbps'e inilir ve taban 30 s'de öğrenilir;
/// T023 bunu en çok [`FLOOR_HOLD_OWN_SAMPLES`] örnek (30 s) uzatır.
#[test]
fn false_evidence_costs_at_most_the_floor_hold() {
    for seed in 1..=8u64 {
        let last_low = |cfg| {
            let mut rng = Rng(seed);
            let mut c = RateController::new(cfg);
            let (mut sent, mut lost) = (0u64, 0u64);
            let log = drive(&mut c, 600, |now| {
                sent += 50;
                lost += (0..50).filter(|_| rng.next().is_multiple_of(50)).count() as u64;
                RateInput {
                    report: Some(report(0)),
                    path: Some(PathStats {
                        rtt_us: if now >= 60_000 { 140_000 } else { 40_000 },
                        min_rtt_us: 40_000,
                        sent_packets: sent,
                        lost_packets: lost,
                        ..PathStats::default()
                    }),
                }
            });
            // 40 kbps'in altından son çıkış anı.
            log.iter()
                .zip(log.iter().skip(1))
                .rfind(|(a, b)| a.1.bitrate_bps < 40_000 && b.1.bitrate_bps >= 40_000)
                .map(|(_, b)| b.0)
                .unwrap()
        };
        let (b, a) = (last_low(before_t023()), last_low(RateConfig::default()));
        println!("tohum {seed}: düşük kademeden çıkış önce {b} ms, sonra {a} ms");
        assert!(a <= b + u64::from(FLOOR_HOLD_OWN_SAMPLES) * 1_000 + 2_000);
    }
}

/// Hattı başka trafik dolduruyorsa (kuyruk bizim değil; 60–240. s, testere dişi 60–220 ms)
/// T023 ortalama bitrate'i belirgin düşürmez ve trafik bitince en üst kademeye dönülür.
#[test]
fn foreign_queue_costs_little_quality() {
    for period_s in [4u64, 10, 25] {
        let run = |cfg| {
            let mut kbps = 0u64;
            let mut c = RateController::new(cfg);
            for s in 1..=400u64 {
                let foreign = if (60..240).contains(&s) {
                    60 + (s % period_s) * 160 / period_s
                } else {
                    0
                };
                let _ = c.tick(
                    s * 1_000,
                    &RateInput {
                        report: Some(report(0)),
                        path: Some(PathStats {
                            rtt_us: 40_000 + foreign as u32 * 1_000,
                            min_rtt_us: 40_000,
                            sent_packets: s * 50,
                            ..PathStats::default()
                        }),
                    },
                );
                if (60..240).contains(&s) {
                    kbps += u64::from(c.current().bitrate_bps / 1_000);
                }
            }
            assert_eq!(c.current(), profile::quality());
            kbps as f64 / 180.0
        };
        let (b, a) = (run(before_t023()), run(RateConfig::default()));
        println!("yabancı kuyruk, dönem {period_s} s: önce {b:.1} kbps, sonra {a:.1} kbps");
        assert!(a >= b * 0.95, "dönem {period_s} s: {b} → {a}");
    }
    // Olağan (sıfır olmayan) kayıpla da.
    println!("{WIDE_HEADER}");
    for (lo, hi) in [(80, 120), (60, 220)] {
        for p in [0.002, 0.01] {
            wide_not_worse(
                &format!("indirme {lo}–{hi} ms, kayıp %{}", p * 100.0),
                300,
                &foreign_download(lo, hi, p),
            );
        }
    }
}

/// Kural adım adım: kanıt (deneme kuyruğu yükseltti) + düşmeyen kuyruk →
/// [`PROBE_EVIDENCE_HOLD_MS`] sonra bir kademe;
/// kanıt harcanır, ikinci adım gelmez. Hızla boşalan kuyrukta ve kanıtsız düz kuyrukta adım yok.
#[test]
fn standing_step_needs_evidence_and_a_queue_that_does_not_fall() {
    // 64 → 48 (atım), temiz, 64'e deneme, kuyrukla kesilir (48).
    let probed = || {
        let mut s = Script::new();
        assert!(s.at(2_000, 0, true).is_some());
        s.hold(3_000, 3_000, 0);
        assert_eq!(s.at(4_000, 0, false).map(|p| p.bitrate_bps), Some(64_000));
        assert_eq!(s.at(5_000, 200, false).map(|p| p.bitrate_bps), Some(48_000));
        s
    };
    let mut s = probed();
    s.hold(6_000, 12_000, 200);
    assert_eq!(s.bitrate(), 48_000, "7 s dolmadan adım");
    let failures = s.c.stats().probe_failures;
    assert_eq!(
        s.at(13_000, 199, false).map(|p| p.bitrate_bps),
        Some(32_000)
    );
    assert_eq!(s.c.stats().standing_steps, 1);
    assert_eq!(
        s.c.stats().probe_failures,
        failures,
        "deneme iki kez sayıldı"
    );
    // Adım işe yaramadı (RTT düz): kuyruk bizim değil, ikinci adım yok.
    s.hold(14_000, 29_000, 199);
    assert_eq!(s.bitrate(), 32_000);
    assert_eq!(s.c.stats().standing_steps, 1);

    // Boşalıyor (saniyede 40 ms): adım yok.
    let mut s = probed();
    for (k, q) in [200u32, 160, 120, 80, 40, 0].into_iter().enumerate() {
        let _ = s.at(6_000 + k as u64 * 1_000, q, false);
    }
    assert_eq!(s.c.stats().standing_steps, 0);

    // Kanıtsız düz kuyruk (yol değişimi): yalnız eski kuralın tek adımı.
    let mut s = Script::new();
    s.hold(2_000, 5_000, 0);
    s.hold(6_000, 30_000, 150);
    assert_eq!(s.bitrate(), 48_000);
    assert_eq!(s.c.stats().standing_steps, 0);
}

/// T023 sabitleri testle sabitlenir (değiştiren ölçümü yenilesin); kırpma güvenli kalır.
#[test]
fn t023_constants_are_pinned() {
    let c = RateConfig::default();
    assert_eq!(
        (c.standing_hold_ms, c.standing_queue_ms, c.standing_drain_ms),
        (3_000, 60, 6_000)
    );
    assert_eq!(c, c.clamped());
    assert_eq!(FLOOR_HOLD_OWN_SAMPLES, 30);
    assert_eq!(DOUBT_ABORTS_MAX, 40);
    assert_eq!(FLOOR_DOUBT_PROBE_MS, 3_000);
    assert_eq!(LOSS_SURGE_PERMILLE, 80);
    assert_eq!(PROBE_EVIDENCE_HOLD_MS, 7_000);
    assert_eq!(FLOOR_TREND_US, 10_000);
    assert_eq!(FLOOR_REGAINED_MS, 10);
    // Yukarı bekleme süreleri T023'te değişmedi.
    assert_eq!((c.up_hold_ms, c.up_hold_max_ms), (2_000, 16_000));
    let wild = RateConfig {
        standing_hold_ms: u32::MAX,
        standing_queue_ms: 0,
        standing_drain_ms: 0,
        ..c
    }
    .clamped();
    assert_eq!(
        (
            wild.standing_hold_ms,
            wild.standing_queue_ms,
            wild.standing_drain_ms
        ),
        (60_000, 5, 1_000)
    );
}

/// Karar girdisi (kod değil ölçüm): kabul 4'ün "≤ 2 basamak/dk" ölçütü ile kabul 3'ün
/// toparlanma süresi aynı ayara (`up_hold_max_ms`) bağlıdır. Tablo iki değeri yan yana verir.
#[test]
#[ignore = "ölçüm tablosu: --ignored --nocapture ile elle koşulur"]
fn up_hold_max_trade_off_table() {
    println!(
        "| up_hold_max s | en çok basamak/dk (50–89 kbps) | 300 s darboğazdan sonra en geç ilk adım s |\n|---|---|---|"
    );
    for hold_s in [16u32, 32, 60, 90] {
        let cfg = RateConfig {
            up_hold_max_ms: hold_s * 1_000,
            ..RateConfig::default()
        };
        let (mut steps, mut slowest) = (0.0f64, 0u64);
        for cap in 50..=89u32 {
            let cap = f64::from(cap);
            steps = steps.max(steady(cfg, cap).steps_per_min);
            let b = bottleneck_sim_with(
                cfg,
                MODEL_QUEUE_LIMIT_MS,
                500_000,
                |now| if now <= 305_000 { cap } else { 1_000.0 },
                || 1_000,
            );
            slowest = slowest.max(first_up_after(&b.log, 305_000).unwrap_or(0));
        }
        println!("| {hold_s} | {steps:.1} | {:.0} |", slowest as f64 / 1e3);
    }
}

// ---------------------------------------------------------------------------------------
// T023 2. tur: geniş hat T023 öncesinden kötü olmaz (açık çevrim izler)
// ---------------------------------------------------------------------------------------

/// Bir saniyenin yol durumu: temel RTT üstü gecikme (ms) ve paket kaybı olasılığı.
type WideTick = (u32, f64);

#[derive(Debug, Clone, Copy)]
struct Wide {
    mean_kbps: f64,
    low24_pct: f64,
    /// En uzun kesintisiz ≤ 32 kbps süresi (s; 200 tohumun en büyüğü).
    longest_low_s: u64,
    /// 200 tohumun ortalaması.
    longest_low_mean_s: f64,
}

const WIDE_SEEDS: u64 = 200;

/// Geniş hat: RTT ve kayıp bizim bitrate'imize **tepki vermez**. 1 s tur, 50 paket/s, bağımsız
/// kayıp; aynı tohumda iki denetleyici aynı izi görür. Dönüş: (tohum başına kbps, özet).
fn wide_run(
    cfg: RateConfig,
    from_s: u64,
    to_s: u64,
    trace: &dyn Fn(u64, &mut Rng) -> WideTick,
) -> (Vec<f64>, Wide) {
    let mut means = Vec::new();
    let (mut low24, mut longest, mut longest_sum) = (0u64, 0u64, 0u64);
    for seed in 1..=WIDE_SEEDS {
        let mut rng = Rng(seed);
        let mut c = RateController::new(cfg);
        let (mut sent, mut lost) = (0u64, 0u64);
        let (mut sum, mut run, mut best) = (0u64, 0u64, 0u64);
        for s in 1..=to_s {
            let (extra, p) = trace(s, &mut rng);
            let bad = (0..50)
                .filter(|_| (rng.next() >> 11) as f64 / (1u64 << 53) as f64 <= p)
                .count() as u16;
            sent += 50;
            lost += u64::from(bad);
            let _ = c.tick(
                s * 1_000,
                &RateInput {
                    report: Some(ReceiverReport {
                        interval_ms: 1000,
                        expected: 50,
                        received: 50 - bad,
                        ..ReceiverReport::default()
                    }),
                    path: Some(PathStats {
                        rtt_us: 40_000 + extra * 1_000 + (rng.next() % 5_000) as u32,
                        min_rtt_us: 40_000,
                        sent_packets: sent,
                        lost_packets: lost,
                        ..PathStats::default()
                    }),
                },
            );
            if s <= from_s {
                continue;
            }
            let kbps = u64::from(c.current().bitrate_bps / 1000);
            sum += kbps;
            low24 += u64::from(kbps == 24);
            run = if kbps <= 32 { run + 1 } else { 0 };
            best = best.max(run);
        }
        means.push(sum as f64 / (to_s - from_s) as f64);
        longest = longest.max(best);
        longest_sum += best;
    }
    let n = WIDE_SEEDS as f64;
    let w = Wide {
        mean_kbps: means.iter().sum::<f64>() / n,
        low24_pct: 100.0 * low24 as f64 / (n * (to_s - from_s) as f64),
        longest_low_s: longest,
        longest_low_mean_s: longest_sum as f64 / n,
    };
    (means, w)
}

const WIDE_HEADER: &str = "| geniş hat izi | önce kbps | önce 24 kbps % | önce en uzun ≤32 (en çok/ort.) s | sonra kbps | sonra 24 kbps % | sonra en uzun ≤32 s | >1 kbps kötü tohum |\n|---|---|---|---|---|---|---|---|";

/// Aynı iz, önce/sonra; tablo satırını yazar.
fn wide_compare(
    name: &str,
    from_s: u64,
    to_s: u64,
    trace: &dyn Fn(u64, &mut Rng) -> WideTick,
) -> (Wide, Wide, usize) {
    let (mb, b) = wide_run(before_t023(), from_s, to_s, trace);
    let (ma, a) = wide_run(RateConfig::default(), from_s, to_s, trace);
    let worse = mb.iter().zip(&ma).filter(|(b, a)| **a < **b - 1.0).count();
    println!(
        "| {name} | {:.1} | {:.1} | {}/{:.0} | {:.1} | {:.1} | {}/{:.0} | {worse}/{WIDE_SEEDS} |",
        b.mean_kbps,
        b.low24_pct,
        b.longest_low_s,
        b.longest_low_mean_s,
        a.mean_kbps,
        a.low24_pct,
        a.longest_low_s,
        a.longest_low_mean_s
    );
    (b, a, worse)
}

fn route_change(p: f64) -> impl Fn(u64, &mut Rng) -> WideTick {
    move |s, _| (if s >= 60 { 100 } else { 0 }, p)
}

/// Başka cihazın indirmesi: 60–240. s, kuyruk `lo..=hi` ms arasında rastgele.
fn foreign_download(lo: u32, hi: u32, p: f64) -> impl Fn(u64, &mut Rng) -> WideTick {
    move |s, rng| {
        let q = lo + (rng.next() % u64::from(hi - lo + 1)) as u32;
        (if (60..240).contains(&s) { q } else { 0 }, p)
    }
}

/// Wi-Fi duraksaması: her saniye `start` olasılıkla 2–8 s süren +60–150 ms.
fn wifi_stalls(start: f64) -> impl Fn(u64, &mut Rng) -> WideTick {
    let left = std::cell::Cell::new((0u64, 0u32));
    move |s, rng| {
        if s == 1 {
            left.set((0, 0));
        }
        let (mut n, mut q) = left.get();
        if n == 0 && ((rng.next() >> 11) as f64 / (1u64 << 53) as f64) < start {
            n = 2 + rng.next() % 7;
            q = 60 + (rng.next() % 91) as u32;
        }
        let out = if n > 0 { q } else { 0 };
        left.set((n.saturating_sub(1), q));
        (out, 0.0)
    }
}

/// Geniş hat sınırları. Ölçütler (200 tohum): ortalama en çok 0,5 kbps düşük; 24 kbps'te süre en
/// çok 1,5 puan fazla; en uzun ≤ 32 kbps dönemi en çok bir taban tutması
/// ([`FLOOR_HOLD_OWN_SAMPLES`] = 30 s) + 5 s uzun; tohumların en çok %15'i > 1 kbps kötü.
/// Neden bu paylar: gerçek kayıp sıçraması + yüksek RTT bir kez yanlış kanıt üretebilir ve
/// bedeli bir taban tutmasıdır; tekrarlayan bir tutma bu sınırların hepsini aşar.
fn wide_not_worse(name: &str, to_s: u64, trace: &dyn Fn(u64, &mut Rng) -> WideTick) {
    let (b, a, worse) = wide_compare(name, 60, to_s, trace);
    assert!(a.mean_kbps >= b.mean_kbps - 0.5, "{name}: {b:?} → {a:?}");
    assert!(a.low24_pct <= b.low24_pct + 1.5, "{name}: {b:?} → {a:?}");
    assert!(
        a.longest_low_s <= b.longest_low_s + u64::from(FLOOR_HOLD_OWN_SAMPLES) + 5,
        "{name}: {b:?} → {a:?}"
    );
    assert!(worse as u64 * 100 <= WIDE_SEEDS * 15, "{name}: {worse}");
}

/// F1: yol değişimi + sürekli kayıp düşük kademeye çivilemez (1. turda %8 kayıpta 24,7 kbps,
/// 1139 s). Kaybın sonradan kalıcı artması da (deneme kaybı sanılmasın) sınırdadır.
#[test]
fn wide_link_route_change_with_loss() {
    println!("{WIDE_HEADER}");
    for p in [0.002, 0.02, 0.05, 0.08] {
        wide_not_worse(
            &format!("yol +100 ms, kayıp %{}", p * 100.0),
            1_200,
            &route_change(p),
        );
    }
    wide_not_worse("yol +100 ms, kayıp %2 → %15", 1_200, &|s, _| {
        let p = if s < 180 { 0.02 } else { 0.15 };
        (if s >= 60 { 100 } else { 0 }, p)
    });
}

/// F1'in kesin sınırı, düşmanca iz: kayıp patlamasının ritmi yukarı denemelerimize denk gelir
/// (tek turluk kayıp denemeyi kesebilseydi 819 s altta kalıyordu). Burada kanıt gerçekten
/// yanıltıcıdır; sınır daha geniştir ama süre yine sınırlıdır.
#[test]
fn wide_link_loss_bursts_in_step_with_our_probes() {
    println!("{WIDE_HEADER}");
    for (period, len) in [(18u64, 1u64), (19, 1), (18, 3), (19, 3), (22, 3)] {
        let name = format!("yol +100 ms, {period} s'de bir {len} s %30 kayıp");
        let (b, a, _) = wide_compare(&name, 60, 1_200, &move |s, _| {
            let p = if s % period < len { 0.3 } else { 0.0 };
            (if s >= 60 { 100 } else { 0 }, p)
        });
        assert!(a.mean_kbps >= b.mean_kbps - 3.5, "{name}: {b:?} → {a:?}");
        assert!(a.longest_low_s <= 150, "{name}: {b:?} → {a:?}");
    }
}

/// F1'in kesin sınırı, en kötü durum: hat **her** yukarı denememizde iki tur %20 kaybeder
/// (denemeyi izleyen düşman). Kural kapalıyken bu iz aşağıda tutmaz; açıkken en çok
/// [`DOUBT_ABORTS_MAX`] deneme kesilir, sonra hat yükselir ve bir daha çivilenmez.
#[test]
fn doubted_floor_aborts_are_bounded() {
    let run = |cfg| {
        let mut c = RateController::new(cfg);
        let (mut sent, mut lost, mut since_up, mut prev) = (0u64, 0u64, 9u64, 64_000u32);
        let (mut run, mut longest, mut tail_low) = (0u64, 0u64, 0u64);
        for s in 1..=3_000u64 {
            // 60. s: yol +100 ms; 61. s: gerçek bir kayıp sıçraması (yanlış kanıt).
            let bad = if s == 62 || (s > 62 && since_up < 2) {
                10
            } else {
                0
            };
            sent += 50;
            lost += bad;
            let _ = c.tick(
                s * 1_000,
                &RateInput {
                    report: Some(report(bad as u32 * 20)),
                    path: Some(PathStats {
                        rtt_us: if s >= 60 { 140_000 } else { 40_000 },
                        min_rtt_us: 40_000,
                        sent_packets: sent,
                        lost_packets: lost,
                        ..PathStats::default()
                    }),
                },
            );
            let now = c.current().bitrate_bps;
            since_up = if now > prev { 0 } else { since_up + 1 };
            prev = now;
            run = if now <= 32_000 { run + 1 } else { 0 };
            longest = longest.max(run);
            tail_low += u64::from(s > 1_500 && now <= 32_000);
        }
        (longest, tail_low)
    };
    let (b, a) = (run(before_t023()), run(RateConfig::default()));
    println!(
        "deneme izleyen kayıp: en uzun ≤ 32 kbps (s), 1500. s sonrası düşük süre: önce {b:?}, sonra {a:?}"
    );
    assert!(a.0 <= 900 && a.1 <= b.1, "{b:?} → {a:?}");
}

/// F2: başka cihazın indirmesi + olağan kayıp bizi aşağı çekmez.
#[test]
fn wide_link_foreign_download_with_loss() {
    println!("{WIDE_HEADER}");
    for (lo, hi) in [(80, 120), (60, 220)] {
        for p in [0.0, 0.002, 0.01] {
            wide_not_worse(
                &format!("indirme {lo}–{hi} ms, kayıp %{}", p * 100.0),
                300,
                &foreign_download(lo, hi, p),
            );
        }
    }
}

/// F3: yavaş RTT artışı (1 ms/s, 200 s, kayıpsız) hiç kademe düşürmez.
#[test]
fn wide_link_slow_rtt_rise() {
    println!("{WIDE_HEADER}");
    let (b, a, _) = wide_compare("RTT 1 ms/s artıyor, 200 s", 60, 600, &|s, _| {
        ((s.clamp(60, 260) - 60) as u32, 0.0)
    });
    assert_eq!((b.mean_kbps, a.mean_kbps), (64.0, 64.0));
}

/// F4: birkaç saniyelik Wi-Fi duraksaması denemeye denk gelince kilit sayılmaz.
#[test]
fn wide_link_wifi_stalls() {
    println!("{WIDE_HEADER}");
    for start in [0.03, 0.08] {
        wide_not_worse(
            &format!("Wi-Fi duraksaması %{}/s", start * 100.0),
            600,
            &wifi_stalls(start),
        );
    }
}

/// Kanıt eşiği `queue_delay_congested_ms` (80 ms): 70 ms'lik kuyrukta atım kanıt değildir,
/// 85 ms'de kanıttır.
#[test]
fn loss_evidence_needs_a_congested_queue() {
    for (queue_ms, steps) in [(70, 0), (85, 1)] {
        let mut s = Script::new();
        s.hold(2_000, 5_000, 0);
        let _ = s.at(6_000, queue_ms, true);
        s.hold(7_000, 15_000, queue_ms);
        assert_eq!(s.c.stats().standing_steps, steps, "{queue_ms} ms");
    }
}

/// Kuyruk temizlenince (≤ 30 ms) kanıt biter: sonra gelen düz kuyruk (başkasının) adım attırmaz.
#[test]
fn clear_queue_disarms_the_standing_step() {
    let mut s = Script::new();
    s.hold(2_000, 5_000, 0);
    let _ = s.at(6_000, 100, true);
    // Tek temiz tur: yeni yukarı deneme (yeni kanıt) başlamaz.
    let _ = s.at(7_000, 20, false);
    s.hold(8_000, 25_000, 70);
    assert_eq!(s.c.stats().standing_steps, 0);
}

/// Kendi kuyruğumuz bitince sahiplik de biter: sonraki yol değişiminde taban kural kapalıyken
/// olduğu kadar çabuk öğrenilir (30 s uzamaz).
#[test]
fn ownership_ends_when_the_queue_is_gone() {
    let back_to_top = |cfg| {
        let mut s = Script::new();
        s.c = RateController::new(cfg);
        s.hold(1_000, 5_000, 0);
        let _ = s.at(6_000, 100, true);
        s.hold(7_000, 90_000, 0);
        assert_eq!(s.bitrate(), 64_000);
        let mut t = 90_000;
        let mut low_until = 0;
        while t < 240_000 {
            t += 1_000;
            let _ = s.at(t, 100, false);
            if s.bitrate() < 64_000 {
                low_until = t;
            }
        }
        assert_eq!(s.bitrate(), 64_000);
        low_until
    };
    assert_eq!(
        back_to_top(before_t023()),
        back_to_top(RateConfig::default())
    );
}
