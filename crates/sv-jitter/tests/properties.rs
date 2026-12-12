//! Özellik testleri (TEST_PLAN "Özellik"): rastgele paket dizilerinde sınırlı bellek,
//! monoton oynatma, bayraklı boşlukta PLC çalışmaması. Tohumlu, deterministik; duvar saati yok.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::collections::{BTreeMap, HashSet};

use sv_core::net::datagram::{AudioFlags, AudioPacket, MAX_OPUS_PAYLOAD};
use sv_jitter::buffer::{
    BufferState, JitterBuffer, JitterConfig, MAX_CAPACITY_FRAMES, Playout, PushOutcome,
};
use sv_jitter::policy::FixedPolicy;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, permille: u64) -> bool {
        self.below(1000) < permille
    }
}

fn seq_of(p: &Playout<'_>) -> Option<u16> {
    match p {
        Playout::Packet { seq, .. }
        | Playout::Fec { seq, .. }
        | Playout::Conceal { seq, .. }
        | Playout::Silence { seq, .. } => Some(*seq),
        Playout::Idle | Playout::Buffering => None,
    }
}

/// Kötü niyetli/rastgele girdi: sıra, zaman damgası, bayrak, yük uzunluğu (aşırı büyük dahil)
/// tamamen rastgele. Panik yok, derinlik kapasiteyi aşmaz, oynatma bir yeniden eşleme/taşma
/// olmadıkça tam olarak +1 ilerler ve aynı paket bir koşuda iki kez çalınmaz.
#[test]
fn random_garbage_is_bounded_and_playout_is_monotonic() {
    let big = [0x5Au8; MAX_OPUS_PAYLOAD + 200];
    for (seed, capacity) in [(1u64, 4usize), (2, 64), (3, 1024), (4, 16)] {
        let mut rng = Rng(seed);
        let cfg = JitterConfig {
            capacity_frames: capacity,
            ..JitterConfig::default()
        };
        let mut jb = JitterBuffer::new(cfg, Box::new(FixedPolicy::new(40, 60))).unwrap();
        let mut now = 0u64;
        let mut last_seq: Option<u16> = None;
        let mut played_in_run: HashSet<u16> = HashSet::new();
        // Biraz yapı olsun diye çoğu paket bir "taban" etrafında üretilir.
        let mut base: u16 = rng.next() as u16;
        let mut monotonic_checks = 0u64;
        for _ in 0..100_000 {
            now += rng.below(25_000);
            if rng.chance(3) {
                base = rng.next() as u16;
            }
            let seq = if rng.chance(700) {
                base.wrapping_add(rng.below(80) as u16).wrapping_sub(10)
            } else {
                rng.next() as u16
            };
            let ts = if rng.chance(700) {
                u32::from(seq).wrapping_mul(960)
            } else {
                rng.next() as u32
            };
            let flags = AudioFlags::from_bits((rng.next() & 0x07) as u8).unwrap();
            let len = match rng.below(10) {
                0 => 0,
                1 => MAX_OPUS_PAYLOAD + 1 + rng.below(199) as usize,
                _ => 1 + rng.below(MAX_OPUS_PAYLOAD as u64) as usize,
            };
            let p = AudioPacket {
                flags,
                seq,
                timestamp: ts,
                payload: &big[..len],
            };
            let before = jb.stats();
            let outcome = jb.push(&p, now);
            if len > MAX_OPUS_PAYLOAD || (len == 0 && !flags.contains(AudioFlags::SILENCE)) {
                assert!(matches!(outcome, PushOutcome::Rejected(_)), "{outcome:?}");
            }
            if outcome == PushOutcome::Resynced || jb.stats().resyncs != before.resyncs {
                last_seq = None;
                played_in_run.clear();
            }
            assert!(jb.depth_frames() as usize <= capacity);

            if rng.chance(600) {
                let state_before = jb.state();
                let before = jb.stats();
                let (out_seq, is_packet, idle) = {
                    let out = jb.pop(now);
                    if let Playout::Packet { payload, .. }
                    | Playout::Fec {
                        next_payload: payload,
                        ..
                    } = out
                    {
                        assert!(!payload.is_empty() && payload.len() <= MAX_OPUS_PAYLOAD);
                    }
                    (
                        seq_of(&out),
                        matches!(out, Playout::Packet { .. }),
                        matches!(out, Playout::Idle | Playout::Buffering),
                    )
                };
                let after = jb.stats();
                // Taşmada atlanan konumlar (atılan paketler + aradaki boşluklar).
                let skipped = after.overflow_skipped - before.overflow_skipped;
                let dropped = after.overflow_dropped - before.overflow_dropped;
                assert!(dropped <= skipped, "seed {seed}");
                match (out_seq, last_seq) {
                    (Some(s), Some(prev)) if state_before == BufferState::Playing => {
                        let step = s.wrapping_sub(prev);
                        assert_eq!(u64::from(step), 1 + skipped, "seed {seed}");
                        monotonic_checks += 1;
                    }
                    _ => {}
                }
                if out_seq.is_some() {
                    last_seq = out_seq;
                }
                if idle {
                    last_seq = None;
                    played_in_run.clear();
                }
                if is_packet {
                    assert!(
                        played_in_run.insert(out_seq.unwrap()),
                        "aynı paket bir koşuda iki kez çalındı"
                    );
                }
                assert!(jb.depth_frames() as usize <= capacity);
            }
        }
        let s = jb.stats();
        println!("seed {seed} cap {capacity}: checks {monotonic_checks} {s:?}");
        // Test gerçekten oynatma yollarından geçmeli (boş geçmesin).
        assert!(monotonic_checks > 1_000, "{monotonic_checks}");
        assert!(s.played > 100 && s.concealed > 0 && s.late > 0 && s.rejected > 0);
        assert!(s.max_depth_frames as usize <= capacity.min(MAX_CAPACITY_FRAMES));
        assert!(s.received + s.rejected >= s.accepted);
    }
}

/// Gerçekçi ağ: sıralı gönderim, kayıp, yeniden sıralama, çoğaltma, jitter. Hedef gecikme
/// jitter'den büyük olduğundan oynatma anından önce gelen her paket tam olarak bir kez
/// çalınır; eksikler FEC/PLC ile tam sayılır.
#[test]
fn realistic_network_plays_every_timely_packet_exactly_once() {
    for seed in 10..20u64 {
        let mut rng = Rng(seed);
        let mut jb =
            JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(80, 100)))
                .unwrap();
        let frames = 5_000u64;
        let start_seq: u16 = rng.next() as u16;
        let start_ts: u32 = rng.next() as u32;
        // (varış, sıra no, zaman damgası, fec bayrağı)
        let mut arrivals: Vec<(u64, u16, u32, bool)> = Vec::new();
        let mut sent: BTreeMap<u16, bool> = BTreeMap::new();
        for k in 0..frames {
            let seq = start_seq.wrapping_add(k as u16);
            let ts = start_ts.wrapping_add((k as u32).wrapping_mul(960));
            let fec = rng.chance(500);
            if rng.chance(50) {
                continue; // %5 kayıp
            }
            let t = k * 20_000 + 20_000 + rng.below(60_000); // 20 + 0..60 ms
            arrivals.push((t, seq, ts, fec));
            sent.insert(seq, fec);
            if rng.chance(20) {
                arrivals.push((t + rng.below(30_000), seq, ts, fec)); // çoğaltma
            }
        }
        arrivals.sort_by_key(|a| a.0);
        let first_arrival = arrivals[0].0;
        let payload = [0xF8u8, 0x01, 0x02];
        let mut idx = 0;
        let mut now = first_arrival;
        let mut played: Vec<u16> = Vec::new();
        let mut outputs: Vec<(u16, &'static str)> = Vec::new();
        let mut fec_ok = 0u64;
        while outputs.len() < (frames - 10) as usize {
            while idx < arrivals.len() && arrivals[idx].0 <= now {
                let (t, seq, ts, fec) = arrivals[idx];
                let flags = if fec {
                    AudioFlags::FEC
                } else {
                    AudioFlags::empty()
                };
                jb.push(
                    &AudioPacket {
                        flags,
                        seq,
                        timestamp: ts,
                        payload: &payload,
                    },
                    t,
                );
                idx += 1;
            }
            match jb.pop(now) {
                Playout::Packet { seq, .. } => {
                    played.push(seq);
                    outputs.push((seq, "pkt"));
                }
                Playout::Fec { seq, .. } => {
                    // FEC yalnız bir sonraki paket FEC bayraklıysa.
                    assert_eq!(sent.get(&seq.wrapping_add(1)), Some(&true));
                    fec_ok += 1;
                    outputs.push((seq, "fec"));
                }
                Playout::Conceal { seq, .. } => outputs.push((seq, "plc")),
                Playout::Silence { .. } => panic!("SILENCE bayrağı yokken sessizlik"),
                Playout::Idle | Playout::Buffering => {}
            }
            now += 20_000;
        }
        // Çıktı kesintisiz ve +1 artan; her gönderilen paket en çok bir kez çalınır.
        for w in outputs.windows(2) {
            assert_eq!(w[1].0, w[0].0.wrapping_add(1));
        }
        let unique: HashSet<u16> = played.iter().copied().collect();
        assert_eq!(unique.len(), played.len());
        let s = jb.stats();
        assert_eq!(s.late, 0, "hedef 80 ms > jitter 60 ms: geç paket olmamalı");
        assert_eq!(s.overflow_dropped, 0);
        assert!(s.duplicate > 0);
        // Eksikler: çalınmayan her frame FEC ya da PLC'dir; FEC sayısı tutarlı.
        let lost = outputs.iter().filter(|o| o.1 != "pkt").count() as u64;
        assert_eq!(lost, s.lost());
        assert_eq!(fec_ok, s.fec_recovered);
        assert!(s.fec_recovered > 0 && s.concealed > 0);
        for (seq, kind) in &outputs {
            assert_eq!(*kind == "pkt", sent.contains_key(seq), "seq {seq}");
        }
    }
}

/// Konuşma aralıkları + susturma/DTX boşlukları (sıra numarası paket başına artar, zaman
/// damgası boşlukta sıçrar). Ağda kayıp yokken hiç PLC çalışmamalı, kayıp sayılmamalı.
#[test]
fn flagged_gaps_never_trigger_plc() {
    for seed in 30..40u64 {
        let mut rng = Rng(seed);
        let mut jb =
            JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(40, 60))).unwrap();
        let payload = [0xF8u8, 0x01];
        let mut seq: u16 = rng.next() as u16;
        let mut ts: u32 = rng.next() as u32;
        let mut t = 0u64;
        let mut silence_frames = 0u64;
        for _spurt in 0..40 {
            let len = 5 + rng.below(50);
            for i in 0..len {
                let flags = if i + 1 == len {
                    AudioFlags::SILENCE
                } else {
                    AudioFlags::empty()
                };
                jb.push(
                    &AudioPacket {
                        flags,
                        seq,
                        timestamp: ts,
                        payload: &payload,
                    },
                    t + rng.below(10_000),
                );
                let out = jb.pop(t);
                assert!(!matches!(
                    out,
                    Playout::Conceal { .. } | Playout::Fec { .. }
                ));
                seq = seq.wrapping_add(1);
                ts = ts.wrapping_add(960);
                t += 20_000;
            }
            // Boşluk: gönderici susar (0.1–3 s); sıra numarası artmaz, zaman damgası ilerler.
            let gap = 5 + rng.below(150);
            for _ in 0..gap {
                let out = jb.pop(t);
                assert!(
                    !matches!(out, Playout::Conceal { .. } | Playout::Fec { .. }),
                    "{out:?}"
                );
                if matches!(out, Playout::Silence { .. }) {
                    silence_frames += 1;
                }
                ts = ts.wrapping_add(960);
                t += 20_000;
            }
        }
        let s = jb.stats();
        assert_eq!(s.lost(), 0, "seed {seed}: {s:?}");
        assert_eq!(s.rebuffers, 0);
        assert!(s.silence_frames >= silence_frames && silence_frames > 0);
        assert!(
            s.resyncs >= 30,
            "her konuşma başında yeniden eşleme: {}",
            s.resyncs
        );
    }
}

/// ORTA-1: gönderici susmada sıra numarasını artırmaz; konuşma sonundaki `SILENCE` paketi
/// rastgele kaybolur; eski paketlerin kopyaları rastgele yeniden gelir. Özellikler:
/// (1) çalınan paket sıra numaraları kesin artandır — oynatılmış ses asla yeniden çalınmaz;
/// (2) zaman damgası boşlukta ilerliyorsa ya da boşluk gizleme sınırını aşıyorsa yeni konuşmanın
/// hiçbir paketi kırpılmaz (her gönderilen paket tam bir kez çalınır).
#[test]
fn lost_silence_packet_never_clips_next_talkspurt_or_replays_audio() {
    fn pop(jb: &mut JitterBuffer, t: u64, played: &mut Vec<u16>) {
        if let Playout::Packet { seq, .. } = jb.pop(t) {
            played.push(seq);
        }
    }

    for (seed, ts_advances_in_gap) in [(50u64, true), (51, false), (52, true), (53, false)] {
        let mut rng = Rng(seed);
        let mut jb =
            JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(40, 60))).unwrap();
        let max_conceal = u64::from(JitterConfig::default().max_conceal_frames);
        let payload = [0xF8u8, 0x01];
        let mut seq: u16 = rng.next() as u16;
        let mut ts: u32 = rng.next() as u32;
        let mut t = 0u64;
        let mut history: Vec<(u16, u32)> = Vec::new();
        let mut must_play: HashSet<u16> = HashSet::new();
        let mut played: Vec<u16> = Vec::new();
        let mut silence_lost_prev = false;
        let mut prev_gap = u64::MAX;
        let mut lost_silences = 0u64;

        for _spurt in 0..60 {
            // Bu konuşma kırpılmamalı mı?
            let protected = !silence_lost_prev || ts_advances_in_gap || prev_gap >= max_conceal + 2;
            let len = 5 + rng.below(50);
            let mut silence_lost = false;
            for i in 0..len {
                let last = i + 1 == len;
                let flags = if last {
                    AudioFlags::SILENCE
                } else {
                    AudioFlags::empty()
                };
                if last && rng.chance(500) {
                    silence_lost = true;
                    lost_silences += 1;
                } else {
                    jb.push(
                        &AudioPacket {
                            flags,
                            seq,
                            timestamp: ts,
                            payload: &payload,
                        },
                        t + rng.below(10_000),
                    );
                    history.push((seq, ts));
                    if protected {
                        must_play.insert(seq);
                    }
                }
                // Eski paketin kopyası (ağ çoğaltması ya da yeniden oynatma denemesi).
                if rng.chance(30) && history.len() > 3 {
                    let (s, st) = history[rng.below(history.len() as u64 - 2) as usize];
                    jb.push(
                        &AudioPacket {
                            flags: AudioFlags::empty(),
                            seq: s,
                            timestamp: st,
                            payload: &payload,
                        },
                        t,
                    );
                }
                pop(&mut jb, t, &mut played);
                seq = seq.wrapping_add(1);
                ts = ts.wrapping_add(960);
                t += 20_000;
            }
            // Boşluk: sıra numarası artmaz; zaman damgası varyanta göre ilerler ya da durur.
            let gap = 5 + rng.below(150);
            for _ in 0..gap {
                pop(&mut jb, t, &mut played);
                if ts_advances_in_gap {
                    ts = ts.wrapping_add(960);
                }
                t += 20_000;
            }
            silence_lost_prev = silence_lost;
            prev_gap = gap;
        }

        // (1) Kesin artan: oynatılmış ses yeniden çalınmaz.
        for w in played.windows(2) {
            assert!(
                (w[1].wrapping_sub(w[0]) as i16) > 0,
                "seed {seed}: {} sonra {}",
                w[0],
                w[1]
            );
        }
        // (2) Korunan konuşmaların her paketi çalındı.
        let played_set: HashSet<u16> = played.iter().copied().collect();
        let missing: Vec<_> = must_play.difference(&played_set).collect();
        let s = jb.stats();
        assert!(
            missing.is_empty(),
            "seed {seed}: kırpılan {missing:?} {s:?}"
        );
        assert!(lost_silences > 10, "senaryo kayıp SILENCE içermeli");
        assert!(s.duplicate + s.late > 0, "kopyalar denenmeli");
        println!(
            "seed {seed} ts_gap {ts_advances_in_gap}: played {} lost_silences {lost_silences} {s:?}",
            played.len()
        );
    }
}

/// Kayıplı ağda gecikme sıçraması (ORTA-A, 2. inceleme): her 1000 frame'de gecikme 500 ms'ye
/// sıçrar ve frame başına `decay_us` azalarak tabana döner (paketler sıkışıp yığın halinde
/// gelir); kayıp rastgele (tohumlu). Çalınan her paketin tamponda kalma süresi (oynatma anı −
/// varış) ölçülür. Döndürür: (en büyük ms, ortalama ms, çalınan paket).
fn delay_spike_residence(loss_permille: u64, decay_us: u64, seed: u64) -> (u64, u64, u64) {
    let mut rng = Rng(seed);
    let mut jb =
        JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(40, 60))).unwrap();
    let frames = 4_000u64;
    // Sıra numarası ve zaman damgası senaryo içinde sarar.
    let start_seq: u16 = 65_000;
    let start_ts: u32 = u32::MAX - 100 * 960;
    let mut arrivals: Vec<(u64, u16, u32)> = Vec::new();
    let mut arrival_of: BTreeMap<u16, u64> = BTreeMap::new();
    for k in 0..frames {
        let seq = start_seq.wrapping_add(k as u16);
        let ts = start_ts.wrapping_add((k as u32).wrapping_mul(960));
        let jitter = rng.below(10_000);
        if rng.chance(loss_permille) {
            continue;
        }
        let phase = k % 1_000;
        let extra = if phase >= 200 {
            500_000u64.saturating_sub((phase - 200) * decay_us)
        } else {
            0
        };
        let t = k * 20_000 + extra + jitter;
        arrivals.push((t, seq, ts));
        arrival_of.insert(seq, t);
    }
    arrivals.sort_by_key(|a| a.0);
    let payload = [0xF8u8, 0x01];
    let mut idx = 0;
    let mut now = 0u64;
    let (mut max_us, mut sum_us, mut n) = (0u64, 0u64, 0u64);
    while now < frames * 20_000 + 1_000_000 {
        while idx < arrivals.len() && arrivals[idx].0 <= now {
            let (t, seq, ts) = arrivals[idx];
            jb.push(
                &AudioPacket {
                    flags: AudioFlags::empty(),
                    seq,
                    timestamp: ts,
                    payload: &payload,
                },
                t,
            );
            idx += 1;
        }
        if let Playout::Packet { seq, .. } = jb.pop(now) {
            let r = now - arrival_of[&seq];
            max_us = max_us.max(r);
            sum_us += r;
            n += 1;
        }
        now += 20_000;
    }
    assert!(n > 0);
    (max_us / 1_000, sum_us / n / 1_000, n)
}

/// ORTA-A (2. inceleme): gerileme bekçisi. Taşma kararı açıklığa (sıra farkı) bağlıdır; bu
/// test yalnız aşağıdaki senaryoda kayıplı gecikme sıçramasından sonra gecikmenin sınırlı
/// kaldığını denetler ("taşmada en eski atılır, ses biriktirilmez"). Her kayıp oranında
/// gecikme üst sınırının büyümeyeceğinin genel kanıtı değildir.
#[test]
fn lossy_delay_spike_keeps_latency_bounded() {
    // Üst sınır: hedef + fazlalık + bir frame (varış ile pop arasındaki taneciklik).
    const BOUND_MS: u64 = 40 + 60 + 20;
    let mut report = Vec::new();
    let mut failed = false;
    for loss in [0u64, 500, 800] {
        for decay_us in [10_000u64, 500_000] {
            for seed in [70u64, 71, 72] {
                let (max_ms, avg_ms, n) = delay_spike_residence(loss, decay_us, seed);
                report.push(format!(
                    "kayip %{} azalma {} ms/frame tohum {seed}: en buyuk {max_ms} ms ort {avg_ms} ms (n {n})",
                    loss / 10,
                    decay_us / 1_000
                ));
                if loss <= 500 && max_ms > BOUND_MS {
                    failed = true;
                }
                // %80'de atma "bekleyen ≤ hedef" olunca durur; kalan 2 paket arasında büyük
                // delikler olabilir. İlkesel sınır değil, bu tohumlar için gerileme bekçisi
                // (dolu-yuva kuralı burada 279–519 ms veriyordu; açıklık kuralıyla ölçülen en
                // büyük 179 ms — L1: sınır 250 → 200 ms).
                if loss == 800 && max_ms > 200 {
                    failed = true;
                }
            }
        }
    }
    println!("{}", report.join("\n"));
    assert!(!failed, "{}", report.join("\n"));
}
