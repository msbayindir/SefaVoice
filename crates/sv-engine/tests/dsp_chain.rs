//! T008 kademe A/B1: gerçek DSP zinciri (`sv-dsp`, `Hafif`, `Güçlü` ve `Ham`) pipeline'a bağlıyken
//! gizlilik kuralı ve uçtan uca akış (sahte cihaz, deterministik sim).
//!
//! Gizlilik: "susturma/sağırlık etkinken yakalanan hiçbir örnek gönderilmez" (REVIEW
//! T005-B1), NS + AGC2 + limiter zinciri ve onun gecikme beyanıyla (334 / 480 örnek)
//! yeniden doğrulanır. Yöntem `privacy.rs` ile aynı: susturma pencerelerinde 3,7 kHz işaret
//! tonu; alıcı çıkışında Goertzel. Zincir gecikmeli olduğundan içerik denetimi esastır.
//! NS durağan tonu zamanla bastırabileceği için denetimin dişleri her zincirde ayrıca
//! sınanır (susturulmayan işaret alıcıda görülmeli).
//!
//! Debug'da `AllocDisabler` küresel ayırıcıdır (sıcak yol `rt_section` içinde): zincirin
//! pipeline içinde allocation yapmadığı da böylece sınanır.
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

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_core::net::datagram::MAX_DATAGRAM_LEN;
use sv_core::net::transport::{DatagramSender, SendOutcome};
use sv_core::pipeline::{NsMode, PipelineCommand, PttConfig};
use sv_dsp::chain::{DspConfig, DspControl, NsEngineKind, build_tx_chain};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const RATE: usize = 48_000;
const BLOCK: usize = 480;
const MARK_HZ: f64 = 3_700.0;

type Windows = Vec<(usize, usize)>;

/// Konuşma benzeri (genlik modülasyonlu, iki harmonikli) ses; işaret pencerelerinde 3,7 kHz.
fn marked_signal(total_steps: usize, windows: &[(usize, usize)]) -> FakeSignal {
    let mut v = Vec::with_capacity(total_steps * BLOCK);
    for k in 0..total_steps {
        let marked = windows.iter().any(|(a, b)| (*a..*b).contains(&k));
        for i in 0..BLOCK {
            let n = (k * BLOCK + i) as f64;
            let t = n / RATE as f64;
            let s = if marked {
                0.3 * (std::f64::consts::TAU * MARK_HZ * t).sin()
            } else {
                let env = 0.5 + 0.5 * (std::f64::consts::TAU * 4.0 * t).sin().abs();
                env * (0.2 * (std::f64::consts::TAU * 180.0 * t).sin()
                    + 0.1 * (std::f64::consts::TAU * 540.0 * t).sin())
            };
            v.push(s as f32);
        }
    }
    FakeSignal::Samples(Arc::from(v))
}

fn sim(total_steps: usize, windows: &[(usize, usize)], ptt: PttConfig) -> SimCall {
    SimCall::new(SimConfig {
        signal: marked_signal(total_steps + 10, windows),
        ptt,
        tap_seconds: (total_steps / 100 + 1) as u32,
        ..SimConfig::default()
    })
}

fn install(s: &mut SimCall, engine: NsEngineKind, mode: NsMode) -> u32 {
    let cfg = DspConfig {
        engine,
        ..DspConfig::default()
    };
    let chain = build_tx_chain(&cfg, &DspControl::new(mode)).unwrap();
    let latency = chain.latency_samples();
    s.tx_cmd(PipelineCommand::ReplaceTxChain(chain));
    latency
}

fn worst_marker(s: &mut SimCall) -> f64 {
    s.drain_tap()
        .chunks(960)
        .map(|w| tone_amplitude(w, RATE as f64, MARK_HZ))
        .fold(0.0, f64::max)
}

const CHAINS: [(NsEngineKind, NsMode); 4] = [
    (NsEngineKind::Sonora, NsMode::Light),
    // `Güçlü` (T008-B1): ürünün sonora anahtarı, kip `Strong` (NS VeryHigh + VAD kapısı).
    (NsEngineKind::Sonora, NsMode::Strong),
    (NsEngineKind::Nnnoiseless, NsMode::Light),
    (NsEngineKind::Sonora, NsMode::Raw),
];

/// Denetimin dişleri: zincir bağlıyken susturulmayan işaret tonu alıcıda görülür ve zincir
/// gerçekten çalışır (gecikme beyanı, NS bayrağı).
#[test]
fn canary_marker_passes_chain_when_not_muted() {
    for (engine, mode) in CHAINS {
        let w: Windows = vec![(150, 200)];
        let mut s = sim(300, &w, PttConfig::default());
        let latency = install(&mut s, engine, mode);
        s.run_ms(3_000);
        assert!(s.tx.latency_samples() >= latency);
        let sent = s.sent();
        let audio = sent.iter().filter(|p| !p.silence).count();
        assert!(audio > 100, "{engine:?}/{mode:?}: ses gitmedi ({audio})");
        // NS bayrağı Hafif'te ve Güçlü'de; Ham'da yok.
        let ns = sent.iter().filter(|p| !p.silence && p.ns).count();
        if mode == NsMode::Raw {
            assert_eq!(ns, 0, "{engine:?}/{mode:?}");
        } else {
            assert!(ns > 100, "{engine:?}/{mode:?}: NS bayrağı {ns}");
        }
        let worst = worst_marker(&mut s);
        assert!(
            worst >= 0.03,
            "{engine:?}/{mode:?}: denetim işaret tonunu görmedi ({worst:.3})"
        );
    }
}

/// Susturma pencerelerinde yakalanan ses (işaret) zincir bağlıyken de gönderilmez; PTT'li
/// ve PTT'siz, kısa ve uzun pencereler.
#[test]
fn muted_audio_never_leaks_through_dsp_chain() {
    for (engine, mode) in CHAINS {
        for ptt_cfg in [
            PttConfig::default(),
            PttConfig {
                enabled: true,
                preroll_ms: 100,
                tail_ms: 180,
            },
        ] {
            let w: Windows = vec![(150, 200), (260, 263), (300, 330)];
            let mut s = sim(450, &w, ptt_cfg);
            install(&mut s, engine, mode);
            if ptt_cfg.enabled {
                s.tx_cmd(PipelineCommand::PttGate(true));
            }
            for k in 0..450usize {
                for (a, b) in &w {
                    if k == *a {
                        s.tx_cmd(PipelineCommand::SetMuted(true));
                    }
                    if k == *b {
                        s.tx_cmd(PipelineCommand::SetMuted(false));
                    }
                }
                s.step();
            }
            let sent = s.sent();
            let after = sent
                .iter()
                .filter(|p| !p.silence && u64::from(p.ts) >= (340 * BLOCK) as u64)
                .count();
            assert!(
                after > 30,
                "{engine:?}/{mode:?}: susturma sonrası ses {after}"
            );
            let worst = worst_marker(&mut s);
            assert!(
                worst < 0.03,
                "{engine:?}/{mode:?}/ptt={}: alıcıda işaret tonu {worst:.3}",
                ptt_cfg.enabled
            );
        }
    }
}

/// Kısa susturma (20 ms): gönderilen her ses paketinin **içerdiği girdi aralığı** (zincir
/// gecikmesi kadar geride: `[ts − L, ts + 960 − L)`) susturma penceresiyle kesişmez ve
/// alıcıda işaret yoktur. L = zincirin beyanı (`sv-dsp/tests/latency.rs` ile ölçülüp
/// sabitlendi): `Ham`/`Hafif` 334, `Güçlü` 814 (T008-B1 düzeltme 1). Susturma (960 örnek)
/// L'den uzun olduğundan susturma öncesi gecikme hattı içeriği susturma sırasında (kirli
/// frame'lerde) boşalır; L'den kısa susturma `short_mute_shorter_than_strong_latency_*`.
#[test]
fn short_mute_through_delayed_chain_never_sends_muted_input() {
    for (engine, mode) in CHAINS {
        let w: Windows = vec![(200, 202)];
        let mut s = sim(400, &w, PttConfig::default());
        let latency = install(&mut s, engine, mode) as u64;
        s.run_ms(2_000);
        s.tx_cmd(PipelineCommand::SetMuted(true));
        s.run_ms(20);
        s.tx_cmd(PipelineCommand::SetMuted(false));
        s.run_ms(1_000);
        let sent = s.sent();
        let (ms, me) = ((200 * BLOCK) as u64, (202 * BLOCK) as u64);
        for p in sent.iter().filter(|p| !p.silence) {
            let a = u64::from(p.ts).saturating_sub(latency);
            let b = u64::from(p.ts) + 960 - latency;
            assert!(
                b <= ms || a >= me,
                "{engine:?}/{mode:?}: susturma sırasında yakalanan girdi gönderildi: ts {}",
                p.ts
            );
        }
        assert!(
            sent.iter()
                .any(|p| !p.silence && u64::from(p.ts) >= me + latency)
        );
        let worst = worst_marker(&mut s);
        assert!(
            worst < 0.03,
            "{engine:?}/{mode:?}: alıcıda işaret {worst:.3}"
        );
    }
}

/// Kip değişimi pipeline içinde (atomik, zincir değişmeden; Ham/Hafif/Güçlü): ses akışı kesilmez, NS bayrağı
/// kipe uyar, deadline kaçırma yok.
#[test]
fn runtime_mode_switch_inside_pipeline() {
    let mut s = sim(600, &[], PttConfig::default());
    let control = DspControl::new(NsMode::Light);
    let chain = build_tx_chain(&DspConfig::default(), &control).unwrap();
    s.tx_cmd(PipelineCommand::ReplaceTxChain(chain));
    s.run_ms(1_000);
    control.set_mode(NsMode::Raw);
    s.run_ms(1_000);
    control.set_mode(NsMode::Light);
    s.run_ms(1_000);
    control.set_mode(NsMode::Strong);
    s.run_ms(1_000);
    control.set_mode(NsMode::Raw);
    s.run_ms(1_000);
    let sent = s.sent();
    let audio: Vec<_> = sent.iter().filter(|p| !p.silence).collect();
    assert!(audio.len() > 240, "ses {}", audio.len());
    let in_range = |a: usize, b: usize| {
        audio
            .iter()
            .filter(|p| (a * BLOCK..b * BLOCK).contains(&(p.ts as usize)))
            .collect::<Vec<_>>()
    };
    assert!(in_range(20, 95).iter().all(|p| p.ns));
    assert!(in_range(110, 195).iter().all(|p| !p.ns));
    assert!(in_range(210, 295).iter().all(|p| p.ns));
    // Güçlü'ye geçiş (Hafif → Güçlü) NS bayrağını korur; Güçlü → Ham bayrağı kaldırır.
    assert!(in_range(310, 395).iter().all(|p| p.ns));
    assert!(in_range(410, 495).iter().all(|p| !p.ns));
    assert!(!in_range(310, 395).is_empty() && !in_range(410, 495).is_empty());
    // Sıra numaraları kesintisiz (kip değişimi paket düşürmez).
    for w in audio.windows(2) {
        assert_eq!(w[1].seq, w[0].seq.wrapping_add(1));
    }
}

/// Gönderilen datagramların bayt kopyası (sıcak yolda allocation yok: önceden ayrılmış
/// SPSC halka, sabit boyutlu yuva).
struct Recorded {
    len: usize,
    buf: [u8; MAX_DATAGRAM_LEN],
}

struct Recorder {
    inner: Box<dyn DatagramSender>,
    out: rtrb::Producer<Recorded>,
}

impl DatagramSender for Recorder {
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
        if let Some(src) = datagram.get(..datagram.len().min(MAX_DATAGRAM_LEN)) {
            let mut r = Recorded {
                len: src.len(),
                buf: [0; MAX_DATAGRAM_LEN],
            };
            r.buf[..src.len()].copy_from_slice(src);
            assert!(self.out.push(r).is_ok(), "kayıt halkası doldu");
        }
        self.inner.try_send(datagram)
    }
}

struct NullSender;

impl DatagramSender for NullSender {
    fn try_send(&mut self, _: &[u8]) -> SendOutcome {
        SendOutcome::Rejected
    }
}

const BURST_MUTE: (usize, usize) = (200, 230);
const BURST_STEPS: usize = 450;

/// Konuşma benzeri sinyal (işaretsiz); `burst` ise [`BURST_MUTE`] penceresinin içi (iki blok
/// pay bırakılarak) yüksek geniş bantlı gürültüyle (±0,9, tohumlu) değiştirilir.
fn burst_signal(burst: bool) -> FakeSignal {
    let FakeSignal::Samples(base) = marked_signal(BURST_STEPS + 10, &[]) else {
        unreachable!()
    };
    let mut v = base.to_vec();
    if burst {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let (a, b) = ((BURST_MUTE.0 + 2) * BLOCK, (BURST_MUTE.1 - 2) * BLOCK);
        for s in &mut v[a..b] {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *s = ((x >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0) * 0.9;
        }
    }
    FakeSignal::Samples(Arc::from(v))
}

/// Bir koşu: zinciri kurar, [`BURST_MUTE`] boyunca susturur; gönderilen datagramlar.
fn burst_run(engine: NsEngineKind, mode: NsMode, burst: bool) -> Vec<(usize, Vec<u8>)> {
    let mut s = SimCall::new(SimConfig {
        signal: burst_signal(burst),
        tap_seconds: (BURST_STEPS / 100 + 1) as u32,
        ..SimConfig::default()
    });
    install(&mut s, engine, mode);
    let (prod, mut cons) = rtrb::RingBuffer::<Recorded>::new(1_024);
    let inner = std::mem::replace(&mut s.tx_io.sender, Box::new(NullSender));
    s.tx_io.sender = Box::new(Recorder { inner, out: prod });
    let mut out = Vec::new();
    for k in 0..BURST_STEPS {
        if k == BURST_MUTE.0 {
            s.tx_cmd(PipelineCommand::SetMuted(true));
        }
        if k == BURST_MUTE.1 {
            s.tx_cmd(PipelineCommand::SetMuted(false));
        }
        s.step();
        while let Ok(r) = cons.pop() {
            out.push((k, r.buf[..r.len].to_vec()));
        }
    }
    out
}

/// Bit düzeyinde gizlilik (T008-A F5): iki koşu, biri susturma sırasında yüksek geniş bantlı
/// patlama yakalıyor; başka her şey aynı (deterministik sim). Susturma sırasında zincire
/// sıfır verildiği için (T005-N3) zincirin ve kodlayıcının durumu iki koşuda aynı kalır:
/// gönderilen **her** datagram (susturma açıldıktan sonrakiler dahil) bayt bayt aynıdır.
/// Susturmada sıfır doldurma kaldırılırsa patlama NS/AGC2/kodlayıcı durumunu değiştirir ve
/// açılış sonrası paketler farklılaşır (bu test kırılır; doğrulama: T008-A rapor F5).
#[test]
fn muted_burst_does_not_change_any_sent_byte() {
    for (engine, mode) in CHAINS {
        let quiet = burst_run(engine, mode, false);
        let loud = burst_run(engine, mode, true);
        let after = |v: &[(usize, Vec<u8>)]| v.iter().filter(|(k, _)| *k >= BURST_MUTE.1).count();
        assert!(
            after(&quiet) > 30,
            "{engine:?}/{mode:?}: açılış sonrası datagram {}",
            after(&quiet)
        );
        assert_eq!(
            quiet.len(),
            loud.len(),
            "{engine:?}/{mode:?}: datagram sayısı farklı"
        );
        for ((kq, dq), (kl, dl)) in quiet.iter().zip(&loud) {
            assert_eq!(kq, kl, "{engine:?}/{mode:?}: gönderim adımı farklı");
            assert!(
                dq == dl,
                "{engine:?}/{mode:?}: adım {kq}'deki datagram farklı (susturma {:?})",
                BURST_MUTE
            );
        }
    }
}

/// Bir blokluk (10 ms) susturma — `Güçlü` gecikmesinden (814 örnek) kısa — sonra gönderilen
/// paketlerin içerdiği girdi aralığı `[ts − L, ts + 960 − L)`, susturmadan önceki son L örnek
/// ile susturma penceresinin birleşimiyle (`[ms − L, me)`) kesişmez: zincirin gecikme
/// hattında kalan susturma öncesi ses de açılıştan sonra gitmez (T005-N3 tutma). Üç durum:
/// 1. `Güçlü` (L = 814);
/// 2. `Hafif` ile açılış, bir blok sonra (334 örneklik tutma bitmeden) `Güçlü`'ye geçiş
///    (tutma o anki kipin gecikmesini izler: 814; eski kod açılıştaki 334'ü kullanırdı);
/// 3. `Hafif` (L = 334): tutma gereğinden uzun değil (dişler: açılıştan sonraki ilk frame
///    `Hafif`'te gider, `Güçlü`'de gitmez).
#[test]
fn short_mute_shorter_than_strong_latency_never_sends_pre_mute_tail() {
    use sv_dsp::strong::STRONG_NS_LATENCY;
    let sonora = sv_dsp::sonora_stage::SONORA_NS_LATENCY as u64;
    let strong = u64::from(STRONG_NS_LATENCY);
    for (start, at_unmute, l) in [
        (NsMode::Strong, NsMode::Strong, strong),
        (NsMode::Light, NsMode::Strong, strong),
        (NsMode::Light, NsMode::Light, sonora),
    ] {
        let mut s = sim(400, &[], PttConfig::default());
        let control = DspControl::new(start);
        let chain = build_tx_chain(&DspConfig::default(), &control).unwrap();
        s.tx_cmd(PipelineCommand::ReplaceTxChain(chain));
        s.run_ms(2_000);
        s.tx_cmd(PipelineCommand::SetMuted(true));
        s.run_ms(10);
        s.tx_cmd(PipelineCommand::SetMuted(false));
        // One block after unmuting (inside the hold of the old mode), the mode changes.
        s.run_ms(10);
        control.set_mode(at_unmute);
        s.run_ms(1_000);
        // Reported TX latency (encoder look-ahead + chain) follows the mode.
        assert!(u64::from(s.tx.latency_samples()) >= l);
        assert!(u64::from(s.tx.latency_samples()) < l + 480);
        let sent = s.sent();
        let (ms, me) = ((200 * BLOCK) as u64, (201 * BLOCK) as u64);
        let forbidden = (ms - l, me);
        for p in sent.iter().filter(|p| !p.silence) {
            let a = u64::from(p.ts).saturating_sub(l);
            let b = u64::from(p.ts) + 960 - l;
            assert!(
                b <= forbidden.0 || a >= forbidden.1,
                "{start:?}->{at_unmute:?}: susturma öncesi/sırası girdi gönderildi: ts {} \
                 (girdi {a}..{b}, yasak {forbidden:?})",
                p.ts
            );
        }
        // Dişler: açılıştan sonraki ilk frame (ts 202·480) yalnız Hafif'te gider.
        let first_after = sent
            .iter()
            .any(|p| !p.silence && u64::from(p.ts) == (202 * BLOCK) as u64);
        assert_eq!(
            first_after,
            at_unmute == NsMode::Light,
            "{start:?}->{at_unmute:?}: ilk frame"
        );
        assert!(sent.iter().any(|p| !p.silence && u64::from(p.ts) >= me + l));
    }
}
