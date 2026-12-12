//! Uçtan uca: sahte cihaz → pipeline → gerçek QUIC (loopback, sabitlenmiş eş) → pipeline →
//! sahte cihaz; iki yön, bozma katmanıyla; tel bitrate'i tahminle karşılaştırma.
//! Yalnız loopback (127.0.0.1) kullanılır. Debug'da `AllocDisabler` (pipeline ve cihaz
//! thread'lerinin RT bölgeleri).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

mod common;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::net::transport::Transport;
use sv_engine::pipeline::{Pipeline, PipelineConfig};
use sv_net::identity::Identity;
use sv_net::impair::{ImpairConfig, ImpairedTransport};
use sv_net::transport::{EndpointOptions, QuicTransport, SvEndpoint};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn lo() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

struct Pair {
    _a: SvEndpoint,
    _b: SvEndpoint,
    ta: QuicTransport,
    tb: QuicTransport,
}

async fn pinned_pair() -> Pair {
    let a = SvEndpoint::bind(
        lo(),
        Identity::generate().unwrap(),
        EndpointOptions::default(),
    )
    .unwrap();
    let b = SvEndpoint::bind(
        lo(),
        Identity::generate().unwrap(),
        EndpointOptions::default(),
    )
    .unwrap();
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let addr = b.local_addr().unwrap();
    let (ta, acc) = tokio::join!(a.dial_pinned(addr, b.public_key()), async {
        tokio::time::timeout(Duration::from_secs(5), b.accept()).await
    });
    let ta = ta.unwrap();
    let tb = acc.unwrap().unwrap().transport;
    ta.set_media_enabled(true);
    tb.set_media_enabled(true);
    Pair {
        _a: a,
        _b: b,
        ta,
        tb,
    }
}

fn backend(signal: FakeSignal) -> FakeBackend {
    let mut b = FakeBackend::new(FakeConfig {
        signal,
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    b.enable_render_tap(48_000 * 2 * 8);
    b
}

fn cfg() -> PipelineConfig {
    PipelineConfig {
        mmcss: false,
        ..PipelineConfig::default()
    }
}

fn sine(freq_hz: f32) -> FakeSignal {
    FakeSignal::Sine {
        freq_hz,
        amplitude: 0.3,
    }
}

/// İki yön, B'nin alımında %5 kayıp + 0–15 ms jitter: iki tarafta da karşının tonu duyulur;
/// kayıplar PLC ile doldurulur; pipeline yeniden başlamaz.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quic_loopback_both_directions_with_impairment() {
    let p = pinned_pair().await;
    let mut ta = p.ta;
    let impair = ImpairConfig {
        seed: 3,
        loss: 0.05,
        jitter: Duration::from_millis(15),
        ..ImpairConfig::default()
    };
    let mut tb = ImpairedTransport::new(p.tb, ImpairConfig::default(), impair);
    let mut ba = backend(sine(440.0));
    let mut bb = backend(sine(880.0));
    let pa = Pipeline::start(
        &mut ba,
        ta.take_datagram_channels().unwrap(),
        ta.tx_wake_signal(),
        cfg(),
    )
    .unwrap();
    let pb = Pipeline::start(
        &mut bb,
        tb.take_datagram_channels().unwrap(),
        tb.inner().tx_wake_signal(),
        cfg(),
    )
    .unwrap();
    let (mut tap_a, mut tap_b) = (ba.take_render_tap().unwrap(), bb.take_render_tap().unwrap());
    tokio::time::sleep(Duration::from_secs(3)).await;
    let out_a = drain_tap(&mut tap_a, 2);
    let out_b = drain_tap(&mut tap_b, 2);
    let (sa, sb) = (pa.snapshot(), pb.snapshot());
    eprintln!("A {sa:?}\nB {sb:?}");
    let tail = |x: &[f32]| x[x.len() - 48_000..].to_vec();
    let (ta_out, tb_out) = (tail(&out_a), tail(&out_b));
    let a880 = tone_amplitude(&ta_out, 48_000.0, 880.0);
    let a440 = tone_amplitude(&ta_out, 48_000.0, 440.0);
    let b440 = tone_amplitude(&tb_out, 48_000.0, 440.0);
    let b880 = tone_amplitude(&tb_out, 48_000.0, 880.0);
    eprintln!("A: 880 Hz {a880:.3} (440 {a440:.3}); B: 440 Hz {b440:.3} (880 {b880:.3})");
    // Eşikler cömerttir (ton genliği 0,3): yükte debug RX turu 10 ms'yi aşabilir, geç
    // frame'ler atılır/gizlenir ve genlik düşer; yüksüz koşuda ≈0,30 ölçülür.
    assert!(a880 > 0.1 && a440 < 0.02, "A karşının tonunu duymuyor");
    assert!(b440 > 0.1 && b880 < 0.02, "B karşının tonunu duymuyor");
    assert!(
        sb.rx_concealed + sb.rx_fec_recovered > 0,
        "kayıp görülmedi: {sb:?}"
    );
    // A yönünde bozma yok: gizleme yalnız CPU açlığından (geç frame) gelebilir; %10'u aşmamalı.
    assert!(
        sa.rx_concealed * 10 <= sa.rx_frames,
        "A yönünde bozma yok: {sa:?}"
    );
    assert_eq!(
        sa.tx_restarts + sa.rx_restarts + sb.tx_restarts + sb.rx_restarts,
        0
    );
    assert_eq!(sa.rx_bad_datagrams + sb.rx_bad_datagrams, 0);
    pa.shutdown();
    pb.shutdown();
}

/// Tel bitrate'i: 64 kbps Opus (Kalite, 20 ms), beyaz gürültü (VBR hedefe yakın kodlar).
/// Tahmin (ARCHITECTURE §3): IPv4'te 89,6 kbps = Opus yükü + paket başına 64 B (8 B
/// SefaVoice başlığı + ~28 B QUIC kısa başlık/DATAGRAM çerçevesi/AEAD + 8 B UDP + 20 B IP).
/// Ölçüm: quinn UDP gönderim sayaçları (yük + 28 B/datagram IP/UDP), aynı pencerede pipeline'ın
/// yük sayacı. Kabul: tahminin ±%15'i.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wire_bitrate_matches_estimate() {
    let mut p = pinned_pair().await;
    let mut ba = backend(FakeSignal::Samples(noise(4, 48_000, 0.3, 9)));
    let mut bb = backend(FakeSignal::Silence);
    let pa = Pipeline::start(
        &mut ba,
        p.ta.take_datagram_channels().unwrap(),
        p.ta.tx_wake_signal(),
        cfg(),
    )
    .unwrap();
    let pb = Pipeline::start(
        &mut bb,
        p.tb.take_datagram_channels().unwrap(),
        p.tb.tx_wake_signal(),
        cfg(),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let s0 = pa.snapshot();
    let q0 = p.ta.raw_connection().stats();
    let path0 = p.ta.path_stats();
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let s1 = pa.snapshot();
    let q1 = p.ta.raw_connection().stats();
    let path1 = p.ta.path_stats();
    let secs = t0.elapsed().as_secs_f64();

    let frames = (s1.tx_frames - s0.tx_frames) as f64;
    let payload_bps = (s1.tx_payload_bytes - s0.tx_payload_bytes) as f64 * 8.0 / secs;
    let dgram_bps = (s1.tx_datagram_bytes - s0.tx_datagram_bytes) as f64 * 8.0 / secs;
    let udp_dgrams = (q1.udp_tx.datagrams - q0.udp_tx.datagrams) as f64;
    let udp_bytes = (path1.udp_tx_bytes - path0.udp_tx_bytes) as f64;
    let udp_bps = udp_bytes * 8.0 / secs;
    let ip_bps = (udp_bytes + 28.0 * udp_dgrams) * 8.0 / secs;
    let pps = frames / secs;
    // Tahmin, ölçülen Opus yükü üzerinden (encoder VBR'ı hedeften biraz sapabilir) ve
    // nominal 64 kbps üzerinden.
    let est_measured_payload = payload_bps + pps * 64.0 * 8.0;
    let est_nominal = 89_600.0;
    common_log(&format!(
        "tel bitrate: {frames} frame / {secs:.2} s ({pps:.1} pps), Opus yükü {:.1} kbps, \
         datagram {:.1} kbps, UDP yükü {:.1} kbps ({udp_dgrams} UDP datagramı), IPv4 \
         {:.1} kbps; tahmin (ölçülen yük + 64 B/paket) {:.1} kbps, nominal {:.1} kbps; \
         UDP datagram/frame {:.3}; UDP+QUIC ek yükü/paket {:.1} B",
        payload_bps / 1e3,
        dgram_bps / 1e3,
        udp_bps / 1e3,
        ip_bps / 1e3,
        est_measured_payload / 1e3,
        est_nominal / 1e3,
        udp_dgrams / frames,
        (udp_bytes - (s1.tx_datagram_bytes - s0.tx_datagram_bytes) as f64) / udp_dgrams,
    ));
    assert!((48.0..=52.0).contains(&pps), "{pps} pps");
    let dev = (ip_bps - est_measured_payload).abs() / est_measured_payload;
    assert!(
        dev <= 0.15,
        "ölçülen {ip_bps} bps, tahmin {est_measured_payload} bps (%{:.1})",
        dev * 100.0
    );
    let dev_nominal = (ip_bps - est_nominal).abs() / est_nominal;
    assert!(
        dev_nominal <= 0.15,
        "ölçülen {ip_bps} bps, nominal {est_nominal} (%{:.1})",
        dev_nominal * 100.0
    );
    pa.shutdown();
    pb.shutdown();
}

/// B3: PTT ön-kaydı (istenen 100 ms) gerçek `QuicTransport` pompasından (`target_depth = 3`,
/// yaş 60 ms) karşıya **sıra boşluğu olmadan** ulaşır: pipeline ön-kaydı pompanın
/// atmayacağı değere (2 frame) kırpar. Karşı uç ham datagramları okur.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ptt_preroll_reaches_peer_without_sequence_gaps() {
    use sv_core::net::datagram::{AudioFlags, Datagram, MAX_DATAGRAM_LEN, parse_datagram};
    use sv_core::pipeline::{PipelineCommand, PttConfig};
    let mut p = pinned_pair().await;
    let mut ba = backend(sine(440.0));
    let cfg = PipelineConfig {
        ptt: PttConfig {
            enabled: true,
            preroll_ms: 100,
            tail_ms: 0,
        },
        ..cfg()
    };
    let expected_preroll =
        sv_engine::pipeline::tx::preroll_cap_frames(&cfg.tx_queue, cfg.encoder.frame.samples());
    assert_eq!(expected_preroll, 2);
    let mut pa = Pipeline::start(
        &mut ba,
        p.ta.take_datagram_channels().unwrap(),
        p.ta.tx_wake_signal(),
        cfg,
    )
    .unwrap();
    let mut rx = p.tb.take_datagram_channels().unwrap().receiver;
    // PTT bırakıkken hiçbir şey gitmez; ön-kayıt dolar.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    assert!(rx.try_recv(&mut buf).is_none(), "PTT bırakıkken gönderim");
    assert!(pa.send(PipelineCommand::PttGate(true)).is_ok());
    let mut got: Vec<(u16, u32)> = Vec::new();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(400) {
        while let Some(n) = rx.try_recv(&mut buf) {
            if let Ok(Datagram::Audio(a)) = parse_datagram(&buf[..n])
                && !a.flags.contains(AudioFlags::SILENCE)
            {
                got.push((a.seq, a.timestamp));
            }
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let s = pa.snapshot();
    eprintln!("alınan ilk paketler: {:?}", &got[..got.len().min(6)]);
    assert_eq!(s.tx_preroll_frames, expected_preroll as u64, "{s:?}");
    assert!(got.len() > 10, "{got:?}");
    // İlk gönderilen paket (sıra 0 = en eski ön-kayıt frame'i) karşıya ulaştı; boşluk yok.
    assert_eq!(
        got[0].0, 0,
        "en eski ön-kayıt frame'i pompada atıldı: {got:?}"
    );
    for w in got.windows(2) {
        assert_eq!(w[1].0, w[0].0.wrapping_add(1), "sıra boşluğu: {got:?}");
        assert_eq!(w[1].1, w[0].1.wrapping_add(960), "zaman boşluğu: {got:?}");
    }
    pa.shutdown();
}

fn common_log(line: &str) {
    use std::io::Write as _;
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(line.as_bytes());
    let _ = e.write_all(b"\n");
}
