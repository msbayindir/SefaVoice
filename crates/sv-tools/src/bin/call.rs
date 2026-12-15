//! Yerel QUIC görüşme aracı (`--local` / `--listen` / `--connect`). Sahibi: T005.
//!
//! Gerçek pipeline (`sv_engine::pipeline`) + gerçek QUIC (`sv_net`) ile uçtan uca ses:
//!
//! ```text
//! call --local --secs 60                 # tek süreç: mikrofon → A → QUIC → B → kulaklık
//! call --local --latency --secs 20       # + klik ile ağızdan-kulağa ölçüm (akustik/kablo dönüşü)
//! call --local --backend fake --latency  # sahte cihaz + 30 ms sahte kablo (araç sınaması)
//! call --local --backend coreaudio      # macOS: CoreAudio (cihazın kendi hızı; T015-A)
//! call --listen --secs 600               # davet üretir (stdout), bağlantıyı bekler
//! call --connect 127.0.0.1:PORT          # daveti stdin'den okur, bağlanır
//! call --local --ns light                # gönderen tarafta gürültü azaltma zinciri (T008)
//! call --local --adapt --loss 0.1        # uyarlamalı jitter + bitrate/FEC (T009; varsayılan kapalı)
//! ```
//! Ayrıntılar: `call --help`. Çıktının sonundaki `summary` satırları PERFORMANCE.md'ye
//! girilecek biçimdedir (donanım/Windows sürümü/cihaz elle eklenir).
//!
//! Gizlilik: davet kodu yalnız `--listen`'da **stdout'a** (kopyalamak için) basılır, hiçbir
//! log düzeyine yazılmaz; `--connect` daveti stdin'den okur (komut satırında/süreç listesinde
//! görünmez). Adresler loglanmaz (yalnız port). Ses kaydedilmez. Üçüncü taraf log hedefleri
//! en çok DEBUG (`sv_engine::logging`).
//!
//! Gerçek zamanlı kurallar: pipeline ve cihaz thread'lerinin gövdeleri debug'da
//! `assert_no_alloc` içinde çalışır (bu ikili `AllocDisabler` kullanır).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::{AudioFrame, AudioStreamCounters, Direction};
use sv_core::net::CloseCode;
use sv_core::net::control::{Candidate, CandidateList};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{PathStats, Transport};
use sv_core::pipeline::{NsMode, PipelineCommand, StageStatus, TxChain, TxContext, TxStage};
use sv_dsp::chain::{DspConfig, DspControl, populate_tx_chain};
use sv_engine::adapt::{AdaptSettings, EncoderAdapter, sanitize_report};
use sv_engine::controller::{
    Controller, build_receiver_report, busy_retry_delay, describe_net_error,
};
use sv_engine::pipeline::{DeviceBackend, Pipeline, PipelineConfig, PipelineSnapshot};
use sv_net::error::NetError;
use sv_net::identity::Identity;
use sv_net::impair::{ImpairConfig, ImpairedTransport};
use sv_net::invite::InviteCode;
use sv_net::transport::{EndpointOptions, QuicTransport, SvEndpoint};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const HELP: &str = "\
call — SefaVoice yerel gorusme araci (T005)

UYARI: Yalniz gelistirici araci; urun yolu degildir. --listen/--connect SAS onayi
ICERMEZ (oturum katmani T006): karsi tarafin kimligi kullaniciya dogrulatilmaz.
Gercek gorusme icin kullanmayin.

KULLANIM: call (--local | --listen | --connect ADRES) [SECENEKLER]

  --local                    tek surec: A (mikrofon) -> QUIC loopback -> B (kulaklik)
  --listen                   davet uret (stdout), baglantiyi bekle; kendi cihazlarinla konus
  --connect ADRES            daveti stdin'den oku, ADRES:PORT'a baglan
  --bind ADRES               --listen yerel adresi (varsayilan 127.0.0.1:0; yalniz loopback
                             disi bir adres verirseniz ag disina acilir)
  --backend wasapi|coreaudio|fake   arka uc (varsayilan: Windows'ta wasapi, macOS'ta
                             coreaudio, digerlerinde fake)
  --secs N                   sure, 1..=86400 (varsayilan 10)
  --profile quality|resilient   codec profili (varsayilan quality)
  --loss P                   --local: B alimina bagimsiz kayip olasiligi 0..0.5
  --jitter-ms N              --local: B alimina 0..N ms ek gecikme
  --latency                  --local: klik ile agizdan-kulaga olcum (B'nin cikisi A'nin
                             girisine akustik ya da kabloyla donmeli; fake'te 30 ms kablo)
  --click-interval-ms N      klik araligi (varsayilan 500)
  --threshold X              klik algilama esigi, dogrusal 0..1 (varsayilan 0.1)
  --ns none|raw|light|strong gonderen taraf DSP zinciri (T008). none (varsayilan) = zincir
                             yok, T005 davranisi; raw = zincir Ham kipte (motorlar calisir,
                             cikis gecikmeli ham ses); light = HPF+NS(sonora)+AGC2+limiter
                             (uygulama varsayilani); strong = Guclu kip (NS VeryHigh + konusma
                             algilayici gudumlu kapi)+AGC2+limiter; strong gonderen yola
                             ~10 ms ek gecikme ekler (480 ornek ileri bakis).
                             Ozet satiri: noise_suppressor_sent=true = gurultu azaltma
                             asamasi kuruldu ve zincir pipeline'a gonderildi; calistigini
                             kanitlamaz.
                             Ozet satirlari: max_at_frame/max_at_ms = en uzun karenin
                             goruldugu yoklama araligi (normalde ~100 ms; en uzun kare
                             1 s'lik isinmadaysa aralik isinmanin tamamidir, ornegin
                             0..50 / 0..1001); slow_ge_4096us /
                             slow_ge_8192us = o sureyi asan kare sayisi (5 ms ustu ikisinin
                             arasindadir; histogram kovalari 2'nin kuvvetidir).
                             Esanlamlilar: ham = raw, hafif = light, guclu = strong
  --adapt                    uyarlama acik (T009): uyarlamali jitter + bitrate/FEC
                             uyarlayicisi (uygulama varsayilani). Yoksa kapali: sabit
                             jitter hedefi, encoder sabit (T005 davranisi)
  --expect-clean             CLEAN degilse cikis kodu 2
  --verbose                  sv_* loglari DEBUG
  --diag-third-party         YALNIZ GELISTIRICI: ucuncu taraf kutuphane loglarini (quinn,
                             rustls...) en cok DEBUG acar. Bu loglar IP adresi
                             sizdirabilir; paylasmayin. quinn_udp her zaman kapali kalir.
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

    /// Gerçek ses cihazı mı (yakalama ve render aynı arka uçtan).
    const fn is_real(self) -> bool {
        matches!(self, Self::Wasapi | Self::CoreAudio)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Local,
    Listen,
    Connect(SocketAddr),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Args {
    mode: Mode,
    bind: SocketAddr,
    backend: BackendKind,
    secs: u64,
    resilient: bool,
    loss: f64,
    jitter_ms: u64,
    latency: bool,
    click_interval_ms: u32,
    threshold: f32,
    expect_clean: bool,
    /// Gönderen taraf DSP zinciri (`--ns raw|light`): zincirin kipi; `None` = zincir yok
    /// (`--ns none`, varsayılan, T005 davranışı).
    ns: Option<NsMode>,
    /// Uyarlama (`--adapt`, T009): varsayılan kapalı (T005 davranışı).
    adapt: bool,
    verbose: bool,
    diag_third_party: bool,
}

fn loopback_any() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

impl Default for Args {
    fn default() -> Self {
        Self {
            mode: Mode::Local,
            bind: loopback_any(),
            backend: BackendKind::platform_default(),
            secs: 10,
            resilient: false,
            loss: 0.0,
            jitter_ms: 0,
            latency: false,
            click_interval_ms: 500,
            threshold: 0.1,
            expect_clean: false,
            ns: None,
            adapt: false,
            verbose: false,
            diag_third_party: false,
        }
    }
}

fn parse_args(it: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut mode_set = false;
    let mut it = it.peekable();
    fn val(it: &mut impl Iterator<Item = String>, name: &str) -> Result<String, String> {
        it.next().ok_or_else(|| format!("{name} deger ister"))
    }
    fn num<T: core::str::FromStr>(s: &str, name: &str) -> Result<T, String> {
        s.parse().map_err(|_| format!("{name}: gecersiz sayi"))
    }
    let mut set_mode = |m: Mode, a: &mut Args| -> Result<(), String> {
        if mode_set {
            return Err("--local/--listen/--connect yalniz biri".into());
        }
        mode_set = true;
        a.mode = m;
        Ok(())
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--local" => set_mode(Mode::Local, &mut a)?,
            "--listen" => set_mode(Mode::Listen, &mut a)?,
            "--connect" => {
                let v = val(&mut it, "--connect")?;
                let addr: SocketAddr = v.parse().map_err(|_| "--connect: ADRES:PORT bekleniyor")?;
                set_mode(Mode::Connect(addr), &mut a)?;
            }
            "--bind" => {
                a.bind = val(&mut it, "--bind")?
                    .parse()
                    .map_err(|_| "--bind: ADRES:PORT bekleniyor")?;
            }
            "--backend" => {
                a.backend = match val(&mut it, "--backend")?.as_str() {
                    "wasapi" => BackendKind::Wasapi,
                    "coreaudio" => BackendKind::CoreAudio,
                    "fake" => BackendKind::Fake,
                    _ => return Err("--backend: wasapi|coreaudio|fake".into()),
                }
            }
            "--secs" => a.secs = num(&val(&mut it, "--secs")?, "--secs")?,
            "--profile" => {
                a.resilient = match val(&mut it, "--profile")?.as_str() {
                    "quality" => false,
                    "resilient" => true,
                    _ => return Err("--profile: quality|resilient".into()),
                }
            }
            "--loss" => a.loss = num(&val(&mut it, "--loss")?, "--loss")?,
            "--jitter-ms" => a.jitter_ms = num(&val(&mut it, "--jitter-ms")?, "--jitter-ms")?,
            "--latency" => a.latency = true,
            "--click-interval-ms" => {
                a.click_interval_ms =
                    num(&val(&mut it, "--click-interval-ms")?, "--click-interval-ms")?;
            }
            "--threshold" => a.threshold = num(&val(&mut it, "--threshold")?, "--threshold")?,
            "--expect-clean" => a.expect_clean = true,
            "--adapt" => a.adapt = true,
            "--ns" => {
                a.ns = match val(&mut it, "--ns")?.as_str() {
                    "none" => None,
                    "raw" | "ham" => Some(NsMode::Raw),
                    "light" | "hafif" => Some(NsMode::Light),
                    "strong" | "guclu" => Some(NsMode::Strong),
                    _ => return Err("--ns: none|raw|light|strong".into()),
                }
            }
            "--verbose" => a.verbose = true,
            "--diag-third-party" => a.diag_third_party = true,
            other => return Err(format!("bilinmeyen secenek: {other}")),
        }
    }
    if !(1..=86_400).contains(&a.secs) {
        return Err("--secs 1..=86400".into());
    }
    if !(0.0..=0.5).contains(&a.loss) || a.jitter_ms > 500 {
        return Err("--loss 0..0.5, --jitter-ms 0..500".into());
    }
    if !(100..=5_000).contains(&a.click_interval_ms) || !(0.001..=1.0).contains(&a.threshold) {
        return Err("--click-interval-ms 100..5000, --threshold 0.001..1".into());
    }
    if (a.latency || a.loss > 0.0 || a.jitter_ms > 0) && a.mode != Mode::Local {
        return Err("--latency/--loss/--jitter-ms yalniz --local ile".into());
    }
    Ok(Some(a))
}

// ---------------------------------------------------------------------------
// Arka uç
// ---------------------------------------------------------------------------

/// `--ns` kipinin insan okuyacağı adı (özet satırı için).
fn ns_label(ns: Option<NsMode>) -> &'static str {
    match ns {
        None => "none (zincir yok)",
        Some(NsMode::Raw) => "raw (zincir Ham kipte: motorlar calisir, cikis gecikmeli ham ses)",
        Some(NsMode::Light | NsMode::High) => "light (sonora HPF+NS+AGC2+limiter)",
        Some(NsMode::Strong) => "strong (Guclu: sonora NS VeryHigh + VAD kapisi, AGC2, limiter)",
    }
}

/// `--ns` kipinin kısa adı (`summary.a.ns mode=`).
const fn ns_short(ns: Option<NsMode>) -> &'static str {
    match ns {
        None => "none",
        Some(NsMode::Raw) => "raw",
        Some(NsMode::Light | NsMode::High) => "light",
        Some(NsMode::Strong) => "strong",
    }
}

fn fake_backend(signal: FakeSignal) -> Result<Box<dyn DeviceBackend>, String> {
    FakeBackend::new(FakeConfig {
        signal,
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .map(|b| Box::new(b) as Box<dyn DeviceBackend>)
    .map_err(|e| format!("sahte arka uc: {e}"))
}

fn device_backend(
    kind: BackendKind,
    fake_signal: FakeSignal,
) -> Result<Box<dyn DeviceBackend>, String> {
    match kind {
        BackendKind::Wasapi => {
            #[cfg(windows)]
            {
                let _ = fake_signal;
                Ok(Box::new(
                    sv_audio_io::wasapi_backend::WasapiBackend::default(),
                ))
            }
            #[cfg(not(windows))]
            {
                let _ = fake_signal;
                Err("wasapi arka ucu yalniz Windows'ta; --backend fake kullanin".into())
            }
        }
        BackendKind::CoreAudio => {
            let _ = fake_signal;
            #[cfg(target_os = "macos")]
            {
                Ok(Box::new(sv_audio_io::cpal_backend::CpalBackend::default()))
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err("coreaudio arka ucu yalniz macOS'ta; --backend fake kullanin".into())
            }
        }
        BackendKind::Fake => fake_backend(fake_signal),
    }
}

/// Uç nokta seçenekleri: TX kuyruğu politikasının **tek kaynağı** (pipeline aynı değeri
/// buradan alır; N11).
fn endpoint_options() -> EndpointOptions {
    EndpointOptions::default()
}

fn pipeline_config(a: &Args) -> PipelineConfig {
    PipelineConfig {
        encoder: if a.resilient {
            sv_codec::profile::resilient(10, 32_000)
        } else {
            sv_codec::profile::quality()
        },
        ..PipelineConfig::default()
    }
    .for_transport(&endpoint_options())
}

// ---------------------------------------------------------------------------
// Klik gecikme sondası (TX aşaması; RT güvenli)
// ---------------------------------------------------------------------------

/// Ölçüm kaydı (kilitsiz, sabit boyutlu).
#[derive(Debug)]
struct LatencyLog {
    values_us: [AtomicU32; 256],
    count: AtomicU32,
    clicks: AtomicU64,
}

impl LatencyLog {
    fn new() -> Self {
        Self {
            values_us: core::array::from_fn(|_| AtomicU32::new(0)),
            count: AtomicU32::new(0),
            clicks: AtomicU64::new(0),
        }
    }

    fn record(&self, us: u32) {
        let i = self.count.load(Ordering::Relaxed);
        if let Some(slot) = self.values_us.get(i as usize) {
            slot.store(us, Ordering::Relaxed);
            self.count.store(i + 1, Ordering::Release);
        }
    }

    fn sorted(&self) -> Vec<u32> {
        let n = self.count.load(Ordering::Acquire) as usize;
        let mut v: Vec<u32> = self
            .values_us
            .iter()
            .take(n)
            .map(|a| a.load(Ordering::Relaxed))
            .collect();
        v.sort_unstable();
        v
    }
}

/// A'nın TX zincirinde: her `period` örnekte giden sese 1 ms'lik klik ekler ve **eklemeden
/// önceki** yakalama girdisinde dönen kliki arar. Ölçülen süre = TX + ağ + RX + render
/// cihazı + akustik/kablo + yakalama cihazı ≈ ağızdan-kulağa (yakalama yolu bir kez sayılır).
struct ClickProbe {
    period: u64,
    pos: u64,
    last_click: Option<u64>,
    armed: bool,
    threshold: f32,
    log: Arc<LatencyLog>,
}

const CLICK_LEN: u64 = 48;
/// Klikten sonra bu kadar örnek içindeki algılama yok sayılır (zincir/çapraz konuşma).
const MIN_LATENCY_SAMPLES: u64 = 480;

impl TxStage for ClickProbe {
    fn name(&self) -> &'static str {
        "click-probe"
    }

    fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        for s in block.as_mut_slice() {
            let p = self.pos;
            if let Some(c) = self.last_click {
                let age = p - c;
                if self.armed && age >= MIN_LATENCY_SAMPLES && s.abs() >= self.threshold {
                    let us =
                        u32::try_from(age.saturating_mul(1_000_000) / 48_000).unwrap_or(u32::MAX);
                    self.log.record(us);
                    self.armed = false;
                } else if self.armed && age + CLICK_LEN >= self.period {
                    self.armed = false;
                }
            }
            if p.is_multiple_of(self.period) {
                self.last_click = Some(p);
                self.armed = true;
                self.log.clicks.fetch_add(1, Ordering::Relaxed);
            }
            // Giden ses yalnız kliklerdir: yakalanan dönüş yeniden gönderilmez (aksi hâlde
            // döngü kazancı ~1 olan kablo/akustik yolda yankılar dolaşır ve ölçümü bozar).
            *s = match self.last_click {
                Some(c) if p - c < CLICK_LEN => {
                    if (p - c) % 8 < 4 {
                        0.5
                    } else {
                        -0.5
                    }
                }
                _ => 0.0,
            };
            self.pos = p + 1;
        }
        StageStatus::Processed
    }
}

// ---------------------------------------------------------------------------
// Bağlantı
// ---------------------------------------------------------------------------

struct LocalPair {
    _a: SvEndpoint,
    _b: SvEndpoint,
    ta: QuicTransport,
    tb: QuicTransport,
}

async fn local_pair() -> Result<LocalPair, NetError> {
    let a = SvEndpoint::bind(loopback_any(), Identity::generate()?, endpoint_options())?;
    let b = SvEndpoint::bind(loopback_any(), Identity::generate()?, endpoint_options())?;
    a.set_pinned_peer(Some(b.public_key()));
    b.set_pinned_peer(Some(a.public_key()));
    b.set_listening(true);
    let addr = b.local_addr()?;
    let (ta, acc) = tokio::join!(a.dial_pinned(addr, b.public_key()), async {
        tokio::time::timeout(Duration::from_secs(10), b.accept()).await
    });
    let ta = ta?;
    let tb = acc.map_err(|_| NetError::Timeout)??.transport;
    ta.set_media_enabled(true);
    tb.set_media_enabled(true);
    Ok(LocalPair {
        _a: a,
        _b: b,
        ta,
        tb,
    })
}

// ---------------------------------------------------------------------------
// Özet
// ---------------------------------------------------------------------------

/// `clean`: kesinti/taşma/yeniden başlatma/hata yok. Deadline aşımları ayrı tutulur
/// (optimize edilmemiş debug derlemede RX turu 10 ms'ye yaklaşabilir); `CLEAN` ikisini de ister.
#[derive(Debug, Default)]
struct Totals {
    clean: bool,
    deadline_misses: u64,
    lines: Vec<String>,
}

impl Totals {
    fn new() -> Self {
        Self {
            clean: true,
            ..Self::default()
        }
    }

    fn is_clean(&self) -> bool {
        self.clean && self.deadline_misses == 0
    }
}

/// Histogramdan, süresi en az `lower_us` olan kare sayısı. Kova `i` (0 < i < 15)
/// `[64·2^(i-1), 64·2^i)` µs olduğundan yalnız kova alt sınırları (…4096, 8192…) kesin sayılır;
/// "5 ms üstü" sayısı `slow_ge_8192us` ile `slow_ge_4096us` arasındadır.
fn frames_at_least(h: &sv_core::metrics::HistogramSnapshot, lower_us: u32) -> u64 {
    (1..sv_core::metrics::HISTOGRAM_BUCKETS)
        .filter(|&i| {
            sv_core::metrics::bucket_upper_bound_us(i - 1).is_some_and(|lo| lo >= lower_us)
        })
        .fold(0u64, |a, i| a.saturating_add(h.buckets[i]))
}

/// En uzun kare süresinin (histogram `max_us`) hangi aralıkta görüldüğü: araç, görüşme döngüsünde
/// ~100 ms'de bir anlık görüntü alır; `max_us` arttığında o aralığın kare sayısı ve geçen süresi
/// kaydedilir. Sıcak yolda hiçbir şey değişmez (yalnız mevcut atomik sayaçlar okunur); çözünürlük
/// bir yoklama aralığıdır (~100 ms ≈ 5 kare). İstisna: ilk aralık 1 s'lik ısınmanın tamamıdır
/// (ilk gözlem ısınma bitince yapılır); en uzun kare ısınmadaysa aralık `0..~50` kare /
/// `0..~1000` ms çıkar, yani o durumda konum yalnız "ısınma sırasında" diye bilinir.
#[derive(Debug, Clone, Copy, Default)]
struct PeakWindow {
    max_us: u64,
    from_frame: u64,
    to_frame: u64,
    from_ms: u64,
    to_ms: u64,
    last_frame: u64,
    last_ms: u64,
}

impl PeakWindow {
    fn observe(&mut self, max_us: u64, frames: u64, elapsed_ms: u64) {
        if max_us > self.max_us {
            self.max_us = max_us;
            self.from_frame = self.last_frame;
            self.to_frame = frames;
            self.from_ms = self.last_ms;
            self.to_ms = elapsed_ms;
        }
        self.last_frame = frames;
        self.last_ms = elapsed_ms;
    }

    fn field(w: Option<&Self>) -> String {
        w.map_or_else(
            || " max_at_frame=- max_at_ms=-".to_string(),
            |w| {
                format!(
                    " max_at_frame={}..{} max_at_ms={}..{}",
                    w.from_frame, w.to_frame, w.from_ms, w.to_ms
                )
            },
        )
    }
}

/// Bir uç için tx/rx tepe aralıkları.
#[derive(Debug, Clone, Copy, Default)]
struct PeakTracker {
    tx: PeakWindow,
    rx: PeakWindow,
}

impl PeakTracker {
    fn observe(&mut self, s: &PipelineSnapshot, elapsed_ms: u64) {
        self.tx.observe(s.tx_hist.max_us, s.tx_frames, elapsed_ms);
        self.rx.observe(s.rx_hist.max_us, s.rx_frames, elapsed_ms);
    }
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn summarize(
    tag: &str,
    s: &PipelineSnapshot,
    cap: Option<AudioStreamCounters>,
    ren: Option<AudioStreamCounters>,
    peaks: Option<&PeakTracker>,
    out: &mut Totals,
) {
    let cap = cap.unwrap_or_default();
    let ren = ren.unwrap_or_default();
    let p = |h: &sv_core::metrics::HistogramSnapshot, q: u16| {
        h.percentile_upper_bound_us(q)
            .map_or_else(|| "-".to_string(), |v| v.to_string())
    };
    let slow = |h: &sv_core::metrics::HistogramSnapshot| {
        format!(
            " slow_ge_4096us={} slow_ge_8192us={}",
            frames_at_least(h, 4_096),
            frames_at_least(h, 8_192)
        )
    };
    out.lines.push(format!(
        "summary.{tag}.tx frames={} silence={} queue_full={} stale_samples={} skipped={} \
         deadline_miss={} p50_us<={} p99_us<={} max_us={} restarts={}{}{}",
        s.tx_frames,
        s.tx_silence_packets,
        s.tx_dropped_queue_full,
        s.capture_stale_samples,
        s.tx_skipped_frames,
        s.tx_hist.deadline_misses,
        p(&s.tx_hist, 500),
        p(&s.tx_hist, 990),
        s.tx_hist.max_us,
        s.tx_restarts,
        PeakWindow::field(peaks.map(|t| &t.tx)),
        slow(&s.tx_hist)
    ));
    out.lines.push(format!(
        "summary.{tag}.rx frames={} played={} concealed={} fec={} late={} overflow={} \
         rebuffers={} jitter_target_ms={} depth_ms={} drift_ppm={:.0} deadline_miss={} \
         p50_us<={} p99_us<={} max_us={} restarts={} render_wakes={} liveness_timeouts={}{}{}",
        s.rx_frames,
        s.rx_played,
        s.rx_concealed,
        s.rx_fec_recovered,
        s.rx_late,
        s.rx_overflow_dropped,
        s.rx_rebuffers,
        s.jitter_target_ms,
        s.jitter_depth_ms,
        s.drift_ppm,
        s.rx_hist.deadline_misses,
        p(&s.rx_hist, 500),
        p(&s.rx_hist, 990),
        s.rx_hist.max_us,
        s.rx_restarts,
        s.rx_wakeups,
        s.rx_timeouts,
        PeakWindow::field(peaks.map(|t| &t.rx)),
        slow(&s.rx_hist)
    ));
    out.lines.push(format!(
        "summary.{tag}.devices capture_callbacks={} capture_overrun_samples={} \
         capture_discontinuities={} render_callbacks={} render_underruns={} mmcss_tx={:?} mmcss_rx={:?}",
        cap.callbacks,
        cap.overrun_samples,
        cap.discontinuities,
        ren.callbacks,
        ren.underruns,
        s.tx_mmcss,
        s.rx_mmcss
    ));
    out.deadline_misses += s.tx_hist.deadline_misses + s.rx_hist.deadline_misses;
    let dirty = u64::from(s.tx_restarts + s.rx_restarts)
        + s.tx_encode_errors
        + s.rx_decode_errors
        + cap.overrun_samples
        + cap.discontinuities
        + ren.underruns
        + s.tx_dropped_queue_full;
    if dirty > 0 {
        out.clean = false;
    }
}

fn wire_line(
    tag: &str,
    p0: &PathStats,
    p1: &PathStats,
    s0: &PipelineSnapshot,
    s1: &PipelineSnapshot,
    secs: f64,
) -> String {
    let udp = p1.udp_tx_bytes.saturating_sub(p0.udp_tx_bytes) as f64 * 8.0 / secs;
    let payload = s1.tx_payload_bytes.saturating_sub(s0.tx_payload_bytes) as f64 * 8.0 / secs;
    let frames = s1.tx_frames.saturating_sub(s0.tx_frames) as f64 / secs;
    format!(
        "summary.{tag}.wire opus_kbps={:.1} udp_payload_kbps={:.1} est_ipv4_kbps={:.1} pps={:.1} rtt_us={} lost_packets={}",
        payload / 1e3,
        udp / 1e3,
        (payload + frames * 64.0 * 8.0) / 1e3,
        frames,
        p1.rtt_us,
        p1.lost_packets.saturating_sub(p0.lost_packets)
    )
}

fn latency_lines(log: &LatencyLog, out: &mut Totals) {
    let v = log.sorted();
    let clicks = log.clicks.load(Ordering::Relaxed);
    if v.is_empty() {
        out.lines
            .push(format!("summary.latency clicks={clicks} matched=0"));
        out.clean = false;
        return;
    }
    let pct = |q: usize| v[(v.len() - 1) * q / 100];
    out.lines.push(format!(
        "summary.latency clicks={clicks} matched={} min_ms={:.1} p50_ms={:.1} p95_ms={:.1} max_ms={:.1} \
         (yontem: klik A girisine eklenir, B cikisindan A girisine akustik/kablo donusuyle algilanir)",
        v.len(),
        f64::from(v[0]) / 1e3,
        f64::from(pct(50)) / 1e3,
        f64::from(pct(95)) / 1e3,
        f64::from(v[v.len() - 1]) / 1e3
    ));
}

// ---------------------------------------------------------------------------
// Kipler
// ---------------------------------------------------------------------------

async fn run_local(a: &Args) -> Result<Totals, String> {
    let pair = local_pair()
        .await
        .map_err(|e| describe_net_error(&e).to_string())?;
    let mut ta = pair.ta;
    let rx_impair = ImpairConfig {
        seed: 1,
        loss: a.loss,
        jitter: Duration::from_millis(a.jitter_ms),
        ..ImpairConfig::default()
    };
    let mut tb = ImpairedTransport::new(pair.tb, ImpairConfig::default(), rx_impair);

    // A: gerçek (ya da sahte) yakalama + sessiz sahte render; B: sessiz sahte yakalama +
    // gerçek (ya da sahte) render. `--backend fake --latency`: aynı sahte arka uç A'nın
    // yakalaması ve B'nin render'ı arasında 30 ms kablo kurar.
    let shared_fake = a.backend == BackendKind::Fake && a.latency;
    let mut dev = if shared_fake {
        fake_backend(FakeSignal::Cable { delay_ms: 30 })?
    } else {
        device_backend(
            a.backend,
            FakeSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.2,
            },
        )?
    };
    let mut dev_b = if shared_fake || a.backend.is_real() {
        None
    } else {
        Some(fake_backend(FakeSignal::Silence)?)
    };
    let mut null_a = fake_backend(FakeSignal::Silence)?;
    let mut null_b = fake_backend(FakeSignal::Silence)?;
    let cfg = pipeline_config(a);
    cfg.check_transport(&endpoint_options())
        .map_err(|e| format!("pipeline: {e}"))?;

    let ca = ta.take_datagram_channels().ok_or("A kanallari")?;
    let cb = tb.take_datagram_channels().ok_or("B kanallari")?;
    let mut pa = Pipeline::start_split(
        &mut *dev,
        &mut *null_a,
        ca,
        ta.tx_wake_signal(),
        cfg.clone(),
    )
    .map_err(|e| format!("A pipeline: {e}"))?;
    let render_b: &mut dyn DeviceBackend = match dev_b.as_mut() {
        Some(b) => &mut **b,
        None => &mut *dev,
    };
    let mut pb =
        Pipeline::start_split(&mut *null_b, render_b, cb, tb.inner().tx_wake_signal(), cfg)
            .map_err(|e| format!("B pipeline: {e}"))?;

    let log = Arc::new(LatencyLog::new());
    // A'nın gönderen zincirinde gürültü azaltma aşaması kuruldu ve zincir pipeline'a gönderildi
    // mi (araç tarafı bilgi; `summary.a.ns` satırı ve testler için).
    let mut ns_sent = false;
    if a.latency || a.ns.is_some() {
        let mut chain = TxChain::new();
        if a.latency {
            let probe = ClickProbe {
                period: u64::from(a.click_interval_ms) * 48,
                pos: 0,
                last_click: None,
                armed: false,
                threshold: a.threshold,
                log: Arc::clone(&log),
            };
            if chain.pre_ns.push(Box::new(probe)).is_err() {
                return Err("klik sondasi kurulamadi".into());
            }
        }
        // Klik sondası (varsa) zincirin başında: ölçülen gecikme DSP gecikmesini de içerir.
        if let Some(mode) = a.ns {
            populate_tx_chain(&mut chain, &DspConfig::default(), &DspControl::new(mode))
                .map_err(|e| format!("dsp zinciri: {e}"))?;
        }
        let has_ns = chain.noise_suppressor.is_some();
        if pa
            .send(PipelineCommand::ReplaceTxChain(Box::new(chain)))
            .is_err()
        {
            return Err("gonderen zinciri kurulamadi".into());
        }
        ns_sent = has_ns;
    }
    eprintln!("call: gurultu azaltma (A gonderen): {}", ns_label(a.ns));

    let mut ctl_a = Controller::new();
    ctl_a.attach(pa).map_err(|e| e.to_string())?;
    // `--adapt` (T009): A'nın encoder'ı B'nin alıcı raporu + A'nın QUIC yol istatistiğiyle
    // uyarlanır; B'nin (çalan taraf) jitter politikası uyarlamalı olur.
    let mut adapter = if a.adapt {
        let settings = AdaptSettings::default();
        ctl_a
            .set_jitter_policy_factory(settings.jitter_policy_factory())
            .map_err(|e| format!("jitter politikasi: {e}"))?;
        if pb
            .send(PipelineCommand::ReplaceJitterPolicy(
                settings.build_jitter_policy(),
            ))
            .is_err()
        {
            return Err("B jitter politikasi kurulamadi".into());
        }
        settings.encoder_adapter()
    } else {
        None
    };
    eprintln!(
        "call: uyarlama: {}",
        if adapter.is_some() { "acik" } else { "kapali" }
    );
    // B'nin alıcı raporu (yalnız `--adapt`): B'nin denetleyicisi yok; rapor buradan kurulur.
    let mut b_report: Option<(Instant, PipelineSnapshot)> = None;
    let mut b_report_seq = 0u16;
    // A'nın uyarlayıcısının karar turlarında gördüğü kayıplı (≥ %10) rapor sayısı (yalnız araç
    // ölçümü; `summary.a.adapt lossy_reports=`). Sayım karar turundan hemen önce, A'nın son
    // aldığı rapora bakılarak yapılır: değişmeyen rapor yeniden sayılmaz.
    let mut lossy = LossyReportCounter::default();
    eprintln!(
        "call: yerel gorusme basladi ({} s); mikrofon -> A -> QUIC -> B -> kulaklik",
        a.secs
    );
    let warm = Duration::from_millis(1_000);
    // Tepe kare aralıkları: görüşme başlangıcından (ısınma dahil) ölçülür; yoklama araç
    // döngüsündedir, sıcak yolda değil.
    let call_start = Instant::now();
    let mut peaks_a = PeakTracker::default();
    let mut peaks_b = PeakTracker::default();
    tokio::time::sleep(warm).await;
    let s0 = ctl_a.pipeline().map(Pipeline::snapshot).unwrap_or_default();
    peaks_a.observe(&s0, elapsed_ms(call_start));
    peaks_b.observe(&pb.snapshot(), elapsed_ms(call_start));
    let p0 = ta.path_stats();
    let t0 = Instant::now();
    let end = t0 + Duration::from_secs(a.secs).saturating_sub(warm);
    let mut next_status = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(p) = ctl_a.pipeline() {
            peaks_a.observe(&p.snapshot(), elapsed_ms(call_start));
        }
        peaks_b.observe(&pb.snapshot(), elapsed_ms(call_start));
        ctl_a.poll();
        if let Some((seq, r)) = ctl_a.receiver_report(Instant::now()) {
            let _ = ta.send_receiver_report(seq, &r);
        }
        if let Some(ad) = adapter.as_mut() {
            let now = Instant::now();
            let snap = pb.snapshot();
            match b_report {
                Some((t, ref prev))
                    if now.saturating_duration_since(t) >= Duration::from_secs(1) =>
                {
                    let r = build_receiver_report(prev, &snap, now.saturating_duration_since(t));
                    let _ = tb.inner().send_receiver_report(b_report_seq, &r);
                    b_report_seq = b_report_seq.wrapping_add(1);
                    b_report = Some((now, snap));
                }
                Some(_) => {}
                None => b_report = Some((now, snap)),
            }
            if ad.is_due(now) {
                lossy.observe(ctl_a.pipeline().and_then(|p| p.snapshot().peer_report));
            }
            ad.tick(now, &mut ctl_a, Some(ta.path_stats()));
        }
        if Instant::now() >= next_status {
            next_status += Duration::from_secs(5);
            let s = pb.snapshot();
            eprintln!(
                "call: B rx played={} concealed={} depth_ms={} restarts={}",
                s.rx_played, s.rx_concealed, s.jitter_depth_ms, s.rx_restarts
            );
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    let p1 = ta.path_stats();
    let mut totals = Totals::new();
    totals.lines.push(format!(
        "summary.a.ns mode={} noise_suppressor_sent={ns_sent}",
        ns_short(a.ns)
    ));
    {
        let pa = ctl_a.pipeline().ok_or("A pipeline yok")?;
        let s1 = pa.snapshot();
        peaks_a.observe(&s1, elapsed_ms(call_start));
        totals.lines.push(wire_line("a", &p0, &p1, &s0, &s1, secs));
        summarize(
            "a",
            &s1,
            pa.stream_counters(Direction::Capture),
            pa.stream_counters(Direction::Render),
            Some(&peaks_a),
            &mut totals,
        );
    }
    let sb = pb.snapshot();
    peaks_b.observe(&sb, elapsed_ms(call_start));
    summarize(
        "b",
        &sb,
        pb.stream_counters(Direction::Capture),
        pb.stream_counters(Direction::Render),
        Some(&peaks_b),
        &mut totals,
    );
    if a.loss == 0.0 && a.jitter_ms == 0 && sb.rx_concealed > 0 {
        totals.clean = false;
    }
    if let Some(ad) = adapter.as_ref() {
        totals.lines.push(adapt_line("a", ad, Some(lossy.count)));
    }
    if a.latency {
        latency_lines(&log, &mut totals);
    }
    ctl_a.stop_pipeline();
    pb.shutdown();
    ta.close(CloseCode::Normal);
    tb.close(CloseCode::Normal);
    Ok(totals)
}

async fn run_remote(a: &Args) -> Result<Totals, String> {
    let ep = match a.mode {
        Mode::Listen => SvEndpoint::bind(
            a.bind,
            Identity::generate().map_err(|e| describe_net_error(&e))?,
            endpoint_options(),
        ),
        _ => SvEndpoint::bind(
            loopback_unspecified_for(a),
            Identity::generate().map_err(|e| describe_net_error(&e))?,
            endpoint_options(),
        ),
    }
    .map_err(|e| describe_net_error(&e).to_string())?;
    let mut transport = match a.mode {
        Mode::Listen => {
            let local = ep
                .local_addr()
                .map_err(|e| describe_net_error(&e).to_string())?;
            let mut candidates = CandidateList::new();
            let cand = Candidate::new(local).map_err(|_| "aday adresi gecersiz")?;
            candidates.push(cand).map_err(|_| "aday listesi")?;
            let (_host, code) = ep
                .host_invite(candidates, Duration::from_secs(600))
                .map_err(|e| describe_net_error(&e).to_string())?;
            eprintln!(
                "call: port {} dinleniyor; davet kodu stdout'ta (kimseyle paylasmayin)",
                local.port()
            );
            println!("{}", code.encode().expose());
            tokio::time::timeout(Duration::from_secs(600), ep.accept())
                .await
                .map_err(|_| "baglanti beklenirken sure doldu")?
                .map_err(|e| describe_net_error(&e).to_string())?
                .transport
        }
        Mode::Connect(addr) => {
            eprintln!("call: davet kodunu yapistirip Enter'a basin:");
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|_| "davet okunamadi")?;
            let code =
                InviteCode::decode(line.trim()).map_err(|e| describe_net_error(&e).to_string())?;
            drop(line);
            let mut attempt = 0u32;
            loop {
                match ep.dial_invite(addr, &code).await {
                    Ok(t) => break t,
                    Err(
                        e @ NetError::AuthRejected(sv_core::net::control::AuthResultCode::Busy),
                    ) => {
                        let Some(d) = busy_retry_delay(attempt) else {
                            return Err(describe_net_error(&e).into());
                        };
                        eprintln!(
                            "call: {} ({} s sonra yeniden)",
                            describe_net_error(&e),
                            d.as_secs()
                        );
                        tokio::time::sleep(d).await;
                        attempt += 1;
                    }
                    Err(e) => return Err(describe_net_error(&e).into()),
                }
            }
        }
        Mode::Local => return Err("ic hata".into()),
    };
    // Bu araçta SAS onayı yoktur (oturum katmanı T006); yalnız geliştirici denemesi içindir
    // (`--help` uyarısı).
    transport.set_media_enabled(true);
    let mut dev = device_backend(
        a.backend,
        FakeSignal::Sine {
            freq_hz: if a.mode == Mode::Listen { 440.0 } else { 660.0 },
            amplitude: 0.2,
        },
    )?;
    let ch = transport.take_datagram_channels().ok_or("kanallar")?;
    // Denetleyici pipeline'ı istenen medya durumuyla başlatır (N6: kapalı-güvenli başlangıç).
    let cfg = pipeline_config(a);
    cfg.check_transport(&endpoint_options())
        .map_err(|e| format!("pipeline: {e}"))?;
    let mut ctl = Controller::new();
    ctl.start_pipeline(&mut *dev, ch, transport.tx_wake_signal(), cfg)
        .map_err(|e| format!("pipeline: {e}"))?;
    if let Some(mode) = a.ns {
        // Kurucu: pipeline yeniden başlarsa zincir yeniden kurulur (RT dışında).
        let control = DspControl::new(mode);
        ctl.set_tx_chain_factory(Box::new(move |_ctx| {
            let mut chain = Box::new(TxChain::new());
            populate_tx_chain(&mut chain, &DspConfig::default(), &control).ok()?;
            Some(chain)
        }))
        .map_err(|e| format!("dsp zinciri: {e}"))?;
    }
    eprintln!("call: gurultu azaltma (gonderen): {}", ns_label(a.ns));
    let mut adapter = if a.adapt {
        let settings = AdaptSettings::default();
        ctl.set_jitter_policy_factory(settings.jitter_policy_factory())
            .map_err(|e| format!("jitter politikasi: {e}"))?;
        settings.encoder_adapter()
    } else {
        None
    };
    eprintln!(
        "call: uyarlama: {}",
        if adapter.is_some() { "acik" } else { "kapali" }
    );
    let _ = ctl.announce_media_state(&mut transport);
    let s0 = ctl.pipeline().map(Pipeline::snapshot).unwrap_or_default();
    let p0 = transport.path_stats();
    let t0 = Instant::now();
    let end = t0 + Duration::from_secs(a.secs);
    let why = call_loop(
        &mut ctl,
        &mut transport,
        end,
        adapter.as_mut(),
        |t, seq, r| {
            let _ = t.send_receiver_report(seq, r);
        },
    )
    .await;
    if why == LoopEnd::Closed {
        eprintln!("call: baglanti kapandi");
    }
    let secs = t0.elapsed().as_secs_f64();
    let mut totals = Totals::new();
    let p = ctl.pipeline().ok_or("pipeline yok")?;
    let s1 = p.snapshot();
    totals.lines.push(wire_line(
        "self",
        &p0,
        &transport.path_stats(),
        &s0,
        &s1,
        secs,
    ));
    summarize(
        "self",
        &s1,
        p.stream_counters(Direction::Capture),
        p.stream_counters(Direction::Render),
        None,
        &mut totals,
    );
    if let Some(ad) = adapter.as_ref() {
        totals.lines.push(adapt_line("self", ad, None));
    }
    ctl.stop_pipeline();
    transport.close(CloseCode::Normal);
    Ok(totals)
}

/// Kayıplı rapor eşiği (binde): A'nın FEC'i tek örnekle açtığı değer (`RateConfig` varsayılanı
/// `fec_on_instant_permille`).
const LOSSY_REPORT_PERMILLE: u16 = 100;

/// `--local --adapt`: A'nın uyarlayıcısına karar turunda sunulan, kaybı ≥ %10 gösteren alıcı
/// raporlarını sayar (araç ölçümü; ürün sayacı değil). Aynı rapor iki kez sayılmaz.
#[derive(Debug, Default)]
struct LossyReportCounter {
    last: Option<ReceiverReport>,
    count: u64,
}

impl LossyReportCounter {
    /// Karar turundan hemen önce A'nın son aldığı rapor (`PipelineSnapshot::peer_report`).
    fn observe(&mut self, latest: Option<ReceiverReport>) {
        let Some(r) = latest else { return };
        if self.last == Some(r) {
            return;
        }
        self.last = Some(r);
        if sanitize_report(&r).is_some_and(|l| l >= LOSSY_REPORT_PERMILLE) {
            self.count = self.count.saturating_add(1);
        }
    }
}

/// `--adapt` özeti: uyarlayıcının karar sayaçları ve son parametreleri. `lossy_reports`
/// (yalnız `--local`): uyarlayıcıya ulaşan kayıplı rapor sayısı ([`LossyReportCounter`]).
fn adapt_line(tag: &str, ad: &EncoderAdapter, lossy_reports: Option<u64>) -> String {
    let c = ad.controller();
    let st = c.stats();
    let p = c.current();
    let lossy = lossy_reports.map_or(String::new(), |n| format!(" lossy_reports={n}"));
    format!(
        "summary.{tag}.adapt changes={} steps_down={} steps_up={} fec_on={} fec_off={} \
         reports_ignored={} stale_report_evals={} send_failures={} final_bitrate_bps={} \
         final_fec={} final_plp={}{lossy}",
        st.changes,
        st.steps_down,
        st.steps_up,
        st.fec_on,
        st.fec_off,
        st.reports_ignored,
        ad.stale_report_evals(),
        ad.send_failures(),
        p.bitrate_bps,
        p.fec,
        p.packet_loss_perc
    )
}

/// Görüşme döngüsünün bitiş nedeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopEnd {
    /// Süre doldu.
    Deadline,
    /// Bağlantı kapandı (araç hemen çıkar; REVIEW T005-B7).
    Closed,
}

/// Bağlantı kapanana ya da süre dolana kadar denetleyiciyi ve transport olaylarını sürer.
async fn call_loop<T: Transport + ?Sized>(
    ctl: &mut Controller,
    transport: &mut T,
    end: Instant,
    mut adapter: Option<&mut EncoderAdapter>,
    mut send_report: impl FnMut(&mut T, u16, &sv_core::net::datagram::ReceiverReport),
) -> LoopEnd {
    while Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(100)).await;
        ctl.poll();
        if let Some(ad) = adapter.as_deref_mut() {
            ad.tick(Instant::now(), ctl, Some(transport.path_stats()));
        }
        while let Some(ev) = transport.poll_event() {
            if let Some(sv_core::net::transport::TransportEvent::Closed { .. }) =
                ctl.handle_transport(ev)
            {
                return LoopEnd::Closed;
            }
        }
        if let Some((seq, r)) = ctl.receiver_report(Instant::now()) {
            send_report(transport, seq, &r);
        }
    }
    LoopEnd::Deadline
}

/// `--connect`: hedef loopback ise yerel uç da loopback'e bağlanır; değilse tüm arayüzler.
fn loopback_unspecified_for(a: &Args) -> SocketAddr {
    match a.mode {
        Mode::Connect(addr) if addr.ip().is_loopback() => loopback_any(),
        Mode::Connect(addr) if addr.is_ipv6() => {
            SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 0)
        }
        _ => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
    }
}

fn run(a: &Args) -> Result<ExitCode, String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| "tokio calisma zamani kurulamadi")?;
    let totals = rt.block_on(async {
        match a.mode {
            Mode::Local => run_local(a).await,
            _ => run_remote(a).await,
        }
    })?;
    for l in &totals.lines {
        println!("{l}");
    }
    println!(
        "summary.result {} (deadline_miss={})",
        if totals.is_clean() { "CLEAN" } else { "DIRTY" },
        totals.deadline_misses
    );
    Ok(if a.expect_clean && !totals.is_clean() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    sv_core::panic_hook::install_redacting_panic_hook(sv_core::panic_hook::stderr_sink);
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
    let level = if args.verbose {
        tracing::level_filters::LevelFilter::DEBUG
    } else {
        tracing::level_filters::LevelFilter::INFO
    };
    {
        use tracing_subscriber::layer::SubscriberExt as _;
        let sub = tracing_subscriber::registry()
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .with(sv_engine::logging::targets_with(
                level,
                if args.diag_third_party {
                    eprintln!(
                        "call: UYARI ucuncu taraf tanilama loglari acik; IP adresi icerebilir, paylasmayin"
                    );
                    sv_engine::logging::ThirdPartyLogs::DeveloperDiagnostics
                } else {
                    sv_engine::logging::ThirdPartyLogs::Off
                },
            ));
        let _ = tracing::subscriber::set_global_default(sub);
    }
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

    fn args(v: &[&str]) -> Result<Option<Args>, String> {
        parse_args(v.iter().map(|s| (*s).to_string()))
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
        assert!(BackendKind::Wasapi.is_real() && BackendKind::CoreAudio.is_real());
        assert!(!BackendKind::Fake.is_real());
        // A backend of another platform is a clean error, not a panic.
        let foreign = if cfg!(target_os = "macos") {
            BackendKind::Wasapi
        } else {
            BackendKind::CoreAudio
        };
        assert!(device_backend(foreign, FakeSignal::Silence).is_err());
    }

    #[test]
    fn args_validation() {
        assert!(args(&[]).unwrap().is_some());
        assert!(args(&["--help"]).unwrap().is_none());
        assert!(args(&["--secs", "0"]).is_err());
        assert!(args(&["--local", "--listen"]).is_err());
        assert!(args(&["--connect", "nope"]).is_err());
        let c = args(&["--connect", "127.0.0.1:4433"]).unwrap().unwrap();
        assert_eq!(c.mode, Mode::Connect("127.0.0.1:4433".parse().unwrap()));
        assert!(args(&["--listen", "--latency"]).is_err());
        assert!(args(&["--loss", "0.9"]).is_err());
        assert!(args(&["--bogus"]).is_err());
        assert_eq!(args(&[]).unwrap().unwrap().ns, None);
        assert_eq!(args(&["--ns", "none"]).unwrap().unwrap().ns, None);
        // T009-W: uyarlama yalnız `--adapt` ile açılır.
        assert!(!args(&[]).unwrap().unwrap().adapt);
        assert!(args(&["--adapt"]).unwrap().unwrap().adapt);
        for (v, m) in [
            ("raw", NsMode::Raw),
            ("ham", NsMode::Raw),
            ("light", NsMode::Light),
            ("hafif", NsMode::Light),
            ("strong", NsMode::Strong),
            ("guclu", NsMode::Strong),
        ] {
            assert_eq!(args(&["--ns", v]).unwrap().unwrap().ns, Some(m), "{v}");
        }
        assert!(args(&["--ns", "yuksek"]).is_err());
        // O3: yavaş kare sayımı yalnız kova alt sınırlarıyla yapılır; tepe aralığı yoklamalar
        // arasındaki pencereyi verir.
        let h = sv_core::metrics::DurationHistogram::new(20_000);
        for us in [100u32, 4_095, 4_096, 5_000, 8_191, 8_192, 30_000] {
            h.record(us);
        }
        let hs = h.snapshot();
        assert_eq!(frames_at_least(&hs, 4_096), 5);
        assert_eq!(frames_at_least(&hs, 8_192), 2);
        let mut w = PeakWindow::default();
        w.observe(300, 50, 1_000);
        w.observe(300, 55, 1_100);
        w.observe(900, 60, 1_200);
        w.observe(900, 65, 1_300);
        assert_eq!(
            (w.max_us, w.from_frame, w.to_frame, w.from_ms, w.to_ms),
            (900, 55, 60, 1_100, 1_200)
        );
        assert_eq!(
            PeakWindow::field(Some(&w)),
            " max_at_frame=55..60 max_at_ms=1100..1200"
        );
        assert!(args(&["--ns", "high"]).is_err());
        assert!(args(&["--ns"]).is_err());
        assert!(args(&["--threshold", "0"]).is_err());
        let l = args(&["--local", "--latency", "--backend", "fake", "--secs", "3"])
            .unwrap()
            .unwrap();
        assert!(l.latency && l.backend == BackendKind::Fake);
        assert!(!l.diag_third_party);
        let d = args(&["--local", "--diag-third-party"]).unwrap().unwrap();
        assert!(d.diag_third_party);
    }

    #[test]
    fn help_warns_developer_only_and_no_sas() {
        assert!(HELP.contains("Yalniz gelistirici araci"));
        assert!(HELP.contains("SAS onayi"));
        assert!(HELP.contains("urun yolu degildir"));
        assert!(HELP.contains("IP adresi"));
    }

    /// Olay kuyruğu: önce bir NS durumu, sonra kapanış; sonrası hiç okunmamalı.
    #[derive(Default)]
    struct ClosingTransport {
        events: std::collections::VecDeque<sv_core::net::transport::TransportEvent>,
        polled_after_close: bool,
        closed_seen: bool,
    }

    impl Transport for ClosingTransport {
        fn take_datagram_channels(&mut self) -> Option<sv_core::net::transport::DatagramChannels> {
            None
        }
        fn send_control(
            &mut self,
            _m: &sv_core::net::control::ControlMessage,
        ) -> Result<(), sv_core::error::TransportError> {
            Ok(())
        }
        fn poll_event(&mut self) -> Option<sv_core::net::transport::TransportEvent> {
            if self.closed_seen {
                self.polled_after_close = true;
            }
            let ev = self.events.pop_front();
            if matches!(
                ev,
                Some(sv_core::net::transport::TransportEvent::Closed { .. })
            ) {
                self.closed_seen = true;
            }
            ev
        }
        fn set_event_signal(&mut self, _s: Arc<dyn sv_core::signal::WakeSignal>) {}
        fn peer_public_key(&self) -> Option<sv_core::redact::PublicKey> {
            None
        }
        fn path_stats(&self) -> PathStats {
            PathStats::default()
        }
        fn close(&mut self, _c: CloseCode) {}
    }

    /// REVIEW T005-B7: `Closed` olayında araç süreyi beklemeden çıkar (eski kod yalnız iç
    /// olay döngüsünden çıkıp `--secs` dolana kadar sürüyordu).
    #[test]
    fn call_loop_exits_on_closed() {
        use sv_core::net::control::ControlMessage;
        use sv_core::net::transport::TransportEvent;
        let mut t = ClosingTransport::default();
        t.events
            .push_back(TransportEvent::Control(ControlMessage::NsState {
                applied: true,
            }));
        t.events.push_back(TransportEvent::Closed {
            code: None,
            by_peer: true,
        });
        t.events
            .push_back(TransportEvent::Control(ControlMessage::NsState {
                applied: false,
            }));
        let mut ctl = Controller::new();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let start = Instant::now();
        let end = start + Duration::from_secs(30);
        let why = rt.block_on(call_loop(&mut ctl, &mut t, end, None, |_, _, _| {}));
        assert_eq!(why, LoopEnd::Closed);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "süre dolana kadar sürdü"
        );
        assert!(!t.polled_after_close, "kapanıştan sonra olay okundu");
        assert_eq!(t.events.len(), 1);
        // Süre dolarsa Deadline.
        let mut t = ClosingTransport::default();
        let why = rt.block_on(call_loop(
            &mut ctl,
            &mut t,
            Instant::now() + Duration::from_millis(150),
            None,
            |_, _, _| {},
        ));
        assert_eq!(why, LoopEnd::Deadline);
    }

    fn fake_args(extra: &[&str]) -> Args {
        let mut v = vec!["--local", "--backend", "fake"];
        v.extend_from_slice(extra);
        args(&v).unwrap().unwrap()
    }

    fn run_local_blocking(a: &Args) -> Totals {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(run_local(a)).unwrap()
    }

    /// Sahte cihazla tam yol (pipeline + QUIC loopback): temiz, ses B'ye ulaşır.
    #[test]
    fn local_fake_call_is_clean() {
        let t = run_local_blocking(&fake_args(&["--secs", "3"]));
        let text = t.lines.join("\n");
        // CLEAN (kesinti/taşma 0) yük altındaki debug derlemede garanti edilemez (RX turu
        // 10 ms'yi aşabilir); release'de `call --local --backend fake --expect-clean` ile
        // denetlenir. Burada yapısal bütünlük: yeniden başlatma yok, ses B'ye ulaşıyor.
        eprintln!(
            "{text}\nclean={} deadline_misses={}",
            t.clean, t.deadline_misses
        );
        assert!(
            text.split("restarts=")
                .skip(1)
                .all(|r| r.split_whitespace().next() == Some("0")),
            "{text}"
        );
        for tag in [
            "summary.a.wire",
            "summary.a.tx",
            "summary.b.rx",
            "summary.b.devices",
        ] {
            assert!(text.contains(tag), "{text}");
        }
        let played: u64 = text
            .split("summary.b.rx frames=")
            .nth(1)
            .and_then(|r| r.split(" played=").nth(1))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap();
        assert!(played > 80, "{text}");
    }

    /// `--ns raw|light` (T008): DSP zinciri bağlıyken tam yol yapısal olarak sağlam (yeniden
    /// başlatma yok, B çalıyor). CLEAN release'de `--expect-clean` ile denetlenir.
    ///
    /// CPU yüküne dayanıklı (T008-B1 metin): debug derlemede `Hafif` ve `Güçlü` motorları her
    /// blokta birlikte çalışır; paralel test yükünde A'nın gönderen iş parçacığı süre aşınca
    /// daha az kare gönderir. B'nin çaldığı kare sayısı bu yüzden mutlak bir sayıyla değil,
    /// A'nın gerçekten gönderdiğiyle karşılaştırılır (≥ %80: yolda kayıp yok, gelen ses
    /// çalınıyor). Alt sınır: A en az 50 kare (1 s ses; 3 s'lik çağrının üçte biri) göndermiş
    /// olmalı — neredeyse hiç göndermeyen bir çağrı oranla geçemez.
    #[test]
    fn local_fake_call_with_ns_chain_reaches_b() {
        for mode in ["light", "raw"] {
            local_fake_call_with_ns(mode);
        }
    }

    fn field(text: &str, line: &str, key: &str) -> u64 {
        text.split(line)
            .nth(1)
            .and_then(|r| r.split(&format!(" {key}=")).nth(1))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{line} {key}: {text}"))
    }

    fn local_fake_call_with_ns(mode: &str) {
        let t = run_local_blocking(&fake_args(&["--secs", "3", "--ns", mode]));
        let text = t.lines.join("\n");
        assert!(
            text.contains(&format!(
                "summary.a.ns mode={mode} noise_suppressor_sent=true"
            )),
            "chain not attached: {text}"
        );
        assert!(
            text.split("restarts=")
                .skip(1)
                .all(|r| r.split_whitespace().next() == Some("0")),
            "{text}"
        );
        let sent = field(&text, "summary.a.tx", "frames");
        let played = field(&text, "summary.b.rx", "played");
        assert!(sent >= 50, "A sent almost nothing ({sent}): {text}");
        assert!(
            played * 10 >= sent * 8,
            "B played {played} of {sent} sent: {text}"
        );
    }

    /// Sahte 30 ms kabloyla ağızdan-kulağa ölçümü: sonuç kablo + pipeline gecikmesi
    /// (jitter hedefi 40 ms, frame 20 ms, render 20 ms, cihaz periyotları) aralığında.
    #[test]
    fn local_fake_latency_measures_cable_plus_pipeline() {
        let t = run_local_blocking(&fake_args(&["--latency", "--secs", "4"]));
        let line = t
            .lines
            .iter()
            .find(|l| l.starts_with("summary.latency"))
            .unwrap()
            .clone();
        let p50: f64 = line
            .split("p50_ms=")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{line}"));
        assert!((60.0..250.0).contains(&p50), "{line}");
        let matched: u32 = line
            .split("matched=")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap();
        assert!(matched >= 3, "{line}");
    }

    #[test]
    fn adapt_disabled_by_default_and_reported_when_enabled() {
        // Varsayılan (bayraksız): uyarlama satırı yok (T005 davranışı).
        let t = run_local_blocking(&fake_args(&["--secs", "2"]));
        assert!(
            !t.lines.iter().any(|l| l.contains(".adapt ")),
            "{:?}",
            t.lines
        );
        // `--adapt --loss 0.2`: B'nin raporu kaybı gösterir, A FEC'e geçer. Kayıp B'nin alımında
        // enjekte edilir; A kaybı yalnız B'nin saniyede bir kurulan raporundan öğrenir. Yavaş
        // (yük altındaki) koşucuda çok az rapor A'ya ulaşabilir (Windows CI 49045030738). Bu
        // yüzden iddia, A'nın uyarlayıcısına gerçekten ulaşan kayıplı rapor sayısına bağlıdır:
        // ≥ 2 ulaştıysa FEC açılmış olmalı; daha azsa deneme tekrarlanır (en çok 3).
        let mut attempts = Vec::new();
        for _ in 0..3 {
            let t = run_local_blocking(&fake_args(&["--secs", "12", "--adapt", "--loss", "0.2"]));
            let line = t
                .lines
                .iter()
                .find(|l| l.starts_with("summary.a.adapt "))
                .unwrap_or_else(|| panic!("adapt satırı yok: {:?}", t.lines))
                .clone();
            let lossy = field_u64(&line, "lossy_reports");
            if lossy >= 2 {
                assert!(
                    field_u64(&line, "fec_on") >= 1,
                    "rapor ulaştı, FEC açılmadı: {line}"
                );
                if field_u64(&line, "fec_off") == 0 {
                    assert!(line.contains("final_fec=true"), "{line}");
                }
                return;
            }
            eprintln!("yetersiz kayıplı rapor ({lossy}), yeniden deneniyor: {line}");
            attempts.push(line);
        }
        panic!("hiçbir denemede ≥ 2 kayıplı rapor A'ya ulaşmadı: {attempts:#?}");
    }

    /// `key=N` alanını okur (yoksa test başarısız).
    fn field_u64(line: &str, key: &str) -> u64 {
        line.split_whitespace()
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| panic!("{key} yok: {line}"))
    }

    #[test]
    fn lossy_report_counter_counts_each_lossy_report_once() {
        let r = |expected, received| ReceiverReport {
            interval_ms: 1000,
            expected,
            received,
            ..ReceiverReport::default()
        };
        let mut c = LossyReportCounter::default();
        c.observe(None);
        c.observe(Some(r(100, 80))); // %20
        c.observe(Some(r(100, 80))); // aynı rapor: sayılmaz
        c.observe(Some(r(100, 95))); // %5: kayıplı değil
        c.observe(Some(r(100, 90))); // %10: sınırda, sayılır
        c.observe(Some(r(0, 0))); // bilgi taşımıyor
        assert_eq!(c.count, 2);
    }

    #[test]
    fn click_probe_detects_returned_click() {
        let log = Arc::new(LatencyLog::new());
        let mut probe = ClickProbe {
            period: 4_800,
            pos: 0,
            last_click: None,
            armed: false,
            threshold: 0.1,
            log: log.clone(),
        };
        let mut delayed = vec![0.0f32; 48_000];
        let mut block = AudioFrame::silence(480).unwrap();
        for k in 0..100usize {
            // Girdi: 1 200 örnek (25 ms) önce eklenen klikler geri döner.
            block
                .as_mut_slice()
                .copy_from_slice(&delayed[k * 480..k * 480 + 480]);
            let _ = probe.process(&mut block, &TxContext::default());
            for (i, s) in block.as_slice().iter().enumerate() {
                let j = k * 480 + i + 1_200;
                if j < delayed.len() && s.abs() > 0.4 {
                    delayed[j] = *s * 0.5;
                }
            }
        }
        let v = log.sorted();
        assert!(v.len() >= 8, "{v:?}");
        assert!(v.iter().all(|us| *us == 25_000), "{v:?}");
    }
}
