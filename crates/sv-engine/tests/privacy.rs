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
use sv_core::audio::AudioFrame;
use sv_core::pipeline::{PipelineCommand, PttConfig, StageStatus, TxChain, TxContext, TxStage};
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
    assert!(!s.tx_state.muted && s.tx_state.next_seq > 0);
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// Pipeline thread'inin panik kurtarma yolunun aynısı.
fn restart_tx(s: &mut SimCall) {
    TxCore::recover_after_panic(&mut s.tx_io);
    s.tx = TxCore::new(&s.tx_state).unwrap();
}

/// 40 ms gecikme hattı (T008'in gecikmeli aşamalarının yerine): çıkış = 1920 örnek önceki
/// giriş. Tampon kurulumda ayrılır. `reported`: bildirdiği gecikme (gerçeği bildirmeyen
/// aşama: pipeline aşamanın beyanına güvenmeden de susturma sesini sızdırmamalı).
struct DelayLine {
    buf: Box<[f32]>,
    pos: usize,
    reported: u32,
}

impl DelayLine {
    const SAMPLES: usize = 1_920;

    fn new(reported: u32) -> Self {
        Self {
            buf: vec![0.0; Self::SAMPLES].into_boxed_slice(),
            pos: 0,
            reported,
        }
    }
}

impl TxStage for DelayLine {
    fn name(&self) -> &'static str {
        "delay-40ms"
    }
    fn latency_samples(&self) -> u32 {
        self.reported
    }
    fn process(&mut self, block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        for s in block.as_mut_slice() {
            std::mem::swap(&mut self.buf[self.pos], s);
            self.pos = (self.pos + 1) % Self::SAMPLES;
        }
        StageStatus::Processed
    }
}

fn with_delay_line(s: &mut SimCall, reported: u32) {
    let mut chain = TxChain::new();
    assert!(
        chain
            .pre_ns
            .push(Box::new(DelayLine::new(reported)))
            .is_ok()
    );
    s.tx_cmd(PipelineCommand::ReplaceTxChain(Box::new(chain)));
}

/// Alıcıda işaret tonu yok (içerik denetimi; gecikmeli zincirde zaman damgası içeriğin
/// yakalanma anını göstermez).
fn assert_no_marker_at_receiver(s: &mut SimCall) {
    let out = s.drain_tap();
    let worst = out
        .chunks(960)
        .map(|w| tone_amplitude(w, RATE as f64, MARK_HZ))
        .fold(0.0, f64::max);
    assert!(worst < 0.03, "alıcıda işaret tonu: {worst:.3}");
}

/// N3: gecikmeli TX aşamasının iç tamponundaki susturma dönemi sesi susturma açılınca
/// gönderilmez (40 ms gecikme hattı; işaret tonu susturma pencerelerinde). Aşama gecikmesini
/// 0 bildirse de (beyana güvenilmez): susturma sırasında zincire gerçek ses verilmez.
#[test]
fn delayed_stage_does_not_leak_muted_audio_after_unmute() {
    let cases = [
        (PttConfig::default(), DelayLine::SAMPLES as u32),
        (ptt(100, 180), DelayLine::SAMPLES as u32),
        (PttConfig::default(), 0),
    ];
    for (ptt_cfg, reported) in cases {
        let w: Windows = vec![(150, 200), (260, 266)];
        let mut s = sim(400, &w, ptt_cfg);
        with_delay_line(&mut s, reported);
        if ptt_cfg.enabled {
            s.tx_cmd(PipelineCommand::PttGate(true));
        }
        for k in 0..400usize {
            for (a, b) in &w {
                if k == *a {
                    s.tx_cmd(PipelineCommand::SetMuted(true));
                }
                if k == *b {
                    s.tx_cmd(PipelineCommand::SetMuted(false));
                }
            }
            s.step();
        }
        let sent = s.sent();
        let audio_after = sent
            .iter()
            .filter(|p| !p.silence && u64::from(p.ts) >= (300 * BLOCK) as u64)
            .count();
        assert!(
            audio_after > 30,
            "susturma sonrası konuşma sürmeli: {audio_after}"
        );
        assert_no_marker_at_receiver(&mut s);
    }
}

/// N3: gecikme hattından kısa susturma (20 ms): susturmadan hemen önce yakalanan ses
/// (işaretli) gecikme hattında kalır; susturma açılınca zincirin gecikmesi kadar çıkış
/// gönderilmez (kullanıcı susturduktan sonra gitmesi beklenmez; kapalı-güvenli).
#[test]
fn delayed_stage_pre_mute_audio_is_not_sent_after_short_mute() {
    // Susturma 200..202 (frame sınırında); işaret 196..202 (susturma öncesi 40 ms + susturma).
    let w: Windows = vec![(196, 202)];
    let mut s = sim(400, &w, PttConfig::default());
    with_delay_line(&mut s, DelayLine::SAMPLES as u32);
    s.run_ms(2_000);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(20);
    s.tx_cmd(PipelineCommand::SetMuted(false));
    s.run_ms(1_000);
    let sent = s.sent();
    // İçerik 40 ms gecikmelidir: `ts` < 200 paketleri işaretten önceki sesi taşır; susturma
    // açılışından (202) sonra gecikme (4 blok) kadar ses gitmez.
    let hold_end = (202 * BLOCK + DelayLine::SAMPLES) as u64;
    for p in sent.iter().filter(|p| !p.silence) {
        let a = u64::from(p.ts);
        assert!(
            a < (200 * BLOCK) as u64 || a >= hold_end,
            "gecikme hattındaki susturma öncesi/sırası ses gönderildi: ts {a}"
        );
    }
    assert!(
        sent.iter()
            .any(|p| !p.silence && u64::from(p.ts) >= hold_end)
    );
    assert_no_marker_at_receiver(&mut s);
}

/// Yakalama callback'i takılmışken bir sim adımı: cihaz periyot üretmez (TX uyanmaz), render
/// ve RX sürer.
fn step_capture_stalled(s: &mut SimCall) {
    let SimCall {
        rx,
        rx_io,
        rx_state,
        metrics,
        ren,
        rx_wake,
        now_us,
        clock,
        ..
    } = s;
    sv_audio_io::processor::rt_section(|| {
        *now_us += 10_000;
        clock.store(*now_us, std::sync::atomic::Ordering::Release);
        ren.run_period(*now_us * 10);
        let _ = rx.drain_network(rx_io, metrics, *now_us);
        if rx_wake.take() {
            let _ = rx.produce(rx_io, rx_state, metrics, *now_us);
        }
    });
}

/// N4 (incelemecinin nadir yolu): yakalama thread'i takılmışken susturma açılır; komut TX'in
/// canlılık zaman aşımı turunda uygulanır (halka boş, atılacak birikim yok). Yakalama
/// dönünce cihazın biriktirdiği ses (çoğu susturma SIRASINDA yakalanmış) tek seferde gelir;
/// bayat politikası en yeni 40 ms + bir bloğu tutar. Yakalama susturma açılışından kısa süre
/// sonra dönerse bu pencere susturma sırasında yakalanmış sesi içerir: sızıntı. Kural:
/// susturmadan çıkışta atılması gereken birikim, sonradan gelse de atılır.
#[test]
fn unmute_while_capture_stalled_does_not_send_backlog_from_mute() {
    // Susturma 100..177 (işaretli); yakalama 165'te takılır. Susturma 177'de canlılık
    // turunda açılır; yakalama 178'de 13 periyotluk birikimle döner (açılıştan 10 ms sonra:
    // en yeni 40 ms'nin yarısı susturma sırasında yakalanmış).
    let w: Windows = vec![(100, 177)];
    let mut s = sim(400, &w, PttConfig::default());
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(650);
    for _ in 165..177 {
        step_capture_stalled(&mut s);
    }
    s.tx_cmd(PipelineCommand::SetMuted(false));
    // Canlılık zaman aşımı turu (pipeline: `wake.wait(liveness)` → komutlar → `process`).
    sv_audio_io::processor::rt_section(|| {
        let _ = s.tx.process(&mut s.tx_io, &mut s.tx_state, &s.metrics);
    });
    step_capture_stalled(&mut s);
    // Cihaz birikimi (165..178) tek callback'te (WASAPI: `GetNextPacketSize` döngüsü); 178.
    // periyot `step` içinde.
    for _ in 165..178 {
        s.cap.run_period();
    }
    s.run_ms(1_500);
    let sent = s.sent();
    let after = sent
        .iter()
        .filter(|p| !p.silence && u64::from(p.ts) >= (200 * BLOCK) as u64)
        .count();
    assert!(
        after > 30,
        "susturma açıldıktan sonra konuşma sürmeli: {after}"
    );
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// T005-D1 düzeneği: susturma 100..177 (işaretli), yakalama 165'te takılır, susturma
/// canlılık turunda açılır; cihaz birikimi (165..177) **≥ 7 ms aralıklı** parçalarla gelir
/// (her parça TX'i uyandırır). 5 ms tutma sezgiseli (N4) bu durumda yetmez.
fn stalled_unmute_with_spaced_backlog(privacy_cut: bool) -> (SimCall, Vec<SentInfo>, Windows) {
    let w: Windows = vec![(100, 177)];
    let mut s = SimCall::new(SimConfig {
        signal: marked_signal(410, &w),
        tap_seconds: 5,
        privacy_cut,
        ..SimConfig::default()
    });
    s.run_ms(1_000);
    s.tx_cmd(PipelineCommand::SetMuted(true));
    s.run_ms(650);
    for _ in 165..177 {
        step_capture_stalled(&mut s);
    }
    s.tx_cmd(PipelineCommand::SetMuted(false));
    // Canlılık zaman aşımı turu: halka boş (yakalama takılı); açılış kesimi burada yazılır.
    sv_audio_io::processor::rt_section(|| {
        let _ = s.tx.process(&mut s.tx_io, &mut s.tx_state, &s.metrics);
    });
    step_capture_stalled(&mut s);
    // Birikim periyot periyot, aralarında 8 ms gerçek zaman (TX'in tutma saati gerçek
    // zamandır): her parça TX'i uyandırır ve TX işler.
    for _ in 165..178 {
        let SimCall {
            cap,
            tx,
            tx_io,
            tx_state,
            metrics,
            tx_wake,
            ..
        } = &mut s;
        sv_audio_io::processor::rt_section(|| {
            cap.run_period();
            if tx_wake.take() {
                let _ = tx.process(tx_io, tx_state, metrics);
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    s.run_ms(1_500);
    let sent = s.sent();
    (s, sent, w)
}

/// T005-D1 (gizlilik): yakalama takılıyken açılan susturmadan sonra birikim ≥ 7 ms aralıklı
/// parçalarla gelse de susturma sırasında yakalanan ses gönderilmez (damgaya dayalı kesim).
#[test]
fn spaced_backlog_after_stalled_unmute_is_cut_by_capture_timestamp() {
    let (mut s, sent, w) = stalled_unmute_with_spaced_backlog(true);
    let after = sent
        .iter()
        .filter(|p| !p.silence && u64::from(p.ts) >= (200 * BLOCK) as u64)
        .count();
    assert!(
        after > 30,
        "susturma açıldıktan sonra konuşma sürmeli: {after}"
    );
    let dropped = s.tx_io.front.privacy_cut().dropped_samples();
    assert!(
        dropped >= 12 * BLOCK as u64,
        "kesim birikimi atmalıydı: {dropped}"
    );
    assert_nothing_from_mute(&mut s, &sent, &w);
}

/// Testin dişi ve kalan sınırın belgesi: kesim yokken (damga tabanı bilinmiyor) yalnız 5 ms
/// tutma sezgiseli kalır ve aralıklı birikim susturma sesini sızdırır.
#[test]
fn spaced_backlog_leaks_without_capture_cut() {
    let (mut s, sent, w) = stalled_unmute_with_spaced_backlog(false);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_nothing_from_mute(&mut s, &sent, &w);
    }));
    assert!(r.is_err(), "kesimsiz düzenekte sızıntı bekleniyordu");
}

/// Kesim penceresi: tabanı uyuşmayan (çok eski) damga atılmaz; 0 damga atılmaz; kesimden
/// önceki pencere içi damga atılır.
#[test]
fn capture_cut_window_and_unknown_stamps() {
    use sv_core::audio::CaptureInfo;
    use sv_engine::pipeline::CaptureCut;
    use sv_engine::pipeline::front::CUT_WINDOW_100NS;
    let at = |t: u64| CaptureInfo {
        qpc_position_100ns: t,
        discontinuity: false,
    };
    let c = CaptureCut::default();
    assert!(c.admits(at(5)), "kesim yokken her şey geçer");
    let cut = 50 * CUT_WINDOW_100NS;
    c.arm(cut);
    c.arm(cut - 1); // geri gitmez
    assert_eq!(c.cut_100ns(), cut);
    assert!(!c.admits(at(cut - 1)));
    assert!(!c.admits(at(cut - CUT_WINDOW_100NS)));
    assert!(c.admits(at(cut)));
    assert!(c.admits(at(cut + 1)));
    assert!(c.admits(at(0)), "bilinmeyen damga");
    assert!(c.admits(at(cut - CUT_WINDOW_100NS - 1)), "başka taban");
    assert!(c.admits(at(3)), "sahte cihaz damgası");
}
