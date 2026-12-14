//! Gerçek pipeline thread'leri + sahte cihaz thread'leri (gerçek zamanlı ya da elle
//! tıklatılan): RX yalnız render uyandırmasıyla üretir; komut yönlendirmesi; cihaz yeniden
//! açılışı; denetleyici; temiz kapanış. Debug'da `AllocDisabler`: pipeline thread'lerinin
//! `rt_section` gövdelerinde allocation süreci durdurur.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal, FakeTicker};
use sv_core::audio::Direction;
use sv_core::engine::{EngineEvent, SessionCommand};
use sv_core::pipeline::{PipelineCommand, PipelineThread};
use sv_engine::controller::{Controller, ControllerInput};
use sv_engine::pipeline::{MmcssStatus, Pipeline, PipelineConfig};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const T5: Duration = Duration::from_secs(5);
/// Koşul beklemeleri için cömert üst sınır (yalnız başarısızlıkta beklenir).
const T10: Duration = Duration::from_secs(10);

fn sine_backend(pacing: FakePacing) -> FakeBackend {
    FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing,
        ..FakeConfig::default()
    })
    .unwrap()
}

fn cfg() -> PipelineConfig {
    PipelineConfig {
        mmcss: false,
        ..PipelineConfig::default()
    }
}

/// ADR-006: RX'i süren tek saat render cihazıdır. Cihaz tıklamazken RX hiç ses üretmez
/// (yalnız canlılık turları); her render periyodu en çok bir periyotluk üretim tetikler.
#[test]
fn rx_produces_only_on_render_wake() {
    let ticker = FakeTicker::new();
    let mut backend = sine_backend(FakePacing::Manual(ticker.clone()));
    let p = Pipeline::start(&mut backend, mem_loop(), None, cfg()).unwrap();
    assert!(wait_until(T5, || ticker.registered() == 2));
    // En az üç canlılık turunu bekle (sabit uyku yerine koşul: öncelik verilmemiş RX thread'i
    // macOS runner'ında park(50 ms)'den onlarca ms geç dönebilir; T015-O6). Sonra, o turlar
    // boyunca ses üretilmediği denetlenir.
    let turns_ok = wait_until(T10, || p.snapshot().rx_timeouts >= 3);
    let s = p.snapshot();
    assert!(turns_ok, "canlılık turları: {}", s.rx_timeouts);
    assert_eq!(s.rx_blocks, 0, "render tıklamadan RX ses üretti");
    assert_eq!(s.rx_wakeups, 0);
    assert_eq!(s.tx_frames, 0, "yakalama yokken TX kodladı");

    let ticks = 50u64;
    for _ in 0..ticks {
        let turns = |s: &sv_engine::pipeline::PipelineSnapshot| s.rx_wakeups + s.rx_timeouts;
        let before = turns(&p.snapshot());
        ticker.tick(1);
        assert!(ticker.wait_idle(T5));
        // RX'in tıktan sonra en az bir turu bitirmesini bekle (uyandıysa üretim, eşik
        // altına inilmediyse canlılık turu). Render yalnız halka hedefin altına inince
        // uyandırır; sabit bekleme yerine olay beklenir, yük altında da sıralı kalır.
        assert!(wait_until(T5, || turns(&p.snapshot()) > before));
    }
    std::thread::sleep(Duration::from_millis(100));
    let s = p.snapshot();
    // İlk uyanış halkayı hedefe (20 ms = 2 blok) doldurur; sonra periyot başına bir blok.
    assert!(
        s.rx_blocks >= ticks - 5 && s.rx_blocks <= ticks + 2,
        "rx_blocks {} / {ticks} render periyodu",
        s.rx_blocks
    );
    assert!(s.rx_wakeups <= ticks, "{}", s.rx_wakeups);
    assert!(s.tx_frames >= ticks / 2 - 2, "{}", s.tx_frames);

    // Tıklama durunca üretim de durur.
    let before = p.snapshot().rx_blocks;
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(p.snapshot().rx_blocks, before);
    p.shutdown();
}

/// Gerçek zamanlı sahte cihazlarla iki pipeline (A ↔ B, bellek içi bağ): ses geçer;
/// susturma `Pipeline::send` ile uygulanır ve PLC çalıştırmaz; kapanış temiz.
#[test]
fn realtime_fake_devices_two_pipelines() {
    let (ca, cb) = mem_pair();
    let mut ba = sine_backend(FakePacing::RealTime);
    let mut bb = FakeBackend::new(FakeConfig {
        signal: FakeSignal::Silence,
        ..FakeConfig::default()
    })
    .unwrap();
    bb.enable_render_tap(48_000 * 2 * 6);
    let mut pa = Pipeline::start(&mut ba, ca, None, cfg()).unwrap();
    let pb = Pipeline::start(&mut bb, cb, None, cfg()).unwrap();
    let mut tap = bb.take_render_tap().unwrap();
    assert_eq!(pa.snapshot().tx_mmcss, MmcssStatus::NotRequested);

    std::thread::sleep(Duration::from_millis(1_500));
    let talk = drain_tap(&mut tap, 2);
    let n = talk.len();
    assert!(n > 48_000, "{n}");
    let level = rms(&talk[n - 24_000..]);
    assert!(level > 0.15, "B'de ses yok: {level}");

    assert!(pa.send(PipelineCommand::SetMuted(true)).is_ok());
    std::thread::sleep(Duration::from_millis(1_000));
    let muted = drain_tap(&mut tap, 2);
    let m = muted.len();
    let quiet = rms(&muted[m - 24_000..]);
    assert!(quiet < 1e-3, "susturulmuşken ses: {quiet}");
    let sb = pb.snapshot();
    // Susma PLC çalıştırmamalı: yüksüz koşuda gizleme 0'dır; yük altında (CPU açlığı) geç
    // kalan bir frame gizlenebilir, bu yüzden her gizleme bir geç varışla açıklanmalı.
    assert!(
        sb.rx_concealed <= sb.rx_late,
        "susma PLC çalıştırmamalı: {sb:?}"
    );
    assert!(sb.rx_silence_frames > 0);
    let sa = pa.snapshot();
    assert_eq!(sa.tx_silence_packets, 3);
    assert_eq!(sa.tx_restarts + sb.rx_restarts, 0);
    assert!(pa.is_alive(PipelineThread::Tx) && pb.is_alive(PipelineThread::Rx));

    let t0 = Instant::now();
    pa.shutdown();
    pb.shutdown();
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "kapanış {:?}",
        t0.elapsed()
    );
}

/// Cihaz yeniden açılışı (ARCHITECTURE: `CihazYok` → yeniden aç, görüşme düşmez): render
/// akışı kapatılıp yenisi açılır, RX yeni uca geçer, ses sürer; eski uç RT dışında düşer.
#[test]
fn render_reopen_keeps_call_alive() {
    let mut backend = sine_backend(FakePacing::RealTime);
    let mut p = Pipeline::start(&mut backend, mem_loop(), None, cfg()).unwrap();
    // RX üretiyor (sabit uyku yerine koşul, T015-O6).
    assert!(
        wait_until(T10, || p.snapshot().rx_blocks > 20),
        "rx_blocks {}",
        p.snapshot().rx_blocks
    );
    backend.enable_render_tap(48_000 * 2 * 3);
    p.reopen(Direction::Render, &mut backend).unwrap();
    let mut tap = backend.take_render_tap().unwrap();
    std::thread::sleep(Duration::from_millis(1_000));
    let out = drain_tap(&mut tap, 2);
    let n = out.len();
    assert!(n > 24_000, "{n}");
    let level = rms(&out[n - 12_000..]);
    assert!(level > 0.15, "yeniden açılıştan sonra ses yok: {level}");
    // Yakalama da yeniden açılabilir.
    p.reopen(Direction::Capture, &mut backend).unwrap();
    let f0 = p.snapshot().tx_frames;
    assert!(wait_until(T5, || p.snapshot().tx_frames > f0 + 20));
    assert_eq!(p.collect_returned(), 0, "yanlış yönlenen komut yok");
    p.shutdown();
}

/// Denetleyici: medya komutları pipeline'a gider, metrikler ve alıcı raporu üretilir.
#[test]
fn controller_drives_pipeline() {
    let mut backend = sine_backend(FakePacing::RealTime);
    let p = Pipeline::start(&mut backend, mem_loop(), None, cfg()).unwrap();
    let mut c = Controller::new();
    c.attach(p).unwrap();
    let t0 = Instant::now();
    assert!(c.receiver_report(t0).is_none(), "ilk çağrı taban alır");
    std::thread::sleep(Duration::from_millis(1_100));
    let (seq, report) = c.receiver_report(Instant::now()).unwrap();
    assert_eq!(seq, 0);
    assert!(report.expected >= 40, "{report:?}");
    let r = c
        .handle(
            ControllerInput::Session(SessionCommand::SetMuted(true)),
            None,
            None,
        )
        .unwrap();
    assert!(r.is_none());
    std::thread::sleep(Duration::from_millis(300));
    let m = c.call_metrics(Default::default());
    assert!(m.tx_frames > 40, "{m:?}");
    // Bellek içi bağda kayıp yok: gizleme yalnız CPU açlığında geç kalan frame'den gelebilir.
    assert!(m.rx_concealed <= m.rx_late, "{m:?}");
    let silence = c.pipeline().unwrap().snapshot().tx_silence_packets;
    assert_eq!(silence, 3);
    // Cihaz olayı → yeniden açılış + UI olayları.
    c.handle(
        ControllerInput::Engine(EngineEvent::AudioStreamLost {
            direction: Direction::Render,
        }),
        None,
        Some(&mut backend),
    )
    .unwrap();
    let mut evs = Vec::new();
    while let Some(e) = c.next_event() {
        evs.push(e);
    }
    assert!(evs.iter().any(|e| matches!(
        e,
        EngineEvent::AudioDeviceStateChanged {
            direction: Direction::Render,
            state: sv_core::engine::AudioDeviceState::Ok
        }
    )));
    c.poll();
    c.stop_pipeline();
    assert!(c.pipeline().is_none());
}
