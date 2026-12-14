//! Gerçek/sahte cihazla yerel ses loopback aracı. Sahibi: T002.
//!
//! Mikrofon → (mono, gerektiğinde basit doğrusal hız dönüşümü + kayma denetimi) → kulaklık.
//! Ses kaydetmez, cihaz adı basmaz (yalnız `--show-names` ile, yerel konsola).
//!
//! ```text
//! loopback --mode list                         # cihazlar (indeks, varsayılan, karışım biçimi)
//! loopback --secs 600 --expect-clean           # 10 dk mikrofon→kulaklık; glitch varsa çıkış 2
//! loopback --mode latency --secs 15            # klik ile gidiş-dönüş gecikmesi (kablo/akustik)
//! loopback --stress-threads 8 --secs 120       # CPU yükü altında glitch sayımı
//! loopback --backend fake --mode latency       # sahte cihaz + 30 ms sahte kablo (araç sınaması)
//! loopback --backend coreaudio --secs 60      # macOS: CoreAudio mikrofon→kulaklık (T015-A)
//! ```
//! Ayrıntılı seçenekler: `loopback --help`. Çıktının sonundaki `summary` satırları
//! PERFORMANCE.md'ye girilecek biçimdedir (donanım/Windows sürümü/cihaz elle eklenir).
//!
//! Platform: `sv-tools` crate'i bütünüyle yalnız Windows'ta derlenir (bağımlılıklarından
//! bazıları Windows'a özgü); bu ikilinin `#[test]`'leri Windows CI'da koşar. Sahte arka uç
//! Windows'ta da kullanılabilir (gerçek cihaz gerekmez).
//!
//! `summary.result CLEAN` koşulları: yakalama ve render callback > 0, yakalama ve render
//! kare > 0, köprü render halkasına en az bir kez gerçek veri yazdı (ön dolgu sayılmaz);
//! underrun, overrun, discontinuity, olay zaman aşımı ve cihaz hatası toplamı 0; iki akış da
//! hatasız durdu. `summary.drops` (köprüde eski yakalama atma + render halkası taşması) ısınma
//! penceresinden (`--warmup-ms`, varsayılan 500 ms: akışlar açılırken birikenler) **sonra**
//! sıfır olmalıdır; `--expect-clean` bunların herhangi biri bozulursa çıkış kodu 2 verir.
//! Latency kipinde `--expect-clean` ayrıca en az bir eşleşmiş klik ister.
//!
//! Gerçek zamanlı kurallar: köprü thread'inin döngü gövdesi debug'da `assert_no_alloc`
//! içinde çalışır (bu ikili `AllocDisabler` kullanır); tüm tamponlar önceden ayrılır.
//! Hız dönüşümü burada yalnız araç içindir (doğrusal); üründe pipeline'ın işidir (T003/T005).

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_audio_io::processor::rt_section;
use sv_audio_io::ring::{
    CaptureConsumer, CapturePolicy, DEFAULT_CAPTURE_RING_MS, DEFAULT_RENDER_RING_MS,
    RenderProducer, capture_ring, render_ring,
};
use sv_audio_io::stream::{FormatProbe, ThreadStream};
use sv_audio_io::wake::ThreadWake;
use sv_core::audio::{
    AudioBackend, AudioStream, CaptureWiring, DeviceFormat, DeviceInfo, DeviceSelector, Direction,
    RenderWiring, SampleFormat, StreamCategory, StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::metrics::HistogramSnapshot;
use sv_core::signal::WakeSignal;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const HELP: &str = "\
loopback — SefaVoice yerel ses loopback araci (T002)

KULLANIM: loopback [SECENEKLER]

  --backend wasapi|coreaudio|fake   arka uc (varsayilan: Windows'ta wasapi, macOS'ta
                             coreaudio, digerlerinde fake). coreaudio: cihazin kendi hizi ve
                             kanal sayisi; --raw/--category/--role/ducking yok sayilir
  --mode loop|latency|list   loop: mikrofon->kulaklik; latency: klik gecikmesi; list: cihazlar
  --secs N                   sure, >= 1 (varsayilan 10)
  --period-ms N              istenen periyot/tampon (varsayilan 10)
  --category other|communications|gamechat   akis kategorisi (varsayilan other)
  --raw                      RAW kip (sinyal isleme atlamali) iste
  --no-duck-optout           SetDuckingPreference(TRUE) cagirma
  --role default|communications   cihaz rolu (varsayilan default = konsol)
  --capture-device N         --mode list indeksiyle yakalama cihazi
  --render-device N          --mode list indeksiyle render cihazi
  --show-names               list'te cihaz adlarini yerel konsola bas (log degil)
  --target-ms N              render halkasi hedef dolulugu, < 200 (varsayilan 20)
  --gain-db X                loop kazanci (varsayilan 0)
  --expect-clean             CLEAN degilse (underrun/overrun/discontinuity/zaman asimi/cihaz
                             hatasi/isinma sonrasi atma; latency'de eslesme yok) cikis kodu 2
  --warmup-ms N              atma sayimi icin isinma penceresi (varsayilan 500)
  --stress-threads N         normal oncelikli N mesgul thread (CPU stresi)
  --poll-ms N                kopru thread'i yoklama araligi (varsayilan 2)
  --click-interval-ms N      latency: klik araligi (varsayilan 500)
  --click-dbfs X             latency: klik seviyesi (varsayilan -30)
  --threshold-dbfs X         latency: algilama esigi (varsayilan -45)
  --fake-cable-ms N          fake: render->yakalama kablo gecikmesi (latency'de varsayilan 30)
  --fake-drift-ppm N         fake: yakalama saat kaymasi
  --fake-rate N              fake: ornekleme hizi (varsayilan 48000)
  --fake-channels N          fake: kanal (varsayilan 2)
  --fake-wav YOL             fake: yakalama kaynagi olarak WAV dosyasi (mono'ya indirilir)
";

// ---------------------------------------------------------------------------
// Argümanlar
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    Wasapi,
    /// macOS CoreAudio (cpal; T015-A).
    CoreAudio,
    Fake,
}

impl BackendKind {
    /// Platformun gerçek cihaz arka ucu: Windows'ta wasapi, macOS'ta coreaudio, başka yerde
    /// sahte cihaz.
    const fn platform_default() -> Self {
        if cfg!(windows) {
            Self::Wasapi
        } else if cfg!(target_os = "macos") {
            Self::CoreAudio
        } else {
            Self::Fake
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Loop,
    Latency,
    List,
}

#[derive(Debug, Clone)]
struct Args {
    backend: BackendKind,
    mode: Mode,
    secs: u64,
    period_ms: u32,
    category: StreamCategory,
    raw: bool,
    duck_optout: bool,
    role_comm: bool,
    capture_device: Option<usize>,
    render_device: Option<usize>,
    show_names: bool,
    target_ms: u32,
    gain_db: f32,
    expect_clean: bool,
    warmup_ms: u64,
    stress_threads: usize,
    poll_ms: u32,
    click_interval_ms: u32,
    click_dbfs: f32,
    threshold_dbfs: f32,
    fake_cable_ms: Option<u32>,
    fake_drift_ppm: i32,
    fake_rate: u32,
    fake_channels: u16,
    fake_wav: Option<String>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            backend: BackendKind::platform_default(),
            mode: Mode::Loop,
            secs: 10,
            period_ms: 10,
            category: StreamCategory::Other,
            raw: false,
            duck_optout: true,
            role_comm: false,
            capture_device: None,
            render_device: None,
            show_names: false,
            target_ms: 20,
            gain_db: 0.0,
            expect_clean: false,
            warmup_ms: 500,
            stress_threads: 0,
            poll_ms: 2,
            click_interval_ms: 500,
            click_dbfs: -30.0,
            threshold_dbfs: -45.0,
            fake_cable_ms: None,
            fake_drift_ppm: 0,
            fake_rate: 48_000,
            fake_channels: 2,
            fake_wav: None,
        }
    }
}

fn parse_num<T: std::str::FromStr>(flag: &str, v: Option<String>) -> Result<T, String> {
    let v = v.ok_or_else(|| format!("{flag}: deger eksik"))?;
    v.parse::<T>()
        .map_err(|_| format!("{flag}: gecersiz deger '{v}'"))
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--backend" => {
                a.backend = match it.next().as_deref() {
                    Some("wasapi") => BackendKind::Wasapi,
                    Some("coreaudio") => BackendKind::CoreAudio,
                    Some("fake") => BackendKind::Fake,
                    other => return Err(format!("--backend: gecersiz {other:?}")),
                }
            }
            "--mode" => {
                a.mode = match it.next().as_deref() {
                    Some("loop") => Mode::Loop,
                    Some("latency") => Mode::Latency,
                    Some("list") => Mode::List,
                    other => return Err(format!("--mode: gecersiz {other:?}")),
                }
            }
            "--category" => {
                a.category = match it.next().as_deref() {
                    Some("other") => StreamCategory::Other,
                    Some("communications") => StreamCategory::Communications,
                    Some("gamechat") => StreamCategory::GameChat,
                    other => return Err(format!("--category: gecersiz {other:?}")),
                }
            }
            "--role" => {
                a.role_comm = match it.next().as_deref() {
                    Some("default") => false,
                    Some("communications") => true,
                    other => return Err(format!("--role: gecersiz {other:?}")),
                }
            }
            "--secs" => a.secs = parse_num(&flag, it.next())?,
            "--period-ms" => a.period_ms = parse_num(&flag, it.next())?,
            "--raw" => a.raw = true,
            "--no-duck-optout" => a.duck_optout = false,
            "--capture-device" => a.capture_device = Some(parse_num(&flag, it.next())?),
            "--render-device" => a.render_device = Some(parse_num(&flag, it.next())?),
            "--show-names" => a.show_names = true,
            "--target-ms" => a.target_ms = parse_num(&flag, it.next())?,
            "--gain-db" => a.gain_db = parse_num(&flag, it.next())?,
            "--expect-clean" => a.expect_clean = true,
            "--warmup-ms" => a.warmup_ms = parse_num(&flag, it.next())?,
            "--stress-threads" => a.stress_threads = parse_num(&flag, it.next())?,
            "--poll-ms" => a.poll_ms = parse_num(&flag, it.next())?,
            "--click-interval-ms" => a.click_interval_ms = parse_num(&flag, it.next())?,
            "--click-dbfs" => a.click_dbfs = parse_num(&flag, it.next())?,
            "--threshold-dbfs" => a.threshold_dbfs = parse_num(&flag, it.next())?,
            "--fake-cable-ms" => a.fake_cable_ms = Some(parse_num(&flag, it.next())?),
            "--fake-drift-ppm" => a.fake_drift_ppm = parse_num(&flag, it.next())?,
            "--fake-rate" => a.fake_rate = parse_num(&flag, it.next())?,
            "--fake-channels" => a.fake_channels = parse_num(&flag, it.next())?,
            "--fake-wav" => a.fake_wav = Some(it.next().ok_or("--fake-wav: yol eksik")?),
            other => return Err(format!("bilinmeyen secenek '{other}' (--help)")),
        }
    }
    if a.secs < 1 {
        return Err("--secs en az 1 olmali".into());
    }
    if a.target_ms < 1 || a.target_ms >= DEFAULT_RENDER_RING_MS || !(1..=100).contains(&a.poll_ms) {
        return Err(format!(
            "--target-ms 1..{DEFAULT_RENDER_RING_MS} (render halkasindan kucuk), --poll-ms 1..=100 olmali"
        ));
    }
    if a.warmup_ms >= a.secs.saturating_mul(1_000) {
        return Err("--warmup-ms --secs suresinden kisa olmali".into());
    }
    if a.click_interval_ms < 100 || a.stress_threads > 256 || !(-60.0..=24.0).contains(&a.gain_db) {
        return Err(
            "--click-interval-ms >= 100, --stress-threads <= 256, --gain-db -60..24".into(),
        );
    }
    if a.click_dbfs > -6.0 {
        return Err("--click-dbfs en fazla -6 (isitme guvenligi)".into());
    }
    Ok(Some(a))
}

// ---------------------------------------------------------------------------
// Arka uç
// ---------------------------------------------------------------------------

enum Backend {
    #[cfg(windows)]
    Wasapi(sv_audio_io::wasapi_backend::WasapiBackend),
    #[cfg(target_os = "macos")]
    CoreAudio(sv_audio_io::cpal_backend::CpalBackend),
    Fake(FakeBackend),
}

impl Backend {
    fn list(&self, d: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
        match self {
            #[cfg(windows)]
            Self::Wasapi(b) => b.list_devices(d),
            #[cfg(target_os = "macos")]
            Self::CoreAudio(b) => b.list_devices(d),
            Self::Fake(b) => b.list_devices(d),
        }
    }

    fn probe(&self, d: Direction, sel: &DeviceSelector) -> Result<DeviceFormat, AudioError> {
        match self {
            #[cfg(windows)]
            Self::Wasapi(b) => b.mix_format(d, sel),
            #[cfg(target_os = "macos")]
            Self::CoreAudio(b) => b.mix_format(d, sel),
            Self::Fake(b) => b.mix_format(d, sel),
        }
    }

    fn open_capture(
        &mut self,
        o: &StreamOptions,
        w: CaptureWiring,
    ) -> Result<ThreadStream, AudioError> {
        match self {
            #[cfg(windows)]
            Self::Wasapi(b) => b.open_capture_stream(o, w),
            #[cfg(target_os = "macos")]
            Self::CoreAudio(b) => b.open_capture_stream(o, w),
            Self::Fake(b) => b.open_capture_stream(o, w),
        }
    }

    fn open_render(
        &mut self,
        o: &StreamOptions,
        w: RenderWiring,
    ) -> Result<ThreadStream, AudioError> {
        match self {
            #[cfg(windows)]
            Self::Wasapi(b) => b.open_render_stream(o, w),
            #[cfg(target_os = "macos")]
            Self::CoreAudio(b) => b.open_render_stream(o, w),
            Self::Fake(b) => b.open_render_stream(o, w),
        }
    }
}

fn load_wav_mono(path: &str) -> Result<Vec<f32>, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("WAV acilamadi: {e}"))?;
    let spec = r.spec();
    let ch = usize::from(spec.channels.max(1));
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .map_err(|e| format!("WAV okunamadi: {e}"))?,
        hound::SampleFormat::Int => {
            let scale = 2f32.powi(i32::from(spec.bits_per_sample.clamp(1, 32)) - 1);
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<_, _>>()
                .map_err(|e| format!("WAV okunamadi: {e}"))?
        }
    };
    let mono: Vec<f32> = raw
        .chunks(ch)
        .map(|f| f.iter().sum::<f32>() / ch as f32)
        .collect();
    if mono.is_empty() {
        return Err("WAV bos".into());
    }
    Ok(mono)
}

fn make_backend(a: &Args) -> Result<Backend, String> {
    match a.backend {
        BackendKind::Wasapi => {
            #[cfg(windows)]
            {
                Ok(Backend::Wasapi(
                    sv_audio_io::wasapi_backend::WasapiBackend::default(),
                ))
            }
            #[cfg(not(windows))]
            {
                Err("wasapi arka ucu yalniz Windows'ta; --backend fake kullanin".into())
            }
        }
        BackendKind::CoreAudio => {
            #[cfg(target_os = "macos")]
            {
                Ok(Backend::CoreAudio(
                    sv_audio_io::cpal_backend::CpalBackend::default(),
                ))
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err("coreaudio arka ucu yalniz macOS'ta; --backend fake kullanin".into())
            }
        }
        BackendKind::Fake => {
            let f = DeviceFormat {
                sample_rate_hz: a.fake_rate,
                channels: a.fake_channels,
                sample_format: SampleFormat::F32,
            };
            let signal = match (a.mode, a.fake_cable_ms, &a.fake_wav) {
                (_, Some(ms), _) => FakeSignal::Cable { delay_ms: ms },
                (Mode::Latency, None, _) => FakeSignal::Cable { delay_ms: 30 },
                (_, None, Some(path)) => FakeSignal::Samples(load_wav_mono(path)?.into()),
                _ => FakeSignal::Sine {
                    freq_hz: 440.0,
                    amplitude: 0.1,
                },
            };
            let cfg = FakeConfig {
                capture_format: f,
                render_format: f,
                period_ms: a.period_ms,
                capture_drift_ppm: a.fake_drift_ppm,
                render_drift_ppm: 0,
                signal,
                pacing: FakePacing::RealTime,
                ..FakeConfig::default()
            };
            FakeBackend::new(cfg)
                .map(Backend::Fake)
                .map_err(|e| format!("sahte arka uc: {e}"))
        }
    }
}

fn selector(
    backend: &Backend,
    dir: Direction,
    index: Option<usize>,
    role_comm: bool,
) -> Result<DeviceSelector, String> {
    if let Some(i) = index {
        let list = backend
            .list(dir)
            .map_err(|e| format!("{dir:?} listelenemedi: {e}"))?;
        let d = list
            .get(i)
            .ok_or_else(|| format!("{dir:?} cihaz indeksi {i} yok ({} cihaz)", list.len()))?;
        return Ok(DeviceSelector::Id(d.id.clone()));
    }
    Ok(if role_comm {
        DeviceSelector::Communications
    } else {
        DeviceSelector::Default
    })
}

fn fmt_str(f: &DeviceFormat) -> String {
    format!(
        "{}Hz/{}ch/{:?}",
        f.sample_rate_hz, f.channels, f.sample_format
    )
}

fn list_mode(backend: &Backend, show_names: bool) -> ExitCode {
    let mut ok = true;
    for dir in [Direction::Capture, Direction::Render] {
        match backend.list(dir) {
            Ok(list) => {
                println!("== {dir:?}: {} etkin uc nokta", list.len());
                for (i, d) in list.iter().enumerate() {
                    let f = backend
                        .probe(dir, &DeviceSelector::Id(d.id.clone()))
                        .map(|f| fmt_str(&f))
                        .unwrap_or_else(|e| format!("({e})"));
                    let def = if d.is_default { " [varsayilan]" } else { "" };
                    println!("  [{i}]{def} {f}");
                    if show_names {
                        println!("       ad: {}", d.name.expose());
                    }
                }
            }
            Err(e) => {
                ok = false;
                println!("== {dir:?}: listelenemedi: {e}");
            }
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ---------------------------------------------------------------------------
// Köprü (RT kurallarıyla: önceden ayrılmış tamponlar, döngüde allocation yok)
// ---------------------------------------------------------------------------

const MAX_LAT: usize = 1_024;

struct Shared {
    stop: AtomicBool,
    started: AtomicBool,
    iterations: AtomicU64,
    stale_dropped: AtomicU64,
    render_dropped: AtomicU64,
    render_level: AtomicU64,
    adj_ppm: AtomicI64,
    clicks: AtomicU64,
    onsets_unpaired: AtomicU64,
    lat_count: AtomicU64,
    lat_us: [AtomicU32; MAX_LAT],
    resid_us: [AtomicU32; MAX_LAT],
    /// Köprü thread'inin MMCSS durumu: 0 = yok/uygulanmaz, 1 = kayıtlı, 2 = başarısız.
    bridge_mmcss: AtomicU8,
    /// Köprünün render halkasına yazdığı gerçek örnekler (ön dolgu sessizliği hariç;
    /// latency kipinde klik/sessizlik üreteci).
    bridge_written: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            started: AtomicBool::new(false),
            iterations: AtomicU64::new(0),
            stale_dropped: AtomicU64::new(0),
            render_dropped: AtomicU64::new(0),
            render_level: AtomicU64::new(0),
            adj_ppm: AtomicI64::new(0),
            clicks: AtomicU64::new(0),
            onsets_unpaired: AtomicU64::new(0),
            lat_count: AtomicU64::new(0),
            lat_us: core::array::from_fn(|_| AtomicU32::new(0)),
            resid_us: core::array::from_fn(|_| AtomicU32::new(0)),
            bridge_mmcss: AtomicU8::new(0),
            bridge_written: AtomicU64::new(0),
        }
    }

    fn drops(&self) -> (u64, u64) {
        (
            self.stale_dropped.load(Ordering::Relaxed),
            self.render_dropped.load(Ordering::Relaxed),
        )
    }

    /// Eşleşmiş ölçümler: (roundtrip_us, device_path_us), ikisi de sıralı.
    fn latency_samples(&self) -> (Vec<u32>, Vec<u32>) {
        let n = usize::try_from(self.lat_count.load(Ordering::Relaxed))
            .unwrap_or(MAX_LAT)
            .min(MAX_LAT);
        let mut lat: Vec<u32> = self.lat_us[..n]
            .iter()
            .map(|x| x.load(Ordering::Relaxed))
            .collect();
        let mut dev: Vec<u32> = self.lat_us[..n]
            .iter()
            .zip(&self.resid_us[..n])
            .map(|(l, r)| {
                l.load(Ordering::Relaxed)
                    .saturating_sub(r.load(Ordering::Relaxed))
            })
            .collect();
        lat.sort_unstable();
        dev.sort_unstable();
        (lat, dev)
    }
}

#[derive(Debug, Clone, Copy)]
struct BridgeCfg {
    mode: Mode,
    cf: DeviceFormat,
    rf: DeviceFormat,
    target_ms: u32,
    gain: f32,
    poll: Duration,
    click_interval_ms: u32,
    click_amp: f32,
    threshold: f32,
}

/// Doğrusal hız dönüştürücü (yalnız araç). `step` = girdi karesi / çıktı karesi.
struct LinResampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl LinResampler {
    fn process(&mut self, input: &[f32], out: &mut [f32]) -> usize {
        let mut n = 0;
        for &x in input {
            while self.pos < 1.0 {
                let Some(o) = out.get_mut(n) else {
                    return n;
                };
                *o = self.prev + (x - self.prev) * self.pos as f32;
                n += 1;
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = x;
        }
        n
    }
}

/// Eşik + bekleme süreli başlangıç dedektörü (S6 spike'ından).
struct OnsetDetector {
    threshold: f32,
    holdoff: u64,
    since: u64,
}

impl OnsetDetector {
    fn process(&mut self, x: &[f32]) -> Option<usize> {
        let mut found = None;
        for (i, s) in x.iter().enumerate() {
            if self.since >= self.holdoff && s.abs() >= self.threshold {
                if found.is_none() {
                    found = Some(i);
                }
                self.since = 0;
            } else {
                self.since = self.since.saturating_add(1);
            }
        }
        found
    }
}

/// 1 kHz, 2 ms, Hann pencereli klik.
fn click_sample(i: usize, rate: u32, amp: f32) -> f32 {
    let len = (rate as usize) / 500;
    if i >= len {
        return 0.0;
    }
    let t = i as f32 / rate as f32;
    let w = 0.5 - 0.5 * (core::f32::consts::TAU * i as f32 / len as f32).cos();
    amp * w * (core::f32::consts::TAU * 1_000.0 * t).sin()
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

struct Bridge {
    cfg: BridgeCfg,
    cap: CaptureConsumer,
    ren: RenderProducer,
    shared: Arc<Shared>,
    cap_buf: Box<[f32]>,
    mono_in: Box<[f32]>,
    mono_out: Box<[f32]>,
    ren_buf: Box<[f32]>,
    rs: LinResampler,
    base_step: f64,
    level_ema: f64,
    det: OnsetDetector,
    since_click: u64,
    click_phase: Option<usize>,
    pending: Option<(u64, u32)>,
    /// Loop kipi: render halkası ön dolgusu yapıldı mı.
    primed: bool,
}

impl Bridge {
    fn new(cfg: BridgeCfg, cap: CaptureConsumer, ren: RenderProducer, shared: Arc<Shared>) -> Self {
        let cch = usize::from(cfg.cf.channels);
        let rch = usize::from(cfg.rf.channels);
        // Bir çekişte en çok 20 ms yakalama işlenir.
        let chunk_frames = cfg.cf.interleaved_samples_for_ms(20) / cch;
        let ratio = f64::from(cfg.rf.sample_rate_hz) / f64::from(cfg.cf.sample_rate_hz);
        let out_frames = (chunk_frames as f64 * ratio * 1.01) as usize + 8;
        let base_step = 1.0 / ratio;
        let interval_frames =
            u64::from(cfg.click_interval_ms) * u64::from(cfg.rf.sample_rate_hz) / 1_000;
        let holdoff = u64::from(cfg.click_interval_ms) * u64::from(cfg.cf.sample_rate_hz) / 2_000;
        Self {
            cfg,
            cap,
            ren,
            shared,
            cap_buf: vec![0.0; chunk_frames * cch].into_boxed_slice(),
            mono_in: vec![0.0; chunk_frames].into_boxed_slice(),
            mono_out: vec![0.0; out_frames].into_boxed_slice(),
            ren_buf: vec![0.0; out_frames.max(cfg.rf.interleaved_samples_for_ms(1)) * rch]
                .into_boxed_slice(),
            rs: LinResampler {
                step: base_step,
                pos: 0.0,
                prev: 0.0,
            },
            base_step,
            level_ema: 0.0,
            det: OnsetDetector {
                threshold: cfg.threshold,
                holdoff,
                since: holdoff,
            },
            since_click: interval_frames,
            click_phase: None,
            pending: None,
            primed: false,
        }
    }

    /// Bir döngü adımı; `now`: adımın zamanı (100 ns). RT gövdesi: allocation/kilit/log yok.
    ///
    /// Gecikme yöntemi: klik bloğu render halkasına `t_push = now` anında yazılır ve
    /// önünde halkada `resid` kadar ses vardır. Yakalamada klik başlangıcı bulununca,
    /// halkaya girdiği an `t_onset = now − (başlangıçtan sonra halkada biriken kare / hız)`
    /// ile tahmin edilir (paket içi konum düzeltmesi). `roundtrip = t_onset − t_push`,
    /// `device_path = roundtrip − resid`. Belirsizlik: yakalama paketi ve render tüketimi
    /// periyot taneli olduğundan ±1 periyot, artı köprü yoklama aralığı (`--poll-ms`).
    fn step(&mut self, now: u64) {
        let cch = usize::from(self.cfg.cf.channels);
        let rch = usize::from(self.cfg.rf.channels);
        let d = self.cap.discard_stale();
        self.shared
            .stale_dropped
            .fetch_add(d.total() as u64, Ordering::Relaxed);
        let avail_frames = (self.cap.available() / cch) as u64;
        let mut popped_frames = 0u64;
        let target = self.cfg.rf.interleaved_samples_for_ms(self.cfg.target_ms);
        loop {
            let n = self.cap.pop(&mut self.cap_buf);
            if n == 0 {
                break;
            }
            let frames = n / cch;
            for (m, f) in self
                .mono_in
                .iter_mut()
                .zip(self.cap_buf[..n].chunks_exact(cch))
            {
                *m = f.iter().sum::<f32>() / cch as f32 * self.cfg.gain;
            }
            let mono = &self.mono_in[..frames];
            match self.cfg.mode {
                Mode::Loop => {
                    // Ön dolgu: ilk sesten önce render halkası hedefe kadar sessizlikle
                    // doldurulur; yoksa ilk yoklama aralığında render underrun olur.
                    if !self.primed {
                        self.primed = true;
                        self.ren_buf.fill(0.0);
                        let mut need = target.saturating_sub(self.ren.level());
                        need -= need % rch;
                        while need > 0 {
                            let n = need.min(self.ren_buf.len() - self.ren_buf.len() % rch);
                            if n == 0 || self.ren.push_interleaved(&self.ren_buf[..n]) > 0 {
                                break;
                            }
                            need -= n;
                        }
                    }
                    // Kayma denetimi: render halkası hedefin üstündeyse daha az çıktı üret.
                    let level = self.ren.level() as f64;
                    self.level_ema = if self.level_ema == 0.0 {
                        level
                    } else {
                        self.level_ema * 0.98 + level * 0.02
                    };
                    let err = ((self.level_ema - target as f64) / target as f64).clamp(-1.0, 1.0);
                    // P-denetim: %10 sapma ≈ 2000 ppm düzeltme; ±%0,5 ile sınırlı.
                    let adj = (err * 0.02).clamp(-0.005, 0.005);
                    self.rs.step = self.base_step * (1.0 + adj);
                    self.shared
                        .adj_ppm
                        .store((adj * 1e6) as i64, Ordering::Relaxed);
                    let m = self.rs.process(mono, &mut self.mono_out);
                    for (o, v) in self.ren_buf.chunks_exact_mut(rch).zip(&self.mono_out[..m]) {
                        o.fill(*v);
                    }
                    let dropped = self.ren.push_interleaved(&self.ren_buf[..m * rch]);
                    self.shared
                        .bridge_written
                        .fetch_add((m * rch - dropped.min(m * rch)) as u64, Ordering::Relaxed);
                    self.shared
                        .render_dropped
                        .fetch_add(dropped as u64, Ordering::Relaxed);
                }
                Mode::Latency => {
                    if let Some(j) = self.det.process(mono) {
                        let j_abs = popped_frames + j as u64;
                        let after = avail_frames.saturating_sub(j_abs);
                        let t_onset = now.saturating_sub(
                            after * 10_000_000 / u64::from(self.cfg.cf.sample_rate_hz),
                        );
                        let window = u64::from(self.cfg.click_interval_ms) * 10_000;
                        match self.pending.take() {
                            Some((t_push, resid))
                                if t_onset > t_push && t_onset - t_push < window =>
                            {
                                let k =
                                    self.shared.lat_count.fetch_add(1, Ordering::Relaxed) as usize;
                                if let (Some(l), Some(r)) =
                                    (self.shared.lat_us.get(k), self.shared.resid_us.get(k))
                                {
                                    l.store(
                                        u32::try_from((t_onset - t_push) / 10).unwrap_or(u32::MAX),
                                        Ordering::Relaxed,
                                    );
                                    r.store(resid, Ordering::Relaxed);
                                }
                            }
                            other => {
                                self.pending = other;
                                self.shared.onsets_unpaired.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
                Mode::List => {}
            }
            popped_frames += frames as u64;
        }
        if self.cfg.mode == Mode::Latency {
            self.generate_clicks(target, now);
        }
        self.shared
            .render_level
            .store(self.ren.level() as u64, Ordering::Relaxed);
        self.shared.iterations.fetch_add(1, Ordering::Relaxed);
    }

    /// Render halkasını hedefe kadar klik/sessizlikle doldurur; klik itme zamanını kaydeder.
    fn generate_clicks(&mut self, target: usize, now: u64) {
        let rch = usize::from(self.cfg.rf.channels);
        let rate = self.cfg.rf.sample_rate_hz;
        let interval = u64::from(self.cfg.click_interval_ms) * u64::from(rate) / 1_000;
        let clen = (rate as usize) / 500;
        let block_frames = (self.cfg.rf.interleaved_samples_for_ms(1) / rch).max(1);
        while self.ren.level() < target {
            let level_frames = (self.ren.level() / rch) as u64;
            for i in 0..block_frames {
                if self.click_phase.is_none() && self.since_click >= interval {
                    self.click_phase = Some(0);
                    self.since_click = 0;
                    self.shared.clicks.fetch_add(1, Ordering::Relaxed);
                    // Blok `now` anında tek seferde itilir: klik örneği o an halkaya girer;
                    // önünde halkadaki `level` kare + bloktaki `i` kare çalınacak.
                    let t_push = now;
                    let resid = (level_frames + i as u64) * 1_000_000 / u64::from(rate);
                    self.pending = Some((t_push, u32::try_from(resid).unwrap_or(u32::MAX)));
                }
                let v = match self.click_phase {
                    Some(p) => {
                        let v = click_sample(p, rate, self.cfg.click_amp);
                        self.click_phase = if p + 1 >= clen { None } else { Some(p + 1) };
                        v
                    }
                    None => 0.0,
                };
                if let Some(f) = self.ren_buf.get_mut(i * rch..(i + 1) * rch) {
                    f.fill(v);
                }
                self.since_click = self.since_click.saturating_add(1);
            }
            let dropped = self
                .ren
                .push_interleaved(&self.ren_buf[..block_frames * rch]);
            self.shared.bridge_written.fetch_add(
                (block_frames * rch - dropped.min(block_frames * rch)) as u64,
                Ordering::Relaxed,
            );
            if dropped > 0 {
                self.shared
                    .render_dropped
                    .fetch_add(dropped as u64, Ordering::Relaxed);
                break;
            }
        }
    }
}

fn spawn_bridge(
    cfg: BridgeCfg,
    cap: CaptureConsumer,
    ren: RenderProducer,
    shared: Arc<Shared>,
) -> Result<(std::thread::JoinHandle<()>, Arc<ThreadWake>), String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let sh = Arc::clone(&shared);
    let h = std::thread::Builder::new()
        .name("sv-loopback-bridge".into())
        .spawn(move || {
            // Köprü ses yolundadır: Windows'ta ses thread'leri gibi MMCSS "Pro Audio" (D5).
            #[cfg(windows)]
            let _mmcss = {
                use sv_audio_io::mmcss::{MmcssGuard, MmcssTask};
                let g = MmcssGuard::register(MmcssTask::ProAudio).ok();
                sh.bridge_mmcss
                    .store(if g.is_some() { 1 } else { 2 }, Ordering::Relaxed);
                g
            };
            let wake = Arc::new(ThreadWake::for_current_thread());
            let mut b = Bridge::new(cfg, cap, ren, Arc::clone(&sh));
            let _ = tx.send(Arc::clone(&wake));
            while !sh.started.load(Ordering::Acquire) && !sh.stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            let origin = Instant::now();
            while !sh.stop.load(Ordering::Acquire) {
                wake.wait(cfg.poll);
                rt_section(|| {
                    let now = u64::try_from(origin.elapsed().as_nanos() / 100).unwrap_or(u64::MAX);
                    b.step(now);
                });
            }
        })
        .map_err(|e| format!("kopru thread'i: {e}"))?;
    let wake = rx
        .recv()
        .map_err(|_| "kopru thread'i basladi ama bitti".to_string())?;
    Ok((h, wake))
}

fn spawn_stress(n: usize, stop: &Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<()>> {
    (0..n)
        .filter_map(|i| {
            let stop = Arc::clone(stop);
            std::thread::Builder::new()
                .name(format!("sv-stress-{i}"))
                .spawn(move || {
                    let mut x = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        for _ in 0..10_000 {
                            x = std::hint::black_box(
                                x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1),
                            );
                        }
                    }
                })
                .ok()
        })
        .collect()
}

fn hist_str(h: &HistogramSnapshot) -> String {
    let p = |pm| {
        h.percentile_upper_bound_us(pm)
            .map_or_else(|| "-".to_string(), |v| v.to_string())
    };
    format!(
        "cb_p50_us<={} cb_p99_us<={} cb_p999_us<={} cb_max_us={}",
        p(500),
        p(990),
        p(999),
        h.max_us
    )
}

fn run(a: &Args) -> Result<ExitCode, String> {
    let mut backend = make_backend(a)?;
    if a.mode == Mode::List {
        return Ok(list_mode(&backend, a.show_names));
    }
    let csel = selector(&backend, Direction::Capture, a.capture_device, a.role_comm)?;
    let rsel = selector(&backend, Direction::Render, a.render_device, a.role_comm)?;
    let cf = backend
        .probe(Direction::Capture, &csel)
        .map_err(|e| format!("yakalama bicimi: {e}"))?;
    let rf = backend
        .probe(Direction::Render, &rsel)
        .map_err(|e| format!("render bicimi: {e}"))?;
    println!(
        "capture format={} render format={}",
        fmt_str(&cf),
        fmt_str(&rf)
    );
    let (cp, cc) = capture_ring(&cf, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default())
        .map_err(|e| format!("yakalama halkasi: {e}"))?;
    let (rp, rc) =
        render_ring(&rf, DEFAULT_RENDER_RING_MS).map_err(|e| format!("render halkasi: {e}"))?;
    let shared = Arc::new(Shared::new());
    let cfg = BridgeCfg {
        mode: a.mode,
        cf,
        rf,
        target_ms: a.target_ms,
        gain: db_to_lin(a.gain_db),
        poll: Duration::from_millis(u64::from(a.poll_ms)),
        click_interval_ms: a.click_interval_ms,
        click_amp: db_to_lin(a.click_dbfs),
        threshold: db_to_lin(a.threshold_dbfs),
    };
    let (bridge, wake) = spawn_bridge(cfg, cc, rp, Arc::clone(&shared))?;
    let base = StreamOptions {
        period_ms: a.period_ms,
        category: a.category,
        raw: a.raw,
        opt_out_of_ducking: a.duck_optout,
        ..StreamOptions::default()
    };
    let copts = StreamOptions {
        device: csel,
        ..base.clone()
    };
    let ropts = StreamOptions {
        device: rsel,
        ..base
    };
    let stop_all = |shared: &Shared, bridge: std::thread::JoinHandle<()>| {
        shared.stop.store(true, Ordering::Release);
        let _ = bridge.join();
    };
    let mut cap = match backend.open_capture(&copts, CaptureWiring { sink: Box::new(cp) }) {
        Ok(s) => s,
        Err(e) => {
            stop_all(&shared, bridge);
            return Err(format!("yakalama acilamadi: {e}"));
        }
    };
    let mut ren = match backend.open_render(
        &ropts,
        RenderWiring {
            source: Box::new(rc),
            wake: Arc::clone(&wake) as Arc<dyn WakeSignal>,
            wake_below_ms: (a.target_ms / 2).max(1),
            reference: None,
        },
    ) {
        Ok(s) => s,
        Err(e) => {
            let _ = cap.stop();
            stop_all(&shared, bridge);
            return Err(format!("render acilamadi: {e}"));
        }
    };
    shared.started.store(true, Ordering::Release);
    let stress_stop = Arc::new(AtomicBool::new(false));
    let stress = spawn_stress(a.stress_threads, &stress_stop);
    println!(
        "mode={:?} backend={:?} secs={} period_ms={} category={:?} raw={} duck_optout={} stress_threads={} capture_mmcss={:?} render_mmcss={:?} bridge_mmcss={}",
        a.mode,
        a.backend,
        a.secs,
        a.period_ms,
        a.category,
        a.raw,
        a.duck_optout,
        stress.len(),
        cap.metrics().mmcss(),
        ren.metrics().mmcss(),
        mmcss_str(shared.bridge_mmcss.load(Ordering::Relaxed))
    );
    let start = Instant::now();
    let warmup = Duration::from_millis(a.warmup_ms);
    let mut warm_drops: Option<(u64, u64)> = None;
    let mut next = start + Duration::from_secs(1);
    while start.elapsed() < Duration::from_secs(a.secs) {
        let wake_at = if warm_drops.is_none() {
            next.min(start + warmup)
        } else {
            next
        };
        std::thread::sleep(wake_at.saturating_duration_since(Instant::now()));
        if warm_drops.is_none() && start.elapsed() >= warmup {
            warm_drops = Some(shared.drops());
        }
        if Instant::now() < next {
            continue;
        }
        next += Duration::from_secs(1);
        let (ck, rk) = (cap.counters(), ren.counters());
        println!(
            "t={:>4}s cap[cb={} ovr={} disc={} miss={} to={}] ren[cb={} und={} miss={} to={}] ren_level_ms={:.1} stale={} ren_drop={} adj_ppm={} clicks={} lat_n={}",
            start.elapsed().as_secs(),
            ck.callbacks,
            ck.overrun_samples,
            ck.discontinuities,
            ck.deadline_misses,
            cap.metrics().event_timeouts(),
            rk.callbacks,
            rk.underruns,
            rk.deadline_misses,
            ren.metrics().event_timeouts(),
            shared.render_level.load(Ordering::Relaxed) as f64 * 1000.0
                / (f64::from(rf.sample_rate_hz) * f64::from(rf.channels)),
            shared.stale_dropped.load(Ordering::Relaxed),
            shared.render_dropped.load(Ordering::Relaxed),
            shared.adj_ppm.load(Ordering::Relaxed),
            shared.clicks.load(Ordering::Relaxed),
            shared.lat_count.load(Ordering::Relaxed),
        );
        if !cap.is_running() || !ren.is_running() {
            println!("UYARI: bir akis beklenmedik bicimde bitti");
            break;
        }
    }
    stress_stop.store(true, Ordering::Relaxed);
    for h in stress {
        let _ = h.join();
    }
    let (ck, rk) = (cap.counters(), ren.counters());
    let (ch, rh) = (cap.histogram(), ren.histogram());
    let (c_to, r_to) = (
        cap.metrics().event_timeouts(),
        ren.metrics().event_timeouts(),
    );
    let (c_err, r_err) = (cap.metrics().device_errors(), ren.metrics().device_errors());
    let ren_frames = ren.metrics().frames();
    let cap_frames = cap.metrics().frames();
    let cap_res = cap.stop();
    let ren_res = ren.stop();
    stop_all(&shared, bridge);

    println!("== summary");
    println!(
        "summary.config backend={:?} mode={:?} secs={} period_ms={} category={:?} raw={} duck_optout={} stress_threads={} target_ms={} capture_format={} render_format={}",
        a.backend,
        a.mode,
        start.elapsed().as_secs(),
        a.period_ms,
        a.category,
        a.raw,
        a.duck_optout,
        a.stress_threads,
        a.target_ms,
        fmt_str(&cf),
        fmt_str(&rf)
    );
    println!(
        "summary.capture callbacks={} frames={} overrun_samples={} discontinuities={} deadline_misses={} event_timeouts={} device_errors={} last_hr={:#010x} {} stop={:?}",
        ck.callbacks,
        cap_frames,
        ck.overrun_samples,
        ck.discontinuities,
        ck.deadline_misses,
        c_to,
        c_err.0,
        c_err.1,
        hist_str(&ch),
        cap_res
    );
    println!(
        "summary.render callbacks={} frames={} underruns={} deadline_misses={} event_timeouts={} device_errors={} last_hr={:#010x} {} stop={:?}",
        rk.callbacks,
        ren_frames,
        rk.underruns,
        rk.deadline_misses,
        r_to,
        r_err.0,
        r_err.1,
        hist_str(&rh),
        ren_res
    );
    let (stale, rdrop) = shared.drops();
    let (w_stale, w_rdrop) = warm_drops.unwrap_or((stale, rdrop));
    let (stale_after, rdrop_after) = (stale - w_stale.min(stale), rdrop - w_rdrop.min(rdrop));
    println!(
        "summary.bridge iterations={} written_samples={} bridge_mmcss={}",
        shared.iterations.load(Ordering::Relaxed),
        shared.bridge_written.load(Ordering::Relaxed),
        mmcss_str(shared.bridge_mmcss.load(Ordering::Relaxed))
    );
    println!(
        "summary.drops warmup_ms={} stale_dropped_samples={} render_dropped_samples={} after_warmup_stale={} after_warmup_render={}",
        a.warmup_ms, stale, rdrop, stale_after, rdrop_after
    );
    let mut paired = 0usize;
    if a.mode == Mode::Latency {
        let (lat, dev) = shared.latency_samples();
        paired = lat.len();
        let unc_ms = a.period_ms + a.poll_ms;
        println!(
            "summary.latency clicks={} paired={} unpaired_onsets={} roundtrip_ms(min/median/max)={} device_path_ms(min/median/max)={} uncertainty_ms=+-{}",
            shared.clicks.load(Ordering::Relaxed),
            paired,
            shared.onsets_unpaired.load(Ordering::Relaxed),
            triple_ms(&lat),
            triple_ms(&dev),
            unc_ms,
        );
        println!(
            "summary.latency_method roundtrip = klik blogunun render halkasina yazildigi an -> klik baslangicinin yakalama halkasina girdigi tahmini an (okuma ani - baslangictan sonra halkada biriken kare / hiz); device_path = roundtrip - klik yazildiginda render halkasinda onunde bekleyen ses (cihaz/motor tamponlari + DAC/ADC + kablo/akustik yol; sahte cihazda kablo + 1 periyot); belirsizlik +-(periyot + poll) ms; akustik yolda hoparlor-mikrofon mesafesi (~3 ms/m) dahildir"
        );
        if paired == 0 {
            println!(
                "UYARI: klik eslesmedi; --threshold-dbfs dusurun ya da --click-dbfs yukseltin (kulakligi cikarin)"
            );
        }
    }
    let v = Verdict {
        capture_callbacks: ck.callbacks,
        capture_frames: cap_frames,
        render_callbacks: rk.callbacks,
        render_frames: ren_frames,
        bridge_written: shared.bridge_written.load(Ordering::Relaxed),
        glitches: ck.overrun_samples
            + ck.discontinuities
            + rk.underruns
            + c_to
            + r_to
            + c_err.0
            + r_err.0,
        drops_after_warmup: stale_after + rdrop_after,
        streams_ok: cap_res.is_ok() && ren_res.is_ok(),
        latency_paired: (a.mode == Mode::Latency).then_some(paired),
    };
    let clean = v.clean();
    println!(
        "summary.result {}",
        if clean { "CLEAN" } else { "GLITCHES" }
    );
    Ok(if a.expect_clean && !clean {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

/// `CLEAN` hükmünün girdileri (bkz. modül belgesi).
#[derive(Debug, Clone, Copy)]
struct Verdict {
    capture_callbacks: u64,
    /// Yakalamadan gelen kare (cihaz gerçekten veri verdi mi).
    capture_frames: u64,
    render_callbacks: u64,
    render_frames: u64,
    /// Köprünün render halkasına yazdığı gerçek örnek (ön dolgu hariç).
    bridge_written: u64,
    /// underrun + overrun + discontinuity + olay zaman aşımı + cihaz hatası (iki akış).
    glitches: u64,
    drops_after_warmup: u64,
    streams_ok: bool,
    /// Latency kipinde eşleşmiş klik sayısı.
    latency_paired: Option<usize>,
}

impl Verdict {
    fn clean(&self) -> bool {
        self.capture_callbacks > 0
            && self.capture_frames > 0
            && self.render_callbacks > 0
            && self.render_frames > 0
            && self.bridge_written > 0
            && self.glitches == 0
            && self.drops_after_warmup == 0
            && self.streams_ok
            && self.latency_paired != Some(0)
    }
}

fn mmcss_str(v: u8) -> &'static str {
    match v {
        1 => "Registered",
        2 => "Failed",
        _ => "NotApplicable",
    }
}

fn triple_ms(sorted: &[u32]) -> String {
    let ms = |q: usize| sorted.get(q).map_or(f64::NAN, |x| f64::from(*x) / 1000.0);
    let n = sorted.len();
    format!(
        "{:.2}/{:.2}/{:.2}",
        ms(0),
        ms(n / 2),
        ms(n.saturating_sub(1))
    )
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(a)) => a,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("hata: {e}");
            return ExitCode::from(64);
        }
    };
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .try_init();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("hata: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_audio_io::fake::FakeTicker;

    fn args(v: &[&str]) -> Result<Option<Args>, String> {
        parse_args(v.iter().map(|s| (*s).to_string()))
    }

    #[test]
    fn args_validation() {
        assert!(args(&[]).unwrap().is_some());
        assert!(args(&["--secs", "0"]).is_err());
        assert!(args(&["--target-ms", "200"]).is_err());
        assert!(args(&["--target-ms", "199"]).is_ok());
        assert!(args(&["--secs", "1", "--warmup-ms", "1000"]).is_err());
        assert!(args(&["--click-dbfs", "-3"]).is_err());
        assert!(args(&["--bogus"]).is_err());
        assert!(args(&["--help"]).unwrap().is_none());
    }

    #[test]
    fn backend_choice_per_platform() {
        let pick = |v: &[&str]| args(v).unwrap().unwrap().backend;
        assert_eq!(pick(&["--backend", "coreaudio"]), BackendKind::CoreAudio);
        assert_eq!(pick(&["--backend", "wasapi"]), BackendKind::Wasapi);
        assert_eq!(pick(&["--backend", "fake"]), BackendKind::Fake);
        assert!(args(&["--backend", "alsa"]).is_err());
        let want = if cfg!(windows) {
            BackendKind::Wasapi
        } else if cfg!(target_os = "macos") {
            BackendKind::CoreAudio
        } else {
            BackendKind::Fake
        };
        assert_eq!(pick(&[]), want);
        // A backend of another platform is a clean error, not a panic.
        let foreign = if cfg!(target_os = "macos") {
            BackendKind::Wasapi
        } else {
            BackendKind::CoreAudio
        };
        let a = Args {
            backend: foreign,
            ..Args::default()
        };
        assert!(make_backend(&a).is_err());
    }

    fn verdict() -> Verdict {
        Verdict {
            capture_callbacks: 10,
            capture_frames: 4_800,
            render_callbacks: 10,
            render_frames: 4_800,
            bridge_written: 9_600,
            glitches: 0,
            drops_after_warmup: 0,
            streams_ok: true,
            latency_paired: None,
        }
    }

    #[test]
    fn verdict_rules() {
        assert!(verdict().clean());
        assert!(
            !Verdict {
                capture_callbacks: 0,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                capture_frames: 0,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                bridge_written: 0,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                render_callbacks: 0,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                render_frames: 0,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                glitches: 1,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                drops_after_warmup: 1,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                streams_ok: false,
                ..verdict()
            }
            .clean()
        );
        assert!(
            !Verdict {
                latency_paired: Some(0),
                ..verdict()
            }
            .clean()
        );
        assert!(
            Verdict {
                latency_paired: Some(3),
                ..verdict()
            }
            .clean()
        );
    }

    const PERIOD_MS: u32 = 10;
    const TARGET_MS: u32 = 20;

    /// Sahte arka uç + elle tempo + `Cable{cable_ms}`: köprü simülasyon saatiyle adımlanır
    /// (tık k → `now = k × periyot`). Dönüş: (roundtrip medyanı, device_path medyanı) ms.
    fn simulate_latency(cable_ms: u32) -> (f64, f64, usize) {
        let ticker = FakeTicker::new();
        let f = DeviceFormat {
            sample_rate_hz: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        };
        let mut backend = FakeBackend::new(FakeConfig {
            capture_format: f,
            render_format: f,
            period_ms: PERIOD_MS,
            signal: FakeSignal::Cable { delay_ms: cable_ms },
            pacing: FakePacing::Manual(ticker.clone()),
            ..FakeConfig::default()
        })
        .unwrap();
        let (cp, cc) = capture_ring(&f, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default()).unwrap();
        let (rp, rc) = render_ring(&f, DEFAULT_RENDER_RING_MS).unwrap();
        let shared = Arc::new(Shared::new());
        let cfg = BridgeCfg {
            mode: Mode::Latency,
            cf: f,
            rf: f,
            target_ms: TARGET_MS,
            gain: 1.0,
            poll: Duration::from_millis(1),
            click_interval_ms: 200,
            click_amp: db_to_lin(-30.0),
            threshold: db_to_lin(-45.0),
        };
        let mut bridge = Bridge::new(cfg, cc, rp, Arc::clone(&shared));
        let wake = Arc::new(ThreadWake::for_current_thread());
        let opts = StreamOptions::default();
        let mut cap = backend
            .open_capture_stream(&opts, CaptureWiring { sink: Box::new(cp) })
            .unwrap();
        let mut ren = backend
            .open_render_stream(
                &opts,
                RenderWiring {
                    source: Box::new(rc),
                    wake: wake as Arc<dyn WakeSignal>,
                    wake_below_ms: TARGET_MS / 2,
                    reference: None,
                },
            )
            .unwrap();
        let period_100ns = u64::from(PERIOD_MS) * 10_000;
        rt_section(|| bridge.step(0));
        for k in 1..=400u64 {
            ticker.tick(1);
            assert!(ticker.wait_idle(Duration::from_secs(10)));
            rt_section(|| bridge.step(k * period_100ns));
        }
        assert_eq!(ren.counters().underruns, 0);
        assert_eq!(cap.counters().overrun_samples, 0);
        cap.stop().unwrap();
        ren.stop().unwrap();
        let (lat, dev) = shared.latency_samples();
        assert!(lat.len() >= 15, "eslesen klik az: {}", lat.len());
        let med = |v: &[u32]| f64::from(v[v.len() / 2]) / 1000.0;
        // Tüm ölçümler medyandan en fazla bir periyot sapar (kararlı yöntem).
        for x in &lat {
            assert!(
                (f64::from(*x) / 1000.0 - med(&lat)).abs() <= f64::from(PERIOD_MS),
                "{lat:?}"
            );
        }
        (med(&lat), med(&dev), lat.len())
    }

    /// Loop kipi, elle tempo, +2000 ppm hızlı yakalama (10 s simülasyon): underrun ve atma
    /// yok, kayma denetimi render halkasını sınırlı tutar. (Ön dolgunun gerçek zamanlı
    /// başlangıç yarışını önlediği bu testte değil, gerçek zamanlı `--expect-clean`
    /// koşularında gözlenir; elle tempoda o yarış oluşmaz.)
    #[test]
    fn loop_mode_prerolls_and_bounds_drift() {
        let ticker = FakeTicker::new();
        let f = DeviceFormat {
            sample_rate_hz: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        };
        let mut backend = FakeBackend::new(FakeConfig {
            capture_format: f,
            render_format: f,
            period_ms: PERIOD_MS,
            capture_drift_ppm: 2_000,
            pacing: FakePacing::Manual(ticker.clone()),
            ..FakeConfig::default()
        })
        .unwrap();
        let (cp, cc) = capture_ring(&f, DEFAULT_CAPTURE_RING_MS, CapturePolicy::default()).unwrap();
        let (rp, rc) = render_ring(&f, DEFAULT_RENDER_RING_MS).unwrap();
        let shared = Arc::new(Shared::new());
        let cfg = BridgeCfg {
            mode: Mode::Loop,
            cf: f,
            rf: f,
            target_ms: TARGET_MS,
            gain: 1.0,
            poll: Duration::from_millis(1),
            click_interval_ms: 500,
            click_amp: 0.0,
            threshold: 1.0,
        };
        let mut bridge = Bridge::new(cfg, cc, rp, Arc::clone(&shared));
        let opts = StreamOptions::default();
        let mut cap = backend
            .open_capture_stream(&opts, CaptureWiring { sink: Box::new(cp) })
            .unwrap();
        let mut ren = backend
            .open_render_stream(
                &opts,
                RenderWiring {
                    source: Box::new(rc),
                    wake: Arc::new(ThreadWake::for_current_thread()) as Arc<dyn WakeSignal>,
                    wake_below_ms: TARGET_MS / 2,
                    reference: None,
                },
            )
            .unwrap();
        // İlk tıkta yalnız yakalama veri üretir; köprü ön dolguyla render'ı hazırlar.
        for k in 1..=1_000u64 {
            ticker.tick(1);
            assert!(ticker.wait_idle(Duration::from_secs(10)));
            rt_section(|| bridge.step(k * 100_000));
        }
        let level_ms = shared.render_level.load(Ordering::Relaxed) as f64 * 1000.0 / 96_000.0;
        assert_eq!(ren.counters().underruns, 0);
        assert_eq!(shared.drops(), (0, 0));
        assert!(level_ms < 40.0, "render halkasi {level_ms} ms");
        assert!(ren.metrics().frames() > 0);
        cap.stop().unwrap();
        ren.stop().unwrap();
    }

    /// O3: gecikme ölçümü, bilinen 30 ms kabloyla: roundtrip ≈ kablo + render halkası hedefi,
    /// device_path ≈ kablo + 1 periyot (sahte render cihazının periyot tamponu) ± 1 periyot;
    /// kablo 60 ms yapılınca iki değer de 30 ms (± 1 periyot) artar.
    #[test]
    fn latency_measurement_tracks_fake_cable() {
        let p = f64::from(PERIOD_MS);
        let (rt30, dp30, n30) = simulate_latency(30);
        println!("cable=30: roundtrip={rt30} device_path={dp30} n={n30}");
        assert!(
            (rt30 - (30.0 + f64::from(TARGET_MS))).abs() <= p,
            "roundtrip {rt30}"
        );
        // device_path cihazın çektiği ama henüz çalmadığı bir periyodu (render tamponu) içerir.
        assert!((dp30 - (30.0 + p)).abs() <= p, "device_path {dp30}");
        let (rt60, dp60, n60) = simulate_latency(60);
        println!("cable=60: roundtrip={rt60} device_path={dp60} n={n60}");
        assert!(
            (rt60 - rt30 - 30.0).abs() <= p,
            "duyarlilik {rt30} -> {rt60}"
        );
        assert!(
            (dp60 - dp30 - 30.0).abs() <= p,
            "duyarlilik {dp30} -> {dp60}"
        );
    }
}
