//! Gizlilik (REVIEW T005-B1): susturma ya da sağırlık etkinken **yakalanan** hiçbir örnek
//! hiçbir zaman gönderilmez — PTT ön-kaydı, PTT kuyruğu, yarım frame ve yakalama halkasında
//! bekleyen birikim dahil.
//!
//! Yöntem: sahte yakalama, susturma pencerelerinde **işaret tonu** (3,7 kHz), diğer zamanlarda
//! 440 Hz üretir. Sim saati deterministiktir: `k`. adımda yakalanan blok `k × 480` zaman
//! damgasını alır (TX zaman damgası gerçek zamanla ilerler). İki bağımsız denetim:
//! 1. **Zaman damgası:** gönderilen hiçbir ses paketinin kapsadığı örnek aralığı
//!    `[ts, ts + frame)` bir susturma penceresiyle kesişmez.
//! 2. **İçerik:** alıcının çıkışında işaret tonu yoktur (Goertzel, 20 ms pencereler).
//!
//! Debug'da `AllocDisabler` küresel ayırıcıdır (sıcak yol `rt_section` içinde).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

mod common;

use std::sync::Arc;

use common::*;
use sv_audio_io::fake::FakeSignal;
use sv_core::pipeline::{PipelineCommand, PttConfig};
use sv_engine::pipeline::tx::TxCore;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const RATE: usize = 48_000;
const BLOCK: usize = 480;
const MARK_HZ: f64 = 3_700.0;
const VOICE_HZ: f64 = 440.0;

/// Adım (10 ms) aralıkları `[başlangıç, bitiş)`: bu adımlarda yakalanan bloklar "susturma
/// sırasında yakalanmış"tır ve işaret tonunu taşır.
type Windows = Vec<(usize, usize)>;

fn marked_signal(total_steps: usize, windows: &[(usize, usize)]) -> FakeSignal {
    let mut v = Vec::with_capacity(total_steps * BLOCK);
    for k in 0..total_steps {
        let marked = windows.iter().any(|(a, b)| (*a..*b).contains(&k));
        let f = if marked { MARK_HZ } else { VOICE_HZ };
        for i in 0..BLOCK {
            let n = (k * BLOCK + i) as f64;
            v.push((0.3 * (std::f64::consts::TAU * f * n / RATE as f64).sin()) as f32);
        }
    }
    FakeSignal::Samples(Arc::from(v))
}

fn sim(total_steps: usize, windows: &[(usize, usize)], ptt: PttConfig) -> SimCall {
    SimCall::new(SimConfig {
        signal: marked_signal(total_steps + 10, windows),
        ptt,
        tap_seconds: (total_steps / 100 + 1) as u32,
        ..SimConfig::default()
    })
}

/// Denetim 1 + 2. `windows`: adım aralıkları.
fn assert_nothing_from_mute(sim: &mut SimCall, sent: &[SentInfo], windows: &[(usize, usize)]) {
    let frame = 960u64;
    for p in sent.iter().filter(|p| !p.silence) {
        let (a, b) = (u64::from(p.ts), u64::from(p.ts) + frame);
        for (ws, we) in windows {
            let (s, e) = ((ws * BLOCK) as u64, (we * BLOCK) as u64);
            assert!(
                b <= s || a >= e,
                "susturma sırasında yakalanan ses gönderildi: paket seq {} ts {}..{} ∩ pencere {}..{}",
                p.seq,
                a,
                b,
                s,
                e
            );
        }
    }
    let out = sim.drain_tap();
    let worst = out
        .chunks(960)
        .map(|w| tone_amplitude(w, RATE as f64, MARK_HZ))
        .fold(0.0, f64::max);
    assert!(worst < 0.03, "alıcıda işaret tonu: {worst:.3}");
}

fn ptt(preroll_ms: u16, tail_ms: u16) -> PttConfig {
    PttConfig {
        enabled: true,
        preroll_ms,
        tail_ms,
    }
}

/// Denetimin dişleri: işaret tonu susturma dışında gönderilirse iki denetim de yakalar.
#[test]
fn canary_marker_is_detected_when_not_muted() {
    let w: Windows = vec![(100, 150)];
    let mut s = sim(300, &w, PttConfig::default());
    s.run_ms(3_000);
    let sent = s.sent();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_nothing_from_mute(&mut s, &sent, &w);
    }));
    assert!(r.is_err(), "denetim işaret tonunu görmedi");
}

/// (a) PTT bırak → kuyruk sürerken sustur → PTT'ye basmadan susturmayı aç: hiçbir ses
/// gitmez (kuyruk susturmayla biter; ön-kayıt susturma sırasında doldurulmaz).
#[test]
fn mute_during_ptt_tail_then_unmute_sends_nothing() {
    let w: Windows = vec![(210, 300)];
    let mut s = sim(400, &w, ptt(100, 180));
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::PttGate(true));
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::PttGate(false));
    s.run_ms(100); // kuyruğun 100 ms'si
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(900);
    s.tx_cmd(PipelineCommand::SetMuted(false));
    s.run_ms(1_000);
    let sent = s.sent();
    // Susturma açıldıktan sonra PTT basılı değil: tek bir ses paketi bile gitmemeli.
    let after_unmute = sent
        .iter()
        .filter(|p| !p.silence && u64::from(p.ts) >= (300 * BLOCK) as u64)
        .count();
    assert_eq!(after_unmute, 0, "PTT basılmadan ses gitti");
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// (b) PTT basılıyken sustur, basılıyken susturmayı aç: susturma sırasında yakalanan ses
/// ön-kayıt olarak gönderilmez; susturma açılınca güncel ses gider.
#[test]
fn unmute_while_ptt_held_does_not_flush_muted_preroll() {
    let w: Windows = vec![(150, 250)];
    let mut s = sim(350, &w, ptt(100, 180));
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::PttGate(true));
    s.run_ms(500);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::SetMuted(false));
    s.run_ms(1_000);
    let sent = s.sent();
    let after = sent
        .iter()
        .filter(|p| !p.silence && u64::from(p.ts) >= (250 * BLOCK) as u64)
        .count();
    assert!(after > 30, "susturma açılınca konuşma sürmeli: {after}");
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// Sağırlık da aynı kuralı uygular (PTT basılıyken sağırlaş/aç).
#[test]
fn deafen_while_ptt_held_does_not_flush_preroll() {
    let w: Windows = vec![(150, 250)];
    let mut s = sim(350, &w, ptt(100, 180));
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::PttGate(true));
    s.run_ms(500);
    s.tx_cmd(PipelineCommand::SetDeafened(true));
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::SetDeafened(false));
    s.run_ms(1_000);
    let sent = s.sent();
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// Hızlı aç-kapa, 10 ms adımlarla frame ortasında (20 ms frame'in ikinci bloğunda) geçişler:
/// yarım frame'deki susturulmuş blok gönderilmez. PTT kapalı ve açık.
#[test]
fn rapid_mute_toggles_mid_frame_never_leak() {
    for ptt_cfg in [PttConfig::default(), ptt(100, 180)] {
        // Pencereler tek sayılı adımlarda başlar/biter: frame sınırları çift adımlardadır.
        let w: Windows = (0..20)
            .map(|i| (101 + i * 7, 101 + i * 7 + 3 + (i % 3)))
            .collect();
        let total = 350;
        let mut s = sim(total, &w, ptt_cfg);
        if ptt_cfg.enabled {
            s.tx_cmd(PipelineCommand::PttGate(true));
        }
        let mut k = 0usize;
        while k < total {
            for (a, b) in &w {
                if k == *a {
                    s.tx_cmd(PipelineCommand::SetMuted(true));
                }
                if k == *b {
                    s.tx_cmd(PipelineCommand::SetMuted(false));
                }
            }
            s.step();
            k += 1;
        }
        let sent = s.sent();
        let audio = sent.iter().filter(|p| !p.silence).count();
        assert!(audio > 50, "pencereler arasında konuşma gitmeli: {audio}");
        assert_nothing_from_mute(&mut s, &sent, &w);
    }
}

/// Susturma sırasında TX takılır (yakalama halkasında susturulmuş ses birikir), susturma
/// açılır ve TX uyanır: birikim gönderilmez.
#[test]
fn backlog_captured_while_muted_is_not_sent_after_unmute() {
    let w: Windows = vec![(100, 160)];
    let mut s = sim(300, &w, PttConfig::default());
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(540);
    s.tx_stalled = true;
    s.run_ms(60); // halkada ≤ 60 ms susturulmuş ses
    s.tx_cmd(PipelineCommand::SetMuted(false));
    s.tx_stalled = false;
    s.run_ms(1_400);
    let sent = s.sent();
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// Panik sonrası yeniden başlatma (TX çekirdeği yeniden kurulur, kalıcı durum korunur)
/// susturma pencereleriyle birlikte: yeniden başlatma susturma sırasında, susturma açılmadan
/// hemen önce ve PTT kuyruğu sürerken.
#[test]
fn restart_during_mute_and_ptt_tail_never_leaks() {
    let w: Windows = vec![(150, 200), (260, 300)];
    let mut s = sim(400, &w, ptt(100, 180));
    s.tx_cmd(PipelineCommand::PttGate(true));
    s.run_ms(1_500);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(250);
    restart_tx(&mut s);
    s.run_ms(250);
    s.tx_cmd(PipelineCommand::SetMuted(false));
    s.run_ms(500);
    s.tx_cmd(PipelineCommand::PttGate(false));
    s.run_ms(50);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    restart_tx(&mut s);
    s.run_ms(400);
    s.tx_cmd(PipelineCommand::SetMuted(false));
    s.run_ms(1_000);
    let sent = s.sent();
    assert!(s.tx_state.muted == false && s.tx_state.next_seq > 0);
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// Pipeline thread'inin panik kurtarma yolunun aynısı.
fn restart_tx(s: &mut SimCall) {
    TxCore::recover_after_panic(&mut s.tx_io);
    s.tx = TxCore::new(&s.tx_state).unwrap();
}
