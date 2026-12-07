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
//! UI hata metni [`describe_net_error`] ile `NetError`'dan üretilir (T004-D12); metinler
//! adres, anahtar ya da davet içermez.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use sv_core::audio::Direction;
use sv_core::engine::{AudioDeviceState, DeviceChange, EngineEvent, SessionCommand};
use sv_core::error::TransportError;
use sv_core::metrics::CallMetrics;
use sv_core::net::control::{AuthResultCode, ControlMessage};
use sv_core::net::datagram::ReceiverReport;
use sv_core::net::transport::{PathStats, Transport, TransportEvent};
use sv_core::pipeline::{NsMode, PipelineCommand};
use sv_net::error::NetError;

use crate::pipeline::{DeviceBackend, Pipeline, PipelineError, PipelineEvent, PipelineSnapshot};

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
}

/// Motor denetleyicisi.
pub struct Controller {
    pipeline: Option<Pipeline>,
    user_muted: bool,
    user_deafened: bool,
    peer_muted: bool,
    peer_deafened: bool,
    ns_mode: NsMode,
    outbox: VecDeque<EngineEvent>,
    outbox_dropped: u64,
    restarts_total: u32,
    report_seq: u16,
    last_report: Option<(Instant, PipelineSnapshot)>,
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
            outbox: VecDeque::with_capacity(OUTBOX_CAPACITY),
            outbox_dropped: 0,
            restarts_total: 0,
            report_seq: 0,
            last_report: None,
        }
    }

    /// Çalışan pipeline'ı bağlar; mevcut medya durumu hemen uygulanır.
    pub fn attach(&mut self, pipeline: Pipeline) -> Result<(), ControllerError> {
        self.pipeline = Some(pipeline);
        self.last_report = None;
        self.push_media_to_pipeline()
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

    /// Gönderim fiilen kapalı mı (kullanıcı susturdu/sağırlaştırdı ya da eş sağır).
    pub const fn effective_tx_muted(&self) -> bool {
        self.user_muted || self.peer_deafened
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
                self.push_media_to_pipeline()?;
                Self::announce(transport, self.user_muted, self.user_deafened)?;
                Ok(None)
            }
            SessionCommand::SetDeafened(d) => {
                self.user_deafened = d;
                self.push_media_to_pipeline()?;
                Self::announce(transport, self.user_muted, self.user_deafened)?;
                Ok(None)
            }
            SessionCommand::SetNsMode(mode) => {
                // Zincir kurulumu T008'in (`ReplaceTxChain`); burada yalnız seçim tutulur.
                self.ns_mode = mode;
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

    fn push_media_to_pipeline(&mut self) -> Result<(), ControllerError> {
        let muted = self.effective_tx_muted();
        let deafened = self.user_deafened;
        let Some(p) = self.pipeline.as_mut() else {
            return Ok(());
        };
        p.send(PipelineCommand::SetMuted(muted))
            .map_err(|_| ControllerError::PipelineBusy)?;
        p.send(PipelineCommand::SetDeafened(deafened))
            .map_err(|_| ControllerError::PipelineBusy)?;
        Ok(())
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
                    // Kuyruk doluysa sonraki `poll` yeniden dener.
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
        self.emit(EngineEvent::AudioDeviceStateChanged {
            direction,
            state: AudioDeviceState::Reopening,
        });
        let state = if result.is_ok() {
            AudioDeviceState::Ok
        } else {
            AudioDeviceState::Missing
        };
        self.emit(EngineEvent::AudioDeviceStateChanged { direction, state });
        result.map_err(ControllerError::Pipeline)
    }

    /// Periyodik bakım (UI karesi ya da zamanlayıcıyla, RT dışı): pipeline olaylarını
    /// `EngineEvent`'e çevirir, geri dönen nesneleri düşürür.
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
            self.emit(EngineEvent::PipelineRestarted { thread, restarts });
        }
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
            "Bağlantı ayarlarında bir sorun var. Uygulamayı yeniden başlatmayı deneyin."
        }
        NetError::Io(_) => "Ağ bağlantısı kullanılamıyor. İnternet bağlantınızı kontrol edin.",
        NetError::ConnectFailed | NetError::Timeout => {
            "Karşı tarafa ulaşılamadı. Uygulamanın açık olduğundan ve internetin çalıştığından emin olun; güvenlik duvarı engelliyor olabilir."
        }
        NetError::Closed(_) | NetError::EndpointClosed => "Bağlantı kapandı.",
        NetError::Wire(_) | NetError::ProtocolViolation => {
            "Karşı taraftan anlaşılamayan veri geldi; bağlantı kapatıldı."
        }
        NetError::VersionMismatch | NetError::AuthRejected(AuthResultCode::VersionMismatch) => {
            "İki uygulamanın sürümü uyumsuz. İkiniz de güncel sürümü kullanın."
        }
        NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed) => {
            "Bu davet kodu zaten kullanılmış. Yeni bir davet isteyin."
        }
        NetError::AuthRejected(AuthResultCode::InviteExpired) | NetError::InviteExpired => {
            "Davet kodunun süresi dolmuş. Yeni bir davet isteyin."
        }
        NetError::AuthRejected(AuthResultCode::InviteRevoked) => {
            "Bu davet artık geçerli değil. Yeni bir davet isteyin."
        }
        NetError::AuthRejected(AuthResultCode::Busy) => {
            "Karşı taraf şu anda başka bir görüşmede. Biraz sonra yeniden deneyin."
        }
        NetError::AuthRejected(AuthResultCode::AuthFailed | AuthResultCode::Accepted)
        | NetError::RejectedByPeer => {
            "Karşı taraf bağlantıyı kabul etmedi. Davet kodunu kontrol edin."
        }
        NetError::InvalidInvite => {
            "Davet kodu geçersiz. Kodu eksiksiz kopyaladığınızdan emin olun."
        }
        NetError::PeerKeyMismatch => {
            "Karşı tarafın kimliği beklenenden farklı. Güvenlik için bağlantı kurulmadı."
        }
        _ => "Bağlantı kurulamadı.",
    }
}

/// `AuthRejected(Busy)` sonrası otomatik yeniden deneme için sınırlı bekleme (T004-D11):
/// `attempt` 0'dan başlar; 1 s, 2 s, 4 s, 8 s, sonra 8 s; [`BUSY_MAX_ATTEMPTS`] denemeden
/// sonra `None` (vazgeç).
pub fn busy_retry_delay(attempt: u32) -> Option<Duration> {
    if attempt >= BUSY_MAX_ATTEMPTS {
        return None;
    }
    let secs = 1u64 << attempt.min(3);
    Some(Duration::from_secs(secs))
}

/// `Busy` için en çok otomatik deneme.
pub const BUSY_MAX_ATTEMPTS: u32 = 5;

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
    fn busy_retry_is_bounded() {
        let delays: Vec<_> = (0..10).map(busy_retry_delay).collect();
        assert_eq!(delays[0], Some(Duration::from_secs(1)));
        assert_eq!(delays[3], Some(Duration::from_secs(8)));
        assert_eq!(delays[4], Some(Duration::from_secs(8)));
        assert!(
            delays[BUSY_MAX_ATTEMPTS as usize..]
                .iter()
                .all(Option::is_none)
        );
        let total: Duration = delays.iter().flatten().sum();
        assert!(total <= Duration::from_secs(30), "{total:?}");
    }
}
