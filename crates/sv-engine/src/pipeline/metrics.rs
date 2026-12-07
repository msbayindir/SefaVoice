//! Pipeline sayaçları: RT thread'leri yalnız `Relaxed` atomik yazar, denetleyici okur.
//!
//! CLAUDE.md: "her frame için süre histogramı ve deadline-miss sayacı". TX'te bir frame'in
//! hesap süresi (blokların aşama zinciri + encode + gönderim), RX'te bir frame'in hesap
//! süresi (decode/PLC + iki blok aşama zinciri + limiter + resample + halkaya yazım)
//! [`DurationHistogram`]'a kaydedilir. Saat okuma `Instant` (Windows'ta QPC) ile yapılır.

use core::sync::atomic::{AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};

use sv_core::metrics::{DurationHistogram, HistogramSnapshot};
use sv_core::net::datagram::ReceiverReport;

/// MMCSS kaydı durumu (thread başına).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MmcssStatus {
    /// Thread henüz başlamadı ya da MMCSS istenmedi / platform desteklemiyor.
    #[default]
    NotRequested,
    /// Kayıt başarılı.
    Registered,
    /// Kayıt başarısız (normal öncelikle sürer).
    Failed,
}

impl MmcssStatus {
    const fn code(self) -> u8 {
        match self {
            Self::NotRequested => 0,
            Self::Registered => 1,
            Self::Failed => 2,
        }
    }

    const fn from_code(c: u8) -> Self {
        match c {
            1 => Self::Registered,
            2 => Self::Failed,
            _ => Self::NotRequested,
        }
    }
}

/// Canlı pipeline sayaçları (paylaşılan, kilitsiz).
#[derive(Debug)]
pub struct PipelineMetrics {
    // --- TX ---
    pub(crate) tx_wakeups: AtomicU64,
    pub(crate) tx_frames: AtomicU64,
    pub(crate) tx_silence_packets: AtomicU64,
    pub(crate) tx_dropped_queue_full: AtomicU64,
    pub(crate) tx_rejected: AtomicU64,
    pub(crate) tx_datagram_bytes: AtomicU64,
    pub(crate) tx_payload_bytes: AtomicU64,
    pub(crate) tx_fec_frames: AtomicU64,
    pub(crate) tx_skipped_frames: AtomicU64,
    pub(crate) tx_preroll_frames: AtomicU64,
    pub(crate) tx_encode_errors: AtomicU64,
    pub(crate) tx_param_errors: AtomicU64,
    pub(crate) tx_unmute_flushed_samples: AtomicU64,
    pub(crate) capture_stale_samples: AtomicU64,
    pub(crate) capture_resampler_dropped: AtomicU64,
    pub(crate) encoder_bitrate_bps: AtomicU32,
    pub(crate) tx_hist: DurationHistogram,
    // --- RX ---
    pub(crate) rx_wakeups: AtomicU64,
    pub(crate) rx_timeouts: AtomicU64,
    pub(crate) rx_datagrams: AtomicU64,
    pub(crate) rx_bad_datagrams: AtomicU64,
    pub(crate) rx_frames: AtomicU64,
    pub(crate) rx_blocks: AtomicU64,
    pub(crate) rx_decode_errors: AtomicU64,
    pub(crate) rx_render_dropped: AtomicU64,
    pub(crate) rx_played: AtomicU64,
    pub(crate) rx_late: AtomicU64,
    pub(crate) rx_concealed: AtomicU64,
    pub(crate) rx_fec_recovered: AtomicU64,
    pub(crate) rx_silence_frames: AtomicU64,
    pub(crate) rx_overflow_dropped: AtomicU64,
    pub(crate) rx_rebuffers: AtomicU64,
    pub(crate) rx_resyncs: AtomicU64,
    pub(crate) rx_frame_switches: AtomicU64,
    pub(crate) rx_frame_switch_stray: AtomicU64,
    pub(crate) rx_frame_switch_silence_frames: AtomicU64,
    pub(crate) rx_frame_ms: AtomicU32,
    pub(crate) rx_received: AtomicU64,
    pub(crate) rx_rejected: AtomicU64,
    pub(crate) jitter_target_ms: AtomicU32,
    pub(crate) jitter_depth_ms: AtomicU32,
    pub(crate) jitter_us: AtomicU32,
    /// Kayma düzeltmesi (ppm × 1000).
    pub(crate) drift_milli_ppm: AtomicI64,
    pub(crate) rx_hist: DurationHistogram,
    /// Son gelen alıcı raporu (karşının raporu): [aralık, beklenen, alınan, geç] ve
    /// [gizlenen, fec, jitter, derinlik] 16'şar bit.
    pub(crate) peer_report_a: AtomicU64,
    pub(crate) peer_report_b: AtomicU64,
    pub(crate) peer_reports: AtomicU64,
    // --- ortak ---
    pub(crate) tx_restarts: AtomicU32,
    pub(crate) rx_restarts: AtomicU32,
    pub(crate) tx_mmcss: AtomicU8,
    pub(crate) rx_mmcss: AtomicU8,
    /// Son MMCSS kayıt hatası (ham HRESULT; 0 = yok).
    pub(crate) tx_mmcss_error: AtomicU32,
    pub(crate) rx_mmcss_error: AtomicU32,
    pub(crate) events_dropped: AtomicU64,
    /// RT thread'lerinin **uyguladığı** medya durumu (bit alanı, [`AppliedMedia`]); denetleyici
    /// istenen durumla karşılaştırıp onay verir (REVIEW T005-B4).
    pub(crate) media_applied: AtomicU8,
    /// TX/RX'in uyguladığı medya komutu sayısı (N5): `media_applied` yayımlandıktan **sonra**
    /// `Release` ile artar. Denetleyici gönderdiği sayıyla karşılaştırır (ABA önlemi).
    pub(crate) tx_media_seq: AtomicU64,
    pub(crate) rx_media_seq: AtomicU64,
}

/// RT thread'lerinin uyguladığı medya durumu (denetleyicinin onay kaynağı).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AppliedMedia {
    /// TX susturmayı uyguladı.
    pub tx_muted: bool,
    /// TX sağırlığı uyguladı.
    pub tx_deafened: bool,
    /// RX sağırlığı uyguladı (sessiz çalıyor).
    pub rx_deafened: bool,
    /// TX'te PTT tuşu basılı.
    pub ptt_pressed: bool,
}

const MEDIA_TX_MUTED: u8 = 1;
const MEDIA_TX_DEAFENED: u8 = 2;
const MEDIA_RX_DEAFENED: u8 = 4;
const MEDIA_PTT_PRESSED: u8 = 8;
const MEDIA_TX_MASK: u8 = MEDIA_TX_MUTED | MEDIA_TX_DEAFENED | MEDIA_PTT_PRESSED;

impl PipelineMetrics {
    /// `tx_deadline_us`/`rx_deadline_us`: frame hesap süresi bunu aşarsa deadline-miss.
    pub fn new(tx_deadline_us: u32, rx_deadline_us: u32) -> Self {
        Self {
            tx_wakeups: AtomicU64::new(0),
            tx_frames: AtomicU64::new(0),
            tx_silence_packets: AtomicU64::new(0),
            tx_dropped_queue_full: AtomicU64::new(0),
            tx_rejected: AtomicU64::new(0),
            tx_datagram_bytes: AtomicU64::new(0),
            tx_payload_bytes: AtomicU64::new(0),
            tx_fec_frames: AtomicU64::new(0),
            tx_skipped_frames: AtomicU64::new(0),
            tx_preroll_frames: AtomicU64::new(0),
            tx_encode_errors: AtomicU64::new(0),
            tx_param_errors: AtomicU64::new(0),
            tx_unmute_flushed_samples: AtomicU64::new(0),
            capture_stale_samples: AtomicU64::new(0),
            capture_resampler_dropped: AtomicU64::new(0),
            encoder_bitrate_bps: AtomicU32::new(0),
            tx_hist: DurationHistogram::new(tx_deadline_us),
            rx_wakeups: AtomicU64::new(0),
            rx_timeouts: AtomicU64::new(0),
            rx_datagrams: AtomicU64::new(0),
            rx_bad_datagrams: AtomicU64::new(0),
            rx_frames: AtomicU64::new(0),
            rx_blocks: AtomicU64::new(0),
            rx_decode_errors: AtomicU64::new(0),
            rx_render_dropped: AtomicU64::new(0),
            rx_played: AtomicU64::new(0),
            rx_late: AtomicU64::new(0),
            rx_concealed: AtomicU64::new(0),
            rx_fec_recovered: AtomicU64::new(0),
            rx_silence_frames: AtomicU64::new(0),
            rx_overflow_dropped: AtomicU64::new(0),
            rx_rebuffers: AtomicU64::new(0),
            rx_resyncs: AtomicU64::new(0),
            rx_frame_switches: AtomicU64::new(0),
            rx_frame_switch_stray: AtomicU64::new(0),
            rx_frame_switch_silence_frames: AtomicU64::new(0),
            rx_frame_ms: AtomicU32::new(0),
            rx_received: AtomicU64::new(0),
            rx_rejected: AtomicU64::new(0),
            jitter_target_ms: AtomicU32::new(0),
            jitter_depth_ms: AtomicU32::new(0),
            jitter_us: AtomicU32::new(0),
            drift_milli_ppm: AtomicI64::new(0),
            rx_hist: DurationHistogram::new(rx_deadline_us),
            peer_report_a: AtomicU64::new(0),
            peer_report_b: AtomicU64::new(0),
            peer_reports: AtomicU64::new(0),
            tx_restarts: AtomicU32::new(0),
            rx_restarts: AtomicU32::new(0),
            tx_mmcss: AtomicU8::new(0),
            rx_mmcss: AtomicU8::new(0),
            tx_mmcss_error: AtomicU32::new(0),
            rx_mmcss_error: AtomicU32::new(0),
            events_dropped: AtomicU64::new(0),
            media_applied: AtomicU8::new(0),
            tx_media_seq: AtomicU64::new(0),
            rx_media_seq: AtomicU64::new(0),
        }
    }

    #[inline]
    pub(crate) fn add(counter: &AtomicU64, n: u64) {
        counter.fetch_add(n, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// TX'in uyguladığı durumu yayımlar (RT güvenli: kilitsiz atomik; değişmediyse yazmaz).
    #[inline]
    pub(crate) fn publish_tx_media(&self, muted: bool, deafened: bool, ptt_pressed: bool) {
        let bits = (if muted { MEDIA_TX_MUTED } else { 0 })
            | (if deafened { MEDIA_TX_DEAFENED } else { 0 })
            | (if ptt_pressed { MEDIA_PTT_PRESSED } else { 0 });
        let mut cur = self.media_applied.load(Ordering::Relaxed);
        // RX yalnız kendi bitini yazar; yarış en çok bir kez yeniden dener (sınırlı döngü).
        for _ in 0..4 {
            if cur & MEDIA_TX_MASK == bits {
                return;
            }
            match self.media_applied.compare_exchange_weak(
                cur,
                (cur & !MEDIA_TX_MASK) | bits,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(v) => cur = v,
            }
        }
    }

    /// RX'in uyguladığı sağırlığı yayımlar (RT güvenli).
    #[inline]
    pub(crate) fn publish_rx_media(&self, deafened: bool) {
        let cur = self.media_applied.load(Ordering::Relaxed) & MEDIA_RX_DEAFENED != 0;
        if cur != deafened {
            if deafened {
                self.media_applied
                    .fetch_or(MEDIA_RX_DEAFENED, Ordering::Release);
            } else {
                self.media_applied
                    .fetch_and(!MEDIA_RX_DEAFENED, Ordering::Release);
            }
        }
    }

    /// Bu turda uygulanan medya komutlarını sayar (yayımdan sonra çağrılır; RT güvenli).
    #[inline]
    pub(crate) fn add_media_applied(&self, rx: bool, n: u64) {
        if n > 0 {
            let c = if rx {
                &self.rx_media_seq
            } else {
                &self.tx_media_seq
            };
            c.fetch_add(n, Ordering::Release);
        }
    }

    /// Uygulanan medya komutu sayıları `(tx, rx)` (N5).
    pub fn media_applied_seq(&self) -> (u64, u64) {
        (
            self.tx_media_seq.load(Ordering::Acquire),
            self.rx_media_seq.load(Ordering::Acquire),
        )
    }

    /// RT thread'lerinin uyguladığı medya durumu.
    pub fn applied_media(&self) -> AppliedMedia {
        let v = self.media_applied.load(Ordering::Acquire);
        AppliedMedia {
            tx_muted: v & MEDIA_TX_MUTED != 0,
            tx_deafened: v & MEDIA_TX_DEAFENED != 0,
            rx_deafened: v & MEDIA_RX_DEAFENED != 0,
            ptt_pressed: v & MEDIA_PTT_PRESSED != 0,
        }
    }

    pub(crate) fn set_mmcss(&self, rx: bool, status: MmcssStatus) {
        let slot = if rx { &self.rx_mmcss } else { &self.tx_mmcss };
        slot.store(status.code(), Ordering::Relaxed);
    }

    pub(crate) fn set_mmcss_error(&self, rx: bool, hresult: i32) {
        let slot = if rx {
            &self.rx_mmcss_error
        } else {
            &self.tx_mmcss_error
        };
        slot.store(hresult as u32, Ordering::Relaxed);
    }

    pub(crate) fn store_peer_report(&self, r: &ReceiverReport) {
        let a = (u64::from(r.interval_ms) << 48)
            | (u64::from(r.expected) << 32)
            | (u64::from(r.received) << 16)
            | u64::from(r.late);
        let b = (u64::from(r.concealed) << 48)
            | (u64::from(r.fec_recovered) << 32)
            | (u64::from(r.jitter_ms) << 16)
            | u64::from(r.buffer_depth_ms);
        self.peer_report_a.store(a, Ordering::Relaxed);
        self.peer_report_b.store(b, Ordering::Relaxed);
        self.peer_reports.fetch_add(1, Ordering::Release);
    }

    /// TX frame süre histogramı.
    pub fn tx_histogram(&self) -> HistogramSnapshot {
        self.tx_hist.snapshot()
    }

    /// RX frame süre histogramı.
    pub fn rx_histogram(&self) -> HistogramSnapshot {
        self.rx_hist.snapshot()
    }

    /// Anlık görüntü (alanlar ayrı ayrı okunur; tutarlılık yaklaşık).
    pub fn snapshot(&self) -> PipelineSnapshot {
        let l = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let peer_report = if self.peer_reports.load(Ordering::Acquire) == 0 {
            None
        } else {
            let a = self.peer_report_a.load(Ordering::Relaxed);
            let b = self.peer_report_b.load(Ordering::Relaxed);
            let f = |v: u64, shift: u32| u16::try_from((v >> shift) & 0xFFFF).unwrap_or(0);
            Some(ReceiverReport {
                interval_ms: f(a, 48),
                expected: f(a, 32),
                received: f(a, 16),
                late: f(a, 0),
                concealed: f(b, 48),
                fec_recovered: f(b, 32),
                jitter_ms: f(b, 16),
                buffer_depth_ms: f(b, 0),
            })
        };
        PipelineSnapshot {
            tx_wakeups: l(&self.tx_wakeups),
            tx_frames: l(&self.tx_frames),
            tx_silence_packets: l(&self.tx_silence_packets),
            tx_dropped_queue_full: l(&self.tx_dropped_queue_full),
            tx_rejected: l(&self.tx_rejected),
            tx_datagram_bytes: l(&self.tx_datagram_bytes),
            tx_payload_bytes: l(&self.tx_payload_bytes),
            tx_fec_frames: l(&self.tx_fec_frames),
            tx_skipped_frames: l(&self.tx_skipped_frames),
            tx_preroll_frames: l(&self.tx_preroll_frames),
            tx_encode_errors: l(&self.tx_encode_errors),
            tx_param_errors: l(&self.tx_param_errors),
            tx_unmute_flushed_samples: l(&self.tx_unmute_flushed_samples),
            capture_stale_samples: l(&self.capture_stale_samples),
            capture_resampler_dropped: l(&self.capture_resampler_dropped),
            encoder_bitrate_bps: self.encoder_bitrate_bps.load(Ordering::Relaxed),
            tx_hist: self.tx_hist.snapshot(),
            rx_wakeups: l(&self.rx_wakeups),
            rx_timeouts: l(&self.rx_timeouts),
            rx_datagrams: l(&self.rx_datagrams),
            rx_bad_datagrams: l(&self.rx_bad_datagrams),
            rx_frames: l(&self.rx_frames),
            rx_blocks: l(&self.rx_blocks),
            rx_decode_errors: l(&self.rx_decode_errors),
            rx_render_dropped: l(&self.rx_render_dropped),
            rx_played: l(&self.rx_played),
            rx_late: l(&self.rx_late),
            rx_concealed: l(&self.rx_concealed),
            rx_fec_recovered: l(&self.rx_fec_recovered),
            rx_silence_frames: l(&self.rx_silence_frames),
            rx_overflow_dropped: l(&self.rx_overflow_dropped),
            rx_rebuffers: l(&self.rx_rebuffers),
            rx_resyncs: l(&self.rx_resyncs),
            rx_frame_switches: l(&self.rx_frame_switches),
            rx_frame_switch_stray: l(&self.rx_frame_switch_stray),
            rx_frame_switch_silence_frames: l(&self.rx_frame_switch_silence_frames),
            rx_frame_ms: self.rx_frame_ms.load(Ordering::Relaxed),
            rx_received: l(&self.rx_received),
            rx_rejected: l(&self.rx_rejected),
            jitter_target_ms: self.jitter_target_ms.load(Ordering::Relaxed),
            jitter_depth_ms: self.jitter_depth_ms.load(Ordering::Relaxed),
            jitter_us: self.jitter_us.load(Ordering::Relaxed),
            #[allow(clippy::cast_precision_loss)]
            drift_ppm: self.drift_milli_ppm.load(Ordering::Relaxed) as f64 / 1000.0,
            rx_hist: self.rx_hist.snapshot(),
            peer_report,
            tx_restarts: self.tx_restarts.load(Ordering::Relaxed),
            rx_restarts: self.rx_restarts.load(Ordering::Relaxed),
            tx_mmcss: MmcssStatus::from_code(self.tx_mmcss.load(Ordering::Relaxed)),
            rx_mmcss: MmcssStatus::from_code(self.rx_mmcss.load(Ordering::Relaxed)),
            tx_mmcss_error: self.tx_mmcss_error.load(Ordering::Relaxed),
            rx_mmcss_error: self.rx_mmcss_error.load(Ordering::Relaxed),
            events_dropped: l(&self.events_dropped),
        }
    }
}

/// [`PipelineMetrics`] anlık görüntüsü.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PipelineSnapshot {
    /// TX thread'inin işlem turu (yakalama uyandırması ya da canlılık zaman aşımı).
    pub tx_wakeups: u64,
    /// Kodlanıp kuyruğa alınan ses frame'i (ön-kayıt dahil).
    pub tx_frames: u64,
    /// Gönderilen `SILENCE` paketi (tekrarlar dahil).
    pub tx_silence_packets: u64,
    /// Gönderim kuyruğu dolu olduğu için atılan yeni datagram (`SendOutcome::DroppedFull`).
    pub tx_dropped_queue_full: u64,
    /// Gönderim ucunun reddettiği datagram (bağlantı kapalı/boyut).
    pub tx_rejected: u64,
    /// Kuyruğa alınan datagram baytı (8 B başlık dahil; QUIC/UDP/IP hariç).
    pub tx_datagram_bytes: u64,
    /// Kuyruğa alınan Opus yükü baytı.
    pub tx_payload_bytes: u64,
    /// LBRR (FEC) taşıyan frame.
    pub tx_fec_frames: u64,
    /// Bayat yakalama atıldığı için atlanan (gönderilmemiş, sıra numarası harcanmış) frame.
    pub tx_skipped_frames: u64,
    /// PTT ön-kaydından gönderilen frame.
    pub tx_preroll_frames: u64,
    /// Encode hatası.
    pub tx_encode_errors: u64,
    /// Reddedilen encoder parametresi.
    pub tx_param_errors: u64,
    /// Susturma/sağırlık açılışında (ve panik kurtarmada) atılan yakalama birikimi
    /// (aralıklı örnek; gizlilik B1).
    pub tx_unmute_flushed_samples: u64,
    /// Yakalama halkasında hedef/yaş politikasıyla atılan bayat örnek (aralıklı).
    pub capture_stale_samples: u64,
    /// TX resampler FIFO'sunda taşmayla atılan örnek.
    pub capture_resampler_dropped: u64,
    /// Etkin encoder bitrate'i (bps).
    pub encoder_bitrate_bps: u32,
    /// TX frame süre histogramı.
    pub tx_hist: HistogramSnapshot,
    /// RX'in render uyandırmasıyla yaptığı tur.
    pub rx_wakeups: u64,
    /// RX canlılık zaman aşımı (ses üretilmez; yalnız komut/durma denetimi).
    pub rx_timeouts: u64,
    /// RX'in kuyruktan aldığı datagram.
    pub rx_datagrams: u64,
    /// Ayrıştırılamayan datagram.
    pub rx_bad_datagrams: u64,
    /// Üretilen 20 ms frame (ses, PLC, FEC, sessizlik dahil).
    pub rx_frames: u64,
    /// Render halkasına yazılan 10 ms blok.
    pub rx_blocks: u64,
    /// Decode/PLC hatası.
    pub rx_decode_errors: u64,
    /// Render halkası dolu olduğu için atılan örnek.
    pub rx_render_dropped: u64,
    /// Jitter buffer: çözülmek üzere verilen paket.
    pub rx_played: u64,
    /// Jitter buffer: geç gelip atılan paket.
    pub rx_late: u64,
    /// Jitter buffer: PLC ile gizlenen frame.
    pub rx_concealed: u64,
    /// Jitter buffer: FEC ile kurtarılan frame.
    pub rx_fec_recovered: u64,
    /// Jitter buffer: `SILENCE` boşluğu frame'i (kayıp değil).
    pub rx_silence_frames: u64,
    /// Jitter buffer: taşmada atılan paket.
    pub rx_overflow_dropped: u64,
    /// Jitter buffer: akış durup yeniden tamponlama.
    pub rx_rebuffers: u64,
    /// Jitter buffer: yeniden eşleme.
    pub rx_resyncs: u64,
    /// Gelen frame süresi değişimi (10 ↔ 20 ms şerit geçişi; B5b).
    pub rx_frame_switches: u64,
    /// Geçişten sonra gelen eski süreli geç paket ya da en kısa bekleme (200 ms) içinde gelen
    /// öteki süreli paket (atıldı; N7).
    pub rx_frame_switch_stray: u64,
    /// Şerit geçişi kaynaklı sessiz/tamponlama frame'i (yeni şerit hedef derinliğe dolarken;
    /// N7).
    pub rx_frame_switch_silence_frames: u64,
    /// Çalınan şeridin frame süresi (ms; 0: henüz üretim yok).
    pub rx_frame_ms: u32,
    /// Jitter buffer: biçimi geçerli paket.
    pub rx_received: u64,
    /// Jitter buffer: reddedilen paket.
    pub rx_rejected: u64,
    /// Jitter hedefi (ms).
    pub jitter_target_ms: u32,
    /// Jitter derinliği (ms).
    pub jitter_depth_ms: u32,
    /// Varış jitter tahmini (µs).
    pub jitter_us: u32,
    /// Kayma düzeltmesi (ppm; pozitif: tampon fazla, hızlı tüket).
    pub drift_ppm: f64,
    /// RX frame süre histogramı.
    pub rx_hist: HistogramSnapshot,
    /// Karşıdan gelen son alıcı raporu.
    pub peer_report: Option<ReceiverReport>,
    /// TX yeniden başlatma.
    pub tx_restarts: u32,
    /// RX yeniden başlatma.
    pub rx_restarts: u32,
    /// TX MMCSS durumu.
    pub tx_mmcss: MmcssStatus,
    /// RX MMCSS durumu.
    pub rx_mmcss: MmcssStatus,
    /// TX MMCSS kayıt hatası (ham HRESULT, `u32` olarak; 0 = yok).
    pub tx_mmcss_error: u32,
    /// RX MMCSS kayıt hatası.
    pub rx_mmcss_error: u32,
    /// Olay kuyruğu dolu olduğu için atılan pipeline olayı.
    pub events_dropped: u64,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn peer_report_roundtrip() {
        let m = PipelineMetrics::new(10_000, 10_000);
        assert_eq!(m.snapshot().peer_report, None);
        let r = ReceiverReport {
            interval_ms: 1000,
            expected: 50,
            received: 48,
            late: 1,
            concealed: 2,
            fec_recovered: 0,
            jitter_ms: 7,
            buffer_depth_ms: 40,
        };
        m.store_peer_report(&r);
        assert_eq!(m.snapshot().peer_report, Some(r));
        m.set_mmcss(true, MmcssStatus::Failed);
        assert_eq!(m.snapshot().rx_mmcss, MmcssStatus::Failed);
        assert_eq!(m.snapshot().tx_mmcss, MmcssStatus::NotRequested);
    }
}
