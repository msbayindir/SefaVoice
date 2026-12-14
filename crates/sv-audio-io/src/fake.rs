//! Sahte cihaz: sinüs/örnek dizisi (dosyadan okunmuş olabilir) üreten kaynak, örnek sayan
//! yutak, ayarlanabilir saat kayması ve render → yakalama "kablosu". Sahibi: T002.
//!
//! Gerçek arka uçla **aynı** RT gövdelerini ([`CaptureProcessor`], [`RenderProcessor`]) ve
//! cihaz örnek biçimi dönüşümünü kullanır: sahte cihaz önce sinyali cihaz biçiminde bayta
//! kodlar, işlemci bunu çözer. İki kullanım:
//! - **Deterministik** ([`FakeCaptureDevice`], [`FakeRenderDevice`]): thread yok; test
//!   `run_period()` çağırır.
//! - **Arka uç** ([`FakeBackend`], `AudioBackend`): her akış kendi thread'inde; gerçek zamanlı
//!   ([`FakePacing::RealTime`]) ya da testin verdiği tıklarla ([`FakePacing::Manual`]).
//!
//! Olay döngüsü WASAPI arka ucuyla aynı [`LoopSupervisor`] kurallarını izler; [`FakeFaults`]
//! ile olayların kesilmesi, bekleme hatası ve cihaz yoklama hatası enjekte edilebilir.
//!
//! Saat kayması ppm cinsindendir: `+1000` ppm cihaz periyot başına %0.1 fazla kare üretir/tüketir
//! (kesirli birikimle; uzun vadede tam).

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::Thread;
use std::time::{Duration, Instant};

use rtrb::RingBuffer;
use sv_core::audio::{
    AudioBackend, AudioStream, CaptureInfo, CaptureWiring, DeviceFormat, DeviceId, DeviceInfo,
    DeviceSelector, Direction, RenderWiring, StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::redact::Redacted;

use crate::convert::{bytes_per_frame, decode_interleaved, encode_interleaved};
use crate::processor::{
    CaptureProcessor, MonotonicClock, RenderProcessor, RtClock, elapsed_us, rt_section,
};
use crate::stats::StreamMetrics;
use crate::stream::{FormatProbe, StreamThreadResult, ThreadStream};
use crate::supervisor::{LoopPolicy, LoopSupervisor, Step, WaitOutcome};

/// Sahte yakalama cihazının kimliği.
pub const FAKE_CAPTURE_ID: &str = "sv-fake-capture";
/// Sahte render cihazının kimliği.
pub const FAKE_RENDER_ID: &str = "sv-fake-render";

/// Kayma sınırı (ppm): ±%10.
pub const MAX_DRIFT_PPM: i32 = 100_000;

// ---------------------------------------------------------------------------
// Kare saati (kayma)
// ---------------------------------------------------------------------------

/// Periyot başına kare sayısını, kaymayı kesirli biriktirerek verir. Allocation yok.
#[derive(Debug, Clone)]
pub struct FrameClock {
    /// `rate × period_ms × (10^6 + ppm)` (birim: kare × 10^-9 periyot).
    per_period: u128,
    acc: u128,
}

const CLOCK_DENOM: u128 = 1_000 * 1_000_000;

impl FrameClock {
    /// `rate_hz` hızında, `period_ms` periyotlu, `drift_ppm` kaymalı saat.
    pub fn new(rate_hz: u32, period_ms: u32, drift_ppm: i32) -> Result<Self, AudioError> {
        if period_ms == 0
            || period_ms > 1_000
            || !(-MAX_DRIFT_PPM..=MAX_DRIFT_PPM).contains(&drift_ppm)
        {
            return Err(AudioError::FormatUnsupported);
        }
        let scale = u128::try_from(1_000_000_i64 + i64::from(drift_ppm))
            .map_err(|_| AudioError::FormatUnsupported)?;
        Ok(Self {
            per_period: u128::from(rate_hz) * u128::from(period_ms) * scale,
            acc: 0,
        })
    }

    /// Bu periyotta üretilecek/tüketilecek kare.
    pub fn next_frames(&mut self) -> usize {
        self.acc += self.per_period;
        let frames = self.acc / CLOCK_DENOM;
        self.acc %= CLOCK_DENOM;
        usize::try_from(frames).unwrap_or(usize::MAX)
    }

    /// Bir periyottaki en fazla kare (tampon boyutu için).
    pub fn max_frames(&self) -> usize {
        usize::try_from(self.per_period.div_ceil(CLOCK_DENOM)).unwrap_or(usize::MAX)
    }
}

// ---------------------------------------------------------------------------
// Sinyal
// ---------------------------------------------------------------------------

/// Sahte yakalama cihazının ürettiği sinyal (tüm kanallara aynı değer).
#[derive(Debug, Clone)]
pub enum FakeSignal {
    /// Sessizlik.
    Silence,
    /// Sinüs.
    Sine {
        /// Frekans (Hz).
        freq_hz: f32,
        /// Genlik (0..=1).
        amplitude: f32,
    },
    /// Verilen mono örnek dizisi, döngüyle (ör. çağıranın okuduğu WAV dosyası).
    Samples(Arc<[f32]>),
    /// Render akışının çıkışı (kanal 0), `delay_ms` gecikmeyle yakalamaya döner. Yakalama ve
    /// render hızları aynı olmalıdır. Gecikme ölçümü araçlarını CI'da sınamak için.
    Cable {
        /// Kablo gecikmesi (ms).
        delay_ms: u32,
    },
}

#[derive(Debug)]
enum Generator {
    Silence,
    Sine {
        phase: f64,
        step: f64,
        amplitude: f32,
    },
    Samples {
        data: Arc<[f32]>,
        pos: usize,
    },
    Cable {
        rx: rtrb::Consumer<f32>,
        primed: bool,
        delay: usize,
    },
}

impl Generator {
    fn fill(&mut self, out: &mut [f32], channels: usize) {
        match self {
            Self::Silence => out.fill(0.0),
            Self::Sine {
                phase,
                step,
                amplitude,
            } => {
                for frame in out.chunks_exact_mut(channels) {
                    #[allow(clippy::cast_possible_truncation)]
                    let v = (phase.sin() as f32) * *amplitude;
                    frame.fill(v);
                    *phase += *step;
                    if *phase > core::f64::consts::TAU {
                        *phase -= core::f64::consts::TAU;
                    }
                }
            }
            Self::Samples { data, pos } => {
                for frame in out.chunks_exact_mut(channels) {
                    let v = data.get(*pos).copied().unwrap_or(0.0);
                    frame.fill(v);
                    *pos += 1;
                    if *pos >= data.len() {
                        *pos = 0;
                    }
                }
            }
            Self::Cable { rx, primed, delay } => {
                let frames = out.len() / channels;
                // Render başlayana (kabloda gecikme + bir periyot birikene) kadar ön dolguyu
                // tüketme: kararlı gecikme ≈ `delay` olur.
                if !*primed && rx.slots() >= delay.saturating_add(frames) {
                    *primed = true;
                }
                if !*primed || rx.slots() < frames {
                    out.fill(0.0);
                    return;
                }
                for frame in out.chunks_exact_mut(channels) {
                    let v = rx.pop().unwrap_or(0.0);
                    frame.fill(v);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Deterministik cihazlar
// ---------------------------------------------------------------------------

/// Thread'siz sahte yakalama cihazı. Her `run_period` bir cihaz olayıdır.
#[derive(Debug)]
pub struct FakeCaptureDevice {
    format: DeviceFormat,
    channels: usize,
    clock: FrameClock,
    generator: Generator,
    samples: Box<[f32]>,
    bytes: Box<[u8]>,
    processor: CaptureProcessor,
    position: u64,
    discontinuity: bool,
}

impl FakeCaptureDevice {
    /// `signal` için [`FakeSignal::Cable`] kullanılamaz (kablo [`FakeBackend`] içindedir).
    pub fn new(
        format: DeviceFormat,
        period_ms: u32,
        drift_ppm: i32,
        signal: FakeSignal,
        wiring: CaptureWiring,
        metrics: Arc<StreamMetrics>,
    ) -> Result<Self, AudioError> {
        let generator = match signal {
            FakeSignal::Cable { .. } => return Err(AudioError::FormatUnsupported),
            other => make_generator(other, &format),
        };
        Self::with_generator(format, period_ms, drift_ppm, generator, wiring, metrics)
    }

    fn with_generator(
        format: DeviceFormat,
        period_ms: u32,
        drift_ppm: i32,
        generator: Generator,
        wiring: CaptureWiring,
        metrics: Arc<StreamMetrics>,
    ) -> Result<Self, AudioError> {
        format.validate()?;
        let clock = FrameClock::new(format.sample_rate_hz, period_ms, drift_ppm)?;
        let max_frames = clock.max_frames().max(1);
        let channels = usize::from(format.channels);
        let bpf = bytes_per_frame(&format).ok_or(AudioError::FormatUnsupported)?;
        let processor = CaptureProcessor::new(format, max_frames, wiring.sink, metrics)?;
        Ok(Self {
            format,
            channels,
            clock,
            generator,
            samples: vec![0.0; max_frames * channels].into_boxed_slice(),
            bytes: vec![0; max_frames * bpf].into_boxed_slice(),
            processor,
            position: 0,
            discontinuity: false,
        })
    }

    /// Sonraki pakete `DATA_DISCONTINUITY` bayrağı koyar.
    pub fn inject_discontinuity(&mut self) {
        self.discontinuity = true;
    }

    /// Bir periyot: sinyali üretir, cihaz biçiminde kodlar, işlemciye verir. Üretilen kare
    /// sayısını döndürür. RT güvenli.
    pub fn run_period(&mut self) -> usize {
        let frames = self
            .clock
            .next_frames()
            .min(self.samples.len() / self.channels);
        let n = frames * self.channels;
        let Some(buf) = self.samples.get_mut(..n) else {
            return 0;
        };
        self.generator.fill(buf, self.channels);
        let written = encode_interleaved(self.format.sample_format, buf, &mut self.bytes);
        let bytes_len = written * crate::convert::bytes_per_sample(self.format.sample_format);
        let rate = u64::from(self.format.sample_rate_hz);
        let info = CaptureInfo {
            qpc_position_100ns: self.position.saturating_mul(10_000_000) / rate.max(1),
            discontinuity: core::mem::take(&mut self.discontinuity),
        };
        self.processor
            .on_packet(self.bytes.get(..bytes_len).unwrap_or(&[]), info);
        self.position = self.position.saturating_add(frames as u64);
        frames
    }
}

/// Render cihazının çıkışını gözlemek için kopya ("tap"): çözülmüş aralıklı örnekler.
pub type RenderTap = rtrb::Consumer<f32>;

/// Thread'siz sahte render cihazı ("örnek sayan yutak").
#[derive(Debug)]
pub struct FakeRenderDevice {
    format: DeviceFormat,
    channels: usize,
    bytes_per_frame: usize,
    clock: FrameClock,
    samples: Box<[f32]>,
    bytes: Box<[u8]>,
    processor: RenderProcessor,
    consumed: Arc<AtomicU64>,
    tap: Option<rtrb::Producer<f32>>,
    tap_dropped: u64,
    cable: Option<rtrb::Producer<f32>>,
}

impl FakeRenderDevice {
    /// Sahte render cihazı.
    pub fn new(
        format: DeviceFormat,
        period_ms: u32,
        drift_ppm: i32,
        wiring: RenderWiring,
        metrics: Arc<StreamMetrics>,
    ) -> Result<Self, AudioError> {
        format.validate()?;
        let clock = FrameClock::new(format.sample_rate_hz, period_ms, drift_ppm)?;
        let max_frames = clock.max_frames().max(1);
        let channels = usize::from(format.channels);
        let bpf = bytes_per_frame(&format).ok_or(AudioError::FormatUnsupported)?;
        let processor = RenderProcessor::new(format, max_frames, wiring, metrics)?;
        Ok(Self {
            format,
            channels,
            bytes_per_frame: bpf,
            clock,
            samples: vec![0.0; max_frames * channels].into_boxed_slice(),
            bytes: vec![0; max_frames * bpf].into_boxed_slice(),
            processor,
            consumed: Arc::new(AtomicU64::new(0)),
            tap: None,
            tap_dropped: 0,
            cable: None,
        })
    }

    /// Çıkışın kopyasını `capacity` örneklik bir halkaya yazar; dolarsa yeni örnekler atılır.
    pub fn attach_tap(&mut self, capacity: usize) -> RenderTap {
        let (p, c) = RingBuffer::new(capacity.max(1));
        self.tap = Some(p);
        c
    }

    fn attach_cable(&mut self, tx: rtrb::Producer<f32>) {
        self.cable = Some(tx);
    }

    /// Cihazın tükettiği (aralıklı) örnek sayacı (canlı).
    pub fn consumed_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.consumed)
    }

    /// Tap dolu olduğu için atılan örnek.
    pub const fn tap_dropped(&self) -> u64 {
        self.tap_dropped
    }

    /// Bir periyot: işlemciden doldurur, çözer, sayar, tap/kabloya kopyalar. Tüketilen kare
    /// sayısını döndürür. RT güvenli.
    pub fn run_period(&mut self, now_100ns: u64) -> usize {
        let frames = self
            .clock
            .next_frames()
            .min(self.samples.len() / self.channels);
        let Some(bytes) = self.bytes.get_mut(..frames * self.bytes_per_frame) else {
            return 0;
        };
        self.processor.render(bytes, now_100ns);
        let n = decode_interleaved(self.format.sample_format, bytes, &mut self.samples);
        let decoded = self.samples.get(..n).unwrap_or(&[]);
        self.consumed.fetch_add(n as u64, Ordering::Relaxed);
        if let Some(tap) = self.tap.as_mut() {
            let (pushed, _) = tap.push_partial_slice(decoded);
            self.tap_dropped = self
                .tap_dropped
                .saturating_add((decoded.len() - pushed.len()) as u64);
        }
        if let Some(cable) = self.cable.as_mut() {
            for frame in decoded.chunks_exact(self.channels) {
                if let Some(v) = frame.first() {
                    // Kablo dolarsa (yakalama durmuş) yeni örnek atılır.
                    let _ = cable.push(*v);
                }
            }
        }
        frames
    }
}

fn make_generator(signal: FakeSignal, format: &DeviceFormat) -> Generator {
    match signal {
        FakeSignal::Silence | FakeSignal::Cable { .. } => Generator::Silence,
        FakeSignal::Sine { freq_hz, amplitude } => Generator::Sine {
            phase: 0.0,
            step: core::f64::consts::TAU * f64::from(freq_hz)
                / f64::from(format.sample_rate_hz.max(1)),
            amplitude: amplitude.clamp(0.0, 1.0),
        },
        FakeSignal::Samples(data) => Generator::Samples { data, pos: 0 },
    }
}

// ---------------------------------------------------------------------------
// Tıklayıcı (Manual pacing)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct TickerInner {
    granted: AtomicU64,
    devices: Mutex<Vec<(Arc<AtomicU64>, Thread)>>,
}

/// Elle ilerletilen sahte saat: her `tick` her akışa bir periyot verir.
#[derive(Debug, Clone, Default)]
pub struct FakeTicker {
    inner: Arc<TickerInner>,
}

impl FakeTicker {
    /// Yeni tıklayıcı.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tüm akışlara `n` periyot verir.
    pub fn tick(&self, n: u64) {
        self.inner.granted.fetch_add(n, Ordering::AcqRel);
        if let Ok(devs) = self.inner.devices.lock() {
            for (_, t) in devs.iter() {
                t.unpark();
            }
        }
    }

    /// Kayıtlı tüm akışlar verilen periyotları bitirene kadar (en çok `timeout`) bekler.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        loop {
            let granted = self.inner.granted.load(Ordering::Acquire);
            let all_done = self
                .inner
                .devices
                .lock()
                .map(|d| {
                    d.iter()
                        .all(|(done, _)| done.load(Ordering::Acquire) >= granted)
                })
                .unwrap_or(false);
            if all_done {
                return true;
            }
            if start.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    /// Kayıtlı akış sayısı.
    pub fn registered(&self) -> usize {
        self.inner.devices.lock().map(|d| d.len()).unwrap_or(0)
    }

    /// Thread başlangıcında (RT döngüsünden önce) çağrılır. Kayıttan önce verilmiş tıklar
    /// bu akış için sayılmaz (akış "şimdi"den başlar).
    fn register(&self) -> Arc<AtomicU64> {
        let done = Arc::new(AtomicU64::new(self.inner.granted.load(Ordering::Acquire)));
        if let Ok(mut d) = self.inner.devices.lock() {
            d.push((Arc::clone(&done), std::thread::current()));
        }
        done
    }

    fn unregister(&self, done: &Arc<AtomicU64>) {
        if let Ok(mut d) = self.inner.devices.lock() {
            d.retain(|(x, _)| !Arc::ptr_eq(x, done));
        }
    }
}

/// Sahte akış thread'lerinin zamanlaması.
#[derive(Debug, Clone)]
pub enum FakePacing {
    /// Gerçek zamanlı: periyotta bir olay (`thread::sleep`, RT gövdesi dışında).
    RealTime,
    /// Testin [`FakeTicker::tick`] çağrılarıyla.
    Manual(FakeTicker),
}

// ---------------------------------------------------------------------------
// AudioBackend
// ---------------------------------------------------------------------------

/// Sahte arka uç yapılandırması.
#[derive(Debug, Clone)]
pub struct FakeConfig {
    /// Yakalama cihazının karışım biçimi.
    pub capture_format: DeviceFormat,
    /// Render cihazının karışım biçimi.
    pub render_format: DeviceFormat,
    /// Cihaz periyodu (ms); `StreamOptions::period_ms` yok sayılır (WASAPI'de de periyodu
    /// motor belirler).
    pub period_ms: u32,
    /// Yakalama saat kayması (ppm).
    pub capture_drift_ppm: i32,
    /// Render saat kayması (ppm).
    pub render_drift_ppm: i32,
    /// Yakalama sinyali.
    pub signal: FakeSignal,
    /// Zamanlama.
    pub pacing: FakePacing,
    /// Olay döngüsü sınırları (WASAPI ile aynı kurallar).
    pub loop_policy: LoopPolicy,
}

/// Arka uç akışlarına enjekte edilen arızalar (testler için; tüm akışlar paylaşır).
#[derive(Debug, Default)]
pub struct FakeFaults {
    stalled: AtomicBool,
    wait_fail_hr: AtomicI32,
    probe_hr: AtomicI32,
}

impl FakeFaults {
    /// `true`: olaylar gelmez; her bekleme zaman aşımıyla biter (motor takıldı).
    pub fn set_stalled(&self, stalled: bool) {
        self.stalled.store(stalled, Ordering::Release);
    }

    /// Sıfırdan farklı `hr`: bekleme başarısız olur (`WAIT_FAILED` benzeri). 0 = temizle.
    pub fn fail_wait(&self, hr: i32) {
        self.wait_fail_hr.store(hr, Ordering::Release);
    }

    /// Sıfırdan farklı `hr`: zaman aşımındaki cihaz yoklaması bu kodu döndürür
    /// (ör. `AUDCLNT_E_DEVICE_INVALIDATED`). 0 = temizle.
    pub fn fail_probe(&self, hr: i32) {
        self.probe_hr.store(hr, Ordering::Release);
    }

    fn outcome_override(&self) -> Option<WaitOutcome> {
        let hr = self.wait_fail_hr.load(Ordering::Acquire);
        if hr != 0 {
            Some(WaitOutcome::Failed(hr))
        } else if self.stalled.load(Ordering::Acquire) {
            Some(WaitOutcome::TimedOut)
        } else {
            None
        }
    }

    fn probe(&self) -> Result<(), i32> {
        match self.probe_hr.load(Ordering::Acquire) {
            0 => Ok(()),
            hr => Err(hr),
        }
    }
}

impl Default for FakeConfig {
    fn default() -> Self {
        let f = DeviceFormat {
            sample_rate_hz: 48_000,
            channels: 2,
            sample_format: sv_core::audio::SampleFormat::F32,
        };
        Self {
            capture_format: f,
            render_format: f,
            period_ms: 10,
            capture_drift_ppm: 0,
            render_drift_ppm: 0,
            signal: FakeSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.1,
            },
            pacing: FakePacing::RealTime,
            loop_policy: LoopPolicy::default(),
        }
    }
}

/// Sahte `AudioBackend`.
#[derive(Debug)]
pub struct FakeBackend {
    config: FakeConfig,
    cable_tx: Option<rtrb::Producer<f32>>,
    cable_rx: Option<rtrb::Consumer<f32>>,
    cable_delay: usize,
    tap_capacity: Option<usize>,
    tap: Option<RenderTap>,
    faults: Arc<FakeFaults>,
}

impl FakeBackend {
    /// Yapılandırmayı doğrular; kablo istendiyse halkasını kurar.
    pub fn new(config: FakeConfig) -> Result<Self, AudioError> {
        config.capture_format.validate()?;
        config.render_format.validate()?;
        FrameClock::new(
            config.capture_format.sample_rate_hz,
            config.period_ms,
            config.capture_drift_ppm,
        )?;
        FrameClock::new(
            config.render_format.sample_rate_hz,
            config.period_ms,
            config.render_drift_ppm,
        )?;
        let (cable_tx, cable_rx, cable_delay) = match &config.signal {
            FakeSignal::Cable { delay_ms } => {
                let rate = config.render_format.sample_rate_hz;
                if rate != config.capture_format.sample_rate_hz || *delay_ms > 1_000 {
                    return Err(AudioError::FormatUnsupported);
                }
                let mono = DeviceFormat {
                    channels: 1,
                    ..config.render_format
                };
                let delay = mono.interleaved_samples_for_ms(*delay_ms);
                // Gecikme + 1 s pay; dolu kablo yeni örneği atar.
                let (tx, rx) = RingBuffer::new(delay + mono.interleaved_samples_for_ms(1_000));
                (Some(tx), Some(rx), delay)
            }
            _ => (None, None, 0),
        };
        Ok(Self {
            config,
            cable_tx,
            cable_rx,
            cable_delay,
            tap_capacity: None,
            tap: None,
            faults: Arc::new(FakeFaults::default()),
        })
    }

    /// Bu arka ucun açtığı (ve açacağı) akışlara arıza enjeksiyonu.
    pub fn faults(&self) -> Arc<FakeFaults> {
        Arc::clone(&self.faults)
    }

    /// Bir sonraki `open_render`'da çıkışın kopyasını `capacity` örneklik halkaya yaz.
    pub fn enable_render_tap(&mut self, capacity: usize) {
        self.tap_capacity = Some(capacity);
    }

    /// `enable_render_tap` sonrası açılan render akışının tap'i.
    pub fn take_render_tap(&mut self) -> Option<RenderTap> {
        self.tap.take()
    }

    fn check_device(direction: Direction, device: &DeviceSelector) -> Result<(), AudioError> {
        match device {
            DeviceSelector::Default | DeviceSelector::Communications => Ok(()),
            DeviceSelector::Id(id) => {
                let want = match direction {
                    Direction::Capture => FAKE_CAPTURE_ID,
                    Direction::Render => FAKE_RENDER_ID,
                };
                if id.expose() == want {
                    Ok(())
                } else {
                    Err(AudioError::DeviceNotFound)
                }
            }
        }
    }

    /// Yakalama akışı açar ve somut tutamacı (histogram erişimiyle) döndürür.
    pub fn open_capture_stream(
        &mut self,
        options: &StreamOptions,
        wiring: CaptureWiring,
    ) -> Result<ThreadStream, AudioError> {
        Self::check_device(Direction::Capture, &options.device)?;
        let cfg = &self.config;
        let format = cfg.capture_format;
        let metrics = Arc::new(StreamMetrics::new(period_us(cfg.period_ms)));
        let generator = match &cfg.signal {
            FakeSignal::Cable { .. } => match self.cable_rx.take() {
                Some(rx) => Generator::Cable {
                    rx,
                    primed: false,
                    delay: self.cable_delay,
                },
                None => return Err(AudioError::DeviceBusy),
            },
            other => make_generator(other.clone(), &format),
        };
        let mut dev = FakeCaptureDevice::with_generator(
            format,
            cfg.period_ms,
            cfg.capture_drift_ppm,
            generator,
            wiring,
            Arc::clone(&metrics),
        )?;
        let ctl = FakeLoop {
            pacing: cfg.pacing.clone(),
            period: Duration::from_millis(u64::from(cfg.period_ms)),
            policy: cfg.loop_policy,
            faults: Arc::clone(&self.faults),
        };
        spawn_fake(Direction::Capture, format, metrics, ctl, move |_now| {
            dev.run_period();
        })
    }

    /// Render akışı açar ve somut tutamacı döndürür.
    pub fn open_render_stream(
        &mut self,
        options: &StreamOptions,
        wiring: RenderWiring,
    ) -> Result<ThreadStream, AudioError> {
        Self::check_device(Direction::Render, &options.device)?;
        let cfg = &self.config;
        let format = cfg.render_format;
        let metrics = Arc::new(StreamMetrics::new(period_us(cfg.period_ms)));
        let mut dev = FakeRenderDevice::new(
            format,
            cfg.period_ms,
            cfg.render_drift_ppm,
            wiring,
            Arc::clone(&metrics),
        )?;
        if let Some(cap) = self.tap_capacity.take() {
            self.tap = Some(dev.attach_tap(cap));
        }
        if matches!(cfg.signal, FakeSignal::Cable { .. }) {
            match self.cable_tx.take() {
                Some(tx) => dev.attach_cable(tx),
                None => return Err(AudioError::DeviceBusy),
            }
        }
        let ctl = FakeLoop {
            pacing: cfg.pacing.clone(),
            period: Duration::from_millis(u64::from(cfg.period_ms)),
            policy: cfg.loop_policy,
            faults: Arc::clone(&self.faults),
        };
        spawn_fake(Direction::Render, format, metrics, ctl, move |now| {
            dev.run_period(now);
        })
    }
}

fn period_us(period_ms: u32) -> u32 {
    period_ms.saturating_mul(1_000)
}

/// Sahte akış thread'inin zamanlama ve denetim ayarları.
struct FakeLoop {
    pacing: FakePacing,
    period: Duration,
    policy: LoopPolicy,
    faults: Arc<FakeFaults>,
}

/// Sahte akış thread'i: zamanlama (RT gövdesi dışında) + her olayda `body` RT bölgesinde.
/// Bekleme sonuçları [`LoopSupervisor`]'dan geçer: olay kesilirse (zaman aşımı) cihaz
/// yoklanır ve art arda zaman aşımı sınırında akış hata ile biter (WASAPI ile aynı).
/// [`FakePacing::Manual`]'da olay = tık; olaylar kesikken her tık bir zaman aşımıdır.
fn spawn_fake(
    direction: Direction,
    format: DeviceFormat,
    metrics: Arc<StreamMetrics>,
    ctl: FakeLoop,
    mut body: impl FnMut(u64) + Send + 'static,
) -> Result<ThreadStream, AudioError> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = Arc::clone(&stop);
    let metrics_t = Arc::clone(&metrics);
    let name = match direction {
        Direction::Capture => "sv-fake-capture",
        Direction::Render => "sv-fake-render",
    };
    // Kayıt, thread çalışmaya başlamadan tamamlanmalı: tick'ler kaybolmasın.
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let handle = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || -> StreamThreadResult {
            let FakeLoop {
                pacing,
                period,
                policy,
                faults,
            } = ctl;
            let clock = MonotonicClock::new();
            let mut sup = LoopSupervisor::new(policy);
            let timeout = Duration::from_millis(u64::from(sup.policy().event_timeout_ms));
            let metrics = metrics_t;
            // Bir bekleme sonucunu işler; `Err` → akış biter.
            let mut handle_outcome = |outcome: WaitOutcome| -> StreamThreadResult {
                match sup.after_wait(outcome, &metrics, || faults.probe()) {
                    Step::Process => {
                        let t0 = clock.now_100ns();
                        rt_section(|| body(t0));
                        metrics.record_callback(elapsed_us(t0, clock.now_100ns()));
                        let _ = sup.after_cycle(Ok(()), &metrics);
                        Ok(())
                    }
                    Step::Continue => Ok(()),
                    Step::End(e) => Err(e),
                }
            };
            let mut result = Ok(());
            match pacing {
                FakePacing::RealTime => {
                    // macOS (T015 düzeltme 2): bu thread CoreAudio IO thread'inin yerine geçer
                    // (OS onu gerçek zamanlı öncelikte çalıştırır); aynı önceliği bir kez ister.
                    #[cfg(target_os = "macos")]
                    let _prio = crate::mac_thread::MacThreadGuard::promote_current(period).ok();
                    let _ = ready_tx.send(());
                    let mut next = Instant::now() + period;
                    while !stop_t.load(Ordering::Acquire) {
                        let outcome = match faults.outcome_override() {
                            Some(WaitOutcome::TimedOut) => {
                                std::thread::sleep(timeout);
                                next = Instant::now() + period;
                                WaitOutcome::TimedOut
                            }
                            Some(o) => o,
                            None => {
                                let now = Instant::now();
                                if next > now {
                                    std::thread::sleep(next - now);
                                } else if now - next > period * 10 {
                                    next = now; // uzun askıdan sonra yakalamaya çalışma
                                }
                                next += period;
                                WaitOutcome::Signaled
                            }
                        };
                        if let Err(e) = handle_outcome(outcome) {
                            result = Err(e);
                            break;
                        }
                    }
                }
                FakePacing::Manual(ticker) => {
                    let done = ticker.register();
                    let _ = ready_tx.send(());
                    while !stop_t.load(Ordering::Acquire) {
                        if done.load(Ordering::Acquire)
                            < ticker.inner.granted.load(Ordering::Acquire)
                        {
                            let outcome =
                                faults.outcome_override().unwrap_or(WaitOutcome::Signaled);
                            let r = handle_outcome(outcome);
                            done.fetch_add(1, Ordering::AcqRel);
                            if let Err(e) = r {
                                result = Err(e);
                                break;
                            }
                        } else {
                            std::thread::park_timeout(Duration::from_millis(5));
                        }
                    }
                    ticker.unregister(&done);
                }
            }
            result
        })
        .map_err(|_| AudioError::Backend(crate::hresult::codes::E_INVALIDARG))?;
    let _ = ready_rx.recv();
    Ok(ThreadStream::new(direction, format, metrics, stop, handle))
}

impl AudioBackend for FakeBackend {
    fn list_devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
        let (id, name) = match direction {
            Direction::Capture => (FAKE_CAPTURE_ID, "Sahte mikrofon"),
            Direction::Render => (FAKE_RENDER_ID, "Sahte hoparlör"),
        };
        Ok(vec![DeviceInfo {
            id: DeviceId::new(id.to_owned()),
            name: Redacted::new(name.to_owned()),
            direction,
            is_default: true,
            likely_bluetooth: false,
        }])
    }

    fn open_capture(
        &mut self,
        options: &StreamOptions,
        wiring: CaptureWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        Ok(Box::new(self.open_capture_stream(options, wiring)?))
    }

    fn open_render(
        &mut self,
        options: &StreamOptions,
        wiring: RenderWiring,
    ) -> Result<Box<dyn AudioStream>, AudioError> {
        Ok(Box::new(self.open_render_stream(options, wiring)?))
    }
}

impl FormatProbe for FakeBackend {
    fn mix_format(
        &self,
        direction: Direction,
        device: &DeviceSelector,
    ) -> Result<DeviceFormat, AudioError> {
        Self::check_device(direction, device)?;
        Ok(match direction {
            Direction::Capture => self.config.capture_format,
            Direction::Render => self.config.render_format,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::ring::{CapturePolicy, capture_ring, render_ring};
    use crate::wake::ThreadWake;
    use sv_core::audio::{RenderSource, SampleFormat};
    use sv_core::signal::WakeSignal;

    fn fmt(rate: u32, ch: u16, sf: SampleFormat) -> DeviceFormat {
        DeviceFormat {
            sample_rate_hz: rate,
            channels: ch,
            sample_format: sf,
        }
    }

    struct NoWake;
    impl WakeSignal for NoWake {
        fn wake(&self) {}
    }

    fn ramp(n: usize) -> Arc<[f32]> {
        // f32'de tam temsil edilen değerler: k / 2^16.
        (0..n)
            .map(|i| (i % 65_536) as f32 / 65_536.0)
            .collect::<Vec<_>>()
            .into()
    }

    #[test]
    fn frame_clock_drift_is_exact_over_time() {
        let mut c = FrameClock::new(44_100, 10, 0).unwrap();
        assert_eq!(c.next_frames(), 441);
        assert_eq!(c.max_frames(), 441);
        // +1000 ppm @48 kHz: 1000 periyotta (10 s) 480 000 × 1.001 = 480 480 kare.
        let mut c = FrameClock::new(48_000, 10, 1_000).unwrap();
        let total: usize = (0..1000).map(|_| c.next_frames()).sum();
        assert_eq!(total, 480_480);
        assert_eq!(c.max_frames(), 481);
        let mut c = FrameClock::new(48_000, 10, -250).unwrap();
        let total: usize = (0..4000).map(|_| c.next_frames()).sum();
        assert_eq!(total, 1_920_000 - 480);
        assert!(FrameClock::new(48_000, 0, 0).is_err());
        assert!(FrameClock::new(48_000, 10, MAX_DRIFT_PPM + 1).is_err());
    }

    /// CI kabul: sahte cihazla uçtan uca örnek bütünlüğü (yakalama yolu), 44.1 kHz stereo F32.
    #[test]
    fn capture_end_to_end_integrity() {
        let f = fmt(44_100, 2, SampleFormat::F32);
        let (p, mut c) = capture_ring(&f, 200, CapturePolicy::default()).unwrap();
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let data = ramp(10_000);
        let mut dev = FakeCaptureDevice::new(
            f,
            10,
            0,
            FakeSignal::Samples(Arc::clone(&data)),
            CaptureWiring { sink: Box::new(p) },
            Arc::clone(&metrics),
        )
        .unwrap();
        let mut out = vec![0f32; 4_096];
        let mut got: Vec<f32> = Vec::new();
        for _ in 0..50 {
            let frames = rt_section(|| dev.run_period());
            assert_eq!(frames, 441);
            let n = rt_section(|| {
                c.discard_stale();
                c.pop(&mut out)
            });
            got.extend_from_slice(&out[..n]);
        }
        assert_eq!(got.len(), 50 * 441 * 2);
        for (i, frame) in got.as_chunks::<2>().0.iter().enumerate() {
            let want = data[i % data.len()];
            assert_eq!(*frame, [want, want], "kare {i}");
        }
        assert_eq!(metrics.counters().overrun_samples, 0);
        assert_eq!(c.stale_samples_dropped(), 0);
    }

    #[test]
    fn capture_reports_discontinuity_and_i24_conversion() {
        let f = fmt(48_000, 1, SampleFormat::I24Packed);
        let (p, mut c) = capture_ring(&f, 200, CapturePolicy::default()).unwrap();
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let mut dev = FakeCaptureDevice::new(
            f,
            10,
            0,
            FakeSignal::Sine {
                freq_hz: 1_000.0,
                amplitude: 0.5,
            },
            CaptureWiring { sink: Box::new(p) },
            Arc::clone(&metrics),
        )
        .unwrap();
        rt_section(|| dev.run_period());
        dev.inject_discontinuity();
        rt_section(|| dev.run_period());
        assert_eq!(metrics.counters().discontinuities, 1);
        let mut out = vec![0f32; 960];
        assert_eq!(c.pop(&mut out), 960);
        let peak = out.iter().fold(0f32, |a, b| a.max(b.abs()));
        assert!((peak - 0.5).abs() < 0.01, "{peak}");
        assert!(
            FakeCaptureDevice::new(
                f,
                10,
                0,
                FakeSignal::Cable { delay_ms: 1 },
                CaptureWiring {
                    sink: Box::new(
                        capture_ring(
                            &f,
                            10,
                            CapturePolicy {
                                target_ms: 10,
                                max_age_ms: 10
                            }
                        )
                        .unwrap()
                        .0
                    )
                },
                metrics
            )
            .is_err()
        );
    }

    /// CI kabul: render yolunda uçtan uca bütünlük (RX → halka → cihaz baytları → yutak).
    #[test]
    fn render_end_to_end_integrity() {
        let f = fmt(48_000, 2, SampleFormat::I32);
        let (mut rp, rc) = render_ring(&f, 200).unwrap();
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let wiring = RenderWiring {
            source: Box::new(rc),
            wake: Arc::new(NoWake),
            wake_below_ms: 20,
            reference: None,
        };
        let mut dev = FakeRenderDevice::new(f, 10, 0, wiring, Arc::clone(&metrics)).unwrap();
        let mut tap = dev.attach_tap(200_000);
        let data = ramp(48_000);
        let mut written = 0usize;
        let mut buf = vec![0f32; 960];
        for _ in 0..40 {
            // RX: halkayı 20 ms'nin üstünde tut.
            while rp.level() < 1_920 {
                for (i, frame) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    frame.fill(data[(written / 2 + i) % data.len()]);
                }
                assert_eq!(rp.push_interleaved(&buf), 0);
                written += buf.len();
            }
            rt_section(|| dev.run_period(0));
        }
        let consumed = dev.consumed_counter().load(Ordering::Relaxed);
        assert_eq!(consumed, 40 * 480 * 2);
        let mut got = vec![0f32; consumed as usize];
        assert_eq!(tap.pop_partial_slice(&mut got).0.len(), consumed as usize);
        for (i, frame) in got.as_chunks::<2>().0.iter().enumerate() {
            let want = data[i % data.len()];
            // I32 nicemleme: k/2^16 değerleri tam temsil edilir.
            assert_eq!(*frame, [want, want], "kare {i}");
        }
        assert_eq!(metrics.counters().underruns, 0);
        assert_eq!(dev.tap_dropped(), 0);
    }

    /// CI kabul: kayma altında halka davranışı (yakalama hızlı): tüketici nominal hızda çeker;
    /// halka sınırsız büyümez, fazlası en eskiden atılır, üretici hiç yeni örnek atmaz.
    #[test]
    fn capture_drift_fast_device_is_bounded() {
        let f = fmt(48_000, 1, SampleFormat::F32);
        let policy = CapturePolicy::default(); // hedef 40 ms
        let (p, mut c) = capture_ring(&f, 200, policy).unwrap();
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let mut dev = FakeCaptureDevice::new(
            f,
            10,
            5_000, // +%0.5
            FakeSignal::Silence,
            CaptureWiring { sink: Box::new(p) },
            Arc::clone(&metrics),
        )
        .unwrap();
        let mut out = [0f32; 480];
        let mut max_occ = 0;
        // 60 s simülasyon.
        for _ in 0..6_000 {
            rt_section(|| dev.run_period());
            rt_section(|| {
                c.discard_stale();
                max_occ = max_occ.max(c.available());
                assert_eq!(c.pop(&mut out), 480);
            });
        }
        // 60 s × 48 000 × 0.005 = 14 400 fazla örnek; birikme hedef (1920) + bir periyotla sınırlı.
        assert!(max_occ <= 1_920 + 482, "{max_occ}");
        let dropped = c.stale_samples_dropped();
        let left = c.available() as u64;
        assert_eq!(dropped + left, 14_400, "dropped={dropped} left={left}");
        assert_eq!(metrics.counters().overrun_samples, 0);
    }

    /// Kayma altında render (cihaz hızlı): RX nominal hızda üretir; cihaz eksik kaldığında
    /// sessizlik yazılır ve underrun sayılır, hiçbir şey bloklanmaz.
    #[test]
    fn render_drift_fast_device_underruns_counted() {
        let f = fmt(48_000, 1, SampleFormat::F32);
        let (mut rp, rc) = render_ring(&f, 200).unwrap();
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let wiring = RenderWiring {
            source: Box::new(rc),
            wake: Arc::new(NoWake),
            wake_below_ms: 0,
            reference: None,
        };
        let mut dev = FakeRenderDevice::new(f, 10, 10_000, wiring, Arc::clone(&metrics)).unwrap();
        let block = [0.1f32; 480];
        rp.push_interleaved(&block);
        rp.push_interleaved(&block);
        for _ in 0..1_000 {
            rp.push_interleaved(&block);
            rt_section(|| dev.run_period(0));
        }
        // Cihaz periyotta 484.8 kare ister; RX 480 verir: 2 periyotluk ön dolgu ~200 periyotta
        // biter, sonra hemen her periyot kısa kalır.
        let u = metrics.counters().underruns;
        assert!(u > 700 && u <= 1_000, "{u}");
        assert_eq!(rp.dropped_samples(), 0);
        assert_eq!(rp.level(), 0);
    }

    /// Kayma altında render (cihaz yavaş): halka dolar, RX'in fazlası atılır (blok yok).
    #[test]
    fn render_drift_slow_device_drops_newest() {
        let f = fmt(48_000, 1, SampleFormat::F32);
        let (mut rp, rc) = render_ring(&f, 50).unwrap(); // 2400
        let metrics = Arc::new(StreamMetrics::new(10_000));
        let wiring = RenderWiring {
            source: Box::new(rc),
            wake: Arc::new(NoWake),
            wake_below_ms: 0,
            reference: None,
        };
        let mut dev = FakeRenderDevice::new(f, 10, -10_000, wiring, Arc::clone(&metrics)).unwrap();
        let block = [0.1f32; 480];
        for _ in 0..2_000 {
            rp.push_interleaved(&block);
            rt_section(|| dev.run_period(0));
        }
        // Halka dolu kaldı (son periyotta cihaz ≤ 476 örnek çekti); fazlası atıldı.
        assert!(rp.level() >= 2_400 - 476, "{}", rp.level());
        assert!(rp.dropped_samples() > 0);
        assert_eq!(metrics.counters().underruns, 0);
    }

    /// AudioBackend yolu, elle tıklama: kablolama, sayaçlar, durdurma ve thread join.
    #[test]
    fn backend_manual_pacing_end_to_end() {
        let ticker = FakeTicker::new();
        let f = fmt(48_000, 2, SampleFormat::I16);
        let data = ramp(1_000);
        let mut backend = FakeBackend::new(FakeConfig {
            capture_format: f,
            render_format: f,
            period_ms: 10,
            capture_drift_ppm: 0,
            render_drift_ppm: 0,
            signal: FakeSignal::Samples(Arc::clone(&data)),
            pacing: FakePacing::Manual(ticker.clone()),
            loop_policy: LoopPolicy::default(),
        })
        .unwrap();
        assert_eq!(backend.list_devices(Direction::Capture).unwrap().len(), 1);
        let probed = backend
            .mix_format(Direction::Capture, &DeviceSelector::Default)
            .unwrap();
        assert_eq!(probed, f);
        let bad = DeviceSelector::Id(DeviceId::new("baska".into()));
        assert_eq!(
            backend.mix_format(Direction::Capture, &bad),
            Err(AudioError::DeviceNotFound)
        );
        let (p, mut c) = capture_ring(
            &probed,
            500,
            CapturePolicy {
                target_ms: 500,
                max_age_ms: 500,
            },
        )
        .unwrap();
        let mut cap = backend
            .open_capture(
                &StreamOptions::default(),
                CaptureWiring { sink: Box::new(p) },
            )
            .unwrap();
        let (mut rp, rc) = render_ring(&f, 200).unwrap();
        rp.push_interleaved(&[0.25; 9_600]); // 100 ms
        let wake = Arc::new(ThreadWake::for_current_thread());
        backend.enable_render_tap(100_000);
        let ren = backend
            .open_render_stream(
                &StreamOptions::default(),
                RenderWiring {
                    source: Box::new(rc),
                    wake: Arc::clone(&wake) as Arc<dyn WakeSignal>,
                    wake_below_ms: 50,
                    reference: None,
                },
            )
            .unwrap();
        let mut tap = backend.take_render_tap().unwrap();
        assert_eq!(ticker.registered(), 2);
        ticker.tick(5);
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        // Yakalama: 5 × 480 kare, i16 üzerinden: ramp değerleri (k/2^16) i16'da yarıya yuvarlanır.
        let mut out = vec![0f32; 10_000];
        let n = c.pop(&mut out);
        assert_eq!(n, 5 * 480 * 2);
        for (i, frame) in out[..n].as_chunks::<2>().0.iter().enumerate() {
            let want = data[i % data.len()];
            assert!((frame[0] - want).abs() <= 1.0 / 32_768.0, "kare {i}");
            assert_eq!(frame[0], frame[1]);
        }
        assert_eq!(cap.counters().callbacks, 5);
        // Render: 5 × 480 kare tüketildi; 100 − 50 = 50 ms kaldı → eşikte değil.
        assert_eq!(ren.counters().callbacks, 5);
        assert_eq!(ren.counters().underruns, 0);
        assert_eq!(tap.slots(), 4_800);
        ticker.tick(1); // 40 ms kaldı < 50 → uyandırma
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        assert!(wake.wait(Duration::from_secs(5)));
        assert_eq!(ren.histogram().count(), 6);
        assert_eq!(cap.format(), f);
        assert_eq!(ren.metrics().frames(), 6 * 480);
        assert!(cap.stop().is_ok());
        assert_eq!(cap.stop(), Err(AudioError::StreamStopped));
        drop(ren);
        assert_eq!(ticker.registered(), 0);
        let mut rest = vec![0f32; 1];
        let _ = tap.pop_partial_slice(&mut rest);
    }

    /// Kablo: render çıkışı gecikmeyle yakalamaya döner (gecikme ölçüm aracının CI sınaması).
    #[test]
    fn backend_cable_loops_render_into_capture_with_delay() {
        let ticker = FakeTicker::new();
        let f = fmt(48_000, 1, SampleFormat::F32);
        let mut backend = FakeBackend::new(FakeConfig {
            capture_format: f,
            render_format: f,
            period_ms: 10,
            signal: FakeSignal::Cable { delay_ms: 30 },
            pacing: FakePacing::Manual(ticker.clone()),
            ..FakeConfig::default()
        })
        .unwrap();
        let (p, mut c) = capture_ring(
            &f,
            1_000,
            CapturePolicy {
                target_ms: 1_000,
                max_age_ms: 1_000,
            },
        )
        .unwrap();
        let _cap = backend
            .open_capture_stream(
                &StreamOptions::default(),
                CaptureWiring { sink: Box::new(p) },
            )
            .unwrap();
        let (mut rp, rc) = render_ring(&f, 1_000).unwrap();
        // 480 sessizlik, sonra 1.0 darbesi, sonra sessizlik.
        let mut sig = vec![0f32; 4_800];
        sig[480] = 1.0;
        rp.push_interleaved(&sig);
        let _ren = backend
            .open_render_stream(
                &StreamOptions::default(),
                RenderWiring {
                    source: Box::new(rc),
                    wake: Arc::new(NoWake),
                    wake_below_ms: 0,
                    reference: None,
                },
            )
            .unwrap();
        // Kablo iki uca bağlandı; ikinci kez açılamaz.
        assert_eq!(
            backend
                .open_render_stream(
                    &StreamOptions::default(),
                    RenderWiring {
                        source: Box::new(render_ring(&f, 10).unwrap().1),
                        wake: Arc::new(NoWake),
                        wake_below_ms: 0,
                        reference: None,
                    },
                )
                .err(),
            Some(AudioError::DeviceBusy)
        );
        // Tick'ler eşzamanlı: aynı tick'te render önce ya da sonra koşabilir → ±1 periyot.
        for _ in 0..10 {
            ticker.tick(1);
            assert!(ticker.wait_idle(Duration::from_secs(10)));
        }
        let mut out = vec![0f32; 48_000];
        let n = c.pop(&mut out);
        let idx = out[..n]
            .iter()
            .position(|s| *s == 1.0)
            .expect("darbe yakalanmalı");
        // Darbe render'da 480. örnekte; yakalamada 480 + 1440 (30 ms) ± 480.
        let lag = idx as i64 - 480;
        assert!((1_440 - 480..=1_440 + 480).contains(&lag), "lag={lag}");
        assert!(
            FakeBackend::new(FakeConfig {
                render_format: fmt(44_100, 1, SampleFormat::F32),
                signal: FakeSignal::Cable { delay_ms: 30 },
                ..FakeConfig::default()
            })
            .is_err()
        );
    }

    /// Gerçek zamanlı zamanlama: ~200 ms çalış, durdur; olay sayısı makul, örnekler akar.
    #[test]
    fn backend_realtime_runs_and_stops() {
        let mut backend = FakeBackend::new(FakeConfig::default()).unwrap();
        let f = backend
            .mix_format(Direction::Capture, &DeviceSelector::Default)
            .unwrap();
        let (p, c) = capture_ring(
            &f,
            500,
            CapturePolicy {
                target_ms: 500,
                max_age_ms: 500,
            },
        )
        .unwrap();
        let mut s = backend
            .open_capture(
                &StreamOptions::default(),
                CaptureWiring { sink: Box::new(p) },
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(s.stop().is_ok());
        let k = s.counters();
        // Yüklü CI'da zamanlama gevşek: yalnızca akışın gerçekten çalıştığını sına.
        assert!(k.callbacks >= 5 && k.callbacks <= 40, "{k:?}");
        assert_eq!(c.available() as u64, k.callbacks * 480 * 2);
        let _ = c;
    }

    fn open_sink_capture(backend: &mut FakeBackend) -> ThreadStream {
        let f = backend
            .mix_format(Direction::Capture, &DeviceSelector::Default)
            .unwrap();
        let (p, _c) = capture_ring(&f, 100, CapturePolicy::default()).unwrap();
        backend
            .open_capture_stream(
                &StreamOptions::default(),
                CaptureWiring { sink: Box::new(p) },
            )
            .unwrap()
    }

    /// O1: olaylar kesilir (motor takıldı), yoklama başarılı → art arda zaman aşımı sınırında
    /// akış `DeviceLost` ile biter; olay gelince sayaç sıfırlanır.
    #[test]
    fn backend_stalled_events_end_stream_after_bounded_timeouts() {
        let ticker = FakeTicker::new();
        let mut backend = FakeBackend::new(FakeConfig {
            pacing: FakePacing::Manual(ticker.clone()),
            loop_policy: LoopPolicy {
                event_timeout_ms: 10,
                max_consecutive_errors: 20,
                max_consecutive_timeouts: 4,
            },
            ..FakeConfig::default()
        })
        .unwrap();
        let faults = backend.faults();
        let mut s = open_sink_capture(&mut backend);
        ticker.tick(2);
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        faults.set_stalled(true);
        ticker.tick(3); // 3 zaman aşımı < 4
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        assert!(s.is_running());
        faults.set_stalled(false);
        ticker.tick(1); // olay: sayaç sıfırlanır
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        faults.set_stalled(true);
        ticker.tick(3);
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        assert!(s.is_running(), "sayaç olayla sıfırlanmalıydı");
        ticker.tick(1); // 4. art arda zaman aşımı → biter
        let t0 = Instant::now();
        while s.is_running() && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!s.is_running());
        assert_eq!(s.counters().callbacks, 3);
        assert_eq!(s.metrics().event_timeouts(), 7);
        assert_eq!(
            s.metrics().device_errors(),
            (1, crate::supervisor::HR_WAIT_TIMEOUT)
        );
        assert_eq!(s.stop(), Err(AudioError::DeviceLost));
        assert_eq!(ticker.registered(), 0);
    }

    /// O1: olay gelmezken cihaz yoklaması `DEVICE_INVALIDATED` döndürür → ilk zaman
    /// aşımında `DeviceLost` (gerçek zamanlı tempo: sınırlı sürede biter).
    #[test]
    fn backend_probe_detects_device_loss_in_bounded_time() {
        let mut backend = FakeBackend::new(FakeConfig {
            loop_policy: LoopPolicy {
                event_timeout_ms: 20,
                max_consecutive_errors: 20,
                max_consecutive_timeouts: 1_000,
            },
            ..FakeConfig::default()
        })
        .unwrap();
        let faults = backend.faults();
        let mut s = open_sink_capture(&mut backend);
        std::thread::sleep(Duration::from_millis(50));
        let t0 = Instant::now();
        faults.fail_probe(crate::hresult::codes::AUDCLNT_E_DEVICE_INVALIDATED);
        faults.set_stalled(true);
        while s.is_running() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!s.is_running(), "akış bitmedi");
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        assert_eq!(s.metrics().event_timeouts(), 1);
        assert_eq!(s.stop(), Err(AudioError::DeviceLost));
    }

    /// O1: bekleme başarısız (`WAIT_FAILED`) → meşgul döngü yok, akış hemen biter.
    #[test]
    fn backend_wait_failure_ends_stream_without_spinning() {
        let mut backend = FakeBackend::new(FakeConfig::default()).unwrap();
        let faults = backend.faults();
        let hr = crate::hresult::codes::E_INVALIDARG;
        faults.fail_wait(hr);
        let mut s = open_sink_capture(&mut backend);
        let t0 = Instant::now();
        while s.is_running() && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!s.is_running());
        assert_eq!(s.counters().callbacks, 0);
        assert_eq!(s.metrics().event_timeouts(), 0);
        assert_eq!(s.stop(), Err(AudioError::Backend(hr)));
    }

    #[test]
    fn render_source_trait_object_available() {
        let f = fmt(48_000, 1, SampleFormat::F32);
        let (mut rp, rc) = render_ring(&f, 10).unwrap();
        rp.push_interleaved(&[0.0; 100]);
        let src: Box<dyn RenderSource> = Box::new(rc);
        assert_eq!(src.available(), 100);
    }
}
