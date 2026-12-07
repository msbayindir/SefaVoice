//! Pipeline testleri için deterministik simülasyon: thread'siz sahte cihazlar, bellek içi
//! datagram bağı (sim saatiyle gecikme, tohumlu kayıp), TX/RX çekirdekleri. Gerçek zaman ya
//! da ağ kullanılmaz; aynı tohum → aynı sonuç.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sv_audio_io::fake::{FakeCaptureDevice, FakeRenderDevice, FakeSignal, RenderTap};
use sv_audio_io::processor::rt_section;
use sv_audio_io::ring::{CapturePolicy, capture_ring, render_ring};
use sv_audio_io::stats::StreamMetrics;
use sv_core::audio::{CaptureWiring, DeviceFormat, RenderWiring, SampleFormat};
use sv_core::net::datagram::{AudioFlags, Datagram, MAX_DATAGRAM_LEN, parse_datagram};
use sv_core::net::transport::{DatagramReceiver, DatagramSender, SendOutcome};
use sv_core::pipeline::{EncoderParams, PipelineCommand, PttConfig};
use sv_core::signal::WakeSignal;
use sv_engine::pipeline::rx::{RxCommandOutcome, RxCore, RxIo, RxState};
use sv_engine::pipeline::tx::{TxCommandOutcome, TxCore, TxIo, TxState};
use sv_engine::pipeline::{CaptureFrontEnd, PipelineMetrics, RenderBackEnd, WakingCaptureSink};
use sv_jitter::buffer::JitterConfig;
use sv_jitter::drift::DriftConfig;
use sv_jitter::policy::FixedPolicy;

pub const fn fmt(rate: u32, channels: u16, sf: SampleFormat) -> DeviceFormat {
    DeviceFormat {
        sample_rate_hz: rate,
        channels,
        sample_format: sf,
    }
}

pub const F48_MONO: DeviceFormat = fmt(48_000, 1, SampleFormat::F32);
pub const F48_STEREO: DeviceFormat = fmt(48_000, 2, SampleFormat::F32);

/// Uyandırma sayacı + bekleyen bayrağı (thread'siz).
#[derive(Debug, Default)]
pub struct FlagWake {
    pending: AtomicBool,
    pub count: AtomicU64,
}

impl FlagWake {
    pub fn take(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}

impl WakeSignal for FlagWake {
    fn wake(&self) {
        self.pending.store(true, Ordering::Release);
        self.count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Gönderilen datagramın özeti (bağ kaydı).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentInfo {
    pub seq: u16,
    pub ts: u32,
    pub silence: bool,
    pub fec: bool,
    pub ns: bool,
    pub payload_len: usize,
    pub datagram_len: usize,
    pub dropped: bool,
    pub at_us: u64,
}

/// Hedefli düşürme: `true` dönerse paket düşer.
pub type DropFn = fn(&SentInfo, u64) -> bool;

#[derive(Clone, Copy)]
pub struct LinkConfig {
    pub delay_ms: u32,
    pub loss: f64,
    pub seed: u64,
    pub drop: Option<DropFn>,
    /// `true`: gönderim ucu hep `DroppedFull` döndürür (ağ tüketicisi durmuş).
    pub full: bool,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            delay_ms: 20,
            loss: 0.0,
            seed: 7,
            drop: None,
            full: false,
        }
    }
}

struct Slot {
    at_us: u64,
    len: usize,
    buf: [u8; MAX_DATAGRAM_LEN],
}

pub struct SimSender {
    q: rtrb::Producer<Slot>,
    log: rtrb::Producer<SentInfo>,
    clock: Arc<AtomicU64>,
    cfg: Arc<std::sync::Mutex<LinkConfig>>,
    rng: u64,
    n: u64,
}

pub struct SimReceiver {
    q: rtrb::Consumer<Slot>,
    clock: Arc<AtomicU64>,
}

fn xorshift(s: &mut u64) -> f64 {
    let mut x = *s;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *s = x;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

impl DatagramSender for SimSender {
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
        let cfg = *self.cfg.lock().unwrap();
        if datagram.is_empty() || datagram.len() > MAX_DATAGRAM_LEN {
            return SendOutcome::Rejected;
        }
        if cfg.full {
            return SendOutcome::DroppedFull;
        }
        let now = self.clock.load(Ordering::Acquire);
        let Ok(Datagram::Audio(p)) = parse_datagram(datagram) else {
            return SendOutcome::Rejected;
        };
        let mut info = SentInfo {
            seq: p.seq,
            ts: p.timestamp,
            silence: p.flags.contains(AudioFlags::SILENCE),
            fec: p.flags.contains(AudioFlags::FEC),
            ns: p.flags.contains(AudioFlags::NS_APPLIED),
            payload_len: p.payload.len(),
            datagram_len: datagram.len(),
            dropped: false,
            at_us: now,
        };
        let idx = self.n;
        self.n += 1;
        let random_loss = cfg.loss > 0.0 && xorshift(&mut self.rng) < cfg.loss;
        let targeted = cfg.drop.is_some_and(|f| f(&info, idx));
        info.dropped = random_loss || targeted;
        let _ = self.log.push(info);
        if info.dropped {
            return SendOutcome::Queued;
        }
        let mut slot = Slot {
            at_us: now + u64::from(cfg.delay_ms) * 1000,
            len: datagram.len(),
            buf: [0; MAX_DATAGRAM_LEN],
        };
        slot.buf[..datagram.len()].copy_from_slice(datagram);
        match self.q.push(slot) {
            Ok(()) => SendOutcome::Queued,
            Err(_) => SendOutcome::DroppedFull,
        }
    }
}

impl DatagramReceiver for SimReceiver {
    fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
        let now = self.clock.load(Ordering::Acquire);
        let due = self.q.peek().ok().is_some_and(|s| s.at_us <= now);
        if !due {
            return None;
        }
        let s = self.q.pop().ok()?;
        out[..s.len].copy_from_slice(&s.buf[..s.len]);
        Some(s.len)
    }
}

pub struct SimLink {
    pub sender: SimSender,
    pub receiver: SimReceiver,
    pub log: rtrb::Consumer<SentInfo>,
    pub cfg: Arc<std::sync::Mutex<LinkConfig>>,
}

pub fn sim_link(clock: Arc<AtomicU64>, cfg: LinkConfig) -> SimLink {
    let (qp, qc) = rtrb::RingBuffer::new(512);
    let (lp, lc) = rtrb::RingBuffer::new(1 << 18);
    let cfg = Arc::new(std::sync::Mutex::new(cfg));
    let seed = cfg.lock().unwrap().seed.max(1);
    SimLink {
        sender: SimSender {
            q: qp,
            log: lp,
            clock: Arc::clone(&clock),
            cfg: Arc::clone(&cfg),
            rng: seed,
            n: 0,
        },
        receiver: SimReceiver { q: qc, clock },
        log: lc,
        cfg,
    }
}

#[derive(Clone)]
pub struct SimConfig {
    pub cap_fmt: DeviceFormat,
    pub ren_fmt: DeviceFormat,
    pub cap_drift_ppm: i32,
    pub ren_drift_ppm: i32,
    pub signal: FakeSignal,
    pub link: LinkConfig,
    pub params: EncoderParams,
    pub ptt: PttConfig,
    pub render_target_ms: u32,
    pub jitter_target_ms: u32,
    pub tap_seconds: u32,
    /// Susturma açılış kesimi (T005-D1) sim saatiyle etkin mi. Sahte yakalama damgası
    /// `k × 100 000` (100 ns), sim saati `k` adımda aynı değeri verir: taban uyuşur.
    pub privacy_cut: bool,
}

/// Sim saatini 100 ns olarak veren kesim saati (sahte yakalama damgasıyla aynı taban).
pub struct SimCutClock(pub Arc<AtomicU64>);

impl sv_audio_io::processor::RtClock for SimCutClock {
    fn now_100ns(&self) -> u64 {
        self.0.load(Ordering::Acquire) * 10
    }
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            cap_fmt: F48_MONO,
            ren_fmt: F48_MONO,
            cap_drift_ppm: 0,
            ren_drift_ppm: 0,
            signal: FakeSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.3,
            },
            link: LinkConfig::default(),
            params: EncoderParams::default(),
            ptt: PttConfig::default(),
            render_target_ms: 20,
            jitter_target_ms: 40,
            tap_seconds: 20,
            privacy_cut: true,
        }
    }
}

/// Tek yön (A yakalama → B render) simülasyonu; adım 10 ms.
pub struct SimCall {
    pub tx: TxCore,
    pub tx_io: TxIo,
    pub tx_state: TxState,
    pub rx: RxCore,
    pub rx_io: RxIo,
    pub rx_state: RxState,
    pub metrics: Arc<PipelineMetrics>,
    pub cap: FakeCaptureDevice,
    pub ren: FakeRenderDevice,
    pub tap: RenderTap,
    pub tx_wake: Arc<FlagWake>,
    pub rx_wake: Arc<FlagWake>,
    pub net_wake: Arc<FlagWake>,
    pub now_us: u64,
    pub clock: Arc<AtomicU64>,
    pub log: rtrb::Consumer<SentInfo>,
    pub link_cfg: Arc<std::sync::Mutex<LinkConfig>>,
    /// `true`: TX çekirdeği çalışmaz (thread takıldı); yakalama sürer.
    pub tx_stalled: bool,
    pub ren_fmt: DeviceFormat,
    pub retired: usize,
    pub ren_metrics: Arc<StreamMetrics>,
}

impl SimCall {
    pub fn new(cfg: SimConfig) -> Self {
        let clock = Arc::new(AtomicU64::new(0));
        let link = sim_link(Arc::clone(&clock), cfg.link);
        let metrics = Arc::new(PipelineMetrics::new(10_000, 10_000));

        let tx_wake = Arc::new(FlagWake::default());
        let (cp, cc) = capture_ring(&cfg.cap_fmt, 200, CapturePolicy::default()).unwrap();
        let mut front = CaptureFrontEnd::new(cc, cfg.cap_fmt).unwrap();
        if cfg.privacy_cut {
            front.set_cut_clock(Box::new(SimCutClock(Arc::clone(&clock))));
        }
        let cap = FakeCaptureDevice::new(
            cfg.cap_fmt,
            10,
            cfg.cap_drift_ppm,
            cfg.signal.clone(),
            CaptureWiring {
                sink: Box::new(WakingCaptureSink::new(cp, tx_wake.clone(), &front)),
            },
            Arc::new(StreamMetrics::new(10_000)),
        )
        .unwrap();

        let rx_wake = Arc::new(FlagWake::default());
        let (rp, rc) = render_ring(&cfg.ren_fmt, 200).unwrap();
        let back = RenderBackEnd::new(rp, cfg.ren_fmt, cfg.render_target_ms, 5_000).unwrap();
        let ren_metrics = Arc::new(StreamMetrics::new(10_000));
        let mut ren = FakeRenderDevice::new(
            cfg.ren_fmt,
            10,
            cfg.ren_drift_ppm,
            RenderWiring {
                source: Box::new(rc),
                wake: rx_wake.clone(),
                wake_below_ms: cfg.render_target_ms,
                reference: None,
            },
            Arc::clone(&ren_metrics),
        )
        .unwrap();
        let tap_len = cfg
            .ren_fmt
            .interleaved_samples_for_ms(cfg.tap_seconds * 1000 + 1000);
        let tap = ren.attach_tap(tap_len);

        let net_wake = Arc::new(FlagWake::default());
        let tx_state = TxState::new(cfg.params, cfg.ptt);
        let tx = TxCore::new(&tx_state).unwrap();
        let tx_io = TxIo {
            front: Box::new(front),
            sender: Box::new(link.sender),
            net_wake: Some(net_wake.clone() as Arc<dyn WakeSignal>),
        };
        let rx = RxCore::new(
            JitterConfig::default(),
            Box::new(FixedPolicy::new(
                cfg.jitter_target_ms,
                FixedPolicy::DEFAULT_MAX_EXCESS_MS,
            )),
            DriftConfig::default(),
        )
        .unwrap();
        let rx_io = RxIo {
            back: Box::new(back),
            receiver: Box::new(link.receiver),
        };
        Self {
            tx,
            tx_io,
            tx_state,
            rx,
            rx_io,
            rx_state: RxState::default(),
            metrics,
            cap,
            ren,
            tap,
            tx_wake,
            rx_wake,
            net_wake,
            now_us: 0,
            clock,
            log: link.log,
            link_cfg: link.cfg,
            tx_stalled: false,
            ren_fmt: cfg.ren_fmt,
            retired: 0,
            ren_metrics,
        }
    }

    /// 10 ms ilerler. Sıcak yol `rt_section` içindedir (testler `AllocDisabler` kurar).
    pub fn step(&mut self) {
        let Self {
            tx,
            tx_io,
            tx_state,
            rx,
            rx_io,
            rx_state,
            metrics,
            cap,
            ren,
            tx_wake,
            rx_wake,
            now_us,
            clock,
            tx_stalled,
            ..
        } = self;
        rt_section(|| {
            cap.run_period();
            if tx_wake.take() && !*tx_stalled {
                let _ = tx.process(tx_io, tx_state, metrics);
            }
            *now_us += 10_000;
            clock.store(*now_us, Ordering::Release);
            ren.run_period(*now_us * 10);
            // Ağ kuyruğu her turda boşaltılır; ses yalnız render uyandırmasıyla üretilir.
            let _ = rx.drain_network(rx_io, metrics, *now_us);
            if rx_wake.take() {
                let _ = rx.produce(rx_io, rx_state, metrics, *now_us);
            }
        });
    }

    pub fn run_ms(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.step();
        }
    }

    pub fn tx_cmd(&mut self, cmd: PipelineCommand) {
        match self
            .tx
            .apply_command(cmd, &mut self.tx_state, &self.metrics)
        {
            TxCommandOutcome::Applied => {}
            TxCommandOutcome::Retire(r) => {
                drop(r);
                self.retired += 1;
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    pub fn rx_cmd(&mut self, cmd: PipelineCommand) {
        match self.rx.apply_command(cmd, &mut self.rx_state) {
            RxCommandOutcome::Applied => {}
            RxCommandOutcome::Retire(r) => {
                drop(r);
                self.retired += 1;
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Render çıkışının (kanal 0) tamamı.
    pub fn drain_tap(&mut self) -> Vec<f32> {
        let ch = usize::from(self.ren_fmt.channels);
        let mut out = Vec::new();
        let mut i = 0usize;
        while let Ok(v) = self.tap.pop() {
            if i.is_multiple_of(ch) {
                out.push(v);
            }
            i += 1;
        }
        out
    }

    pub fn sent(&mut self) -> Vec<SentInfo> {
        let mut v = Vec::new();
        while let Ok(s) = self.log.pop() {
            v.push(s);
        }
        v
    }

    pub fn set_link(&self, f: impl FnOnce(&mut LinkConfig)) {
        f(&mut self.link_cfg.lock().unwrap());
    }
}

/// Goertzel: `freq` bileşeninin genliği (tam kovada sinüs genliğine eşit).
pub fn tone_amplitude(x: &[f32], rate: f64, freq: f64) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    let w = 2.0 * std::f64::consts::PI * freq / rate;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &v in x {
        let s0 = f64::from(v) + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
    2.0 * power.max(0.0).sqrt() / x.len() as f64
}

/// `f0 ± span` Hz aralığında (0,25 Hz adım) en güçlü bileşenin düzeyi: kayma düzeltmesi
/// (±%0,5) tonu bir Goertzel kovasından fazla kaydırabilir.
pub fn peak_tone(x: &[f32], rate: f64, f0: f64, span: f64) -> (f64, f64) {
    let mut best = (f0, 0.0);
    let steps = (span * 8.0) as i64;
    for k in -steps..=steps {
        let f = f0 + k as f64 * 0.125;
        let a = tone_amplitude(x, rate, f);
        if a > best.1 {
            best = (f, a);
        }
    }
    best
}

pub fn rms(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64).sqrt()
}

/// Ardışık `win` örneklik pencerelerin RMS'i.
pub fn window_rms(x: &[f32], win: usize) -> Vec<f64> {
    x.chunks(win).map(rms).collect()
}

/// Tohumlu beyaz gürültü (tel bitrate testleri: sinüs Opus'ta çok ucuz kodlanır).
pub fn noise(seconds: u32, rate: u32, amplitude: f32, seed: u64) -> Arc<[f32]> {
    let mut s = seed.max(1);
    (0..(seconds * rate))
        .map(|_| ((xorshift(&mut s) * 2.0 - 1.0) as f32) * amplitude)
        .collect::<Vec<_>>()
        .into()
}

/// Konuşma benzeri işaret: 300–3000 Hz arası birkaç sinüsün genlik modülasyonlu toplamı.
pub fn speechlike(seconds: u32, rate: u32, seed: u64) -> Arc<[f32]> {
    let mut s = seed.max(1);
    let n = (seconds * rate) as usize;
    let freqs = [220.0, 470.0, 910.0, 1_730.0, 2_650.0];
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / f64::from(rate);
        let env = 0.5 + 0.5 * (2.0 * std::f64::consts::PI * 3.0 * t).sin();
        let mut v = 0.0;
        for (k, f) in freqs.iter().enumerate() {
            v += (2.0 * std::f64::consts::PI * f * t + k as f64).sin() / (k as f64 + 1.0);
        }
        v += (xorshift(&mut s) * 2.0 - 1.0) * 0.1;
        out.push((v * env * 0.15) as f32);
    }
    out.into()
}

/// Thread'ler arası bellek içi datagram ucu (gecikmesiz, sınırlı; dolunca yeni atılır).
pub struct MemSender {
    q: rtrb::Producer<Slot>,
    pub bytes: Arc<AtomicU64>,
    pub packets: Arc<AtomicU64>,
}

pub struct MemReceiver {
    q: rtrb::Consumer<Slot>,
}

impl DatagramSender for MemSender {
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
        if datagram.is_empty() || datagram.len() > MAX_DATAGRAM_LEN {
            return SendOutcome::Rejected;
        }
        let mut slot = Slot {
            at_us: 0,
            len: datagram.len(),
            buf: [0; MAX_DATAGRAM_LEN],
        };
        slot.buf[..datagram.len()].copy_from_slice(datagram);
        match self.q.push(slot) {
            Ok(()) => {
                self.bytes
                    .fetch_add(datagram.len() as u64, Ordering::Relaxed);
                self.packets.fetch_add(1, Ordering::Relaxed);
                SendOutcome::Queued
            }
            Err(_) => SendOutcome::DroppedFull,
        }
    }
}

impl DatagramReceiver for MemReceiver {
    fn try_recv(&mut self, out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
        let s = self.q.pop().ok()?;
        out[..s.len].copy_from_slice(&s.buf[..s.len]);
        Some(s.len)
    }
}

/// Tek yönlü bellek içi bağ.
pub fn mem_link(capacity: usize) -> (MemSender, MemReceiver) {
    let (p, c) = rtrb::RingBuffer::new(capacity);
    (
        MemSender {
            q: p,
            bytes: Arc::new(AtomicU64::new(0)),
            packets: Arc::new(AtomicU64::new(0)),
        },
        MemReceiver { q: c },
    )
}

/// Kendine dönen kanal (A'nın TX'i A'nın RX'ine).
pub fn mem_loop() -> sv_core::net::transport::DatagramChannels {
    let (s, r) = mem_link(64);
    sv_core::net::transport::DatagramChannels {
        sender: Box::new(s),
        receiver: Box::new(r),
    }
}

/// İki uç arasında çapraz kanal çifti (A→B, B→A).
pub fn mem_pair() -> (
    sv_core::net::transport::DatagramChannels,
    sv_core::net::transport::DatagramChannels,
) {
    let (s_ab, r_ab) = mem_link(64);
    let (s_ba, r_ba) = mem_link(64);
    (
        sv_core::net::transport::DatagramChannels {
            sender: Box::new(s_ab),
            receiver: Box::new(r_ba),
        },
        sv_core::net::transport::DatagramChannels {
            sender: Box::new(s_ba),
            receiver: Box::new(r_ab),
        },
    )
}

/// Koşul gerçekleşene kadar 5 ms aralıkla bekler.
pub fn wait_until(timeout: std::time::Duration, mut f: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if f() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Render tap'inin tamamı (kanal 0).
pub fn drain_tap(tap: &mut RenderTap, channels: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Ok(v) = tap.pop() {
        if i.is_multiple_of(channels) {
            out.push(v);
        }
        i += 1;
    }
    out
}
