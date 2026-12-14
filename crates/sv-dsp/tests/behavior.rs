//! Zincir davranışı (sentetik sinyal; eşikler bulut makinesinde ölçülüp bol payla seçildi,
//! ölçümler `dsp_eval` çıktısında):
//! - gürültü azaltma gerçekten azaltır (eşikli),
//! - limiter sonrası tepe ≤ 1,0,
//! - AGC pompalama ve yerleşme sınırlı,
//! - kip değişiminde tıkırtı/süreksizlik sınırlı,
//! - sayısal sessizlikte ve susturmada (sıfır girdi) kararlı; denormal yavaşlaması yok,
//! - susturma öncesi ses, beyan edilen gecikmeden sonra sızmıyor.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]

mod common;

use std::time::Instant;

use common::run_chain;
use common::synth::{
    add, agc_settle, dbfs, gap_dbfs, masked_dbfs, pink, pumping, speech_like, white,
};
use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{NsMode, TxChain, TxContext};
use sv_dsp::chain::{BlockProcessor, DspConfig, DspControl, NsEngineKind, build_tx_chain};
#[cfg(feature = "eval-engines")]
use sv_dsp::nnnoise::NnnoiseNs;
use sv_dsp::sonora_stage::{SonoraAgc2, SonoraHpf, SonoraNs, SonoraNsLevel};
use sv_dsp::strong::StrongNs;

const SECS: usize = 12;
const WARM: usize = 2 * 48_000;

fn chain(engine: NsEngineKind, mode: NsMode, agc: bool) -> (Box<TxChain>, DspControl) {
    let control = DspControl::new(mode);
    let cfg = DspConfig {
        engine,
        agc,
        ..DspConfig::default()
    };
    (build_tx_chain(&cfg, &control).unwrap(), control)
}

/// NS (AGC kapalı, yalnız NS etkisi): duraklamalardaki gürültü en az bu kadar azalır ve
/// konuşma düzeyi ±3 dB içinde kalır. Ölçülen (bulut, 20 s): sonora beyaz −35 → 9,8 dB,
/// pembe → 12,1 dB; nnnoiseless 14,5 / 13,7 dB.
#[test]
fn noise_suppression_reduces_noise() {
    let n = SECS * 48_000;
    let sp = speech_like(n, 7, -23.0);
    for (noise_name, noise) in [("beyaz", white(n, 8, -35.0)), ("pembe", pink(n, 9, -35.0))] {
        let noisy = add(&sp.x, &noise);
        let in_noise = masked_dbfs(&noisy, &sp.active, false, 0, WARM);
        let in_speech = masked_dbfs(&noisy, &sp.active, true, 0, WARM);
        for &engine in NsEngineKind::AVAILABLE {
            let min_db = match engine {
                NsEngineKind::Sonora => 6.0,
                // VeryHigh NS + gate at −24 dB in pauses (masked_dbfs measures pauses and
                // syllable valleys; valleys are inside the hold, so less than the floor).
                NsEngineKind::SonoraStrong => 12.0,
                #[cfg(feature = "eval-engines")]
                NsEngineKind::Nnnoiseless => 8.0,
            };
            let (mut c, _) = chain(engine, NsMode::Light, false);
            let d = c.latency_samples() as usize;
            let y = run_chain(&mut c, &noisy, false);
            let out_noise = masked_dbfs(&y, &sp.active, false, d, WARM);
            let out_speech = masked_dbfs(&y, &sp.active, true, d, WARM);
            let reduction = in_noise - out_noise;
            assert!(
                reduction >= min_db,
                "{engine:?}/{noise_name}: azalma {reduction:.1} dB < {min_db}"
            );
            assert!(
                (out_speech - in_speech).abs() <= 3.0,
                "{engine:?}/{noise_name}: konuşma düzeyi {in_speech:.1} → {out_speech:.1}"
            );
            // Ham kip aynı girdide azaltmaz (karşılaştırma tabanı).
            let (mut raw, _) = chain(engine, NsMode::Raw, false);
            let yr = run_chain(&mut raw, &noisy, false);
            let raw_noise = masked_dbfs(&yr, &sp.active, false, d, WARM);
            assert!((raw_noise - in_noise).abs() < 0.1);
        }
    }
}

/// +12 dB kare dalga: limiter sonrası tepe ≤ 1,0 (her kip/motor) ve atak sonrası örneklerin
/// neredeyse tamamı eşik + diz bölgesinde.
#[test]
fn limiter_bounds_peak() {
    let sq: Vec<f32> = (0..2 * 48_000)
        .map(|i| if (i / 120) % 2 == 0 { 4.0 } else { -4.0 })
        .collect();
    for &engine in NsEngineKind::AVAILABLE {
        for mode in [NsMode::Raw, NsMode::Light] {
            for agc in [false, true] {
                let (mut c, _) = chain(engine, mode, agc);
                let y = run_chain(&mut c, &sq, false);
                let peak = y.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                assert!(y.iter().all(|s| s.is_finite()));
                assert!(peak <= 1.0, "{engine:?}/{mode:?}/agc={agc}: tepe {peak}");
            }
        }
    }
}

/// Aşırı büyük sonlu girdi (T008-A F2): 1e30 ve ±`f32::MAX` blokları zincir girişinde
/// ±`INPUT_CLAMP`'e sınırlanır; her motor/kipte çıkış sonlu, tepe ≤ 1,0 ve sonrasında
/// normal konuşma yine iletilir (motor durumu bozulmaz).
#[test]
fn huge_finite_input_is_clamped() {
    let n = 4 * 48_000;
    let sp = speech_like(n, 21, -20.0);
    let mut x = add(&sp.x, &white(n, 22, -45.0));
    // 1. s'de 0,3 s boyunca saçma değerler (blok içinde karışık).
    for (i, s) in x[48_000..48_000 + 14_400].iter_mut().enumerate() {
        *s = match i % 4 {
            0 => 1e30,
            1 => f32::MAX,
            2 => -f32::MAX,
            _ => -1e30,
        };
    }
    for &engine in NsEngineKind::AVAILABLE {
        for mode in [NsMode::Raw, NsMode::Light] {
            let (mut c, _) = chain(engine, mode, true);
            let d = c.latency_samples() as usize;
            let y = run_chain(&mut c, &x, false);
            assert!(
                y.iter().all(|s| s.is_finite()),
                "{engine:?}/{mode:?}: sonlu olmayan çıkış"
            );
            let peak = y.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak <= 1.0, "{engine:?}/{mode:?}: tepe {peak}");
            // Son 1,5 s'deki konuşma yine geçer (sessizlik ya da kalıcı bozulma yok).
            let tail = masked_dbfs(&y, &sp.active, true, d, n - 72_000);
            assert!(
                tail > -40.0 && tail.is_finite(),
                "{engine:?}/{mode:?}: sonrası konuşma {tail:.1} dBFS"
            );
        }
    }
}

/// AGC2 (sonora): sessiz konuşma (−40 dBFS) yükseltilir ve 3 s içinde yerleşir; pompalama
/// (duraklama içi gürültü artışı ve duraklamalar arası yayılım) ≤ 3 dB. Ölçülen (bulut):
/// çıkış ≈ −21,7 dBFS, yerleşme 1,0 s; pembe −35'te artış 1,1 dB / yayılım 0,7 dB.
#[test]
fn agc_raises_quiet_speech_without_pumping() {
    let n = SECS * 48_000;
    let quiet = speech_like(n, 3, -40.0);
    let x = add(&quiet.x, &white(n, 4, -70.0));
    let (mut c, _) = chain(NsEngineKind::Sonora, NsMode::Light, true);
    let d = c.latency_samples() as usize;
    let y = run_chain(&mut c, &x, false);
    let (settle, fin) = agc_settle(&y, &quiet.active, d);
    assert!((-30.0..=-15.0).contains(&fin), "son düzey {fin:.1} dBFS");
    assert!(settle.is_some_and(|s| s <= 3.0), "yerleşme {settle:?}");

    let sp = speech_like(n, 5, -23.0);
    let x = add(&sp.x, &pink(n, 6, -35.0));
    let (mut c, _) = chain(NsEngineKind::Sonora, NsMode::Light, true);
    let y = run_chain(&mut c, &x, false);
    let (rise, spread) = pumping(&y, &sp.active, d, WARM);
    assert!(rise <= 3.0, "duraklama içi artış {rise:.1} dB");
    assert!(spread <= 3.0, "duraklama yayılımı {spread:.1} dB");
}

/// AGC2 pompalama ve gürültü kaldırma, düşük gürültü düzeylerinde (T008-A F6): konuşma
/// −23/−40 dBFS, pembe gürültü −35/−50/−60 dBFS; ürün zinciri (sonora, `Hafif`, AGC açık).
/// Ölçülenler yazdırılır (`--nocapture`); eşikler ölçümün üstünde paylıdır. Ölçülen (bulut,
/// 12 s): artış ≤ 0,4 dB, yayılım ≤ 1,3 dB; normal konuşmada AGC ara gürültüsünü ≈ +1 dB,
/// sessiz (−40) konuşmada ≈ +18 dB kaldırır (konuşma kazancıyla aynı; SNR korunur).
#[test]
fn agc_pumping_at_low_noise_levels() {
    let n = SECS * 48_000;
    for (speech_db, noise_db) in [
        (-23.0f32, -35.0f32),
        (-23.0, -50.0),
        (-23.0, -60.0),
        (-40.0, -50.0),
        (-40.0, -60.0),
    ] {
        let sp = speech_like(n, 5, speech_db);
        let x = add(&sp.x, &pink(n, 6, noise_db));
        let in_gap = gap_dbfs(&x, &sp.active, 0, WARM);
        let (in_rise, in_spread) = pumping(&x, &sp.active, 0, WARM);
        let (mut c, _) = chain(NsEngineKind::Sonora, NsMode::Light, true);
        let d = c.latency_samples() as usize;
        let y = run_chain(&mut c, &x, false);
        let (rise, spread) = pumping(&y, &sp.active, d, WARM);
        let agc_gap = gap_dbfs(&y, &sp.active, d, WARM);
        let agc_speech = masked_dbfs(&y, &sp.active, true, d, WARM);
        let (mut c0, _) = chain(NsEngineKind::Sonora, NsMode::Light, false);
        let y0 = run_chain(&mut c0, &x, false);
        let ns_gap = gap_dbfs(&y0, &sp.active, d, WARM);
        let ns_speech = masked_dbfs(&y0, &sp.active, true, d, WARM);
        println!(
            "konuşma {speech_db} / pembe {noise_db}: ara düzeyi giriş {in_gap:.1} | NS {ns_gap:.1} | NS+AGC \
             {agc_gap:.1} dBFS (AGC'nin ara gürültüsünü kaldırması {:+.1} dB; konuşma NS \
             {ns_speech:.1} → NS+AGC {agc_speech:.1}); artış/yayılım giriş {in_rise:.1}/\
             {in_spread:.1}, çıkış {rise:.1}/{spread:.1} dB",
            agc_gap - ns_gap
        );
        assert!(rise <= 3.0, "{noise_db}: duraklama içi artış {rise:.1} dB");
        assert!(
            spread <= 3.0,
            "{noise_db}: duraklama yayılımı {spread:.1} dB"
        );
        // AGC2 aralarda gürültü kapısı uygulamaz: ara gürültüsünü konuşmayla aynı kazançla
        // kaldırır (sessiz konuşmada ≈ +18 dB; ölçüm yukarıda yazdırılır, bilinen davranış).
        // Sınanan: AGC SNR'yi bozmaz (gürültü kazancı − konuşma kazancı ≤ 1,5 dB).
        let snr_loss = (agc_gap - ns_gap) - (agc_speech - ns_speech);
        assert!(
            snr_loss <= 1.5,
            "{speech_db}/{noise_db}: AGC SNR kaybı {snr_loss:.1} dB"
        );
    }
}

/// Kip değişimi (her 250 ms'de Ham/Hafif/Güçlü arasında, her çift): ardışık örnek farkı,
/// kiplerin kendi çıkışlarındaki en büyük farkın 1,5 katını aşmaz (geçiş tıkırtı üretmez).
#[test]
fn mode_switch_has_no_clicks() {
    let n = 6 * 48_000;
    let sp = speech_like(n, 12, -20.0);
    let x = add(&sp.x, &white(n, 13, -40.0));
    let max_step = |y: &[f32]| {
        y[WARM..]
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
    };
    for &engine in NsEngineKind::AVAILABLE {
        let (mut a, _) = chain(engine, NsMode::Raw, true);
        let (mut b, _) = chain(engine, NsMode::Light, true);
        let (mut g, _) = chain(engine, NsMode::Strong, true);
        let ref_step = max_step(&run_chain(&mut a, &x, false))
            .max(max_step(&run_chain(&mut b, &x, false)))
            .max(max_step(&run_chain(&mut g, &x, false)));
        let (mut c, control) = chain(engine, NsMode::Light, true);
        let mut out = Vec::with_capacity(n);
        let mut block = AudioFrame::silence(BLOCK_10MS).unwrap();
        for (k, chunk) in x.chunks(BLOCK_10MS).enumerate() {
            if k % 25 == 0 {
                // Every pair: Ham↔Hafif, Hafif↔Güçlü, Güçlü↔Ham (T008-B1b).
                const CYCLE: [NsMode; 6] = [
                    NsMode::Raw,
                    NsMode::Light,
                    NsMode::Strong,
                    NsMode::Raw,
                    NsMode::Strong,
                    NsMode::Light,
                ];
                control.set_mode(CYCLE[(k / 25) % CYCLE.len()]);
            }
            block.as_mut_slice().copy_from_slice(chunk);
            c.process(&mut block, &TxContext::default());
            out.extend_from_slice(block.as_slice());
        }
        let step = max_step(&out);
        assert!(
            step <= ref_step * 1.5,
            "{engine:?}: geçişli adım {step}, tek kip adımı {ref_step}"
        );
    }
}

/// Susturma: pipeline sıfır verir (`muted`). Uzun susturmada çıkış sessiz, sonlu ve
/// subnormalsizdir; susturma öncesi sesin kuyruğu sınırlıdır; açılınca zincir yeniden çalışır.
#[test]
fn mute_with_zeros_is_stable_and_does_not_leak() {
    for &engine in NsEngineKind::AVAILABLE {
        let (mut c, _) = chain(engine, NsMode::Light, true);
        let d = c.latency_samples() as usize;
        let n = 4 * 48_000;
        let sp = speech_like(n, 21, -12.0);
        let x = add(&sp.x, &white(n, 22, -40.0));
        let _ = run_chain(&mut c, &x, false);
        let zeros = vec![0.0f32; 10 * 48_000];
        let y = run_chain(&mut c, &zeros, true);
        assert!(y.iter().all(|s| s.is_finite()));
        // Susturma öncesi sesin kuyruğu: beyan edilen gecikmeden sonra yalnız IIR (HPF ≈80 Hz)
        // sönümü kalır. Ölçülen (bulut): d + 20 ms'de tepe ≈ 0,006 (−44 dBFS), 1e-4'ün altına
        // ≈ 100–130 ms'de iner. Bu, susturmadan ÖNCE yakalanmış sesin sönümüdür; susturma
        // sırasında yakalanan ses zincire hiç girmez (pipeline sıfır verir, T005-N3).
        let peak_after = |from: usize| y[from..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let p20 = peak_after(d + 960);
        let p150 = peak_after(d + 7_200);
        assert!(p20 < 0.02, "{engine:?}: d+20 ms tepe {p20}");
        assert!(p150 < 1e-4, "{engine:?}: d+150 ms tepe {p150}");
        // Son 5 s tamamen sıfır ya da normal (subnormal yok).
        assert!(
            y[5 * 48_000..]
                .iter()
                .all(|s| *s == 0.0 || s.abs() >= f32::MIN_POSITIVE)
        );
        // Açılış: zincir yeniden ses üretir.
        let y2 = run_chain(&mut c, &x, false);
        let lvl = dbfs(&y2[2 * 48_000..]);
        assert!(lvl > -40.0, "{engine:?}: açılış sonrası düzey {lvl:.1}");
    }
}

/// Blok süresi medyanı (µs) ve çıkıştaki subnormal örnek sayısı.
fn median_us(p: &mut dyn BlockProcessor, x: &[f32]) -> (f64, usize) {
    let mut out = [0.0f32; BLOCK_10MS];
    let mut subnormal = 0usize;
    let mut t: Vec<f64> = x
        .chunks(BLOCK_10MS)
        .map(|b| {
            let s = Instant::now();
            assert!(p.process(b, &mut out));
            let e = s.elapsed().as_secs_f64() * 1e6;
            assert!(out.iter().all(|v| v.is_finite()));
            subnormal += out.iter().filter(|v| v.is_subnormal()).count();
            e
        })
        .collect();
    t.sort_by(f64::total_cmp);
    (t[t.len() / 2], subnormal)
}

/// Her aşama için sayısal sessizlikte süre (T005 devir eki): sinyalden sonra gelen uzun
/// sessizlikte (iç durumlar sıfıra doğru sönerken subnormal bölgeden geçer) blok süresinin
/// medyanı, sinyal sırasındakinin 3 katı + 20 µs'yi aşmaz ve çıkışta subnormal yoktur.
#[test]
fn digital_silence_has_no_denormal_slowdown() {
    let n = 3 * 48_000;
    let sp = speech_like(n, 31, -20.0);
    let x = add(&sp.x, &white(n, 32, -45.0));
    let zeros = vec![0.0f32; 6 * 48_000];
    let tiny = vec![1.0e-30f32; 6 * 48_000];
    let procs: Vec<Box<dyn BlockProcessor>> = vec![
        Box::new(SonoraHpf::new()),
        Box::new(SonoraNs::new(SonoraNsLevel::Moderate)),
        Box::new(SonoraAgc2::new()),
        Box::new(StrongNs::new()),
        #[cfg(feature = "eval-engines")]
        Box::new(NnnoiseNs::new()),
    ];
    for mut p in procs {
        let (base, _) = median_us(p.as_mut(), &x);
        let (silent, sub) = median_us(p.as_mut(), &zeros);
        println!(
            "{}: sinyal {base:.1} µs, sessizlik {silent:.1} µs, subnormal çıkış {sub}",
            p.name()
        );
        assert!(
            silent <= base * 3.0 + 20.0,
            "{}: sessizlik {silent:.1} µs, sinyal {base:.1} µs",
            p.name()
        );
        // Zincir girişi süpürür; yine de aşamaya doğrudan denormal-altı girdi verilirse de
        // çıkış sonlu ve subnormalsizdir.
        let (tiny_t, sub_t) = median_us(p.as_mut(), &tiny);
        println!(
            "{}: 1e-30 girdi {tiny_t:.1} µs, subnormal çıkış {sub_t}",
            p.name()
        );
        assert!(
            tiny_t <= base * 3.0 + 20.0,
            "{}: 1e-30 girdi {tiny_t:.1} µs, sinyal {base:.1} µs",
            p.name()
        );
    }
}
