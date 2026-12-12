//! Deterministik pipeline simülasyonu (thread'siz, sim saati): örnek sürekliliği, susma
//! sözleşmesi (T003-D4), PTT, bayat ses (T001-Y1 TX), kayma + gerçek rubato (T003-D5),
//! encoder parametreleri, genişleme noktaları, kayıp + FEC.
//!
//! Sıcak yol (`SimCall::step`) `rt_section` içindedir; debug'da `AllocDisabler` küresel
//! ayırıcıdır, bir allocation süreci durdurur (kanarya: [`alloc_guard_is_armed`]).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_core::audio::{AudioFrame, SampleFormat};
use sv_core::pipeline::{
    EncoderParams, NoiseSuppressor, NsMode, PipelineCommand, PttConfig, RxChain, RxContext,
    RxStage, StageStatus, TxChain, TxContext, TxStage,
};
use sv_engine::pipeline::tx::SILENCE_REPEATS;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const CANARY_ENV: &str = "SV_ENGINE_SIM_ALLOC_CANARY";
const RATE: usize = 48_000;
const WIN: usize = 480; // 10 ms

/// Alt süreçte [`alloc_guard_is_armed`] çalıştırır; ortam değişkeni yoksa hiçbir şey yapmaz.
#[test]
fn alloc_canary() {
    if std::env::var_os(CANARY_ENV).is_some() {
        let v = sv_audio_io::processor::rt_section(|| std::hint::black_box(vec![1u8; 64]));
        println!("CANARY-SURVIVED {}", v.len());
    }
}

/// "0 allocation" kanıtının kendisi: koruma altında allocation süreci durdurmalı.
#[cfg(debug_assertions)]
#[test]
fn alloc_guard_is_armed() {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args(["--exact", "alloc_canary", "--nocapture", "--test-threads=1"])
        .env(CANARY_ENV, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "kanarya hayatta kaldı: {stdout} {stderr}"
    );
    assert!(!stdout.contains("CANARY-SURVIVED"), "{stdout}");
    assert!(stdout.contains("alloc_canary"), "{stdout} {stderr}");
}

fn sine(amplitude: f32) -> FakeSignal {
    FakeSignal::Sine {
        freq_hz: 440.0,
        amplitude,
    }
}

/// İlk `from` örnekten sonra RMS'i `thr`'yi aşan ilk 10 ms pencerenin indeksi.
fn first_loud_window(out: &[f32], from: usize, thr: f64) -> Option<usize> {
    window_rms(out.get(from..)?, WIN)
        .iter()
        .position(|r| *r > thr)
        .map(|i| i + from / WIN)
}

#[test]
fn continuity_44k1_stereo_i16_capture_to_48k_stereo_render() {
    let mut sim = SimCall::new(SimConfig {
        cap_fmt: fmt(44_100, 2, SampleFormat::I16),
        ren_fmt: F48_STEREO,
        signal: sine(0.3),
        tap_seconds: 6,
        ..SimConfig::default()
    });
    sim.run_ms(5_000);
    let out = sim.drain_tap();
    let s = sim.metrics.snapshot();
    let rc = sim.ren_metrics.counters();
    // Kararlı bölge: ilk 500 ms (tamponlama) hariç.
    let steady = &out[RATE / 2..];
    let (f, level) = peak_tone(steady, RATE as f64, 440.0, 3.0);
    assert!((0.27..0.33).contains(&level), "ton düzeyi {level} @ {f} Hz");
    let wins = window_rms(steady, WIN);
    let min = wins.iter().copied().fold(f64::MAX, f64::min);
    let max = wins.iter().copied().fold(0.0, f64::max);
    assert!(
        min > 0.18 && max < 0.25,
        "kesinti/sıçrama: 10 ms RMS {min}..{max}"
    );
    assert_eq!(s.rx_concealed, 0);
    assert_eq!(s.rx_render_dropped, 0);
    assert_eq!(s.rx_late + s.rx_overflow_dropped + s.rx_rebuffers, 0);
    assert_eq!(s.tx_encode_errors + s.rx_decode_errors, 0);
    assert!((245..=251).contains(&s.tx_frames), "{}", s.tx_frames);
    assert_eq!(rc.underruns, 0, "{rc:?}");
    assert_eq!(s.tx_hist.count(), s.tx_frames);
    assert!(s.rx_hist.count() >= s.rx_frames - 1);
    // Her frame'de en çok bir ağ uyandırması (CLAUDE.md onaylı istisna).
    let wakes = sim.net_wake.count.load(Ordering::Relaxed);
    assert!(wakes <= s.tx_frames && wakes > 0, "{wakes}");
}

#[test]
fn mute_sends_repeated_silence_and_no_plc() {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        tap_seconds: 4,
        ..SimConfig::default()
    });
    sim.run_ms(1_000);
    sim.tx_cmd(PipelineCommand::SetMuted(true));
    sim.run_ms(1_000);
    sim.tx_cmd(PipelineCommand::SetMuted(false));
    sim.run_ms(1_000);
    let sent = sim.sent();
    let silence: Vec<_> = sent.iter().filter(|p| p.silence).collect();
    assert_eq!(silence.len(), usize::from(SILENCE_REPEATS), "{silence:?}");
    let (sseq, sts) = (silence[0].seq, silence[0].ts);
    assert!(silence.iter().all(|p| p.seq == sseq && p.ts == sts));
    assert!(silence.iter().all(|p| p.payload_len == 0));
    // Tekrarlar ardışık frame'lerde.
    for w in silence.windows(2) {
        assert_eq!(w[1].at_us - w[0].at_us, 20_000);
    }
    let pos = sent.iter().position(|p| p.silence).unwrap();
    let before = sent[pos - 1];
    let after = sent[pos + usize::from(SILENCE_REPEATS)];
    assert!(!before.silence && !after.silence);
    // Sıra numarası yalnız gönderilen pakette artar; zaman damgası gerçek zamanla ilerler.
    assert_eq!(sseq, before.seq.wrapping_add(1));
    assert_eq!(after.seq, sseq.wrapping_add(1));
    assert_eq!(sts, before.ts.wrapping_add(960));
    let gap = after.ts.wrapping_sub(sts);
    assert!((47_000..=49_000).contains(&gap), "ts boşluğu {gap}");

    let s = sim.metrics.snapshot();
    assert_eq!(s.rx_concealed, 0, "susma PLC çalıştırmamalı");
    assert_eq!(s.rx_fec_recovered, 0);
    assert!(s.rx_silence_frames > 0);
    assert_eq!(s.tx_silence_packets, u64::from(SILENCE_REPEATS));

    let out = sim.drain_tap();
    // Susma ortası (1,3–1,9 s): sessiz.
    let mid = rms(&out[RATE * 13 / 10..RATE * 19 / 10]);
    assert!(mid < 1e-3, "susmada ses var: {mid}");
    // Konuşma yeniden başlayınca ses gelir.
    let tail = rms(&out[RATE * 25 / 10..RATE * 29 / 10]);
    assert!(tail > 0.18, "{tail}");
}

/// Kayıp SILENCE paketleri cümle başını kırpmamalı (T003-D4): susma paketlerinin hepsi
/// kaybolsa da konuşmanın yeniden başladığı an, kayıpsız duruma göre en çok bir frame
/// (20 ms) farklıdır ve konuşma süresi kısalmaz.
#[test]
fn lost_silence_packets_do_not_clip_talkspurt_start() {
    fn run(drop_silence: bool) -> (Vec<f32>, sv_engine::pipeline::PipelineSnapshot) {
        let mut sim = SimCall::new(SimConfig {
            signal: sine(0.3),
            tap_seconds: 4,
            link: LinkConfig {
                drop: drop_silence.then_some((|p: &SentInfo, _| p.silence) as DropFn),
                ..LinkConfig::default()
            },
            ..SimConfig::default()
        });
        sim.run_ms(1_000);
        sim.tx_cmd(PipelineCommand::SetMuted(true));
        sim.run_ms(1_000);
        sim.tx_cmd(PipelineCommand::SetMuted(false));
        sim.run_ms(1_500);
        (sim.drain_tap(), sim.metrics.snapshot())
    }
    let (base, sb) = run(false);
    let (lossy, sl) = run(true);
    let from = RATE * 2;
    let b = first_loud_window(&base, from, 0.1).unwrap();
    let l = first_loud_window(&lossy, from, 0.1).unwrap();
    assert!(
        l <= b + 2,
        "kayıplı başlangıç {l} > kayıpsız {b} + 2 pencere"
    );
    let count = |x: &[f32]| {
        window_rms(&x[from..RATE * 3], WIN)
            .iter()
            .filter(|r| **r > 0.1)
            .count()
    };
    let (cb, cl) = (count(&base), count(&lossy));
    assert!(cl + 2 >= cb, "konuşma kırpıldı: {cl} < {cb}");
    assert_eq!(sb.rx_concealed, 0);
    // Tüm SILENCE paketleri kaybolursa susma, ağ kaybı gibi görünür: PLC sınırlıdır.
    assert!(sl.rx_concealed <= 10, "{}", sl.rx_concealed);
}

/// Kısa susmalar (60, 120, 180 ms; REVIEW T005-B10): SILENCE 2–3 kez aynı (seq, ts) ile
/// gider, sonraki ses paketinin zaman damgası susma süresi kadar ilerler; SILENCE paketlerinin
/// hepsi kaybolsa da konuşmanın yeniden başlangıcı kırpılmaz ve gecikmez.
#[test]
fn short_silences_with_lost_silence_packets_do_not_clip_restart() {
    type Run = (
        Vec<SentInfo>,
        Vec<f32>,
        sv_engine::pipeline::PipelineSnapshot,
    );
    fn run(silence_ms: u64, drop_silence: bool) -> Run {
        let mut sim = SimCall::new(SimConfig {
            signal: sine(0.3),
            tap_seconds: 3,
            link: LinkConfig {
                drop: drop_silence.then_some((|p: &SentInfo, _| p.silence) as DropFn),
                ..LinkConfig::default()
            },
            ..SimConfig::default()
        });
        sim.run_ms(1_000);
        sim.tx_cmd(PipelineCommand::SetMuted(true));
        sim.run_ms(silence_ms);
        sim.tx_cmd(PipelineCommand::SetMuted(false));
        sim.run_ms(1_000);
        let snap = sim.metrics.snapshot();
        (sim.sent(), sim.drain_tap(), snap)
    }
    for silence_ms in [60u64, 120, 180] {
        let (sent, base, sb) = run(silence_ms, false);
        let silence: Vec<_> = sent.iter().filter(|p| p.silence).collect();
        assert!(
            (2..=usize::from(SILENCE_REPEATS)).contains(&silence.len()),
            "{silence_ms} ms: {} SILENCE",
            silence.len()
        );
        let (sseq, sts) = (silence[0].seq, silence[0].ts);
        assert!(silence.iter().all(|p| p.seq == sseq && p.ts == sts));
        let pos = sent.iter().position(|p| p.silence).unwrap();
        let before = sent[pos - 1];
        let after = *sent[pos..].iter().find(|p| !p.silence).unwrap();
        assert_eq!(sseq, before.seq.wrapping_add(1));
        assert_eq!(
            after.seq,
            sseq.wrapping_add(1),
            "seq yalnız gönderimde artar"
        );
        assert_eq!(sts, before.ts.wrapping_add(960));
        // ts gerçek zamanla ilerler: susma süresi ± bir frame.
        let gap = u64::from(after.ts.wrapping_sub(sts));
        let want = silence_ms * 48;
        assert!(
            gap + 960 >= want && gap <= want + 960,
            "{silence_ms} ms: ts boşluğu {gap}, beklenen ≈ {want}"
        );
        assert_eq!(
            sb.rx_concealed, 0,
            "{silence_ms} ms: kayıpsız susma PLC çalıştırdı"
        );

        let (_, lossy, sl) = run(silence_ms, true);
        // Kırpılma yok: gönderilen her ses paketi iki koşuda da çalındı (geç/taşma/yeniden
        // tamponlama yüzünden atılan yok).
        assert_eq!(sl.rx_played, sb.rx_played, "{silence_ms} ms: {sl:?}");
        assert_eq!(
            sl.rx_late + sl.rx_overflow_dropped + sl.rx_rebuffers,
            0,
            "{sl:?}"
        );
        let cl = sl.rx_concealed;
        // Çıkış gecikmeli: kayıpsız çıkıştaki susma penceresinin bittiği yerden ölç.
        let quiet = window_rms(&base[RATE..], WIN)
            .iter()
            .position(|r| *r < 1e-3)
            .unwrap()
            * WIN
            + RATE;
        let from = quiet;
        let b = first_loud_window(&base, from, 0.1).unwrap();
        let l = first_loud_window(&lossy, from, 0.1).unwrap();
        assert!(
            l <= b + 2,
            "{silence_ms} ms: kayıplı başlangıç {l} > kayıpsız {b} + 2 pencere"
        );
        let count = |x: &[f32]| {
            window_rms(&x[from..RATE * 2], WIN)
                .iter()
                .filter(|r| **r > 0.1)
                .count()
        };
        let (nb, nl) = (count(&base), count(&lossy));
        assert!(
            nl + 2 >= nb,
            "{silence_ms} ms: konuşma kırpıldı {nl} < {nb}"
        );
        assert!(cl <= 10, "{silence_ms} ms: PLC {cl}");
        eprintln!(
            "{silence_ms} ms susma: SILENCE {}, ts boşluğu {gap}, başlangıç pencere kayıpsız {b} / kayıplı {l}, PLC kayıplı {cl}",
            silence.len()
        );
    }
}

#[test]
fn ptt_preroll_and_tail() {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        ptt: PttConfig {
            enabled: true,
            preroll_ms: 40,
            tail_ms: 100,
        },
        ..SimConfig::default()
    });
    sim.run_ms(1_000);
    assert!(sim.sent().is_empty(), "PTT bırakıkken gönderim olmamalı");
    sim.tx_cmd(PipelineCommand::PttGate(true));
    sim.run_ms(1_000);
    sim.tx_cmd(PipelineCommand::PttGate(false));
    sim.run_ms(1_000);
    let sent = sim.sent();
    let audio: Vec<_> = sent.iter().filter(|p| !p.silence).collect();
    // Ön-kayıt: basılmadan önceki iki frame, kendi zaman damgalarıyla, sırayla.
    assert_eq!(audio[0].ts, 48_000 - 2 * 960);
    assert_eq!(audio[1].ts, 48_000 - 960);
    assert_eq!(audio[2].ts, 48_000);
    for w in audio.windows(2) {
        assert_eq!(w[1].seq, w[0].seq.wrapping_add(1));
        assert_eq!(w[1].ts, w[0].ts.wrapping_add(960));
    }
    let s = sim.metrics.snapshot();
    assert_eq!(s.tx_preroll_frames, 2);
    // Kuyruk: bırakınca 100 ms = 5 frame daha, sonra susma sözleşmesi.
    let release_ts = 96_000u32;
    let tail = audio.iter().filter(|p| p.ts >= release_ts).count();
    assert_eq!(tail, 5, "kuyruk frame sayısı");
    let silence: Vec<_> = sent.iter().filter(|p| p.silence).collect();
    assert_eq!(silence.len(), usize::from(SILENCE_REPEATS));
    assert_eq!(silence[0].ts, release_ts + 5 * 960);
    assert_eq!(silence[0].seq, audio.last().unwrap().seq.wrapping_add(1));
    assert_eq!(s.rx_concealed, 0);
}

/// TX thread'i takılırsa birikmiş eski ses gönderilmez (yaş + doluluk sınırı); atlanan
/// süre zaman damgasında ve sıra numarasında görünür (alıcı kayıp sayar).
#[test]
fn stalled_tx_drops_stale_audio_instead_of_sending_it() {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        ..SimConfig::default()
    });
    sim.run_ms(1_000);
    let before = sim.sent();
    let last = *before.last().unwrap();
    sim.tx_stalled = true;
    sim.run_ms(500);
    sim.tx_stalled = false;
    sim.run_ms(30);
    let burst = sim.sent();
    sim.run_ms(500);
    let s = sim.metrics.snapshot();
    assert!(s.capture_stale_samples > 0);
    assert!(s.tx_skipped_frames > 0);
    // Uyanınca en çok yaş sınırı (60 ms) + bir frame kadar ses gönderilir, 500 ms değil.
    assert!(
        (1..=4).contains(&burst.len()),
        "takılma sonrası ilk 30 ms'de {} paket",
        burst.len()
    );
    let first = burst[0];
    let now_ts = 150 * 480u32; // 1,5 s
    assert!(
        first.ts + 100 * 48 >= now_ts,
        "eski ses gönderildi: ts {} < {}",
        first.ts,
        now_ts - 100 * 48
    );
    // Zaman damgası ve sıra numarası tutarlı atlar (jitter buffer: ts = seq × 960).
    let dseq = u32::from(first.seq.wrapping_sub(last.seq));
    assert_eq!(first.ts.wrapping_sub(last.ts), dseq * 960);
    assert_eq!(u64::from(dseq) - 1, s.tx_skipped_frames);
}

type DriftOutcome = (
    f64,
    f64,
    Vec<u32>,
    sv_engine::pipeline::PipelineSnapshot,
    Vec<f32>,
);

fn drift_run(cap_ppm: i32, ren_ppm: i32, seconds: u64) -> DriftOutcome {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        cap_drift_ppm: cap_ppm,
        ren_drift_ppm: ren_ppm,
        tap_seconds: seconds as u32,
        ..SimConfig::default()
    });
    let mut depths = Vec::new();
    for i in 0..seconds * 100 {
        sim.step();
        if i % 10 == 0 {
            depths.push(sim.rx.jitter_depth_ms());
        }
    }
    let s = sim.metrics.snapshot();
    let ratio = sim.rx_io.back.relative_ratio();
    (s.drift_ppm, ratio, depths, s, sim.drain_tap())
}

/// Kayma (T003-D5): `DriftController` → gerçek `rubato` resampler (tek resampler; hız
/// dönüşümü yoksa da kayma için çalışır). Gönderen saati alıcıdan ±500 ppm farklı.
/// Denetimsiz 60 s'de ±30 ms birikir/boşalır (taşma ya da PLC); denetimle tampon sınırlı
/// kalır, kayıp/taşma olmaz, düzeltme doğru yönde ve resampler'a gerçekten uygulanmış.
/// Varsayılan kazançlarla (Kp = 20 ppm/ms, Ki = 0,1 ppm/(ms·s)) kapalı döngü kritik
/// sönümlüdür ve **çift kutbu s = −0,01 1/s'dedir: zaman sabiti ≈ 100 s** (önceki "≈ 50 s"
/// beyanı yanlıştı; REVIEW T005-B6). Sabit kayma `d` (ppm) için hata
/// `e(t) = d·10⁻³·t·e^(−t/τ)` ms; tepe `t = τ`'da `d·0,1/e` ms: ±500 ppm → ≈ 18,4 ms,
/// ±1000 ppm → ≈ 36,8 ms (2 s'lik ölçüm süzgeci tepeyi ≈ %3 artırır). Tepe 60 s'lik
/// pipeline koşusunda görülmez; [`drift_transient_peak_matches_closed_loop_analysis`] gerçek
/// `DriftController`'ı bir tesis modeliyle 1000 s koşturup tepeyi ölçer.
#[test]
fn drift_is_absorbed_by_single_resampler() {
    for (cap, ren, sign) in [(400, -100, 1.0), (-300, 200, -1.0)] {
        let (ppm, ratio, depths, s, out) = drift_run(cap, ren, 60);
        let tail = &depths[depths.len() - 200..];
        let (lo, hi) = tail
            .iter()
            .fold((u32::MAX, 0), |a, d| (a.0.min(*d), a.1.max(*d)));
        let model = drift_model(f64::from(cap - ren), 60.0);
        eprintln!(
            "kayma cap {cap} ren {ren} ppm: düzeltme {ppm:.0} ppm (model {:.0}), oran {ratio:.6}, derinlik son 20 s {lo}..{hi} ms",
            model.corr_end_ppm
        );
        assert!(ppm * sign > 150.0, "düzeltme {ppm} ppm (yön {sign})");
        // Not: pipeline'daki derinlik ölçümü frame adımlı (20 ms) ve başlangıç derinliği
        // hedefte değil; 60 s'deki düzeltme modelden sapar (ölçülen 336/−202 ppm, model
        // ±392 ppm). Model yalnız bilgi için yazdırılır; geçici tepe analiz testindedir.
        assert!(
            ((1.0 - ratio) * 1e6 - ppm).abs() < 50.0,
            "resampler oranı {ratio} düzeltmeyle uyuşmuyor ({ppm} ppm)"
        );
        assert!(lo >= 20 && hi <= 80, "derinlik {lo}..{hi} ms");
        assert_eq!(s.rx_overflow_dropped, 0);
        assert_eq!(s.rx_late, 0);
        assert_eq!(s.rx_concealed, 0, "{s:?}");
        assert_eq!(s.rx_rebuffers, 0);
        // Çıkış sürekli (son 10 s).
        let n = out.len();
        let wins = window_rms(&out[n - RATE * 10..n - RATE], WIN);
        let min = wins.iter().copied().fold(f64::MAX, f64::min);
        assert!(min > 0.18, "kayma düzeltmesinde kesinti: {min}");
    }
}

struct DriftModel {
    peak_err_ms: f64,
    peak_t_s: f64,
    corr_end_ppm: f64,
}

/// Gerçek `DriftController` (varsayılan kazançlar, 10 ms adım) + tesis modeli: RX tamponu
/// `(d − düzeltme)·10⁻³` ms/s büyür. Pipeline'daki ile aynı denetleyici kodu.
fn drift_model(d_ppm: f64, seconds: f64) -> DriftModel {
    let mut c =
        sv_jitter::drift::DriftController::new(sv_jitter::drift::DriftConfig::default()).unwrap();
    let (dt, target) = (0.01, 50.0);
    let mut depth = target;
    let (mut peak, mut peak_t) = (0.0f64, 0.0);
    let steps = (seconds / dt) as u64;
    for i in 0..steps {
        let _ = c.update(depth, target, dt);
        depth += (d_ppm - c.correction_ppm()) * 1e-3 * dt;
        let e = (depth - target).abs();
        if e > peak {
            peak = e;
            peak_t = (i + 1) as f64 * dt;
        }
    }
    DriftModel {
        peak_err_ms: peak,
        peak_t_s: peak_t,
        corr_end_ppm: c.correction_ppm(),
    }
}

/// REVIEW T005-B6: kayma denetleyicisinin geçici hatası analitik sınırla doğrulanır (kazanç
/// değişmedi). Kritik sönümlü çift kutup τ = 1000/Kp·2 = 100 s; tepe `d·0,1/e` ms, `t ≈ τ`.
#[test]
fn drift_transient_peak_matches_closed_loop_analysis() {
    let cfg = sv_jitter::drift::DriftConfig::default();
    // Karakteristik denklem s² + 10⁻³·Kp·s + 10⁻³·Ki = 0; kritik sönüm: (10⁻³Kp)² = 4·10⁻³Ki.
    let a = 1e-3 * cfg.kp_ppm_per_ms;
    let b = 1e-3 * cfg.ki_ppm_per_ms_s;
    assert!((a * a - 4.0 * b).abs() < 1e-12, "kritik sönüm değil");
    let tau = 2.0 / a;
    assert!((tau - 100.0).abs() < 1e-9, "τ = {tau} s");
    for d in [500.0f64, -500.0, 1_000.0, -1_000.0] {
        let m = drift_model(d, 1_000.0);
        let analytic = d.abs() * 1e-3 * tau / core::f64::consts::E;
        eprintln!(
            "kayma {d:+.0} ppm: tepe hata {:.1} ms @ {:.0} s (analitik süzgeçsiz {analytic:.1} ms @ {tau:.0} s)",
            m.peak_err_ms, m.peak_t_s
        );
        assert!(
            m.peak_err_ms >= analytic && m.peak_err_ms <= analytic * 1.08,
            "tepe {} ms, analitik {analytic} ms",
            m.peak_err_ms
        );
        assert!(
            (85.0..=115.0).contains(&m.peak_t_s),
            "tepe zamanı {} s",
            m.peak_t_s
        );
        // 10τ'da yakınsar: düzeltme kaymaya eşit (± %2).
        assert!(
            (m.corr_end_ppm - d).abs() < d.abs() * 0.02,
            "{} ≠ {d}",
            m.corr_end_ppm
        );
    }
    // ±500 ppm tepesi ≈ 19 ms, ±1000 ppm ≈ 37–38 ms (REVIEW T005-B6 değerleri).
    let p500 = drift_model(500.0, 400.0).peak_err_ms;
    let p1000 = drift_model(1_000.0, 400.0).peak_err_ms;
    assert!((18.0..=20.0).contains(&p500), "{p500}");
    assert!((36.0..=40.0).contains(&p1000), "{p1000}");
}

#[test]
fn encoder_params_switch_at_frame_boundary() {
    let mut sim = SimCall::new(SimConfig {
        signal: FakeSignal::Samples(speechlike(4, 48_000, 3)),
        ..SimConfig::default()
    });
    sim.run_ms(1_000);
    let before = sim.sent();
    assert!(before.iter().all(|p| !p.fec));
    // Geçersiz: FEC açık, kayıp tahmini 0 (ADR-004 Ek A) → reddedilir, sayılır.
    let bad = EncoderParams {
        fec: true,
        packet_loss_perc: 0,
        ..EncoderParams::default()
    };
    sim.tx_cmd(PipelineCommand::SetEncoderParams(bad));
    sim.run_ms(100);
    assert_eq!(sim.metrics.snapshot().tx_param_errors, 1);
    assert!(sim.sent().iter().all(|p| !p.fec));
    sim.tx_cmd(PipelineCommand::SetEncoderParams(
        sv_codec::profile::resilient(10, 32_000),
    ));
    sim.run_ms(2_000);
    let after = sim.sent();
    let fec = after.iter().filter(|p| p.fec).count();
    assert!(fec > after.len() / 2, "FEC bayrağı {fec}/{}", after.len());
    let s = sim.metrics.snapshot();
    assert_eq!(s.encoder_bitrate_bps, 32_000);
    assert_eq!(s.tx_fec_frames as usize, fec);
}

#[test]
fn loss_is_recovered_with_fec_and_plc() {
    let mut sim = SimCall::new(SimConfig {
        signal: FakeSignal::Samples(speechlike(6, 48_000, 5)),
        params: sv_codec::profile::resilient(10, 32_000),
        link: LinkConfig {
            loss: 0.08,
            seed: 11,
            ..LinkConfig::default()
        },
        tap_seconds: 6,
        ..SimConfig::default()
    });
    sim.run_ms(5_000);
    let s = sim.metrics.snapshot();
    let dropped = sim.sent().iter().filter(|p| p.dropped).count() as u64;
    assert!(dropped > 10, "{dropped}");
    assert!(s.rx_fec_recovered > 0, "{s:?}");
    // Her kayıp ya FEC ya PLC ile doldurulur (sondaki kayıplar henüz oynatılmamış olabilir).
    assert!(
        s.rx_fec_recovered + s.rx_concealed + 3 >= dropped,
        "{s:?} kayıp {dropped}"
    );
    assert_eq!(s.rx_decode_errors, 0);
}

struct Gain(f32);
impl TxStage for Gain {
    fn name(&self) -> &'static str {
        "gain"
    }
    fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        for s in block.as_mut_slice() {
            *s *= self.0;
        }
        StageStatus::Processed
    }
}

struct Ns(Arc<AtomicU64>);
impl NoiseSuppressor for Ns {
    fn mode(&self) -> NsMode {
        NsMode::Light
    }
    fn latency_samples(&self) -> u32 {
        0
    }
    fn suppress(&mut self, _block: &mut AudioFrame, ctx: &TxContext) -> StageStatus {
        if !ctx.muted {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        StageStatus::Processed
    }
    fn reset(&mut self) {}
}

struct PeerNsProbe {
    seen: Arc<AtomicBool>,
    blocks: Arc<AtomicU64>,
}
impl RxStage for PeerNsProbe {
    fn name(&self) -> &'static str {
        "probe"
    }
    fn process(&mut self, _block: &mut AudioFrame, ctx: &RxContext) -> StageStatus {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        if ctx.peer_ns_applied {
            self.seen.store(true, Ordering::Relaxed);
        }
        StageStatus::Processed
    }
}

/// Genişleme noktaları (T008): zincir değişimi RT'de düşürülmeden geri döner; NS bayrağı
/// datagramda ve alıcı bağlamında görünür; zincir sesi gerçekten işler.
#[test]
fn chain_replacement_and_ns_flag_reach_peer() {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        ..SimConfig::default()
    });
    sim.run_ms(500);
    assert!(sim.sent().iter().all(|p| !p.ns));
    let ns_blocks = Arc::new(AtomicU64::new(0));
    let mut chain = TxChain::new();
    assert!(chain.pre_ns.push(Box::new(Gain(0.5))).is_ok());
    chain.noise_suppressor = Some(Box::new(Ns(ns_blocks.clone())));
    sim.tx_cmd(PipelineCommand::ReplaceTxChain(Box::new(chain)));
    let seen = Arc::new(AtomicBool::new(false));
    let rx_blocks = Arc::new(AtomicU64::new(0));
    let mut rx_chain = RxChain::new();
    assert!(
        rx_chain
            .stages
            .push(Box::new(PeerNsProbe {
                seen: seen.clone(),
                blocks: rx_blocks.clone()
            }))
            .is_ok()
    );
    sim.rx_cmd(PipelineCommand::ReplaceRxChain(Box::new(rx_chain)));
    assert_eq!(sim.retired, 2, "eski zincirler geri döndü");
    sim.run_ms(1_500);
    let sent = sim.sent();
    assert!(sent.iter().skip(2).all(|p| p.ns), "NS_APPLIED bayrağı");
    assert!(ns_blocks.load(Ordering::Relaxed) >= 140);
    assert!(rx_blocks.load(Ordering::Relaxed) >= 140);
    assert!(seen.load(Ordering::Relaxed), "RxContext::peer_ns_applied");
    let out = sim.drain_tap();
    let level = rms(&out[out.len() - RATE / 2..]);
    assert!((0.08..0.13).contains(&level), "yarım kazanç: {level}");
    // `Ham` kipte NS bayrağı yok.
    let mut sim2 = SimCall::new(SimConfig::default());
    struct Raw;
    impl NoiseSuppressor for Raw {
        fn mode(&self) -> NsMode {
            NsMode::Raw
        }
        fn latency_samples(&self) -> u32 {
            0
        }
        fn suppress(&mut self, _b: &mut AudioFrame, _c: &TxContext) -> StageStatus {
            StageStatus::Processed
        }
        fn reset(&mut self) {}
    }
    let mut raw = TxChain::new();
    raw.noise_suppressor = Some(Box::new(Raw));
    sim2.tx_cmd(PipelineCommand::ReplaceTxChain(Box::new(raw)));
    sim2.run_ms(300);
    assert!(sim2.sent().iter().all(|p| !p.ns));
}

#[test]
fn deafen_silences_playback_and_stops_sending() {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        tap_seconds: 3,
        ..SimConfig::default()
    });
    sim.run_ms(1_000);
    sim.tx_cmd(PipelineCommand::SetDeafened(true));
    sim.rx_cmd(PipelineCommand::SetDeafened(true));
    sim.run_ms(1_000);
    let sent = sim.sent();
    let after: Vec<_> = sent.iter().filter(|p| p.at_us > 1_000_000).collect();
    assert!(after.iter().all(|p| p.silence), "sağırken ses gönderildi");
    assert_eq!(after.len(), usize::from(SILENCE_REPEATS));
    let out = sim.drain_tap();
    // Sağırlık hemen uygulanır (render halkasındaki ≤ 30 ms dışında).
    let quiet = &out[RATE + RATE / 10..];
    assert!(quiet.iter().all(|v| *v == 0.0), "sağırken oynatma");
}

#[test]
fn tx_queue_full_is_counted_not_buffered() {
    let mut sim = SimCall::new(SimConfig::default());
    sim.run_ms(200);
    sim.set_link(|l| l.full = true);
    sim.run_ms(500);
    sim.set_link(|l| l.full = false);
    sim.run_ms(200);
    let s = sim.metrics.snapshot();
    assert!((24..=26).contains(&s.tx_dropped_queue_full), "{s:?}");
    // Kuyruk açılınca birikmiş ses gönderilmez; yalnız güncel frame'ler.
    let sent = sim.sent();
    let resumed: Vec<_> = sent.iter().filter(|p| p.at_us > 700_000).collect();
    assert!(resumed.len() <= 11, "{}", resumed.len());
}

/// B9: PTT bırakılır (kuyruk 0), `SILENCE` gider, PTT aynı frame içinde yeniden basılır.
/// Ön-kayıt susmaya girilen frame'i (zaman damgasını `SILENCE` taşır) içermez: hiçbir ses
/// paketi `SILENCE` paketiyle aynı zaman damgasını taşımaz; zaman damgası sıra numarasıyla
/// birlikte kesin artar.
#[test]
fn ptt_repress_within_a_frame_does_not_reuse_silence_timestamp() {
    let mut sim = SimCall::new(SimConfig {
        signal: sine(0.3),
        ptt: PttConfig {
            enabled: true,
            preroll_ms: 40,
            tail_ms: 0,
        },
        ..SimConfig::default()
    });
    sim.tx_cmd(PipelineCommand::PttGate(true));
    sim.run_ms(500);
    sim.tx_cmd(PipelineCommand::PttGate(false));
    sim.run_ms(30); // bir frame + yarım: SILENCE gitti, sıradaki frame'in ilk bloğu işlendi
    sim.tx_cmd(PipelineCommand::PttGate(true));
    sim.run_ms(300);
    let sent = sim.sent();
    let silence: Vec<_> = sent.iter().filter(|p| p.silence).collect();
    assert!(!silence.is_empty());
    let sts = silence[0].ts;
    assert!(
        sent.iter().filter(|p| !p.silence).all(|p| p.ts != sts),
        "ses paketi SILENCE zaman damgasını taşıyor: {sent:?}"
    );
    // Gönderim sırasında (kopyalar hariç) zaman damgası sıra numarasıyla kesin artar.
    let mut uniq: Vec<_> = sent.clone();
    uniq.dedup_by_key(|p| p.seq);
    for w in uniq.windows(2) {
        assert_eq!(w[1].seq, w[0].seq.wrapping_add(1), "{uniq:?}");
        assert!(
            w[1].ts > w[0].ts,
            "zaman damgası geri gitti: {:?} → {:?}",
            w[0],
            w[1]
        );
    }
    assert_eq!(sim.metrics.snapshot().rx_concealed, 0);
}
