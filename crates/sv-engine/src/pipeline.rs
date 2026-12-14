//! TX/RX pipeline thread'leri. Sahibi: T005; sonra yalnız entegratör sırası (`sv-core` genişleme
//! noktaları kullanılır).
//!
//! ## Thread'ler ve kuyruklar (ARCHITECTURE §2)
//! ```text
//! capture cihazı ─▶ [yakalama halkası 200 ms] ─wake─▶ sv-tx: TxChain → Opus → datagram
//!                                                         └─▶ [QUIC TX SPSC 8] ─wake─▶ ağ
//! ağ ─▶ [QUIC RX SPSC 16] ─▶ sv-rx: jitter → decode/PLC → RxChain → limiter → rubato
//!                                    ▲                                         │
//!                               render wake                                    ▼
//! render cihazı ◀────────────────── [render halkası 200 ms, hedef 20 ms] ◀─────┘
//! ```
//! - **TX** yakalama callback'inin uyandırmasıyla çalışır ([`front::WakingCaptureSink`]);
//!   her frame'de kuyruğa datagram girdiyse ağ pompasını bir kez uyandırır (CLAUDE.md onaylı
//!   istisna).
//! - **RX** yalnız render uyandırmasıyla ses üretir (`RenderWiring::wake`); canlılık zaman
//!   aşımında ([`PipelineConfig::liveness_ms`]) yalnız komut ve ağ kuyruğu işler.
//! - Denetleyici ↔ pipeline: thread başına komut kuyruğu ([`COMMAND_QUEUE`]), geri dönüş
//!   kuyruğu ([`RETURN_QUEUE`]; eski zincir/politika/uçlar RT dışında düşürülür), olay kuyruğu
//!   ([`EVENT_QUEUE`]) ve cihaz yeniden açılışı için devir kuyruğu ([`HANDOVER_QUEUE`]).
//!   Hepsi sabit boyutlu `rtrb`; dolu kuyrukta üretici yeniyi düşürür ve sayar.
//!
//! ## Yeniden başlatma (ADR-010)
//! Thread gövdesi `catch_unwind` içindedir. Panikte çekirdek (codec, zincir, jitter) yeniden
//! kurulur; uçlar (halkalar, datagram uçları) ve kalıcı durum (susturma, PTT, sıra/zaman
//! damgası) korunur. Zincirler boş başlar: denetleyici [`PipelineEvent::Restarted`] alınca
//! zinciri yeniden kurar (T008). Bütçe ([`RestartPolicy`]) aşılırsa thread durur
//! ([`PipelineEvent::GaveUp`]); süreç düşmez.
//!
//! **Sınırlama:** debug derlemede `AllocDisabler` küresel ayırıcıysa RT bölgesindeki panik
//! (panik yükü ayırır) süreci durdurur; release'de `assert_no_alloc` kapalıdır.

pub mod aec_ref;
pub mod front;
pub mod metrics;
pub mod rx;
pub mod tx;

use core::sync::atomic::{AtomicBool, Ordering};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sv_audio_io::processor::{MonotonicClock, RtClock, rt_section};
use sv_audio_io::ring::{CapturePolicy, capture_ring, render_ring};
use sv_audio_io::stream::FormatProbe;
use sv_audio_io::wake::ThreadWake;
use sv_core::audio::{
    AudioBackend, AudioStream, AudioStreamCounters, CaptureWiring, DeviceFormat, Direction,
    ReferenceSink, RenderWiring, StreamOptions,
};
use sv_core::error::{AudioError, CodecError};
use sv_core::net::transport::DatagramChannels;
use sv_core::pipeline::{EncoderParams, PipelineCommand, PipelineThread, PttConfig, Retired};
use sv_core::signal::WakeSignal;
use sv_dsp_core::resample::ResampleError;
use sv_jitter::buffer::JitterConfig;
use sv_jitter::drift::DriftConfig;
use sv_jitter::policy::FixedPolicy;

pub use aec_ref::{AecRefBlock, AecReference, AecReferenceConfig, AecReferenceTap};
pub use front::{
    CaptureCut, CaptureFrontEnd, CaptureTimebase, DENORMAL_FLUSH_THRESHOLD, RenderBackEnd,
    WakingCaptureSink, flush_denormals,
};
pub use metrics::{AppliedMedia, MmcssStatus, PipelineMetrics, PipelineSnapshot};
pub use rx::{RxCore, RxIo, RxState};
pub use tx::{TxCore, TxIo, TxState};

/// Thread başına komut kuyruğu kapasitesi. Komutlar kullanıcı eylemiyle ya da saniyede
/// birkaç kez (T009 uyarlaması) gelir; RT thread'i her 10 ms'de boşaltır. 16 = 160 ms'lik
/// patlama payı; dolarsa denetleyici komutu geri alır.
pub const COMMAND_QUEUE: usize = 16;

/// Geri dönüş kuyruğu kapasitesi. Değişim komutları ancak burada yer varsa uygulanır
/// (yer yoksa komut kuyrukta bekler), böylece RT thread'i hiçbir şeyi düşürmez.
pub const RETURN_QUEUE: usize = 8;

/// Olay kuyruğu kapasitesi (yeniden başlatma olayları; seyrek).
pub const EVENT_QUEUE: usize = 16;

/// Cihaz yeniden açılışında yeni uçların devir kuyruğu (aynı anda en çok iki bekleyen).
pub const HANDOVER_QUEUE: usize = 2;

/// Thread başlangıç el sıkışması zaman aşımı.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Pipeline hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PipelineError {
    /// Ses G/Ç hatası.
    #[error("audio: {0}")]
    Audio(AudioError),
    /// Codec hatası.
    #[error("codec: {0}")]
    Codec(CodecError),
    /// Resampler hatası.
    #[error("resampler: {0}")]
    Resample(ResampleError),
    /// Cihaz biçimi desteklenmiyor ya da açılışta değişti.
    #[error("device format unsupported")]
    FormatUnsupported,
    /// Geçersiz yapılandırma.
    #[error("invalid pipeline config: {0}")]
    Config(&'static str),
    /// Thread başlatılamadı ya da el sıkışmayı tamamlamadı.
    #[error("pipeline thread failed to start")]
    ThreadStart,
    /// Kuyruk dolu (komut ya da devir).
    #[error("pipeline queue full")]
    QueueFull,
    /// Pipeline durdu.
    #[error("pipeline stopped")]
    Stopped,
    /// İç tutarsızlık.
    #[error("internal pipeline error")]
    Internal,
}

impl From<AudioError> for PipelineError {
    fn from(e: AudioError) -> Self {
        Self::Audio(e)
    }
}

/// Yeniden başlatma bütçesi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPolicy {
    /// `window` içinde izin verilen en çok yeniden başlatma.
    pub max_restarts: u32,
    /// Pencere.
    pub window: Duration,
    /// Panik sonrası yeniden kurulumdan önce bekleme (RT dışı kurtarma yolu).
    pub backoff: Duration,
}

impl Default for RestartPolicy {
    /// 10 s içinde 5 yeniden başlatma; 20 ms bekleme.
    fn default() -> Self {
        Self {
            max_restarts: 5,
            window: Duration::from_secs(10),
            backoff: Duration::from_millis(20),
        }
    }
}

/// Pipeline'ın **başlangıç** medya durumu (REVIEW T005-N6): thread'ler bu durumla başlar,
/// böylece `start` ile denetleyicinin ilk komutu arasında ses gitmez. Denetleyici bilinen
/// (istenen) durumu [`crate::controller::Controller::media_start`] ile verir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaStart {
    /// Gönderim susturulmuş başlar (kullanıcı susturdu ya da eş sağır).
    pub muted: bool,
    /// Sağır başlar (TX susar, RX sessiz çalar).
    pub deafened: bool,
    /// PTT tuşu basılı başlar (PTT kapalıysa etkisiz).
    pub ptt_pressed: bool,
}

/// Pipeline yapılandırması.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineConfig {
    /// Yakalama akışı seçenekleri.
    pub capture: StreamOptions,
    /// Render akışı seçenekleri.
    pub render: StreamOptions,
    /// Yakalama halkası kapasitesi (ms). 200: PTT ön-kaydı (≤ 100 ms) + TX takılması payı;
    /// tüketici bayat sesi [`CapturePolicy`] ile atar, birikme olmaz.
    pub capture_ring_ms: u32,
    /// Yakalama birikme politikası (hedef 40 ms, yaş 60 ms).
    pub capture_policy: CapturePolicy,
    /// Render halkası kapasitesi (ms). RX hedefi aşmaz; kapasite yalnız güvenlik payıdır.
    pub render_ring_ms: u32,
    /// Render halkası hedef düzeyi (ms) = render uyandırma eşiği (`wake_below_ms`).
    /// 20 ms: iki 10 ms periyot; gecikme bütçesinde render tamponu.
    pub render_target_ms: u32,
    /// Başlangıç encoder parametreleri.
    pub encoder: EncoderParams,
    /// PTT ayarı.
    pub ptt: PttConfig,
    /// Jitter buffer yapılandırması.
    pub jitter: JitterConfig,
    /// Sabit jitter hedefi (ms; T009 uyarlamalı politikayla değiştirir).
    pub jitter_target_ms: u32,
    /// Hedefin üstünde izin verilen fazlalık (ms).
    pub jitter_max_excess_ms: u32,
    /// Kayma denetleyicisi.
    pub drift: DriftConfig,
    /// TX frame hesap süresi sınırı (µs; deadline-miss).
    pub tx_deadline_us: u32,
    /// RX frame hesap süresi sınırı (µs).
    pub rx_deadline_us: u32,
    /// Pipeline thread'lerini MMCSS "Pro Audio"ya kaydet (yalnız Windows).
    pub mmcss: bool,
    /// Canlılık zaman aşımı (ms): uyandırma gelmezse komutlar bu aralıkla işlenir.
    pub liveness_ms: u32,
    /// Yeniden başlatma bütçesi.
    pub restart: RestartPolicy,
    /// Ağ pompasının TX kuyruğu politikası; PTT ön-kaydının üst sınırı bundan türetilir
    /// ([`tx::preroll_cap_frames`]). **Tek kaynak (N11):** transport'un gerçek değeri
    /// `QuicTransport`'tan okunamadığından (sv-net erişimci sunmuyor) uç noktaya verilen
    /// `EndpointOptions`'tan [`Self::for_transport`] ile alınır ve bağlamada
    /// [`Self::check_transport`] ile denetlenir (uyumsuzluk = yapılandırma hatası).
    pub tx_queue: sv_net::transport::TxQueuePolicy,
    /// AEC referans tesisatı ([`aec_ref`]). `None` (varsayılan): render'a referans ucu
    /// verilmez, maliyet sıfır. T008 açar ve okuyucuyu [`Pipeline::take_aec_reference`] ile
    /// TX zincirine verir.
    pub aec_reference: Option<AecReferenceConfig>,
    /// Başlangıç medya durumu (N6). Varsayılan: susturulmamış; denetleyiciyle başlatırken
    /// [`crate::controller::Controller::start_pipeline`] istenen durumu yazar.
    pub media: MediaStart,
    /// Yakalama paketi damgalarının tabanı; susturma açılış kesimi (T005-D1) yalnız taban
    /// biliniyorsa etkindir. Varsayılan Windows'ta QPC (gerçek WASAPI), başka platformda
    /// bilinmiyor. Sahte arka uçla kurulan yapılandırmalar [`CaptureTimebase::Unknown`]
    /// vermelidir.
    pub capture_timebase: CaptureTimebase,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            capture: StreamOptions::default(),
            render: StreamOptions::default(),
            capture_ring_ms: 200,
            capture_policy: CapturePolicy::default(),
            render_ring_ms: 200,
            render_target_ms: 20,
            encoder: EncoderParams::default(),
            ptt: PttConfig::default(),
            jitter: JitterConfig::default(),
            jitter_target_ms: FixedPolicy::DEFAULT_TARGET_MS,
            jitter_max_excess_ms: FixedPolicy::DEFAULT_MAX_EXCESS_MS,
            drift: DriftConfig::default(),
            tx_deadline_us: 10_000,
            rx_deadline_us: 10_000,
            mmcss: true,
            liveness_ms: 50,
            restart: RestartPolicy::default(),
            tx_queue: sv_net::transport::TxQueuePolicy::default(),
            aec_reference: None,
            media: MediaStart::default(),
            capture_timebase: CaptureTimebase::default(),
        }
    }
}

impl PipelineConfig {
    /// TX kuyruğu politikasını uç noktanın seçeneklerinden alır (tek kaynak; N11).
    #[must_use]
    pub const fn for_transport(mut self, opts: &sv_net::transport::EndpointOptions) -> Self {
        self.tx_queue = opts.tx_queue;
        self
    }

    /// Pipeline'ın bildiği TX kuyruğu politikası, datagram uçlarını veren uç noktanınkiyle
    /// aynı mı (N11). Değilse PTT ön-kayıt sınırı yanlış hesaplanır (pompa ön-kaydı atar):
    /// yapılandırma hatası.
    pub fn check_transport(
        &self,
        opts: &sv_net::transport::EndpointOptions,
    ) -> Result<(), PipelineError> {
        if self.tx_queue == opts.tx_queue {
            Ok(())
        } else {
            Err(PipelineError::Config(
                "tx_queue differs from transport EndpointOptions",
            ))
        }
    }

    fn validate(&self) -> Result<(), PipelineError> {
        let q = self.tx_queue;
        if q.capacity == 0 || q.target_depth == 0 || q.target_depth > q.capacity {
            return Err(PipelineError::Config("invalid tx_queue policy"));
        }
        if self.render_target_ms == 0 || self.render_target_ms >= self.render_ring_ms {
            return Err(PipelineError::Config(
                "render target must be below ring capacity",
            ));
        }
        if self.liveness_ms == 0 || self.liveness_ms > 1_000 {
            return Err(PipelineError::Config("liveness must be 1..=1000 ms"));
        }
        if self.encoder.frame != self.jitter.frame {
            return Err(PipelineError::Config(
                "encoder and jitter frame durations differ",
            ));
        }
        self.encoder.validate().map_err(PipelineError::Codec)?;
        Ok(())
    }

    fn max_drift_ppm(&self) -> u32 {
        self.drift.max_correction_ppm.clamp(0.0, 1.0e6) as u32
    }
}

/// Hem [`AudioBackend`] hem [`FormatProbe`] olan arka uç (wasapi, sahte cihaz).
pub trait DeviceBackend: AudioBackend + FormatProbe {}

impl<T: AudioBackend + FormatProbe + ?Sized> DeviceBackend for T {}

enum Backends<'a> {
    One(&'a mut dyn DeviceBackend),
    Two(&'a mut dyn DeviceBackend, &'a mut dyn DeviceBackend),
}

impl Backends<'_> {
    fn capture(&mut self) -> &mut dyn DeviceBackend {
        match self {
            Self::One(b) | Self::Two(b, _) => &mut **b,
        }
    }

    fn render(&mut self) -> &mut dyn DeviceBackend {
        match self {
            Self::One(b) | Self::Two(_, b) => &mut **b,
        }
    }
}

/// Pipeline'dan denetleyiciye olay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineEvent {
    /// Thread panikten sonra yeniden başladı (zincirler boş başladı).
    Restarted {
        /// Hangi thread.
        thread: PipelineThread,
        /// Toplam yeniden başlatma.
        restarts: u32,
    },
    /// Bütçe aşıldı; thread durdu (süreç sürer).
    GaveUp {
        /// Hangi thread.
        thread: PipelineThread,
    },
    /// Thread çekirdeği kurulamadı (codec/jitter yapılandırması).
    CoreInitFailed {
        /// Hangi thread.
        thread: PipelineThread,
    },
}

/// RT dışına geri dönen nesne (denetleyici thread'inde düşürülür).
#[derive(Debug)]
#[non_exhaustive]
pub enum Returned {
    /// Değiştirilmiş zincir/politika.
    Retired(Retired),
    /// Yanlış thread'e düşen komut (yönlendirme hatası; düşürülmeden geri verilir).
    Command(PipelineCommand),
    /// Cihaz yeniden açılışında değiştirilen yakalama ucu.
    Capture(Box<CaptureFrontEnd>),
    /// Cihaz yeniden açılışında değiştirilen render ucu.
    Render(Box<RenderBackEnd>),
}

struct ThreadLinks<H> {
    commands: rtrb::Consumer<PipelineCommand>,
    returned: rtrb::Producer<Returned>,
    events: rtrb::Producer<PipelineEvent>,
    handover: rtrb::Consumer<Box<H>>,
}

struct ControlLinks<H> {
    commands: rtrb::Producer<PipelineCommand>,
    returned: rtrb::Consumer<Returned>,
    events: rtrb::Consumer<PipelineEvent>,
    handover: rtrb::Producer<Box<H>>,
}

fn links<H>() -> (ControlLinks<H>, ThreadLinks<H>) {
    let (cp, cc) = rtrb::RingBuffer::new(COMMAND_QUEUE);
    let (rp, rc) = rtrb::RingBuffer::new(RETURN_QUEUE);
    let (ep, ec) = rtrb::RingBuffer::new(EVENT_QUEUE);
    let (hp, hc) = rtrb::RingBuffer::new(HANDOVER_QUEUE);
    (
        ControlLinks {
            commands: cp,
            returned: rc,
            events: ec,
            handover: hp,
        },
        ThreadLinks {
            commands: cc,
            returned: rp,
            events: ep,
            handover: hc,
        },
    )
}

/// Medya komutu mu (N5: gönderilen/uygulanan sayaçlarında sayılır)? `SetDeafened` iki
/// thread'e de gider ve ikisinde de sayılır.
const fn is_media_command(cmd: &PipelineCommand) -> bool {
    matches!(
        cmd,
        PipelineCommand::SetMuted(_)
            | PipelineCommand::SetDeafened(_)
            | PipelineCommand::SetPtt(_)
            | PipelineCommand::PttGate(_)
    )
}

/// Değişim komutu mu (uygulanınca geri dönüş kuyruğunda yer gerektirir)?
fn needs_return_slot(cmd: &PipelineCommand) -> bool {
    !matches!(
        cmd,
        PipelineCommand::SetMuted(_)
            | PipelineCommand::SetDeafened(_)
            | PipelineCommand::SetPtt(_)
            | PipelineCommand::PttGate(_)
            | PipelineCommand::SetEncoderParams(_)
            | PipelineCommand::Shutdown
    )
}

fn push_event(
    events: &mut rtrb::Producer<PipelineEvent>,
    metrics: &PipelineMetrics,
    ev: PipelineEvent,
) {
    if events.push(ev).is_err() {
        PipelineMetrics::inc(&metrics.events_dropped);
    }
}

/// Yeniden başlatma sayacı (kayan pencere yerine sabit pencere; RT dışı).
struct RestartBudget {
    policy: RestartPolicy,
    window_start: Option<Instant>,
    in_window: u32,
}

impl RestartBudget {
    const fn new(policy: RestartPolicy) -> Self {
        Self {
            policy,
            window_start: None,
            in_window: 0,
        }
    }

    /// Bir yeniden başlatmayı kaydeder; bütçe içindeyse `true`.
    fn allow(&mut self) -> bool {
        let now = Instant::now();
        match self.window_start {
            Some(t) if now.duration_since(t) <= self.policy.window => {
                self.in_window = self.in_window.saturating_add(1);
            }
            _ => {
                self.window_start = Some(now);
                self.in_window = 1;
            }
        }
        self.in_window <= self.policy.max_restarts
    }
}

/// MMCSS kaydının platformdan bağımsız kısmı (REVIEW T005-B10): istenmediyse kaydedici
/// çağrılmaz; başarıda koruyucu döner (thread ömrü boyunca tutulur, düşünce kayıt bırakılır),
/// başarısızlıkta durum ve ham hata kodu sayaca yazılır, thread normal öncelikle sürer.
fn register_mmcss_with<G>(
    enabled: bool,
    metrics: &PipelineMetrics,
    rx: bool,
    register: impl FnOnce() -> Result<G, i32>,
) -> Option<G> {
    if !enabled {
        metrics.set_mmcss(rx, MmcssStatus::NotRequested);
        return None;
    }
    match register() {
        Ok(g) => {
            metrics.set_mmcss_error(rx, 0);
            metrics.set_mmcss(rx, MmcssStatus::Registered);
            Some(g)
        }
        Err(code) => {
            metrics.set_mmcss_error(rx, code);
            metrics.set_mmcss(rx, MmcssStatus::Failed);
            None
        }
    }
}

#[cfg(windows)]
fn register_mmcss(
    enabled: bool,
    metrics: &PipelineMetrics,
    rx: bool,
) -> Option<sv_audio_io::mmcss::MmcssGuard> {
    register_mmcss_with(enabled, metrics, rx, || {
        sv_audio_io::mmcss::MmcssGuard::register(sv_audio_io::mmcss::MmcssTask::ProAudio)
    })
}

/// macOS (T015 düzeltme 2, ADR-011): MMCSS karşılığı — QoS user-interactive + Mach
/// time-constraint (`sv_audio_io::mac_thread`). Yalnız QoS uygulanabildiyse durum `Failed`,
/// hata kodu time-constraint'in `kern_return_t`'si (QoS etkin kalır: "azaltılmış"); QoS da
/// olmadıysa `Failed` + `mac_thread::QOS_FAILED | errno`. Pipeline hiçbir durumda durmaz.
/// Sonuç saklanmadan önce belirlenir; durum bir kez yazılır (okuyan geçici bir `Registered`
/// görmez, T015-D12).
#[cfg(target_os = "macos")]
fn register_mmcss(
    enabled: bool,
    metrics: &PipelineMetrics,
    rx: bool,
) -> Option<sv_audio_io::mac_thread::MacThreadGuard> {
    use sv_audio_io::mac_thread::{AUDIO_PERIOD, MacThreadGuard, Promotion};
    if !enabled {
        return register_mmcss_with(false, metrics, rx, || {
            MacThreadGuard::promote_current(AUDIO_PERIOD)
        });
    }
    let (guard, status, code) = match MacThreadGuard::promote_current(AUDIO_PERIOD) {
        Ok(g) => match g.promotion() {
            Promotion::TimeConstraint => (Some(g), MmcssStatus::Registered, 0),
            Promotion::QosOnly { kern_return } => (Some(g), MmcssStatus::Failed, kern_return),
        },
        Err(code) => (None, MmcssStatus::Failed, code),
    };
    metrics.set_mmcss_error(rx, code);
    metrics.set_mmcss(rx, status);
    guard
}

/// MMCSS yalnız Windows'ta (macOS'ta karşılığı) vardır: başka platformda istenmiş sayılmaz.
#[cfg(not(any(windows, target_os = "macos")))]
fn register_mmcss(_enabled: bool, metrics: &PipelineMetrics, rx: bool) -> Option<()> {
    register_mmcss_with(false, metrics, rx, || Ok(()))
}

struct TxThread {
    links: ThreadLinks<CaptureFrontEnd>,
    io: TxIo,
    state: TxState,
    metrics: Arc<PipelineMetrics>,
    stop: Arc<AtomicBool>,
    cfg: PipelineConfig,
}

enum LoopExit {
    Stop,
}

impl TxThread {
    fn run(mut self, wake_tx: std::sync::mpsc::SyncSender<Arc<ThreadWake>>) {
        let wake = Arc::new(ThreadWake::for_current_thread());
        if wake_tx.send(Arc::clone(&wake)).is_err() {
            return;
        }
        drop(wake_tx);
        let _mmcss = register_mmcss(self.cfg.mmcss, &self.metrics, false);
        let liveness = Duration::from_millis(u64::from(self.cfg.liveness_ms));
        let mut budget = RestartBudget::new(self.cfg.restart);
        let mut restarts = 0u32;
        loop {
            let mut core = match TxCore::new(&self.state) {
                Ok(c) => c,
                Err(_) => {
                    push_event(
                        &mut self.links.events,
                        &self.metrics,
                        PipelineEvent::CoreInitFailed {
                            thread: PipelineThread::Tx,
                        },
                    );
                    return;
                }
            };
            self.metrics
                .encoder_bitrate_bps
                .store(self.state.params.bitrate_bps, Ordering::Relaxed);
            let result = catch_unwind(AssertUnwindSafe(|| {
                Self::rt_loop(
                    &mut core,
                    &mut self.io,
                    &mut self.state,
                    &mut self.links,
                    &self.metrics,
                    &self.stop,
                    &wake,
                    liveness,
                )
            }));
            match result {
                Ok(LoopExit::Stop) => return,
                Err(payload) => {
                    // Kurtarma yolu (RT dışı): panik yükü ve bozuk çekirdek burada düşürülür.
                    drop(payload);
                    drop(core);
                    TxCore::recover_after_panic(&mut self.io);
                    restarts = restarts.saturating_add(1);
                    self.metrics.tx_restarts.store(restarts, Ordering::Relaxed);
                    if !budget.allow() {
                        push_event(
                            &mut self.links.events,
                            &self.metrics,
                            PipelineEvent::GaveUp {
                                thread: PipelineThread::Tx,
                            },
                        );
                        return;
                    }
                    push_event(
                        &mut self.links.events,
                        &self.metrics,
                        PipelineEvent::Restarted {
                            thread: PipelineThread::Tx,
                            restarts,
                        },
                    );
                    std::thread::sleep(self.cfg.restart.backoff);
                    if self.stop.load(Ordering::Acquire) {
                        return;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rt_loop(
        core: &mut TxCore,
        io: &mut TxIo,
        state: &mut TxState,
        links: &mut ThreadLinks<CaptureFrontEnd>,
        metrics: &PipelineMetrics,
        stop: &AtomicBool,
        wake: &ThreadWake,
        liveness: Duration,
    ) -> LoopExit {
        loop {
            if stop.load(Ordering::Acquire) {
                return LoopExit::Stop;
            }
            let woke = wake.wait(liveness);
            let exit = rt_section(|| {
                if woke {
                    PipelineMetrics::inc(&metrics.tx_wakeups);
                }
                while links.returned.slots() > 0 {
                    let Ok(new_front) = links.handover.pop() else {
                        break;
                    };
                    let old = core::mem::replace(&mut io.front, new_front);
                    let _ = links.returned.push(Returned::Capture(old));
                }
                let mut media = 0u64;
                while let Ok(cmd) = links.commands.peek() {
                    if needs_return_slot(cmd) && links.returned.slots() == 0 {
                        break;
                    }
                    let Ok(cmd) = links.commands.pop() else {
                        break;
                    };
                    media += u64::from(is_media_command(&cmd));
                    match core.apply_command(cmd, state, metrics) {
                        tx::TxCommandOutcome::Applied => {}
                        tx::TxCommandOutcome::Retire(r) => {
                            let _ = links.returned.push(Returned::Retired(r));
                        }
                        tx::TxCommandOutcome::NotForTx(c) => {
                            let _ = links.returned.push(Returned::Command(c));
                        }
                        tx::TxCommandOutcome::Shutdown => return true,
                    }
                }
                metrics.publish_tx_media(state.muted, state.deafened, state.ptt_pressed);
                metrics.add_media_applied(false, media);
                let _ = core.process(io, state, metrics);
                false
            });
            if exit {
                return LoopExit::Stop;
            }
        }
    }
}

struct RxThread {
    links: ThreadLinks<RenderBackEnd>,
    io: RxIo,
    state: RxState,
    metrics: Arc<PipelineMetrics>,
    stop: Arc<AtomicBool>,
    cfg: PipelineConfig,
}

impl RxThread {
    fn run(mut self, wake_tx: std::sync::mpsc::SyncSender<Arc<ThreadWake>>) {
        let wake = Arc::new(ThreadWake::for_current_thread());
        if wake_tx.send(Arc::clone(&wake)).is_err() {
            return;
        }
        drop(wake_tx);
        let _mmcss = register_mmcss(self.cfg.mmcss, &self.metrics, true);
        let liveness = Duration::from_millis(u64::from(self.cfg.liveness_ms));
        let clock = MonotonicClock::new();
        let mut budget = RestartBudget::new(self.cfg.restart);
        let mut restarts = 0u32;
        loop {
            let policy = Box::new(FixedPolicy::new(
                self.cfg.jitter_target_ms,
                self.cfg.jitter_max_excess_ms,
            ));
            let mut core = match RxCore::new(self.cfg.jitter, policy, self.cfg.drift) {
                Ok(c) => c,
                Err(_) => {
                    push_event(
                        &mut self.links.events,
                        &self.metrics,
                        PipelineEvent::CoreInitFailed {
                            thread: PipelineThread::Rx,
                        },
                    );
                    return;
                }
            };
            let result = catch_unwind(AssertUnwindSafe(|| {
                Self::rt_loop(
                    &mut core,
                    &mut self.io,
                    &mut self.state,
                    &mut self.links,
                    &self.metrics,
                    &self.stop,
                    &wake,
                    &clock,
                    liveness,
                )
            }));
            match result {
                Ok(LoopExit::Stop) => return,
                Err(payload) => {
                    drop(payload);
                    drop(core);
                    self.io.back.reset();
                    restarts = restarts.saturating_add(1);
                    self.metrics.rx_restarts.store(restarts, Ordering::Relaxed);
                    if !budget.allow() {
                        push_event(
                            &mut self.links.events,
                            &self.metrics,
                            PipelineEvent::GaveUp {
                                thread: PipelineThread::Rx,
                            },
                        );
                        return;
                    }
                    push_event(
                        &mut self.links.events,
                        &self.metrics,
                        PipelineEvent::Restarted {
                            thread: PipelineThread::Rx,
                            restarts,
                        },
                    );
                    std::thread::sleep(self.cfg.restart.backoff);
                    if self.stop.load(Ordering::Acquire) {
                        return;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rt_loop(
        core: &mut RxCore,
        io: &mut RxIo,
        state: &mut RxState,
        links: &mut ThreadLinks<RenderBackEnd>,
        metrics: &PipelineMetrics,
        stop: &AtomicBool,
        wake: &ThreadWake,
        clock: &MonotonicClock,
        liveness: Duration,
    ) -> LoopExit {
        loop {
            if stop.load(Ordering::Acquire) {
                return LoopExit::Stop;
            }
            // Yalnız render uyandırması `true` döndürür; durdurma `unpark` ile gelir (bekleyen
            // bayrak yok) ve ses üretimine yol açmaz.
            let woke = wake.wait(liveness);
            let exit = rt_section(|| {
                while links.returned.slots() > 0 {
                    let Ok(new_back) = links.handover.pop() else {
                        break;
                    };
                    let old = core::mem::replace(&mut io.back, new_back);
                    let _ = links.returned.push(Returned::Render(old));
                }
                let mut media = 0u64;
                while let Ok(cmd) = links.commands.peek() {
                    if needs_return_slot(cmd) && links.returned.slots() == 0 {
                        break;
                    }
                    let Ok(cmd) = links.commands.pop() else {
                        break;
                    };
                    media += u64::from(is_media_command(&cmd));
                    match core.apply_command(cmd, state) {
                        rx::RxCommandOutcome::Applied => {}
                        rx::RxCommandOutcome::Retire(r) => {
                            let _ = links.returned.push(Returned::Retired(r));
                        }
                        rx::RxCommandOutcome::NotForRx(c) => {
                            let _ = links.returned.push(Returned::Command(c));
                        }
                        rx::RxCommandOutcome::Shutdown => return true,
                    }
                }
                metrics.publish_rx_media(state.deafened);
                metrics.add_media_applied(true, media);
                let now_us = clock.now_100ns() / 10;
                let _ = core.drain_network(io, metrics, now_us);
                if woke {
                    PipelineMetrics::inc(&metrics.rx_wakeups);
                    let _ = core.produce(io, state, metrics, now_us);
                } else {
                    PipelineMetrics::inc(&metrics.rx_timeouts);
                }
                false
            });
            if exit {
                return LoopExit::Stop;
            }
        }
    }
}

/// Çalışan pipeline: iki RT thread'i, akışlar ve denetleyici uçları. `Drop` durdurur.
pub struct Pipeline {
    tx: ControlLinks<CaptureFrontEnd>,
    rx: ControlLinks<RenderBackEnd>,
    tx_wake: Arc<ThreadWake>,
    rx_wake: Arc<ThreadWake>,
    tx_thread: Option<JoinHandle<()>>,
    rx_thread: Option<JoinHandle<()>>,
    capture_stream: Option<Box<dyn AudioStream>>,
    render_stream: Option<Box<dyn AudioStream>>,
    metrics: Arc<PipelineMetrics>,
    stop: Arc<AtomicBool>,
    cfg: PipelineConfig,
    aec: Option<aec_ref::AecReferenceControl>,
    /// Susturma açılış kesimi (T005-D1): pipeline ömrü boyunca tek; yeniden açılan yakalama
    /// uçları da bunu paylaşır (REVIEW T006 DÜŞÜK-1).
    privacy_cut: Arc<CaptureCut>,
    /// Kuyruğa giren medya komutu sayısı `(tx, rx)` (N5).
    media_sent: (u64, u64),
}

impl core::fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Pipeline")
            .field("tx_alive", &self.is_alive(PipelineThread::Tx))
            .field("rx_alive", &self.is_alive(PipelineThread::Rx))
            .field("capture_stream", &self.capture_stream.is_some())
            .field("render_stream", &self.render_stream.is_some())
            .finish_non_exhaustive()
    }
}

impl Pipeline {
    /// Thread'leri verilen uçlarla başlatır; akış açmaz. Cihaz akışlarını çağıran kurar:
    /// yakalama ucunu [`WakingCaptureSink`] ile [`Self::tx_wake`]'e, render'ı
    /// [`Self::rx_wake`]'e bağlar ve [`Self::attach_streams`] ile verir. Testler ve araçlar
    /// sahte cihazı böyle sürer.
    pub fn spawn(
        front: CaptureFrontEnd,
        back: RenderBackEnd,
        channels: DatagramChannels,
        net_wake: Option<Arc<dyn WakeSignal>>,
        cfg: PipelineConfig,
    ) -> Result<Self, PipelineError> {
        cfg.validate()?;
        let privacy_cut = front.privacy_cut();
        let metrics = Arc::new(PipelineMetrics::new(cfg.tx_deadline_us, cfg.rx_deadline_us));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx_ctl, tx_links) = links::<CaptureFrontEnd>();
        let (rx_ctl, rx_links) = links::<RenderBackEnd>();
        let DatagramChannels { sender, receiver } = channels;

        let tx_thread = TxThread {
            links: tx_links,
            io: TxIo {
                front: Box::new(front),
                sender,
                net_wake,
            },
            state: TxState::new(cfg.encoder, cfg.ptt)
                .with_tx_queue(cfg.tx_queue)
                .with_media(cfg.media),
            metrics: Arc::clone(&metrics),
            stop: Arc::clone(&stop),
            cfg: cfg.clone(),
        };
        let rx_thread = RxThread {
            links: rx_links,
            io: RxIo {
                back: Box::new(back),
                receiver,
            },
            state: RxState {
                deafened: cfg.media.deafened,
            },
            metrics: Arc::clone(&metrics),
            stop: Arc::clone(&stop),
            cfg: cfg.clone(),
        };

        let (wtx, wrx) = std::sync::mpsc::sync_channel(1);
        let tx_handle = std::thread::Builder::new()
            .name("sv-tx".into())
            .spawn(move || tx_thread.run(wtx))
            .map_err(|_| PipelineError::ThreadStart)?;
        let tx_wake = wrx.recv_timeout(START_TIMEOUT).ok();

        let (wtx, wrx) = std::sync::mpsc::sync_channel(1);
        let rx_spawn = std::thread::Builder::new()
            .name("sv-rx".into())
            .spawn(move || rx_thread.run(wtx));
        let (rx_handle, rx_wake) = match rx_spawn {
            Ok(h) => {
                let w = wrx.recv_timeout(START_TIMEOUT).ok();
                (Some(h), w)
            }
            Err(_) => (None, None),
        };

        match (tx_wake, rx_wake, rx_handle) {
            (Some(tx_wake), Some(rx_wake), Some(rx_handle)) => Ok(Self {
                tx: tx_ctl,
                rx: rx_ctl,
                tx_wake,
                rx_wake,
                tx_thread: Some(tx_handle),
                rx_thread: Some(rx_handle),
                capture_stream: None,
                render_stream: None,
                metrics,
                stop,
                cfg,
                aec: None,
                media_sent: (0, 0),
                privacy_cut,
            }),
            (_, _, rx_handle) => {
                stop.store(true, Ordering::Release);
                tx_handle.thread().unpark();
                let _ = tx_handle.join();
                if let Some(h) = rx_handle {
                    h.thread().unpark();
                    let _ = h.join();
                }
                Err(PipelineError::ThreadStart)
            }
        }
    }

    /// Cihazları açar ve pipeline'ı başlatır: biçim yoklama → halkalar → thread'ler →
    /// yakalama ve render akışları (render RX'i uyandırır, yakalama TX'i). Hata olursa açılan
    /// her şey kapatılır.
    pub fn start(
        backend: &mut dyn DeviceBackend,
        channels: DatagramChannels,
        net_wake: Option<Arc<dyn WakeSignal>>,
        cfg: PipelineConfig,
    ) -> Result<Self, PipelineError> {
        Self::start_inner(Backends::One(backend), channels, net_wake, cfg)
    }

    /// [`Self::start`]; yakalama ve render ayrı arka uçlardan (ör. gerçek mikrofon + sahte
    /// render; `call --local`).
    pub fn start_split(
        capture_backend: &mut dyn DeviceBackend,
        render_backend: &mut dyn DeviceBackend,
        channels: DatagramChannels,
        net_wake: Option<Arc<dyn WakeSignal>>,
        cfg: PipelineConfig,
    ) -> Result<Self, PipelineError> {
        Self::start_inner(
            Backends::Two(capture_backend, render_backend),
            channels,
            net_wake,
            cfg,
        )
    }

    fn start_inner(
        mut backends: Backends<'_>,
        channels: DatagramChannels,
        net_wake: Option<Arc<dyn WakeSignal>>,
        cfg: PipelineConfig,
    ) -> Result<Self, PipelineError> {
        cfg.validate()?;
        let (cap_fmt, front, producer) = Self::build_capture(backends.capture(), &cfg)?;
        let (ren_fmt, back, consumer) = Self::build_render(backends.render(), &cfg)?;
        // Uç sayaç ve kesimi `Arc` ile paylaşır; uç TX thread'ine taşınmadan bağlanır.
        let sink_parts = (front.overrun_counter(), front.privacy_cut());
        let mut p = Self::spawn(front, back, channels, net_wake, cfg.clone())?;
        let sink = WakingCaptureSink::from_parts(producer, p.tx_wake_arc(), sink_parts);
        // Hata yolunda `p` düşer: thread'ler durdurulur (Drop).
        p.capture_stream = Some(Self::open_capture(backends.capture(), &cfg, cap_fmt, sink)?);
        let wake = p.rx_wake_arc();
        let reference = p.new_aec_tap(&ren_fmt)?;
        p.render_stream = Some(Self::open_render(
            backends.render(),
            &cfg,
            ren_fmt,
            consumer,
            wake,
            reference,
        )?);
        Ok(p)
    }

    fn build_capture(
        backend: &mut dyn DeviceBackend,
        cfg: &PipelineConfig,
    ) -> Result<
        (
            DeviceFormat,
            CaptureFrontEnd,
            sv_audio_io::ring::CaptureProducer,
        ),
        PipelineError,
    > {
        let fmt = backend.mix_format(Direction::Capture, &cfg.capture.device)?;
        let (producer, consumer) = capture_ring(&fmt, cfg.capture_ring_ms, cfg.capture_policy)?;
        let mut front = CaptureFrontEnd::new(consumer, fmt)?;
        if let Some(clock) = cfg.capture_timebase.cut_clock() {
            front.set_cut_clock(clock);
        }
        Ok((fmt, front, producer))
    }

    fn build_render(
        backend: &mut dyn DeviceBackend,
        cfg: &PipelineConfig,
    ) -> Result<
        (
            DeviceFormat,
            RenderBackEnd,
            sv_audio_io::ring::RenderConsumer,
        ),
        PipelineError,
    > {
        let fmt = backend.mix_format(Direction::Render, &cfg.render.device)?;
        let (producer, consumer) = render_ring(&fmt, cfg.render_ring_ms)?;
        let back = RenderBackEnd::new(producer, fmt, cfg.render_target_ms, cfg.max_drift_ppm())?;
        Ok((fmt, back, consumer))
    }

    fn open_capture(
        backend: &mut dyn DeviceBackend,
        cfg: &PipelineConfig,
        fmt: DeviceFormat,
        sink: WakingCaptureSink,
    ) -> Result<Box<dyn AudioStream>, PipelineError> {
        let stream = backend.open_capture(
            &cfg.capture,
            CaptureWiring {
                sink: Box::new(sink),
            },
        )?;
        if stream.format() != fmt {
            return Err(PipelineError::FormatUnsupported);
        }
        Ok(stream)
    }

    fn open_render(
        backend: &mut dyn DeviceBackend,
        cfg: &PipelineConfig,
        fmt: DeviceFormat,
        consumer: sv_audio_io::ring::RenderConsumer,
        wake: Arc<dyn WakeSignal>,
        reference: Option<AecReferenceTap>,
    ) -> Result<Box<dyn AudioStream>, PipelineError> {
        let stream = backend.open_render(
            &cfg.render,
            RenderWiring {
                source: Box::new(consumer),
                wake,
                wake_below_ms: cfg.render_target_ms,
                reference: reference.map(|r| Box::new(r) as Box<dyn ReferenceSink>),
            },
        )?;
        if stream.format() != fmt {
            return Err(PipelineError::FormatUnsupported);
        }
        Ok(stream)
    }

    /// Cihaz akışını kapatıp yeniden açar (cihaz kaybı, varsayılan değişimi). Yeni halka ve
    /// uç devir kuyruğuyla RT thread'ine verilir; eski uç [`Returned`] ile döner.
    pub fn reopen(
        &mut self,
        direction: Direction,
        backend: &mut dyn DeviceBackend,
    ) -> Result<(), PipelineError> {
        self.collect_returned();
        let cfg = self.cfg.clone();
        match direction {
            Direction::Capture => {
                if self.tx.handover.slots() == 0 {
                    return Err(PipelineError::QueueFull);
                }
                if let Some(mut s) = self.capture_stream.take() {
                    let _ = s.stop();
                }
                let (fmt, mut front, producer) = Self::build_capture(backend, &cfg)?;
                front.share_privacy_cut(Arc::clone(&self.privacy_cut));
                let sink_parts = (front.overrun_counter(), front.privacy_cut());
                self.tx
                    .handover
                    .push(Box::new(front))
                    .map_err(|_| PipelineError::QueueFull)?;
                let sink = WakingCaptureSink::from_parts(producer, self.tx_wake_arc(), sink_parts);
                let s = Self::open_capture(backend, &cfg, fmt, sink)?;
                self.capture_stream = Some(s);
            }
            Direction::Render => {
                if self.rx.handover.slots() == 0 {
                    return Err(PipelineError::QueueFull);
                }
                if let Some(mut s) = self.render_stream.take() {
                    let _ = s.stop();
                }
                let (fmt, back, consumer) = Self::build_render(backend, &cfg)?;
                self.rx
                    .handover
                    .push(Box::new(back))
                    .map_err(|_| PipelineError::QueueFull)?;
                // Yeni render biçimi için yeni referans halkası; eski okuyucu (TX zincirinde)
                // artık blok almaz, yenisi [`Self::take_aec_reference`] ile alınır.
                let reference = self.new_aec_tap(&fmt)?;
                let s =
                    Self::open_render(backend, &cfg, fmt, consumer, self.rx_wake_arc(), reference)?;
                self.render_stream = Some(s);
            }
        }
        Ok(())
    }

    /// AEC referansı açıksa render akışına verilecek ucu kurar (RT dışı).
    fn new_aec_tap(
        &mut self,
        fmt: &DeviceFormat,
    ) -> Result<Option<AecReferenceTap>, PipelineError> {
        let Some(rcfg) = self.cfg.aec_reference else {
            self.aec = None;
            return Ok(None);
        };
        let (tap, control) = aec_ref::AecReferenceControl::new(fmt, rcfg)?;
        self.aec = Some(control);
        Ok(Some(tap))
    }

    /// Dışarıda kurulan render akışı için AEC referans ucu ([`Self::spawn`] yolu; sahte
    /// cihaz, testler). Yapılandırmada kapalıysa `None`.
    pub fn aec_reference_tap(
        &mut self,
        render_format: &DeviceFormat,
    ) -> Result<Option<AecReferenceTap>, PipelineError> {
        self.new_aec_tap(render_format)
    }

    /// Bekleyen AEC referans okuyucusunu verir (açılışta ve her yenilemeden sonra bir kez).
    /// T008'in TX aşaması sahiplenir.
    pub fn take_aec_reference(&mut self) -> Option<AecReference> {
        self.aec
            .as_mut()
            .and_then(aec_ref::AecReferenceControl::take_reader)
    }

    /// Render akışını yeniden açmadan yeni bir referans halkası kurar (TX zinciri panikte
    /// düştükten sonra; denetleyici `PipelineRestarted{Tx}`'te çağırır). Kapalıysa
    /// `Config` hatası.
    pub fn renew_aec_reference(&mut self) -> Result<(), PipelineError> {
        match self.aec.as_mut() {
            Some(c) => c.renew(),
            None => Err(PipelineError::Config("aec reference disabled")),
        }
    }

    /// AEC referansı açık mı.
    pub const fn aec_reference_enabled(&self) -> bool {
        self.aec.is_some()
    }

    /// Dışarıda kurulan akışları pipeline'a bağlar (bkz. [`Self::spawn`]); kapanışta önce
    /// akışlar durdurulur.
    pub fn attach_streams(
        &mut self,
        capture: Option<Box<dyn AudioStream>>,
        render: Option<Box<dyn AudioStream>>,
    ) {
        if capture.is_some() {
            self.capture_stream = capture;
        }
        if render.is_some() {
            self.render_stream = render;
        }
    }

    /// Pipeline'ın tek susturma açılış kesimi (yeniden açılışlarda değişmez).
    pub fn privacy_cut(&self) -> Arc<CaptureCut> {
        Arc::clone(&self.privacy_cut)
    }

    /// Yeni yakalama ucunu TX'e verir (sahte cihaz ve testler için; bkz. [`Self::reopen`]).
    /// Çağıran, yakalama ucunu kurmadan önce `front.share_privacy_cut(p.privacy_cut())`
    /// çağırmalıdır; aksi halde yeni uç ayrı bir kesim kullanır.
    pub fn hand_over_capture(&mut self, front: CaptureFrontEnd) -> Result<(), PipelineError> {
        self.tx
            .handover
            .push(Box::new(front))
            .map_err(|_| PipelineError::QueueFull)
    }

    /// Yeni render ucunu RX'e verir.
    pub fn hand_over_render(&mut self, back: RenderBackEnd) -> Result<(), PipelineError> {
        self.rx
            .handover
            .push(Box::new(back))
            .map_err(|_| PipelineError::QueueFull)
    }

    /// TX thread'inin uyandırma sinyali (yakalama ucu buna bağlanır).
    pub fn tx_wake(&self) -> Arc<ThreadWake> {
        Arc::clone(&self.tx_wake)
    }

    /// RX thread'inin uyandırma sinyali (render akışı buna bağlanır).
    pub fn rx_wake(&self) -> Arc<ThreadWake> {
        Arc::clone(&self.rx_wake)
    }

    fn tx_wake_arc(&self) -> Arc<dyn WakeSignal> {
        Arc::clone(&self.tx_wake) as Arc<dyn WakeSignal>
    }

    fn rx_wake_arc(&self) -> Arc<dyn WakeSignal> {
        Arc::clone(&self.rx_wake) as Arc<dyn WakeSignal>
    }

    /// Komutu ilgili thread'(ler)e yönlendirir. Dolu kuyrukta komut geri verilir.
    /// `ReopenDevice` burada işlenmez (arka uç gerekir): [`Self::reopen`].
    pub fn send(&mut self, cmd: PipelineCommand) -> Result<(), PipelineCommand> {
        self.collect_returned();
        match cmd {
            PipelineCommand::SetDeafened(d) => {
                // İki thread de bilmeli: TX susar, RX sessiz çalar. Önce yer denetlenir ki
                // yarım uygulanmasın.
                if self.tx.commands.slots() == 0 || self.rx.commands.slots() == 0 {
                    return Err(PipelineCommand::SetDeafened(d));
                }
                let _ = self.tx.commands.push(PipelineCommand::SetDeafened(d));
                let _ = self.rx.commands.push(PipelineCommand::SetDeafened(d));
                self.media_sent.0 = self.media_sent.0.wrapping_add(1);
                self.media_sent.1 = self.media_sent.1.wrapping_add(1);
                Ok(())
            }
            PipelineCommand::Shutdown => {
                self.stop.store(true, Ordering::Release);
                self.unpark_threads();
                Ok(())
            }
            c @ (PipelineCommand::ReplaceRxChain(_) | PipelineCommand::ReplaceJitterPolicy(_)) => {
                self.rx
                    .commands
                    .push(c)
                    .map_err(|rtrb::PushError::Full(c)| c)
            }
            c @ PipelineCommand::ReopenDevice(_) => Err(c),
            c => {
                let media = is_media_command(&c);
                self.tx
                    .commands
                    .push(c)
                    .map_err(|rtrb::PushError::Full(c)| c)?;
                if media {
                    self.media_sent.0 = self.media_sent.0.wrapping_add(1);
                }
                Ok(())
            }
        }
    }

    /// Gönderilen her medya komutu (mute/deafen/PTT) RT thread'lerince uygulandı mı (N5).
    /// Komutlar sıra taşımaz (sv-core sözleşmesi değişmeden): kuyruk FIFO olduğundan gönderilen
    /// ve uygulanan **sayılar** eşitse son gönderilen durum uygulanmıştır. Uygulanan sayaç
    /// durum bitlerinden sonra yayımlanır; önce sayaç okunur.
    pub fn media_in_sync(&self) -> bool {
        let (tx, rx) = self.metrics.media_applied_seq();
        tx == self.media_sent.0 && rx == self.media_sent.1
    }

    /// Geri dönen nesneleri toplar ve **burada** (RT dışı) düşürür. Yanlış yönlenen komut
    /// sayısını döndürür (0 beklenir).
    pub fn collect_returned(&mut self) -> usize {
        if let Some(a) = self.aec.as_mut() {
            a.collect();
        }
        let mut misrouted = 0usize;
        for q in [&mut self.tx.returned, &mut self.rx.returned] {
            while let Ok(r) = q.pop() {
                if matches!(r, Returned::Command(_)) {
                    misrouted = misrouted.saturating_add(1);
                }
                drop(r);
            }
        }
        misrouted
    }

    /// Sıradaki pipeline olayı.
    pub fn poll_event(&mut self) -> Option<PipelineEvent> {
        self.tx
            .events
            .pop()
            .ok()
            .or_else(|| self.rx.events.pop().ok())
    }

    /// Canlı sayaçlar.
    pub fn metrics(&self) -> &Arc<PipelineMetrics> {
        &self.metrics
    }

    /// Sayaçların anlık görüntüsü.
    pub fn snapshot(&self) -> PipelineSnapshot {
        self.metrics.snapshot()
    }

    /// Cihaz akışı sayaçları (akış yoksa `None`).
    pub fn stream_counters(&self, direction: Direction) -> Option<AudioStreamCounters> {
        match direction {
            Direction::Capture => self.capture_stream.as_ref().map(|s| s.counters()),
            Direction::Render => self.render_stream.as_ref().map(|s| s.counters()),
        }
    }

    /// Cihaz akışı biçimi.
    pub fn stream_format(&self, direction: Direction) -> Option<DeviceFormat> {
        match direction {
            Direction::Capture => self.capture_stream.as_ref().map(|s| s.format()),
            Direction::Render => self.render_stream.as_ref().map(|s| s.format()),
        }
    }

    /// Thread hâlâ çalışıyor mu (bütçe aşımında `false`).
    pub fn is_alive(&self, thread: PipelineThread) -> bool {
        let h = match thread {
            PipelineThread::Tx => self.tx_thread.as_ref(),
            PipelineThread::Rx => self.rx_thread.as_ref(),
        };
        h.is_some_and(|h| !h.is_finished())
    }

    /// Yapılandırma.
    pub const fn config(&self) -> &PipelineConfig {
        &self.cfg
    }

    fn unpark_threads(&self) {
        for h in [self.tx_thread.as_ref(), self.rx_thread.as_ref()]
            .into_iter()
            .flatten()
        {
            h.thread().unpark();
        }
    }

    /// Akışları ve thread'leri durdurur.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        // Önce akışlar: ses thread'leri halka uçlarını bıraksın.
        if let Some(mut s) = self.capture_stream.take() {
            let _ = s.stop();
        }
        if let Some(mut s) = self.render_stream.take() {
            let _ = s.stop();
        }
        self.stop.store(true, Ordering::Release);
        self.unpark_threads();
        for h in [self.tx_thread.take(), self.rx_thread.take()]
            .into_iter()
            .flatten()
        {
            let _ = h.join();
        }
        self.collect_returned();
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicU32;

    /// Kayıt koruyucusu yerine: düşünce "bırakıldı" sayar.
    struct FakeGuard(Arc<AtomicU32>);

    impl Drop for FakeGuard {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn mmcss_registration_states_and_release() {
        let m = PipelineMetrics::new(1, 1);
        let released = Arc::new(AtomicU32::new(0));
        let calls = AtomicU32::new(0);

        // İstenmedi: kaydedici çağrılmaz.
        let g = register_mmcss_with(false, &m, false, || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(FakeGuard(Arc::clone(&released)))
        });
        assert!(g.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(m.snapshot().tx_mmcss, MmcssStatus::NotRequested);

        // Başarı: koruyucu thread ömrü boyunca tutulur; düşünce kayıt bırakılır.
        let g = register_mmcss_with(true, &m, false, || {
            Ok::<_, i32>(FakeGuard(Arc::clone(&released)))
        });
        assert!(g.is_some());
        let s = m.snapshot();
        assert_eq!((s.tx_mmcss, s.tx_mmcss_error), (MmcssStatus::Registered, 0));
        assert_eq!(released.load(Ordering::SeqCst), 0);
        drop(g);
        assert_eq!(released.load(Ordering::SeqCst), 1);

        // Başarısızlık: durum ve ham hata kodu yazılır; RX ayrı.
        let code = 0x8007_0005_u32 as i32; // E_ACCESSDENIED
        let g = register_mmcss_with(true, &m, true, || Err::<FakeGuard, _>(code));
        assert!(g.is_none());
        let s = m.snapshot();
        assert_eq!(s.rx_mmcss, MmcssStatus::Failed);
        assert_eq!(s.rx_mmcss_error, 0x8007_0005);
        assert_eq!(s.tx_mmcss, MmcssStatus::Registered);
    }

    /// N11: TX kuyruğu politikası uç noktadan alınır; uyumsuzluk yapılandırma hatasıdır.
    #[test]
    fn tx_queue_comes_from_transport_options_and_mismatch_is_rejected() {
        use sv_net::transport::{EndpointOptions, TxQueuePolicy};
        let opts = EndpointOptions {
            tx_queue: TxQueuePolicy {
                capacity: 16,
                target_depth: 5,
                max_age_samples: 48 * 100,
            },
            ..EndpointOptions::default()
        };
        let base = PipelineConfig::default();
        assert!(matches!(
            base.check_transport(&opts),
            Err(PipelineError::Config(_))
        ));
        let cfg = base.for_transport(&opts);
        assert_eq!(cfg.tx_queue, opts.tx_queue);
        assert!(cfg.check_transport(&opts).is_ok());
        assert!(cfg.validate().is_ok());
        assert!(
            PipelineConfig::default()
                .check_transport(&EndpointOptions::default())
                .is_ok()
        );
        let bad = PipelineConfig {
            tx_queue: TxQueuePolicy {
                capacity: 2,
                target_depth: 3,
                max_age_samples: 0,
            },
            ..PipelineConfig::default()
        };
        assert!(matches!(bad.validate(), Err(PipelineError::Config(_))));
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn mmcss_is_not_requested_off_windows() {
        let m = PipelineMetrics::new(1, 1);
        assert!(register_mmcss(true, &m, false).is_none());
        assert_eq!(m.snapshot().tx_mmcss, MmcssStatus::NotRequested);
    }
}
