//! AEC referans tesisatı (REVIEW T005-B5a): render'a yazılan, zaman damgalı ses sınırlı SPSC
//! ile TX zincirindeki bir aşamaya sırayla ulaşır; kapalıyken render'a uç verilmez; TX zinciri
//! düşünce halka render akışı yeniden açılmadan yenilenir. Debug'da `AllocDisabler`: TX
//! aşamasındaki `pop_block` ve render callback'indeki itme `rt_section` içindedir.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::*;
use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::audio::AudioFrame;
use sv_core::pipeline::{PipelineCommand, StageStatus, TxChain, TxContext, TxStage};
use sv_engine::pipeline::{AecReference, AecReferenceConfig, Pipeline, PipelineConfig};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const T5: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Seen {
    blocks: AtomicU64,
    out_of_order: AtomicU64,
    last_qpc: AtomicU64,
    /// Örnek ortalamasının mutlak değeri × 1e6 (sinyal var mı).
    energy_micro: AtomicU64,
}

/// T008'in AEC aşamasının yerine: referansı TX thread'inde (RT) okur.
struct RefReader {
    reader: AecReference,
    buf: Box<[f32]>,
    last: u64,
    seen: Arc<Seen>,
}

impl TxStage for RefReader {
    fn name(&self) -> &'static str {
        "aec-ref-reader"
    }
    fn process(&mut self, _block: &mut AudioFrame, _ctx: &TxContext) -> StageStatus {
        while let Some(b) = self.reader.pop_block(&mut self.buf) {
            if b.qpc_100ns <= self.last {
                self.seen.out_of_order.fetch_add(1, Ordering::Relaxed);
            }
            self.last = b.qpc_100ns;
            let e: f32 = self.buf[..b.copied].iter().map(|s| s.abs()).sum();
            let mean = e / (b.copied.max(1) as f32);
            self.seen
                .energy_micro
                .fetch_max((mean * 1.0e6) as u64, Ordering::Relaxed);
            self.seen.last_qpc.store(b.qpc_100ns, Ordering::Relaxed);
            self.seen.blocks.fetch_add(1, Ordering::Relaxed);
        }
        StageStatus::Processed
    }
}

fn chain_with(reader: AecReference, seen: &Arc<Seen>) -> PipelineCommand {
    let len = reader.format().interleaved_samples_for_ms(100);
    let mut chain = TxChain::new();
    assert!(
        chain
            .pre_ns
            .push(Box::new(RefReader {
                reader,
                buf: vec![0.0; len].into_boxed_slice(),
                last: 0,
                seen: Arc::clone(seen),
            }))
            .is_ok()
    );
    PipelineCommand::ReplaceTxChain(Box::new(chain))
}

fn start(aec: Option<AecReferenceConfig>) -> (FakeBackend, Pipeline) {
    let mut backend = FakeBackend::new(FakeConfig {
        signal: FakeSignal::Sine {
            freq_hz: 440.0,
            amplitude: 0.3,
        },
        pacing: FakePacing::RealTime,
        ..FakeConfig::default()
    })
    .unwrap();
    let cfg = PipelineConfig {
        mmcss: false,
        aec_reference: aec,
        ..PipelineConfig::default()
    };
    let p = Pipeline::start(&mut backend, mem_loop(), None, cfg).unwrap();
    (backend, p)
}

#[test]
fn disabled_by_default_gives_no_reader() {
    assert_eq!(PipelineConfig::default().aec_reference, None);
    let (_b, mut p) = start(None);
    assert!(!p.aec_reference_enabled());
    assert!(p.take_aec_reference().is_none());
    assert!(p.renew_aec_reference().is_err());
    p.shutdown();
}

/// Render çıkışı (döngüdeki 440 Hz ton) TX aşamasına sırayla, artan QPC damgasıyla ulaşır;
/// TX zinciri değişince (panik yerine) halka yenilenir ve yeni okuyucu akmaya devam eder.
#[test]
fn rendered_audio_reaches_tx_stage_in_order_and_renews() {
    let (_b, mut p) = start(Some(AecReferenceConfig::default()));
    assert!(p.aec_reference_enabled());
    let reader = p.take_aec_reference().expect("okuyucu");
    assert!(p.take_aec_reference().is_none(), "okuyucu bir kez verilir");
    let seen = Arc::new(Seen::default());
    assert!(p.send(chain_with(reader, &seen)).is_ok());
    assert!(wait_until(T5, || seen.blocks.load(Ordering::Relaxed) > 50));
    assert!(wait_until(T5, || seen.energy_micro.load(Ordering::Relaxed) > 50_000));
    assert_eq!(seen.out_of_order.load(Ordering::Relaxed), 0);

    // Yenileme: eski okuyucu zincirle birlikte düşer (panik yolu ile aynı).
    p.renew_aec_reference().unwrap();
    let reader2 = p.take_aec_reference().expect("yeni okuyucu");
    let seen2 = Arc::new(Seen::default());
    let last_old = seen.last_qpc.load(Ordering::Relaxed);
    assert!(p.send(chain_with(reader2, &seen2)).is_ok());
    assert!(wait_until(T5, || seen2.blocks.load(Ordering::Relaxed) > 50));
    assert_eq!(seen2.out_of_order.load(Ordering::Relaxed), 0);
    assert!(seen2.last_qpc.load(Ordering::Relaxed) > last_old);
    let snap = p.snapshot();
    assert_eq!(snap.tx_restarts + snap.rx_restarts, 0);
    p.collect_returned();
    p.shutdown();
}

/// Tüketici durunca (halka dolar) üretici beklemez; tüketici dönünce taşmadan önceki eski
/// blokların hepsini atar ve en yeni sesten, sırayla sürer.
#[test]
fn stalled_reader_drops_oldest_and_resumes_with_fresh_audio() {
    let cfg = AecReferenceConfig {
        ring_ms: 200,
        max_blocks: 128,
        max_backlog_ms: 30,
    };
    let (_b, mut p) = start(Some(cfg));
    let mut r = p.take_aec_reference().unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.dropped_full_blocks() > 0, "halka dolmadı");
    let fmt = r.format();
    let mut out = vec![0f32; fmt.interleaved_samples_for_ms(100)];
    // İlk okuma taşma öncesi blokları atar.
    let before = r.pending_blocks();
    while r.pop_block(&mut out).is_some() {}
    assert!(
        r.dropped_stale_blocks() as usize >= before.saturating_sub(4),
        "eski bloklar kaldı"
    );
    // Sonra düzenli okuma: blok aralıkları cihaz periyodunu (10 ms) aşmaz, birikim sınırlı.
    let mut prev: Option<u64> = None;
    let mut n = 0;
    let mut max_gap = 0u64;
    let full_before = r.dropped_full_blocks();
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(10));
        assert!(r.pending_samples() <= fmt.interleaved_samples_for_ms(200));
        while let Some(b) = r.pop_block(&mut out) {
            if let Some(q) = prev {
                assert!(b.qpc_100ns > q, "sıra bozuk");
                max_gap = max_gap.max(b.qpc_100ns - q);
            }
            prev = Some(b.qpc_100ns);
            n += 1;
        }
    }
    assert!(n >= 10, "{n}");
    // Yeni taşma olmadıysa referans boşluksuzdur (blok aralığı = render periyodu); yük
    // altında render callback'i gecikebileceğinden aralık yalnız yazdırılır.
    eprintln!(
        "en büyük blok aralığı {} µs, yeni taşma {}",
        max_gap / 10,
        r.dropped_full_blocks() - full_before
    );
    p.shutdown();
}

/// N2: render cihazı yeniden açılınca (yeni referans halkası) denetleyici TX zincir
/// kurucusunu **yeni okuyucuyla** yeniden çağırır ve yeni okuyucu blok alır; eski okuyucu
/// eski (artık beslenmeyen) halkada kalmaz.
#[test]
fn render_reopen_hands_new_reader_to_tx_chain_factory() {
    use std::sync::Mutex;
    use sv_engine::controller::{Controller, TxChainContext};

    let (mut b, p) = start(Some(AecReferenceConfig::default()));
    let seen: Arc<Mutex<Vec<Arc<Seen>>>> = Arc::new(Mutex::new(Vec::new()));
    let with_ref = Arc::new(AtomicU64::new(0));
    let mut c = Controller::new();
    let (s2, w2) = (Arc::clone(&seen), Arc::clone(&with_ref));
    c.set_tx_chain_factory(Box::new(move |ctx: TxChainContext| {
        let reader = ctx.aec_reference?;
        w2.fetch_add(1, Ordering::SeqCst);
        let st = Arc::new(Seen::default());
        s2.lock().unwrap().push(Arc::clone(&st));
        match chain_with(reader, &st) {
            PipelineCommand::ReplaceTxChain(chain) => Some(chain),
            _ => None,
        }
    }))
    .unwrap();
    c.attach(p).unwrap();
    assert_eq!(with_ref.load(Ordering::SeqCst), 1);
    let first = Arc::clone(&seen.lock().unwrap()[0]);
    assert!(wait_until(T5, || first.blocks.load(Ordering::Relaxed) > 20));

    c.reopen(sv_core::audio::Direction::Render, &mut b).unwrap();
    assert!(
        wait_until(T5, || {
            c.poll();
            with_ref.load(Ordering::SeqCst) == 2
        }),
        "render yeniden açılınca TX zinciri yeni okuyucuyla kurulmadı"
    );
    let second = Arc::clone(&seen.lock().unwrap()[1]);
    assert!(
        wait_until(T5, || second.blocks.load(Ordering::Relaxed) > 20),
        "yeni okuyucu blok almıyor"
    );
    assert!(wait_until(T5, || second
        .energy_micro
        .load(Ordering::Relaxed)
        > 50_000));
    assert_eq!(second.out_of_order.load(Ordering::Relaxed), 0);
    assert!(!c.has_pending());
    c.stop_pipeline();
}
