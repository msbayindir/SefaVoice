//! Kendi thread'inde çalışan akış tutamacı ve biçim yoklama trait'i (platformdan bağımsız).
//!
//! WASAPI ve sahte arka uç aynı [`ThreadStream`]'i döndürür: durdurma bayrağı + thread
//! `join`. `Drop` akışı durdurur ve thread'i bekler (tutamaç sızıntısı yok).

use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use sv_core::audio::{
    AudioBackend, AudioStream, AudioStreamCounters, CaptureWiring, DeviceFormat, DeviceSelector,
    Direction, StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::metrics::HistogramSnapshot;

use crate::ring::{CaptureConsumer, CapturePolicy, capture_ring};
use crate::stats::StreamMetrics;

/// Halkayı doğru boyutlamak için cihazın karışım biçimini **akış açmadan** öğrenme.
///
/// `AudioBackend::open_*` biçimi ancak açtıktan sonra bildirir; halka ise kablolamadan
/// önce gerekir. Akış: `mix_format` → halka → `open_*` → `stream.format()` aynı mı denetle
/// (değiştiyse — nadir yarış — akışı kapat, yeniden dene). Bkz. [`open_capture_ring`].
pub trait FormatProbe {
    /// Seçilen cihazın paylaşımlı kip karışım biçimi.
    fn mix_format(
        &self,
        direction: Direction,
        device: &DeviceSelector,
    ) -> Result<DeviceFormat, AudioError>;
}

/// Ses thread'inin dönüş değeri: temiz durma `Ok`, cihaz kaybı/hata `Err`.
pub type StreamThreadResult = Result<(), AudioError>;

/// Kendi thread'inde çalışan akış.
#[derive(Debug)]
pub struct ThreadStream {
    direction: Direction,
    format: DeviceFormat,
    metrics: Arc<StreamMetrics>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<StreamThreadResult>>,
}

impl ThreadStream {
    /// Arka uçlar kurar: thread başlatılmış ve biçim uzlaşılmış olmalıdır.
    pub fn new(
        direction: Direction,
        format: DeviceFormat,
        metrics: Arc<StreamMetrics>,
        stop: Arc<AtomicBool>,
        thread: JoinHandle<StreamThreadResult>,
    ) -> Self {
        Self {
            direction,
            format,
            metrics,
            stop,
            thread: Some(thread),
        }
    }

    /// Sayaçlar ve callback süre histogramı (canlı).
    pub fn metrics(&self) -> &Arc<StreamMetrics> {
        &self.metrics
    }

    /// Callback süre histogramı.
    pub fn histogram(&self) -> HistogramSnapshot {
        self.metrics.histogram()
    }

    /// Ses thread'i hâlâ çalışıyor mu (cihaz kaybında kendiliğinden biter).
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    fn stop_inner(&mut self) -> StreamThreadResult {
        let Some(t) = self.thread.take() else {
            return Err(AudioError::StreamStopped);
        };
        self.stop.store(true, Ordering::Release);
        match t.join() {
            Ok(r) => r,
            // Ses thread'i panikledi: akış yeniden açılmalı (ADR-010: süreç düşmez).
            Err(_) => Err(AudioError::DeviceLost),
        }
    }
}

impl AudioStream for ThreadStream {
    fn format(&self) -> DeviceFormat {
        self.format
    }

    fn direction(&self) -> Direction {
        self.direction
    }

    fn counters(&self) -> AudioStreamCounters {
        self.metrics.counters()
    }

    /// Thread'i durdurur ve bekler. Thread cihaz kaybı yüzünden bitmişse
    /// [`AudioError::DeviceLost`] (ya da ham arka uç hatası) döner; ikinci çağrı
    /// [`AudioError::StreamStopped`].
    fn stop(&mut self) -> Result<(), AudioError> {
        self.stop_inner()
    }
}

impl Drop for ThreadStream {
    fn drop(&mut self) {
        let _ = self.stop_inner();
    }
}

/// Yakalama halkasını cihaz biçimine göre kurup akışı açar (bkz. [`FormatProbe`]).
///
/// Biçim yoklama ile açma arasında cihaz biçimi değişirse (nadir yarış) akış kapatılır,
/// halka temizlenir ve bir kez yeniden denenir; ikinci uyuşmazlık
/// [`AudioError::FormatUnsupported`] döndürür.
pub fn open_capture_ring<B: AudioBackend + FormatProbe>(
    backend: &mut B,
    options: &StreamOptions,
    capacity_ms: u32,
    policy: CapturePolicy,
) -> Result<(Box<dyn AudioStream>, CaptureConsumer), AudioError> {
    for _ in 0..2 {
        let format = backend.mix_format(Direction::Capture, &options.device)?;
        let (producer, mut consumer) = capture_ring(&format, capacity_ms, policy)?;
        let stream = backend.open_capture(
            options,
            CaptureWiring {
                sink: Box::new(producer),
            },
        )?;
        if stream.format() == format {
            return Ok((stream, consumer));
        }
        drop(stream);
        consumer.clear();
    }
    Err(AudioError::FormatUnsupported)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::fake::{FakeBackend, FakeConfig, FakePacing, FakeTicker};
    use std::time::Duration;
    use sv_core::audio::SampleFormat;

    fn fmt() -> DeviceFormat {
        DeviceFormat {
            sample_rate_hz: 48_000,
            channels: 1,
            sample_format: SampleFormat::F32,
        }
    }

    fn spawn(
        result: StreamThreadResult,
        stop: Arc<AtomicBool>,
        wait_stop: bool,
    ) -> JoinHandle<StreamThreadResult> {
        std::thread::spawn(move || {
            while wait_stop && !stop.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            result
        })
    }

    #[test]
    fn stop_joins_and_reports() {
        let stop = Arc::new(AtomicBool::new(false));
        let t = spawn(Ok(()), Arc::clone(&stop), true);
        let mut s = ThreadStream::new(
            Direction::Capture,
            fmt(),
            Arc::new(StreamMetrics::new(10_000)),
            stop,
            t,
        );
        assert!(s.is_running());
        assert_eq!(s.format(), fmt());
        assert_eq!(s.direction(), Direction::Capture);
        assert_eq!(s.counters(), AudioStreamCounters::default());
        assert_eq!(s.histogram().count(), 0);
        assert!(s.stop().is_ok());
        assert!(!s.is_running());
        assert_eq!(s.stop(), Err(AudioError::StreamStopped));
    }

    #[test]
    fn device_loss_and_panic_are_reported() {
        let stop = Arc::new(AtomicBool::new(false));
        let t = spawn(Err(AudioError::DeviceLost), Arc::clone(&stop), false);
        let mut s = ThreadStream::new(
            Direction::Render,
            fmt(),
            Arc::new(StreamMetrics::new(1)),
            stop,
            t,
        );
        while s.is_running() {
            std::thread::yield_now();
        }
        assert_eq!(s.stop(), Err(AudioError::DeviceLost));

        let stop = Arc::new(AtomicBool::new(false));
        let t = std::thread::spawn(|| -> StreamThreadResult { panic!("test") });
        let mut s = ThreadStream::new(
            Direction::Render,
            fmt(),
            Arc::new(StreamMetrics::new(1)),
            stop,
            t,
        );
        assert_eq!(s.stop(), Err(AudioError::DeviceLost));
    }

    #[test]
    fn drop_stops_thread() {
        let stop = Arc::new(AtomicBool::new(false));
        let t = spawn(Ok(()), Arc::clone(&stop), true);
        let s = ThreadStream::new(
            Direction::Capture,
            fmt(),
            Arc::new(StreamMetrics::new(1)),
            Arc::clone(&stop),
            t,
        );
        drop(s);
        assert!(stop.load(Ordering::Acquire));
    }

    #[test]
    fn open_capture_ring_sizes_for_device_format() {
        let ticker = FakeTicker::new();
        let mut backend = FakeBackend::new(FakeConfig {
            pacing: FakePacing::Manual(ticker.clone()),
            ..FakeConfig::default()
        })
        .unwrap();
        let (stream, mut consumer) = open_capture_ring(
            &mut backend,
            &StreamOptions::default(),
            200,
            CapturePolicy::default(),
        )
        .unwrap();
        assert_eq!(stream.format().channels, 2);
        assert_eq!(consumer.channels(), 2);
        ticker.tick(2);
        assert!(ticker.wait_idle(Duration::from_secs(10)));
        let mut out = vec![0f32; 4_000];
        assert_eq!(consumer.pop(&mut out), 2 * 480 * 2);
    }
}
