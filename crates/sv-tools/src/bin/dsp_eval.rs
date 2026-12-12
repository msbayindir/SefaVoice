//! DSP/NS kip karşılaştırma aracı. Sahibi: T008 (kademe A).
//!
//! **Sentetik** sinyallerle (konuşma DEĞİL: harmonik "konuşma benzeri", beyaz/pembe gürültü
//! ve 50 Hz uğultu; sabit tohum) `Ham` / `Hafif` (sonora NS, nnnoiseless) zincirlerini
//! karşılaştırır: SI-SDR ve iyileşmesi, duraklamalardaki artık gürültü, kırpma, AGC yerleşme
//! ve pompalama, frame süresi histogramı (p50/p95/p99/en çok), algoritmik gecikme (beyan ve
//! ölçüm). ViSQOL/DNSMOS/STOI yok (kademe B, gerçek konuşma kümesiyle).
//!
//! ```text
//! dsp_eval [--secs N] [--seed S]
//! cargo run --release -p sv-tools --features sv-dsp/eval-engines --bin dsp_eval
//! ```
//! nnnoiseless varyantları yalnız `sv-dsp/eval-engines` feature'ı ile derlenir (RT güvenli
//! olmadığından ürün derlemelerinde yoktur; T008-A F1); feature'sız yalnız sonora
//! varyantları çıkar.
//!
//! SI-SDR iki referansla verilir: **HPF'li referans** (temiz sinyal zincirdeki HPF'den
//! geçirilmiş; HPF'nin doğrusal etkisini metrikten çıkarır, NS/AGC bozulmasını ve artık
//! gürültüyü ölçer) ve **ham referans** (temiz sinyalin kendisi; HPF dahil toplam fark).
//! İyileşme, aynı referansla girişin SI-SDR'sine göredir. "Ara" düzeyi yalnız gerçek
//! konuşma aralarıdır (≥ 0,5 s; hece vadileri hariç).
//!
//! Çıktı Markdown tablolarıdır. Süreler çalıştırılan makinenin ölçümüdür; rapora donanım
//! ve yük koşuluyla birlikte yazılmalıdır.

#![allow(
    clippy::indexing_slicing,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

#[path = "../../../sv-dsp/tests/common/synth.rs"]
mod synth;

use std::process::ExitCode;
use std::time::Instant;

use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{NsMode, TxChain, TxContext};
use sv_dsp::chain::{BlockProcessor, DspConfig, DspControl, NsEngineKind, build_tx_chain};
use sv_dsp::sonora_stage::SonoraHpf;

use synth::{
    add, agc_settle, best_lag, count_above, gap_dbfs, hum, masked_dbfs, percentile, pink, pumping,
    si_sdr, speech_like, white,
};

const USAGE: &str = "KULLANIM: dsp_eval [--secs N (5..=600, varsayilan 20)] [--seed S]";

struct Args {
    secs: u32,
    seed: u64,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args { secs: 20, seed: 7 };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--help" | "-h" => return Ok(None),
            "--secs" => {
                a.secs = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| (5..=600).contains(v))
                    .ok_or("--secs 5..=600")?;
            }
            "--seed" => {
                a.seed = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--seed: sayi")?;
            }
            other => return Err(format!("bilinmeyen secenek: {other}")),
        }
    }
    Ok(Some(a))
}

#[derive(Clone)]
struct Variant {
    name: String,
    mode: NsMode,
    engine: NsEngineKind,
    agc: bool,
}

fn engine_name(e: NsEngineKind) -> String {
    format!("{e:?}").to_lowercase()
}

/// `Ham`, sonra derlemedeki her motor için `Hafif` (AGC'li) ve AGC'siz varyant.
fn variants() -> Vec<Variant> {
    let mut v = vec![Variant {
        name: "Ham".into(),
        mode: NsMode::Raw,
        engine: NsEngineKind::Sonora,
        agc: true,
    }];
    for &e in NsEngineKind::AVAILABLE {
        v.push(Variant {
            name: format!("Hafif {} (HPF+NS+AGC2+lim)", engine_name(e)),
            mode: NsMode::Light,
            engine: e,
            agc: true,
        });
    }
    for &e in NsEngineKind::AVAILABLE {
        v.push(Variant {
            name: format!("{} HPF+NS+lim (AGC yok)", engine_name(e)),
            mode: NsMode::Light,
            engine: e,
            agc: false,
        });
    }
    v
}

fn chain_for(v: &Variant) -> Result<(Box<TxChain>, DspControl), String> {
    let control = DspControl::new(v.mode);
    let cfg = DspConfig {
        engine: v.engine,
        agc: v.agc,
        ..DspConfig::default()
    };
    let chain = build_tx_chain(&cfg, &control).map_err(|e| e.to_string())?;
    Ok((chain, control))
}

/// Zinciri çalıştırır; blok başına süre (µs) döndürür.
fn run(chain: &mut TxChain, x: &[f32]) -> (Vec<f32>, Vec<f64>) {
    let mut out = Vec::with_capacity(x.len());
    let mut times = Vec::with_capacity(x.len() / BLOCK_10MS + 1);
    let Ok(mut block) = AudioFrame::silence(BLOCK_10MS) else {
        return (out, times);
    };
    let mut ts = 0u32;
    for chunk in x.chunks(BLOCK_10MS) {
        let b = block.as_mut_slice();
        b.fill(0.0);
        b[..chunk.len()].copy_from_slice(chunk);
        let ctx = TxContext {
            timestamp: ts,
            muted: false,
        };
        let t = Instant::now();
        let _ = chain.process(&mut block, &ctx);
        times.push(t.elapsed().as_secs_f64() * 1e6);
        out.extend_from_slice(&block.as_slice()[..chunk.len()]);
        ts = ts.wrapping_add(BLOCK_10MS as u32);
    }
    (out, times)
}

/// HPF'nin doğrusal (faz dahil) etkisi metriği bozmasın diye `Hafif` varyantlarının referansı
/// aynı HPF'den geçirilmiş temiz sinyaldir (SI-SDR yalnız NS/AGC bozulmasını ve gürültüyü ölçer).
fn hpf(x: &[f32]) -> Vec<f32> {
    let mut h = SonoraHpf::new();
    let mut y = vec![0.0f32; x.len()];
    for (i, o) in x.chunks(BLOCK_10MS).zip(y.chunks_mut(BLOCK_10MS)) {
        if i.len() == BLOCK_10MS {
            let _ = h.process(i, o);
        }
    }
    y
}

struct Scenario {
    name: &'static str,
    clean: Vec<f32>,
    active: Vec<bool>,
    noisy: Vec<f32>,
}

fn scenarios(n: usize, seed: u64) -> Vec<Scenario> {
    let sp = speech_like(n, seed, -23.0);
    let mk = |name, noise: Vec<f32>| Scenario {
        name,
        clean: sp.x.clone(),
        active: sp.active.clone(),
        noisy: add(&sp.x, &noise),
    };
    let quiet = speech_like(n, seed, -40.0);
    let quiet_noisy = add(&quiet.x, &white(n, seed + 5, -70.0));
    vec![
        Scenario {
            name: "sessiz konusma -40 dBFS + beyaz -70 (AGC yerlesme)",
            clean: quiet.x,
            active: quiet.active,
            noisy: quiet_noisy,
        },
        mk("beyaz -45 dBFS (SNR 22)", white(n, seed + 1, -45.0)),
        mk("beyaz -35 dBFS (SNR 12)", white(n, seed + 2, -35.0)),
        mk("pembe -35 dBFS (SNR 12)", pink(n, seed + 3, -35.0)),
        mk("50 Hz ugultu -40 dBFS", hum(n, -40.0)),
        mk(
            "pembe -40 + ugultu -45",
            add(&pink(n, seed + 4, -40.0), &hum(n, -45.0)),
        ),
    ]
}

fn fmt_db(v: f32) -> String {
    if v.is_finite() {
        format!("{v:.1}")
    } else {
        "-".into()
    }
}

fn main() -> ExitCode {
    let a = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("dsp_eval: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let n = a.secs as usize * 48_000;
    let warm = 2 * 48_000;
    println!("# dsp_eval (T008 kademe A) - SENTETIK sinyal, konusma DEGIL");
    println!(
        "sure {} s, tohum {}, 48 kHz mono, 10 ms blok; ilk 2 s olcumden haric (isinma). \
         Sureler bu makinenin olcumudur (ortam etiketini rapora yazin).\n",
        a.secs, a.seed
    );

    // Gecikme: beyan ve ölçüm (Ham: impuls; Hafif: konuşma benzeri + beyaz -45 çapraz korelasyon).
    println!("## Gecikme (48 kHz ornek)\n");
    println!("| varyant | beyan | olculen | r |");
    println!("|---|---|---|---|");
    let probe = {
        let sp = speech_like(n.min(10 * 48_000), a.seed, -23.0);
        add(&sp.x, &white(sp.x.len(), a.seed + 9, -45.0))
    };
    for v in variants() {
        let Ok((mut chain, _)) = chain_for(&v) else {
            eprintln!("dsp_eval: zincir kurulamadi");
            return ExitCode::FAILURE;
        };
        let declared = chain.latency_samples();
        let (lag, r) = if v.mode == NsMode::Raw {
            let mut imp = vec![0.0f32; 48_000];
            imp[24_000] = 0.5;
            let (y, _) = run(&mut chain, &imp);
            let peak = y.iter().enumerate().fold((0usize, 0.0f32), |m, (i, s)| {
                if s.abs() > m.1 { (i, s.abs()) } else { m }
            });
            (peak.0.saturating_sub(24_000), f64::from(peak.1 / 0.5))
        } else {
            let (y, _) = run(&mut chain, &probe);
            best_lag(&hpf(&probe), &y, 1_500, warm)
        };
        println!("| {} | {} | {} | {:.3} |", v.name, declared, lag, r);
    }

    for sc in scenarios(n, a.seed) {
        println!("\n## {}\n", sc.name);
        let clean_hpf = hpf(&sc.clean);
        // Aynı referansla giriş: HPF'li temiz ↔ HPF'li gürültülü giriş; ham ↔ ham.
        let in_sdr_hpf = si_sdr(&clean_hpf, &hpf(&sc.noisy), 0, warm);
        let in_sdr_raw = si_sdr(&sc.clean, &sc.noisy, 0, warm);
        let in_gap = gap_dbfs(&sc.noisy, &sc.active, 0, warm);
        let in_speech = masked_dbfs(&sc.noisy, &sc.active, true, 0, warm);
        println!(
            "giris: SI-SDR (HPF ref) {} dB, SI-SDR (ham ref) {} dB, konusma {} dBFS, ara \
             gurultusu {} dBFS\n",
            fmt_db(in_sdr_hpf),
            fmt_db(in_sdr_raw),
            fmt_db(in_speech),
            fmt_db(in_gap)
        );
        println!(
            "| varyant | SI-SDR HPF ref | iyilesme HPF ref | SI-SDR ham ref | iyilesme ham ref | \
             konusma dBFS | ara dBFS | gurultu azalmasi dB | |y|>=0.999 | AGC yerlesme s | \
             pompalama (ara ici artis / yayilim) dB | p50 / p95 / p99 / en cok us |"
        );
        println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
        for v in variants() {
            let Ok((mut chain, _)) = chain_for(&v) else {
                eprintln!("dsp_eval: zincir kurulamadi");
                return ExitCode::FAILURE;
            };
            let d = chain.latency_samples() as usize;
            let (y, times) = run(&mut chain, &sc.noisy);
            let sdr_hpf = si_sdr(&clean_hpf, &y, d, warm);
            let sdr_raw = si_sdr(&sc.clean, &y, d, warm);
            let sp = masked_dbfs(&y, &sc.active, true, d, warm);
            let nz = gap_dbfs(&y, &sc.active, d, warm);
            let clips = count_above(&y, 0.999);
            let (settle, _) = agc_settle(&y, &sc.active, d);
            let (rise, spread) = pumping(&y, &sc.active, d, warm);
            let t = &times[times.len().min(200)..];
            println!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} / {} | {:.0} / {:.0} / \
                 {:.0} / {:.0} |",
                v.name,
                fmt_db(sdr_hpf),
                fmt_db(sdr_hpf - in_sdr_hpf),
                fmt_db(sdr_raw),
                fmt_db(sdr_raw - in_sdr_raw),
                fmt_db(sp),
                fmt_db(nz),
                fmt_db(in_gap - nz),
                clips,
                settle.map_or("-".into(), |s| format!("{s:.1}")),
                fmt_db(rise),
                fmt_db(spread),
                percentile(t, 50.0),
                percentile(t, 95.0),
                percentile(t, 99.0),
                t.iter().copied().fold(0.0, f64::max),
            );
        }
    }

    // Sayısal sessizlik ve aşırı yüksek giriş (limiter).
    println!("\n## Sayisal sessizlik ve asiri yuksek giris\n");
    println!(
        "| varyant | sessizlik cikis en buyuk |y| | sessizlik p99 us | +12 dB kare dalga tepe |y| | -1 dBFS esigi ustu ornek orani |"
    );
    println!("|---|---|---|---|---|");
    for v in variants() {
        let Ok((mut chain, _)) = chain_for(&v) else {
            return ExitCode::FAILURE;
        };
        let zeros = vec![0.0f32; 10 * 48_000];
        let (yz, tz) = run(&mut chain, &zeros);
        let zmax = yz.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let sq: Vec<f32> = (0..2 * 48_000)
            .map(|i| if (i / 120) % 2 == 0 { 4.0 } else { -4.0 })
            .collect();
        let (ys, _) = run(&mut chain, &sq);
        let smax = ys.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let over = count_above(&ys, 0.8913) as f32 / ys.len() as f32;
        println!(
            "| {} | {:e} | {:.0} | {:.4} | {:.3} |",
            v.name,
            zmax,
            percentile(&tz[200..], 99.0),
            smax,
            over
        );
    }
    ExitCode::SUCCESS
}
