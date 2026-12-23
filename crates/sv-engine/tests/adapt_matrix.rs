//! T009 bozma matrisi (TEST_PLAN §4), tohumlu ve sahte saatli, thread'siz kapalı döngü:
//! gerçek Opus encoder/decoder + `sv-jitter` tamponu (uyarlamalı ya da sabit politika) +
//! `sv-engine::adapt::RateController`. Alıcı raporu saniyede bir gerçek
//! `controller::build_receiver_report` ile üretilir, tel biçiminden geçer (encode/decode) ve
//! aynı bozulmuş ağdan geri gider. Gönderici raporu üretimdeki `EncoderAdapter` ile **aynı**
//! tazelik kuralıyla kullanır (`adapt::ReportFreshness`: her rapor karara en çok bir kez girer;
//! M1). Duvar saati yok; her koşu tohumla belirlenir.
//!
//! **İki çıktı (L2):** (1) zaman damgasına yerleşen çıktı (`SI-SDR dB`): her çözülen frame kendi
//! zaman damgasının yerine yazılır; genişletme (stretch) PLC frame'i hemen ardından gelen gerçek
//! paketle aynı konuma yazıldığından **üzerine yazılır** ve bu metrikte duyulmaz. (2) Oynatma
//! sırası çıktısı (`oynatma SI-SDR dB`, `duyulan PLC %`): dinleyicinin duyduğu sırayla her frame
//! (genişletme PLC'si dahil) art arda eklenir; başvuru, aynı sırayla her frame'in zaman
//! damgasındaki özgün sinyaldir (genişletme frame'i yerini aldığı sinyalle karşılaştırılır).
//! **Sınır:** oynatma sırası SI-SDR'ı ekleme/atlamayı doğrudan cezalandırır, ama dinleyicinin
//! algıladığı zaman bükülmesini ölçmez; atılan (taşma) frame'ler bu çıktıda yoktur, yalnız
//! `taşma atılan` sütununda sayılır.
//!
//! **Sınır (dürüstlük):** ağ benzetimdir (QUIC/UDP/işletim sistemi yok); sinyal sentetik
//! "konuşmaya benzer" sestir (gerçek konuşma değil); SI-SDR algısal kalite değildir. Gerçek
//! iki-PC ölçümleri T009-GC'dedir.
//!
//! Tabloyu görmek için: `cargo test -p sv-engine --test adapt_matrix -- --nocapture`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]

use std::time::Duration;

use sv_codec::decoder::OpusDecoder;
use sv_codec::encoder::OpusEncoder;
use sv_codec::profile;
use sv_codec::toc::{ModeHistogram, OpusMode};
use sv_core::net::datagram::{AudioFlags, AudioPacket, MAX_OPUS_PAYLOAD, ReceiverReport};
use sv_core::net::transport::PathStats;
use sv_core::pipeline::{CodecProfile, EncoderControl, EncoderParams, JitterPolicy};
use sv_engine::adapt::{RateConfig, RateController, RateInput, ReportFreshness};
use sv_engine::controller::build_receiver_report;
use sv_engine::pipeline::PipelineSnapshot;
use sv_jitter::buffer::{JitterBuffer, JitterConfig, Playout};
use sv_jitter::policy::{AdaptiveConfig, AdaptivePolicy, FixedPolicy};

const FRAME: usize = 960;
const FRAME_US: u64 = 20_000;
/// call.rs ile aynı tel tahmini: paket başına 64 B (datagram başlığı 8 + QUIC kısa başlık/
/// AEAD etiketi/çerçeve ≈ 28 + UDP 8 + IPv4 20).
const WIRE_OVERHEAD_BYTES: usize = 64;

// ---------------------------------------------------------------------------------------
// Deterministik yardımcılar
// ---------------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Sentetik "konuşmaya benzer" sinyal: perdesi kayan (180–260 Hz) harmonik dizi, hece zarfı
/// (≈4 Hz), arada sürtünmeli gürültü ve kısa duraklamalar. Deterministik. Temel frekans 180 Hz
/// üstünde tutuldu: Opus VOIP kipinin uyarlamalı yüksek geçiren süzgeci daha alçak temeli
/// zayıflatıp SI-SDR'ı codec'ten bağımsız olarak düşürüyordu (140 Hz'de codec tek başına
/// ≈3.8 dB ölçüldü).
fn speech_like(seconds: f64, seed: u64) -> Vec<f32> {
    let n = (seconds * 48_000.0) as usize;
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f64;
    for i in 0..n {
        let t = i as f64 / 48_000.0;
        let f0 = 220.0 + 40.0 * (2.0 * std::f64::consts::PI * 0.7 * t).sin();
        phase += 2.0 * std::f64::consts::PI * f0 / 48_000.0;
        let syll = (2.0 * std::f64::consts::PI * 4.0 * t).sin().max(0.0);
        let pause = if (t % 3.0) > 2.6 { 0.0 } else { 1.0 };
        let mut v = 0.0;
        for h in 1..=12 {
            let amp = 1.0 / f64::from(h).sqrt();
            v += amp * (phase * f64::from(h)).sin();
        }
        let fric = if (t % 1.3) < 0.12 {
            (rng.unit() - 0.5) * 0.6
        } else {
            0.0
        };
        out.push((0.15 * (v * syll + fric) * pause) as f32);
    }
    out
}

/// Ölçek değişmez SI-SDR (dB).
fn si_sdr(reference: &[f32], estimate: &[f32]) -> f64 {
    let dot: f64 = reference
        .iter()
        .zip(estimate)
        .map(|(a, b)| f64::from(*a) * f64::from(*b))
        .sum();
    let ref_e: f64 = reference.iter().map(|a| f64::from(*a).powi(2)).sum();
    if ref_e == 0.0 {
        return f64::NAN;
    }
    let alpha = dot / ref_e;
    let (mut s, mut e) = (0.0f64, 0.0f64);
    for (a, b) in reference.iter().zip(estimate) {
        let target = alpha * f64::from(*a);
        s += target * target;
        e += (f64::from(*b) - target).powi(2);
    }
    10.0 * (s / e.max(1e-20)).log10()
}

// ---------------------------------------------------------------------------------------
// Ağ benzetimi
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Loss {
    None,
    /// Bağımsız kayıp (binde).
    Random(u32),
    /// Burst: iyi durumda her paket `start` olasılıkla `min..=max` uzunlukta (düzgün) bir kayıp
    /// koşusu başlatır (TEST_PLAN §4: burst 3–8).
    Burst {
        start: f64,
        min: u32,
        max: u32,
    },
}

#[derive(Clone, Copy, Debug)]
struct Scenario {
    name: &'static str,
    loss: Loss,
    base_delay_ms: u32,
    /// ± düzgün jitter (ms).
    jitter_ms: u32,
    /// (zaman s, gecikme farkı ms) adımları.
    steps: [(u32, i32); 2],
    /// Uplink hız sınırı (kbps) ve etkin olduğu [başlangıç, bitiş) s aralığı.
    rate_limit: Option<(u32, u32, u32)>,
    /// Çoğaltma (binde).
    dup_permille: u32,
    seconds: u32,
}

impl Scenario {
    const fn base(name: &'static str) -> Self {
        Self {
            name,
            loss: Loss::None,
            base_delay_ms: 20,
            jitter_ms: 5,
            steps: [(0, 0), (0, 0)],
            rate_limit: None,
            dup_permille: 0,
            seconds: 40,
        }
    }
}

/// İki durumlu (Gilbert–Elliott biçimli) burst kaybı: ortalama kayıp `avg`, koşu uzunluğu
/// düzgün `min..=max`. Başlama olasılığı: `avg = s·L̄ / (1 + s·L̄)` → `s = avg / (L̄ (1 − avg))`.
fn burst(avg: f64, min: u32, max: u32) -> Loss {
    let mean = f64::from(min + max) / 2.0;
    Loss::Burst {
        start: avg / (mean * (1.0 - avg)),
        min,
        max,
    }
}

struct Net {
    rng: Rng,
    /// Kalan burst kaybı (paket).
    burst_left: u32,
    /// Hız sınırı kuyruğunun boşalacağı zaman (µs).
    queue_free_at: u64,
    sent: u64,
    lost: u64,
}

impl Net {
    fn new(seed: u64) -> Self {
        Self {
            rng: Rng(seed),
            burst_left: 0,
            queue_free_at: 0,
            sent: 0,
            lost: 0,
        }
    }

    fn delay_ms_at(sc: &Scenario, t_s: f64) -> i64 {
        let mut d = i64::from(sc.base_delay_ms);
        for (at, delta) in sc.steps {
            if delta != 0 && t_s >= f64::from(at) {
                d += i64::from(delta);
            }
        }
        d.max(1)
    }

    /// Paketi gönderir: varış zamanı(ları) ya da kayıp. `bytes`: tel boyutu.
    fn send(&mut self, sc: &Scenario, t_us: u64, bytes: usize, out: &mut Vec<u64>) {
        self.sent += 1;
        let drop = match sc.loss {
            Loss::None => false,
            Loss::Random(p) => self.rng.next() % 1000 < u64::from(p),
            Loss::Burst { start, min, max } => {
                if self.burst_left == 0 && self.rng.unit() < start {
                    self.burst_left = min + (self.rng.next() % u64::from(max - min + 1)) as u32;
                }
                if self.burst_left > 0 {
                    self.burst_left -= 1;
                    true
                } else {
                    false
                }
            }
        };
        let t_s = t_us as f64 / 1e6;
        // Hız sınırı: sabit hızla boşalan kuyruk (≈ 250 ms'den fazlası düşer — tail drop).
        let mut queue_us = 0u64;
        if let Some((kbps, from, to)) = sc.rate_limit
            && t_s >= f64::from(from)
            && t_s < f64::from(to)
        {
            let tx_us = (bytes as u64 * 8 * 1_000) / u64::from(kbps);
            let start = self.queue_free_at.max(t_us);
            if start - t_us > 250_000 {
                self.lost += 1;
                return;
            }
            self.queue_free_at = start + tx_us;
            queue_us = self.queue_free_at - t_us;
        } else {
            self.queue_free_at = t_us;
        }
        if drop {
            self.lost += 1;
            return;
        }
        let jit = if sc.jitter_ms > 0 {
            (self.rng.unit() * 2.0 - 1.0) * f64::from(sc.jitter_ms)
        } else {
            0.0
        };
        let d_ms = (Self::delay_ms_at(sc, t_s) as f64 + jit + f64::from(sc.jitter_ms)).max(0.5);
        let arrival = t_us + (d_ms * 1_000.0) as u64 + queue_us;
        out.push(arrival);
        if sc.dup_permille > 0 && self.rng.next() % 1000 < u64::from(sc.dup_permille) {
            out.push(arrival + 3_000);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Kapalı döngü
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
struct Outcome {
    frames: u64,
    sent: u64,
    net_lost: u64,
    concealed: u64,
    fec: u64,
    late: u64,
    rebuffers: u64,
    overflow: u64,
    stretched: u64,
    /// Oynatma sırasında duyulan PLC frame'i (kayıp gizleme + genişletme).
    audible_plc: u64,
    /// Oynatma sırası çıktısının SI-SDR'ı (dB).
    playout_si_sdr_db: f64,
    max_depth_frames: u32,
    target_sum: f64,
    target_max: u32,
    resilient_frames: u64,
    payload_bytes: u64,
    changes: u64,
    min_bitrate: u32,
    si_sdr_db: f64,
    /// (s, bitrate) değişim geçmişi.
    bitrate_log: Vec<(f64, u32)>,
    /// T023: hız sınırının ilk 20 s'sinden sonra (sınır sürerken) frame başına darboğaz kuyruğu
    /// (ms) toplamı, frame sayısı, gönderilen ve kaybolan paket.
    limited_queue_sum_ms: f64,
    limited_frames: u64,
    limited_lost: u64,
    /// (s, jitter hedefi ms), 0.5 s'de bir.
    target_trace: Vec<(f64, u32)>,
}

impl Outcome {
    fn plc_pct(&self) -> f64 {
        100.0 * self.concealed as f64 / self.frames.max(1) as f64
    }
    /// Oynatma sırasında duyulan PLC (kayıp + genişletme) / oynatılan frame.
    fn audible_plc_pct(&self) -> f64 {
        100.0 * self.audible_plc as f64 / self.frames.max(1) as f64
    }
    fn limited_queue_ms(&self) -> f64 {
        self.limited_queue_sum_ms / self.limited_frames.max(1) as f64
    }
    fn limited_loss_pct(&self) -> f64 {
        100.0 * self.limited_lost as f64 / self.limited_frames.max(1) as f64
    }
    fn injected_pct(&self) -> f64 {
        100.0 * self.net_lost as f64 / self.sent.max(1) as f64
    }
}

struct Pkt {
    arrival: u64,
    seq: u16,
    ts: u32,
    flags: AudioFlags,
    payload: Vec<u8>,
}

fn run(sc: &Scenario, adapt: bool, seed: u64) -> Outcome {
    run_with(sc, adapt, RateConfig::default(), seed)
}

fn run_with(sc: &Scenario, adapt: bool, rate_cfg: RateConfig, seed: u64) -> Outcome {
    run_full(sc, adapt, rate_cfg, AdaptiveConfig::default(), seed)
}

/// M4 öncesi jitter politikası (karşılaştırma satırı): yakın geçmiş ve hızlı küçültme kapalı.
fn pre_m4_jitter() -> AdaptiveConfig {
    AdaptiveConfig {
        recent_window_ms: 0,
        fast_shrink_gap_ms: 0,
        ..AdaptiveConfig::default()
    }
}

fn run_full(
    sc: &Scenario,
    adapt: bool,
    rate_cfg: RateConfig,
    jitter_cfg: AdaptiveConfig,
    seed: u64,
) -> Outcome {
    let seconds = sc.seconds;
    let signal = speech_like(f64::from(seconds) + 1.0, seed ^ 0x5EED);
    let frames_total = (u64::from(seconds) * 1_000_000 / FRAME_US) as usize;
    let mut enc = OpusEncoder::new(&profile::quality()).unwrap();
    let lookahead = enc.lookahead_samples() as usize;
    let mut dec = OpusDecoder::new().unwrap();
    let policy: Box<dyn JitterPolicy> = if adapt {
        Box::new(AdaptivePolicy::new(jitter_cfg))
    } else {
        Box::new(FixedPolicy::default())
    };
    let mut jb = JitterBuffer::new(JitterConfig::default(), policy).unwrap();
    let mut rate = RateController::new(rate_cfg);
    let mut up = Net::new(seed);
    let mut down = Net::new(seed ^ 0xD0_57);
    let mut inflight: Vec<Pkt> = Vec::new();
    let mut reports: Vec<(u64, ReceiverReport)> = Vec::new();
    let mut out = vec![0.0f32; signal.len() + 4 * FRAME];
    let mut pcm = [0.0f32; FRAME];
    let mut payload = [0u8; MAX_OPUS_PAYLOAD];
    let mut o = Outcome {
        min_bitrate: u32::MAX,
        ..Outcome::default()
    };
    let mut arrivals = Vec::new();
    let mut prev_snap = PipelineSnapshot::default();
    let mut min_rtt_us = u32::MAX;
    // Üretimdeki uyarlayıcıyla aynı: son rapor + alınan rapor sayacı + tazelik kapısı.
    let mut latest_report: Option<ReceiverReport> = None;
    let mut reports_received = 0u64;
    let mut freshness = ReportFreshness::default();
    // Oynatma sırası çıktısı ve başvuru konumları (frame'in zaman damgası).
    let mut playout_out: Vec<f32> = Vec::with_capacity(signal.len() + 4 * FRAME);
    let mut playout_ts: Vec<usize> = Vec::with_capacity(frames_total + 64);
    let mut playing_started = false;
    let mut params = profile::quality();
    // Ölçüm penceresinin sonundaki (akış bitmeden) tampon sayaçları: akışın kesilmesi
    // ölçülen bozulmaya karışmasın.
    let mut final_stats = jb.stats();
    let mut final_stretched = 0u64;
    o.bitrate_log.push((0.0, params.bitrate_bps));

    let end_us = u64::from(seconds) * 1_000_000;
    let mut t = 0u64;
    let mut k = 0usize;
    while t < end_us + 400_000 {
        // --- gönderici: frame k (t = k · 20 ms) ---
        if t.is_multiple_of(FRAME_US) && k < frames_total {
            let frame = &signal[k * FRAME..(k + 1) * FRAME];
            let e = enc.encode(frame, &mut payload).unwrap();
            let mut flags = AudioFlags::empty();
            if e.lbrr {
                flags = flags.union(AudioFlags::FEC);
            }
            if params.profile == CodecProfile::Resilient {
                o.resilient_frames += 1;
            }
            o.payload_bytes += e.len as u64;
            arrivals.clear();
            let lost_before = up.lost;
            up.send(sc, t, e.len + WIRE_OVERHEAD_BYTES, &mut arrivals);
            if let Some((_, from, to)) = sc.rate_limit
                && (u64::from(from + 20) * 1_000_000..u64::from(to) * 1_000_000).contains(&t)
            {
                o.limited_queue_sum_ms += up.queue_free_at.saturating_sub(t) as f64 / 1_000.0;
                o.limited_frames += 1;
                o.limited_lost += up.lost - lost_before;
            }
            for &a in &arrivals {
                inflight.push(Pkt {
                    arrival: a,
                    seq: k as u16,
                    ts: (k * FRAME) as u32,
                    flags,
                    payload: payload[..e.len].to_vec(),
                });
            }
            k += 1;
        }
        // --- varışlar ---
        inflight.sort_by_key(|p| p.arrival);
        let due = inflight.iter().take_while(|p| p.arrival <= t).count();
        for p in inflight.drain(..due) {
            let ap = AudioPacket {
                flags: p.flags,
                seq: p.seq,
                timestamp: p.ts,
                payload: &p.payload,
            };
            let _ = jb.push(&ap, p.arrival);
        }
        // --- alıcı: render talebi, yarım frame kaydırmalı ---
        if t % FRAME_US == FRAME_US / 2 {
            let res = jb.pop(t);
            let started = !matches!(res, Playout::Idle | Playout::Buffering);
            // Some(true): PLC (kayıp gizleme ya da genişletme) çalınıyor.
            let res_kind = started.then_some(matches!(res, Playout::Conceal { .. }));
            let (ts, decoded) = match res {
                Playout::Packet {
                    timestamp, payload, ..
                } => (Some(timestamp), dec.decode(payload, &mut pcm).ok()),
                Playout::Fec {
                    timestamp,
                    next_payload,
                    ..
                } => (Some(timestamp), dec.decode_fec(next_payload, &mut pcm).ok()),
                Playout::Conceal { timestamp, .. } => (Some(timestamp), dec.conceal(&mut pcm).ok()),
                Playout::Silence { timestamp, .. } => {
                    pcm.fill(0.0);
                    (Some(timestamp), Some(FRAME))
                }
                Playout::Idle | Playout::Buffering => (None, None),
            };
            if let (Some(ts), Some(n)) = (ts, decoded) {
                let pos = ts as usize;
                if pos + n <= out.len() {
                    out[pos..pos + n].copy_from_slice(&pcm[..n]);
                }
                if t < end_us && n == FRAME {
                    playout_out.extend_from_slice(&pcm[..n]);
                    playout_ts.push(pos);
                    if matches!(res_kind, Some(true)) {
                        o.audible_plc += 1;
                    }
                }
            }
            if started {
                playing_started = true;
            }
            if t % 500_000 == FRAME_US / 2 {
                o.target_trace.push((t as f64 / 1e6, jb.target_delay_ms()));
            }
            if playing_started && t < end_us {
                o.frames += 1;
                let target = jb.target_delay_ms();
                o.target_sum += f64::from(target);
                o.target_max = o.target_max.max(target);
                final_stats = jb.stats();
                final_stretched = jb.time_scale_stats().stretched;
            }
            // Kuyruk sınırı iddiaları (her frame).
            let cap = JitterConfig::default().capacity_frames as u32;
            assert!(jb.depth_frames() <= cap, "{}", sc.name);
            assert!(jb.buffered_frames() <= cap, "{}", sc.name);
            assert!(
                (20..=200).contains(&jb.target_delay_ms()),
                "{}: target {}",
                sc.name,
                jb.target_delay_ms()
            );
        }
        // --- alıcı raporu (saniyede bir) → aynı ağdan geri ---
        if t % 1_000_000 == 600_000 && t > 1_000_000 {
            let s = jb.stats();
            let snap = PipelineSnapshot {
                rx_played: s.played,
                rx_concealed: s.concealed,
                rx_fec_recovered: s.fec_recovered,
                rx_late: s.late,
                rx_received: s.received,
                jitter_us: s.jitter_us,
                jitter_depth_ms: jb.depth_ms(),
                ..PipelineSnapshot::default()
            };
            let r = build_receiver_report(&prev_snap, &snap, Duration::from_secs(1));
            prev_snap = snap;
            // Tel biçiminden geçir (tutarsız rapor sv-net'te zaten reddedilir).
            if let Ok(r) = ReceiverReport::decode(&r.encode()) {
                arrivals.clear();
                down.send(sc, t, 16 + WIRE_OVERHEAD_BYTES, &mut arrivals);
                if let Some(a) = arrivals.first() {
                    reports.push((*a, r));
                }
            }
        }
        reports.sort_by_key(|r| r.0);
        let due = reports.iter().take_while(|r| r.0 <= t).count();
        for (_, r) in reports.drain(..due) {
            latest_report = Some(r);
            reports_received += 1;
        }
        // --- gönderici uyarlaması (saniyede bir, RT dışı karşılığı) ---
        if adapt && t % 1_000_000 == 900_000 {
            let d_ms = Net::delay_ms_at(sc, t as f64 / 1e6) as u32 + sc.jitter_ms;
            let queue_ms = (up.queue_free_at.saturating_sub(t) / 1_000) as u32;
            let rtt_us = (2 * d_ms + queue_ms) * 1_000;
            min_rtt_us = min_rtt_us.min(rtt_us);
            let path = PathStats {
                rtt_us,
                min_rtt_us,
                sent_packets: up.sent,
                lost_packets: up.lost,
                ..PathStats::default()
            };
            let input = RateInput {
                report: freshness.select(reports_received, latest_report),
                path: Some(path),
            };
            if let Some(p) = rate.tick(t / 1_000, &input) {
                enc.apply(&p).unwrap();
                params = enc.current();
                assert!(
                    profile::BITRATE_LADDER_BPS.contains(&params.bitrate_bps)
                        || params.bitrate_bps == 40_000
                );
                o.bitrate_log.push((t as f64 / 1e6, params.bitrate_bps));
            }
        }
        if t < end_us {
            o.min_bitrate = o.min_bitrate.min(params.bitrate_bps);
        }
        t += FRAME_US / 2;
    }
    let s = final_stats;
    o.sent = up.sent;
    o.net_lost = up.lost;
    o.concealed = s.concealed;
    o.fec = s.fec_recovered;
    o.late = s.late;
    o.rebuffers = s.rebuffers;
    o.overflow = s.overflow_dropped;
    o.max_depth_frames = s.max_depth_frames;
    o.stretched = final_stretched;
    o.changes = rate.stats().changes;
    // SI-SDR: çıktı zaman damgasına yerleşti; codec gecikmesi lookahead civarında, ama kesin
    // değeri moda bağlı → ±1 ms'de en iyi hizalama aranır (ilk temiz saniyede). Isınma (2 s) ve
    // son 1 s dışarıda.
    let from = 2 * 48_000;
    let to = (seconds as usize - 1) * 48_000;
    let probe = from..from + 48_000;
    let lag = (lookahead.saturating_sub(48)..=lookahead + 48)
        .max_by(|a, b| {
            let sa = si_sdr(&signal[probe.clone()], &out[probe.start + a..probe.end + a]);
            let sb = si_sdr(&signal[probe.clone()], &out[probe.start + b..probe.end + b]);
            sa.total_cmp(&sb)
        })
        .unwrap_or(lookahead);
    o.si_sdr_db = si_sdr(&signal[from..to], &out[from + lag..to + lag]);
    // Oynatma sırası: her frame, zaman damgasındaki özgün sinyalle (codec gecikmesi `lag`)
    // karşılaştırılır; ısınma (ilk 2 s) dışarıda.
    let mut reference = Vec::with_capacity(playout_out.len());
    let mut estimate = Vec::with_capacity(playout_out.len());
    for (i, &pos) in playout_ts.iter().enumerate() {
        if pos < from || pos + FRAME > to {
            continue;
        }
        let r0 = pos.saturating_sub(lag);
        reference.extend_from_slice(&signal[r0..r0 + FRAME]);
        estimate.extend_from_slice(&playout_out[i * FRAME..(i + 1) * FRAME]);
    }
    o.playout_si_sdr_db = si_sdr(&reference, &estimate);
    o
}

fn row(name: &str, mode: &str, o: &Outcome) -> String {
    let secs = o.frames as f64 * 0.02;
    format!(
        "| {name} | {mode} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} | {} | {} | {:.0} / {} | {} | {:.1} | {} | {:.1} | {:.1} | {:.1} |",
        o.injected_pct(),
        o.plc_pct(),
        o.audible_plc_pct(),
        100.0 * o.fec as f64 / o.frames.max(1) as f64,
        o.late,
        o.rebuffers,
        o.stretched,
        o.overflow,
        o.target_sum / o.frames.max(1) as f64,
        o.target_max,
        o.max_depth_frames,
        100.0 * o.resilient_frames as f64 / (secs * 50.0).max(1.0),
        o.min_bitrate / 1000,
        o.payload_bytes as f64 * 8.0 / secs.max(1.0) / 1000.0,
        o.si_sdr_db,
        o.playout_si_sdr_db,
    )
}

const HEADER: &str = "| senaryo | kip | enjekte kayıp % | PLC % | duyulan PLC % | FEC % | geç | rebuffer | genişletme | taşma atılan | ort./en çok hedef ms | en çok derinlik (frame) | Dayanıklı % | en düşük kbps | opus kbps | SI-SDR dB | oynatma SI-SDR dB |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|";

fn loss_scenarios() -> Vec<Scenario> {
    let mut v = Vec::new();
    for (name, p) in [
        ("rastgele %1", 10),
        ("rastgele %3", 30),
        ("rastgele %5", 50),
        ("rastgele %10", 100),
    ] {
        v.push(Scenario {
            loss: Loss::Random(p),
            ..Scenario::base(name)
        });
    }
    v.push(Scenario {
        loss: burst(0.03, 3, 8),
        ..Scenario::base("burst %3 (3–8)")
    });
    v.push(Scenario {
        loss: burst(0.10, 3, 8),
        ..Scenario::base("burst %10 (3–8)")
    });
    v
}

/// Kabul: %1/3/5/10 rastgele ve burst kayıpta PLC ≤ enjekte + 1 puan; FEC açıkken (uyarlama)
/// sabit kipten düşük; rebuffer (underrun) 0; kuyruk sınırları (her frame iddia).
#[test]
fn impairment_matrix_loss() {
    println!("{HEADER}");
    for (i, sc) in loss_scenarios().iter().enumerate() {
        let seed = 0xA11C_E000 + i as u64;
        let on = run(sc, true, seed);
        let off = run(sc, false, seed);
        // FEC eşiği (%3) altındaki kayıpta da FEC'in etkisini göstermek için: ilk kayıpta açılan
        // FEC (karşılaştırma satırı; varsayılan değil).
        let eager = RateConfig {
            fec_on_permille: 1,
            fec_on_instant_permille: 1,
            ..RateConfig::default()
        };
        let fec = run_with(sc, true, eager, seed);
        println!("{}", row(sc.name, "uyarlama", &on));
        println!("{}", row(sc.name, "uyarlama, FEC ilk kayıpta", &fec));
        println!("{}", row(sc.name, "sabit (T003)", &off));
        assert!(
            fec.plc_pct() < off.plc_pct(),
            "{}: FEC açıkken PLC {:.2} ≥ sabit {:.2}",
            sc.name,
            fec.plc_pct(),
            off.plc_pct()
        );
        assert!(
            on.plc_pct() <= on.injected_pct() + 1.0,
            "{}: PLC {:.2} > enjekte {:.2} + 1",
            sc.name,
            on.plc_pct(),
            on.injected_pct()
        );
        // Underrun (akış durdu → yeniden tamponlama) uyarlamada 0. Sabit kip yalnız raporlanır
        // (arka arkaya iki burst ≥ 10 frame boşluk yapınca T003 yeniden tamponlar).
        assert_eq!(on.rebuffers, 0, "{}", sc.name);
        if on.resilient_frames > 0 {
            assert!(
                on.plc_pct() < off.plc_pct(),
                "{}: FEC açıkken PLC {:.2} ≥ sabit {:.2}",
                sc.name,
                on.plc_pct(),
                off.plc_pct()
            );
            assert!(on.fec > 0, "{}", sc.name);
        }
    }
}

fn jitter_scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            jitter_ms: 0,
            ..Scenario::base("temiz (0 kayıp, 0 jitter)")
        },
        Scenario {
            base_delay_ms: 20,
            jitter_ms: 5,
            ..Scenario::base("gecikme 20 ±5")
        },
        Scenario {
            base_delay_ms: 50,
            jitter_ms: 30,
            ..Scenario::base("gecikme 50 ±30")
        },
        Scenario {
            base_delay_ms: 200,
            jitter_ms: 50,
            ..Scenario::base("gecikme 200 ±50")
        },
        Scenario {
            base_delay_ms: 30,
            jitter_ms: 5,
            steps: [(10, 80), (25, -80)],
            ..Scenario::base("gecikme adımı +80 / −80 ms")
        },
        Scenario {
            jitter_ms: 15,
            dup_permille: 10,
            ..Scenario::base("yeniden sıralama + çoğaltma %1")
        },
        Scenario {
            jitter_ms: 15,
            dup_permille: 50,
            ..Scenario::base("yeniden sıralama + çoğaltma %5")
        },
    ]
}

/// Jitter/gecikme adımı: kayıp enjekte edilmez; uyarlamalı hedefle geç-paket kaynaklı PLC ≤ %1
/// ve underrun (rebuffer) 0.
#[test]
fn impairment_matrix_jitter_and_delay_steps() {
    println!("{HEADER}");
    for (i, sc) in jitter_scenarios().iter().enumerate() {
        let seed = 0x7177_E000 + i as u64;
        let on = run(sc, true, seed);
        let off = run(sc, false, seed);
        let pre = run_full(sc, true, RateConfig::default(), pre_m4_jitter(), seed);
        println!("{}", row(sc.name, "uyarlama", &on));
        println!("{}", row(sc.name, "uyarlama (M4 öncesi)", &pre));
        println!("{}", row(sc.name, "sabit (T003)", &off));
        // M4 küçültmesi jitter senaryolarında duyulan PLC'yi gürültünün ötesinde artırmaz.
        assert!(
            on.audible_plc_pct() <= pre.audible_plc_pct() + 0.25,
            "{}: duyulan PLC {:.2} > M4 öncesi {:.2}",
            sc.name,
            on.audible_plc_pct(),
            pre.audible_plc_pct()
        );
        assert_eq!(on.net_lost, 0);
        assert!(
            on.plc_pct() <= 1.0,
            "{}: PLC {:.2} (geç {})",
            sc.name,
            on.plc_pct(),
            on.late
        );
        assert_eq!(on.rebuffers, 0, "{}", sc.name);
        // Uyarlama, jitterden ötürü bitrate'i düşürmez (tıkanıklık değil). Kalıcı gecikme adımı
        // (yol değişimi) RTT'de kuyrukla ayırt edilemez: en çok bir kademe iner, pencere yeni
        // tabanı öğrenince geri çıkar. Adım anında geç kalan birkaç paket karşının raporunda
        // kayıp sayılır; FEC kısa süre açılabilir (`Dayanıklı`, 40 kbps).
        if sc.steps[0].1 == 0 {
            assert_eq!(on.min_bitrate, 64_000, "{}", sc.name);
        } else {
            assert!(on.min_bitrate >= 40_000, "{}", sc.name);
            assert_eq!(
                on.bitrate_log.last().map(|l| l.1),
                Some(64_000),
                "{}",
                sc.name
            );
        }
        if sc.jitter_ms == 0 {
            // Temiz ağda uyarlama sabit kiple aynı gecikmede kalır.
            assert!((on.target_sum / on.frames as f64 - 40.0).abs() < 0.01);
            assert!(on.si_sdr_db > 8.0, "{}", on.si_sdr_db);
        }
    }
}

/// Hız sınırı (64 kbps uplink, 10–25 s): tıkanıklıkta kademe iner, sınır kalkınca 5 s içinde
/// toparlanmaya başlar; sınır süresince bitrate salınmaz (en çok birkaç deneme).
#[test]
fn rate_limit_steps_down_and_recovers_within_5_s() {
    let sc = Scenario {
        rate_limit: Some((64, 10, 25)),
        seconds: 45,
        ..Scenario::base("uplink 64 kbps (10–25 s)")
    };
    let on = run(&sc, true, 0xBEEF);
    let pre = run_full(&sc, true, RateConfig::default(), pre_m4_jitter(), 0xBEEF);
    // 1. düzeltme turu jitter politikası (hızlı küçültme geri çekilmesi yok): karşılaştırma.
    let round1 = run_full(
        &sc,
        true,
        RateConfig::default(),
        AdaptiveConfig {
            shrink_backoff_ms: 0,
            ..AdaptiveConfig::default()
        },
        0xBEEF,
    );
    println!("{HEADER}");
    println!("{}", row(sc.name, "uyarlama", &on));
    println!(
        "{}",
        row(sc.name, "uyarlama (1. tur, geri çekilme yok)", &round1)
    );
    println!("{}", row(sc.name, "uyarlama (M4 öncesi)", &pre));
    println!("M4 öncesi hedef izi: {:?}", pre.target_trace);
    println!("bitrate geçmişi: {:?}", on.bitrate_log);
    println!("hedef izi: {:?}", on.target_trace);
    // Sınır sürerken en az bir aşağı adım.
    assert!(on.min_bitrate < 64_000, "{:?}", on.bitrate_log);
    // Sınır kalktıktan (25 s) sonra ilk yukarı adım ≤ 5 s içinde.
    let mut last = 0u32;
    let mut first_up_after = None;
    for &(ts, b) in &on.bitrate_log {
        if ts >= 25.0 && b > last && first_up_after.is_none() {
            first_up_after = Some(ts);
        }
        last = b;
    }
    let up = first_up_after.expect("toparlanma yok");
    assert!(up - 25.0 <= 5.0, "toparlanma {:.1} s sonra", up - 25.0);
    // Değişiklikler arası ≥ 1 s (T005-D6) ve toplam değişiklik sınırlı (salınım yok).
    for w in on.bitrate_log.windows(2) {
        assert!(w[1].0 - w[0].0 >= 1.0 - 1e-9, "{:?}", on.bitrate_log);
    }
    assert!(
        on.changes <= 12,
        "{} değişiklik: {:?}",
        on.changes,
        on.bitrate_log
    );
    // M4: tıkanıklık bölümü (10–25 s) bitince jitter hedefi ≤ 10 s içinde bölüm öncesi değerinin
    // en çok 20 ms üstüne döner (uzun pencerenin bayat yüksek gecikmeleri hedefi tutmaz). H1
    // geri çekilmesi (yinelenen patlamada hızlı küçültme öncesi kural) tek bir tıkanıklık
    // bölümünde devreye girmez: bölüm içindeki tek yoklama patlaması tek yeniden büyümedir.
    let back_after = |o: &Outcome| {
        let before = o
            .target_trace
            .iter()
            .rfind(|(ts, _)| *ts < 10.0)
            .map(|x| x.1)
            .unwrap();
        let back = o
            .target_trace
            .iter()
            .find(|(ts, tg)| *ts >= 25.0 && *tg <= before + 20)
            .map(|x| x.0);
        (before, back.map(|b| b - 25.0))
    };
    let (before, back) = back_after(&on);
    let back = back.expect("hedef geri dönmedi");
    println!(
        "M4: bölüm öncesi hedef {before} ms; bölüm sonundan {back:.1} s sonra ≤ {} ms (1. tur: {:?} s, M4 öncesi: {:?} s)",
        before + 20,
        back_after(&round1).1,
        back_after(&pre).1
    );
    assert!(back <= 10.0, "{:?}", on.target_trace);
}

/// Aynı tohumla önce (T023 kuralı kapalı) / sonra koşuları; hücreler paralel.
fn t023_before_after(cells: &[(Scenario, u64)]) -> Vec<(Outcome, Outcome)> {
    let before = RateConfig {
        standing_hold_ms: 0,
        ..RateConfig::default()
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((sc, seed)) = cells.get(i) else {
                        break;
                    };
                    let r = (
                        run_with(sc, true, before, *seed),
                        run_with(sc, true, RateConfig::default(), *seed),
                    );
                    done.lock().unwrap().push((i, r));
                }
            });
        }
    });
    let mut v = done.into_inner().unwrap();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

fn t023_limit(kbps: u32) -> Scenario {
    Scenario {
        rate_limit: Some((kbps, 10, 70)),
        seconds: 90,
        ..Scenario::base("dar hat")
    }
}

fn t023_print(name: &str, seed: u64, b: &Outcome, a: &Outcome) {
    let c = |o: &Outcome| {
        format!(
            "{:.0} | {:.2} | {:.2} | {:.0} | {} | {:.1} | {:.1}",
            o.limited_queue_ms(),
            o.limited_loss_pct(),
            o.audible_plc_pct(),
            o.target_sum / o.frames.max(1) as f64,
            o.changes,
            o.payload_bytes as f64 * 8.0 / 1000.0 / (o.sent.max(1) as f64 * 0.02),
            o.playout_si_sdr_db
        )
    };
    println!("| {name} | {seed:#x} | {} | {} |", c(b), c(a));
}

const T023_HEADER: &str = "| senaryo | tohum | önce: kuyruk ms | kayıp % | duyulan PLC % | ort. hedef ms | değişiklik | opus kbps | oynatma SI-SDR | sonra: kuyruk ms | kayıp % | duyulan PLC % | ort. hedef ms | değişiklik | opus kbps | oynatma SI-SDR |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|";

/// T023 kabul 6 (kısa küme): gerçek Opus ile dar hat (10–70 s), aynı tohum, önce/sonra.
/// Kuyruk ve kayıp kötüleşmez (kuyrukta 3 ms ölçüm payı); 51 ve 61 kbps'te kuyruk azalır.
#[test]
fn standing_queue_rule_with_real_opus_on_narrow_links() {
    let caps = [51u32, 61, 65];
    let cells: Vec<_> = caps.iter().map(|&k| (t023_limit(k), 0xBEEF)).collect();
    println!("{T023_HEADER}");
    for (cap, (b, a)) in caps.iter().zip(t023_before_after(&cells)) {
        t023_print(&format!("{cap} kbps"), 0xBEEF, &b, &a);
        let (qb, qa) = (b.limited_queue_ms(), a.limited_queue_ms());
        assert!(qa <= 60.0 && qa <= qb + 3.0, "{cap}: {qb} → {qa}");
        assert!(a.limited_loss_pct() <= b.limited_loss_pct(), "{cap}");
        if *cap != 65 {
            assert!(qa < qb, "{cap}: {qb} → {qa}");
        }
    }
}

/// T023 kabul 6 (tam tablo; ölçüm): 46–90 kbps, iki tohum ve bütün kayıp/jitter senaryoları.
/// Hız sınırsız senaryolarda karar dizisi önce/sonra aynı kalmalıdır.
#[test]
#[ignore = "uzun ölçüm tablosu: --ignored --nocapture ile elle koşulur"]
fn standing_queue_rule_full_matrix() {
    let mut cells = Vec::new();
    for kbps in (46..=90).step_by(1) {
        for seed in [0xBEEF, 0x7023] {
            cells.push((t023_limit(kbps), seed));
        }
    }
    let limited = cells.len();
    for (i, sc) in loss_scenarios().into_iter().enumerate() {
        cells.push((sc, 0x1055_0000 + i as u64));
    }
    for (i, sc) in jitter_scenarios().into_iter().enumerate() {
        cells.push((sc, 0x7177_E000 + i as u64));
    }
    println!("{T023_HEADER}");
    for (i, ((sc, seed), (b, a))) in cells.iter().zip(t023_before_after(&cells)).enumerate() {
        let name = sc
            .rate_limit
            .map_or(sc.name.to_owned(), |l| format!("{} kbps", l.0));
        t023_print(&name, *seed, &b, &a);
        if i >= limited {
            assert_eq!(b.bitrate_log, a.bitrate_log, "{name}");
        }
    }
}

/// Her kademe/profil için tel bitrate'i (BENZETİM: aynı sentetik sinyal, opus yükü + paket başına
/// 64 B tahmini; gerçek kablo ölçümü değil) ve TOC mod histogramı (FEC'li profilde SILK/hybrid
/// ve LBRR kanıtı).
#[test]
fn wire_bitrate_and_toc_per_profile() {
    let signal = speech_like(20.0, 77);
    println!(
        "| profil | kademe | FEC | plp | opus kbps | tahmini IPv4 tel kbps | SILK/hybrid/CELT | LBRR % |\n|---|---|---|---|---|---|---|---|"
    );
    for fec in [false, true] {
        for rung in 0..profile::BITRATE_LADDER_BPS.len() {
            let p: EncoderParams = profile::for_rung(rung, fec, 10);
            let mut enc = OpusEncoder::new(&p).unwrap();
            let mut buf = [0u8; MAX_OPUS_PAYLOAD];
            let mut h = ModeHistogram::default();
            let frames = signal.len() / FRAME;
            for f in 0..frames {
                let e = enc
                    .encode(&signal[f * FRAME..(f + 1) * FRAME], &mut buf)
                    .unwrap();
                h.record(&buf[..e.len]);
            }
            let secs = frames as f64 * 0.02;
            let opus = h.bytes as f64 * 8.0 / secs / 1000.0;
            let wire =
                (h.bytes as f64 + frames as f64 * WIRE_OVERHEAD_BYTES as f64) * 8.0 / secs / 1000.0;
            println!(
                "| {:?} | {} kbps | {} | {} | {:.1} | {:.1} | {}/{}/{} | {:.0} |",
                p.profile,
                profile::BITRATE_LADDER_BPS[rung] / 1000,
                p.fec,
                p.packet_loss_perc,
                opus,
                wire,
                h.modes[OpusMode::SilkOnly.index()],
                h.modes[OpusMode::Hybrid.index()],
                h.modes[OpusMode::CeltOnly.index()],
                100.0 * h.lbrr as f64 / h.packets as f64
            );
            // Tel bitrate'i hedefle uyumlu (VBR: ±%35) ve hiçbir profil 100 kbps tel sınırını aşmıyor.
            assert!(
                opus < f64::from(p.bitrate_bps) / 1000.0 * 1.35,
                "{p:?} {opus}"
            );
            assert!(wire < 100.0, "{p:?} {wire}");
            if p.fec {
                // FEC yalnız SILK/hybrid'de çalışır: CELT'e kaçmamalı, LBRR üretilmeli.
                assert_eq!(h.modes[OpusMode::CeltOnly.index()], 0, "{p:?} {h:?}");
                assert!(h.lbrr * 2 > h.packets, "{p:?} {h:?}");
            }
        }
    }
}

/// Ağsız codec tabanı (SI-SDR üst sınırı): aynı sentetik sinyal, her kademe, kayıpsız.
#[test]
fn codec_only_si_sdr_baseline() {
    let signal = speech_like(4.0, 1);
    for fec in [false, true] {
        for rung in 0..profile::BITRATE_LADDER_BPS.len() {
            let p = profile::for_rung(rung, fec, 10);
            let mut enc = OpusEncoder::new(&p).unwrap();
            let mut dec = OpusDecoder::new().unwrap();
            let mut buf = [0u8; MAX_OPUS_PAYLOAD];
            let mut pcm = [0.0f32; FRAME];
            let mut out = Vec::new();
            for f in 0..signal.len() / FRAME {
                let e = enc
                    .encode(&signal[f * FRAME..(f + 1) * FRAME], &mut buf)
                    .unwrap();
                let n = dec.decode(&buf[..e.len], &mut pcm).unwrap();
                out.extend_from_slice(&pcm[..n]);
            }
            let la = enc.lookahead_samples() as usize;
            let r = &signal[48_000..3 * 48_000];
            let best = (la - 48..=la + 48)
                .map(|lag| si_sdr(r, &out[48_000 + lag..3 * 48_000 + lag]))
                .fold(f64::MIN, f64::max);
            println!(
                "codec tabanı: {:?} {} kbps FEC={} → SI-SDR {best:.1} dB",
                p.profile,
                p.bitrate_bps / 1000,
                p.fec
            );
            assert!(best > 8.0, "{p:?}: {best}");
        }
    }
}
