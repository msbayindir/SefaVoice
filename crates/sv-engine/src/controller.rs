//! `EngineEvent` / `SessionCommand` / `PipelineCommand` yönlendirmesi. Sahibi: T005.
//!
//! Denetleyici RT dışında (UI/oturum thread'i) çalışır. Görevleri:
//! - Medya komutları (mute/deafen) → pipeline + karşıya `MediaState` (ARCHITECTURE §6).
//! - Eşin `MediaState`/`NsState` mesajları → `EngineEvent`; eş sağırsa gönderim durur
//!   (bant tasarrufu; kullanıcının susturma durumu karşıya ayrı bildirilir).
//! - Cihaz olayları (`AudioDevice`, `AudioStreamLost`) → akışı yeniden aç; görüşme düşmez.
//! - Pipeline olayları → `EngineEvent::PipelineRestarted`; geri dönen nesneler burada
//!   düşürülür.
//! - Metrik anlık görüntüsü → [`CallMetrics`]; saniyede bir alıcı raporu
//!   ([`ReceiverReport`]) üretimi.
//! - Oturum katmanına ait komut ve olaylar (davet, SAS, kapanış…) değiştirilmeden geri
//!   verilir (T006/T010 işler).
//!
//! **Kapalı-güvenli medya (REVIEW T005-B4):** mute/deafen ve PTT bırakma pipeline komut
//! kuyruğu dolu olduğu için ulaşmazsa denetleyici "kirli" bayrağı tutar ve [`Controller::poll`]
//! her çağrıda ulaşana kadar yeniden gönderir. İstenen durum ile RT thread'lerinin
//! **uyguladığı** durum ([`crate::pipeline::AppliedMedia`]) [`Controller::media_status`] ile
//! okunur: UI "susturuldu"yu ancak `confirmed` iken gösterir; değilse "uygulanıyor" gösterir.
//! PTT **basma** yeniden denenmez (geç açılan mikrofon kapalı-güvenli değildir).
//!
//! **Zincir/politika kurucuları (REVIEW T005-B5c):** T008 TX/RX zincirini, T009 jitter
//! politikasını `pipeline.rs`'e dokunmadan [`Controller::set_tx_chain_factory`],
//! [`Controller::set_rx_chain_factory`], [`Controller::set_jitter_policy_factory`] ile kurar.
//! Denetleyici bunları bağlanınca, NS kipi değişince ve `PipelineRestarted`'da (panik sonrası
//! yeniden kurulan çekirdek varsayılan zincir/politikayla başlar) yeniden uygular; kuyruk
//! doluysa `poll` yeniden dener. AEC referans okuyucusu ([`crate::pipeline::AecReference`])
//! TX kurucusuna [`TxChainContext`] ile verilir; TX yeniden başlayınca halka yenilenir; render
//! cihazı yeniden açılınca (yeni halka) TX zinciri yeni okuyucuyla yeniden kurulur (N2).
//!
//! UI hata metni [`describe_net_error`] ile `NetError`'dan üretilir (T004-D12); metinler
//! adres, anahtar ya da davet içermez.
//!
//! **İlk eşleşme mikrofon kapısı (T022):** oturum `ConnectedProvisional`'a girince
//! [`Controller::set_provisional`] ile kapıyı **kapalı** kurar. Kapı ayrı bir gönderim
//! kaynağıdır ve mevcut susturma yolunu kullanır: kapalıyken pipeline'a `SetMuted(true)` gider
//! ([`Controller::effective_tx_muted`]); böylece "susturma etkinken yakalanan hiçbir örnek
//! gönderilmez" kuralı (ön-kayıt/PTT kuyruğu, zincir gecikmesi, yakalama birikimi dahil; TX
//! çekirdeği) aynen geçerlidir ve yeni sıcak yol kodu yoktur. Pencere düğmesi
//! ([`Controller::set_provisional_talk`]) kapıyı açar/kapatır; kullanıcının susturması,
//! sağırlaştırması ve eşin sağırlığı yine önce gelir. Bas-konuş kipinde düğme tek başına
//! yeterlidir (denetleyici PTT kapısını kendisi basar/bırakır); **genel bas-konuş tuşu**
//! ([`Controller::set_ptt_gate`]) geçici durumda yok sayılır. Kullanıcının `user_muted` ve PTT
//! ayarı değişmez; eşe bildirilen `MediaState` kapıyı içermez (yalnız kullanıcının seçimi;
//! eşte yanıltıcı "mikrofonu kapattı" uyarısı çıkmaz). Geçici durumdan çıkınca kapı kavramı
//! kalkar ve normal kurallar uygulanır.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use sv_core::audio::Direction;
use sv_core::engine::{AudioDeviceState, DeviceChange, EngineEvent, SessionCommand};
use sv_core::error::TransportError;
use sv_core::metrics::CallMetrics;
use sv_core::net::control::{AuthResultCode, ControlMessage};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{PathStats, Transport, TransportEvent};
use sv_core::pipeline::{
    JitterPolicy, NsMode, PipelineCommand, PipelineThread, PttConfig, RxChain, TxChain,
};
use sv_net::error::NetError;

use crate::pipeline::{
    AecReference, AppliedMedia, DeviceBackend, MediaStart, Pipeline, PipelineConfig, PipelineError,
    PipelineEvent, PipelineSnapshot,
};

/// TX zinciri kurucusuna verilen bağlam (RT dışında, denetleyici thread'inde).
#[derive(Debug)]
pub struct TxChainContext {
    /// Seçili NS kipi.
    pub ns_mode: NsMode,
    /// AEC referans okuyucusu (yapılandırmada açıksa); zincir sahiplenir.
    pub aec_reference: Option<AecReference>,
    /// Panik sonrası yeniden kurulum mu.
    pub after_restart: bool,
}

/// TX zinciri kurucusu (T008). `None`: zincir değiştirilmez.
pub type TxChainFactory = Box<dyn FnMut(TxChainContext) -> Option<Box<TxChain>> + Send>;
/// RX zinciri kurucusu (T008). Argüman: panik sonrası yeniden kurulum mu.
pub type RxChainFactory = Box<dyn FnMut(bool) -> Option<Box<RxChain>> + Send>;
/// Jitter politikası kurucusu (T009). Argüman: panik sonrası yeniden kurulum mu.
pub type JitterPolicyFactory = Box<dyn FnMut(bool) -> Box<dyn JitterPolicy> + Send>;

/// İstenen ve RT thread'lerinin uyguladığı medya durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaStatus {
    /// Kullanıcının istediği susturma.
    pub user_muted: bool,
    /// Kullanıcının istediği sağırlık.
    pub user_deafened: bool,
    /// Pipeline'a gönderilmesi gereken gönderim kapısı (kullanıcı susturdu ya da eş sağır).
    pub requested_tx_muted: bool,
    /// RT thread'lerinin uyguladığı durum.
    pub applied: AppliedMedia,
    /// Bir medya komutu (ya da PTT bırakma) henüz kuyruğa giremedi; `poll` yeniden dener.
    pub pending: bool,
    /// Pipeline istenen durumu uyguladı (UI "susturuldu"yu ancak bu `true` iken gösterir).
    pub confirmed: bool,
}

/// UI'nın susturma/sağırlık göstergesi (REVIEW T005-D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaIndicator {
    /// Pipeline istenen durumu uyguladı (`confirmed`): "susturuldu"/"açık" gösterilir.
    Applied,
    /// Henüz onaylanmadı, süre [`MEDIA_CONFIRM_WARN_AFTER`]'dan kısa: "uygulanıyor".
    Applying,
    /// [`MEDIA_CONFIRM_WARN_AFTER`]'dan uzun süredir onaysız: uyarı ("susturma
    /// doğrulanamadı"). Kapalı-güvenli: kullanıcıya susturulmuş olduğu söylenmez.
    Unconfirmed,
}

/// Onaysız medya durumu bu süreyi aşınca UI uyarı gösterir (T005-D4).
pub const MEDIA_CONFIRM_WARN_AFTER: Duration = Duration::from_secs(1);

/// `media_status().confirmed`'ın zaman içindeki izleyicisi (UI thread'inde, RT dışı).
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaConfirmWatch {
    unconfirmed_since: Option<Instant>,
}

impl MediaConfirmWatch {
    /// Yeni gözlem; göstergeyi döndürür.
    pub fn observe(&mut self, confirmed: bool, now: Instant) -> MediaIndicator {
        if confirmed {
            self.unconfirmed_since = None;
            return MediaIndicator::Applied;
        }
        let since = *self.unconfirmed_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= MEDIA_CONFIRM_WARN_AFTER {
            MediaIndicator::Unconfirmed
        } else {
            MediaIndicator::Applying
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Dirty {
    media: bool,
    ptt_release: bool,
    /// PTT yapılandırması henüz pipeline'a ulaşmadı (PTT açma kapalı-güvenlidir: yeniden
    /// denenir).
    ptt_config: bool,
    tx_chain: bool,
    rx_chain: bool,
    jitter: bool,
}

/// UI'ya giden olay kuyruğunun kapasitesi. UI her karede boşaltır; dolarsa en eski atılır.
pub const OUTBOX_CAPACITY: usize = 64;

/// Alıcı raporu aralığı (ARCHITECTURE §3: saniyede bir).
pub const REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// Denetleyici girdisi.
#[derive(Debug)]
pub enum ControllerInput {
    /// UI/oturumdan komut.
    Session(SessionCommand),
    /// Platform/cihaz olayı (T011 yayar).
    Engine(EngineEvent),
    /// Transport olayı.
    Transport(TransportEvent),
}

/// İşlenmeyip geri verilen girdi (oturum katmanına aittir).
#[derive(Debug)]
pub enum Unhandled {
    /// Oturum komutu (davet, SAS, kapanış…).
    Session(SessionCommand),
    /// Transport olayı (kimlik doğrulama, kapanış, aday…).
    Transport(TransportEvent),
}

/// Denetleyici hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ControllerError {
    /// Pipeline komut kuyruğu dolu (komut uygulanmadı; yeniden denenebilir).
    #[error("pipeline command queue full")]
    PipelineBusy,
    /// Kontrol mesajı gönderilemedi.
    #[error("control message not sent: {0}")]
    Transport(TransportError),
    /// Pipeline hatası (cihaz yeniden açılışı).
    #[error("pipeline: {0}")]
    Pipeline(PipelineError),
    /// Bağlanmak istenen pipeline'ın başlangıç medya/PTT durumu denetleyicinin istediğiyle
    /// uyuşmuyor (REVIEW T005-D2); pipeline durduruldu. [`Controller::start_pipeline`]
    /// kullanılmalı.
    #[error("pipeline start state differs from requested media/PTT state")]
    StartStateMismatch,
}

/// Motor denetleyicisi.
pub struct Controller {
    pipeline: Option<Pipeline>,
    user_muted: bool,
    user_deafened: bool,
    peer_muted: bool,
    peer_deafened: bool,
    ns_mode: NsMode,
    /// PTT yapılandırması (T005-D2): başlangıç durumuna yazılır.
    ptt: PttConfig,
    /// T022: ilk eşleşme mikrofon kapısı. `None`: geçici durum yok (normal kurallar);
    /// `Some(false)`: kapı kapalı (gönderim susturma yoluyla kesilir); `Some(true)`: kullanıcı
    /// pencere düğmesini basılı tutuyor.
    provisional: Option<bool>,
    outbox: VecDeque<EngineEvent>,
    outbox_dropped: u64,
    restarts_total: u32,
    report_seq: u16,
    last_report: Option<(Instant, PipelineSnapshot)>,
    dirty: Dirty,
    /// Bekleyen yeniden kurulum panik sonrası mı (kuruculara bildirilir).
    tx_after_restart: bool,
    rx_after_restart: bool,
    tx_chain_factory: Option<TxChainFactory>,
    rx_chain_factory: Option<RxChainFactory>,
    jitter_factory: Option<JitterPolicyFactory>,
}

impl core::fmt::Debug for Controller {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Controller")
            .field("pipeline", &self.pipeline.is_some())
            .field("user_muted", &self.user_muted)
            .field("user_deafened", &self.user_deafened)
            .field("peer_muted", &self.peer_muted)
            .field("peer_deafened", &self.peer_deafened)
            .field("ns_mode", &self.ns_mode)
            .field("provisional", &self.provisional)
            .field("dirty", &self.dirty)
            .finish_non_exhaustive()
    }
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    /// Boş denetleyici (pipeline yok).
    pub fn new() -> Self {
        Self {
            pipeline: None,
            user_muted: false,
            user_deafened: false,
            peer_muted: false,
            peer_deafened: false,
            ns_mode: NsMode::default(),
            ptt: PttConfig::default(),
            provisional: None,
            outbox: VecDeque::with_capacity(OUTBOX_CAPACITY),
            outbox_dropped: 0,
            restarts_total: 0,
            report_seq: 0,
            last_report: None,
            dirty: Dirty::default(),
            tx_after_restart: false,
            rx_after_restart: false,
            tx_chain_factory: None,
            rx_chain_factory: None,
            jitter_factory: None,
        }
    }

    /// Çalışan pipeline'ı bağlar; mevcut medya durumu, zincirler ve jitter politikası hemen
    /// uygulanır. Kuyruk doluysa `Err(PipelineBusy)` döner ama durum kirli kalır ve `poll`
    /// yeniden dener.
    ///
    /// **Başlangıç durumu denetimi (REVIEW T005-D2):** pipeline'ın başlangıç medya durumu
    /// ([`PipelineConfig::media`]) [`Self::media_start`] ile ya da PTT yapılandırması
    /// denetleyicininkiyle uyuşmuyorsa pipeline durdurulur ve
    /// [`ControllerError::StartStateMismatch`] döner: aksi hâlde ilk komut ulaşana kadar
    /// susturulmamış/PTT'siz mikrofon açık kalabilirdi. Oturum kodu [`Self::start_pipeline`]
    /// kullanır. Dışarıda kurulan pipeline için denetim, cihaz açılmadan **önce**
    /// [`Self::check_start_config`] ile yapılmalıdır (REVIEW T006 DÜŞÜK-3); buradaki denetim
    /// son savunmadır.
    pub fn attach(&mut self, pipeline: Pipeline) -> Result<(), ControllerError> {
        if self.check_start_config(pipeline.config()).is_err() {
            pipeline.shutdown();
            return Err(ControllerError::StartStateMismatch);
        }
        self.stop_pipeline();
        self.pipeline = Some(pipeline);
        self.last_report = None;
        self.dirty = Dirty {
            media: true,
            ptt_release: false,
            ptt_config: false,
            tx_chain: self.tx_chain_factory.is_some(),
            rx_chain: self.rx_chain_factory.is_some(),
            jitter: self.jitter_factory.is_some(),
        };
        self.tx_after_restart = false;
        self.rx_after_restart = false;
        self.flush_dirty()
    }

    /// İstenen medya durumu, pipeline'ın başlangıç durumu olarak (N6). PTT basılı
    /// başlatılmaz (geç açılan mikrofon kapalı-güvenli değildir; basma yeniden gönderilmez).
    pub const fn media_start(&self) -> MediaStart {
        MediaStart {
            muted: self.effective_tx_muted(),
            deafened: self.user_deafened,
            ptt_pressed: false,
        }
    }

    /// Pipeline yapılandırmasının başlangıç medya durumu ve PTT ayarı denetleyicininkiyle
    /// uyuşuyor mu. Cihaz/thread açılmadan önce çağrılır (REVIEW T006 DÜŞÜK-3): uyuşmayan
    /// yapılandırmayla mikrofon hiç açılmaz.
    pub fn check_start_config(&self, cfg: &PipelineConfig) -> Result<(), ControllerError> {
        if cfg.media == self.media_start() && cfg.ptt.clamped() == self.ptt.clamped() {
            Ok(())
        } else {
            Err(ControllerError::StartStateMismatch)
        }
    }

    /// Pipeline'ı **istenen medya durumuyla** başlatır ve bağlar (REVIEW T005-N6): thread'ler
    /// ilk örnekten itibaren susturulmuş/sağır başlar; `start` ile `attach` arasında ses
    /// gitmez. Yeniden başlatmada da son istenen durum kullanılır. Bağlı pipeline varsa önce
    /// durdurulur.
    pub fn start_pipeline(
        &mut self,
        backend: &mut dyn DeviceBackend,
        channels: sv_core::net::transport::DatagramChannels,
        net_wake: Option<std::sync::Arc<dyn sv_core::signal::WakeSignal>>,
        mut cfg: PipelineConfig,
    ) -> Result<(), ControllerError> {
        self.stop_pipeline();
        cfg.media = self.media_start();
        cfg.ptt = self.ptt;
        // Cihaz açılmadan önce (yukarıda yapılandırma denetleyiciden kuruldu; savunma).
        self.check_start_config(&cfg)?;
        let p =
            Pipeline::start(backend, channels, net_wake, cfg).map_err(ControllerError::Pipeline)?;
        self.attach(p)
    }

    /// TX zinciri kurucusunu kaydeder ve (pipeline bağlıysa) hemen uygular.
    pub fn set_tx_chain_factory(&mut self, f: TxChainFactory) -> Result<(), ControllerError> {
        self.tx_chain_factory = Some(f);
        self.dirty.tx_chain = true;
        self.flush_dirty()
    }

    /// RX zinciri kurucusunu kaydeder ve hemen uygular.
    pub fn set_rx_chain_factory(&mut self, f: RxChainFactory) -> Result<(), ControllerError> {
        self.rx_chain_factory = Some(f);
        self.dirty.rx_chain = true;
        self.flush_dirty()
    }

    /// Jitter politikası kurucusunu kaydeder ve hemen uygular. Denetleyici son kurucuyu
    /// tutar; RX yeniden başlayınca politika bununla yeniden kurulur.
    pub fn set_jitter_policy_factory(
        &mut self,
        f: JitterPolicyFactory,
    ) -> Result<(), ControllerError> {
        self.jitter_factory = Some(f);
        self.dirty.jitter = true;
        self.flush_dirty()
    }

    /// İstenen ve uygulanan medya durumu (UI göstergesi bunu kullanır).
    pub fn media_status(&self) -> MediaStatus {
        let requested_tx_muted = self.effective_tx_muted();
        // N5: önce sayaçlar (Acquire), sonra bitler: sayaçlar eşitse bitler son komutu yansıtır.
        let in_sync = self.pipeline.as_ref().is_some_and(Pipeline::media_in_sync);
        let applied = self
            .pipeline
            .as_ref()
            .map(|p| p.metrics().applied_media())
            .unwrap_or_default();
        let pending = self.dirty.media || self.dirty.ptt_release || self.dirty.ptt_config;
        let confirmed = self.pipeline.is_some()
            && in_sync
            && !pending
            && applied.tx_muted == requested_tx_muted
            && applied.tx_deafened == self.user_deafened
            && applied.rx_deafened == self.user_deafened;
        MediaStatus {
            user_muted: self.user_muted,
            user_deafened: self.user_deafened,
            requested_tx_muted,
            applied,
            pending,
            confirmed,
        }
    }

    /// PTT yapılandırması (T005-D2). Denetleyicide tutulur ve [`Self::start_pipeline`]'da
    /// başlangıç durumuna yazılır (PTT kullanıcısında mikrofon açık başlamaz). Bağlı
    /// pipeline'a `SetPtt` gönderilir; kuyruk doluysa kirli kalır ve `poll` yeniden dener.
    pub fn set_ptt_config(&mut self, cfg: PttConfig) -> Result<(), ControllerError> {
        // T022: geçici durumda ayar değişirse açık pencere kapısı kapanır (kapalı-güvenli;
        // yeniden basmak gerekir). Önce susturma gider, sonra yeni PTT ayarı; düğmenin bastığı
        // PTT kapısı da bırakılır (yeni ayar da PTT ise basılı kalmasın).
        if self.provisional == Some(true) {
            self.provisional = Some(false);
            self.dirty.media = true;
            self.dirty.ptt_release |= self.ptt.enabled;
        }
        self.ptt = cfg.clamped();
        self.dirty.ptt_config = true;
        self.flush_dirty()
    }

    /// Geçerli PTT yapılandırması.
    pub const fn ptt_config(&self) -> PttConfig {
        self.ptt
    }

    /// PTT kapısı (T011'in Raw Input yolu). **Bırakma** kuyruğa giremezse kirli işaretlenir
    /// ve `poll` ulaşana kadar yeniden dener; **basma** yeniden denenmez (geç açılan mikrofon
    /// kapalı-güvenli değildir). Bekleyen bırakma varken basma önce bırakmayı gönderir (sıra
    /// korunur).
    ///
    /// T022: geçici durumda (ilk eşleşme, SAS onaylanmadı) genel bas-konuş tuşu **yok
    /// sayılır**: mikrofonu yalnız pencere düğmesi açar ([`Self::set_provisional_talk`]).
    pub fn set_ptt_gate(&mut self, pressed: bool) -> Result<(), ControllerError> {
        if self.provisional.is_some() {
            return Ok(());
        }
        self.ptt_gate_to_pipeline(pressed)
    }

    /// PTT kapısını pipeline'a verir (genel tuş ve T022 pencere düğmesi ortak yolu).
    fn ptt_gate_to_pipeline(&mut self, pressed: bool) -> Result<(), ControllerError> {
        let Some(p) = self.pipeline.as_mut() else {
            return Ok(());
        };
        if pressed {
            if self.dirty.ptt_release {
                p.send(PipelineCommand::PttGate(false))
                    .map_err(|_| ControllerError::PipelineBusy)?;
                self.dirty.ptt_release = false;
            }
            p.send(PipelineCommand::PttGate(true))
                .map_err(|_| ControllerError::PipelineBusy)
        } else if p.send(PipelineCommand::PttGate(false)).is_ok() {
            self.dirty.ptt_release = false;
            Ok(())
        } else {
            self.dirty.ptt_release = true;
            Err(ControllerError::PipelineBusy)
        }
    }

    /// Pipeline'ı durdurur (akışlar, thread'ler).
    pub fn stop_pipeline(&mut self) {
        if let Some(p) = self.pipeline.take() {
            p.shutdown();
        }
        self.last_report = None;
    }

    /// Bağlı pipeline.
    pub fn pipeline(&self) -> Option<&Pipeline> {
        self.pipeline.as_ref()
    }

    /// Bağlı pipeline (değiştirilebilir).
    pub fn pipeline_mut(&mut self) -> Option<&mut Pipeline> {
        self.pipeline.as_mut()
    }

    /// Kullanıcı susturdu mu.
    pub const fn user_muted(&self) -> bool {
        self.user_muted
    }

    /// Kullanıcı sağırlaştırdı mı.
    pub const fn user_deafened(&self) -> bool {
        self.user_deafened
    }

    /// Eşin bildirdiği (susturma, sağırlık).
    pub const fn peer_media(&self) -> (bool, bool) {
        (self.peer_muted, self.peer_deafened)
    }

    /// Seçili NS kipi (zinciri T008 kurar).
    pub const fn ns_mode(&self) -> NsMode {
        self.ns_mode
    }

    /// Gönderim fiilen kapalı mı (kullanıcı susturdu/sağırlaştırdı, eş sağır ya da T022
    /// geçici durum kapısı kapalı).
    pub const fn effective_tx_muted(&self) -> bool {
        self.user_muted || self.peer_deafened || matches!(self.provisional, Some(false))
    }

    /// T022 kapısının durumu: `None` geçici durum yok; `Some(açık)`.
    pub const fn provisional_gate(&self) -> Option<bool> {
        self.provisional
    }

    /// T022: geçici duruma giriş (`true`) ya da çıkış (`false`). Girişte kapı **kapalı**
    /// kurulur (açık olsa da; yeni geçici oturum her zaman kapalı başlar). Çıkışta kapı
    /// kavramı kalkar ve kullanıcının susturma/PTT durumu aynen uygulanır; pencere düğmesinin
    /// bastığı PTT kapısı bırakılır. Pipeline'a ulaşmayan komut kirli kalır, `poll` yeniden
    /// dener (önce susturma, kapalı-güvenli).
    pub fn set_provisional(&mut self, on: bool) -> Result<(), ControllerError> {
        let was_open = self.provisional == Some(true);
        if on {
            self.provisional = Some(false);
            // Önce susturma, sonra (basılıysa) PTT bırakma.
            let media = self.push_media_to_pipeline();
            let ptt = self.release_window_ptt(was_open);
            media.and(ptt)
        } else {
            if self.provisional.take().is_none() {
                return Ok(());
            }
            // Önce düğmenin bastığı PTT bırakılır, sonra normal susturma durumu: PTT
            // kullanıcısında mikrofon onaydan sonra tuşa basılana kadar kapalı kalır.
            let ptt = self.release_window_ptt(was_open);
            let media = self.push_media_to_pipeline();
            ptt.and(media)
        }
    }

    /// T022: pencere içindeki "basılı tut, konuş" düğmesi. Yalnız geçici durumda etkilidir
    /// (başka durumda yok sayılır). Açarken önce susturma kalkar (kullanıcı susturduysa ya da
    /// sağırlaştırdıysa gönderim yine kapalı kalır), PTT kipinde sonra PTT kapısı basılır;
    /// kapatırken önce susturma gelir, sonra PTT bırakılır. Basma yeniden denenmez (PTT
    /// kuralı); bırakma ve susturma ulaşana kadar `poll`da yeniden denenir.
    pub fn set_provisional_talk(&mut self, talk: bool) -> Result<(), ControllerError> {
        match (self.provisional, talk) {
            (Some(false), true) => {
                self.provisional = Some(true);
                let media = self.push_media_to_pipeline();
                let ptt = if self.ptt.enabled && self.pipeline.is_some() {
                    self.ptt_gate_to_pipeline(true)
                } else {
                    Ok(())
                };
                media.and(ptt)
            }
            (Some(true), false) => {
                self.provisional = Some(false);
                let media = self.push_media_to_pipeline();
                let ptt = self.release_window_ptt(true);
                media.and(ptt)
            }
            _ => Ok(()),
        }
    }

    /// Pencere düğmesinin bastığı PTT kapısını bırakır (PTT kipinde ve düğme açıktıysa).
    fn release_window_ptt(&mut self, was_open: bool) -> Result<(), ControllerError> {
        if was_open && self.ptt.enabled {
            self.ptt_gate_to_pipeline(false)
        } else {
            Ok(())
        }
    }

    /// Tek giriş noktası. Oturum katmanına ait girdiler [`Unhandled`] olarak geri döner.
    pub fn handle(
        &mut self,
        input: ControllerInput,
        transport: Option<&mut dyn Transport>,
        backend: Option<&mut dyn DeviceBackend>,
    ) -> Result<Option<Unhandled>, ControllerError> {
        match input {
            ControllerInput::Session(cmd) => self.handle_session(cmd, transport),
            ControllerInput::Transport(ev) => {
                Ok(self.handle_transport(ev).map(Unhandled::Transport))
            }
            ControllerInput::Engine(ev) => {
                self.handle_engine(ev, backend)?;
                Ok(None)
            }
        }
    }

    /// Oturum komutu: medya komutları burada işlenir, diğerleri geri verilir.
    pub fn handle_session(
        &mut self,
        cmd: SessionCommand,
        transport: Option<&mut dyn Transport>,
    ) -> Result<Option<Unhandled>, ControllerError> {
        match cmd {
            SessionCommand::SetMuted(m) => {
                self.user_muted = m;
                // Pipeline'a ulaşmazsa kirli kalır (`poll` yeniden dener); eşe niyet yine
                // bildirilir. Hata UI'a "uygulanıyor" olarak döner (`media_status`).
                let pushed = self.push_media_to_pipeline();
                Self::announce(transport, self.user_muted, self.user_deafened)?;
                pushed.map(|()| None)
            }
            SessionCommand::SetDeafened(d) => {
                self.user_deafened = d;
                let pushed = self.push_media_to_pipeline();
                Self::announce(transport, self.user_muted, self.user_deafened)?;
                pushed.map(|()| None)
            }
            SessionCommand::SetNsMode(mode) => {
                // Zinciri T008'in kurucusu kurar (kayıtlıysa); yoksa yalnız seçim tutulur.
                if self.ns_mode != mode {
                    self.ns_mode = mode;
                    if self.tx_chain_factory.is_some() {
                        self.dirty.tx_chain = true;
                        self.flush_dirty()?;
                    }
                }
                Ok(None)
            }
            other => Ok(Some(Unhandled::Session(other))),
        }
    }

    fn announce(
        transport: Option<&mut dyn Transport>,
        muted: bool,
        deafened: bool,
    ) -> Result<(), ControllerError> {
        if let Some(t) = transport {
            t.send_control(&ControlMessage::MediaState { muted, deafened })
                .map_err(ControllerError::Transport)?;
        }
        Ok(())
    }

    /// Bağlantı kurulunca karşıya güncel medya durumunu bildirir.
    pub fn announce_media_state(
        &self,
        transport: &mut dyn Transport,
    ) -> Result<(), ControllerError> {
        Self::announce(Some(transport), self.user_muted, self.user_deafened)
    }

    /// Medya durumunu pipeline'a gönderir; ulaşmazsa kirli işaretler (komutlar idempotent:
    /// yeniden denemede ikisi de yeniden gönderilir).
    fn push_media_to_pipeline(&mut self) -> Result<(), ControllerError> {
        self.dirty.media = true;
        self.flush_media()
    }

    fn flush_media(&mut self) -> Result<(), ControllerError> {
        if !self.dirty.media {
            return Ok(());
        }
        let muted = self.effective_tx_muted();
        let deafened = self.user_deafened;
        let Some(p) = self.pipeline.as_mut() else {
            // Pipeline yok: `attach` uygular.
            self.dirty.media = false;
            return Ok(());
        };
        p.send(PipelineCommand::SetMuted(muted))
            .map_err(|_| ControllerError::PipelineBusy)?;
        p.send(PipelineCommand::SetDeafened(deafened))
            .map_err(|_| ControllerError::PipelineBusy)?;
        self.dirty.media = false;
        Ok(())
    }

    fn flush_ptt_release(&mut self) -> Result<(), ControllerError> {
        if !self.dirty.ptt_release {
            return Ok(());
        }
        let Some(p) = self.pipeline.as_mut() else {
            self.dirty.ptt_release = false;
            return Ok(());
        };
        p.send(PipelineCommand::PttGate(false))
            .map_err(|_| ControllerError::PipelineBusy)?;
        self.dirty.ptt_release = false;
        Ok(())
    }

    fn flush_ptt_config(&mut self) -> Result<(), ControllerError> {
        if !self.dirty.ptt_config {
            return Ok(());
        }
        let Some(p) = self.pipeline.as_mut() else {
            // Pipeline yok: `start_pipeline` başlangıç durumuna yazar.
            self.dirty.ptt_config = false;
            return Ok(());
        };
        p.send(PipelineCommand::SetPtt(self.ptt))
            .map_err(|_| ControllerError::PipelineBusy)?;
        self.dirty.ptt_config = false;
        Ok(())
    }

    fn flush_tx_chain(&mut self) -> Result<(), ControllerError> {
        if !self.dirty.tx_chain {
            return Ok(());
        }
        let (Some(p), Some(f)) = (self.pipeline.as_mut(), self.tx_chain_factory.as_mut()) else {
            // Pipeline yoksa `attach` uygular; kurucu yoksa yapılacak iş yok.
            self.dirty.tx_chain = false;
            return Ok(());
        };
        // Önceki okuyucu eski zincirle düştü (ya da hiç alınmadı): yeni halka.
        let mut aec_reference = p.take_aec_reference();
        if aec_reference.is_none() && p.aec_reference_enabled() {
            p.renew_aec_reference().map_err(ControllerError::Pipeline)?;
            aec_reference = p.take_aec_reference();
        }
        let ctx = TxChainContext {
            ns_mode: self.ns_mode,
            aec_reference,
            after_restart: self.tx_after_restart,
        };
        if let Some(chain) = f(ctx) {
            // Doluysa zincir (ve okuyucusu) burada, RT dışında düşer; yeniden denemede
            // yeniden kurulur.
            p.send(PipelineCommand::ReplaceTxChain(chain))
                .map_err(|_| ControllerError::PipelineBusy)?;
        }
        self.dirty.tx_chain = false;
        self.tx_after_restart = false;
        Ok(())
    }

    fn flush_rx_chain(&mut self) -> Result<(), ControllerError> {
        if !self.dirty.rx_chain {
            return Ok(());
        }
        let (Some(p), Some(f)) = (self.pipeline.as_mut(), self.rx_chain_factory.as_mut()) else {
            self.dirty.rx_chain = false;
            return Ok(());
        };
        if let Some(chain) = f(self.rx_after_restart) {
            p.send(PipelineCommand::ReplaceRxChain(chain))
                .map_err(|_| ControllerError::PipelineBusy)?;
        }
        self.dirty.rx_chain = false;
        Ok(())
    }

    fn flush_jitter(&mut self) -> Result<(), ControllerError> {
        if !self.dirty.jitter {
            return Ok(());
        }
        let (Some(p), Some(f)) = (self.pipeline.as_mut(), self.jitter_factory.as_mut()) else {
            self.dirty.jitter = false;
            return Ok(());
        };
        p.send(PipelineCommand::ReplaceJitterPolicy(f(
            self.rx_after_restart
        )))
        .map_err(|_| ControllerError::PipelineBusy)?;
        self.dirty.jitter = false;
        Ok(())
    }

    /// Kirli her şeyi gizlilik önceliğiyle göndermeyi dener: önce medya ve PTT bırakma,
    /// sonra zincirler. İlk hata döner; kalanlar kirli kalır.
    fn flush_dirty(&mut self) -> Result<(), ControllerError> {
        let media = self.flush_media();
        let ptt_cfg = self.flush_ptt_config();
        let ptt = self.flush_ptt_release();
        let tx = self.flush_tx_chain();
        let rx = self.flush_rx_chain();
        let jitter = self.flush_jitter();
        if !self.dirty.rx_chain && !self.dirty.jitter {
            self.rx_after_restart = false;
        }
        media.and(ptt_cfg).and(ptt).and(tx).and(rx).and(jitter)
    }

    /// Bekleyen (kirli) bir komut var mı.
    pub const fn has_pending(&self) -> bool {
        let d = self.dirty;
        d.media || d.ptt_release || d.ptt_config || d.tx_chain || d.rx_chain || d.jitter
    }

    /// Transport olayı: medya/NS durumu burada işlenir, diğerleri geri verilir.
    pub fn handle_transport(&mut self, ev: TransportEvent) -> Option<TransportEvent> {
        match ev {
            TransportEvent::Control(ControlMessage::MediaState { muted, deafened }) => {
                let was_deaf = self.peer_deafened;
                self.peer_muted = muted;
                self.peer_deafened = deafened;
                self.emit(EngineEvent::PeerMediaState { muted, deafened });
                if was_deaf != deafened {
                    // Kuyruk doluysa kirli kalır; sonraki `poll` yeniden dener.
                    let _ = self.push_media_to_pipeline();
                }
                None
            }
            TransportEvent::Control(ControlMessage::NsState { applied }) => {
                self.emit(EngineEvent::PeerNsState { applied });
                None
            }
            other => Some(other),
        }
    }

    /// Platform/cihaz olayı: cihaz kaybı ve varsayılan değişiminde akış yeniden açılır.
    /// Olay UI'ya da iletilir.
    pub fn handle_engine(
        &mut self,
        ev: EngineEvent,
        backend: Option<&mut dyn DeviceBackend>,
    ) -> Result<(), ControllerError> {
        let reopen = match ev {
            EngineEvent::AudioDevice {
                direction,
                change:
                    DeviceChange::Removed | DeviceChange::DefaultChanged | DeviceChange::FormatChanged,
            }
            | EngineEvent::AudioStreamLost { direction } => Some(direction),
            _ => None,
        };
        self.emit(ev);
        if let (Some(direction), Some(backend)) = (reopen, backend) {
            self.reopen(direction, backend)?;
        }
        Ok(())
    }

    /// Cihaz akışını yeniden açar; durum değişimlerini UI'ya bildirir.
    pub fn reopen(
        &mut self,
        direction: Direction,
        backend: &mut dyn DeviceBackend,
    ) -> Result<(), ControllerError> {
        let Some(p) = self.pipeline.as_mut() else {
            return Ok(());
        };
        let result = p.reopen(direction, backend);
        let new_reference =
            result.is_ok() && direction == Direction::Render && p.aec_reference_enabled();
        self.emit(EngineEvent::AudioDeviceStateChanged {
            direction,
            state: AudioDeviceState::Reopening,
        });
        if new_reference && self.tx_chain_factory.is_some() {
            // N2: yeni render akışının yeni referans halkası var; eski okuyucu (TX zincirinde)
            // artık blok almaz. Zincir yeni okuyucuyla yeniden kurulur; kuyruk doluysa kirli
            // kalır ve `poll` yeniden dener.
            self.dirty.tx_chain = true;
            let _ = self.flush_dirty();
        }
        let state = if result.is_ok() {
            AudioDeviceState::Ok
        } else {
            AudioDeviceState::Missing
        };
        self.emit(EngineEvent::AudioDeviceStateChanged { direction, state });
        result.map_err(ControllerError::Pipeline)
    }

    /// Periyodik bakım (UI karesi ya da zamanlayıcıyla, RT dışı): pipeline olaylarını
    /// `EngineEvent`'e çevirir, geri dönen nesneleri düşürür, yeniden başlayan thread'in
    /// zincir/politikasını yeniden kurar ve kirli komutları yeniden gönderir.
    pub fn poll(&mut self) {
        let mut restarted = [None, None];
        if let Some(p) = self.pipeline.as_mut() {
            p.collect_returned();
            let mut i = 0usize;
            while let Some(ev) = p.poll_event() {
                match ev {
                    PipelineEvent::Restarted { thread, restarts } => {
                        if let Some(slot) = restarted.get_mut(i % 2) {
                            *slot = Some((thread, restarts));
                        }
                        i = i.saturating_add(1);
                        self.restarts_total = self.restarts_total.saturating_add(1);
                        tracing::warn!(?thread, restarts, "pipeline thread restarted after panic");
                    }
                    PipelineEvent::GaveUp { thread } => {
                        tracing::error!(?thread, "pipeline thread restart budget exhausted");
                    }
                    PipelineEvent::CoreInitFailed { thread } => {
                        tracing::error!(?thread, "pipeline core init failed");
                    }
                }
            }
        }
        for (thread, restarts) in restarted.into_iter().flatten() {
            // Yeniden kurulan çekirdek varsayılan zincir/politikayla başlar: son kurucular
            // yeniden uygulanır (kalıcı medya durumu TX/RX durumunda korunur).
            match thread {
                PipelineThread::Tx => {
                    self.tx_after_restart = true;
                    self.dirty.tx_chain |= self.tx_chain_factory.is_some();
                }
                PipelineThread::Rx => {
                    self.rx_after_restart = true;
                    self.dirty.rx_chain |= self.rx_chain_factory.is_some();
                    self.dirty.jitter |= self.jitter_factory.is_some();
                }
            }
            self.emit(EngineEvent::PipelineRestarted { thread, restarts });
        }
        // Kuyruk doluysa kirli kalır; sonraki `poll` yeniden dener.
        let _ = self.flush_dirty();
    }

    /// UI'ya giden sıradaki olay.
    pub fn next_event(&mut self) -> Option<EngineEvent> {
        self.outbox.pop_front()
    }

    /// Dolu kuyruk yüzünden atılan UI olayı.
    pub const fn outbox_dropped(&self) -> u64 {
        self.outbox_dropped
    }

    fn emit(&mut self, ev: EngineEvent) {
        if self.outbox.len() >= OUTBOX_CAPACITY {
            let _ = self.outbox.pop_front();
            self.outbox_dropped = self.outbox_dropped.saturating_add(1);
        }
        self.outbox.push_back(ev);
    }

    /// Görüşme metrikleri anlık görüntüsü.
    pub fn call_metrics(&self, path: PathStats) -> CallMetrics {
        let Some(p) = self.pipeline.as_ref() else {
            return CallMetrics {
                path,
                ..CallMetrics::default()
            };
        };
        let s = p.snapshot();
        CallMetrics {
            tx_frames: s.tx_frames,
            rx_frames: s.rx_frames,
            rx_lost: s.rx_concealed.saturating_add(s.rx_fec_recovered),
            rx_late: s.rx_late,
            rx_concealed: s.rx_concealed,
            rx_fec_recovered: s.rx_fec_recovered,
            jitter_target_ms: s.jitter_target_ms,
            jitter_depth_ms: s.jitter_depth_ms,
            encoder_bitrate_bps: s.encoder_bitrate_bps,
            tx_dropped_queue_full: s.tx_dropped_queue_full,
            capture_stale_samples_dropped: s.capture_stale_samples,
            tx_deadline_misses: s.tx_hist.deadline_misses,
            rx_deadline_misses: s.rx_hist.deadline_misses,
            pipeline_restarts: s.tx_restarts.saturating_add(s.rx_restarts),
            capture: p.stream_counters(Direction::Capture).unwrap_or_default(),
            render: p.stream_counters(Direction::Render).unwrap_or_default(),
            path,
        }
    }

    /// Rapor aralığı dolduysa alıcı raporu üretir: `(sıra, rapor)`. Gönderim çağıranındır
    /// (`QuicTransport::send_receiver_report`). İlk çağrı yalnız taban alır.
    pub fn receiver_report(&mut self, now: Instant) -> Option<(u16, ReceiverReport)> {
        let snap = self.pipeline.as_ref()?.snapshot();
        let Some((t0, prev)) = self.last_report else {
            self.last_report = Some((now, snap));
            return None;
        };
        let elapsed = now.saturating_duration_since(t0);
        if elapsed < REPORT_INTERVAL {
            return None;
        }
        self.last_report = Some((now, snap));
        let report = build_receiver_report(&prev, &snap, elapsed);
        let seq = self.report_seq;
        self.report_seq = seq.wrapping_add(1);
        Some((seq, report))
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.stop_pipeline();
    }
}

fn sat16(v: u64) -> u16 {
    u16::try_from(v).unwrap_or(u16::MAX)
}

/// İki anlık görüntü arasındaki farktan alıcı raporu kurar (alanlar `u16`'ya doyar).
pub fn build_receiver_report(
    prev: &PipelineSnapshot,
    now: &PipelineSnapshot,
    interval: Duration,
) -> ReceiverReport {
    let d = |a: u64, b: u64| a.saturating_sub(b);
    let played = d(now.rx_played, prev.rx_played);
    let concealed = d(now.rx_concealed, prev.rx_concealed);
    let fec = d(now.rx_fec_recovered, prev.rx_fec_recovered);
    let late = d(now.rx_late, prev.rx_late);
    let interval_ms = u64::try_from(interval.as_millis())
        .unwrap_or(u64::MAX)
        .min(u64::from(ReceiverReport::MAX_INTERVAL_MS));
    ReceiverReport {
        interval_ms: sat16(interval_ms),
        expected: sat16(played.saturating_add(concealed).saturating_add(fec)),
        received: sat16(d(now.rx_received, prev.rx_received)),
        late: sat16(late),
        concealed: sat16(concealed),
        fec_recovered: sat16(fec),
        jitter_ms: sat16(u64::from(now.jitter_us / 1000)),
        buffer_depth_ms: sat16(u64::from(now.jitter_depth_ms)),
    }
}

/// `NetError` → kullanıcıya gösterilecek sade Türkçe metin (T004-D12). Adres, anahtar,
/// davet ya da ham hata metni içermez.
pub fn describe_net_error(e: &NetError) -> &'static str {
    match e {
        NetError::Crypto | NetError::Config => {
            "Bağlantı ayarlarında bir sorun var. Uygulamayı yeniden başlatmayı dene."
        }
        NetError::Io(_) => "Ağ bağlantısı kullanılamıyor. İnternet bağlantını kontrol et.",
        NetError::ConnectFailed | NetError::Timeout => {
            "Karşı tarafa ulaşılamadı. Uygulamanın açık olduğundan ve internetin çalıştığından emin ol; güvenlik duvarı engelliyor olabilir."
        }
        NetError::Closed(_) | NetError::EndpointClosed => "Bağlantı kapandı.",
        NetError::Wire(_) | NetError::ProtocolViolation => {
            "Karşı taraftan anlaşılamayan veri geldi; bağlantı kapatıldı."
        }
        NetError::VersionMismatch | NetError::AuthRejected(AuthResultCode::VersionMismatch) => {
            "İki uygulamanın sürümü uyumsuz. İkiniz de güncel sürümü kullanın."
        }
        NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed) => {
            "Bu davet kodu zaten kullanılmış. Yeni bir davet iste."
        }
        NetError::AuthRejected(AuthResultCode::InviteExpired) | NetError::InviteExpired => {
            "Davet kodunun süresi dolmuş. Yeni bir davet iste."
        }
        NetError::AuthRejected(AuthResultCode::InviteRevoked) => {
            "Bu davet artık geçerli değil. Yeni bir davet iste."
        }
        NetError::AuthRejected(AuthResultCode::Busy) => {
            "Karşı taraf şu anda başka bir görüşmede. Biraz sonra yeniden dene."
        }
        NetError::AuthRejected(AuthResultCode::AuthFailed | AuthResultCode::Accepted)
        | NetError::RejectedByPeer => {
            "Karşı taraf bağlantıyı kabul etmedi. Davet kodunu kontrol et."
        }
        NetError::InvalidInvite => "Davet kodu geçersiz. Kodu eksiksiz kopyaladığından emin ol.",
        NetError::PeerKeyMismatch => {
            "Karşı tarafın kimliği beklenenden farklı. Güvenlik için bağlantı kurulmadı."
        }
        _ => "Bağlantı kurulamadı.",
    }
}

/// `AuthRejected(Busy)` sonrası otomatik yeniden deneme için sınırlı bekleme (T004-D11):
/// `attempt` 0'dan başlar; 300 ms, 600 ms, 1,2 s, 2,4 s, sonra 3 s (karşı tarafın kapı
/// yuvası başarısız el sıkışmadan sonra en çok ~3 s dolu kalır); [`BUSY_MAX_ATTEMPTS`]
/// denemeden sonra `None` (vazgeç).
pub fn busy_retry_delay(attempt: u32) -> Option<Duration> {
    if attempt >= BUSY_MAX_ATTEMPTS {
        return None;
    }
    let ms = 300u64 << attempt.min(4);
    Some(Duration::from_millis(ms.min(3_000)))
}

/// `Busy` için en çok otomatik deneme.
pub const BUSY_MAX_ATTEMPTS: u32 = 6;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use sv_core::net::CloseCode;
    use sv_core::net::transport::DatagramChannels;
    use sv_core::redact::PublicKey;
    use sv_core::signal::WakeSignal;

    #[derive(Default)]
    struct FakeTransport {
        sent: Vec<ControlMessage>,
        full: bool,
    }

    impl Transport for FakeTransport {
        fn take_datagram_channels(&mut self) -> Option<DatagramChannels> {
            None
        }
        fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError> {
            if self.full {
                return Err(TransportError::ControlQueueFull);
            }
            self.sent.push(*message);
            Ok(())
        }
        fn poll_event(&mut self) -> Option<TransportEvent> {
            None
        }
        fn set_event_signal(&mut self, _signal: Arc<dyn WakeSignal>) {}
        fn peer_public_key(&self) -> Option<PublicKey> {
            None
        }
        fn path_stats(&self) -> PathStats {
            PathStats::default()
        }
        fn close(&mut self, _code: CloseCode) {}
    }

    #[test]
    fn mute_and_deafen_are_announced_to_peer() {
        let mut c = Controller::new();
        let mut t = FakeTransport::default();
        let r = c
            .handle_session(SessionCommand::SetMuted(true), Some(&mut t))
            .unwrap();
        assert!(r.is_none());
        let r = c
            .handle_session(SessionCommand::SetDeafened(true), Some(&mut t))
            .unwrap();
        assert!(r.is_none());
        assert_eq!(t.sent.len(), 2);
        assert!(matches!(
            t.sent[0],
            ControlMessage::MediaState {
                muted: true,
                deafened: false
            }
        ));
        assert!(matches!(
            t.sent[1],
            ControlMessage::MediaState {
                muted: true,
                deafened: true
            }
        ));
        assert!(c.user_muted() && c.user_deafened());
        t.full = true;
        assert_eq!(
            c.handle_session(SessionCommand::SetMuted(false), Some(&mut t))
                .unwrap_err(),
            ControllerError::Transport(TransportError::ControlQueueFull)
        );
    }

    /// T022: the provisional gate rides on the mute path (`effective_tx_muted`, the pipeline's
    /// start state) without touching the user's mute, PTT setting or the announced `MediaState`.
    #[test]
    fn provisional_gate_uses_the_mute_path_and_is_not_announced() {
        let mut c = Controller::new();
        assert_eq!(c.provisional_gate(), None);
        // Outside the provisional state the talk command does nothing.
        c.set_provisional_talk(true).unwrap();
        assert_eq!(c.provisional_gate(), None);
        assert!(!c.effective_tx_muted());
        c.set_provisional(true).unwrap();
        assert_eq!(c.provisional_gate(), Some(false));
        assert!(c.effective_tx_muted() && c.media_start().muted);
        assert!(!c.user_muted(), "user's mute untouched");
        // Announcements carry the user's choice only.
        let mut t = FakeTransport::default();
        c.announce_media_state(&mut t).unwrap();
        assert!(matches!(
            t.sent[0],
            ControlMessage::MediaState {
                muted: false,
                deafened: false
            }
        ));
        c.set_provisional_talk(true).unwrap();
        assert_eq!(c.provisional_gate(), Some(true));
        assert!(!c.effective_tx_muted());
        // User mute still wins while the gate is open.
        c.handle_session(SessionCommand::SetMuted(true), None)
            .unwrap();
        assert!(c.effective_tx_muted());
        c.handle_session(SessionCommand::SetMuted(false), None)
            .unwrap();
        // Re-entry closes an open gate; leaving restores the normal rule.
        c.set_provisional(true).unwrap();
        assert_eq!(c.provisional_gate(), Some(false));
        c.set_provisional(false).unwrap();
        assert_eq!(c.provisional_gate(), None);
        assert!(!c.effective_tx_muted());
        // A PTT setting change while talking closes the gate; the setting itself is kept.
        let ptt = PttConfig {
            enabled: true,
            ..PttConfig::default()
        };
        c.set_provisional(true).unwrap();
        c.set_provisional_talk(true).unwrap();
        c.set_ptt_config(ptt).unwrap();
        assert_eq!(c.provisional_gate(), Some(false));
        assert_eq!(c.ptt_config(), ptt.clamped());
        // The global PTT key is ignored while provisional (no pipeline here: just no error).
        c.set_ptt_gate(true).unwrap();
        assert!(!c.has_pending());
    }

    #[test]
    fn session_commands_for_other_layers_are_returned() {
        let mut c = Controller::new();
        let r = c.handle_session(SessionCommand::HangUp, None).unwrap();
        assert!(matches!(
            r,
            Some(Unhandled::Session(SessionCommand::HangUp))
        ));
        assert!(
            c.handle_session(SessionCommand::SetNsMode(NsMode::High), None)
                .unwrap()
                .is_none()
        );
        assert_eq!(c.ns_mode(), NsMode::High);
    }

    #[test]
    fn peer_media_and_ns_state_become_engine_events() {
        let mut c = Controller::new();
        let ev = TransportEvent::Control(ControlMessage::MediaState {
            muted: false,
            deafened: true,
        });
        assert!(c.handle_transport(ev).is_none());
        assert!(c.effective_tx_muted(), "eş sağırsa gönderim durur");
        assert!(!c.user_muted(), "kullanıcının susturma durumu değişmez");
        let ns = TransportEvent::Control(ControlMessage::NsState { applied: true });
        assert!(c.handle_transport(ns).is_none());
        assert_eq!(
            c.next_event(),
            Some(EngineEvent::PeerMediaState {
                muted: false,
                deafened: true
            })
        );
        assert_eq!(
            c.next_event(),
            Some(EngineEvent::PeerNsState { applied: true })
        );
        assert_eq!(c.next_event(), None);
        let closed = TransportEvent::Closed {
            code: None,
            by_peer: true,
        };
        assert!(matches!(
            c.handle_transport(closed),
            Some(TransportEvent::Closed { .. })
        ));
    }

    #[test]
    fn outbox_is_bounded_and_drops_oldest() {
        let mut c = Controller::new();
        for i in 0..(OUTBOX_CAPACITY + 5) {
            c.emit(EngineEvent::PeerNsState {
                applied: i % 2 == 0,
            });
        }
        assert_eq!(c.outbox.len(), OUTBOX_CAPACITY);
        assert_eq!(c.outbox_dropped(), 5);
        // En eski 5 olay (0..5) atıldı; ilk kalan 5. olaydır (tek → applied=false).
        assert_eq!(
            c.next_event(),
            Some(EngineEvent::PeerNsState { applied: false })
        );
    }

    #[test]
    fn device_events_are_forwarded_without_pipeline() {
        let mut c = Controller::new();
        let ev = EngineEvent::AudioStreamLost {
            direction: Direction::Render,
        };
        c.handle_engine(ev, None).unwrap();
        assert_eq!(c.next_event(), Some(ev));
    }

    #[test]
    fn receiver_report_from_snapshot_deltas() {
        let prev = PipelineSnapshot {
            rx_played: 100,
            rx_concealed: 2,
            rx_fec_recovered: 1,
            rx_late: 0,
            rx_received: 103,
            ..PipelineSnapshot::default()
        };
        let now = PipelineSnapshot {
            rx_played: 148,
            rx_concealed: 3,
            rx_fec_recovered: 2,
            rx_late: 1,
            rx_received: 152,
            jitter_us: 4_900,
            jitter_depth_ms: 40,
            ..PipelineSnapshot::default()
        };
        let r = build_receiver_report(&prev, &now, Duration::from_millis(1_000));
        assert_eq!(r.interval_ms, 1_000);
        assert_eq!(r.expected, 50);
        assert_eq!(r.received, 49);
        assert_eq!(r.late, 1);
        assert_eq!(r.concealed, 1);
        assert_eq!(r.fec_recovered, 1);
        assert_eq!(r.jitter_ms, 4);
        assert_eq!(r.buffer_depth_ms, 40);
        let long = build_receiver_report(&prev, &now, Duration::from_secs(60));
        assert_eq!(long.interval_ms, ReceiverReport::MAX_INTERVAL_MS);
    }

    #[test]
    fn net_error_text_has_no_details() {
        let all = [
            NetError::Crypto,
            NetError::Config,
            NetError::Io(std::io::ErrorKind::AddrInUse),
            NetError::ConnectFailed,
            NetError::Closed(Some(CloseCode::Normal)),
            NetError::Timeout,
            NetError::ProtocolViolation,
            NetError::VersionMismatch,
            NetError::AuthRejected(AuthResultCode::Busy),
            NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed),
            NetError::AuthRejected(AuthResultCode::InviteExpired),
            NetError::AuthRejected(AuthResultCode::InviteRevoked),
            NetError::AuthRejected(AuthResultCode::AuthFailed),
            NetError::AuthRejected(AuthResultCode::VersionMismatch),
            NetError::InvalidInvite,
            NetError::InviteExpired,
            NetError::EndpointClosed,
            NetError::PeerKeyMismatch,
            NetError::RejectedByPeer,
        ];
        for e in all {
            let text = describe_net_error(&e);
            assert!(!text.is_empty());
            assert!(!text.contains("net:"), "{text}");
            assert!(!text.chars().any(|ch| ch.is_ascii_digit()), "{text}");
        }
        assert_ne!(
            describe_net_error(&NetError::AuthRejected(AuthResultCode::Busy)),
            describe_net_error(&NetError::ConnectFailed)
        );
    }

    #[test]
    fn media_indicator_warns_after_one_second_unconfirmed() {
        let t0 = Instant::now();
        let mut w = MediaConfirmWatch::default();
        assert_eq!(w.observe(true, t0), MediaIndicator::Applied);
        assert_eq!(w.observe(false, t0), MediaIndicator::Applying);
        assert_eq!(
            w.observe(false, t0 + Duration::from_millis(999)),
            MediaIndicator::Applying
        );
        assert_eq!(
            w.observe(false, t0 + Duration::from_secs(1)),
            MediaIndicator::Unconfirmed
        );
        assert_eq!(
            w.observe(true, t0 + Duration::from_secs(2)),
            MediaIndicator::Applied
        );
        // Onaydan sonra süre yeniden başlar.
        assert_eq!(
            w.observe(false, t0 + Duration::from_secs(3)),
            MediaIndicator::Applying
        );
    }

    #[test]
    fn busy_retry_is_bounded() {
        let delays: Vec<_> = (0..10).map(busy_retry_delay).collect();
        assert_eq!(delays[0], Some(Duration::from_millis(300)));
        assert_eq!(delays[3], Some(Duration::from_millis(2_400)));
        assert_eq!(delays[4], Some(Duration::from_secs(3)));
        assert_eq!(delays[5], Some(Duration::from_secs(3)));
        assert!(
            delays
                .iter()
                .flatten()
                .all(|d| *d <= Duration::from_secs(3))
        );
        assert!(
            delays[BUSY_MAX_ATTEMPTS as usize..]
                .iter()
                .all(Option::is_none)
        );
        let total: Duration = delays.iter().flatten().sum();
        assert!(total <= Duration::from_secs(30), "{total:?}");
    }
}
