//! T012-E: ağsız mikrofon testi sahte arka uçla (gerçek zamanlı thread'ler, ağ yok).
//!
//! Debug'da `AllocDisabler` küresel ayırıcıdır: işçinin işleme turu `rt_section` içindedir,
//! döngüde allocation olursa test süreci durur. Test hiçbir dosya açmaz/yazmaz; modülün dosya
//! G/Ç'si içermediği `mic_test::tests::module_has_no_file_io` ile ayrıca denetlenir.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use sv_audio_io::fake::{FakeBackend, FakeConfig, FakeSignal, RenderTap};
use sv_audio_io::stream::FormatProbe;
use sv_core::audio::{
    AudioBackend, AudioStream, CaptureWiring, DeviceFormat, DeviceId, DeviceInfo, DeviceSelector,
    Direction, RenderWiring, StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::pipeline::TxChain;
use sv_engine::meter::LevelMeter;
use sv_engine::mic_test::{MicTest, MicTestConfig, MicTestEnd, MicTestPhase};
use sv_engine::pipeline::DeviceBackend;
use sv_engine::session::BackendFactory;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// Sahte arka ucu sarar: render akışının çıkış kopyasını (tap) teste iletir; render açılışı
/// isteğe bağlı başarısız olur.
struct Tapped {
    inner: FakeBackend,
    tap: mpsc::SyncSender<RenderTap>,
    fail_render: bool,
}

impl AudioBackend for Tapped {
    fn list_devices(&self, d: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
        self.inner.list_devices(d)
    }
    fn open_capture(
        &mut self,
        o: &StreamOptions,
        w: CaptureWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        self.inner.open_capture(o, w)
    }
    fn open_render(
        &mut self,
        o: &StreamOptions,
        w: RenderWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        if self.fail_render {
            return Err(AudioError::DeviceBusy);
        }
        self.inner.enable_render_tap(48_000 * 2 * 20);
        let s = self.inner.open_render(o, w)?;
        if let Some(t) = self.inner.take_render_tap() {
            let _ = self.tap.try_send(t);
        }
        Ok(s)
    }
}

impl FormatProbe for Tapped {
    fn mix_format(&self, d: Direction, dev: &DeviceSelector) -> Result<DeviceFormat, AudioError> {
        self.inner.mix_format(d, dev)
    }
}

fn factory(amplitude: f32, fail_render: bool) -> (BackendFactory, mpsc::Receiver<RenderTap>) {
    let (tx, rx) = mpsc::sync_channel(1);
    let f: BackendFactory = Box::new(move || {
        let inner = FakeBackend::new(FakeConfig {
            signal: FakeSignal::Sine {
                freq_hz: 440.0,
                amplitude,
            },
            ..FakeConfig::default()
        })
        .ok()?;
        Some(Box::new(Tapped {
            inner,
            tap: tx,
            fail_render,
        }) as Box<dyn DeviceBackend>)
    });
    (f, rx)
}

fn notifier() -> (sv_engine::session::Notifier, Arc<AtomicUsize>) {
    let n = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&n);
    (
        Arc::new(move || {
            c.fetch_add(1, Ordering::Relaxed);
        }),
        n,
    )
}

fn wait_finished(t: &MicTest, limit: Duration) -> MicTestPhase {
    let start = Instant::now();
    while start.elapsed() < limit {
        if let p @ MicTestPhase::Finished(_) = t.phase() {
            return p;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    t.phase()
}

fn drain(tap: &mut RenderTap) -> Vec<f32> {
    let mut v = Vec::new();
    while let Ok(x) = tap.pop() {
        v.push(x);
    }
    v
}

/// Seviye ölçülür, geri dinletme mikrofonu kulaklığa verir, süre dolunca test kendiliğinden
/// kapanır ve arayüz iki kez (başladı, bitti) uyandırılır.
#[test]
fn level_and_loopback_then_time_up() {
    let (backend, taps) = factory(0.2, false);
    let (notify, notified) = notifier();
    let meter = Arc::new(LevelMeter::new());
    let cfg = MicTestConfig {
        duration: Duration::from_millis(800),
        ..MicTestConfig::default()
    };
    let t = MicTest::start(
        backend,
        cfg,
        Box::new(TxChain::new()),
        Arc::clone(&meter),
        true,
        Some(notify),
    )
    .unwrap();
    // Ölçüm gelene dek bekle.
    let start = Instant::now();
    let mut seen = None;
    while start.elapsed() < Duration::from_secs(3) {
        if let Some(r) = meter.read()
            && r.seq > 10
        {
            seen = Some(r);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let r = seen.expect("seviye ölçülmedi");
    assert!(r.speaking, "{r:?}");
    assert!((r.rms - 0.2 / 2f32.sqrt()).abs() < 0.03, "{r:?}");
    assert_eq!(t.phase(), MicTestPhase::Running);
    assert!(t.loopback_available());
    let phase = wait_finished(&t, Duration::from_secs(5));
    assert_eq!(phase, MicTestPhase::Finished(MicTestEnd::TimeUp));
    assert!(
        t.is_finished() || {
            std::thread::sleep(Duration::from_millis(200));
            t.is_finished()
        }
    );
    assert_eq!(notified.load(Ordering::Relaxed), 2);
    // Geri dinletme: kulaklığa gerçekten mikrofon sesi gitti.
    let mut tap = taps.try_recv().expect("render açılmadı");
    let out = drain(&mut tap);
    let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!(peak > 0.15, "geri dinletme sesi yok: {peak}");
    // Ölçüm durdu: sayaç artık değişmez.
    let seq = meter.read().unwrap().seq;
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(meter.read().unwrap().seq, seq);
}

/// Geri dinletme kapalıyken kulaklığa yalnız sessizlik gider; anında açılıp kapanabilir.
/// Kullanıcı durdurunca test hemen kapanır.
#[test]
fn loopback_off_plays_silence_and_stop_is_prompt() {
    let (backend, taps) = factory(0.2, false);
    let meter = Arc::new(LevelMeter::new());
    let t = MicTest::start(
        backend,
        MicTestConfig::default(),
        Box::new(TxChain::new()),
        Arc::clone(&meter),
        false,
        None,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert!(!t.loopback());
    let mut tap = taps.recv_timeout(Duration::from_secs(2)).unwrap();
    let out = drain(&mut tap);
    assert!(!out.is_empty(), "render çalışmadı");
    assert!(
        out.iter().all(|s| *s == 0.0),
        "geri dinletme kapalıyken ses gitti"
    );
    assert!(meter.read().unwrap().seq > 10, "seviye yine ölçülür");
    // Aç: ses gelir.
    t.set_loopback(true);
    std::thread::sleep(Duration::from_millis(400));
    let out = drain(&mut tap);
    assert!(out.iter().any(|s| s.abs() > 0.1), "açılınca ses gelmedi");
    let t0 = Instant::now();
    t.stop();
    let phase = wait_finished(&t, Duration::from_secs(2));
    assert_eq!(phase, MicTestPhase::Finished(MicTestEnd::Stopped));
    assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    drop(t);
}

/// Kulaklık açılamazsa yalnız seviye ölçülür (test yine çalışır).
#[test]
fn render_failure_leaves_level_only() {
    let (backend, _taps) = factory(0.2, true);
    let meter = Arc::new(LevelMeter::new());
    let t = MicTest::start(
        backend,
        MicTestConfig::default(),
        Box::new(TxChain::new()),
        Arc::clone(&meter),
        true,
        None,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(t.phase(), MicTestPhase::Running);
    assert!(!t.loopback_available());
    assert!(meter.read().unwrap().seq > 10);
    drop(t);
}

/// Arka uç yok / mikrofon açılamadı: test hemen biter, ölçüm yok (gösterge gizli kalır).
#[test]
fn failures_end_the_test_without_measurement() {
    let meter = Arc::new(LevelMeter::new());
    let none: BackendFactory = Box::new(|| None);
    let t = MicTest::start(
        none,
        MicTestConfig::default(),
        Box::new(TxChain::new()),
        Arc::clone(&meter),
        true,
        None,
    )
    .unwrap();
    assert_eq!(
        wait_finished(&t, Duration::from_secs(2)),
        MicTestPhase::Finished(MicTestEnd::NoBackend)
    );
    let (backend, _taps) = factory(0.2, false);
    let cfg = MicTestConfig {
        capture: StreamOptions {
            device: DeviceSelector::Id(DeviceId::new("yok".into())),
            ..StreamOptions::default()
        },
        ..MicTestConfig::default()
    };
    let t = MicTest::start(
        backend,
        cfg,
        Box::new(TxChain::new()),
        Arc::clone(&meter),
        true,
        None,
    )
    .unwrap();
    assert_eq!(
        wait_finished(&t, Duration::from_secs(2)),
        MicTestPhase::Finished(MicTestEnd::CaptureFailed)
    );
    assert_eq!(meter.read(), None);
}

/// Bırakılan test durur ve işçi beklenir (akışlar kapanır; sızıntı yok).
#[test]
fn drop_stops_worker() {
    let (backend, _taps) = factory(0.2, false);
    let meter = Arc::new(LevelMeter::new());
    let t = MicTest::start(
        backend,
        MicTestConfig::default(),
        Box::new(TxChain::new()),
        Arc::clone(&meter),
        true,
        None,
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let t0 = Instant::now();
    drop(t);
    assert!(t0.elapsed() < Duration::from_secs(1));
    let seq = meter.read().map_or(0, |r| r.seq);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(meter.read().map_or(0, |r| r.seq), seq);
}
