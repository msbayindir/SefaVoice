//! `cpal` 0.18 (WASAPI host) ile aynı duplex ölçüm.

use crate::common::{
    click_len, click_sample, dbfs_to_lin, mark_rt, qpc_100ns, Mmcss, OnsetDetector,
};
use crate::shared::{Shared, MAX_EVENTS};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, InputCallbackInfo, OutputCallbackInfo, Sample, SampleFormat,
    SizedSample, StreamConfig,
};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn probe() {
    let host = cpal::default_host();
    println!("cpal host: {:?}", host.id());
    match host.default_input_device() {
        Some(d) => match d.default_input_config() {
            Ok(c) => println!(
                "default input config: {:?} {} ch {} Hz buffer={:?}",
                c.sample_format(),
                c.channels(),
                c.sample_rate(),
                c.buffer_size()
            ),
            Err(e) => println!("default input config ERR {e}"),
        },
        None => println!("no default input device"),
    }
    match host.default_output_device() {
        Some(d) => match d.default_output_config() {
            Ok(c) => println!(
                "default output config: {:?} {} ch {} Hz buffer={:?}",
                c.sample_format(),
                c.channels(),
                c.sample_rate(),
                c.buffer_size()
            ),
            Err(e) => println!("default output config ERR {e}"),
        },
        None => println!("no default output device"),
    }
}

struct InState {
    sh: Arc<Shared>,
    ch: usize,
    sr: u32,
    mono: Vec<f32>,
    det: OnsetDetector,
    prev_t: u64,
    _mmcss: Option<Mmcss>,
    mmcss_task: Option<&'static str>,
    mmcss_log: Arc<Mutex<String>>,
}

fn input_cb<T>(st: &mut InState, data: &[T], info: &InputCallbackInfo)
where
    T: SizedSample,
    f32: FromSample<T>,
{
    if st.prev_t == 0 {
        // İlk callback: MMCSS kaydı (tek seferlik; ölçüm dışı), sonra RT işareti.
        if let Some(task) = st.mmcss_task {
            let m = Mmcss::register(task);
            if let Ok(mut l) = st.mmcss_log.lock() {
                l.push_str(&format!(
                    "[cpal input] MMCSS on cpal thread: {}\n",
                    m.result
                ));
            }
            st._mmcss = Some(m);
        }
        mark_rt(true);
    }
    let t = qpc_100ns();
    if st.prev_t != 0 {
        st.sh.cap_interval.record((t - st.prev_t) / 10);
    }
    st.prev_t = t;
    let frames = data.len() / st.ch;
    let n = frames.min(st.mono.len());
    for (m, frame) in st.mono[..n].iter_mut().zip(data.chunks_exact(st.ch)) {
        *m = f32::from_sample(frame[0]);
    }
    let mut pk = 0f32;
    for s in &st.mono[..n] {
        pk = pk.max(s.abs());
    }
    st.sh
        .cap_peak_bits
        .fetch_max(pk.to_bits(), Ordering::Relaxed);
    st.sh.cap_packets.fetch_add(1, Ordering::Relaxed);
    st.sh.cap_frames.fetch_add(frames as u64, Ordering::Relaxed);
    if let Some(j) = st.det.process(&st.mono[..n]) {
        let k = st.sh.det_n.fetch_add(1, Ordering::Relaxed);
        if k < MAX_EVENTS {
            st.sh.det_read[k].store(t, Ordering::Relaxed);
            let cap = (info.timestamp().capture.as_nanos() / 100) as u64;
            st.sh.det_frame[k].store(
                cap + j as u64 * 10_000_000 / st.sr as u64,
                Ordering::Relaxed,
            );
        }
    }
    st.sh.cap_work.record((qpc_100ns() - t) / 10);
}

struct OutState {
    sh: Arc<Shared>,
    ch: usize,
    sr: u32,
    amp: f32,
    interval_frames: u64,
    since_click: u64,
    click_phase: usize,
    prev_t: u64,
    _mmcss: Option<Mmcss>,
    mmcss_task: Option<&'static str>,
    mmcss_log: Arc<Mutex<String>>,
}

fn output_cb<T>(st: &mut OutState, data: &mut [T], info: &OutputCallbackInfo)
where
    T: SizedSample + FromSample<f32>,
{
    if st.prev_t == 0 {
        if let Some(task) = st.mmcss_task {
            let m = Mmcss::register(task);
            if let Ok(mut l) = st.mmcss_log.lock() {
                l.push_str(&format!(
                    "[cpal output] MMCSS on cpal thread: {}\n",
                    m.result
                ));
            }
            st._mmcss = Some(m);
        }
        mark_rt(true);
    }
    let t = qpc_100ns();
    if st.prev_t != 0 {
        st.sh.ren_interval.record((t - st.prev_t) / 10);
    }
    st.prev_t = t;
    let frames = data.len() / st.ch;
    let clen = click_len(st.sr);
    for (fr, out) in data.chunks_exact_mut(st.ch).enumerate() {
        if st.amp > 0.0
            && st.click_phase == usize::MAX
            && fr == 0
            && st.since_click >= st.interval_frames
        {
            st.click_phase = 0;
            st.since_click = 0;
            let k = st.sh.click_n.fetch_add(1, Ordering::Relaxed);
            if k < MAX_EVENTS {
                st.sh.click_write[k].store(t, Ordering::Relaxed);
                let play = (info.timestamp().playback.as_nanos() / 100) as u64;
                st.sh.click_sched[k].store(play, Ordering::Relaxed);
            }
        }
        let v = if st.click_phase != usize::MAX {
            let v = click_sample(st.click_phase, st.sr, st.amp);
            st.click_phase += 1;
            if st.click_phase >= clen {
                st.click_phase = usize::MAX;
            }
            v
        } else {
            0.0
        };
        out.fill(T::from_sample(v));
        st.since_click = st.since_click.saturating_add(1);
    }
    st.sh.ren_frames.fetch_add(frames as u64, Ordering::Relaxed);
    st.sh.ren_work.record((qpc_100ns() - t) / 10);
}

fn err_cb(sh: Arc<Shared>, input: bool) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e: cpal::Error| {
        match (input, e.kind()) {
            (true, ErrorKind::Xrun) => sh.cap_discontinuity.fetch_add(1, Ordering::Relaxed),
            (true, _) => sh.cap_errors.fetch_add(1, Ordering::Relaxed),
            (false, ErrorKind::Xrun) => sh.ren_underruns.fetch_add(1, Ordering::Relaxed),
            (false, _) => sh.ren_errors.fetch_add(1, Ordering::Relaxed),
        };
    }
}

/// Duplex cpal koşusu. amp=0 → sessizlik.
pub fn duplex(
    secs: u64,
    buffer: Option<u32>,
    mmcss_task: Option<&'static str>,
    amp: f32,
    interval_ms: u32,
    det_threshold_dbfs: f32,
) -> Result<Arc<Shared>, String> {
    let sh = Arc::new(Shared::new());
    let log = Arc::new(Mutex::new(String::new()));
    let host = cpal::default_host();
    let idev = host
        .default_input_device()
        .ok_or("no default input device")?;
    let odev = host
        .default_output_device()
        .ok_or("no default output device")?;
    let icfg = idev
        .default_input_config()
        .map_err(|e| format!("default_input_config: {e}"))?;
    let ocfg = odev
        .default_output_config()
        .map_err(|e| format!("default_output_config: {e}"))?;
    let bs = match buffer {
        Some(n) => BufferSize::Fixed(n),
        None => BufferSize::Default,
    };
    let ic = StreamConfig {
        buffer_size: bs,
        ..icfg.config()
    };
    let oc = StreamConfig {
        buffer_size: bs,
        ..ocfg.config()
    };
    println!(
        "[cpal] input  {:?} {} ch {} Hz requested buffer={:?}",
        icfg.sample_format(),
        ic.channels,
        ic.sample_rate,
        ic.buffer_size
    );
    println!(
        "[cpal] output {:?} {} ch {} Hz requested buffer={:?}",
        ocfg.sample_format(),
        oc.channels,
        oc.sample_rate,
        oc.buffer_size
    );
    sh.cap_sr.store(ic.sample_rate, Ordering::Relaxed);
    let mut ist = InState {
        sh: sh.clone(),
        ch: ic.channels as usize,
        sr: ic.sample_rate,
        mono: vec![0.0; 1 << 16],
        det: OnsetDetector::new(dbfs_to_lin(det_threshold_dbfs), ic.sample_rate as u64 / 4),
        prev_t: 0,
        _mmcss: None,
        mmcss_task,
        mmcss_log: log.clone(),
    };
    let mut ost = OutState {
        sh: sh.clone(),
        ch: oc.channels as usize,
        sr: oc.sample_rate,
        amp,
        interval_frames: if amp > 0.0 {
            interval_ms as u64 * oc.sample_rate as u64 / 1000
        } else {
            u64::MAX
        },
        since_click: 0,
        click_phase: usize::MAX,
        prev_t: 0,
        _mmcss: None,
        mmcss_task,
        mmcss_log: log.clone(),
    };
    let istream = match icfg.sample_format() {
        SampleFormat::F32 => idev.build_input_stream(
            ic,
            move |d: &[f32], i: &InputCallbackInfo| input_cb(&mut ist, d, i),
            err_cb(sh.clone(), true),
            None,
        ),
        SampleFormat::I16 => idev.build_input_stream(
            ic,
            move |d: &[i16], i: &InputCallbackInfo| input_cb(&mut ist, d, i),
            err_cb(sh.clone(), true),
            None,
        ),
        SampleFormat::I32 => idev.build_input_stream(
            ic,
            move |d: &[i32], i: &InputCallbackInfo| input_cb(&mut ist, d, i),
            err_cb(sh.clone(), true),
            None,
        ),
        f => return Err(format!("unsupported input sample format {f:?}")),
    }
    .map_err(|e| format!("build_input_stream: {e}"))?;
    let ostream = match ocfg.sample_format() {
        SampleFormat::F32 => odev.build_output_stream(
            oc,
            move |d: &mut [f32], i: &OutputCallbackInfo| output_cb(&mut ost, d, i),
            err_cb(sh.clone(), false),
            None,
        ),
        SampleFormat::I16 => odev.build_output_stream(
            oc,
            move |d: &mut [i16], i: &OutputCallbackInfo| output_cb(&mut ost, d, i),
            err_cb(sh.clone(), false),
            None,
        ),
        SampleFormat::I32 => odev.build_output_stream(
            oc,
            move |d: &mut [i32], i: &OutputCallbackInfo| output_cb(&mut ost, d, i),
            err_cb(sh.clone(), false),
            None,
        ),
        f => return Err(format!("unsupported output sample format {f:?}")),
    }
    .map_err(|e| format!("build_output_stream: {e}"))?;
    println!(
        "[cpal] stream.buffer_size(): input={:?} output={:?}",
        istream.buffer_size(),
        ostream.buffer_size()
    );
    // cpal, başlangıç periyodunu nominal kabul eder.
    if let Ok(n) = istream.buffer_size() {
        sh.cap_nominal_us.store(
            n as u64 * 1_000_000 / ic.sample_rate as u64,
            Ordering::Relaxed,
        );
    }
    if let Ok(n) = ostream.buffer_size() {
        sh.ren_nominal_us.store(
            n as u64 * 1_000_000 / oc.sample_rate as u64,
            Ordering::Relaxed,
        );
    }
    ostream.play().map_err(|e| format!("output play: {e}"))?;
    istream.play().map_err(|e| format!("input play: {e}"))?;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_millis(100));
    }
    sh.snapshot_allocs();
    drop(istream);
    drop(ostream);
    if let Ok(l) = log.lock() {
        print!("{l}");
    }
    Ok(sh)
}
