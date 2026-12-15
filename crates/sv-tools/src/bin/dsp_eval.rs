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

const USAGE: &str = "KULLANIM: dsp_eval [--secs N (5..=600, varsayilan 20)] [--seed S] \
                     [--strong-only (yalniz Guclu degisken tablolari)]";

struct Args {
    secs: u32,
    seed: u64,
    strong_only: bool,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args {
        secs: 20,
        seed: 7,
        strong_only: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--help" | "-h" => return Ok(None),
            "--strong-only" => a.strong_only = true,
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
    if a.strong_only {
        strong_round2::report(a.seed);
        strong_variants::report(a.secs, a.seed);
        return ExitCode::SUCCESS;
    }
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
    strong_round2::report(a.seed);
    strong_variants::report(a.secs, a.seed);
    ExitCode::SUCCESS
}

/// `Güçlü` kapı değişkenleri (T008-B1 düzeltme turu 1): sözcük başı kaybı, tık, ara düzeyi,
/// gecikme ve süre, değişken başına. `dsp_eval`'in alt modülü (`#[path]` ile içerilir).
///
/// Ölçülen: çıplak motorlar (`BlockProcessor`; zincirin giriş koruması/AGC2/limiter yok),
/// sentetik sinyal (konuşma DEĞİL). Kayıp = referans pencere enerjisi − değişken pencere
/// enerjisi (dB, pozitif = değişken daha sessiz). "Yalnız kapı" referansı aynı NS
/// (`VeryHigh`) kapısız; "Hafif'e göre" referansı sonora NS `Moderate`. Her çıkış kendi
/// gecikmesiyle hizalanır (değişken D'de 334 + ek gecikme).
mod strong_variants {

    use std::time::Instant;

    use sv_core::audio::BLOCK_10MS;
    use sv_dsp::chain::BlockProcessor;
    use sv_dsp::sonora_stage::{SONORA_NS_LATENCY, SonoraNs, SonoraNsLevel};
    use sv_dsp::strong::{StrongNs, StrongParams};

    use super::synth::{
        CLICK_LEN, WordStart, add, add_click, gaps, percentile, pink, speech_like, white, win_db,
        word_starts,
    };

    const SR: usize = 48_000;
    const WARM: usize = 2 * SR;
    const D: usize = SONORA_NS_LATENCY as usize;
    /// Blok içi sözcük başı konumları (örnek).
    pub const OFFSETS: [usize; 4] = [0, 120, 240, 360];

    /// Değerlendirilen değişkenler. Tur 1'in B/C/E/F değişkenleri tur 1 raporundadır
    /// (gecikmesiz çareler tık ile sözcük başı arasında takas yaptı); burada yalnız
    /// karşılaştırma için A, D, tur 1 G ve ürün.
    pub fn variants() -> Vec<(&'static str, StrongParams)> {
        let mut v = vec![
            (
                "A taban -24 (birlesen fbf994e, gecikmesiz)",
                StrongParams::MERGED,
            ),
            (
                "D -24, +480 ornek",
                StrongParams {
                    provisional: None,
                    ..StrongParams::LOOKAHEAD_480
                },
            ),
            (
                "G tur 1: +480, gecici 0 dB, 4 alt blok, yeniden baslatan",
                StrongParams::LOOKAHEAD_480,
            ),
        ];
        if StrongParams::SHIPPED != StrongParams::LOOKAHEAD_480 {
            v.push(("URUN (tur 2)", StrongParams::SHIPPED));
        }
        v
    }

    /// Çıplak motoru blok blok çalıştırır; çıkış ve blok süreleri (µs).
    pub fn run_proc(p: &mut dyn BlockProcessor, x: &[f32]) -> (Vec<f32>, Vec<f64>) {
        let mut y = vec![0.0f32; x.len()];
        let mut t = Vec::with_capacity(x.len() / BLOCK_10MS);
        for (i, o) in x.chunks(BLOCK_10MS).zip(y.chunks_mut(BLOCK_10MS)) {
            if i.len() == BLOCK_10MS {
                let s = Instant::now();
                let _ = p.process(i, o);
                t.push(s.elapsed().as_secs_f64() * 1e6);
            }
        }
        (y, t)
    }

    fn ns(level: SonoraNsLevel, x: &[f32]) -> Vec<f32> {
        run_proc(&mut SonoraNs::new(level), x).0
    }

    /// Pencere kaybı (dB): `r` (gecikmesi `rl`) − `y` (gecikmesi `yl`), her başlangıç için
    /// `[s + skip, s + skip + win)`.
    fn loss(
        r: &[f32],
        rl: usize,
        y: &[f32],
        yl: usize,
        starts: &[usize],
        skip: usize,
        win: usize,
    ) -> Vec<f32> {
        starts
            .iter()
            .map(|s| win_db(r, s + rl + skip, win) - win_db(y, s + yl + skip, win))
            .collect()
    }

    fn med_max(v: &[f32]) -> (f32, f32) {
        let mut s = v.to_vec();
        s.sort_by(f32::total_cmp);
        match (s.get(s.len() / 2), s.last()) {
            (Some(m), Some(x)) => (*m, *x),
            _ => (f32::NAN, f32::NAN),
        }
    }

    fn mm(v: &[f32]) -> String {
        let (m, x) = med_max(v);
        format!("{m:.1}/{x:.1}")
    }

    /// Bir değişkenin bir durumdaki koşusu: çıkış, gecikme, blok süreleri (µs).
    type Run = (Vec<f32>, usize, Vec<f64>);

    /// Bir sözcük başı durumu: girdi (gürültülü), başlangıçlar, referans çıkışlar.
    struct Case {
        name: String,
        kind: WordStart,
        x: Vec<f32>,
        starts: Vec<usize>,
        hafif: Vec<f32>,
        vh: Vec<f32>,
    }

    fn cases(n: usize, seed: u64) -> Vec<Case> {
        let noise = pink(n, seed + 30, -50.0);
        let mut out = Vec::new();
        let mut push = |name: String, kind: WordStart, db: f32| {
            let (s, starts) = word_starts(n, seed + 31, db, kind, &OFFSETS);
            let x = add(&s, &noise);
            let hafif = ns(SonoraNsLevel::Moderate, &x);
            let vh = ns(SonoraNsLevel::VeryHigh, &x);
            out.push(Case {
                name,
                kind,
                x,
                starts,
                hafif,
                vh,
            });
        };
        for db in [-20.0f32, -35.0] {
            for (a, an) in [(240usize, "5ms"), (48, "1ms")] {
                push(
                    format!("unlu {db} dBFS atak {an}"),
                    WordStart::Vowel { attack: a },
                    db,
                );
            }
        }
        push(
            "surtunmeli 60ms + unlu -20".into(),
            WordStart::Fricative,
            -20.0,
        );
        push("patlamali + unlu -20".into(), WordStart::Plosive, -20.0);
        out
    }

    /// Tık sahnesi (pembe −50, konuşma −23): aralarda (son sözcükten ≈450 ms sonra, blok içinde
    /// her konumda) ve konuşma içinde tıklar.
    fn click_scene(n: usize, seed: u64, amp: f32) -> (Vec<f32>, Vec<usize>, Vec<usize>) {
        let sp = speech_like(n, seed, -23.0);
        let mut x = add(&sp.x, &pink(n, seed + 20, -50.0));
        let (mut pause, mut speech) = (Vec::new(), Vec::new());
        let win = CLICK_LEN + 576;
        for (k, (a, b)) in gaps(&sp.active, WARM).into_iter().enumerate() {
            let (s, e) = (a - 4_800, b + 2_400);
            // Blok içindeki her konum: bloğa yuvarla, ofset + 0..120 kaydır.
            let at = (s + 21_600) / BLOCK_10MS * BLOCK_10MS + OFFSETS[k % 4] + (k * 37) % 120;
            if at + win + 4_800 < e {
                add_click(&mut x, at, amp, 100 + k as u64);
                pause.push(at);
            }
            let mid = (e + 28_800..e + 48_000)
                .find(|&i| i + win < n && sp.active[i..i + win].iter().all(|v| *v));
            if let Some(mid) = mid {
                add_click(&mut x, mid, amp, 500 + k as u64);
                speech.push(mid);
            }
        }
        (x, pause, speech)
    }

    fn settled(y: &[f32], active: &[bool], delay: usize) -> f32 {
        let mut lv: Vec<f32> = gaps(active, WARM)
            .into_iter()
            .filter_map(|(_, e)| (e + delay).checked_sub(4_800).map(|a| win_db(y, a, 4_800)))
            .collect();
        lv.sort_by(f32::total_cmp);
        lv.get(lv.len() / 2).copied().unwrap_or(f32::NAN)
    }

    /// Raporu basar.
    pub fn report(secs: u32, seed: u64) {
        let n = (secs.max(40) as usize) * SR;
        println!("\n## Guclu kapi degiskenleri (T008-B1 duzeltme 1)\n");
        println!(
            "Ciplak motorlar, sentetik sinyal (konusma DEGIL), {} s, tohum {seed}. Sozcuk \
             baslari blok icinde {:?} ornek kaydirilmis (her konum esit sayida). Gurultu pembe \
             -50 dBFS. Kayip = referans - degisken (dB, pozitif = degisken daha sessiz); \
             hucreler ortanca/en kotu. 'yalniz kapi' = ayni NS VeryHigh kapisiz; 'Hafif'e gore' \
             = sonora NS Moderate.\n",
            n / SR,
            OFFSETS
        );
        let cs = cases(n, seed);
        let vs = variants();
        // Çıkışlar: [değişken][durum].
        let mut outs: Vec<Vec<Run>> = Vec::new();
        for (_, p) in &vs {
            let mut row = Vec::new();
            for c in &cs {
                let mut s = StrongNs::with_params(*p);
                let lat = s.latency_samples() as usize;
                let (y, t) = run_proc(&mut s, &c.x);
                row.push((y, lat, t));
            }
            outs.push(row);
        }

        for (title, gate_only) in [
            ("yalniz kapi (Guclu - VeryHigh kapisiz)", true),
            ("Hafif'e gore", false),
        ] {
            println!("### Sozcuk basi kaybi, unluler: {title}\n");
            let mut hdr = String::from("| degisken |");
            let mut sep = String::from("|---|");
            for c in cs
                .iter()
                .filter(|c| matches!(c.kind, WordStart::Vowel { .. }))
            {
                hdr.push_str(&format!(" {} 5/10/30 ms |", c.name));
                sep.push_str("---|");
            }
            println!("{hdr}\n{sep}");
            for ((name, _), row) in vs.iter().zip(&outs) {
                let mut line = format!("| {name} |");
                for (c, (y, lat, _)) in cs.iter().zip(row) {
                    if !matches!(c.kind, WordStart::Vowel { .. }) {
                        continue;
                    }
                    let r = if gate_only { &c.vh } else { &c.hafif };
                    let cells: Vec<String> = [240usize, 480, 1_440]
                        .iter()
                        .map(|w| mm(&loss(r, D, y, *lat, &c.starts, 0, *w)))
                        .collect();
                    line.push_str(&format!(" {} |", cells.join(" ; ")));
                }
                println!("{line}");
            }
            println!();
        }

        println!(
            "### Yalniz kapi kaybi, unlu -20 dBFS atak 5 ms, blok ici konuma gore (ortanca, 5 ms ; 10 ms)\n"
        );
        println!("| degisken | ofset 0 | ofset 120 | ofset 240 | ofset 360 |");
        println!("|---|---|---|---|---|");
        for ((name, _), row) in vs.iter().zip(&outs) {
            let (c, (y, lat, _)) = (&cs[0], &row[0]);
            let mut line = format!("| {name} |");
            for (k, _) in OFFSETS.iter().enumerate() {
                let st: Vec<usize> = c
                    .starts
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % OFFSETS.len() == k)
                    .map(|(_, s)| *s)
                    .collect();
                let a = med_max(&loss(&c.vh, D, y, *lat, &st, 0, 240)).0;
                let b = med_max(&loss(&c.vh, D, y, *lat, &st, 0, 480)).0;
                line.push_str(&format!(" {a:.1} ; {b:.1} |"));
            }
            println!("{line}");
        }

        println!("\n### Unsuz baslangic kaybi (yalniz kapi | Hafif'e gore)\n");
        println!(
            "| degisken | surtunmeli tamami 60 ms | surtunmeli ilk 10 ms | patlamali patlama 3 ms | \
             patlamali patlama+soluk 28 ms |"
        );
        println!("|---|---|---|---|---|");
        for ((name, _), row) in vs.iter().zip(&outs) {
            let mut line = format!("| {name} |");
            for (c, (y, lat, _)) in cs.iter().zip(row) {
                let wins: &[usize] = match c.kind {
                    WordStart::Fricative => &[2_880, 480],
                    WordStart::Plosive => &[144, 1_344],
                    _ => continue,
                };
                for w in wins {
                    line.push_str(&format!(
                        " {} \\| {} |",
                        mm(&loss(&c.vh, D, y, *lat, &c.starts, 0, *w)),
                        mm(&loss(&c.hafif, D, y, *lat, &c.starts, 0, *w))
                    ));
                }
            }
            println!("{line}");
        }

        // Tık, ara düzeyi, gecikme, süre.
        let (cx3, cp3, cs3) = click_scene(n, seed, 0.3);
        let (cx05, cp05, _) = click_scene(n, seed, 0.05);
        let h3 = ns(SonoraNsLevel::Moderate, &cx3);
        let h05 = ns(SonoraNsLevel::Moderate, &cx05);
        let sp = speech_like(n, seed, -23.0);
        let sx = add(&sp.x, &white(n, seed + 40, -45.0));
        let hs = ns(SonoraNsLevel::Moderate, &sx);
        let hafif_settled = settled(&hs, &sp.active, D);
        let win = CLICK_LEN + 576;
        let click = |r: &[f32], y: &[f32], yl: usize, at: &[usize]| -> Vec<f32> {
            at.iter()
                .map(|c| win_db(r, c + D, win) - win_db(y, c + yl, win))
                .collect()
        };
        println!("\n### Tik, ara duzeyi, gecikme, sure (Hafif'e gore; tik: ortanca/en az)\n");
        println!(
            "| degisken | aradaki tik 0.3 azalma dB | aradaki tik 0.05 azalma dB | konusma ici tik \
             0.3 azalma dB (ortanca/en cok) | sizan tik (<10 dB) 0.3 / 0.05 | kacan sozcuk basi \
             (unluler, 10 ms yalniz kapi > 6 dB) | yalniz gurultu: kapi tabandan yukarida blok % \
             (pembe -50 / beyaz -45 / pembe -40 / pembe -35) | yerlesik ara dBFS (Hafif {hafif_settled:.1}) | ek \
             gecikme ornek | blok suresi p50/p99 us |"
        );
        println!("|---|---|---|---|---|---|---|---|---|---|");
        let noise_only = [
            pink(n, seed + 50, -50.0),
            white(n, seed + 51, -45.0),
            pink(n, seed + 52, -40.0),
            pink(n, seed + 53, -35.0),
        ];
        for ((name, p), row) in vs.iter().zip(&outs) {
            let run = |x: &[f32]| {
                let mut s = StrongNs::with_params(*p);
                let l = s.latency_samples() as usize;
                (run_proc(&mut s, x).0, l)
            };
            let (y3, l) = run(&cx3);
            let (y05, _) = run(&cx05);
            let (ys, _) = run(&sx);
            let min_med = |v: &[f32]| {
                let mut s = v.to_vec();
                s.sort_by(f32::total_cmp);
                format!(
                    "{:.1}/{:.1}",
                    s.get(s.len() / 2).copied().unwrap_or(f32::NAN),
                    s.first().copied().unwrap_or(f32::NAN)
                )
            };
            let t: Vec<f64> = row[0].2.iter().skip(200).copied().collect();
            let leaks = |v: Vec<f32>| {
                let k = v.iter().filter(|d| **d < 10.0).count();
                format!("{k}/{}", v.len())
            };
            let (mut missed, mut total) = (0usize, 0usize);
            for (c, (y, lat, _)) in cs.iter().zip(row) {
                if matches!(c.kind, WordStart::Vowel { .. }) {
                    let v = loss(&c.vh, D, y, *lat, &c.starts, 0, 480);
                    missed += v.iter().filter(|d| **d > 6.0).count();
                    total += v.len();
                }
            }
            let open_pct: Vec<String> = noise_only
                .iter()
                .map(|x| {
                    let mut s = StrongNs::with_params(*p);
                    let floor = s.expander().floor();
                    let mut y = [0.0f32; BLOCK_10MS];
                    let (mut up, mut cnt) = (0usize, 0usize);
                    for (k, b) in x.as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
                        let _ = s.process(b, &mut y);
                        if k >= WARM / BLOCK_10MS {
                            cnt += 1;
                            up += usize::from(s.expander().gain() > floor * 1.01);
                        }
                    }
                    format!("{:.1}", 100.0 * up as f32 / cnt.max(1) as f32)
                })
                .collect();
            println!(
                "| {name} | {} | {} | {} | {} / {} | {missed}/{total} | {} | {:.1} | {} | \
                 {:.0}/{:.0} |",
                min_med(&click(&h3, &y3, l, &cp3)),
                min_med(&click(&h05, &y05, l, &cp05)),
                mm(&click(&h3, &y3, l, &cs3)),
                leaks(click(&h3, &y3, l, &cp3)),
                leaks(click(&h05, &y05, l, &cp05)),
                open_pct.join(" / "),
                settled(&ys, &sp.active, l),
                l - D,
                percentile(&t, 50.0),
                percentile(&t, 99.0)
            );
        }

        // D: Hafif↔Güçlü geçişi farklı gecikmeli iki yol arasında (960 örnek doğrusal karışım).
        println!(
            "\n### D: Hafif <-> Guclu gecisi gecikmeleri farkli iki yol arasinda (960 ornek \
             karisim)\n"
        );
        println!(
            "Konusma benzeri -23 dBFS + pembe -50; her 2 s'de bir gecis (yalniz konusma \
             icinde). Deger: karisimin orta 480 orneginin enerjisi - iki yolun o penceredeki \
             ortalama enerjisi farki (dB; 0 = renklenme yok, pozitif = tarak suzgeci sonumu), \
             ortanca/en kotu.\n"
        );
        println!("| Guclu yolu | gecis basina olcum | sonum dB |");
        println!("|---|---|---|");
        let sp2 = speech_like(n, seed + 1, -23.0);
        let x2 = add(&sp2.x, &pink(n, seed + 41, -50.0));
        let h2 = ns(SonoraNsLevel::Moderate, &x2);
        for (name, extra) in [
            ("A (+0)", 0u32),
            ("D +240", 240),
            ("D/G +480 (URUN gecikmesi)", 480),
        ] {
            let mut s = StrongNs::with_params(StrongParams {
                extra_delay: extra,
                ..StrongParams::MERGED
            });
            let (g, _) = run_proc(&mut s, &x2);
            let mut dips = Vec::new();
            let mut at = WARM;
            while at + 960 < n {
                // Yalnız konuşma içinde (karışım penceresi tamamen etkin).
                let a0 = at.saturating_sub(D + extra as usize);
                if sp2
                    .active
                    .get(a0..a0 + 960 + extra as usize)
                    .is_some_and(|w| w.iter().all(|v| *v))
                {
                    let mid = at + 240;
                    let mut e = 0.0f64;
                    for i in mid..mid + 480 {
                        let a = (i - at) as f32 / 960.0;
                        let v = (1.0 - a) * h2[i] + a * g[i];
                        e += f64::from(v) * f64::from(v);
                    }
                    let mix = (10.0 * (e / 480.0).max(1e-20).log10()) as f32;
                    let r = 0.5 * (win_db(&h2, mid, 480) + win_db(&g, mid, 480));
                    dips.push(r - mix);
                    at += 2 * SR;
                } else {
                    at += 480;
                }
            }
            println!("| {name} | {} | {} |", dips.len(), mm(&dips));
        }

        // VAD sıfırlama süresi: yüksek durağan gürültüde VAD'ın "konuşma"ya kilitlenmesi.
        println!(
            "\n### VAD sifirlama suresi (urun motoru; yalniz gurultu, {} s): kapi tabandan \
             yukarida blok % / ilk acilis s\n",
            n / SR
        );
        println!(
            "| VAD sifirlama | pembe -50 | beyaz -45 | pembe -40 | pembe -35 | kacan sozcuk basi \
             (unluler, 10 ms > 6 dB) | aradaki tik 0.3 azalma ortanca dB |"
        );
        println!("|---|---|---|---|---|---|---|");
        for period in [1_500i32, 10_000, sv_dsp::strong::VAD_RESET_PERIOD_MS] {
            let cells: Vec<String> = noise_only
                .iter()
                .map(|x| {
                    let mut s = StrongNs::with_vad_reset_period(period);
                    let floor = s.expander().floor();
                    let mut y = [0.0f32; BLOCK_10MS];
                    let (mut up, mut cnt, mut first) = (0usize, 0usize, None);
                    for (k, b) in x.as_chunks::<BLOCK_10MS>().0.iter().enumerate() {
                        let _ = s.process(b, &mut y);
                        if k >= WARM / BLOCK_10MS {
                            cnt += 1;
                            let open = s.expander().gain() > floor * 1.01;
                            up += usize::from(open);
                            if open && first.is_none() {
                                first = Some(k as f32 * BLOCK_10MS as f32 / SR as f32);
                            }
                        }
                    }
                    let f = first.map_or("-".to_string(), |t| format!("{t:.1}"));
                    format!("{:.1} / {f}", 100.0 * up as f32 / cnt.max(1) as f32)
                })
                .collect();
            let (mut missed, mut total) = (0usize, 0usize);
            for c in cs
                .iter()
                .filter(|c| matches!(c.kind, WordStart::Vowel { .. }))
            {
                let mut s = StrongNs::with_vad_reset_period(period);
                let lat = s.latency_samples() as usize;
                let (y, _) = run_proc(&mut s, &c.x);
                let v = loss(&c.vh, D, &y, lat, &c.starts, 0, 480);
                missed += v.iter().filter(|d| **d > 6.0).count();
                total += v.len();
            }
            let mut s = StrongNs::with_vad_reset_period(period);
            let l = s.latency_samples() as usize;
            let (y3, _) = run_proc(&mut s, &cx3);
            let (md, _) = med_max(&click(&h3, &y3, l, &cp3));
            println!(
                "| {period} ms | {} | {missed}/{total} | {md:.1} |",
                cells.join(" | ")
            );
        }
    }
}

/// `Güçlü` geçici açma adayları (T008-B1 düzeltme turu 2, inceleme 2 T008B-Y3/O2): sessiz
/// odada (pembe gürültü −50/−60/−70 dBFS) konuşma dışı olaylar ve sözcük başları, aday başına;
/// seçim kuralı tablosu ve kazanan.
///
/// Ölçülen: çıplak motorlar (`BlockProcessor`), sentetik sinyal (konuşma ve gerçek klavye
/// DEĞİL). Olay azalması = `Hafif` (sonora NS Moderate) penceresi − aday penceresi (dB;
/// pozitif = aday daha sessiz), pencere = olayın başından sonuna + 5 ms, her çıkış kendi
/// gecikmesiyle hizalı. Sözcük başı kaybı = kapısız NS VeryHigh − aday ("yalnız kapı").
mod strong_round2 {
    use sv_core::audio::BLOCK_10MS;
    use sv_dsp::chain::BlockProcessor;
    use sv_dsp::sonora_stage::{SONORA_NS_LATENCY, SonoraNs, SonoraNsLevel};
    use sv_dsp::strong::{Provisional, StrongNs, StrongParams, SustainRule};

    use super::synth::{
        Event, WordStart, add, event_scene, pink, random_offsets, win_db, word_starts,
    };

    const D: usize = SONORA_NS_LATENCY as usize;
    /// Olay sayısı (her tür, her taban).
    pub const EVENTS: usize = 64;
    /// Gürültü tabanları (pembe, dBFS RMS).
    pub const FLOORS: [f32; 3] = [-50.0, -60.0, -70.0];

    /// +480 örnek ileri bakış + 4 alt bloklu geçici açma, verilen kural ve ara kazançla.
    pub fn lookahead(gain_db: f32, rule: SustainRule) -> StrongParams {
        StrongParams {
            floor_db: -24.0,
            provisional: Some(Provisional {
                gain_db,
                confirm_ms: 50,
                rise_db: 12.0,
                sustain: 4,
                rule,
            }),
            extra_delay: 480,
        }
    }

    /// Adaylar (ad, ayar). İlk üçü karşılaştırma: A (gecikmesiz), D (salt ileri bakış), tur 1.
    pub fn candidates() -> Vec<(String, StrongParams)> {
        let anch = |drop_db, restarts, mask_db| SustainRule::Anchored {
            drop_db,
            restarts,
            mask_db,
        };
        let mut v = vec![
            ("A gecikmesiz (birlesen)".to_string(), StrongParams::MERGED),
            (
                "D +480, gecici yok".to_string(),
                StrongParams {
                    provisional: None,
                    ..StrongParams::LOOKAHEAD_480
                },
            ),
            (
                "G1 tur 1 (sinirsiz yeniden baslatma, 0 dB)".to_string(),
                StrongParams::LOOKAHEAD_480,
            ),
        ];
        for g in [-6.0f32, -10.0, -12.0] {
            v.push((
                format!("G1 kurali, ara {g} dB"),
                lookahead(g, SustainRule::PeakRestart),
            ));
        }
        for (restarts, mask, gains) in [
            (0u32, 0.0f32, &[0.0f32, -6.0, -10.0, -12.0][..]),
            (1, 0.0, &[-6.0, -10.0, -12.0][..]),
            (1, 25.0, &[0.0, -6.0, -10.0, -12.0][..]),
            (1, 20.0, &[-6.0][..]),
            (1, 30.0, &[-6.0][..]),
            (2, 25.0, &[-6.0][..]),
        ] {
            for g in gains {
                let p = lookahead(*g, anch(10.0, restarts, mask));
                v.push((
                    format!(
                        "N dusus 10, {restarts} yeniden baslatma, maske {mask}, ara {g} dB{}",
                        if p == StrongParams::SHIPPED {
                            " (URUN)"
                        } else {
                            ""
                        }
                    ),
                    p,
                ));
            }
        }
        if !v.iter().any(|(_, p)| *p == StrongParams::SHIPPED) {
            v.push(("URUN (SHIPPED)".to_string(), StrongParams::SHIPPED));
        }
        v
    }

    fn run(p: &mut dyn BlockProcessor, x: &[f32]) -> Vec<f32> {
        let mut y = vec![0.0f32; x.len()];
        for (i, o) in x.chunks(BLOCK_10MS).zip(y.chunks_mut(BLOCK_10MS)) {
            if i.len() == BLOCK_10MS {
                let _ = p.process(i, o);
            }
        }
        y
    }

    fn strong(p: StrongParams, x: &[f32]) -> (Vec<f32>, usize) {
        let mut s = StrongNs::with_params(p);
        let l = s.latency_samples() as usize;
        (run(&mut s, x), l)
    }

    fn sorted(v: &[f32]) -> Vec<f32> {
        let mut s = v.to_vec();
        s.sort_by(f32::total_cmp);
        s
    }

    fn med(v: &[f32]) -> f32 {
        sorted(v).get(v.len() / 2).copied().unwrap_or(f32::NAN)
    }

    /// Olay sahnesi: girdi, olaylar, Hafif çıkışı.
    struct Scene {
        floor: f32,
        x: Vec<f32>,
        ev: Vec<(usize, usize)>,
        hafif: Vec<f32>,
    }

    /// Olay başına azalma (dB).
    fn attenuation(sc: &Scene, y: &[f32], yl: usize) -> Vec<f32> {
        sc.ev
            .iter()
            .map(|(a, e)| {
                let len = e - a + 240;
                win_db(&sc.hafif, a + D, len) - win_db(y, a + yl, len)
            })
            .collect()
    }

    /// Bir sözcük başı durumu.
    struct Case {
        name: String,
        floor: f32,
        kind: WordStart,
        db: f32,
        x: Vec<f32>,
        starts: Vec<usize>,
        vh: Vec<f32>,
        hafif: Vec<f32>,
    }

    fn cases(seed: u64) -> Vec<Case> {
        let n = 40 * 48_000;
        let offs = random_offsets(48, seed + 77);
        let mut specs: Vec<(String, WordStart, f32, f32)> = Vec::new();
        for db in [-20.0f32, -35.0, -45.0] {
            for (a, an) in [(48usize, 1), (240, 5), (960, 20), (2_400, 50)] {
                specs.push((
                    format!("unlu {db} atak {an} ms"),
                    WordStart::Vowel { attack: a },
                    db,
                    -50.0,
                ));
            }
        }
        for floor in [-50.0f32, -60.0, -70.0] {
            for db in [-20.0f32, -35.0] {
                specs.push((format!("surtunmeli {db}"), WordStart::Fricative, db, floor));
                specs.push((format!("patlamali {db}"), WordStart::Plosive, db, floor));
            }
        }
        specs.push(("soluklu h -20".into(), WordStart::Breathy, -20.0, -50.0));
        for g in [3usize, 30, 100] {
            specs.push((
                format!("sozcukten {g} ms once tik, unlu -20"),
                WordStart::ClickBefore { gap: g * 48 },
                -20.0,
                -50.0,
            ));
        }
        specs
            .into_iter()
            .enumerate()
            .map(|(k, (name, kind, db, floor))| {
                let (s, starts) = word_starts(n, seed + 100 + k as u64, db, kind, &offs);
                let x = add(&s, &pink(n, seed + 200 + k as u64, floor));
                let vh = run(&mut SonoraNs::new(SonoraNsLevel::VeryHigh), &x);
                let hafif = run(&mut SonoraNs::new(SonoraNsLevel::Moderate), &x);
                Case {
                    name,
                    floor,
                    kind,
                    db,
                    x,
                    starts,
                    vh,
                    hafif,
                }
            })
            .collect()
    }

    /// Ölçüm pencereleri (atla, uzunluk, ad) bir sözcük başı türü için.
    fn windows(kind: WordStart) -> Vec<(usize, usize, &'static str)> {
        match kind {
            WordStart::Vowel { .. } => vec![(0, 240, "5"), (0, 480, "10"), (0, 1_440, "30")],
            WordStart::Fricative => vec![(0, 480, "ilk 10"), (0, 2_880, "60")],
            WordStart::Plosive => vec![(0, 144, "patlama 3"), (0, 1_344, "28")],
            WordStart::Breathy => vec![
                (0, 480, "ilk 10"),
                (0, 3_840, "h 80"),
                (3_840, 480, "unlu 10"),
            ],
            WordStart::ClickBefore { gap } => vec![(gap, 480, "unlu 10"), (gap, 1_440, "unlu 30")],
        }
    }

    fn loss(c: &Case, r: &[f32], y: &[f32], yl: usize, skip: usize, w: usize) -> Vec<f32> {
        c.starts
            .iter()
            .map(|s| win_db(r, s + D + skip, w) - win_db(y, s + yl + skip, w))
            .collect()
    }

    /// Aday başına sonuçlar.
    struct Res {
        /// [taban][olay] azalmalar.
        att: Vec<Vec<Vec<f32>>>,
        /// [durum][pencere] (yalnız kapı, Hafif'e göre) kayıpları.
        loss: Vec<Vec<(Vec<f32>, Vec<f32>)>>,
    }

    fn evaluate(p: StrongParams, scenes: &[Scene], cs: &[Case]) -> Res {
        let mut att = vec![Vec::new(); FLOORS.len()];
        for sc in scenes {
            let (y, l) = strong(p, &sc.x);
            let fi = FLOORS.iter().position(|f| *f == sc.floor).unwrap_or(0);
            att[fi].push(attenuation(sc, &y, l));
        }
        let loss = cs
            .iter()
            .map(|c| {
                let (y, l) = strong(p, &c.x);
                windows(c.kind)
                    .into_iter()
                    .map(|(skip, w, _)| {
                        (
                            loss(c, &c.vh, &y, l, skip, w),
                            loss(c, &c.hafif, &y, l, skip, w),
                        )
                    })
                    .collect()
            })
            .collect();
        Res { att, loss }
    }

    /// Seçim kuralının tık ölçütü bir tabanda: (≥ 12 dB oranı %, en az dB).
    fn click_rule(r: &Res, fi: usize, keep: &dyn Fn(usize, usize) -> bool) -> (f32, f32) {
        let all: Vec<f32> = Event::all()
            .iter()
            .enumerate()
            .zip(&r.att[fi])
            .filter(|((_, e), _)| e.is_click())
            .flat_map(|((ei, _), v)| {
                v.iter()
                    .enumerate()
                    .filter(move |(k, _)| keep(ei, *k))
                    .map(|(_, a)| *a)
            })
            .collect();
        let ok = all.iter().filter(|a| **a >= 12.0).count();
        (
            100.0 * ok as f32 / all.len().max(1) as f32,
            sorted(&all).first().copied().unwrap_or(f32::NAN),
        )
    }

    /// Ötümsüz başlangıç kaybı (seçim ölçütü): −20 dBFS sürtünmeli (60 ms) ve patlamalı
    /// (28 ms), taban −50, yalnız kapı, ortancaların ortalaması; ve iki ortanca ayrı.
    fn unvoiced(r: &Res, cs: &[Case], floor: f32, db: f32) -> (f32, f32, f32) {
        let pick = |k: WordStart| {
            cs.iter()
                .position(|c| c.kind == k && c.db == db && c.floor == floor)
                .and_then(|i| r.loss[i].get(1))
                .map_or(f32::NAN, |(g, _)| med(g))
        };
        let f = pick(WordStart::Fricative);
        let p = pick(WordStart::Plosive);
        (0.5 * (f + p), f, p)
    }

    /// Raporu basar.
    pub fn report(seed: u64) {
        println!("\n## Guclu gecici acma adaylari (T008-B1 duzeltme 2)\n");
        println!(
            "Ciplak motorlar, SENTETIK sinyal (konusma ve gercek klavye DEGIL), tohum {seed}. \
             Olaylar: tur basina {EVENTS} olay, pembe gurultu tabaninda, blok ve alt blok icinde \
             rastgele konumda; tik/cinlama tepe -34..-10 dBFS, patlama RMS -40..-20 dBFS \
             (rastgele). Azalma = Hafif - aday (dB, olay penceresi). Sozcuk baslari: 40 s, \
             blok icinde rastgele konum; kayip = kapisiz NS VeryHigh - aday (yalniz kapi).\n"
        );
        let mut scenes = Vec::new();
        for (fi, floor) in FLOORS.iter().enumerate() {
            for (ei, kind) in Event::all().into_iter().enumerate() {
                let (x, ev) =
                    event_scene(EVENTS, seed + 1_000 + (fi * 100 + ei) as u64, *floor, kind);
                let hafif = run(&mut SonoraNs::new(SonoraNsLevel::Moderate), &x);
                scenes.push(Scene {
                    floor: *floor,
                    x,
                    ev,
                    hafif,
                });
            }
        }
        let cs = cases(seed);
        let cands = candidates();
        let res: Vec<Res> = std::thread::scope(|sc| {
            let hs: Vec<_> = cands
                .iter()
                .map(|(_, p)| {
                    let (scenes, cs) = (&scenes, &cs);
                    sc.spawn(move || evaluate(*p, scenes, cs))
                })
                .collect();
            hs.into_iter()
                .map(|h| h.join().unwrap_or_else(|_| std::process::exit(3)))
                .collect()
        });

        // Seçim tablosu.
        println!("### Secim kurali\n");
        println!(
            "Tik olcutu: her tabanda tek + cift tiklarin (15/30/60 ms) >= %95'i Hafif'ten >= 12 dB \
             kisik ve hicbiri < 8 dB. Gecenler icinde otumsuz baslangic kaybi (-20 dBFS \
             surtunmeli 60 ms + patlamali 28 ms, taban -50, yalniz kapi, ortancalarin \
             ortalamasi, 0.1 dB'e yuvarli) en az olan kazanir; esitlikte tikta en az azalmasi \
             buyuk olan. Tik olcutu secimde VAD olaylari haric uygulanir (asagida); hicbiri gecmezse D. Secime yalniz +480 ve ARA kazancli (< 0 dB) \
             adaylar girer (karar b); A, D ve 0 dB adaylar karsilastirma icindir.\n"
        );
        // Konuşma algılayıcının (VAD) kendisinin konuşma sandığı tıklar: geçici açmasız D'de
        // de < 12 dB. Bunlar geçici açmadan bağımsızdır (A'da da görülür); kural iki biçimde
        // uygulanır: tüm olaylar, ve bu olaylar hariç (geçici açmanın kendi etkisi).
        let di = cands
            .iter()
            .position(|(_, p)| p.provisional.is_none() && p.extra_delay == 480)
            .unwrap_or(0);
        let vad_hit = |fi: usize, ei: usize, k: usize| {
            res[di].att[fi]
                .get(ei)
                .and_then(|v| v.get(k))
                .is_some_and(|a| *a < 12.0)
        };
        let vad_counts: Vec<usize> = (0..FLOORS.len())
            .map(|fi| {
                Event::all()
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.is_click())
                    .map(|(ei, _)| (0..EVENTS).filter(|k| vad_hit(fi, ei, *k)).count())
                    .sum()
            })
            .collect();
        println!(
            "VAD'in kendisinin konusma sandigi tik olaylari (D'de de < 12 dB), taban -50/-60/-70: \
             {:?} / {} tik olayi her tabanda.\n",
            vad_counts,
            4 * EVENTS
        );
        println!(
            "| aday | -50: >=12 dB % / en az | -60 | -70 | VAD olaylari haric -50 | -60 | -70 | tik olcutu (tum / VAD haric) | otumsuz kayip (sur./pat.) -50 | -60 | -70 |"
        );
        println!("|---|---|---|---|---|---|---|---|---|---|---|");
        // (aday, ötümsüz kayıp 0.1 dB'e yuvarlı, en az tık azalması): eşitlikte tıkta daha
        // sağlam olan (en az azalması büyük) kazanır.
        let mut winner: Option<(usize, f32, f32)> = None;
        for (ci, ((name, _), r)) in cands.iter().zip(&res).enumerate() {
            let rules: Vec<(f32, f32)> = (0..FLOORS.len())
                .map(|fi| click_rule(r, fi, &|_, _| true))
                .collect();
            let own: Vec<(f32, f32)> = (0..FLOORS.len())
                .map(|fi| click_rule(r, fi, &|ei, k| !vad_hit(fi, ei, k)))
                .collect();
            let ok = |v: &[(f32, f32)]| v.iter().all(|(pct, mn)| *pct >= 95.0 && *mn >= 8.0);
            let pass_all = ok(&rules);
            // Seçimde geçici açmanın kendi etkisi sayılır (VAD olayları hariç); "tum" sütunu
            // da gösterilir.
            let pass = ok(&own);
            let uv: Vec<(f32, f32, f32)> =
                FLOORS.iter().map(|f| unvoiced(r, &cs, *f, -20.0)).collect();
            let p = cands[ci].1;
            // Seçime giren: +480 ileri bakış + ARA kazançlı geçici açma (karar b); A, D ve
            // 0 dB adaylar yalnız karşılaştırma.
            let eligible = p.extra_delay == 480 && p.provisional.is_some_and(|v| v.gain_db < 0.0);
            let uvr = (uv[0].0 * 10.0).round() / 10.0;
            let worst = own.iter().map(|r| r.1).fold(f32::INFINITY, f32::min);
            if pass && eligible && winner.is_none_or(|(_, b, w)| uvr < b || (uvr == b && worst > w))
            {
                winner = Some((ci, uvr, worst));
            }
            let cells: Vec<String> = rules
                .iter()
                .chain(&own)
                .map(|(p, m)| format!("{p:.0} / {m:.1}"))
                .collect();
            let uvc: Vec<String> = uv
                .iter()
                .map(|(m, f, p)| format!("{m:.1} ({f:.1}/{p:.1})"))
                .collect();
            println!(
                "| {name} | {} | {} / {}{} | {} |",
                cells.join(" | "),
                if pass_all { "gecer" } else { "kalir" },
                if pass { "GECER" } else { "KALIR" },
                if eligible { "" } else { " (secime girmez)" },
                uvc.join(" | ")
            );
        }
        match winner {
            Some((ci, _, _)) => println!("\nKazanan (kurala gore): **{}**\n", cands[ci].0),
            None => println!("\nKazanan: hicbiri tik olcutunu gecmedi -> D (gecici acma yok)\n"),
        }

        // Olay tabloları, taban başına.
        for (fi, floor) in FLOORS.iter().enumerate() {
            println!(
                "### Olaylar, pembe {floor} dBFS: Hafif'e gore azalma ortanca / en az dB ; < 12 dB sayisi ; < 20 dB sayisi (/{EVENTS})\n"
            );
            let mut hdr = String::from("| aday |");
            let mut sep = String::from("|---|");
            for e in Event::all() {
                hdr.push_str(&format!(" {} |", e.name()));
                sep.push_str("---|");
            }
            println!("{hdr}\n{sep}");
            for ((name, _), r) in cands.iter().zip(&res) {
                let mut line = format!("| {name} |");
                for v in &r.att[fi] {
                    let s = sorted(v);
                    line.push_str(&format!(
                        " {:.1} / {:.1} ; {} ; {} |",
                        med(v),
                        s.first().copied().unwrap_or(f32::NAN),
                        v.iter().filter(|a| **a < 12.0).count(),
                        v.iter().filter(|a| **a < 20.0).count()
                    ));
                }
                println!("{line}");
            }
            println!();
        }

        // Sözcük başları.
        println!("### Sozcuk baslari: yalniz kapi kaybi ortanca / en kotu dB (taban sutunda)\n");
        let mut hdr = String::from("| aday |");
        let mut sep = String::from("|---|");
        for c in &cs {
            for (_, _, wn) in windows(c.kind) {
                hdr.push_str(&format!(" {} [{}] {wn} ms |", c.name, c.floor));
                sep.push_str("---|");
            }
        }
        println!("{hdr}\n{sep}");
        for ((name, _), r) in cands.iter().zip(&res) {
            let mut line = format!("| {name} |");
            for per in &r.loss {
                for (g, _) in per {
                    let s = sorted(g);
                    line.push_str(&format!(
                        " {:.1} / {:.1} |",
                        med(g),
                        s.last().copied().unwrap_or(f32::NAN)
                    ));
                }
            }
            println!("{line}");
        }
        println!("\n### Sozcuk baslari: Hafif'e gore kayip ortanca dB\n");
        println!("{hdr}\n{sep}");
        for ((name, _), r) in cands.iter().zip(&res) {
            let mut line = format!("| {name} |");
            for per in &r.loss {
                for (_, h) in per {
                    line.push_str(&format!(" {:.1} |", med(h)));
                }
            }
            println!("{line}");
        }
        println!();
    }
}
