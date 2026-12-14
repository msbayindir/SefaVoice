//! DSP/NS kip karşılaştırma aracı. Sahibi: T008 (kademe A, B1).
//!
//! **Sentetik** sinyallerle (konuşma DEĞİL: harmonik "konuşma benzeri", beyaz/pembe gürültü
//! ve 50 Hz uğultu; sabit tohum) `Ham` / `Hafif` (sonora NS, nnnoiseless) / `Güçlü` (ürünün
//! sonora anahtarı `NsMode::Strong` ile: NS VeryHigh + RNN VAD güdümlü kapı) zincirlerini
//! karşılaştırır: SI-SDR ve iyileşmesi, duraklamalardaki artık gürültü, kırpma, AGC yerleşme
//! ve pompalama, yerleşik ara düzeyi, tık (klavye/fare benzeri) enerjisi, frame süresi
//! histogramı (p50/p95/p99/en çok), algoritmik gecikme (beyan ve ölçüm). ViSQOL/DNSMOS/STOI
//! yok (kademe B, gerçek konuşma kümesiyle).
//!
//! **Kapılı kip (`Güçlü`):** eski "pompalama" sütunları (ara içi artış / ara düzeyi
//! yayılımı) aranın başını (kapı tutma + bırakma, tasarlanan iniş) da kapsadığından kapılı
//! bir motor için yanıltıcıdır; o varyantta "kapili" yazılır. Onun yerine **yerleşik ara**
//! sütunu her aranın sonraki sözcükten önceki son 100 ms'ini (tutma + bırakma bitmiş)
//! ölçer: ortanca düzey ve aralar arası yayılım (pompalama = bu yayılımın büyümesi).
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
    Rng, add, agc_settle, best_lag, count_above, gap_dbfs, gaps, hum, masked_dbfs, percentile,
    pink, pumping, si_sdr, speech_like, white,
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

impl Variant {
    /// Konuşmaya göre açılıp kapanan (kapılı) zincir: pompalama sütunları anlamsız.
    fn gated(&self) -> bool {
        self.mode == NsMode::Strong
    }
}

fn engine_name(e: NsEngineKind) -> String {
    format!("{e:?}").to_lowercase()
}

/// Ürünün kipleri ve derlemedeki değerlendirme motorları: `(ad, kip, motor)`. `Güçlü`
/// ürünün yolundan kurulur (sonora anahtarı + `NsMode::Strong`); `SonoraStrong` motoru
/// (yalnız değerlendirme/test, aynı işleme) tekrar olmasın diye atlanır.
fn processed() -> Vec<(String, NsMode, NsEngineKind)> {
    let mut v = Vec::new();
    for &e in NsEngineKind::AVAILABLE {
        if e == NsEngineKind::SonoraStrong {
            continue;
        }
        v.push((format!("Hafif {}", engine_name(e)), NsMode::Light, e));
    }
    v.push((
        "Guclu sonora (VeryHigh+VAD kapisi)".into(),
        NsMode::Strong,
        NsEngineKind::Sonora,
    ));
    v
}

/// `Ham`, sonra her işlenmiş kip AGC'li ve AGC'siz.
fn variants() -> Vec<Variant> {
    let mut v = vec![Variant {
        name: "Ham".into(),
        mode: NsMode::Raw,
        engine: NsEngineKind::Sonora,
        agc: true,
    }];
    for (agc, suffix) in [(true, "(HPF+NS+AGC2+lim)"), (false, "HPF+NS+lim (AGC yok)")] {
        for (name, mode, engine) in processed() {
            v.push(Variant {
                name: format!("{name} {suffix}"),
                mode,
                engine,
                agc,
            });
        }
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

/// Yerleşik ara düzeyi: her aranın (≥ 0,5 s) sonraki sözcükten önceki son 100 ms'i (konuşma
/// zarfı yükselmeden 50 ms önce biter; bkz. `synth::gaps`). `(ortanca dBFS, yayılım dB)`.
fn settled_pause(y: &[f32], active: &[bool], delay: usize, from: usize) -> (f32, f32) {
    let mut lv: Vec<f32> = gaps(active, from)
        .into_iter()
        .filter_map(|(_, e)| {
            let a = (e + delay).checked_sub(4_800)?;
            y.get(a..e + delay).map(win_db)
        })
        .collect();
    if lv.is_empty() {
        return (f32::NAN, f32::NAN);
    }
    lv.sort_by(f32::total_cmp);
    (lv[lv.len() / 2], lv[lv.len() - 1] - lv[0])
}

/// Ortalama kare enerji (dB).
fn win_db(x: &[f32]) -> f32 {
    let e: f64 =
        x.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / x.len().max(1) as f64;
    (10.0 * e.max(1e-20).log10()) as f32
}

/// Klavye/fare benzeri tık: iki kısa geniş bantlı geçici ("basma" ve 4 ms sonra daha zayıf
/// "bırakma"), her biri τ = 1 ms sönümlü; toplam 8 ms; tepe ≈ `amp` (`sv-dsp/tests/strong.rs`
/// ile aynı üretici).
const CLICK_LEN: usize = 384;
/// Çıkışta tık penceresi: tık + 12 ms kuyruk.
const CLICK_WIN: usize = CLICK_LEN + 576;

fn add_click(x: &mut [f32], at: usize, amp: f32, seed: u64) {
    let mut r = Rng::new(seed);
    for (i, s) in x[at..at + CLICK_LEN].iter_mut().enumerate() {
        let t1 = (-(i as f32) / 48.0).exp();
        let t2 = if i >= 192 {
            0.6 * (-((i - 192) as f32) / 48.0).exp()
        } else {
            0.0
        };
        *s += amp * r.bipolar() * (t1 + t2);
    }
}

/// Konuşma benzeri (−23 dBFS) + gürültü; her aranın (≥ 0,5 s) son sözcükten 450 ms
/// sonrasına (kapı tabanda) ve her konuşma bölümünün ≈ 0,6 s içine (tık penceresi tamamen
/// etkin) birer tık. `(x, ara tıkları, konuşma içi tıklar)`.
fn click_scene(n: usize, seed: u64, noise: &[f32], amp: f32) -> (Vec<f32>, Vec<usize>, Vec<usize>) {
    let sp = speech_like(n, seed, -23.0);
    let mut x = add(&sp.x, noise);
    let (mut pause, mut speech) = (Vec::new(), Vec::new());
    for (k, (a, b)) in gaps(&sp.active, 2 * 48_000).into_iter().enumerate() {
        // `gaps` iç bölgesi: (başlangıç + 100 ms, bitiş − 50 ms).
        let (s, e) = (a - 4_800, b + 2_400);
        let at = s + 21_600;
        if at + CLICK_WIN + 4_800 < e {
            add_click(&mut x, at, amp, 100 + k as u64);
            pause.push(at);
        }
        let mid = (e + 28_800..e + 48_000)
            .find(|&i| i + CLICK_WIN < n && sp.active[i..i + CLICK_WIN].iter().all(|v| *v));
        if let Some(mid) = mid {
            add_click(&mut x, mid, amp, 500 + k as u64);
            speech.push(mid);
        }
    }
    (x, pause, speech)
}

/// Tık pencerelerinin enerjisi (dB, tık başına).
fn click_levels(y: &[f32], clicks: &[usize], delay: usize) -> Vec<f32> {
    clicks
        .iter()
        .filter_map(|c| y.get(c + delay..c + delay + CLICK_WIN).map(win_db))
        .collect()
}

/// `(en az, ortanca, en çok)`; boşsa NaN.
fn min_med_max(v: &[f32]) -> (f32, f32, f32) {
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    match (s.first(), s.get(s.len() / 2), s.last()) {
        (Some(a), Some(m), Some(b)) => (*a, *m, *b),
        _ => (f32::NAN, f32::NAN, f32::NAN),
    }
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
             pompalama (ara ici artis / yayilim) dB | yerlesik ara dBFS (ortanca) / yayilim dB \
             | p50 / p95 / p99 / en cok us |"
        );
        println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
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
            // Kapılı motorda ara içi iniş tasarımdır (tutma + bırakma); pompalama sütunu
            // yerine yerleşik ara sütununa bakılır.
            let pump = if v.gated() {
                "kapili (yerlesik araya bakin)".to_owned()
            } else {
                let (rise, spread) = pumping(&y, &sc.active, d, warm);
                format!("{} / {}", fmt_db(rise), fmt_db(spread))
            };
            let (settled, settled_spread) = settled_pause(&y, &sc.active, d, warm);
            let t = &times[times.len().min(200)..];
            println!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} / {} | {:.0} / \
                 {:.0} / {:.0} / {:.0} |",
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
                pump,
                fmt_db(settled),
                fmt_db(settled_spread),
                percentile(t, 50.0),
                percentile(t, 95.0),
                percentile(t, 99.0),
                t.iter().copied().fold(0.0, f64::max),
            );
        }
    }

    // Tık (klavye/fare benzeri) enerjisi: aralarda ve konuşma sırasında, aynı AGC ayarlı
    // `Hafif sonora`ya göre (pozitif = daha sessiz). AGC'li satırlarda fark AGC'nin farklı
    // gürültü düzeyine uyumunu da içerir; NS/kapı farkı AGC'siz satırlardadır.
    println!("\n## Tik (klavye/fare benzeri, 8 ms) - Hafif sonora'ya gore\n");
    println!(
        "Tik: tepe ~amp, ara tiklari son sozcukten 450 ms sonra; konusma ici tiklar etkin \
         konusmanin ortasinda. Pencere tik + 12 ms. Deger: Hafif sonora (ayni AGC ayari) \
         tik enerjisi - varyant tik enerjisi, dB (pozitif = daha sessiz); en az / ortanca / \
         en cok.\n"
    );
    println!(
        "| sahne | varyant | ara tiki dBFS (ortanca) | ara tiki azalmasi dB | konusma ici tik \
         azalmasi dB | tik sayisi (ara / konusma) |"
    );
    println!("|---|---|---|---|---|---|");
    let cn = n.max(12 * 48_000);
    for (scene, noise) in [
        ("pembe -50", pink(cn, a.seed + 20, -50.0)),
        ("beyaz -45", white(cn, a.seed + 21, -45.0)),
    ] {
        for amp in [0.3f32, 0.05] {
            let (x, pause, speech) = click_scene(cn, a.seed, &noise, amp);
            for agc in [false, true] {
                let mut reference: Option<(Vec<f32>, Vec<f32>)> = None;
                for v in variants()
                    .into_iter()
                    .filter(|v| v.agc == agc && v.mode != NsMode::Raw)
                {
                    let Ok((mut chain, _)) = chain_for(&v) else {
                        eprintln!("dsp_eval: zincir kurulamadi");
                        return ExitCode::FAILURE;
                    };
                    let d = chain.latency_samples() as usize;
                    let (y, _) = run(&mut chain, &x);
                    let (lp, ls) = (click_levels(&y, &pause, d), click_levels(&y, &speech, d));
                    let (rp, rs) = reference.get_or_insert_with(|| (lp.clone(), ls.clone()));
                    let diff = |r: &[f32], l: &[f32]| -> Vec<f32> {
                        r.iter().zip(l).map(|(r, l)| r - l).collect()
                    };
                    let (p0, p1, p2) = min_med_max(&diff(rp, &lp));
                    let (s0, s1, s2) = min_med_max(&diff(rs, &ls));
                    println!(
                        "| {scene}, tik {amp} | {} | {} | {} / {} / {} | {} / {} / {} | {} / {} |",
                        v.name,
                        fmt_db(min_med_max(&lp).1),
                        fmt_db(p0),
                        fmt_db(p1),
                        fmt_db(p2),
                        fmt_db(s0),
                        fmt_db(s1),
                        fmt_db(s2),
                        pause.len(),
                        speech.len()
                    );
                }
            }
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
