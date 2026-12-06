//! T000 / S4 spike: libopus (via `opus` 0.4 -> `opusic-sys`) on Windows MSVC.
//!
//! Measures, for 48 kHz mono 20 ms frames:
//!   * TOC mode (SILK/hybrid/CELT) and bandwidth histograms per
//!     application x bitrate x FEC x packet_loss_perc,
//!   * the SILK LBRR flag actually present in the bitstream,
//!   * indirect LBRR proof: recovered frame via decode(fec=true) vs PLC (SNR),
//!   * encode / decode wall time per frame (median, p99, max).
//!
//! Also probes whether DRED / OSCE CTLs are reachable.
//!
//! Throwaway spike code. Inputs are SYNTHETIC (see signals.rs), not speech.

mod signals;
mod toc;

use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use std::fmt::Write as _;
use std::time::Instant;
use toc::{parse_toc, silk_header_flags, Bw, Mode};

const SR: u32 = 48_000;
const FRAME: usize = 960; // 20 ms

#[derive(Clone, Copy, Debug)]
struct Cfg {
    app: Application,
    kbps: i32,
    fec: bool,
    plp: i32,
}

fn app_name(a: Application) -> &'static str {
    match a {
        Application::Voip => "VOIP",
        Application::Audio => "AUDIO",
        Application::LowDelay => "LOWDELAY",
    }
}

#[derive(Default, Clone, Copy)]
struct Pct {
    n: usize,
    median_us: f64,
    p99_us: f64,
    max_us: f64,
    mean_us: f64,
}

fn pct(v: &[u64]) -> Pct {
    if v.is_empty() {
        return Pct::default();
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let at = |q: f64| {
        let idx = ((q * (s.len() - 1) as f64).round() as usize).min(s.len() - 1);
        s[idx] as f64 / 1000.0
    };
    Pct {
        n: s.len(),
        median_us: at(0.5),
        p99_us: at(0.99),
        max_us: *s.last().unwrap_or(&0) as f64 / 1000.0,
        mean_us: s.iter().sum::<u64>() as f64 / s.len() as f64 / 1000.0,
    }
}

fn make_encoder(c: Cfg) -> opus::Result<Encoder> {
    let mut e = Encoder::new(SR, Channels::Mono, c.app)?;
    e.set_bitrate(Bitrate::Bits(c.kbps * 1000))?;
    e.set_vbr(true)?;
    e.set_complexity(10)?;
    e.set_inband_fec(c.fec)?;
    e.set_packet_loss_perc(c.plp)?;
    e.set_dtx(false)?;
    Ok(e)
}

struct RunResult {
    frames: usize,
    mode: [usize; 3],
    bw: [usize; 5],
    other_dur: usize,
    bytes_total: usize,
    lbrr_pkts: usize,
    /// Packets for which libopus `opus_packet_has_lbrr()` returned 1.
    lbrr_lib_pkts: usize,
    /// Packets for which `opus_packet_has_lbrr()` returned an error.
    lbrr_lib_err: usize,
    /// Packets where our parser and libopus disagree.
    lbrr_mismatch: usize,
    silk_or_hybrid: usize,
    lost_active: usize,
    lost_next_has_lbrr: usize,
    fec_ne_plc: usize,
    snr_fec_db: f64,
    snr_plc_db: f64,
    snr_fec_lbrr_only_db: f64,
    snr_plc_lbrr_only_db: f64,
    enc: Pct,
    dec: Pct,
    dec_fec: Pct,
    dec_plc: Pct,
    lookahead: i32,
    enc_ns: Vec<u64>,
    dec_ns: Vec<u64>,
}

fn snr_db(sig: f64, err: f64) -> f64 {
    if err <= 0.0 {
        return f64::INFINITY;
    }
    10.0 * (sig.max(1e-30) / err).log10()
}

// The loss loop index drives packet k, packet k+1, LBRR flag k+1 and sample range k.
#[allow(clippy::needless_range_loop)]
fn run(sig: &[f32], c: Cfg) -> opus::Result<RunResult> {
    let mut enc = make_encoder(c)?;
    let lookahead = enc.get_lookahead()?;
    let n_frames = sig.len() / FRAME;
    let mut pkts: Vec<Vec<u8>> = Vec::with_capacity(n_frames);
    let mut enc_ns = Vec::with_capacity(n_frames);
    let mut buf = [0u8; 1500];
    for f in sig.as_chunks::<FRAME>().0 {
        let t = Instant::now();
        let n = enc.encode_float(f, &mut buf)?;
        let dt = t.elapsed().as_nanos() as u64;
        enc_ns.push(dt);
        pkts.push(buf[..n].to_vec());
    }

    // Bitstream analysis.
    let mut mode = [0usize; 3];
    let mut bw = [0usize; 5];
    let mut other_dur = 0usize;
    let mut bytes_total = 0usize;
    let mut lbrr_flag = vec![false; pkts.len()];
    let mut silk_or_hybrid = 0usize;
    let mut lbrr_lib_pkts = 0usize;
    let mut lbrr_lib_err = 0usize;
    let mut lbrr_mismatch = 0usize;
    for (i, p) in pkts.iter().enumerate() {
        bytes_total += p.len();
        let t = parse_toc(p[0]);
        mode[match t.mode {
            Mode::Silk => 0,
            Mode::Hybrid => 1,
            Mode::Celt => 2,
        }] += 1;
        bw[match t.bw {
            Bw::Nb => 0,
            Bw::Mb => 1,
            Bw::Wb => 2,
            Bw::Swb => 3,
            Bw::Fb => 4,
        }] += 1;
        if t.frame_half_ms != 40 || t.stereo || t.code != 0 {
            other_dur += 1;
        }
        if t.mode != Mode::Celt {
            silk_or_hybrid += 1;
            let parsed = opus::packet::parse(p)?;
            if parsed.frames.len() == 1 {
                let (_vad, lbrr) = silk_header_flags(parsed.frames[0]);
                lbrr_flag[i] = lbrr;
            }
        }
        // Cross-check our range-decoder parser against libopus itself.
        // SAFETY: pointer and length describe the live packet slice `p`.
        let lib = unsafe { opusic_sys::opus_packet_has_lbrr(p.as_ptr(), p.len() as i32) };
        if lib < 0 {
            lbrr_lib_err += 1;
        } else {
            if lib == 1 {
                lbrr_lib_pkts += 1;
            }
            if (lib == 1) != lbrr_flag[i] {
                lbrr_mismatch += 1;
            }
        }
    }
    let lbrr_pkts = lbrr_flag.iter().filter(|&&b| b).count();

    // Reference decode (no loss), timed.
    let mut dref = Decoder::new(SR, Channels::Mono)?;
    let mut refout = vec![0f32; pkts.len() * FRAME];
    let mut dec_ns = Vec::with_capacity(pkts.len());
    for (i, p) in pkts.iter().enumerate() {
        let out = &mut refout[i * FRAME..(i + 1) * FRAME];
        let t = Instant::now();
        let n = dref.decode_float(p, out, false)?;
        dec_ns.push(t.elapsed().as_nanos() as u64);
        debug_assert_eq!(n, FRAME);
    }

    // Loss simulation: isolated losses every 10th frame (k % 10 == 5, k >= 10).
    let lost = |k: usize| k >= 10 && k % 10 == 5 && k + 1 < pkts.len();
    let mut dfec = Decoder::new(SR, Channels::Mono)?;
    let mut dplc = Decoder::new(SR, Channels::Mono)?;
    let mut ofec = [0f32; FRAME];
    let mut oplc = [0f32; FRAME];
    let mut fec_ns = Vec::new();
    let mut plc_ns = Vec::new();
    let (mut s_all, mut e_fec, mut e_plc) = (0f64, 0f64, 0f64);
    let (mut s_l, mut e_fec_l, mut e_plc_l) = (0f64, 0f64, 0f64);
    let mut lost_active = 0usize;
    let mut lost_next_has_lbrr = 0usize;
    let mut fec_ne_plc = 0usize;
    let active_thr = 10f64.powf(-45.0 / 20.0);
    for k in 0..pkts.len() {
        if lost(k) {
            // FEC path: packet k missing, packet k+1 already in the jitter buffer.
            let t = Instant::now();
            dfec.decode_float(&pkts[k + 1], &mut ofec, true)?;
            fec_ns.push(t.elapsed().as_nanos() as u64);
            // PLC path.
            let t = Instant::now();
            dplc.decode_float(&[], &mut oplc, false)?;
            plc_ns.push(t.elapsed().as_nanos() as u64);

            let r = &refout[k * FRAME..(k + 1) * FRAME];
            let es: f64 = r.iter().map(|&v| (v as f64) * (v as f64)).sum();
            let rms = (es / FRAME as f64).sqrt();
            if rms > active_thr {
                lost_active += 1;
                let ef: f64 = r
                    .iter()
                    .zip(ofec.iter())
                    .map(|(a, b)| ((a - b) as f64).powi(2))
                    .sum();
                let ep: f64 = r
                    .iter()
                    .zip(oplc.iter())
                    .map(|(a, b)| ((a - b) as f64).powi(2))
                    .sum();
                s_all += es;
                e_fec += ef;
                e_plc += ep;
                if ofec != oplc {
                    fec_ne_plc += 1;
                }
                if lbrr_flag[k + 1] {
                    lost_next_has_lbrr += 1;
                    s_l += es;
                    e_fec_l += ef;
                    e_plc_l += ep;
                }
            }
        } else {
            let mut tmp = [0f32; FRAME];
            dfec.decode_float(&pkts[k], &mut tmp, false)?;
            dplc.decode_float(&pkts[k], &mut tmp, false)?;
        }
    }

    Ok(RunResult {
        frames: pkts.len(),
        mode,
        bw,
        other_dur,
        bytes_total,
        lbrr_pkts,
        lbrr_lib_pkts,
        lbrr_lib_err,
        lbrr_mismatch,
        silk_or_hybrid,
        lost_active,
        lost_next_has_lbrr,
        fec_ne_plc,
        snr_fec_db: snr_db(s_all, e_fec),
        snr_plc_db: snr_db(s_all, e_plc),
        snr_fec_lbrr_only_db: snr_db(s_l, e_fec_l),
        snr_plc_lbrr_only_db: snr_db(s_l, e_plc_l),
        enc: pct(&enc_ns),
        dec: pct(&dec_ns),
        dec_fec: pct(&fec_ns),
        dec_plc: pct(&plc_ns),
        lookahead,
        enc_ns,
        dec_ns,
    })
}

const CSV_HEADER: &str = "signal,app,kbps,fec,plp,frames,silk,hybrid,celt,nb,mb,wb,swb,fb,non20ms_or_stereo,actual_kbps,silk_or_hybrid_pkts,lbrr_flag_pkts,lost_active,lost_next_has_lbrr,fec_out_ne_plc,snr_fec_db,snr_plc_db,snr_fec_lbrr_only_db,snr_plc_lbrr_only_db,enc_med_us,enc_p99_us,enc_max_us,dec_med_us,dec_p99_us,dec_max_us,fecdec_med_us,plc_med_us,lookahead_samples,lbrr_lib_pkts,lbrr_lib_err,lbrr_mismatch";

fn csv_row(sig: &str, c: Cfg, r: &RunResult) -> String {
    let kbps_actual = r.bytes_total as f64 * 8.0 / (r.frames as f64 * 0.020) / 1000.0;
    format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.2},{},{},{},{},{},{:.2},{:.2},{:.2},{:.2},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{},{},{},{}",
        sig,
        app_name(c.app),
        c.kbps,
        c.fec as u8,
        c.plp,
        r.frames,
        r.mode[0],
        r.mode[1],
        r.mode[2],
        r.bw[0],
        r.bw[1],
        r.bw[2],
        r.bw[3],
        r.bw[4],
        r.other_dur,
        kbps_actual,
        r.silk_or_hybrid,
        r.lbrr_pkts,
        r.lost_active,
        r.lost_next_has_lbrr,
        r.fec_ne_plc,
        r.snr_fec_db,
        r.snr_plc_db,
        r.snr_fec_lbrr_only_db,
        r.snr_plc_lbrr_only_db,
        r.enc.median_us,
        r.enc.p99_us,
        r.enc.max_us,
        r.dec.median_us,
        r.dec.p99_us,
        r.dec.max_us,
        r.dec_fec.median_us,
        r.dec_plc.median_us,
        r.lookahead,
        r.lbrr_lib_pkts,
        r.lbrr_lib_err,
        r.lbrr_mismatch
    )
}

/// Raw CTL probes for DRED / OSCE through opusic-sys (the `opus` 0.4 wrapper has none).
fn probe_dnn(report: &mut String) {
    use opusic_sys as ffi;
    use std::os::raw::c_int;
    let _ = writeln!(report, "## DNN feature probe (raw opusic-sys FFI)");
    let _ = writeln!(
        report,
        "cargo features: dred={} osce={}",
        cfg!(feature = "dred"),
        cfg!(feature = "osce")
    );
    // SAFETY: plain libopus C API calls with valid pointers; every created
    // object is destroyed before return; ctl varargs are passed as c_int as
    // the libopus headers require (opus_int32 == int on MSVC x64).
    unsafe {
        let mut err: c_int = 0;
        let enc = ffi::opus_encoder_create(SR as c_int, 1, ffi::OPUS_APPLICATION_VOIP, &mut err);
        if enc.is_null() || err != ffi::OPUS_OK {
            let _ = writeln!(report, "encoder create failed: {err}");
            return;
        }
        // Variadic CTL arguments must be exactly `int`.
        const DRED_DURATION_10MS_UNITS: c_int = 100;
        const ON: c_int = 1;
        const COMPLEXITY: c_int = 10;
        const BITRATE: c_int = 32_000;
        const PLP: c_int = 20;
        let rc_dred = ffi::opus_encoder_ctl(
            enc,
            ffi::OPUS_SET_DRED_DURATION_REQUEST,
            DRED_DURATION_10MS_UNITS,
        );
        let _ = writeln!(
            report,
            "OPUS_SET_DRED_DURATION(100) -> {rc_dred} (0=OK, -5=UNIMPLEMENTED)"
        );
        let mut derr: c_int = 0;
        let dec = ffi::opus_decoder_create(SR as c_int, 1, &mut derr);
        if dec.is_null() || derr != ffi::OPUS_OK {
            let _ = writeln!(report, "decoder create failed: {derr}");
        } else {
            let rc_osce = ffi::opus_decoder_ctl(dec, ffi::OPUS_SET_OSCE_BWE_REQUEST, ON);
            let _ = writeln!(report, "decoder OPUS_SET_OSCE_BWE(1) -> {rc_osce}");
            let rc_cplx = ffi::opus_decoder_ctl(dec, ffi::OPUS_SET_COMPLEXITY_REQUEST, COMPLEXITY);
            let _ = writeln!(report, "decoder OPUS_SET_COMPLEXITY(10) -> {rc_cplx} (OSCE/DeepPLC are gated by decoder complexity in libopus >=1.5)");
        }

        if rc_dred == ffi::OPUS_OK {
            // Encode 2 s of the speech-like signal and try to parse DRED from the last packet.
            ffi::opus_encoder_ctl(enc, ffi::OPUS_SET_BITRATE_REQUEST, BITRATE);
            ffi::opus_encoder_ctl(enc, ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST, PLP);
            let sig = signals::speech_like(SR as usize * 2, 99);
            let mut buf = [0u8; 1500];
            let mut last_len = 0;
            let mut sizes = Vec::new();
            for f in sig.as_chunks::<FRAME>().0 {
                let n = ffi::opus_encode_float(
                    enc,
                    f.as_ptr(),
                    FRAME as c_int,
                    buf.as_mut_ptr(),
                    buf.len() as i32,
                );
                last_len = n;
                sizes.push(n);
            }
            let mean = sizes.iter().map(|&s| s as f64).sum::<f64>() / sizes.len() as f64;
            let _ = writeln!(report, "DRED encoder: mean packet bytes over {} frames = {:.1} (32 kbps target), last = {}", sizes.len(), mean, last_len);
            let ddec = ffi::opus_dred_decoder_create(&mut err);
            let dred = ffi::opus_dred_alloc(&mut err);
            if !ddec.is_null() && !dred.is_null() && last_len > 0 {
                let mut dred_end: c_int = 0;
                let avail = ffi::opus_dred_parse(
                    ddec,
                    dred,
                    buf.as_ptr(),
                    last_len,
                    48_000,
                    48_000,
                    &mut dred_end,
                    0,
                );
                let _ = writeln!(report, "opus_dred_parse(last packet) -> {avail} samples of DRED available (dred_end={dred_end})");
            } else {
                let _ = writeln!(report, "dred decoder/alloc failed: err={err}");
            }
            if !dred.is_null() {
                ffi::opus_dred_free(dred);
            }
            if !ddec.is_null() {
                ffi::opus_dred_decoder_destroy(ddec);
            }
        }
        if !dec.is_null() {
            ffi::opus_decoder_destroy(dec);
        }
        ffi::opus_encoder_destroy(enc);
    }
}

fn main() {
    let outdir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "results".to_string());
    let _ = std::fs::create_dir_all(&outdir);
    let mut report = String::new();
    let _ = writeln!(report, "# S4 run");
    let _ = writeln!(report, "libopus version string: {}", opus::version());
    let _ = writeln!(
        report,
        "build profile: {}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );

    probe_dnn(&mut report);

    if std::env::args().any(|a| a == "--probe-only") {
        println!("{report}");
        return;
    }

    let apps = [Application::Voip, Application::Audio];
    let rates = [24, 32, 40, 48, 64];
    let fecs = [false, true];
    let plps = [0, 5, 10, 20];

    let mut csv = String::new();
    csv.push_str(CSV_HEADER);
    csv.push('\n');

    // Main matrix on 60 s speech-like signal (3000 frames), timed.
    let speech = signals::speech_like(SR as usize * 60, 42);
    // Other signals: 10 s each, histogram only (timing columns still filled).
    let others: Vec<(&str, Vec<f32>)> = signals::NAMES[1..]
        .iter()
        .map(|&n| (n, signals::by_name(n, SR as usize * 10, 43)))
        .collect();

    let mut all_enc: Vec<u64> = Vec::new();
    let mut all_dec: Vec<u64> = Vec::new();
    // (our LBRR flags, libopus opus_packet_has_lbrr()==1, disagreements, libopus errors, packets)
    let mut lbrr_xcheck = (0usize, 0usize, 0usize, 0usize, 0usize);
    let _ = writeln!(
        report,
        "\n## Matrix on speech_like (60 s, 3000 frames per config)"
    );
    let _ = writeln!(report, "app kbps fec plp | SILK HYB CELT | NB MB WB SWB FB | kbps_act | LBRR pkts | lost_act lbrr_next fec!=plc | SNR fec / plc dB | enc med/p99/max us | dec med/p99/max us");
    for &app in &apps {
        for &kbps in &rates {
            for &fec in &fecs {
                for &plp in &plps {
                    let c = Cfg {
                        app,
                        kbps,
                        fec,
                        plp,
                    };
                    match run(&speech, c) {
                        Ok(r) => {
                            csv.push_str(&csv_row("speech_like", c, &r));
                            csv.push('\n');
                            let kact =
                                r.bytes_total as f64 * 8.0 / (r.frames as f64 * 0.02) / 1000.0;
                            let _ = writeln!(
                                report,
                                "{:5} {:2} {} {:2} | {:4} {:4} {:4} | {:3} {:3} {:3} {:3} {:4} | {:6.2} | {:4} | {:3} {:3} {:3} | {:6.2} / {:6.2} | {:5.1} {:5.1} {:6.1} | {:5.1} {:5.1} {:6.1}",
                                app_name(app), kbps, fec as u8, plp,
                                r.mode[0], r.mode[1], r.mode[2],
                                r.bw[0], r.bw[1], r.bw[2], r.bw[3], r.bw[4],
                                kact, r.lbrr_pkts,
                                r.lost_active, r.lost_next_has_lbrr, r.fec_ne_plc,
                                r.snr_fec_db, r.snr_plc_db,
                                r.enc.median_us, r.enc.p99_us, r.enc.max_us,
                                r.dec.median_us, r.dec.p99_us, r.dec.max_us
                            );
                            if r.other_dur > 0 {
                                let _ = writeln!(
                                    report,
                                    "   WARNING: {} packets not 20 ms mono",
                                    r.other_dur
                                );
                            }
                            all_enc.extend_from_slice(&r.enc_ns);
                            all_dec.extend_from_slice(&r.dec_ns);
                            lbrr_xcheck.0 += r.lbrr_pkts;
                            lbrr_xcheck.1 += r.lbrr_lib_pkts;
                            lbrr_xcheck.2 += r.lbrr_mismatch;
                            lbrr_xcheck.3 += r.lbrr_lib_err;
                            lbrr_xcheck.4 += r.frames;
                            if r.silk_or_hybrid == 0 && r.lbrr_pkts > 0 {
                                let _ = writeln!(
                                    report,
                                    "   INCONSISTENT: LBRR flags without SILK packets"
                                );
                            }
                        }
                        Err(e) => {
                            let _ = writeln!(report, "{:?} ERROR {e}", c);
                        }
                    }
                }
            }
        }
    }
    let e = pct(&all_enc);
    let d = pct(&all_dec);
    let _ = writeln!(
        report,
        "\nAggregate speech_like over all 80 configs: encode n={} median={:.1} p99={:.1} max={:.1} mean={:.1} us; decode n={} median={:.1} p99={:.1} max={:.1} mean={:.1} us",
        e.n, e.median_us, e.p99_us, e.max_us, e.mean_us, d.n, d.median_us, d.p99_us, d.max_us, d.mean_us
    );
    let _ = writeln!(
        report,
        "LBRR parser cross-check vs libopus opus_packet_has_lbrr() over all 80 speech_like configs: packets={} ours={} libopus={} disagreements={} libopus_errors={}",
        lbrr_xcheck.4, lbrr_xcheck.0, lbrr_xcheck.1, lbrr_xcheck.2, lbrr_xcheck.3
    );

    let _ = writeln!(report, "\n## Other synthetic signals (10 s, 500 frames per config): mode histogram SILK/HYB/CELT, LBRR pkts");
    for (name, sig) in &others {
        for &app in &apps {
            for &kbps in &rates {
                for &fec in &fecs {
                    for &plp in &plps {
                        let c = Cfg {
                            app,
                            kbps,
                            fec,
                            plp,
                        };
                        if let Ok(r) = run(sig, c) {
                            csv.push_str(&csv_row(name, c, &r));
                            csv.push('\n');
                            if plp == 10 || (plp == 0 && !fec) {
                                let _ = writeln!(
                                    report,
                                    "{:11} {:5} {:2} fec={} plp={:2} | {:3} {:3} {:3} | FB={:3} SWB={:3} WB={:3} | LBRR {:3}",
                                    name, app_name(app), kbps, fec as u8, plp,
                                    r.mode[0], r.mode[1], r.mode[2], r.bw[4], r.bw[3], r.bw[2], r.lbrr_pkts
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Repeated timing for the two candidate profiles: 5 x 3000 frames each.
    let _ = writeln!(
        report,
        "\n## Candidate profile timing (5 repetitions x 3000 frames, speech_like, different seeds)"
    );
    let profiles = [
        (
            "Kalite VOIP 64k FEC0 plp0",
            Cfg {
                app: Application::Voip,
                kbps: 64,
                fec: false,
                plp: 0,
            },
        ),
        (
            "Dayanikli VOIP 32k FEC1 plp10",
            Cfg {
                app: Application::Voip,
                kbps: 32,
                fec: true,
                plp: 10,
            },
        ),
        (
            "Dayanikli VOIP 40k FEC1 plp10",
            Cfg {
                app: Application::Voip,
                kbps: 40,
                fec: true,
                plp: 10,
            },
        ),
    ];
    for (label, c) in profiles {
        let mut en = Vec::new();
        let mut de = Vec::new();
        let mut first_enc = Vec::new();
        for rep in 0..5u64 {
            let sig = signals::speech_like(SR as usize * 60, 1000 + rep);
            if let Ok(r) = run(&sig, c) {
                first_enc.push(r.enc_ns.first().copied().unwrap_or(0) as f64 / 1000.0);
                en.extend_from_slice(&r.enc_ns);
                de.extend_from_slice(&r.dec_ns);
            }
        }
        let e = pct(&en);
        let d = pct(&de);
        let _ = writeln!(
            report,
            "{label}: encode n={} median={:.1} p99={:.1} max={:.1} us | decode n={} median={:.1} p99={:.1} max={:.1} us | first encode call per rep (us): {:?}",
            e.n, e.median_us, e.p99_us, e.max_us, d.n, d.median_us, d.p99_us, d.max_us, first_enc
        );
    }

    let csv_path = format!("{outdir}/s4_matrix.csv");
    let rep_path = format!("{outdir}/s4_report.txt");
    if let Err(e) = std::fs::write(&csv_path, &csv) {
        eprintln!("write {csv_path}: {e}");
    }
    if let Err(e) = std::fs::write(&rep_path, &report) {
        eprintln!("write {rep_path}: {e}");
    }
    println!("{report}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LBRR flag parser sanity: FEC off => no LBRR flags ever; FEC on at low
    /// rate with loss => flags appear; and decode(fec=true) differs from PLC.
    #[test]
    fn lbrr_flag_parser_consistent_with_settings() {
        let sig = signals::speech_like(SR as usize * 10, 5);
        let off = run(
            &sig,
            Cfg {
                app: Application::Voip,
                kbps: 24,
                fec: false,
                plp: 20,
            },
        )
        .unwrap();
        assert!(off.silk_or_hybrid > 100, "expected SILK/hybrid at 24k VOIP");
        assert_eq!(
            off.lbrr_pkts, 0,
            "LBRR flag set while FEC disabled => parser wrong"
        );
        let on = run(
            &sig,
            Cfg {
                app: Application::Voip,
                kbps: 24,
                fec: true,
                plp: 20,
            },
        )
        .unwrap();
        assert!(on.lbrr_pkts > 50, "lbrr_pkts={}", on.lbrr_pkts);
        assert!(on.fec_ne_plc > 0);
        // Our range-decoder LBRR parser must agree with libopus packet by packet.
        for r in [&off, &on] {
            assert_eq!(r.lbrr_lib_err, 0);
            assert_eq!(
                r.lbrr_mismatch, 0,
                "parser disagrees with opus_packet_has_lbrr"
            );
            assert_eq!(r.lbrr_lib_pkts, r.lbrr_pkts);
        }
    }

    #[test]
    fn version_is_1_6() {
        assert!(opus::version().contains("1.6"), "{}", opus::version());
    }
}
