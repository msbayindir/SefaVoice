//! RX frame süresi uyarlaması (REVIEW T005-B5b): karşı taraf 20 → 10 → 20 ms geçince RX
//! jitter/decode yolunu Opus TOC'tan algılayıp allocation'sız uyarlar; ses kesintisizdir.
//! Debug'da `AllocDisabler` (sıcak yol `rt_section` içinde; şerit geçişi dahil).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

mod common;

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_core::pipeline::{EncoderParams, FrameDuration, PipelineCommand};
use sv_engine::pipeline::rx::packet_frame_duration;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const RATE: usize = 48_000;

fn params(frame: FrameDuration) -> EncoderParams {
    EncoderParams {
        frame,
        ..EncoderParams::default()
    }
}

#[test]
fn toc_duration_detection() {
    // CELT FB 20 ms (config 31), tek frame.
    assert_eq!(packet_frame_duration(&[31 << 3]), Some(FrameDuration::Ms20));
    // CELT FB 10 ms (config 30).
    assert_eq!(packet_frame_duration(&[30 << 3]), Some(FrameDuration::Ms10));
    // SILK WB 10 ms × 2 (c = 1) = 20 ms.
    assert_eq!(
        packet_frame_duration(&[(8 << 3) | 1]),
        Some(FrameDuration::Ms20)
    );
    // Hybrid FB 20 ms (config 15).
    assert_eq!(packet_frame_duration(&[15 << 3]), Some(FrameDuration::Ms20));
    // 40 ms SILK, 2,5 ms CELT, c = 3 ile 4 × 5 ms = 20 ms, boş yük.
    assert_eq!(packet_frame_duration(&[2 << 3]), None);
    assert_eq!(packet_frame_duration(&[28 << 3]), None);
    assert_eq!(
        packet_frame_duration(&[(29 << 3) | 3, 4]),
        Some(FrameDuration::Ms20)
    );
    assert_eq!(packet_frame_duration(&[(29 << 3) | 3]), None);
    assert_eq!(packet_frame_duration(&[]), None);
}

/// 20 → 10 → 20 ms: her geçişte RX şerit değiştirir; PLC yok, kesinti yok, ton düzeyi
/// sabit.
#[test]
fn rx_follows_peer_frame_duration_both_ways_without_gap() {
    let mut sim = SimCall::new(SimConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        tap_seconds: 5,
        ..SimConfig::default()
    });
    sim.run_ms(1_000);
    assert_eq!(sim.rx.playout_frame(), FrameDuration::Ms20);
    sim.tx_cmd(PipelineCommand::SetEncoderParams(params(
        FrameDuration::Ms10,
    )));
    sim.run_ms(1_500);
    assert_eq!(sim.rx.playout_frame(), FrameDuration::Ms10);
    let mid = sim.sent();
    let ten: Vec<_> = mid.iter().filter(|p| p.at_us > 1_100_000).collect();
    for w in ten.windows(2) {
        assert_eq!(w[1].ts.wrapping_sub(w[0].ts), 480, "10 ms damga adımı");
        assert_eq!(w[1].seq, w[0].seq.wrapping_add(1));
    }
    sim.tx_cmd(PipelineCommand::SetEncoderParams(params(
        FrameDuration::Ms20,
    )));
    sim.run_ms(1_500);
    assert_eq!(sim.rx.playout_frame(), FrameDuration::Ms20);
    let s = sim.metrics.snapshot();
    eprintln!("{s:?}");
    assert_eq!(s.rx_frame_switches, 2, "{s:?}");
    assert_eq!(s.rx_concealed, 0, "{s:?}");
    assert_eq!(
        s.rx_late + s.rx_overflow_dropped + s.rx_rebuffers,
        0,
        "{s:?}"
    );
    assert_eq!(s.rx_frame_switch_stray, 0);
    assert_eq!(s.rx_decode_errors, 0);
    assert_eq!(s.rx_frame_ms, 20);
    let out = sim.drain_tap();
    let steady = &out[RATE / 2..RATE * 4];
    let wins = window_rms(steady, 480);
    let (lo, hi) = wins
        .iter()
        .fold((f64::MAX, 0.0f64), |(a, b), r| (a.min(*r), b.max(*r)));
    let dips: Vec<_> = wins
        .iter()
        .enumerate()
        .filter(|(_, r)| **r < 0.18)
        .map(|(i, r)| (500 + i * 10, (r * 1000.0).round() / 1000.0))
        .collect();
    eprintln!("10 ms RMS {lo:.3}..{hi:.3}; 0,18 altı pencereler (ms, RMS): {dips:?}");
    // Kesinti yok: 10 ms'lik bir boşluk pencereyi ≈0'a, 5 ms'lik ≈0,15'e indirirdi. 20 → 10
    // ms geçişinde Opus kip geçişinin ≤ 30 ms'lik hafif düzey düşüşü (ölçülen ≈ −%20)
    // kabul edilir; başka yerde düşüş yok.
    assert!(
        lo > 0.15 && hi < 0.25,
        "geçişte kesinti/sıçrama: {lo}..{hi}"
    );
    assert!(dips.len() <= 3, "{dips:?}");
}

/// Sıralı datagram kaynağı (yeniden sıralama sınaması için; sim bağı FIFO'dur).
struct ScriptRx(std::collections::VecDeque<Vec<u8>>);

impl sv_core::net::transport::DatagramReceiver for ScriptRx {
    fn try_recv(
        &mut self,
        out: &mut [u8; sv_core::net::datagram::MAX_DATAGRAM_LEN],
    ) -> Option<usize> {
        let d = self.0.pop_front()?;
        out[..d.len()].copy_from_slice(&d);
        Some(d.len())
    }
}

fn dgram(seq: u16, ts: u32, toc_config: u8) -> Vec<u8> {
    let mut buf = [0u8; sv_core::net::datagram::MAX_DATAGRAM_LEN];
    let payload = [toc_config << 3, 0xFF, 0xFF];
    let n = sv_core::net::datagram::encode_audio(
        sv_core::net::datagram::AudioFlags::empty(),
        seq,
        ts,
        &payload,
        &mut buf,
    )
    .unwrap();
    buf[..n].to_vec()
}

/// Geçişten sonra gelen eski süreli **ve** eski sıra numaralı (yeniden sıralanmış) paket
/// şeridi geri çevirmez ve çalınmaz; daha yeni sıra numaralı eski süreli paket ise meşru
/// bir geri geçiştir.
#[test]
fn reordered_old_duration_packet_after_switch_is_dropped() {
    use sv_engine::pipeline::rx::{RxCore, RxIo};
    let mut q = std::collections::VecDeque::new();
    for seq in 0..10u16 {
        q.push_back(dgram(seq, u32::from(seq) * 960, 31)); // CELT FB 20 ms
    }
    for seq in 10..20u16 {
        q.push_back(dgram(seq, 9_600 + u32::from(seq - 10) * 480, 30)); // 10 ms
    }
    let (p, mut c) = sv_audio_io::ring::render_ring(&F48_MONO, 200).unwrap();
    let back = sv_engine::pipeline::RenderBackEnd::new(p, F48_MONO, 20, 5_000).unwrap();
    let mut io = RxIo {
        back: Box::new(back),
        receiver: Box::new(ScriptRx(q)),
    };
    let metrics = sv_engine::pipeline::PipelineMetrics::new(10_000, 10_000);
    let mut rx = RxCore::new(
        sv_jitter::buffer::JitterConfig::default(),
        Box::new(sv_jitter::policy::FixedPolicy::new(40, 60)),
        sv_jitter::drift::DriftConfig::default(),
    )
    .unwrap();
    assert_eq!(rx.drain_network(&mut io, &metrics, 0), 20);
    assert_eq!(metrics.snapshot().rx_frame_switches, 1);
    // Geçiş sürerken (eski şerit çalınıyor) gelen eski 20 ms paketi eski şeride girer
    // (yinelenen paket olarak); çalma eski şerit boşalınca 10 ms şeridine geçer.
    let state = sv_engine::pipeline::rx::RxState::default();
    let mut sink = [0f32; 4_800];
    for k in 0..40u64 {
        use sv_core::audio::RenderSource as _;
        let _ = rx.produce(&mut io, &state, &metrics, k * 10_000);
        let _ = c.pull_interleaved(&mut sink[..480]);
    }
    assert_eq!(rx.playout_frame(), FrameDuration::Ms10);
    let mut q = std::collections::VecDeque::new();
    q.push_back(dgram(9, 9 * 960, 31)); // yeniden sıralanmış eski 20 ms paketi
    io.receiver = Box::new(ScriptRx(q));
    assert_eq!(rx.drain_network(&mut io, &metrics, 400_000), 1);
    let s = metrics.snapshot();
    assert_eq!(s.rx_frame_switches, 1, "geç paket şeridi geri çevirdi");
    assert_eq!(s.rx_frame_switch_stray, 1);
    assert_eq!(rx.receive_frame(), FrameDuration::Ms10);
    // Daha yeni sıra numaralı 20 ms paketi: meşru geri geçiş (ilk geçişten ≥ 200 ms sonra;
    // N7 en kısa bekleme).
    let mut q = std::collections::VecDeque::new();
    q.push_back(dgram(20, 14_400, 31));
    io.receiver = Box::new(ScriptRx(q));
    assert_eq!(rx.drain_network(&mut io, &metrics, 400_000), 1);
    let s = metrics.snapshot();
    assert_eq!(s.rx_frame_switches, 2);
    assert_eq!(rx.receive_frame(), FrameDuration::Ms20);
}

/// N7: her pakette süre değiştiren eş (20/10 ms dönüşümlü; patolojik ya da kötü niyetli).
/// En kısa bekleme (200 ms) yüzünden geçiş sayısı sınırlıdır; bekleme içinde gelen öteki
/// süreli paketler `stray` sayılır; geçiş kaynaklı sessiz/tamponlama frame'leri sayaçta
/// görünür.
#[test]
fn flapping_peer_switches_are_rate_limited_and_counted() {
    use sv_core::audio::RenderSource as _;
    use sv_engine::pipeline::rx::{RxCore, RxIo, RxState};
    let (p, mut c) = sv_audio_io::ring::render_ring(&F48_MONO, 200).unwrap();
    let back = sv_engine::pipeline::RenderBackEnd::new(p, F48_MONO, 20, 5_000).unwrap();
    let mut io = RxIo {
        back: Box::new(back),
        receiver: Box::new(ScriptRx(std::collections::VecDeque::new())),
    };
    let metrics = sv_engine::pipeline::PipelineMetrics::new(10_000, 10_000);
    let mut rx = RxCore::new(
        sv_jitter::buffer::JitterConfig::default(),
        Box::new(sv_jitter::policy::FixedPolicy::new(40, 60)),
        sv_jitter::drift::DriftConfig::default(),
    )
    .unwrap();
    let state = RxState::default();
    let mut sink = [0f32; 480];
    let (mut seq, mut ts) = (0u16, 0u32);
    let mut next_pkt_us = 0u64;
    let total_ms = 3_000u64;
    for step in 0..total_ms / 5 {
        let now = step * 5_000;
        let mut q = std::collections::VecDeque::new();
        while next_pkt_us <= now {
            // Dönüşümlü: çift sıra 20 ms (CELT FB 20), tek sıra 10 ms (CELT FB 10).
            let twenty = seq.is_multiple_of(2);
            q.push_back(dgram(seq, ts, if twenty { 31 } else { 30 }));
            let d = if twenty { 960 } else { 480 };
            ts = ts.wrapping_add(d);
            next_pkt_us += u64::from(d) * 1_000 / 48;
            seq = seq.wrapping_add(1);
        }
        io.receiver = Box::new(ScriptRx(q));
        let _ = rx.drain_network(&mut io, &metrics, now);
        if step % 2 == 0 {
            let _ = rx.produce(&mut io, &state, &metrics, now);
            let _ = c.pull_interleaved(&mut sink);
        }
    }
    let s = metrics.snapshot();
    eprintln!(
        "geçiş {} stray {} geçiş-sessizlik {} (paket {seq})",
        s.rx_frame_switches, s.rx_frame_switch_stray, s.rx_frame_switch_silence_frames
    );
    let max_switches = total_ms / 200 + 1;
    assert!(
        s.rx_frame_switches <= max_switches,
        "geçiş sınırsız: {} > {max_switches}",
        s.rx_frame_switches
    );
    assert!(s.rx_frame_switches >= 1);
    assert!(s.rx_frame_switch_stray > 0, "{s:?}");
    assert!(s.rx_frame_switch_silence_frames > 0, "{s:?}");
}
