//! WASAPI event-driven shared mode arka ucu (`wasapi` 0.28; ADR-003). Sahibi: T002.
//!
//! - Her akış kendi thread'inde: COM (MTA) başlatma → cihaz → `IAudioClient2`
//!   kategori/RAW (**`Initialize`'dan önce**, ADR-003 Ek A) → karışım biçimi (olduğu gibi
//!   kabul; dönüşüm yok, `autoconvert: false`) → `Initialize(EventsShared)` → ducking tercihi
//!   → MMCSS kaydı (thread başında, `!Send` koruyucu) → `Start` → olay döngüsü.
//! - Olay döngüsünde RT gövdesi yalnızca WASAPI tampon çağrıları
//!   (`GetNextPacketSize`/`GetBuffer`/`ReleaseBuffer`/`GetCurrentPadding`), önceden ayrılmış
//!   tamponlara kopya, [`crate::processor`] işlemcileri ve atomik sayaçlardır. Debug'da
//!   [`rt_section`] (`assert_no_alloc`) içinde çalışır. `read_from_device_to_deque` gibi
//!   tampon büyütebilen yollar kullanılmaz.
//! - Çıkışta (temiz durma, hata, panik/unwind) sıra: `Stop` (`StopGuard`) → MMCSS geri
//!   alma (`MmcssGuard`) → COM nesneleri → `CoUninitialize` (`ComGuard`). Tümü thread'in
//!   yerel koruyucularıdır; bildirim sırasının tersiyle aynı thread'de düşer.
//! - Olay döngüsü [`crate::supervisor`] kurallarıyla sınırlıdır: zaman aşımında cihaz
//!   yoklanır, art arda zaman aşımı/hata sınırında ve `WAIT_FAILED`'da akış `AudioError`
//!   ile biter.
//! - Cihaz adı/kimliği hiçbir düzeyde loglanmaz (yalnız biçim, periyot, HRESULT).
//!
//! Gerçek cihaz gerektiren testler `tests/wasapi_device.rs`'te `#[ignore]`'dur.
#![cfg(windows)]

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;

use sv_core::audio::{
    AudioBackend, AudioStream, CaptureInfo, CaptureWiring, DeviceFormat, DeviceId, DeviceInfo,
    DeviceSelector, Direction, RenderWiring, StreamCategory, StreamOptions,
};
use sv_core::error::AudioError;
use sv_core::redact::Redacted;
use wasapi::{
    AudioCaptureClient, AudioClient, AudioClientProperties, AudioRenderClient, Device,
    DeviceEnumerator, Handle, Role, SampleType, StreamMode, StreamOption, WasapiError, WaveFormat,
};
use windows::Win32::Foundation::{GetLastError, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::WaitForSingleObject;

use crate::convert::{RawMixFormat, bytes_per_frame, classify_mix_format};
use crate::hresult::{audio_error_from_hresult, codes};
use crate::mmcss::{MmcssGuard, MmcssTask};
use crate::processor::{CaptureProcessor, RenderProcessor, RtClock, elapsed_us, rt_section};
use crate::stats::StreamMetrics;
use crate::stream::{FormatProbe, StreamThreadResult, ThreadStream};
use crate::supervisor::{LoopPolicy, LoopSupervisor, Step, WaitOutcome};

/// `E_FAIL`: crate'in `HRESULT` taşımayan hataları için.
#[allow(clippy::cast_possible_wrap)]
const E_FAIL: i32 = 0x8000_4005_u32 as i32;
/// `HRESULT_FROM_WIN32(WAIT_TIMEOUT)`: akış thread'i açılışta yanıt vermedi.
#[allow(clippy::cast_possible_wrap)]
const E_OPEN_TIMEOUT: i32 = 0x8007_0102_u32 as i32;

/// Kabul edilen periyot aralığı (ms).
const PERIOD_MS_RANGE: core::ops::RangeInclusive<u32> = 3..=100;

/// Arka uç ayarları.
#[derive(Debug, Clone)]
pub struct WasapiConfig {
    /// Ses thread'lerinin MMCSS görevi; `None` = MMCSS kaydı yok (yalnız tanı için).
    pub mmcss_task: Option<MmcssTask>,
    /// Akış thread'inin açılışı tamamlaması için süre.
    pub open_timeout: Duration,
    /// Olay döngüsü sınırları: bekleme zaman aşımı, art arda hata ve art arda zaman aşımı
    /// (aşılırsa akış `AudioError` ile biter; [`crate::supervisor`]).
    pub loop_policy: LoopPolicy,
}

impl Default for WasapiConfig {
    fn default() -> Self {
        Self {
            mmcss_task: Some(MmcssTask::ProAudio),
            open_timeout: Duration::from_secs(5),
            loop_policy: LoopPolicy::default(),
        }
    }
}

/// WASAPI `AudioBackend`.
#[derive(Debug, Clone, Default)]
pub struct WasapiBackend {
    config: WasapiConfig,
}

impl WasapiBackend {
    /// Verilen ayarlarla arka uç.
    pub fn new(config: WasapiConfig) -> Self {
        Self { config }
    }

    /// Yakalama akışı açar; somut tutamaç (histogram/sayaç erişimi) döner.
    pub fn open_capture_stream(
        &self,
        options: &StreamOptions,
        wiring: CaptureWiring,
    ) -> Result<ThreadStream, AudioError> {
        let config = self.config.clone();
        let options_t = options.clone();
        spawn_stream(Direction::Capture, &self.config, move |stop, ready| {
            capture_thread(&config, &options_t, wiring, &stop, ready)
        })
    }

    /// Render akışı açar; somut tutamaç döner.
    pub fn open_render_stream(
        &self,
        options: &StreamOptions,
        wiring: RenderWiring,
    ) -> Result<ThreadStream, AudioError> {
        let config = self.config.clone();
        let options_t = options.clone();
        spawn_stream(Direction::Render, &self.config, move |stop, ready| {
            render_thread(&config, &options_t, wiring, &stop, ready)
        })
    }
}

impl AudioBackend for WasapiBackend {
    fn list_devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
        with_mta(move || list_devices_inner(direction))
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

impl FormatProbe for WasapiBackend {
    fn mix_format(
        &self,
        direction: Direction,
        device: &DeviceSelector,
    ) -> Result<DeviceFormat, AudioError> {
        let device = device.clone();
        with_mta(move || {
            let en = DeviceEnumerator::new().map_err(|e| map_err(&e))?;
            let dev = resolve_device(&en, direction, &device)?;
            let client = dev.get_iaudioclient().map_err(|e| map_err(&e))?;
            let wf = client.get_mixformat().map_err(|e| map_err(&e))?;
            device_format_of(&wf)
        })
    }
}

// ---------------------------------------------------------------------------
// COM, hata eşleme, saat
// ---------------------------------------------------------------------------

/// Başlatılmış akışı (`IAudioClient::Start` sonrası) düşerken `Stop` ile durdurur: temiz
/// çıkışta, hata dönüşünde ve panik/unwind'da. MMCSS ve COM koruyucularından sonra
/// bildirilir ki önce o düşsün.
struct StopGuard<'a>(&'a AudioClient);

impl Drop for StopGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.stop_stream();
    }
}

/// Bu thread'in COM (MTA) başlatması; `Drop`'ta aynı thread'de `CoUninitialize`.
struct ComGuard {
    _not_send: PhantomData<*const ()>,
}

impl ComGuard {
    fn init_mta() -> Result<Self, AudioError> {
        let hr = wasapi::initialize_mta();
        // S_OK ve S_FALSE başarıdır ve dengelenmelidir; RPC_E_CHANGED_MODE başarısızdır.
        if hr.is_ok() {
            Ok(Self {
                _not_send: PhantomData,
            })
        } else {
            Err(audio_error_from_hresult(hr.0))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: bu thread'deki başarılı `initialize_mta` çağrısını dengeler (`ComGuard`
        // yalnız başarıda oluşur ve `!Send` olduğundan aynı thread'de düşer). Thread'in tüm
        // COM nesneleri, koruyucudan önce dönen iç fonksiyonların yerelleridir; bu noktada
        // hepsi düşmüştür.
        unsafe { wasapi::deinitialize() };
    }
}

/// Yeni bir MTA thread'inde `f`'yi çalıştırır (çağıranın COM durumu — ör. UI thread'inin
/// STA'sı — etkilenmez). RT dışı kurulum yolları için.
fn with_mta<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, AudioError> + Send + 'static,
) -> Result<T, AudioError> {
    let handle = std::thread::Builder::new()
        .name("sv-audio-query".to_owned())
        .spawn(move || {
            let _com = ComGuard::init_mta()?;
            f()
        })
        .map_err(|_| AudioError::Backend(E_FAIL))?;
    handle.join().map_err(|_| AudioError::Backend(E_FAIL))?
}

fn wasapi_code(e: &WasapiError) -> i32 {
    match e {
        WasapiError::Windows(w) => w.code().0,
        WasapiError::DeviceNotFound(_) => codes::E_NOTFOUND,
        WasapiError::UnsupportedFormat | WasapiError::UnsupportedSubformat(_) => {
            codes::AUDCLNT_E_UNSUPPORTED_FORMAT
        }
        _ => E_FAIL,
    }
}

fn map_err(e: &WasapiError) -> AudioError {
    audio_error_from_hresult(wasapi_code(e))
}

/// Mutlak QPC saati (100 ns), WASAPI yakalama paketi zaman damgasıyla aynı taban.
struct QpcClock {
    freq: u64,
}

impl QpcClock {
    fn new() -> Self {
        let mut f: i64 = 0;
        // SAFETY: geçerli yerel değişkene işaretçi; Windows XP+ üzerinde başarısız olmaz.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        Self {
            freq: u64::try_from(f).unwrap_or(0).max(1),
        }
    }
}

impl RtClock for QpcClock {
    fn now_100ns(&self) -> u64 {
        let mut c: i64 = 0;
        // SAFETY: geçerli yerel değişkene işaretçi; allocation yok, başarısız olmaz.
        let _ = unsafe { QueryPerformanceCounter(&mut c) };
        let c = u128::from(u64::try_from(c).unwrap_or(0));
        u64::try_from(c * 10_000_000 / u128::from(self.freq)).unwrap_or(u64::MAX)
    }
}

// ---------------------------------------------------------------------------
// Cihaz ve biçim
// ---------------------------------------------------------------------------

fn wdir(direction: Direction) -> wasapi::Direction {
    match direction {
        Direction::Capture => wasapi::Direction::Capture,
        Direction::Render => wasapi::Direction::Render,
    }
}

fn resolve_device(
    en: &DeviceEnumerator,
    direction: Direction,
    selector: &DeviceSelector,
) -> Result<Device, AudioError> {
    let dir = wdir(direction);
    let dev = match selector {
        DeviceSelector::Default => en.get_default_device_for_role(dir, Role::Console),
        DeviceSelector::Communications => en.get_default_device_for_role(dir, Role::Communications),
        DeviceSelector::Id(id) => en.get_device(id.expose()),
    }
    .map_err(|e| map_err(&e))?;
    if dev.get_direction() != dir {
        return Err(AudioError::DeviceNotFound);
    }
    Ok(dev)
}

fn device_format_of(wf: &WaveFormat) -> Result<DeviceFormat, AudioError> {
    let is_float = match wf.get_subformat() {
        Ok(SampleType::Float) => true,
        Ok(SampleType::Int) => false,
        Err(_) => return Err(AudioError::FormatUnsupported),
    };
    classify_mix_format(&RawMixFormat {
        sample_rate_hz: wf.get_samplespersec(),
        channels: wf.get_nchannels(),
        is_float,
        container_bits: wf.get_bitspersample(),
        valid_bits: wf.get_validbitspersample(),
        block_align: wf.get_blockalign(),
    })
}

fn list_devices_inner(direction: Direction) -> Result<Vec<DeviceInfo>, AudioError> {
    let dir = wdir(direction);
    let en = DeviceEnumerator::new().map_err(|e| map_err(&e))?;
    // Uç nokta yoksa (ör. CI runner) varsayılan sorgusu E_NOTFOUND döner: liste boş olur.
    let default_id = en
        .get_default_device_for_role(dir, Role::Console)
        .and_then(|d| d.get_id())
        .ok();
    let coll = en.get_device_collection(dir).map_err(|e| map_err(&e))?;
    let mut out = Vec::new();
    for dev in &coll {
        let dev = dev.map_err(|e| map_err(&e))?;
        let id = dev.get_id().map_err(|e| map_err(&e))?;
        let name = dev.get_friendlyname().unwrap_or_default();
        let is_default = default_id.as_deref() == Some(id.as_str());
        out.push(DeviceInfo {
            id: DeviceId::new(id),
            name: Redacted::new(name),
            direction,
            is_default,
            // DOĞRULANMADI/eksik: uç nokta veri yolu (PKEY_Device_EnumeratorName) için
            // `windows` özellikleri etkin değil; Bluetooth tespiti T011'de.
            likely_bluetooth: false,
        });
    }
    Ok(out)
}

/// Açılışta uzlaşılan akış parametreleri.
struct Prepared {
    client: AudioClient,
    handle: Handle,
    format: DeviceFormat,
    buffer_frames: u32,
    period_us: u32,
}

fn category(c: StreamCategory) -> wasapi::StreamCategory {
    match c {
        StreamCategory::Other => wasapi::StreamCategory::Other,
        StreamCategory::Communications => wasapi::StreamCategory::Communications,
        StreamCategory::GameChat => wasapi::StreamCategory::GameChat,
    }
}

fn prepare(direction: Direction, options: &StreamOptions) -> Result<Prepared, AudioError> {
    if !PERIOD_MS_RANGE.contains(&options.period_ms) {
        return Err(AudioError::Backend(codes::E_INVALIDARG));
    }
    let en = DeviceEnumerator::new().map_err(|e| map_err(&e))?;
    let dev = resolve_device(&en, direction, &options.device)?;
    let mut client = dev.get_iaudioclient().map_err(|e| map_err(&e))?;

    // Kategori ve RAW, Initialize'dan önce (ADR-003 Ek A). RAW desteklenmiyorsa RAW'sız
    // yeniden denenir; IAudioClient2 hiç yoksa özelliksiz sürülür (yalnız uyarı).
    let base = AudioClientProperties::new().set_category(category(options.category));
    let props = if options.raw {
        base.set_option(StreamOption::Raw)
    } else {
        base
    };
    let mut raw_applied = options.raw;
    if let Err(e) = client.set_properties(props) {
        raw_applied = false;
        let hr = wasapi_code(&e);
        tracing::warn!(
            ?direction,
            hr = format_args!("{hr:#010x}"),
            "SetClientProperties failed"
        );
        if options.raw
            && let Err(e2) = client.set_properties(base)
        {
            let hr2 = wasapi_code(&e2);
            tracing::warn!(
                ?direction,
                hr = format_args!("{hr2:#010x}"),
                "SetClientProperties (no RAW) failed"
            );
        }
    }

    let wf = client.get_mixformat().map_err(|e| map_err(&e))?;
    let format = device_format_of(&wf)?;
    let (default_period_hns, _min_period_hns) =
        client.get_device_period().map_err(|e| map_err(&e))?;
    let buffer_hns = i64::from(options.period_ms) * 10_000;
    client
        .initialize_client(
            &wf,
            wdir(direction),
            StreamMode::EventsShared {
                autoconvert: false,
                buffer_duration_hns: buffer_hns,
            },
            None,
        )
        .map_err(|e| map_err(&e))?;
    let handle = client.set_get_eventhandle().map_err(|e| map_err(&e))?;
    let buffer_frames = client.get_buffer_size().map_err(|e| map_err(&e))?;
    if buffer_frames == 0 {
        return Err(AudioError::Backend(E_FAIL));
    }

    // Ducking: TRUE = bu oturum açılınca Windows diğer uygulamaları kısmasın (ADR-003).
    if options.opt_out_of_ducking {
        match client
            .get_audiosessioncontrol()
            .and_then(|s| s.set_ducking_preference(true))
        {
            Ok(()) => tracing::debug!(?direction, "SetDuckingPreference(TRUE) ok"),
            Err(e) => {
                let hr = wasapi_code(&e);
                tracing::warn!(
                    ?direction,
                    hr = format_args!("{hr:#010x}"),
                    "SetDuckingPreference failed"
                );
            }
        }
    }

    // Callback deadline'ı: istenen periyot ile motorun varsayılan periyodunun büyüğü.
    let engine_us = u32::try_from(default_period_hns / 10).unwrap_or(u32::MAX);
    let period_us = options.period_ms.saturating_mul(1_000).max(engine_us);
    let latency_hns = client.get_stream_latency().unwrap_or(0);
    tracing::info!(
        ?direction,
        rate = format.sample_rate_hz,
        channels = format.channels,
        sample_format = ?format.sample_format,
        buffer_frames,
        period_us,
        stream_latency_us = latency_hns / 10,
        category = ?options.category,
        raw = raw_applied,
        "wasapi stream initialized"
    );
    Ok(Prepared {
        client,
        handle,
        format,
        buffer_frames,
        period_us,
    })
}

// ---------------------------------------------------------------------------
// Akış thread'leri
// ---------------------------------------------------------------------------

type Ready = SyncSender<Result<(DeviceFormat, Arc<StreamMetrics>), AudioError>>;

fn spawn_stream(
    direction: Direction,
    config: &WasapiConfig,
    body: impl FnOnce(Arc<AtomicBool>, Ready) -> StreamThreadResult + Send + 'static,
) -> Result<ThreadStream, AudioError> {
    let (tx, rx) = sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = Arc::clone(&stop);
    let name = match direction {
        Direction::Capture => "sv-audio-capture",
        Direction::Render => "sv-audio-render",
    };
    let handle = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || body(stop_t, tx))
        .map_err(|_| AudioError::Backend(E_FAIL))?;
    match rx.recv_timeout(config.open_timeout) {
        Ok(Ok((format, metrics))) => {
            Ok(ThreadStream::new(direction, format, metrics, stop, handle))
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(RecvTimeoutError::Disconnected) => {
            // Thread hazır demeden bitti (panik): sonucu al.
            match handle.join() {
                Ok(Err(e)) => Err(e),
                _ => Err(AudioError::Backend(E_FAIL)),
            }
        }
        Err(RecvTimeoutError::Timeout) => {
            // Thread COM çağrısında takıldı: durmasını iste, bekleme (UI donmasın).
            stop.store(true, Ordering::Release);
            tracing::warn!(?direction, "audio stream open timed out");
            Err(AudioError::Backend(E_OPEN_TIMEOUT))
        }
    }
}

/// Hazır sinyalini bir kez gönderen yardımcı; hata yolunda hatayı da iletir.
fn fail(ready: &Ready, e: AudioError) -> StreamThreadResult {
    let _ = ready.try_send(Err(e));
    Err(e)
}

fn register_mmcss(
    config: &WasapiConfig,
    metrics: &StreamMetrics,
    direction: Direction,
) -> Option<MmcssGuard> {
    let task = config.mmcss_task?;
    match MmcssGuard::register(task) {
        Ok(g) => {
            metrics.set_mmcss(true);
            tracing::debug!(?direction, task_index = g.task_index(), "MMCSS registered");
            Some(g)
        }
        Err(hr) => {
            metrics.set_mmcss(false);
            tracing::warn!(
                ?direction,
                hr = format_args!("{hr:#010x}"),
                "MMCSS registration failed"
            );
            None
        }
    }
}

/// Olay beklemesi: zaman aşımı ile başarısızlığı ayırır (`wasapi::Handle::wait_for_event`
/// ikisini de `EventTimeout` döndürür; `WAIT_FAILED` ayırt edilmezse döngü beklemeden döner).
fn wait_event(handle: &Handle, timeout_ms: u32) -> WaitOutcome {
    // SAFETY: `as_handle` `handle`'ın sahip olduğu geçerli olay tutamacını ödünç verir;
    // `handle` bu çağrı boyunca yaşar ve tutamaç kapatılmaz. `WaitForSingleObject`
    // bellek yazmaz.
    let r = unsafe { WaitForSingleObject(handle.as_handle(), timeout_ms) };
    if r == WAIT_OBJECT_0 {
        WaitOutcome::Signaled
    } else if r == WAIT_TIMEOUT {
        WaitOutcome::TimedOut
    } else if r == WAIT_FAILED {
        // SAFETY: `GetLastError` yalnız thread'in son hata kodunu okur.
        let code = unsafe { GetLastError() };
        let hr = code.to_hresult().0;
        WaitOutcome::Failed(if hr == 0 { E_FAIL } else { hr })
    } else {
        // WAIT_ABANDONED olaylar için tanımsız; başarısızlık sayılır.
        WaitOutcome::Failed(E_FAIL)
    }
}

fn capture_thread(
    config: &WasapiConfig,
    options: &StreamOptions,
    wiring: CaptureWiring,
    stop: &AtomicBool,
    ready: Ready,
) -> StreamThreadResult {
    let com = match ComGuard::init_mta() {
        Ok(c) => c,
        Err(e) => return fail(&ready, e),
    };
    let result = capture_loop(config, options, wiring, stop, &ready);
    drop(com);
    if let Err(e) = result {
        tracing::warn!(error = %e, "capture stream ended");
    }
    result
}

fn capture_loop(
    config: &WasapiConfig,
    options: &StreamOptions,
    wiring: CaptureWiring,
    stop: &AtomicBool,
    ready: &Ready,
) -> StreamThreadResult {
    let p = match prepare(Direction::Capture, options) {
        Ok(p) => p,
        Err(e) => return fail(ready, e),
    };
    let cc: AudioCaptureClient = match p.client.get_audiocaptureclient() {
        Ok(c) => c,
        Err(e) => return fail(ready, map_err(&e)),
    };
    let bpf = match bytes_per_frame(&p.format) {
        Some(b) => b,
        None => return fail(ready, AudioError::FormatUnsupported),
    };
    let max_frames = p.buffer_frames as usize;
    let metrics = Arc::new(StreamMetrics::new(p.period_us));
    let mut processor =
        match CaptureProcessor::new(p.format, max_frames, wiring.sink, Arc::clone(&metrics)) {
            Ok(x) => x,
            Err(e) => return fail(ready, e),
        };
    let mut bytes = vec![0u8; max_frames * bpf].into_boxed_slice();
    let _mmcss = register_mmcss(config, &metrics, Direction::Capture);
    let clock = QpcClock::new();
    if let Err(e) = p.client.start_stream() {
        return fail(ready, map_err(&e));
    }
    // `_mmcss`'ten sonra bildirilir: her çıkışta (panik/unwind dahil) önce `Stop`.
    let _stop = StopGuard(&p.client);
    let _ = ready.try_send(Ok((p.format, Arc::clone(&metrics))));

    let mut sup = LoopSupervisor::new(config.loop_policy);
    let timeout_ms = sup.policy().event_timeout_ms;
    let mut result = Ok(());
    while !stop.load(Ordering::Acquire) {
        let outcome = wait_event(&p.handle, timeout_ms);
        // Zaman aşımında hafif yoklama: cihaz geçersizleştiyse `DEVICE_INVALIDATED` döner.
        match sup.after_wait(outcome, &metrics, || {
            cc.get_next_packet_size()
                .map(|_| ())
                .map_err(|e| wasapi_code(&e))
        }) {
            Step::Process => {}
            Step::Continue => continue,
            Step::End(e) => {
                result = Err(e);
                break;
            }
        }
        let t0 = clock.now_100ns();
        let r = rt_section(|| capture_cycle(&cc, &mut bytes, bpf, &mut processor));
        metrics.record_callback(elapsed_us(t0, clock.now_100ns()));
        if let Some(e) = sup.after_cycle(r, &metrics) {
            result = Err(e);
            break;
        }
    }
    result
}

/// Bir yakalama olayı: bekleyen tüm paketleri okur. RT gövdesi.
fn capture_cycle(
    cc: &AudioCaptureClient,
    bytes: &mut [u8],
    bpf: usize,
    processor: &mut CaptureProcessor,
) -> Result<(), i32> {
    loop {
        match cc.get_next_packet_size() {
            Ok(Some(n)) if n > 0 => {}
            Ok(_) => return Ok(()),
            Err(e) => return Err(wasapi_code(&e)),
        }
        let (frames, info) = cc.read_from_device(bytes).map_err(|e| wasapi_code(&e))?;
        if frames == 0 {
            return Ok(());
        }
        let len = (frames as usize).saturating_mul(bpf);
        let packet = bytes.get(..len).unwrap_or(&[]);
        processor.on_packet(
            packet,
            CaptureInfo {
                qpc_position_100ns: info.timestamp,
                discontinuity: info.flags.data_discontinuity,
            },
        );
    }
}

fn render_thread(
    config: &WasapiConfig,
    options: &StreamOptions,
    wiring: RenderWiring,
    stop: &AtomicBool,
    ready: Ready,
) -> StreamThreadResult {
    let com = match ComGuard::init_mta() {
        Ok(c) => c,
        Err(e) => return fail(&ready, e),
    };
    let result = render_loop(config, options, wiring, stop, &ready);
    drop(com);
    if let Err(e) = result {
        tracing::warn!(error = %e, "render stream ended");
    }
    result
}

fn render_loop(
    config: &WasapiConfig,
    options: &StreamOptions,
    wiring: RenderWiring,
    stop: &AtomicBool,
    ready: &Ready,
) -> StreamThreadResult {
    let p = match prepare(Direction::Render, options) {
        Ok(p) => p,
        Err(e) => return fail(ready, e),
    };
    let rc: AudioRenderClient = match p.client.get_audiorenderclient() {
        Ok(c) => c,
        Err(e) => return fail(ready, map_err(&e)),
    };
    let bpf = match bytes_per_frame(&p.format) {
        Some(b) => b,
        None => return fail(ready, AudioError::FormatUnsupported),
    };
    let max_frames = p.buffer_frames as usize;
    let metrics = Arc::new(StreamMetrics::new(p.period_us));
    let mut processor =
        match RenderProcessor::new(p.format, max_frames, wiring, Arc::clone(&metrics)) {
            Ok(x) => x,
            Err(e) => return fail(ready, e),
        };
    let mut bytes = vec![0u8; max_frames * bpf].into_boxed_slice();
    let _mmcss = register_mmcss(config, &metrics, Direction::Render);
    let clock = QpcClock::new();
    // Ön dolgu (Start'tan önce, MS önerisi): halka boşsa sessizlik; underrun sayılmaz,
    // RX uyandırılır.
    if let Err(hr) = render_cycle(
        &p.client,
        &rc,
        &mut bytes,
        bpf,
        p.buffer_frames,
        &mut processor,
        clock.now_100ns(),
    ) {
        return fail(ready, audio_error_from_hresult(hr));
    }
    if let Err(e) = p.client.start_stream() {
        return fail(ready, map_err(&e));
    }
    // `_mmcss`'ten sonra bildirilir: her çıkışta (panik/unwind dahil) önce `Stop`.
    let _stop = StopGuard(&p.client);
    let _ = ready.try_send(Ok((p.format, Arc::clone(&metrics))));

    let mut sup = LoopSupervisor::new(config.loop_policy);
    let timeout_ms = sup.policy().event_timeout_ms;
    let mut result = Ok(());
    while !stop.load(Ordering::Acquire) {
        let outcome = wait_event(&p.handle, timeout_ms);
        match sup.after_wait(outcome, &metrics, || {
            p.client
                .get_current_padding()
                .map(|_| ())
                .map_err(|e| wasapi_code(&e))
        }) {
            Step::Process => {}
            Step::Continue => continue,
            Step::End(e) => {
                result = Err(e);
                break;
            }
        }
        let t0 = clock.now_100ns();
        let r = rt_section(|| {
            render_cycle(
                &p.client,
                &rc,
                &mut bytes,
                bpf,
                p.buffer_frames,
                &mut processor,
                t0,
            )
        });
        metrics.record_callback(elapsed_us(t0, clock.now_100ns()));
        if let Some(e) = sup.after_cycle(r, &metrics) {
            result = Err(e);
            break;
        }
    }
    result
}

/// Bir render olayı: boş yer kadar kare doldurur. RT gövdesi.
fn render_cycle(
    client: &AudioClient,
    rc: &AudioRenderClient,
    bytes: &mut [u8],
    bpf: usize,
    buffer_frames: u32,
    processor: &mut RenderProcessor,
    qpc_100ns: u64,
) -> Result<(), i32> {
    let padding = client.get_current_padding().map_err(|e| wasapi_code(&e))?;
    let avail = buffer_frames.saturating_sub(padding) as usize;
    if avail == 0 {
        return Ok(());
    }
    let Some(buf) = bytes.get_mut(..avail.saturating_mul(bpf)) else {
        return Err(E_FAIL);
    };
    processor.render(buf, qpc_100ns);
    rc.write_to_device(buf, None).map_err(|e| {
        // Kaynaktan çekilen örnekler cihaza ulaşmadı: kayıp underrun olarak sayılır (D4).
        processor.on_write_failed();
        wasapi_code(&e)
    })
}
