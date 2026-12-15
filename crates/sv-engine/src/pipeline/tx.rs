//! TX çekirdeği: yakalama blokları → `TxChain` → 20 ms frame → Opus → datagram → gönderim ucu.
//!
//! Thread'siz sürülebilir ([`TxCore::process`]); pipeline thread'i ve deterministik testler
//! aynı kodu kullanır.
//!
//! ## Gönderim ve susma sözleşmesi (ARCHITECTURE §6, REVIEW T003-D4)
//! - Gönderim koşulu: susturulmamış, sağırlaştırılmamış ve (PTT kapalı ya da PTT basılı ya
//!   da bırakma kuyruğu sürüyor). DTX açıksa encoder'ın DTX frame'i de susmadır.
//! - **Zaman damgası gerçek zamanla ilerler**: her 10 ms blok 480 örnek ilerletir; susmada da.
//! - **Sıra numarası yalnız gönderilen pakette artar**; susmada artmaz.
//! - Susmaya girerken `SILENCE` bayraklı, yüksüz paket bir sıra numarası alır ve aynı sıra
//!   numarası/zaman damgasıyla ardışık frame'lerde toplam [`SILENCE_REPEATS`] kez gönderilir
//!   (kayba dayanıklılık; alıcıda kopyalar `Duplicate` olur).
//! - Yakalama halkasında bayat ses atılırsa (TX takıldı) atılan süre kadar frame **atlanır**:
//!   zaman damgası o kadar ilerler, konuşma sırasında sıra numarası da ilerler (alıcı kayıp
//!   sayar, PLC). Eski ses asla gönderilmez (T001-Y1 TX tarafı).
//!
//! ## PTT
//! Kapı kapalıyken son frame'ler ön-kayıt halkasında tutulur (en çok
//! [`PttConfig::MAX_PREROLL_MS`]). Basınca önce ön-kayıt frame'leri (kendi zaman
//! damgalarıyla, sırayla) kodlanır, sonra güncel frame. Bırakınca `tail_ms` boyunca gönderim
//! sürer, sonra susma sözleşmesi uygulanır.
//!
//! ## Susturma/sağırlık gizlilik kuralı (REVIEW T005-B1)
//! Susturma ya da sağırlık etkinken **yakalanan hiçbir örnek** gönderilmez:
//! - `SetMuted(true)`/`SetDeafened(true)`: PTT kuyruğu biter (`tail_left = 0`), ön-kayıt
//!   temizlenir; susturma sürerken ön-kayıt doldurulmaz.
//! - Bir bloğu susturma sırasında işlenen frame "kirli"dir: gönderilmez, ön-kayda alınmaz
//!   (susturma frame ortasında açılsa da).
//! - Susturma/sağırlık açılınca yakalama halkasında bekleyen birikim (susturma sırasında
//!   yakalanmış olabilir) atılır; atılan süre zaman damgasında ilerler.
//! - Panik kurtarmada da halka boşaltılır ([`TxCore::recover_after_panic`]); kalıcı
//!   susturma durumu [`TxState`]'te korunur.
//! - **Zincir gecikmesi dahil (REVIEW T005-N3):** susturma/sağırlık sırasında `TxChain`'e
//!   gerçek ses değil **sıfır** verilir (aşamalar çağrılmaya devam eder: zaman, AEC referansı
//!   tüketimi ve iç durumları kesintisiz kalır; `TxContext::muted` yine `true`). Zinciri hiç
//!   çağırmamak yerine sıfır seçildi: aşamaların gecikme hatları susturma süresince sessizlikle
//!   dolar ve AEC referans halkası boşaltılmaya devam eder. Susturmadan çıkışta zincirin
//!   [`TxChain::latency_samples`] kadar çıkışı gönderilmez (içeren frame'ler kirli).
//!   `latency_samples` **grup gecikmesidir, kuyruk uzunluğu değildir** (T008-A F4): kısa bir
//!   susturmadan sonra susturma **öncesi** sesin zayıflamış kuyruğu (HPF/NS çınlaması,
//!   ≈ 100 ms) yine gönderilebilir. Susturma **sırasında** yakalanan ses ise hiçbir zaman
//!   gönderilmez: zincire hiç girmez (aşamanın gecikme beyanı yanlış olsa da).
//!
//! - **Açılış kesimi (REVIEW T005-D1):** susturma/sağırlık açılınca TX açılış anının zamanını
//!   (yakalama damgasıyla aynı taban; WASAPI'de mutlak QPC) [`super::front::CaptureCut`]'a
//!   yazar; yakalama ucu `CaptureInfo::qpc_position_100ns` damgası bundan eski paketleri
//!   halkaya **hiç yazmaz**. Cihazın/ses motorunun tamponunda bekleyen, susturma sırasında
//!   yakalanmış ses ne zaman ve hangi aralıklarla gelirse gelsin gönderilmez. Kesim yalnız
//!   damga tabanı biliniyorsa etkindir ([`super::front::CaptureTimebase`]); atılan süre
//!   zaman damgasında ilerler.
//! - **Sezgisel ikinci katman (REVIEW T005-N4):** yakalama thread'i takılıyken susturma
//!   açılırsa komut TX'in canlılık zaman aşımı turunda uygulanır ve halka boştur. Açılışta
//!   halka boşsa ilk gelen birikim ve ardından [`ARRIVAL_FLUSH_HOLD_100NS`] (5 ms) içinde
//!   gelen her şey atılır. Bu katman **garanti değildir**: birikim ≥ 5 ms aralıklı parçalarla
//!   gelirse kalanı geçer. Damgası olmayan (0) paketlerde ve damga tabanı bilinmeyen
//!   arka uçlarda (sahte cihaz) tek koruma budur. Bedel: takılmadan sonra ≤ 1 periyot
//!   susturma sonrası ses de atılır (kapalı-güvenli).

use sv_audio_io::processor::{MonotonicClock, RtClock, elapsed_us};
use sv_codec::encoder::OpusEncoder;
use sv_core::audio::{AudioFrame, BLOCK_10MS, FRAME_20MS};
use sv_core::net::datagram::{AudioFlags, MAX_DATAGRAM_LEN, MAX_OPUS_PAYLOAD, encode_audio};
use sv_core::net::transport::{DatagramSender, SendOutcome};
use sv_core::pipeline::{
    EncoderControl, EncoderParams, NsMode, PipelineCommand, PttConfig, Retired, StageStatus,
    TxChain, TxContext,
};
use sv_core::signal::WakeSignal;
use sv_net::transport::TxQueuePolicy;

use super::PipelineError;
use super::front::{CaptureFrontEnd, flush_denormals};
use super::metrics::PipelineMetrics;

/// Takılı yakalamanın birikimi geldiğinde atma süresi (100 ns; 5 ms). Sezgiseldir (N4):
/// birikim genellikle tek callback'te paket paket yazılır ama bunun garantisi yoktur; asıl
/// koruma damgaya dayalı açılış kesimidir (T005-D1, [`super::front::CaptureCut`]).
pub const ARRIVAL_FLUSH_HOLD_100NS: u64 = 50_000;

/// Susmaya girerken `SILENCE` paketinin toplam gönderim sayısı (ilk + tekrarlar).
pub const SILENCE_REPEATS: u8 = 3;

/// Ön-kayıt halkasındaki en çok frame: [`PttConfig::MAX_PREROLL_MS`] (100 ms) / 20 ms.
pub const PREROLL_FRAMES: usize = (PttConfig::MAX_PREROLL_MS as usize).div_ceil(20);

/// Ağ pompasının ([`TxQueuePolicy`]) **atmayacağı** en çok ön-kayıt frame'i (REVIEW
/// T005-B3). PTT basılınca ön-kayıt frame'leri ve güncel frame aynı TX turunda kuyruğa
/// girer ve pompa tek uyanışta boşaltır; pompa bir uyanışta en çok `target_depth` datagram
/// gönderir (fazlası **en eskiden** atılır) ve en yeni damgadan `max_age_samples`'tan eski
/// olanı atar. Bu yüzden:
/// - derinlik: ön-kayıt + güncel ≤ `target_depth` → ön-kayıt ≤ `target_depth − 1`;
/// - yaş: en eski ön-kaydın yaşı `n × frame` ≤ `max_age_samples`.
///
/// Varsayılan pompa (`target_depth = 3`, 60 ms): 20 ms frame'de 2 frame (40 ms), 10 ms'de
/// 2 frame (20 ms). [`PttConfig::preroll_ms`] bundan büyükse fazlası kullanılmaz.
pub fn preroll_cap_frames(policy: &TxQueuePolicy, frame_samples: usize) -> usize {
    let by_depth = policy.target_depth.max(1) - 1;
    let by_age = (policy.max_age_samples as usize) / frame_samples.max(1);
    by_depth.min(by_age).min(PREROLL_FRAMES)
}

/// TX'in thread yeniden başlatmalarında **korunan** durumu (gizlilik: susturma kaybolmaz;
/// sıra/zaman damgası sürekliliği).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TxState {
    /// Kullanıcı susturdu.
    pub muted: bool,
    /// Kullanıcı sağırlaştırdı (mute uygulanır).
    pub deafened: bool,
    /// PTT ayarı.
    pub ptt: PttConfig,
    /// PTT tuşu basılı.
    pub ptt_pressed: bool,
    /// Etkin encoder parametreleri.
    pub params: EncoderParams,
    /// Sıradaki gönderilecek paketin sıra numarası.
    pub next_seq: u16,
    /// Sıradaki 10 ms bloğun 48 kHz zaman damgası (gerçek zamanla ilerler).
    pub clock: u32,
    /// Ağ pompasının kuyruk politikası (ön-kayıt üst sınırı bundan türetilir; B3).
    pub tx_queue: TxQueuePolicy,
}

impl TxState {
    /// Başlangıç durumu.
    pub fn new(params: EncoderParams, ptt: PttConfig) -> Self {
        Self {
            muted: false,
            deafened: false,
            ptt: ptt.clamped(),
            ptt_pressed: false,
            params,
            next_seq: 0,
            clock: 0,
            tx_queue: TxQueuePolicy::default(),
        }
    }

    /// Ağ pompasının politikasını bildirir (varsayılan: `TxQueuePolicy::default()`).
    #[must_use]
    pub const fn with_tx_queue(mut self, tx_queue: TxQueuePolicy) -> Self {
        self.tx_queue = tx_queue;
        self
    }

    /// Başlangıç medya durumunu uygular (N6; kapalı-güvenli başlangıç).
    #[must_use]
    pub const fn with_media(mut self, media: super::MediaStart) -> Self {
        self.muted = media.muted;
        self.deafened = media.deafened;
        self.ptt_pressed = media.ptt_pressed && self.ptt.enabled;
        self
    }

    /// Etkin ön-kayıt (ms): ayar, pompanın atmayacağı üst sınırla kırpılmış.
    pub fn effective_preroll_ms(&self) -> u32 {
        let frame_ms = self.params.frame.millis().max(1);
        let want = u32::from(self.ptt.preroll_ms).div_ceil(frame_ms);
        let cap = preroll_cap_frames(&self.tx_queue, self.params.frame.samples()) as u32;
        want.min(cap).saturating_mul(frame_ms)
    }

    fn gate_open(&self, tail_left: u32) -> bool {
        !self.ptt.enabled || self.ptt_pressed || tail_left > 0
    }

    fn wants_send(&self, tail_left: u32) -> bool {
        !self.muted && !self.deafened && self.gate_open(tail_left)
    }
}

/// TX'in sıcak yol uçları; thread yeniden başlatmalarında korunur.
pub struct TxIo {
    /// Yakalama ucu.
    pub front: Box<CaptureFrontEnd>,
    /// Datagram gönderim ucu (SPSC üretici).
    pub sender: Box<dyn DatagramSender>,
    /// Ağ pompasını uyandırma (frame başına en çok bir kez; onaylı istisna). `None`: pompa
    /// kendi yoklamasıyla (2 ms) çalışır.
    pub net_wake: Option<std::sync::Arc<dyn WakeSignal>>,
}

impl core::fmt::Debug for TxIo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TxIo")
            .field("front", &self.front)
            .field("net_wake", &self.net_wake.is_some())
            .finish_non_exhaustive()
    }
}

/// [`TxCore::apply_command`] sonucu.
#[derive(Debug)]
pub enum TxCommandOutcome {
    /// Uygulandı.
    Applied,
    /// Uygulandı; eski nesne RT dışına geri gönderilmeli.
    Retire(Retired),
    /// TX'e ait değil; komut olduğu gibi geri verilir (RT thread'inde düşürülmez).
    NotForTx(PipelineCommand),
    /// Durdurma isteği.
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Talking,
    Silent { repeats_left: u8, seq: u16, ts: u32 },
}

/// Bir `process` turunun özeti.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TxCycle {
    /// İşlenen 10 ms blok.
    pub blocks: u32,
    /// Tamamlanan frame.
    pub frames: u32,
    /// Kuyruğa alınan datagram.
    pub queued: u32,
}

/// TX çekirdeği (kodlayıcı, aşama zinciri, frame biriktirici, susma/PTT durumu).
pub struct TxCore {
    chain: Box<TxChain>,
    encoder: OpusEncoder,
    block: AudioFrame,
    frame: Box<[f32]>,
    frame_len: usize,
    frame_ts: u32,
    frame_ns: bool,
    payload: Box<[u8]>,
    datagram: Box<[u8]>,
    preroll: Box<[f32]>,
    preroll_ts: [u32; PREROLL_FRAMES],
    preroll_ns: [bool; PREROLL_FRAMES],
    preroll_head: usize,
    preroll_len: usize,
    preroll_frame_samples: usize,
    phase: Phase,
    tail_left: u32,
    /// Geçerli frame'in bir bloğu susturma/sağırlık sırasında işlendi: gönderilmez.
    frame_muted: bool,
    /// Susturma açıldı: sıradaki turda yakalama birikimi atılır.
    flush_capture: bool,
    /// Susturma açılışında halka boştu (yakalama takılı): sonradan gelen ilk birikim atılır
    /// (N4).
    flush_on_arrival: bool,
    /// Bu saate (100 ns) kadar gelen yakalama da atılır (birikimin geri kalanı; N4).
    flush_hold_until: u64,
    /// Son susturma/sağırlık açılışından beri zincire verilen gerçek örnek sayısı (doygun;
    /// hiç susturulmadıysa `u32::MAX`). Bu sayı zincirin **o anki** gecikmesinden küçükken
    /// çıkış gönderilmez (N3). Gecikme kipe bağlıdır (T008-B1 düzeltme 1: `Güçlü` 814,
    /// diğerleri 334 örnek) ve her blokta yeniden okunur: susturma açıldıktan hemen sonra
    /// `Güçlü`'ye geçilirse bekleme uzar, susturma öncesi ses daha uzun hattan da çıkmaz.
    since_unmute: u32,
    pending_params: Option<EncoderParams>,
    clock: MonotonicClock,
    frame_cost_us: u32,
}

impl core::fmt::Debug for TxCore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TxCore")
            .field("phase", &self.phase)
            .field("frame_len", &self.frame_len)
            .field("tail_left", &self.tail_left)
            .finish_non_exhaustive()
    }
}

impl TxCore {
    /// Kurar (RT dışında; libopus ve tamponlar burada ayrılır). Zincir boş (geçirgen) başlar.
    pub fn new(state: &TxState) -> Result<Self, PipelineError> {
        let encoder = OpusEncoder::new(&state.params).map_err(PipelineError::Codec)?;
        let block = AudioFrame::silence(BLOCK_10MS).map_err(|_| PipelineError::Internal)?;
        Ok(Self {
            chain: Box::new(TxChain::new()),
            encoder,
            block,
            frame: vec![0.0; FRAME_20MS].into_boxed_slice(),
            frame_len: 0,
            frame_ts: 0,
            frame_ns: false,
            payload: vec![0; MAX_OPUS_PAYLOAD].into_boxed_slice(),
            datagram: vec![0; MAX_DATAGRAM_LEN].into_boxed_slice(),
            preroll: vec![0.0; PREROLL_FRAMES * FRAME_20MS].into_boxed_slice(),
            preroll_ts: [0; PREROLL_FRAMES],
            preroll_ns: [false; PREROLL_FRAMES],
            preroll_head: 0,
            preroll_len: 0,
            preroll_frame_samples: 0,
            phase: Phase::Silent {
                repeats_left: 0,
                seq: state.next_seq,
                ts: state.clock,
            },
            tail_left: 0,
            frame_muted: false,
            flush_capture: false,
            flush_on_arrival: false,
            flush_hold_until: 0,
            since_unmute: u32::MAX,
            pending_params: None,
            clock: MonotonicClock::new(),
            frame_cost_us: 0,
        })
    }

    /// Panik kurtarma yolu (RT dışı; pipeline thread'i ve testler aynı kodu kullanır).
    /// Yakalama birikimi atılır: yarıda kalan bir susturma açılışının boşaltması kaybolmuş
    /// olabilir (gizlilik, B1). Zaman damgası atılan süre kadar ilerler. Aynı nedenle
    /// susturma açılış kesimi de şimdiye ilerletilir (T005-D1): kurtarmadan önce yakalanmış,
    /// henüz cihazda bekleyen ses sonradan gelse de yazılmaz (bedel: birkaç ms konuşma).
    pub fn recover_after_panic(io: &mut TxIo) {
        io.front.arm_privacy_cut();
        let _ = io.front.discard_all();
    }

    /// Gizlilik: PTT kuyruğunu bitirir ve ön-kaydı temizler.
    fn close_gate_for_privacy(&mut self) {
        self.tail_left = 0;
        self.preroll_len = 0;
    }

    /// Kodlayıcı gecikmesi (48 kHz örnek; lookahead + zincir).
    pub fn latency_samples(&self) -> u32 {
        self.encoder
            .lookahead_samples()
            .saturating_add(self.chain.latency_samples())
    }

    /// Konuşma (gönderim) evresinde mi.
    pub fn is_talking(&self) -> bool {
        self.phase == Phase::Talking
    }

    /// Komutu uygular. RT güvenli: kutulu nesneler düşürülmez, geri verilir.
    pub fn apply_command(
        &mut self,
        cmd: PipelineCommand,
        state: &mut TxState,
        metrics: &PipelineMetrics,
    ) -> TxCommandOutcome {
        match cmd {
            PipelineCommand::SetMuted(m) => {
                let was = state.muted || state.deafened;
                state.muted = m;
                self.on_privacy_change(was, state);
                TxCommandOutcome::Applied
            }
            PipelineCommand::SetDeafened(d) => {
                let was = state.muted || state.deafened;
                state.deafened = d;
                self.on_privacy_change(was, state);
                TxCommandOutcome::Applied
            }
            PipelineCommand::SetPtt(cfg) => {
                state.ptt = cfg.clamped();
                if !state.ptt.enabled {
                    state.ptt_pressed = false;
                }
                self.close_gate_for_privacy();
                TxCommandOutcome::Applied
            }
            PipelineCommand::PttGate(pressed) => {
                if pressed {
                    state.ptt_pressed = true;
                    self.tail_left = 0;
                } else if state.ptt_pressed {
                    state.ptt_pressed = false;
                    let frame_ms =
                        u32::from(state.ptt.tail_ms).div_ceil(state.params.frame.millis().max(1));
                    self.tail_left = frame_ms;
                }
                TxCommandOutcome::Applied
            }
            PipelineCommand::SetEncoderParams(p) => {
                if p.validate().is_ok() {
                    self.pending_params = Some(p);
                } else {
                    PipelineMetrics::inc(&metrics.tx_param_errors);
                }
                TxCommandOutcome::Applied
            }
            PipelineCommand::ReplaceTxChain(new_chain) => {
                let old = core::mem::replace(&mut self.chain, new_chain);
                TxCommandOutcome::Retire(Retired::TxChain(old))
            }
            PipelineCommand::Shutdown => TxCommandOutcome::Shutdown,
            other => TxCommandOutcome::NotForTx(other),
        }
    }

    /// Susturma/sağırlık geçişi (B1). Kapanırken kapı kapanır; açılırken halka boşaltılır.
    fn on_privacy_change(&mut self, was_silenced: bool, state: &TxState) {
        let now_silenced = state.muted || state.deafened;
        if now_silenced {
            self.close_gate_for_privacy();
        } else if was_silenced {
            self.flush_capture = true;
            // N3: zincirin iç tamponunda susturma öncesinden kalan ses (susturma sırasında
            // zincire yalnız sıfır verilir) susturma sonrası gönderilmez.
            self.since_unmute = 0;
            self.close_gate_for_privacy();
        }
    }

    /// Kullanılabilir tüm yakalama bloklarını işler, tamamlanan frame'leri gönderir; en az bir
    /// datagram kuyruğa alındıysa ağ pompasını **bir kez** uyandırır. RT güvenli.
    pub fn process(
        &mut self,
        io: &mut TxIo,
        state: &mut TxState,
        metrics: &PipelineMetrics,
    ) -> TxCycle {
        let mut cycle = TxCycle::default();
        if self.flush_capture {
            self.flush_capture = false;
            // T005-D1: açılış anı kesimi; damgası bundan eski paketi yakalama ucu yazmaz.
            io.front.arm_privacy_cut();
            let had_input = io.front.has_pending_input();
            let n = io.front.discard_all();
            PipelineMetrics::add(&metrics.tx_unmute_flushed_samples, n as u64);
            // N4: halka boşsa yakalama takılıdır (komut canlılık zaman aşımında uygulandı);
            // cihazın biriktirdiği (susturma sırasında yakalanmış) ses sonradan gelir.
            self.flush_on_arrival = !had_input;
        } else if self.flush_on_arrival && io.front.has_pending_input() {
            self.flush_on_arrival = false;
            let n = io.front.discard_all();
            PipelineMetrics::add(&metrics.tx_unmute_flushed_samples, n as u64);
            // Birikim paket paket yazılır ve TX araya girebilir: kısa süre gelen her şey atılır.
            self.flush_hold_until = self
                .clock
                .now_100ns()
                .saturating_add(ARRIVAL_FLUSH_HOLD_100NS);
        } else if self.flush_hold_until != 0 {
            if self.clock.now_100ns() < self.flush_hold_until {
                let n = io.front.discard_all();
                PipelineMetrics::add(&metrics.tx_unmute_flushed_samples, n as u64);
            } else {
                self.flush_hold_until = 0;
            }
        }
        let stale = io.front.discard_stale();
        if stale > 0 {
            PipelineMetrics::add(&metrics.capture_stale_samples, stale as u64);
        }
        let cut = io.front.take_privacy_cut_dropped();
        if cut > 0 {
            PipelineMetrics::add(&metrics.tx_unmute_flushed_samples, cut);
        }
        loop {
            if self.frame_len == 0 {
                self.on_frame_boundary(io, state, metrics);
            }
            let t0 = self.clock.now_100ns();
            match io.front.next_block(self.block.as_mut_slice()) {
                Ok(true) => {}
                Ok(false) => break,
                Err(_) => {
                    PipelineMetrics::inc(&metrics.tx_encode_errors);
                    break;
                }
            }
            cycle.blocks = cycle.blocks.saturating_add(1);
            self.process_block(state);
            self.frame_cost_us = self
                .frame_cost_us
                .saturating_add(elapsed_us(t0, self.clock.now_100ns()));
            if self.frame_len >= state.params.frame.samples() {
                let t1 = self.clock.now_100ns();
                cycle.queued = cycle
                    .queued
                    .saturating_add(self.finish_frame(io, state, metrics));
                cycle.frames = cycle.frames.saturating_add(1);
                let cost = self
                    .frame_cost_us
                    .saturating_add(elapsed_us(t1, self.clock.now_100ns()));
                metrics.tx_hist.record(cost);
                self.frame_cost_us = 0;
            }
        }
        PipelineMetrics::add(
            &metrics.capture_resampler_dropped,
            io.front
                .resampler_dropped_total()
                .saturating_sub(metrics.capture_resampler_dropped.load(relaxed())),
        );
        if cycle.queued > 0
            && let Some(w) = io.net_wake.as_ref()
        {
            w.wake();
        }
        cycle
    }

    fn on_frame_boundary(&mut self, io: &mut TxIo, state: &mut TxState, metrics: &PipelineMetrics) {
        if let Some(p) = self.pending_params.take() {
            match self.encoder.apply(&p) {
                Ok(()) => {
                    if p.frame != state.params.frame {
                        self.preroll_len = 0;
                    }
                    state.params = self.encoder.current();
                }
                Err(_) => PipelineMetrics::inc(&metrics.tx_param_errors),
            }
            metrics
                .encoder_bitrate_bps
                .store(state.params.bitrate_bps, relaxed());
        }
        let fs = u32::try_from(state.params.frame.samples()).unwrap_or(960);
        let skipped = io.front.take_stale_frames(fs);
        if skipped > 0 {
            state.clock = state.clock.wrapping_add(skipped.wrapping_mul(fs));
            if self.phase == Phase::Talking {
                state.next_seq = state.next_seq.wrapping_add(skipped as u16);
                PipelineMetrics::add(&metrics.tx_skipped_frames, u64::from(skipped));
            }
        }
    }

    fn process_block(&mut self, state: &mut TxState) {
        let ts = state.clock;
        state.clock = state.clock.wrapping_add(BLOCK_10MS as u32);
        if self.frame_len == 0 {
            self.frame_ts = ts;
            self.frame_ns = true;
            self.frame_muted = false;
        }
        let silenced = state.muted || state.deafened;
        if silenced {
            self.frame_muted = true;
            // N3: susturma/sağırlık sırasında zincire gerçek ses verilmez; aşamalar sıfırla
            // sürmeye devam eder (zaman ve AEC referansı tüketimi kesintisiz, iç gecikme
            // hatları susturma süresince sıfırla dolar).
            self.block.as_mut_slice().fill(0.0);
        }
        self.block.set_timestamp(ts);
        let ctx = TxContext {
            timestamp: ts,
            muted: silenced,
        };
        let report = self.chain.process(&mut self.block, &ctx);
        if !silenced {
            // Susturmadan çıkış (N3): zincirin gecikmesi kadar çıkış (susturma öncesinden
            // kalan) gönderilmez; içeren frame kirlidir. Gecikme bloğun işlendiği kipte
            // okunur (atomik yükleme; RT güvenli).
            if self.since_unmute < self.chain.latency_samples() {
                self.frame_muted = true;
            }
            self.since_unmute = self.since_unmute.saturating_add(BLOCK_10MS as u32);
        }
        // N1: zincir çıkışı (ve 48 kHz yolunda doğrudan yakalama) sayısal sıfıra yakın
        // değer taşıyabilir; kodlayıcıya subnormal girmesin.
        let _ = flush_denormals(self.block.as_mut_slice());
        let ns_on = self
            .chain
            .noise_suppressor
            .as_deref()
            .is_some_and(|ns| ns.mode() != NsMode::Raw);
        self.frame_ns &= ns_on && report.noise_suppressor == Some(StageStatus::Processed);
        let end = self.frame_len.saturating_add(BLOCK_10MS);
        if let Some(dst) = self.frame.get_mut(self.frame_len..end) {
            dst.copy_from_slice(self.block.as_slice());
            self.frame_len = end;
        } else {
            self.frame_len = 0;
        }
    }

    /// Tamponlanmış frame'i gönderir (ya da susma sözleşmesini uygular). Kuyruğa alınan
    /// datagram sayısını döndürür.
    fn finish_frame(
        &mut self,
        io: &mut TxIo,
        state: &mut TxState,
        metrics: &PipelineMetrics,
    ) -> u32 {
        let fs = self.frame_len;
        self.frame_len = 0;
        let mut queued = 0u32;
        // Gizlilik (B1): susturma sırasında işlenmiş bir blok içeren frame gönderilmez ve
        // ön-kayda alınmaz.
        let clean = !self.frame_muted && !state.muted && !state.deafened;
        if clean && state.wants_send(self.tail_left) {
            if self.phase != Phase::Talking && state.ptt.enabled {
                queued = queued.saturating_add(self.flush_preroll(io, state, metrics, fs));
            }
            let ts = self.frame_ts;
            let ns = self.frame_ns;
            match self.encode_current(fs) {
                Ok((len, lbrr, dtx)) => {
                    if dtx {
                        queued = queued.saturating_add(self.go_silent(io, state, metrics, ts));
                    } else {
                        queued = queued
                            .saturating_add(self.send_audio(io, state, metrics, ts, len, lbrr, ns));
                        self.phase = Phase::Talking;
                    }
                }
                Err(()) => PipelineMetrics::inc(&metrics.tx_encode_errors),
            }
            if state.ptt.enabled && !state.ptt_pressed {
                self.tail_left = self.tail_left.saturating_sub(1);
            }
        } else {
            let entering_silence = self.phase == Phase::Talking;
            queued = queued.saturating_add(self.go_silent(io, state, metrics, self.frame_ts));
            // Susmaya girilen frame (zaman damgasını `SILENCE` paketi taşır) ön-kayda alınmaz:
            // aksi hâlde PTT hemen yeniden basılınca aynı zaman damgası farklı sıra
            // numarasıyla ses olarak giderdi (B9). Kirli frame de alınmaz (B1).
            if state.ptt.enabled && clean && !entering_silence {
                self.store_preroll(fs);
            }
        }
        queued
    }

    fn encode_current(&mut self, fs: usize) -> Result<(usize, bool, bool), ()> {
        let pcm = self.frame.get(..fs).ok_or(())?;
        let enc = self
            .encoder
            .encode(pcm, &mut self.payload)
            .map_err(|_| ())?;
        Ok((enc.len, enc.lbrr, enc.dtx))
    }

    fn flush_preroll(
        &mut self,
        io: &mut TxIo,
        state: &mut TxState,
        metrics: &PipelineMetrics,
        fs: usize,
    ) -> u32 {
        let frame_ms = state.params.frame.millis().max(1);
        let want = (state.effective_preroll_ms() / frame_ms) as usize;
        let n = want.min(self.preroll_len);
        if n == 0 || self.preroll_frame_samples != fs {
            self.preroll_len = 0;
            return 0;
        }
        let mut queued = 0u32;
        // En yeni `n` frame, eskiden yeniye.
        let start = (self.preroll_head + PREROLL_FRAMES - n) % PREROLL_FRAMES;
        for i in 0..n {
            let idx = (start + i) % PREROLL_FRAMES;
            let off = idx * FRAME_20MS;
            let (Some(pcm), Some(&ts), Some(&ns)) = (
                self.preroll.get(off..off + fs),
                self.preroll_ts.get(idx),
                self.preroll_ns.get(idx),
            ) else {
                continue;
            };
            match self.encoder.encode(pcm, &mut self.payload) {
                Ok(enc) => {
                    queued = queued.saturating_add(
                        self.send_audio(io, state, metrics, ts, enc.len, enc.lbrr, ns),
                    );
                    PipelineMetrics::inc(&metrics.tx_preroll_frames);
                }
                Err(_) => PipelineMetrics::inc(&metrics.tx_encode_errors),
            }
        }
        self.preroll_len = 0;
        queued
    }

    fn store_preroll(&mut self, fs: usize) {
        if self.preroll_frame_samples != fs {
            self.preroll_len = 0;
            self.preroll_frame_samples = fs;
        }
        let idx = self.preroll_head;
        let off = idx * FRAME_20MS;
        if let (Some(dst), Some(src)) = (self.preroll.get_mut(off..off + fs), self.frame.get(..fs))
        {
            dst.copy_from_slice(src);
        }
        if let Some(t) = self.preroll_ts.get_mut(idx) {
            *t = self.frame_ts;
        }
        if let Some(n) = self.preroll_ns.get_mut(idx) {
            *n = self.frame_ns;
        }
        self.preroll_head = (idx + 1) % PREROLL_FRAMES;
        self.preroll_len = (self.preroll_len + 1).min(PREROLL_FRAMES);
    }

    /// Susma sözleşmesi: konuşmadan susmaya geçişte yeni sıra numaralı `SILENCE` paketi,
    /// sonraki frame'lerde aynı paketin tekrarları.
    fn go_silent(
        &mut self,
        io: &mut TxIo,
        state: &mut TxState,
        metrics: &PipelineMetrics,
        ts: u32,
    ) -> u32 {
        match self.phase {
            Phase::Talking => {
                let seq = state.next_seq;
                state.next_seq = seq.wrapping_add(1);
                self.phase = Phase::Silent {
                    repeats_left: SILENCE_REPEATS.saturating_sub(1),
                    seq,
                    ts,
                };
                // Konuşma sırasında ön-kayıt boştur; yine de temizlenir. Susmaya girilen frame'i
                // `finish_frame` ön-kayda almaz: ön-kayıt bu paketten **sonraki** frame'le başlar.
                self.preroll_len = 0;
                self.send_silence(io, metrics, seq, ts)
            }
            Phase::Silent {
                repeats_left,
                seq,
                ts: ts0,
            } if repeats_left > 0 => {
                self.phase = Phase::Silent {
                    repeats_left: repeats_left - 1,
                    seq,
                    ts: ts0,
                };
                self.send_silence(io, metrics, seq, ts0)
            }
            Phase::Silent { .. } => 0,
        }
    }

    fn send_silence(&mut self, io: &mut TxIo, metrics: &PipelineMetrics, seq: u16, ts: u32) -> u32 {
        let Ok(n) = encode_audio(AudioFlags::SILENCE, seq, ts, &[], &mut self.datagram) else {
            PipelineMetrics::inc(&metrics.tx_rejected);
            return 0;
        };
        let queued = Self::try_send(io, metrics, self.datagram.get(..n).unwrap_or(&[]));
        if queued == 1 {
            PipelineMetrics::inc(&metrics.tx_silence_packets);
        }
        queued
    }

    #[allow(clippy::too_many_arguments)]
    fn send_audio(
        &mut self,
        io: &mut TxIo,
        state: &mut TxState,
        metrics: &PipelineMetrics,
        ts: u32,
        len: usize,
        lbrr: bool,
        ns: bool,
    ) -> u32 {
        let seq = state.next_seq;
        state.next_seq = seq.wrapping_add(1);
        let flags = AudioFlags::empty()
            .with(AudioFlags::FEC, lbrr)
            .with(AudioFlags::NS_APPLIED, ns);
        let payload = self.payload.get(..len).unwrap_or(&[]);
        let Ok(n) = encode_audio(flags, seq, ts, payload, &mut self.datagram) else {
            PipelineMetrics::inc(&metrics.tx_rejected);
            return 0;
        };
        let queued = Self::try_send(io, metrics, self.datagram.get(..n).unwrap_or(&[]));
        if queued == 1 {
            PipelineMetrics::inc(&metrics.tx_frames);
            PipelineMetrics::add(&metrics.tx_payload_bytes, len as u64);
            if lbrr {
                PipelineMetrics::inc(&metrics.tx_fec_frames);
            }
        }
        queued
    }

    fn try_send(io: &mut TxIo, metrics: &PipelineMetrics, datagram: &[u8]) -> u32 {
        match io.sender.try_send(datagram) {
            SendOutcome::Queued => {
                PipelineMetrics::add(&metrics.tx_datagram_bytes, datagram.len() as u64);
                1
            }
            SendOutcome::DroppedFull => {
                PipelineMetrics::inc(&metrics.tx_dropped_queue_full);
                0
            }
            SendOutcome::Rejected => {
                PipelineMetrics::inc(&metrics.tx_rejected);
                0
            }
        }
    }
}

#[inline]
const fn relaxed() -> core::sync::atomic::Ordering {
    core::sync::atomic::Ordering::Relaxed
}
