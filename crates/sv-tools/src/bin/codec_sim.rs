//! Dosya → encode → tohumlu kayıp/jitter → jitter buffer → decode → dosya. Sahibi: T003.
//!
//! Çevrimdışı kayıp simülasyonu ve TOC mod histogramı (ADR-004 "T003 kapısı"). Ağ yok,
//! duvar saati yalnız `--bench` süre ölçümünde kullanılır; simülasyon tohumlu ve
//! deterministiktir.
//!
//! ```text
//! codec_sim [--input konusma.wav] [--output-dir DIZIN] [--loss 5] [--jitter-ms 30]
//!           [--seed 1] [--seconds 60] [--matrix] [--bench]
//! ```
//! - `--input`: WAV (i16/i24/i32/f32, her kanal sayısı ve hız); mono'ya indirilir ve
//!   48 kHz'e çevrilir (`sv-dsp-core`). Verilmezse **sentetik** konuşma benzeri sinyal
//!   (konuşma değildir).
//! - Profiller: `Kalite` (64k, FEC kapalı), `Dayanıklı` (40k ve 32k, FEC açık,
//!   `packet_loss_perc = max(kayıp, 10)`) ve karşılaştırma için aynı bitrate'te FEC kapalı.
//! - Çıktı: profil başına PLC oranı, FEC ile kurtarılan frame, kayıp frame SNR'ı (kayıpsız
//!   çözüme göre), TOC mod/bant histogramı; `--output-dir` verilirse çözülmüş WAV'lar.
//! - `--matrix`: bitrate × FEC × `packet_loss_perc` TOC histogramı.
//! - `--bench`: encode/decode/resample süreleri (µs; ortam ayrıca kaydedilmeli).
//!
//! Debug derlemede alıcı sıcak yolu (datagram ayrıştırma → jitter buffer → decode)
//! `assert_no_alloc` altındadır.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use assert_no_alloc::assert_no_alloc;
use sv_codec::decoder::OpusDecoder;
use sv_codec::encoder::OpusEncoder;
use sv_codec::profile;
use sv_codec::toc::ModeHistogram;
use sv_core::audio::FRAME_20MS;
use sv_core::net::datagram::{
    AudioFlags, Datagram, MAX_DATAGRAM_LEN, MAX_OPUS_PAYLOAD, encode_audio, parse_datagram,
};
use sv_core::pipeline::{CodecProfile, EncoderParams, FrameDuration};
use sv_dsp_core::convert::f32_to_i16;
use sv_dsp_core::downmix::downmix_to_mono;
use sv_dsp_core::resample::{FixedSide, ResamplerConfig, StreamResampler};
use sv_jitter::buffer::{JitterBuffer, JitterConfig, JitterStats, Playout};
use sv_jitter::policy::FixedPolicy;

// `assert_no_alloc` varsayılan `disable_release` özelliğiyle release'de `AllocDisabler`'ı
// derlemez; denetim yalnız debug derlemededir (`cargo build --release` kırılmasın).
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const FRAME: usize = FRAME_20MS;
const FRAME_US: u64 = 20_000;

type AnyError = Box<dyn std::error::Error>;

#[derive(Debug, Clone)]
struct Options {
    input: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    loss_percent: f64,
    jitter_ms: u64,
    seed: u64,
    seconds: Option<u64>,
    matrix: bool,
    bench: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            input: None,
            output_dir: None,
            loss_percent: 5.0,
            jitter_ms: 30,
            seed: 1,
            seconds: None,
            matrix: false,
            bench: false,
        }
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, AnyError> {
    let mut o = Options::default();
    let mut it = args;
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{a}: değer eksik"));
        match a.as_str() {
            "--input" => o.input = Some(PathBuf::from(val()?)),
            "--output-dir" => o.output_dir = Some(PathBuf::from(val()?)),
            "--loss" => o.loss_percent = val()?.parse()?,
            "--jitter-ms" => o.jitter_ms = val()?.parse()?,
            "--seed" => o.seed = val()?.parse()?,
            "--seconds" => o.seconds = Some(val()?.parse()?),
            "--matrix" => o.matrix = true,
            "--bench" => o.bench = true,
            "-h" | "--help" => {
                return Err(
                    "kullanım: codec_sim [--input WAV] [--output-dir DİZİN] [--loss %] \
                            [--jitter-ms MS] [--seed N] [--seconds S] [--matrix] [--bench]"
                        .into(),
                );
            }
            other => return Err(format!("bilinmeyen argüman: {other}").into()),
        }
    }
    if !(0.0..=100.0).contains(&o.loss_percent) {
        return Err("--loss 0..=100 olmalı".into());
    }
    if o.jitter_ms > 1_000 {
        return Err("--jitter-ms ≤ 1000 olmalı".into());
    }
    // 16-bit sıra numarası 65536 frame'de (≈ 21 dk) sarar; SNR hizalaması sıra numarasıyla.
    if o.seconds.is_some_and(|s| s == 0 || s > 1_300) {
        return Err("--seconds 1..=1300 olmalı".into());
    }
    Ok(o)
}

/// Deterministik splitmix64.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// [0, 1)
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

// --- girdi ---

/// Sentetik "konuşma benzeri" sinyal (konuşma DEĞİL): değişken f0'lı harmonik dizisi,
/// formant ağırlıkları, ~4 Hz hece zarfı, araya −70 dBFS gürültülü duraklamalar.
fn synthetic_speech(seconds: u64, seed: u64) -> Vec<f32> {
    let n = usize::try_from(seconds.saturating_mul(48_000)).unwrap_or(0);
    let mut rng = Rng(seed ^ 0x5EED);
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f64;
    let two_pi = 2.0 * std::f64::consts::PI;
    for i in 0..n {
        let t = i as f64 / 48_000.0;
        let f0 = 120.0 + 40.0 * (two_pi * 0.7 * t).sin() + 15.0 * (two_pi * 2.3 * t).sin();
        phase += two_pi * f0 / 48_000.0;
        let formant_a = 700.0 + 300.0 * (two_pi * 3.1 * t).sin();
        let formant_b = 1_800.0 + 500.0 * (two_pi * 1.9 * t).sin();
        let mut v = 0.0f64;
        for h in 1..=30 {
            let f = f0 * f64::from(h);
            if f > 7_000.0 {
                break;
            }
            let w = 1.0 / (1.0 + ((f - formant_a) / 150.0).powi(2))
                + 0.5 / (1.0 + ((f - formant_b) / 250.0).powi(2))
                + 0.05;
            v += w * (phase * f64::from(h)).sin() / f64::from(h).sqrt();
        }
        let syllable = (0.5 + 0.5 * (two_pi * 4.0 * t).sin()).powi(2);
        // 2.5 s'lik döngünün son 0.6 s'i duraklama.
        let talking = (t % 2.5) < 1.9;
        let noise = (rng.unit() - 0.5) * 2.0 * 10f64.powf(-70.0 / 20.0);
        let s = if talking { 0.08 * v * syllable } else { 0.0 } + noise;
        out.push(s as f32);
    }
    out
}

/// WAV okur → mono → 48 kHz.
fn read_wav_48k_mono(path: &Path) -> Result<Vec<f32>, AnyError> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    if channels == 0 {
        return Err("WAV: kanal sayısı 0".into());
    }
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / f64::from(1u32 << (spec.bits_per_sample.clamp(8, 32) - 1));
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| (f64::from(v) * scale) as f32))
                .collect::<Result<_, _>>()?
        }
    };
    let mut mono = vec![0.0f32; interleaved.len() / channels];
    let frames = downmix_to_mono(&interleaved, channels, &mut mono);
    mono.truncate(frames);
    if spec.sample_rate == 48_000 {
        return Ok(mono);
    }
    let cfg = ResamplerConfig::new(spec.sample_rate, 48_000, 480, FixedSide::Output);
    let mut rs = StreamResampler::new(cfg, 16_384)?;
    let mut out = Vec::with_capacity(mono.len() * 48_000 / spec.sample_rate as usize + 960);
    let mut block = [0.0f32; 480];
    for chunk in mono.chunks(1_024) {
        rs.push(chunk);
        while let Some(n) = rs.process_chunk(&mut block)? {
            out.extend_from_slice(block.get(..n).unwrap_or(&[]));
        }
    }
    Ok(out)
}

fn load_input(o: &Options) -> Result<(Vec<f32>, String), AnyError> {
    let (mut pcm, label) = match &o.input {
        Some(p) => (
            read_wav_48k_mono(p)?,
            format!(
                "dosya {}",
                p.file_name().and_then(|n| n.to_str()).unwrap_or("?")
            ),
        ),
        None => (
            synthetic_speech(o.seconds.unwrap_or(60), o.seed),
            "sentetik konuşma benzeri sinyal (konuşma DEĞİL)".to_string(),
        ),
    };
    if pcm.len() < FRAME {
        return Err("girdi 20 ms'den kısa".into());
    }
    // `--seconds`: dosya kısaysa döngüyle uzatılır, uzunsa kırpılır.
    if let (Some(s), Some(_)) = (o.seconds, &o.input) {
        let want = usize::try_from(s.saturating_mul(48_000)).unwrap_or(usize::MAX);
        let original = pcm.clone();
        while pcm.len() < want {
            pcm.extend_from_slice(&original);
        }
        pcm.truncate(want);
    }
    pcm.truncate(pcm.len() / FRAME * FRAME);
    Ok((pcm, label))
}

// --- simülasyon ---

#[derive(Debug, Clone, Copy)]
struct Profile {
    name: &'static str,
    params: EncoderParams,
}

fn profiles(loss_percent: f64) -> Vec<Profile> {
    let plp = loss_percent.round().clamp(0.0, 100.0) as u8;
    let resilient40 = profile::resilient(plp, 40_000);
    let resilient32 = profile::resilient(plp, 32_000);
    let no_fec = |p: EncoderParams| EncoderParams {
        fec: false,
        packet_loss_perc: 0,
        ..p
    };
    vec![
        Profile {
            name: "Kalite 64k FEC0",
            params: profile::quality(),
        },
        Profile {
            name: "Dayanikli 40k FEC1",
            params: resilient40,
        },
        Profile {
            name: "40k FEC0 (karsilastirma)",
            params: no_fec(resilient40),
        },
        Profile {
            name: "Dayanikli 32k FEC1",
            params: resilient32,
        },
        Profile {
            name: "32k FEC0 (karsilastirma)",
            params: no_fec(resilient32),
        },
    ]
}

struct Encoded {
    /// Datagramlar (başlık + yük).
    datagrams: Vec<Vec<u8>>,
    hist: ModeHistogram,
    lbrr_flagged: u64,
}

fn encode_stream(pcm: &[f32], params: &EncoderParams) -> Result<Encoded, AnyError> {
    let enc = OpusEncoder::new(params).map_err(|e| format!("encoder: {e}"))?;
    encode_with(enc, pcm)
}

fn encode_with(mut enc: OpusEncoder, pcm: &[f32]) -> Result<Encoded, AnyError> {
    let mut payload = [0u8; MAX_OPUS_PAYLOAD];
    let mut dgram = [0u8; MAX_DATAGRAM_LEN];
    let mut out = Encoded {
        datagrams: Vec::with_capacity(pcm.len() / FRAME),
        hist: ModeHistogram::default(),
        lbrr_flagged: 0,
    };
    let mut ts = 0x1234_0000u32;
    for (k, frame) in pcm.as_chunks::<FRAME>().0.iter().enumerate() {
        let f = enc
            .encode(frame, &mut payload)
            .map_err(|e| format!("encode: {e}"))?;
        let p = payload.get(..f.len).ok_or("encode uzunluğu")?;
        out.hist.record(p);
        let flags = AudioFlags::empty().with(AudioFlags::FEC, f.lbrr);
        out.lbrr_flagged += u64::from(f.lbrr);
        let n = encode_audio(flags, (k & 0xFFFF) as u16, ts, p, &mut dgram)
            .map_err(|e| format!("datagram: {e}"))?;
        out.datagrams
            .push(dgram.get(..n).ok_or("datagram")?.to_vec());
        ts = ts.wrapping_add(FRAME as u32);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SimResult {
    frames: u64,
    net_lost: u64,
    /// Akış içindeki (son frame'e kadar) çıktı sayımları; akış sonundaki PLC kuyruğu hariç.
    fec_frames: u64,
    plc_frames: u64,
    stats: JitterStats,
    /// PLC ile üretilen frame / akıştaki frame.
    plc_rate: f64,
    snr_lost_db: f64,
    snr_all_db: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Packet,
    Fec,
    Plc,
    Silence,
}

fn simulate(
    datagrams: &[Vec<u8>],
    reference: &[f32],
    loss_percent: f64,
    jitter_ms: u64,
    seed: u64,
    output: Option<&mut Vec<f32>>,
) -> Result<SimResult, AnyError> {
    let frames = datagrams.len();
    // Ağ: tohumlu Bernoulli kayıp + 20 ms taban + düzgün jitter. Aynı tohum → aynı kayıp deseni.
    let mut rng = Rng(seed);
    let mut events: Vec<(u64, usize)> = Vec::with_capacity(frames);
    let mut net_lost = 0u64;
    for k in 0..frames {
        let lost = rng.unit() * 100.0 < loss_percent;
        let jitter = if jitter_ms == 0 {
            0
        } else {
            rng.next_u64() % (jitter_ms * 1_000)
        };
        if lost {
            net_lost += 1;
            continue;
        }
        events.push((k as u64 * FRAME_US + 20_000 + jitter, k));
    }
    events.sort_by_key(|e| e.0);

    // Hedef: jitter + bir frame pay (sabit; uyarlama T009).
    let target_ms = u32::try_from(jitter_ms + 20).unwrap_or(200);
    let mut jb = JitterBuffer::new(
        JitterConfig::default(),
        Box::new(FixedPolicy::new(target_ms, 100)),
    )?;
    let mut dec = OpusDecoder::new().map_err(|e| format!("decoder: {e}"))?;
    let mut pcm = [0.0f32; FRAME];
    // Önceden ayrılmış kayıtlar (sıcak yolda yalnız kapasite içinde push).
    let total_pops = frames + 64;
    let mut played: Vec<(u16, Kind)> = Vec::with_capacity(total_pops);
    let mut out_audio: Vec<f32> = Vec::with_capacity(total_pops * FRAME);
    let mut decode_errors = 0u64;
    let mut next_event = 0usize;

    for j in 0..total_pops {
        let now = j as u64 * FRAME_US;
        assert_no_alloc(|| {
            // Varışlar.
            while let Some(&(arrival, k)) = events.get(next_event) {
                if arrival > now {
                    break;
                }
                next_event += 1;
                let Some(bytes) = datagrams.get(k) else {
                    continue;
                };
                if let Ok(Datagram::Audio(p)) = parse_datagram(bytes) {
                    let _ = jb.push(&p, arrival);
                }
            }
            // Oynatma (render talebi: 20 ms'de bir frame).
            let (seq, kind) = match jb.pop(now) {
                Playout::Idle | Playout::Buffering => (None, None),
                Playout::Packet { seq, payload, .. } => {
                    if dec.decode(payload, &mut pcm).is_err() {
                        decode_errors += 1;
                        pcm.fill(0.0);
                    }
                    (Some(seq), Some(Kind::Packet))
                }
                Playout::Fec {
                    seq, next_payload, ..
                } => {
                    if dec.decode_fec(next_payload, &mut pcm).is_err() {
                        decode_errors += 1;
                        pcm.fill(0.0);
                    }
                    (Some(seq), Some(Kind::Fec))
                }
                Playout::Conceal { seq, .. } => {
                    if dec.conceal(&mut pcm).is_err() {
                        decode_errors += 1;
                        pcm.fill(0.0);
                    }
                    (Some(seq), Some(Kind::Plc))
                }
                Playout::Silence { seq, .. } => {
                    pcm.fill(0.0);
                    (Some(seq), Some(Kind::Silence))
                }
            };
            if let (Some(seq), Some(kind)) = (seq, kind)
                && played.len() < played.capacity()
            {
                played.push((seq, kind));
                out_audio.extend_from_slice(&pcm);
            }
        });
        // Akışın son frame'i çalındı: sonrası (akış sonu PLC kuyruğu) sayılmaz.
        if played
            .last()
            .is_some_and(|(s, _)| usize::from(*s) == (frames.saturating_sub(1) & 0xFFFF))
        {
            break;
        }
    }
    if decode_errors > 0 {
        return Err(format!("{decode_errors} decode hatası").into());
    }

    // SNR: kayıpsız çözüme göre (sıra numarasıyla hizalı).
    let (mut s_all, mut e_all, mut s_lost, mut e_lost) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (i, (seq, kind)) in played.iter().enumerate() {
        let k = usize::from(*seq);
        let (Some(r), Some(o)) = (
            reference.get(k * FRAME..(k + 1) * FRAME),
            out_audio.get(i * FRAME..(i + 1) * FRAME),
        ) else {
            continue;
        };
        let sig: f64 = r.iter().map(|v| f64::from(*v).powi(2)).sum();
        let err: f64 = r
            .iter()
            .zip(o.iter())
            .map(|(a, b)| f64::from(a - b).powi(2))
            .sum();
        s_all += sig;
        e_all += err;
        if matches!(kind, Kind::Fec | Kind::Plc) {
            s_lost += sig;
            e_lost += err;
        }
    }
    let snr = |s: f64, e: f64| {
        if e <= 0.0 {
            f64::INFINITY
        } else {
            10.0 * (s / e).log10()
        }
    };
    let stats = jb.stats();
    let count = |k: Kind| played.iter().filter(|p| p.1 == k).count() as u64;
    let (fec_frames, plc_frames) = (count(Kind::Fec), count(Kind::Plc));
    if let Some(dst) = output {
        *dst = out_audio;
    }
    Ok(SimResult {
        frames: frames as u64,
        net_lost,
        fec_frames,
        plc_frames,
        stats,
        plc_rate: plc_frames as f64 / (frames.max(1) as f64),
        snr_lost_db: snr(s_lost, e_lost),
        snr_all_db: snr(s_all, e_all),
    })
}

fn decode_reference(datagrams: &[Vec<u8>]) -> Result<Vec<f32>, AnyError> {
    let mut dec = OpusDecoder::new().map_err(|e| format!("decoder: {e}"))?;
    let mut out = vec![0.0f32; datagrams.len() * FRAME];
    for (k, d) in datagrams.iter().enumerate() {
        let Ok(Datagram::Audio(p)) = parse_datagram(d) else {
            return Err("referans: datagram".into());
        };
        let dst = out
            .get_mut(k * FRAME..(k + 1) * FRAME)
            .ok_or("referans: uzunluk")?;
        dec.decode(p.payload, dst)
            .map_err(|e| format!("referans decode: {e}"))?;
    }
    Ok(out)
}

fn hist_line(h: &ModeHistogram) -> String {
    let pct = |v: u64| 100.0 * v as f64 / h.packets.max(1) as f64;
    format!(
        "SILK {:>5} HYB {:>5} CELT {:>5} | NB {} MB {} WB {} SWB {} FB {} | LBRR {:>5} ({:.1}%) | {:.1} kbps",
        h.modes[0],
        h.modes[1],
        h.modes[2],
        h.bandwidths[0],
        h.bandwidths[1],
        h.bandwidths[2],
        h.bandwidths[3],
        h.bandwidths[4],
        h.lbrr,
        pct(h.lbrr),
        h.bytes as f64 * 8.0 / (h.packets.max(1) as f64 * 0.02) / 1000.0,
    )
}

fn write_wav(path: &Path, samples: &[f32]) -> Result<(), AnyError> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    let mut pcm = vec![0i16; samples.len()];
    f32_to_i16(samples, &mut pcm);
    for s in pcm {
        w.write_sample(s)?;
    }
    w.finalize()?;
    Ok(())
}

fn run_profiles(o: &Options, pcm: &[f32]) -> Result<(), AnyError> {
    println!(
        "\n== Kayıp simülasyonu: %{:.1} Bernoulli kayıp, 0–{} ms jitter, tohum {}, jitter hedefi {} ms ==",
        o.loss_percent,
        o.jitter_ms,
        o.seed,
        o.jitter_ms + 20
    );
    println!(
        "{:<26} {:>6} {:>6} {:>6} {:>6} {:>6} {:>8} {:>9} {:>9}",
        "profil", "frame", "netkyp", "FEC", "PLC", "geç", "PLC%", "SNRkyp", "SNRtüm"
    );
    for p in profiles(o.loss_percent) {
        let enc = encode_stream(pcm, &p.params)?;
        let reference = decode_reference(&enc.datagrams)?;
        let mut audio = Vec::new();
        let r = simulate(
            &enc.datagrams,
            &reference,
            o.loss_percent,
            o.jitter_ms,
            o.seed,
            Some(&mut audio),
        )?;
        println!(
            "{:<26} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7.2}% {:>7.1}dB {:>7.1}dB",
            p.name,
            r.frames,
            r.net_lost,
            r.fec_frames,
            r.plc_frames,
            r.stats.late,
            r.plc_rate * 100.0,
            r.snr_lost_db,
            r.snr_all_db
        );
        println!("    TOC: {}", hist_line(&enc.hist));
        if let Some(dir) = &o.output_dir {
            let file: String = p
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            write_wav(&dir.join(format!("{file}.wav")), &audio)?;
        }
    }
    Ok(())
}

fn run_matrix(pcm: &[f32]) -> Result<(), AnyError> {
    println!("\n== TOC mod histogramı: VOIP, VBR, complexity 10, 20 ms, DTX kapalı ==");
    for kbps in [24u32, 32, 40, 48, 64] {
        for (fec, plp) in [(false, 0u8), (true, 0), (true, 5), (true, 10), (true, 20)] {
            let params = EncoderParams {
                profile: if fec {
                    CodecProfile::Resilient
                } else {
                    CodecProfile::Quality
                },
                bitrate_bps: kbps * 1_000,
                fec,
                packet_loss_perc: plp,
                dtx: false,
                frame: FrameDuration::Ms20,
            };
            let line = match matrix_row(pcm, &params) {
                Ok((h, false)) => hist_line(&h),
                // FEC=1 + plp=0 ürün yolunda reddedilir (ADR-004 Ek A tuzağı); burada
                // yalnız ölçüm için doğrulama bilinçli atlanır.
                Ok((h, true)) => format!("{} [ürün doğrulaması atlandı]", hist_line(&h)),
                Err(e) => format!("hata: {e}"),
            };
            println!("{kbps:>3}k FEC{} plp{plp:>2} | {line}", u8::from(fec));
        }
    }
    Ok(())
}

/// Matris satırı: ürün doğrulamasından geçmeyen ayarlar (ör. FEC=1 + plp=0) yalnız bu ölçüm
/// yolunda `new_unvalidated_for_measurement` ile kodlanır. İkinci değer: doğrulama atlandı mı.
fn matrix_row(pcm: &[f32], params: &EncoderParams) -> Result<(ModeHistogram, bool), AnyError> {
    let skipped = params.validate().is_err();
    let enc = if skipped {
        OpusEncoder::new_unvalidated_for_measurement(params)
    } else {
        OpusEncoder::new(params)
    }
    .map_err(|e| format!("encoder: {e}"))?;
    Ok((encode_with(enc, pcm)?.hist, skipped))
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted.get(idx).copied().unwrap_or(0.0)
}

fn summarize(name: &str, mut us: Vec<f64>) {
    us.sort_by(f64::total_cmp);
    println!(
        "{name:<40} n={:>6} medyan {:>7.1} µs  p99 {:>7.1} µs  maks {:>8.1} µs",
        us.len(),
        percentile(&us, 0.5),
        percentile(&us, 0.99),
        us.last().copied().unwrap_or(0.0)
    );
}

fn run_bench(pcm: &[f32]) -> Result<(), AnyError> {
    println!("\n== Süre ölçümü (duvar saati, tek thread; donanım ayrıca kaydedilmeli) ==");
    for (name, params) in [
        ("Kalite 64k FEC0", profile::quality()),
        ("Dayanikli 40k FEC1 plp10", profile::resilient(10, 40_000)),
    ] {
        let mut enc = OpusEncoder::new(&params).map_err(|e| format!("{e}"))?;
        let mut dec = OpusDecoder::new().map_err(|e| format!("{e}"))?;
        let mut pkt = [0u8; MAX_OPUS_PAYLOAD];
        let mut out = [0.0f32; FRAME];
        let frames = pcm.as_chunks::<FRAME>().0;
        let mut te = Vec::with_capacity(frames.len());
        let mut td = Vec::with_capacity(frames.len());
        let mut tp = Vec::with_capacity(frames.len() / 10 + 1);
        for (k, f) in frames.iter().enumerate() {
            let t = Instant::now();
            let n = enc.encode(f, &mut pkt).map_err(|e| format!("{e}"))?.len;
            te.push(t.elapsed().as_secs_f64() * 1e6);
            let t = Instant::now();
            dec.decode(pkt.get(..n).ok_or("len")?, &mut out)
                .map_err(|e| format!("{e}"))?;
            td.push(t.elapsed().as_secs_f64() * 1e6);
            if k % 10 == 5 {
                let t = Instant::now();
                dec.conceal(&mut out).map_err(|e| format!("{e}"))?;
                tp.push(t.elapsed().as_secs_f64() * 1e6);
            }
        }
        summarize(&format!("encode 20 ms [{name}]"), te);
        summarize(&format!("decode 20 ms [{name}]"), td);
        summarize(&format!("PLC 20 ms [{name}]"), tp);
    }
    for (inr, outr, chunk) in [
        (48_000u32, 48_000u32, 480usize),
        (44_100, 48_000, 480),
        (48_000, 44_100, 441),
    ] {
        let cfg = ResamplerConfig::new(inr, outr, chunk, FixedSide::Output);
        let mut rs = StreamResampler::new(cfg, 16_384)?;
        let mut block = vec![0.0f32; chunk];
        let mut times = Vec::new();
        for (k, piece) in pcm.chunks(480).enumerate() {
            rs.push(piece);
            if k % 7 == 0 {
                rs.resampler()
                    .set_relative_ratio(1.0 + (k % 5) as f64 * 0.001 - 0.002);
            }
            loop {
                let t = Instant::now();
                let produced = rs.process_chunk(&mut block)?;
                let dt = t.elapsed().as_secs_f64() * 1e6;
                if produced.is_none() {
                    break;
                }
                times.push(dt);
            }
        }
        let delay = rs.resampler().output_delay();
        summarize(
            &format!("resample {inr}->{outr} 10 ms (gecikme {delay} örnek)"),
            times,
        );
    }
    Ok(())
}

fn run() -> Result<(), AnyError> {
    let o = parse_args(std::env::args().skip(1))?;
    let (pcm, label) = load_input(&o)?;
    println!(
        "codec_sim: opusic-sys 0.7.9 (gömülü libopus), girdi: {label}, {:.1} s ({} frame)",
        pcm.len() as f64 / 48_000.0,
        pcm.len() / FRAME
    );
    if let Some(dir) = &o.output_dir {
        std::fs::create_dir_all(dir)?;
    }
    run_profiles(&o, &pcm)?;
    if o.matrix {
        run_matrix(&pcm)?;
    }
    if o.bench {
        run_bench(&pcm)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("codec_sim: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn run_profile(params: &EncoderParams, pcm: &[f32], loss: f64, seed: u64) -> SimResult {
        let enc = encode_stream(pcm, params).unwrap();
        let reference = decode_reference(&enc.datagrams).unwrap();
        simulate(&enc.datagrams, &reference, loss, 30, seed, None).unwrap()
    }

    #[test]
    fn resilient_profile_lowers_plc_rate_at_5_percent_loss() {
        // Kabul kriteri: Dayanıklı profilde %5 kayıpta PLC oranı FEC kapalıya göre düşük.
        let pcm = synthetic_speech(20, 3);
        let resilient = profile::resilient(5, 40_000);
        let no_fec = EncoderParams {
            fec: false,
            packet_loss_perc: 0,
            ..resilient
        };
        let with = run_profile(&resilient, &pcm, 5.0, 11);
        let without = run_profile(&no_fec, &pcm, 5.0, 11);
        // Aynı tohum → aynı ağ kaybı.
        assert_eq!(with.net_lost, without.net_lost);
        assert!(with.net_lost > 20, "{}", with.net_lost);
        assert_eq!(without.fec_frames, 0);
        assert!(with.fec_frames > 0);
        // Akış içinde her ağ kaybı ya FEC ya PLC ile karşılanır (geç paket yok); yalnız
        // ilk alınan paketten önceki kayıplar oynatma zaman çizelgesine girmez.
        assert_eq!(with.stats.late, 0);
        assert!(with.net_lost - (with.fec_frames + with.plc_frames) <= 2);
        assert_eq!(with.fec_frames + with.plc_frames, without.plc_frames);
        assert!(
            with.plc_rate < without.plc_rate,
            "PLC FEC açık {:.4} / kapalı {:.4}",
            with.plc_rate,
            without.plc_rate
        );
        assert!(with.snr_lost_db > without.snr_lost_db);
    }

    #[test]
    fn matrix_measures_fec_without_loss_estimate() {
        // DÜŞÜK-5: FEC=1 + plp=0 satırı reddedilmez, ölçülür (ürün doğrulaması atlanarak).
        let pcm = synthetic_speech(4, 5);
        let bad = EncoderParams {
            fec: true,
            packet_loss_perc: 0,
            ..profile::resilient(10, 40_000)
        };
        assert!(bad.validate().is_err());
        assert!(
            encode_stream(&pcm, &bad).is_err(),
            "ürün yolu yine reddeder"
        );
        let (h, skipped) = matrix_row(&pcm, &bad).unwrap();
        assert!(skipped);
        assert_eq!(h.packets, (pcm.len() / FRAME) as u64);
        // ADR-004 Ek A: plp=0 iken FEC=1 LBRR üretmez.
        assert_eq!(h.lbrr, 0, "{h:?}");
        let (g, skipped) = matrix_row(&pcm, &profile::resilient(10, 40_000)).unwrap();
        assert!(!skipped);
        assert!(g.lbrr > 0, "{g:?}");
    }

    #[test]
    fn simulation_is_deterministic_and_args_parse() {
        let pcm = synthetic_speech(4, 9);
        let p = profile::quality();
        let a = run_profile(&p, &pcm, 10.0, 5);
        let b = run_profile(&p, &pcm, 10.0, 5);
        assert_eq!(a, b);
        assert_eq!(a.fec_frames, 0);
        let o = parse_args(
            [
                "--loss",
                "7.5",
                "--seed",
                "3",
                "--matrix",
                "--jitter-ms",
                "10",
            ]
            .iter()
            .map(|s| s.to_string()),
        )
        .unwrap();
        assert_eq!(o.loss_percent, 7.5);
        assert!(o.matrix && !o.bench);
        assert!(parse_args(["--loss", "101"].iter().map(|s| s.to_string())).is_err());
        assert!(parse_args(["--nope"].iter().map(|s| s.to_string())).is_err());
    }
}
