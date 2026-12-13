//! Ağsız mikrofon testi (T012-E): seçili mikrofonu açar, seviyesini ölçer ve isteğe bağlı
//! olarak kısa bir "kendini duy" geri dinletmesi yapar.
//!
//! - **Ağ yok:** taşıma, oturum ya da `Pipeline` kullanılmaz; yalnız ses G/Ç uçları
//!   ([`CaptureFrontEnd`], [`RenderBackEnd`]) ve verilen giden zincir.
//! - **Kayıt yok, diske yazılmaz:** ses yalnız sınırlı halkalardan geçer (yakalama halkası
//!   `capture_ring_ms`, render halkası `render_ring_ms`; varsayılan 200'er ms). Geri dinletme
//!   **canlıdır** (yakalanan blok işlenip hemen render halkasına yazılır); hiçbir şey
//!   biriktirilip sonradan çalınmaz. Bu modülde dosya G/Ç'si yoktur.
//! - **Sınırlı:** test en çok [`MAX_DURATION`] (10 s) sürer, sonra kendiliğinden kapanır.
//!   Kullanıcı başlatır/durdurur. Görüşme sırasında başlatılmaması arayüzün kararıdır
//!   (`sv-app` `vm::mic_test`).
//! - **Gerçek zamanlı kurallar:** kurulum (halka, resampler, akışlar) işçi thread'inde döngüden
//!   önce yapılır. Döngü yakalama uyandırmasını bekler (TX thread'iyle aynı desen) ve her turda
//!   `rt_section` içinde allocation, kilit ve log olmadan çalışır; tur başına tek saat okuması
//!   (süre sınırı) vardır. Zincir ölçümü [`crate::meter::LevelProbe`] ile yayımlanır (blok
//!   başına iki atomik işlem). Taşmada birikme yok: yakalama tarafında en eski atılır
//!   ([`CaptureFrontEnd::discard_stale`]); render halkası hedef düzeyin üstündeyse blok
//!   yazılmaz (gecikme büyümez).
//! - Cihaz kimliği, cihaz adı ya da ses içeriği loglanmaz; hatalar yalnız kodla.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sv_audio_io::processor::rt_section;
use sv_audio_io::ring::{CapturePolicy, capture_ring, render_ring};
use sv_audio_io::wake::ThreadWake;
use sv_core::audio::{
    AudioFrame, AudioStream, BLOCK_10MS, CaptureWiring, Direction, RenderWiring, StreamOptions,
};
use sv_core::pipeline::{TxChain, TxContext};
use sv_core::signal::WakeSignal;

use crate::meter::{LevelMeter, LevelProbe};
use crate::pipeline::{
    CaptureFrontEnd, DeviceBackend, PipelineError, RenderBackEnd, WakingCaptureSink,
    flush_denormals,
};
use crate::session::{BackendFactory, Notifier};

/// Testin en uzun süresi.
pub const MAX_DURATION: Duration = Duration::from_secs(10);

/// İşçi thread'inin bekleme üst sınırı (yakalama uyandırması gelmezse durma/süre denetimi).
const WAIT: Duration = Duration::from_millis(20);

/// Render kayma düzeltmesi yok (kısa test; yakalama ve render ayrı saatlerdir, sapma 10 s'de
/// ihmal edilebilir ve render halkası hedefi gecikmeyi sınırlar).
const NO_DRIFT_PPM: u32 = 0;

/// Mikrofon testi yapılandırması.
#[derive(Debug, Clone)]
pub struct MicTestConfig {
    /// Mikrofon (görüşmeyle aynı seçim).
    pub capture: StreamOptions,
    /// Kulaklık/hoparlör (geri dinletme).
    pub render: StreamOptions,
    /// Süre; [`MAX_DURATION`]'a kırpılır.
    pub duration: Duration,
    /// Yakalama halkası (ms).
    pub capture_ring_ms: u32,
    /// Yakalama birikme politikası.
    pub capture_policy: CapturePolicy,
    /// Render halkası (ms).
    pub render_ring_ms: u32,
    /// Render halkası hedef düzeyi (ms); geri dinletme gecikmesinin üst payı.
    pub render_target_ms: u32,
}

impl Default for MicTestConfig {
    fn default() -> Self {
        Self {
            capture: StreamOptions::default(),
            render: StreamOptions::default(),
            duration: MAX_DURATION,
            capture_ring_ms: 200,
            capture_policy: CapturePolicy::default(),
            render_ring_ms: 200,
            render_target_ms: 40,
        }
    }
}

impl MicTestConfig {
    /// Uygulanan süre (0 → en küçük bekleme, üstü [`MAX_DURATION`]).
    pub fn effective_duration(&self) -> Duration {
        self.duration.clamp(WAIT, MAX_DURATION)
    }
}

/// Testin bitiş nedeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MicTestEnd {
    /// Süre doldu.
    TimeUp,
    /// Kullanıcı durdurdu (ya da arayüz görüşme başladığı için kapattı).
    Stopped,
    /// Ses arka ucu kurulamadı.
    NoBackend,
    /// Mikrofon açılamadı.
    CaptureFailed,
    /// Test sırasında ses hatası (cihaz kayboldu vb.).
    Failed,
}

/// Testin evresi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MicTestPhase {
    /// Cihazlar açılıyor.
    Starting,
    /// Mikrofon açık, ölçülüyor.
    Running,
    /// Bitti.
    Finished(MicTestEnd),
}

const PHASE_STARTING: u8 = 0;
const PHASE_RUNNING: u8 = 1;

const fn end_code(e: MicTestEnd) -> u8 {
    match e {
        MicTestEnd::TimeUp => 2,
        MicTestEnd::Stopped => 3,
        MicTestEnd::NoBackend => 4,
        MicTestEnd::CaptureFailed => 5,
        MicTestEnd::Failed => 6,
    }
}

const fn phase_from(code: u8) -> MicTestPhase {
    match code {
        PHASE_STARTING => MicTestPhase::Starting,
        PHASE_RUNNING => MicTestPhase::Running,
        2 => MicTestPhase::Finished(MicTestEnd::TimeUp),
        3 => MicTestPhase::Finished(MicTestEnd::Stopped),
        4 => MicTestPhase::Finished(MicTestEnd::NoBackend),
        5 => MicTestPhase::Finished(MicTestEnd::CaptureFailed),
        _ => MicTestPhase::Finished(MicTestEnd::Failed),
    }
}

/// Başlatma hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MicTestError {
    /// İşçi thread'i başlatılamadı.
    #[error("mic test: worker thread failed to start")]
    ThreadStart,
}

#[derive(Debug, Default)]
struct Shared {
    phase: AtomicU8,
    stop: AtomicBool,
    loopback: AtomicBool,
    render_ok: AtomicBool,
}

/// Çalışan mikrofon testi. Bütün yöntemler bloklamaz; `Drop` durdurur ve işçiyi bekler
/// (en çok bir bekleme turu + akış kapatma).
pub struct MicTest {
    shared: Arc<Shared>,
    meter: Arc<LevelMeter>,
    thread: Option<JoinHandle<()>>,
}

impl core::fmt::Debug for MicTest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MicTest")
            .field("phase", &self.phase())
            .finish_non_exhaustive()
    }
}

impl MicTest {
    /// Testi başlatır. `backend` işçi thread'inde çağrılır (WASAPI arka ucu thread'e
    /// bağlıdır). `chain`: denenecek giden zincir (çağıran kendi kip denetimiyle kurar; ham/
    /// işlenmiş karşılaştırması o denetimle yapılır). `loopback`: geri dinletme başta açık mı.
    /// `notify`: evre değişince (başladı/bitti) arayüzü uyandırır; ses yolunda çağrılmaz.
    pub fn start(
        backend: BackendFactory,
        cfg: MicTestConfig,
        chain: Box<TxChain>,
        meter: Arc<LevelMeter>,
        loopback: bool,
        notify: Option<Notifier>,
    ) -> Result<Self, MicTestError> {
        let shared = Arc::new(Shared::default());
        shared.loopback.store(loopback, Ordering::Release);
        let worker = Worker {
            shared: Arc::clone(&shared),
            meter: Arc::clone(&meter),
            cfg,
            chain,
            notify,
        };
        let thread = std::thread::Builder::new()
            .name("sv-mictest".into())
            .spawn(move || worker.run(backend))
            .map_err(|_| MicTestError::ThreadStart)?;
        Ok(Self {
            shared,
            meter,
            thread: Some(thread),
        })
    }

    /// Şimdiki evre.
    pub fn phase(&self) -> MicTestPhase {
        phase_from(self.shared.phase.load(Ordering::Acquire))
    }

    /// Ölçer (arayüz okur).
    pub fn meter(&self) -> &Arc<LevelMeter> {
        &self.meter
    }

    /// Geri dinletmeyi aç/kapat (anında; atomik).
    pub fn set_loopback(&self, on: bool) {
        self.shared.loopback.store(on, Ordering::Release);
    }

    /// Geri dinletme istendi mi.
    pub fn loopback(&self) -> bool {
        self.shared.loopback.load(Ordering::Acquire)
    }

    /// Kulaklık/hoparlör açılabildi mi (açılamadıysa yalnız seviye ölçülür).
    pub fn loopback_available(&self) -> bool {
        self.shared.render_ok.load(Ordering::Acquire)
    }

    /// Durdurma ister (bloklamaz). İşçi en geç bir bekleme turunda kapanır.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.as_ref() {
            t.thread().unpark();
        }
    }

    /// İşçi bitti mi (akışlar kapandı).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for MicTest {
    fn drop(&mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
    meter: Arc<LevelMeter>,
    cfg: MicTestConfig,
    chain: Box<TxChain>,
    notify: Option<Notifier>,
}

/// Geri dinletme ucu: render halkası üreticisi + akış (akış düşünce durur).
struct Loopback {
    back: RenderBackEnd,
    _stream: Box<dyn AudioStream>,
}

impl Worker {
    fn run(mut self, backend: BackendFactory) {
        let end = self.run_inner(backend);
        self.shared.phase.store(end_code(end), Ordering::Release);
        if let Some(n) = self.notify.as_ref() {
            n();
        }
    }

    fn run_inner(&mut self, backend: BackendFactory) -> MicTestEnd {
        let wake = Arc::new(ThreadWake::for_current_thread());
        let Some(mut backend) = backend() else {
            return MicTestEnd::NoBackend;
        };
        let Ok((mut front, capture)) = self.open_capture(&mut *backend, &wake) else {
            tracing::warn!("mic test: capture could not be opened");
            return MicTestEnd::CaptureFailed;
        };
        let mut loopback = match self.open_render(&mut *backend, &wake) {
            Ok(l) => Some(l),
            Err(_) => {
                // Yalnız seviye ölçülür; kulaklık açılamadı (ayrıntı loglanmaz).
                tracing::info!("mic test: output could not be opened; level only");
                None
            }
        };
        self.shared
            .render_ok
            .store(loopback.is_some(), Ordering::Release);
        self.shared.phase.store(PHASE_RUNNING, Ordering::Release);
        if let Some(n) = self.notify.as_ref() {
            n();
        }
        let end = self.pump(&wake, &mut front, loopback.as_mut());
        // Akışlar bu thread'de (açıldıkları yerde) kapatılır.
        drop(loopback);
        drop(capture);
        end
    }

    fn open_capture(
        &self,
        backend: &mut dyn DeviceBackend,
        wake: &Arc<ThreadWake>,
    ) -> Result<(CaptureFrontEnd, Box<dyn AudioStream>), PipelineError> {
        let fmt = backend.mix_format(Direction::Capture, &self.cfg.capture.device)?;
        let (producer, consumer) =
            capture_ring(&fmt, self.cfg.capture_ring_ms, self.cfg.capture_policy)?;
        let front = CaptureFrontEnd::new(consumer, fmt)?;
        let sink =
            WakingCaptureSink::new(producer, Arc::clone(wake) as Arc<dyn WakeSignal>, &front);
        let stream = backend.open_capture(
            &self.cfg.capture,
            CaptureWiring {
                sink: Box::new(sink),
            },
        )?;
        if stream.format() != fmt {
            return Err(PipelineError::FormatUnsupported);
        }
        Ok((front, stream))
    }

    fn open_render(
        &self,
        backend: &mut dyn DeviceBackend,
        wake: &Arc<ThreadWake>,
    ) -> Result<Loopback, PipelineError> {
        let fmt = backend.mix_format(Direction::Render, &self.cfg.render.device)?;
        let (producer, consumer) = render_ring(&fmt, self.cfg.render_ring_ms)?;
        let back = RenderBackEnd::new(producer, fmt, self.cfg.render_target_ms, NO_DRIFT_PPM)?;
        let stream = backend.open_render(
            &self.cfg.render,
            RenderWiring {
                source: Box::new(consumer),
                wake: Arc::clone(wake) as Arc<dyn WakeSignal>,
                wake_below_ms: self.cfg.render_target_ms,
                reference: None,
            },
        )?;
        if stream.format() != fmt {
            return Err(PipelineError::FormatUnsupported);
        }
        Ok(Loopback {
            back,
            _stream: stream,
        })
    }

    /// İşleme döngüsü: süre dolana ya da durdurulana dek.
    fn pump(
        &mut self,
        wake: &ThreadWake,
        front: &mut CaptureFrontEnd,
        mut loopback: Option<&mut Loopback>,
    ) -> MicTestEnd {
        let deadline = Instant::now() + self.cfg.effective_duration();
        let mut block = match AudioFrame::silence(BLOCK_10MS) {
            Ok(b) => b,
            Err(_) => return MicTestEnd::Failed,
        };
        let mut probe = LevelProbe::new(Arc::clone(&self.meter));
        let chain = &mut self.chain;
        let shared = &self.shared;
        loop {
            let _ = wake.wait(WAIT);
            if shared.stop.load(Ordering::Acquire) {
                return MicTestEnd::Stopped;
            }
            if Instant::now() >= deadline {
                return MicTestEnd::TimeUp;
            }
            let listen = shared.loopback.load(Ordering::Acquire);
            let ok = rt_section(|| {
                process_available(
                    front,
                    chain,
                    &mut probe,
                    &mut block,
                    loopback.as_deref_mut(),
                    listen,
                )
            });
            if !ok {
                return MicTestEnd::Failed;
            }
        }
    }
}

/// Halkadaki tüm hazır blokları işler. RT güvenli: allocation, kilit, log yok.
fn process_available(
    front: &mut CaptureFrontEnd,
    chain: &mut TxChain,
    probe: &mut LevelProbe,
    block: &mut AudioFrame,
    mut loopback: Option<&mut Loopback>,
    listen: bool,
) -> bool {
    let _ = front.discard_stale();
    let ctx = TxContext::default();
    loop {
        match front.next_block(block.as_mut_slice()) {
            Ok(true) => {}
            Ok(false) => return true,
            Err(_) => return false,
        }
        let _ = chain.process(block, &ctx);
        let _ = flush_denormals(block.as_mut_slice());
        probe.measure(block.as_slice(), false);
        if let Some(l) = loopback.as_deref_mut()
            && listen
            && l.back.wants_more()
            && l.back.push_block(block.as_slice()).is_err()
        {
            return false;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn duration_is_bounded() {
        let mut c = MicTestConfig {
            duration: Duration::from_secs(3_600),
            ..MicTestConfig::default()
        };
        assert_eq!(c.effective_duration(), MAX_DURATION);
        c.duration = Duration::ZERO;
        assert_eq!(c.effective_duration(), WAIT);
        c.duration = Duration::from_secs(5);
        assert_eq!(c.effective_duration(), Duration::from_secs(5));
        assert_eq!(MicTestConfig::default().effective_duration(), MAX_DURATION);
        assert_eq!(MAX_DURATION, Duration::from_secs(10));
    }

    #[test]
    fn phase_codes_round_trip() {
        assert_eq!(phase_from(PHASE_STARTING), MicTestPhase::Starting);
        assert_eq!(phase_from(PHASE_RUNNING), MicTestPhase::Running);
        for e in [
            MicTestEnd::TimeUp,
            MicTestEnd::Stopped,
            MicTestEnd::NoBackend,
            MicTestEnd::CaptureFailed,
            MicTestEnd::Failed,
        ] {
            assert_eq!(phase_from(end_code(e)), MicTestPhase::Finished(e));
        }
    }

    /// Bu modül sesi diske yazmaz: dosya G/Ç'si içermez (kaynak denetimi; testler hariç).
    #[test]
    fn module_has_no_file_io() {
        let src = include_str!("mic_test.rs");
        let body = src.split("#[cfg(test)]").next().unwrap();
        for needle in ["std::fs", "File::", "OpenOptions", "hound", "write_all"] {
            assert!(!body.contains(needle), "{needle}");
        }
    }
}
