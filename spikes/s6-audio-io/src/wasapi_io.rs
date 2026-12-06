//! `wasapi` 0.28 ile event-driven shared mode ölçümleri.

use crate::common::{
    click_len, click_sample, dbfs_to_lin, lin_to_dbfs, mark_rt, qpc_100ns, Mmcss, OnsetDetector,
};
use crate::shared::{Shared, MAX_EVENTS};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wasapi::{
    AudioClient, AudioClientProperties, Device, DeviceEnumerator, Direction, Handle, Role,
    SampleType, StreamCategory, StreamMode, StreamOption, TimingMode, WaveFormat,
};

// ---------------------------------------------------------------------------
// Cihaz özellikleri (ad yazılmaz; yalnızca tür bilgisi)
// ---------------------------------------------------------------------------

fn prop_string(dev: &Device, key: &windows::Win32::Foundation::PROPERTYKEY) -> String {
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PropVariantToStringAlloc,
    };
    use windows::Win32::System::Com::{CoTaskMemFree, STGM_READ};
    let imm = dev.as_immdevice();
    // SAFETY: COM bu thread'de başlatıldı; IMMDevice geçerli. PROPVARIANT okunduktan sonra temizlenir,
    // PWSTR CoTaskMemFree ile serbest bırakılır.
    unsafe {
        let store = match imm.OpenPropertyStore(STGM_READ) {
            Ok(s) => s,
            Err(e) => return format!("<err {:#x}>", e.code().0),
        };
        let mut pv = match store.GetValue(key) {
            Ok(v) => v,
            Err(e) => return format!("<err {:#x}>", e.code().0),
        };
        let out = match PropVariantToStringAlloc(&pv) {
            Ok(p) => {
                let s = p.to_string().unwrap_or_else(|_| "<utf16?>".into());
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }
            Err(e) => format!("<empty {:#x}>", e.code().0),
        };
        let _ = PropVariantClear(&mut pv);
        out
    }
}

pub fn device_kind(dev: &Device) -> String {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_EnumeratorName;
    use windows::Win32::Media::Audio::PKEY_AudioEndpoint_FormFactor;
    use windows::Win32::Storage::EnhancedStorage::PKEY_Devices_AudioDevice_RawProcessingSupported;
    let en = prop_string(dev, &PKEY_Device_EnumeratorName);
    let ff = prop_string(dev, &PKEY_AudioEndpoint_FormFactor);
    let ff_name = match ff.as_str() {
        "0" => "RemoteNetwork",
        "1" => "Speakers",
        "2" => "LineLevel",
        "3" => "Headphones",
        "4" => "Microphone",
        "5" => "Headset",
        "6" => "Handset",
        "7" => "UnknownDigitalPassthrough",
        "8" => "SPDIF",
        "9" => "DigitalAudioDisplay(HDMI/DP)",
        "10" => "UnknownFormFactor",
        _ => "?",
    };
    let bus = match en.to_ascii_uppercase().as_str() {
        "USB" => "USB",
        "HDAUDIO" => "HDAudio(analog/HDMI on-board)",
        e if e.starts_with("BTH") => "Bluetooth",
        "SWD" | "MMDEVAPI" | "ROOT" => "software/virtual",
        _ => "other",
    };
    let raw = prop_string(dev, &PKEY_Devices_AudioDevice_RawProcessingSupported);
    format!("bus={bus} (enumerator={en}) formfactor={ff_name}({ff}) raw_supported={raw}")
}

// ---------------------------------------------------------------------------
// Akış açma
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct StreamOpts {
    pub role: Role,
    pub category: Option<StreamCategory>, // None = SetClientProperties çağrılmaz
    pub raw: bool,
    pub ac3_min_period: bool,
    pub duck_pref: Option<bool>,
}

impl StreamOpts {
    pub fn default_console() -> Self {
        Self {
            role: Role::Console,
            category: None,
            raw: false,
            ac3_min_period: false,
            duck_pref: None,
        }
    }
}

pub struct Opened {
    pub client: AudioClient,
    pub handle: Handle,
    pub fmt: WaveFormat,
    pub bufsize: u32,
    pub period_frames_nominal: u32,
    pub info: String,
}

fn e2s(e: wasapi::WasapiError) -> String {
    match &e {
        wasapi::WasapiError::Windows(w) => format!("hr={:#010x} ({})", w.code().0, w.message()),
        _ => format!("{e}"),
    }
}

pub fn open(dir: Direction, opts: &StreamOpts) -> Result<Opened, String> {
    let en = DeviceEnumerator::new().map_err(|e| format!("DeviceEnumerator: {}", e2s(e)))?;
    let dev = en
        .get_default_device_for_role(dir, opts.role)
        .map_err(|e| format!("get_default_device({dir},{}) : {}", opts.role, e2s(e)))?;
    let mut info = String::new();
    info.push_str(&format!("device: {}\n", device_kind(&dev)));
    let mut client = dev
        .get_iaudioclient()
        .map_err(|e| format!("get_iaudioclient: {}", e2s(e)))?;
    if opts.category.is_some() || opts.raw {
        let mut p = AudioClientProperties::new();
        if let Some(c) = opts.category {
            p = p.set_category(c);
        }
        if opts.raw {
            p = p.set_option(StreamOption::Raw);
        }
        client
            .set_properties(p)
            .map_err(|e| format!("SetClientProperties: {}", e2s(e)))?;
        info.push_str("SetClientProperties: OK\n");
    }
    let fmt = client
        .get_mixformat()
        .map_err(|e| format!("GetMixFormat: {}", e2s(e)))?;
    info.push_str(&format!("mixformat: {fmt}\n"));
    let (def_p, min_p) = client
        .get_device_period()
        .map_err(|e| format!("GetDevicePeriod: {}", e2s(e)))?;
    info.push_str(&format!(
        "GetDevicePeriod: default={:.3}ms min={:.3}ms\n",
        def_p as f64 / 1e4,
        min_p as f64 / 1e4
    ));
    let sr = fmt.get_samplespersec();
    let ac3 = match client.get_shared_mode_engine_period(&fmt) {
        Ok(p) => {
            info.push_str(&format!(
                "IAudioClient3::GetSharedModeEnginePeriod (frames @{sr}): default={} fundamental={} min={} max={} (min={:.3}ms)\n",
                p.default,
                p.fundamental,
                p.min,
                p.max,
                p.min as f64 * 1000.0 / sr as f64
            ));
            Some(p)
        }
        Err(e) => {
            info.push_str(&format!(
                "IAudioClient3::GetSharedModeEnginePeriod: ERR {}\n",
                e2s(e)
            ));
            None
        }
    };
    let period_frames_nominal = if opts.ac3_min_period {
        let p = ac3.ok_or_else(|| "GetSharedModeEnginePeriod failed".to_string())?;
        client
            .initialize_shared_audio_stream(&fmt, TimingMode::Events, p.min)
            .map_err(|e| format!("InitializeSharedAudioStream(min={}): {}", p.min, e2s(e)))?;
        info.push_str(&format!(
            "init: IAudioClient3::InitializeSharedAudioStream period={} frames\n",
            p.min
        ));
        p.min
    } else {
        client
            .initialize_client(
                &fmt,
                dir,
                StreamMode::EventsShared {
                    autoconvert: false,
                    buffer_duration_hns: def_p,
                },
                None,
            )
            .map_err(|e| format!("Initialize(EventsShared, buf={def_p}hns): {}", e2s(e)))?;
        info.push_str(&format!(
            "init: IAudioClient::Initialize EventsShared buffer_duration={:.3}ms\n",
            def_p as f64 / 1e4
        ));
        ((def_p as u64 * sr as u64 + 5_000_000) / 10_000_000) as u32
    };
    match client.get_current_shared_mode_engine_period() {
        Ok((_f, per)) => info.push_str(&format!(
            "GetCurrentSharedModeEnginePeriod: {per} frames ({:.3}ms)\n",
            per as f64 * 1000.0 / sr as f64
        )),
        Err(e) => info.push_str(&format!(
            "GetCurrentSharedModeEnginePeriod: ERR {}\n",
            e2s(e)
        )),
    }
    let bufsize = client
        .get_buffer_size()
        .map_err(|e| format!("GetBufferSize: {}", e2s(e)))?;
    let lat = client
        .get_stream_latency()
        .map_err(|e| format!("GetStreamLatency: {}", e2s(e)))?;
    info.push_str(&format!(
        "GetBufferSize: {bufsize} frames ({:.3}ms)  GetStreamLatency: {:.3}ms\n",
        bufsize as f64 * 1000.0 / sr as f64,
        lat as f64 / 1e4
    ));
    if let Some(pref) = opts.duck_pref {
        let r = client
            .get_audiosessioncontrol()
            .and_then(|s| s.set_ducking_preference(pref));
        match r {
            Ok(()) => info.push_str(&format!("SetDuckingPreference({pref}): S_OK\n")),
            Err(e) => info.push_str(&format!("SetDuckingPreference({pref}): ERR {}\n", e2s(e))),
        }
    }
    let handle = client
        .set_get_eventhandle()
        .map_err(|e| format!("SetEventHandle: {}", e2s(e)))?;
    Ok(Opened {
        client,
        handle,
        fmt,
        bufsize,
        period_frames_nominal,
        info,
    })
}

// ---------------------------------------------------------------------------
// Örnek dönüşümleri (allocation yok)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Fmt {
    float: bool,
    bits: u16,
    ch: usize,
    bpf: usize,
    sr: u32,
}

fn fmt_of(f: &WaveFormat) -> Fmt {
    Fmt {
        float: matches!(f.get_subformat(), Ok(SampleType::Float)),
        bits: f.get_bitspersample(),
        ch: f.get_nchannels() as usize,
        bpf: f.get_blockalign() as usize,
        sr: f.get_samplespersec(),
    }
}

#[inline]
fn read_ch0(f: Fmt, bytes: &[u8], frames: usize, out: &mut [f32]) {
    for (i, o) in out.iter_mut().enumerate().take(frames) {
        let off = i * f.bpf;
        *o = match (f.float, f.bits) {
            (true, 32) => {
                f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            }
            (false, 16) => i16::from_le_bytes([bytes[off], bytes[off + 1]]) as f32 / 32768.0,
            (false, 32) => {
                i32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                    as f32
                    / 2_147_483_648.0
            }
            _ => 0.0,
        };
    }
}

#[inline]
fn write_all_ch(f: Fmt, out: &mut [u8], frame: usize, v: f32) {
    let off = frame * f.bpf;
    for c in 0..f.ch {
        match (f.float, f.bits) {
            (true, 32) => {
                let o = off + c * 4;
                out[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
            (false, 16) => {
                let o = off + c * 2;
                out[o..o + 2].copy_from_slice(&((v * 32767.0) as i16).to_le_bytes());
            }
            (false, 32) => {
                let o = off + c * 4;
                out[o..o + 4].copy_from_slice(&((v as f64 * 2_147_483_647.0) as i32).to_le_bytes());
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------

pub fn probe(show_names: bool) -> Result<(), String> {
    let en = DeviceEnumerator::new().map_err(e2s)?;
    for dir in [Direction::Capture, Direction::Render] {
        let def_console = en
            .get_default_device_for_role(dir, Role::Console)
            .and_then(|d| d.get_id());
        let def_comm = en
            .get_default_device_for_role(dir, Role::Communications)
            .and_then(|d| d.get_id());
        let coll = en.get_device_collection(dir).map_err(e2s)?;
        let count = coll.get_nbr_devices().map_err(e2s)?;
        let def_console = match def_console {
            Ok(id) => id,
            Err(e) => {
                println!(
                    "== {dir}: active endpoints={count}; default console device: NONE {}",
                    e2s(e)
                );
                String::new()
            }
        };
        let def_comm = match def_comm {
            Ok(id) => id,
            Err(e) => {
                println!("== {dir}: default communications device: NONE {}", e2s(e));
                String::new()
            }
        };
        println!(
            "== {dir}: active endpoints={count}; default console == default communications: {}",
            !def_console.is_empty() && def_console == def_comm
        );
        for (i, d) in (&coll).into_iter().enumerate() {
            let d = match d {
                Ok(d) => d,
                Err(e) => {
                    println!("  [{i}] ERR {}", e2s(e));
                    continue;
                }
            };
            let id = d.get_id().unwrap_or_default();
            let mut tag = String::new();
            if id == def_console {
                tag.push_str(" [default-console]");
            }
            if id == def_comm {
                tag.push_str(" [default-communications]");
            }
            println!("  [{i}]{tag} {}", device_kind(&d));
            if show_names {
                println!("       name: {}", d.get_friendlyname().unwrap_or_default());
            }
            match d.get_iaudioclient() {
                Ok(c) => {
                    if let Ok(f) = c.get_mixformat() {
                        println!("       mixformat: {f}");
                        if let Ok(p) = c.get_shared_mode_engine_period(&f) {
                            println!(
                                "       AC3 engine period frames: default={} fundamental={} min={} max={}",
                                p.default, p.fundamental, p.min, p.max
                            );
                        }
                    }
                    if let Ok((dp, mp)) = c.get_device_period() {
                        println!(
                            "       device period: default={:.3}ms min={:.3}ms",
                            dp as f64 / 1e4,
                            mp as f64 / 1e4
                        );
                    }
                }
                Err(e) => println!("       get_iaudioclient ERR {}", e2s(e)),
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Matris: rol × kategori × RAW × yön; kısa (300 ms) sessiz çalıştırma
// ---------------------------------------------------------------------------

pub fn matrix(include_ac3: bool) -> Result<(), String> {
    println!("dir;role;category;raw;open;GetStreamLatency_ms;buffer_frames;events_in_300ms;capture_peak_dBFS;duck_pref_true;note");
    for dir in [Direction::Capture, Direction::Render] {
        for role in [Role::Console, Role::Communications] {
            for cat in [
                None,
                Some(StreamCategory::Other),
                Some(StreamCategory::Communications),
            ] {
                for raw in [false, true] {
                    let opts = StreamOpts {
                        role,
                        category: cat,
                        raw,
                        ac3_min_period: false,
                        duck_pref: Some(true),
                    };
                    let catname = match cat {
                        None => "none(no SetClientProperties)".to_string(),
                        Some(c) => format!("{c:?}"),
                    };
                    match open(dir, &opts) {
                        Ok(o) => {
                            let (events, peak, note) = short_run(dir, &o, 300);
                            let lat = o
                                .client
                                .get_stream_latency()
                                .map(|l| format!("{:.3}", l as f64 / 1e4))
                                .unwrap_or_else(e2s);
                            let duck = if o.info.contains("SetDuckingPreference(true): S_OK") {
                                "S_OK".to_string()
                            } else {
                                o.info
                                    .lines()
                                    .find(|l| l.starts_with("SetDuckingPreference"))
                                    .unwrap_or("?")
                                    .to_string()
                            };
                            println!(
                                "{dir};{role};{catname};{raw};OK;{lat};{};{events};{:.1};{duck};{note}",
                                o.bufsize,
                                lin_to_dbfs(peak)
                            );
                        }
                        Err(e) => println!("{dir};{role};{catname};{raw};FAIL;;;;;;{e}"),
                    }
                }
            }
        }
    }
    if include_ac3 {
        println!("\n== IAudioClient3 InitializeSharedAudioStream(min period), 1 s, Console role, category=Communications");
        for dir in [Direction::Capture, Direction::Render] {
            let opts = StreamOpts {
                role: Role::Console,
                category: Some(StreamCategory::Communications),
                raw: false,
                ac3_min_period: true,
                duck_pref: Some(true),
            };
            match open(dir, &opts) {
                Ok(o) => {
                    print!("[{dir}]\n{}", o.info);
                    let (events, _peak, note) = short_run(dir, &o, 1000);
                    println!(
                        "events in 1000 ms: {events} => mean period {:.3} ms {note}",
                        if events > 0 {
                            1000.0 / events as f64
                        } else {
                            0.0
                        }
                    );
                }
                Err(e) => println!("[{dir}] FAIL {e}"),
            }
        }
    }
    Ok(())
}

/// Akışı `ms` süre çalıştırır; olay sayısı, yakalama tepe değeri, not döner.
/// Render tarafı yalnızca sessizlik yazar.
fn short_run(dir: Direction, o: &Opened, ms: u64) -> (u32, f32, String) {
    let f = fmt_of(&o.fmt);
    let mut buf = vec![0u8; o.bufsize as usize * f.bpf];
    let mut mono = vec![0f32; o.bufsize as usize];
    let mut peak = 0f32;
    let mut events = 0u32;
    let mut note = String::new();
    let cap = if dir == Direction::Capture {
        o.client.get_audiocaptureclient().ok()
    } else {
        None
    };
    let ren = if dir == Direction::Render {
        o.client.get_audiorenderclient().ok()
    } else {
        None
    };
    if let Some(r) = &ren {
        if let Ok(av) = o.client.get_available_space_in_frames() {
            let _ = r.write_to_device(&buf[..av as usize * f.bpf], None);
        }
    }
    if let Err(e) = o.client.start_stream() {
        return (0, 0.0, format!("start_stream ERR {}", e2s(e)));
    }
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(ms) {
        if o.handle.wait_for_event(200).is_err() {
            note.push_str("timeout ");
            continue;
        }
        events += 1;
        if let Some(c) = &cap {
            while let Ok(Some(n)) = c.get_next_packet_size() {
                if n == 0 {
                    break;
                }
                match c.read_from_device(&mut buf) {
                    Ok((fr, _info)) => {
                        read_ch0(f, &buf, fr as usize, &mut mono);
                        for s in &mono[..fr as usize] {
                            peak = peak.max(s.abs());
                        }
                    }
                    Err(e) => {
                        note.push_str(&format!("read ERR {} ", e2s(e)));
                        break;
                    }
                }
            }
        }
        if let Some(r) = &ren {
            if let Ok(av) = o.client.get_available_space_in_frames() {
                buf.fill(0);
                let _ = r.write_to_device(&buf[..av as usize * f.bpf], None);
            }
        }
    }
    let _ = o.client.stop_stream();
    (events, peak, note)
}

// ---------------------------------------------------------------------------
// Uzun koşu: capture + render thread'leri, MMCSS, jitter, glitch, loopback
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum RenderSource {
    Silence,
    Clicks { amp: f32, interval_ms: u32 },
}

pub fn run_capture_thread(
    shared: Arc<Shared>,
    opts: StreamOpts,
    mmcss_task: Option<&'static str>,
    det_threshold: f32,
) -> String {
    let hr = wasapi::initialize_mta();
    let mut log = format!("[capture] CoInitializeEx(MTA) hr={:#x}\n", hr.0);
    let o = match open(Direction::Capture, &opts) {
        Ok(o) => o,
        Err(e) => {
            shared.failed.store(true, Ordering::SeqCst);
            shared.ready.fetch_add(1, Ordering::SeqCst);
            return format!("{log}[capture] OPEN FAILED: {e}\n");
        }
    };
    log.push_str(&o.info);
    let f = fmt_of(&o.fmt);
    shared.cap_sr.store(f.sr, Ordering::Relaxed);
    shared.cap_nominal_us.store(
        o.period_frames_nominal as u64 * 1_000_000 / f.sr as u64,
        Ordering::Relaxed,
    );
    let cap = match o.client.get_audiocaptureclient() {
        Ok(c) => c,
        Err(e) => {
            shared.failed.store(true, Ordering::SeqCst);
            shared.ready.fetch_add(1, Ordering::SeqCst);
            return format!("{log}[capture] GetService(capture) ERR {}\n", e2s(e));
        }
    };
    let mm = mmcss_task.map(Mmcss::register);
    if let Some(m) = &mm {
        log.push_str(&format!("[capture] MMCSS: {}\n", m.result));
    }
    // Önceden ayrılmış tamponlar (paket ≤ tampon boyutu).
    let mut buf = vec![0u8; o.bufsize as usize * f.bpf * 2];
    let mut mono = vec![0f32; o.bufsize as usize * 2];
    let holdoff = f.sr as u64 / 4;
    let mut det = OnsetDetector::new(det_threshold, holdoff);
    shared.ready.fetch_add(1, Ordering::SeqCst);
    while shared.ready.load(Ordering::SeqCst) < 2 && !shared.failed.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
    if let Err(e) = o.client.start_stream() {
        shared.failed.store(true, Ordering::SeqCst);
        return format!("{log}[capture] start ERR {}\n", e2s(e));
    }
    let mut prev_t = 0u64;
    let mut next_index: u64 = 0;
    let mut packets: u64 = 0;
    mark_rt(true);
    while !shared.stop.load(Ordering::Relaxed) {
        if o.handle.wait_for_event(200).is_err() {
            shared.cap_timeouts.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let t = qpc_100ns();
        if prev_t != 0 {
            shared.cap_interval.record((t - prev_t) / 10);
        }
        prev_t = t;
        loop {
            match cap.get_next_packet_size() {
                Ok(Some(n)) if n > 0 => {}
                Ok(_) => break,
                Err(_) => {
                    shared.cap_errors.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            }
            let (fr, info) = match cap.read_from_device(&mut buf) {
                Ok(x) => x,
                Err(_) => {
                    shared.cap_errors.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            };
            if fr == 0 {
                break;
            }
            if packets > 0 {
                if info.flags.data_discontinuity {
                    shared.cap_discontinuity.fetch_add(1, Ordering::Relaxed);
                }
                if info.index != next_index {
                    shared.cap_index_gaps.fetch_add(1, Ordering::Relaxed);
                }
            }
            if info.flags.timestamp_error {
                shared.cap_ts_errors.fetch_add(1, Ordering::Relaxed);
            }
            if info.flags.silent {
                shared.cap_silent_pkts.fetch_add(1, Ordering::Relaxed);
            }
            next_index = info.index + fr as u64;
            packets += 1;
            shared.cap_packets.fetch_add(1, Ordering::Relaxed);
            shared.cap_frames.fetch_add(fr as u64, Ordering::Relaxed);
            read_ch0(f, &buf, fr as usize, &mut mono);
            let mut pk = 0f32;
            for s in &mono[..fr as usize] {
                pk = pk.max(s.abs());
            }
            shared
                .cap_peak_bits
                .fetch_max(pk.to_bits(), Ordering::Relaxed);
            if let Some(j) = det.process(&mono[..fr as usize]) {
                let k = shared.det_n.fetch_add(1, Ordering::Relaxed);
                if k < MAX_EVENTS {
                    shared.det_read[k].store(qpc_100ns(), Ordering::Relaxed);
                    let frame_t = info.timestamp + j as u64 * 10_000_000 / f.sr as u64;
                    shared.det_frame[k].store(frame_t, Ordering::Relaxed);
                }
            }
        }
        shared.cap_work.record((qpc_100ns() - t) / 10);
    }
    mark_rt(false);
    let _ = o.client.stop_stream();
    drop(mm);
    log
}

pub fn run_render_thread(
    shared: Arc<Shared>,
    opts: StreamOpts,
    mmcss_task: Option<&'static str>,
    src: RenderSource,
) -> String {
    let hr = wasapi::initialize_mta();
    let mut log = format!("[render] CoInitializeEx(MTA) hr={:#x}\n", hr.0);
    let o = match open(Direction::Render, &opts) {
        Ok(o) => o,
        Err(e) => {
            shared.failed.store(true, Ordering::SeqCst);
            shared.ready.fetch_add(1, Ordering::SeqCst);
            return format!("{log}[render] OPEN FAILED: {e}\n");
        }
    };
    log.push_str(&o.info);
    let f = fmt_of(&o.fmt);
    shared.ren_nominal_us.store(
        o.period_frames_nominal as u64 * 1_000_000 / f.sr as u64,
        Ordering::Relaxed,
    );
    let ren = match o.client.get_audiorenderclient() {
        Ok(c) => c,
        Err(e) => {
            shared.failed.store(true, Ordering::SeqCst);
            shared.ready.fetch_add(1, Ordering::SeqCst);
            return format!("{log}[render] GetService(render) ERR {}\n", e2s(e));
        }
    };
    let mm = mmcss_task.map(Mmcss::register);
    if let Some(m) = &mm {
        log.push_str(&format!("[render] MMCSS: {}\n", m.result));
    }
    let mut out = vec![0u8; o.bufsize as usize * f.bpf];
    // Ön doldurma: sessizlik
    if let Ok(av) = o.client.get_available_space_in_frames() {
        let _ = ren.write_to_device(&out[..av as usize * f.bpf], None);
    }
    let (amp, interval_frames) = match src {
        RenderSource::Silence => (0.0, u64::MAX),
        RenderSource::Clicks { amp, interval_ms } => (amp, interval_ms as u64 * f.sr as u64 / 1000),
    };
    let clen = click_len(f.sr);
    let mut since_click: u64 = 0;
    let mut click_phase: usize = usize::MAX; // MAX = klik çalmıyor
    shared.ready.fetch_add(1, Ordering::SeqCst);
    while shared.ready.load(Ordering::SeqCst) < 2 && !shared.failed.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
    if let Err(e) = o.client.start_stream() {
        shared.failed.store(true, Ordering::SeqCst);
        return format!("{log}[render] start ERR {}\n", e2s(e));
    }
    let mut prev_t = 0u64;
    let mut wakes: u64 = 0;
    mark_rt(true);
    while !shared.stop.load(Ordering::Relaxed) {
        if o.handle.wait_for_event(200).is_err() {
            shared.ren_timeouts.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let t = qpc_100ns();
        if prev_t != 0 {
            shared.ren_interval.record((t - prev_t) / 10);
        }
        prev_t = t;
        wakes += 1;
        let padding = match o.client.get_current_padding() {
            Ok(p) => p,
            Err(_) => {
                shared.ren_errors.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        if wakes > 5 && padding == 0 {
            shared.ren_underruns.fetch_add(1, Ordering::Relaxed);
        }
        let avail = (o.bufsize - padding) as usize;
        if avail == 0 {
            shared.ren_no_space.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let chunk = &mut out[..avail * f.bpf];
        if amp == 0.0 {
            chunk.fill(0);
        } else {
            for fr in 0..avail {
                if click_phase == usize::MAX && fr == 0 && since_click >= interval_frames {
                    click_phase = 0;
                    since_click = 0;
                    let k = shared.click_n.fetch_add(1, Ordering::Relaxed);
                    if k < MAX_EVENTS {
                        let tw = qpc_100ns();
                        shared.click_write[k].store(tw, Ordering::Relaxed);
                        shared.click_sched[k].store(
                            tw + padding as u64 * 10_000_000 / f.sr as u64,
                            Ordering::Relaxed,
                        );
                    }
                }
                let v = if click_phase != usize::MAX {
                    let v = click_sample(click_phase, f.sr, amp);
                    click_phase += 1;
                    if click_phase >= clen {
                        click_phase = usize::MAX;
                    }
                    v
                } else {
                    0.0
                };
                write_all_ch(f, chunk, fr, v);
                since_click = since_click.saturating_add(1);
            }
        }
        if ren.write_to_device(chunk, None).is_err() {
            shared.ren_errors.fetch_add(1, Ordering::Relaxed);
        }
        shared.ren_frames.fetch_add(avail as u64, Ordering::Relaxed);
        shared.ren_work.record((qpc_100ns() - t) / 10);
    }
    mark_rt(false);
    let _ = o.client.stop_stream();
    drop(mm);
    log
}

/// Duplex koşu. `secs` süre; capture ve render ayrı thread'lerde.
pub fn duplex(
    secs: u64,
    opts: StreamOpts,
    mmcss_task: Option<&'static str>,
    src: RenderSource,
    det_threshold_dbfs: f32,
) -> Arc<Shared> {
    let shared = Arc::new(Shared::new());
    let s1 = shared.clone();
    let s2 = shared.clone();
    let thr = dbfs_to_lin(det_threshold_dbfs);
    let hc = std::thread::Builder::new()
        .name("s6-wasapi-capture".into())
        .spawn(move || run_capture_thread(s1, opts, mmcss_task, thr))
        .expect("spawn");
    let hr = std::thread::Builder::new()
        .name("s6-wasapi-render".into())
        .spawn(move || run_render_thread(s2, opts, mmcss_task, src))
        .expect("spawn");
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) && !shared.failed.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    shared.stop.store(true, Ordering::SeqCst);
    let lc = hc.join().unwrap_or_else(|_| "[capture] PANIC\n".into());
    let lr = hr.join().unwrap_or_else(|_| "[render] PANIC\n".into());
    // Thread'ler RT işaretini kapatıp çıktı; sayaç yalnızca kararlı durum döngüsünü içerir.
    shared.snapshot_allocs();
    print!("{lc}{lr}");
    shared
}
