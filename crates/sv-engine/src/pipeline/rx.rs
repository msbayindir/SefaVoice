//! RX çekirdeği: alım ucu → jitter buffer → Opus decode/FEC/PLC → `RxChain` → limiter →
//! tek resampler (hız + kayma) → render halkası.
//!
//! **Render talebiyle sürülür (ADR-006):** [`RxCore::produce`] yalnız render halkası hedef
//! düzeyin altındayken blok üretir; pipeline thread'i yalnız render uyandırma sinyaliyle
//! (`RenderWiring::wake`) çağırır. Serbest zamanlayıcı yoktur; canlılık zaman aşımında
//! yalnız komutlar ve alım kuyruğu işlenir, ses üretilmez.
//!
//! ## Frame süresi uyarlaması (REVIEW T005-B5b, T009)
//! Karşı taraf frame süresini (10 ↔ 20 ms) değiştirebilir. RX, gelen paketin süresini Opus
//! TOC baytından okur ve iki **önceden kurulmuş** jitter buffer ("şerit": 20 ms ve 10 ms)
//! arasında allocation'sız geçer:
//! 1. Yeni süreli ve sıra numarası şimdiye kadarkilerin en yenisi olan ilk paket geçişi
//!    başlatır: hedef şerit sıfırlanır, etkin jitter politikası (`Box` taşınarak) ona geçer,
//!    yeni paketler oraya girer (`recv`).
//! 2. Eski şerit tamponundaki paketler çalınmaya devam eder (`active`); boşalınca çalma yeni
//!    şeride geçer. Yeni şerit bu sürede hedef derinliğe dolduğundan ses kesintisizdir.
//! 3. Geçişten sonra gelen eski süreli **geç** paket (sıra numarası en yeniden eski) atılır.
//!
//! 4. **En kısa bekleme (N7):** son geçişin başlangıcından [`SWITCH_DWELL_US`] (200 ms)
//!    geçmeden yeni geçiş başlatılmaz; o sürede gelen öteki süreli paketler atılır ve
//!    `rx_frame_switch_stray` sayılır (her pakette süre değiştiren eş şeritleri sürekli
//!    sıfırlatamaz). Geçiş kaynaklı sessiz/tamponlama frame'leri
//!    `rx_frame_switch_silence_frames`'te sayılır.
//!
//! `SILENCE` (yüksüz) paketler o anki `recv` şeridine girer. 10/20 ms dışındaki süreler
//! (2,5/5/40/60 ms) `recv` şeridine girer; çözücü fazlasını reddeder → PLC.

use sv_audio_io::processor::{MonotonicClock, RtClock, elapsed_us};
use sv_codec::decoder::{MAX_OUTPUT_SAMPLES, OpusDecoder};
use sv_codec::toc::Toc;
use sv_core::audio::{AudioFrame, BLOCK_10MS, FRAME_20MS, SAMPLES_PER_MS};
use sv_core::net::datagram::{AudioFlags, AudioPacket, Datagram, MAX_DATAGRAM_LEN, parse_datagram};
use sv_core::net::transport::DatagramReceiver;
use sv_core::pipeline::{
    FrameDuration, JitterPolicy, PipelineCommand, Retired, RxChain, RxContext,
};
use sv_dsp_core::limiter::{LimiterConfig, SoftLimiter};
use sv_jitter::buffer::{BufferState, JitterBuffer, JitterConfig, JitterStats, Playout};
use sv_jitter::drift::{DriftConfig, DriftController};
use sv_jitter::policy::FixedPolicy;

use super::PipelineError;
use super::front::{RenderBackEnd, flush_denormals};
use super::metrics::PipelineMetrics;

/// Bir turda alım kuyruğundan en çok çekilen datagram (ağ RX SPSC kapasitesi 16'nın 4 katı;
/// tur süresini sınırlar).
pub const MAX_DATAGRAMS_PER_CYCLE: usize = 64;

/// Bir uyanışta üretilen en çok 10 ms blok (100 ms). Render halkası hedefi bundan küçüktür;
/// sınır yalnız hatalı bir halkaya karşı korumadır.
pub const MAX_BLOCKS_PER_CYCLE: u32 = 10;

/// İki şerit geçişi arasındaki en kısa süre (µs; N7).
pub const SWITCH_DWELL_US: u64 = 200_000;

/// RX'in thread yeniden başlatmalarında korunan durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RxState {
    /// Kullanıcı sağırlaştırdı: yerel oynatma sessiz (jitter/decoder sürer).
    pub deafened: bool,
}

/// RX'in sıcak yol uçları; thread yeniden başlatmalarında korunur.
pub struct RxIo {
    /// Render ucu.
    pub back: Box<RenderBackEnd>,
    /// Datagram alım ucu (SPSC tüketici).
    pub receiver: Box<dyn DatagramReceiver>,
}

impl core::fmt::Debug for RxIo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RxIo")
            .field("back", &self.back)
            .finish_non_exhaustive()
    }
}

/// [`RxCore::apply_command`] sonucu.
#[derive(Debug)]
pub enum RxCommandOutcome {
    /// Uygulandı.
    Applied,
    /// Uygulandı; eski nesne RT dışına geri gönderilmeli.
    Retire(Retired),
    /// RX'e ait değil; olduğu gibi geri verilir.
    NotForRx(PipelineCommand),
    /// Durdurma isteği.
    Shutdown,
}

/// Bir `produce` turunun özeti.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RxCycle {
    /// Alınan datagram.
    pub datagrams: u32,
    /// Üretilen 10 ms blok.
    pub blocks: u32,
}

/// Şerit indeksi: 0 = 20 ms, 1 = 10 ms.
const fn lane_of(frame: FrameDuration) -> usize {
    match frame {
        FrameDuration::Ms20 => 0,
        FrameDuration::Ms10 => 1,
    }
}

const LANE_FRAMES: [FrameDuration; 2] = [FrameDuration::Ms20, FrameDuration::Ms10];

/// Paketin toplam süresi Opus TOC'tan (RFC 6716 §3.1); yalnız 10 ve 20 ms tanınır.
pub fn packet_frame_duration(payload: &[u8]) -> Option<FrameDuration> {
    let toc = Toc::parse(*payload.first()?);
    let frames: u32 = match toc.frame_count_code {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(*payload.get(1)? & 0x3F),
    };
    match u32::from(toc.frame_samples_48k).saturating_mul(frames) {
        480 => Some(FrameDuration::Ms10),
        960 => Some(FrameDuration::Ms20),
        _ => None,
    }
}

fn seq_newer(a: u16, b: u16) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x8000
}

/// İki jitter şeridi ve geçiş durumu (bkz. modül belgesi).
struct Lanes {
    /// [20 ms, 10 ms].
    bufs: [JitterBuffer; 2],
    /// Çalınan şerit.
    active: usize,
    /// Yeni paketlerin girdiği şerit (geçiş sürerken `active`'ten farklı).
    recv: usize,
    /// Etkin olmayan şeritte duran yer tutucu politika (geçişte taşınır; allocation yok).
    spare_policy: Option<Box<dyn JitterPolicy>>,
    /// Görülen en yeni ses paketi sıra numarası.
    highest_seq: Option<u16>,
    /// Son geçişin başladığı an (µs).
    last_switch_us: Option<u64>,
    /// Geçiş başladı, yeni şeritten henüz ses çalınmadı (sessiz frame'ler geçiş kaynaklı).
    switch_silence: bool,
}

impl Lanes {
    fn get(&self, i: usize) -> &JitterBuffer {
        let [a, b] = &self.bufs;
        if i == 0 { a } else { b }
    }

    fn get_mut(&mut self, i: usize) -> &mut JitterBuffer {
        let [a, b] = &mut self.bufs;
        if i == 0 { a } else { b }
    }

    fn active(&self) -> &JitterBuffer {
        self.get(self.active)
    }

    fn active_mut(&mut self) -> &mut JitterBuffer {
        self.get_mut(self.active)
    }

    fn recv(&self) -> &JitterBuffer {
        self.get(self.recv)
    }

    fn recv_mut(&mut self) -> &mut JitterBuffer {
        self.get_mut(self.recv)
    }

    /// Gelen paketin şeridini seçer ve gerekirse geçişi başlatır. RT güvenli.
    fn route(
        &mut self,
        pkt: &AudioPacket<'_>,
        metrics: &PipelineMetrics,
        now_us: u64,
    ) -> Option<usize> {
        let newest = self.highest_seq.is_none_or(|h| seq_newer(pkt.seq, h));
        if newest {
            self.highest_seq = Some(pkt.seq);
        }
        let Some(lane) = packet_frame_duration(pkt.payload).map(lane_of) else {
            return Some(self.recv);
        };
        if lane == self.recv || lane == self.active {
            return Some(lane);
        }
        if !newest {
            // Geçişten sonra gelen eski süreli geç paket: eski ses çalınmaz.
            PipelineMetrics::inc(&metrics.rx_frame_switch_stray);
            return None;
        }
        if self
            .last_switch_us
            .is_some_and(|t| now_us.saturating_sub(t) < SWITCH_DWELL_US)
        {
            // N7: en kısa bekleme dolmadı; öteki süreli paket atılır.
            PipelineMetrics::inc(&metrics.rx_frame_switch_stray);
            return None;
        }
        // Geçiş başlat: hedef şerit sıfırlanır (politikası da), etkin politika taşınır.
        self.get_mut(lane).reset();
        if let Some(spare) = self.spare_policy.take() {
            let active_policy = self.recv_mut().replace_policy(spare);
            let placeholder = self.get_mut(lane).replace_policy(active_policy);
            self.spare_policy = Some(placeholder);
        }
        self.recv = lane;
        self.last_switch_us = Some(now_us);
        self.switch_silence = true;
        PipelineMetrics::inc(&metrics.rx_frame_switches);
        Some(lane)
    }

    /// Geçiş sürüyorsa ve eski şerit boşaldıysa çalmayı yeni şeride geçirir; geçtiyse
    /// yeni frame süresini (örnek) döndürür.
    fn maybe_finish_switch(&mut self) -> Option<usize> {
        if self.active == self.recv {
            return None;
        }
        let old = self.active();
        let drained = old.depth_frames() == 0 || matches!(old.state(), BufferState::Idle);
        if !drained {
            return None;
        }
        self.active_mut().reset();
        self.active = self.recv;
        Some(self.active().frame_samples() as usize)
    }
}

/// RX çekirdeği.
pub struct RxCore {
    lanes: Lanes,
    decoder: OpusDecoder,
    drift: DriftController,
    chain: Box<RxChain>,
    limiter: SoftLimiter,
    recv_buf: Box<[u8; MAX_DATAGRAM_LEN]>,
    pcm: Box<[f32]>,
    pcm_len: usize,
    pcm_pos: usize,
    pcm_concealed: bool,
    pcm_ts: u32,
    peer_ns: bool,
    block: AudioFrame,
    frame_samples: usize,
    clock: MonotonicClock,
    frame_cost_us: u32,
}

impl core::fmt::Debug for RxCore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RxCore")
            .field("pcm_len", &self.pcm_len)
            .field("pcm_pos", &self.pcm_pos)
            .field("frame_samples", &self.frame_samples)
            .finish_non_exhaustive()
    }
}

impl RxCore {
    /// Kurar (RT dışında; libopus ve tamponlar burada ayrılır). Zincir boş başlar.
    pub fn new(
        jitter: JitterConfig,
        policy: Box<dyn JitterPolicy>,
        drift: DriftConfig,
    ) -> Result<Self, PipelineError> {
        let frame_samples = jitter.frame.samples();
        let first = lane_of(jitter.frame);
        let placeholder = || -> Box<dyn JitterPolicy> {
            Box::new(FixedPolicy::new(
                FixedPolicy::DEFAULT_TARGET_MS,
                FixedPolicy::DEFAULT_MAX_EXCESS_MS,
            ))
        };
        let mut policies = [Some(placeholder()), Some(placeholder())];
        if let Some(slot) = policies.get_mut(first) {
            *slot = Some(policy);
        }
        let mut mk = |i: usize| {
            let pol = policies
                .get_mut(i)
                .and_then(Option::take)
                .ok_or(PipelineError::Internal)?;
            let frame = LANE_FRAMES.get(i).copied().ok_or(PipelineError::Internal)?;
            JitterBuffer::new(JitterConfig { frame, ..jitter }, pol)
                .map_err(|_| PipelineError::Config("jitter"))
        };
        let bufs = [mk(0)?, mk(1)?];
        let decoder = OpusDecoder::new().map_err(PipelineError::Codec)?;
        let drift = DriftController::new(drift).map_err(|_| PipelineError::Config("drift"))?;
        let limiter = SoftLimiter::new(LimiterConfig::default())
            .map_err(|_| PipelineError::Config("limiter"))?;
        let block = AudioFrame::silence(BLOCK_10MS).map_err(|_| PipelineError::Internal)?;
        Ok(Self {
            lanes: Lanes {
                bufs,
                active: first,
                recv: first,
                spare_policy: Some(placeholder()),
                highest_seq: None,
                last_switch_us: None,
                switch_silence: false,
            },
            decoder,
            drift,
            chain: Box::new(RxChain::new()),
            limiter,
            recv_buf: Box::new([0; MAX_DATAGRAM_LEN]),
            pcm: vec![0.0; MAX_OUTPUT_SAMPLES.max(FRAME_20MS)].into_boxed_slice(),
            pcm_len: 0,
            pcm_pos: 0,
            pcm_concealed: false,
            pcm_ts: 0,
            peer_ns: false,
            block,
            frame_samples,
            clock: MonotonicClock::new(),
            frame_cost_us: 0,
        })
    }

    /// RX zincirinin gecikmesi (48 kHz örnek).
    pub fn chain_latency_samples(&self) -> u32 {
        self.chain.latency_samples()
    }

    /// Jitter tamponunun anlık derinliği (ms; çalınan şerit).
    pub fn jitter_depth_ms(&self) -> u32 {
        self.lanes.active().depth_ms()
    }

    /// Çalınan şeridin frame süresi.
    pub fn playout_frame(&self) -> FrameDuration {
        LANE_FRAMES
            .get(self.lanes.active)
            .copied()
            .unwrap_or(FrameDuration::Ms20)
    }

    /// Yeni paketlerin girdiği şeridin frame süresi.
    pub fn receive_frame(&self) -> FrameDuration {
        LANE_FRAMES
            .get(self.lanes.recv)
            .copied()
            .unwrap_or(FrameDuration::Ms20)
    }

    /// Komutu uygular. RT güvenli: kutulu nesneler düşürülmez, geri verilir.
    pub fn apply_command(&mut self, cmd: PipelineCommand, state: &mut RxState) -> RxCommandOutcome {
        match cmd {
            PipelineCommand::SetDeafened(d) => {
                state.deafened = d;
                RxCommandOutcome::Applied
            }
            PipelineCommand::ReplaceRxChain(new_chain) => {
                let old = core::mem::replace(&mut self.chain, new_chain);
                RxCommandOutcome::Retire(Retired::RxChain(old))
            }
            PipelineCommand::ReplaceJitterPolicy(p) => {
                // Etkin politika paketlerin girdiği şerittedir.
                let old = self.lanes.recv_mut().replace_policy(p);
                RxCommandOutcome::Retire(Retired::JitterPolicy(old))
            }
            PipelineCommand::Shutdown => RxCommandOutcome::Shutdown,
            other => RxCommandOutcome::NotForRx(other),
        }
    }

    /// Alım kuyruğunu boşaltır (en çok [`MAX_DATAGRAMS_PER_CYCLE`]); ses paketleri jitter
    /// buffer'a, alıcı raporları sayaçlara. RT güvenli. Canlılık zaman aşımında da çağrılır
    /// (ağ kuyruğu taşmasın); ses üretmez.
    pub fn drain_network(&mut self, io: &mut RxIo, metrics: &PipelineMetrics, now_us: u64) -> u32 {
        let mut n = 0u32;
        for _ in 0..MAX_DATAGRAMS_PER_CYCLE {
            let Some(len) = io.receiver.try_recv(&mut self.recv_buf) else {
                break;
            };
            n = n.saturating_add(1);
            let bytes = self.recv_buf.get(..len).unwrap_or(&[]);
            match parse_datagram(bytes) {
                Ok(Datagram::Audio(pkt)) => {
                    if let Some(lane) = self.lanes.route(&pkt, metrics, now_us) {
                        let _ = self.lanes.get_mut(lane).push(&pkt, now_us);
                    }
                }
                Ok(Datagram::ReceiverReport { report, .. }) => metrics.store_peer_report(&report),
                Err(_) => PipelineMetrics::inc(&metrics.rx_bad_datagrams),
            }
        }
        if n > 0 {
            PipelineMetrics::add(&metrics.rx_datagrams, u64::from(n));
        }
        n
    }

    /// Render halkası hedefin altındayken 10 ms bloklar üretir (en çok
    /// [`MAX_BLOCKS_PER_CYCLE`]). Yalnız render uyandırmasıyla çağrılır. RT güvenli.
    pub fn produce(
        &mut self,
        io: &mut RxIo,
        state: &RxState,
        metrics: &PipelineMetrics,
        now_us: u64,
    ) -> u32 {
        let mut blocks = 0u32;
        while blocks < MAX_BLOCKS_PER_CYCLE && io.back.wants_more() {
            let t0 = self.clock.now_100ns();
            let new_frame = self.pcm_pos >= self.pcm_len;
            if new_frame {
                self.next_frame(metrics, now_us);
            }
            let start = self.pcm_pos;
            let end = start.saturating_add(BLOCK_10MS).min(self.pcm_len);
            {
                let dst = self.block.as_mut_slice();
                dst.fill(0.0);
                if let (Some(src), Some(d)) = (
                    self.pcm.get(start..end),
                    dst.get_mut(..end.saturating_sub(start)),
                ) {
                    d.copy_from_slice(src);
                }
            }
            self.pcm_pos = start.saturating_add(BLOCK_10MS);
            let ts = self.pcm_ts.wrapping_add(start as u32);
            self.block.set_timestamp(ts);
            if state.deafened {
                self.block.as_mut_slice().fill(0.0);
            } else {
                let ctx = RxContext {
                    timestamp: ts,
                    concealed: self.pcm_concealed,
                    peer_ns_applied: self.peer_ns,
                };
                let _ = self.chain.process(&mut self.block, &ctx);
                // N1: çözücü/PLC/zincir çıkışındaki ≈1e-34 değerler limiter ve resampler'da
                // subnormal olur (RX turu ≈ 20× yavaşlar). Tek nokta: limiter ve resampler'a
                // giren her blok buradan geçer (sağır yolu zaten tam sıfırdır).
                let _ = flush_denormals(self.block.as_mut_slice());
                let _ = self.limiter.process(self.block.as_mut_slice());
            }
            match io.back.push_block(self.block.as_slice()) {
                Ok(dropped) => {
                    if dropped > 0 {
                        PipelineMetrics::add(&metrics.rx_render_dropped, dropped as u64);
                    }
                }
                Err(_) => PipelineMetrics::inc(&metrics.rx_decode_errors),
            }
            self.update_drift(io);
            blocks = blocks.saturating_add(1);
            self.frame_cost_us = self
                .frame_cost_us
                .saturating_add(elapsed_us(t0, self.clock.now_100ns()));
            if self.pcm_pos >= self.pcm_len {
                metrics.rx_hist.record(self.frame_cost_us);
                self.frame_cost_us = 0;
            }
        }
        if blocks > 0 {
            PipelineMetrics::add(&metrics.rx_blocks, u64::from(blocks));
        }
        self.mirror_stats(metrics);
        blocks
    }

    /// Jitter buffer'dan bir frame çeker ve `pcm`'e çözer.
    fn next_frame(&mut self, metrics: &PipelineMetrics, now_us: u64) {
        if let Some(fs) = self.lanes.maybe_finish_switch() {
            self.frame_samples = fs;
        }
        let fs = self.frame_samples;
        self.pcm_pos = 0;
        self.pcm_len = fs;
        let switching = self.lanes.switch_silence;
        let settled = self.lanes.active == self.lanes.recv;
        let mut played = false;
        let (res, concealed, ts) = {
            let Some(out) = self.pcm.get_mut(..fs) else {
                self.pcm_len = 0;
                return;
            };
            match self.lanes.active_mut().pop(now_us) {
                Playout::Idle | Playout::Buffering => {
                    if switching {
                        PipelineMetrics::inc(&metrics.rx_frame_switch_silence_frames);
                    }
                    out.fill(0.0);
                    (Ok(fs), false, self.pcm_ts.wrapping_add(fs as u32))
                }
                Playout::Silence { timestamp, .. } => {
                    out.fill(0.0);
                    (Ok(fs), false, timestamp)
                }
                Playout::Packet {
                    timestamp,
                    flags,
                    payload,
                    ..
                } => {
                    played = settled;
                    self.peer_ns = flags.contains(AudioFlags::NS_APPLIED);
                    (
                        Self::decode_into(&mut self.decoder, payload, out, fs),
                        false,
                        timestamp,
                    )
                }
                Playout::Fec {
                    timestamp,
                    next_payload,
                    ..
                } => (self.decoder.decode_fec(next_payload, out), true, timestamp),
                Playout::Conceal { timestamp, .. } => (self.decoder.conceal(out), true, timestamp),
            }
        };
        if played {
            self.lanes.switch_silence = false;
        }
        self.pcm_ts = ts;
        self.pcm_concealed = concealed;
        match res {
            Ok(n) if n >= fs => {}
            Ok(n) => {
                // Kısa çıktı: kalan sessizlik (süre sabit kalır).
                if let Some(rest) = self.pcm.get_mut(n..fs) {
                    rest.fill(0.0);
                }
            }
            Err(_) => {
                PipelineMetrics::inc(&metrics.rx_decode_errors);
                if let Some(out) = self.pcm.get_mut(..fs) {
                    let ok = self.decoder.conceal(out).is_ok();
                    if !ok {
                        out.fill(0.0);
                    }
                }
                self.pcm_concealed = true;
            }
        }
        PipelineMetrics::inc(&metrics.rx_frames);
    }

    /// Kayma denetimi (blok başına, ADR-006): RX tamponlaması = jitter derinliği + çözülmüş
    /// ama henüz çalınmamış örnekler; hedef = jitter hedefi + yarım frame (çözülmüş kuyruğun
    /// ortalaması; T003 `drift_sim` modeliyle aynı). Yalnız oynatma sürerken güncellenir.
    fn update_drift(&mut self, io: &mut RxIo) {
        if !self.lanes.active().is_playing() || self.lanes.active != self.lanes.recv {
            // Geçiş sırasında derinlik iki şeride bölünür; denetleyici bekler.
            return;
        }
        let pending = self.pcm_len.saturating_sub(self.pcm_pos);
        let depth =
            f64::from(self.lanes.active().depth_ms()) + (pending as f64) / (SAMPLES_PER_MS as f64);
        let half_frame_ms = (self.frame_samples as f64) / (2.0 * SAMPLES_PER_MS as f64);
        let target = f64::from(self.lanes.active().target_delay_ms()) + half_frame_ms;
        let ratio = self.drift.update(
            depth,
            target,
            (BLOCK_10MS as f64) / f64::from(sv_core::audio::SAMPLE_RATE_HZ),
        );
        let _ = io.back.set_relative_ratio(ratio);
    }

    /// Paketi çözer; çıktı frame süresinden uzunsa (karşı taraf farklı süre gönderdi) ilk
    /// `fs` örnek kullanılır. `out` en az `fs` uzunluğundadır.
    fn decode_into(
        decoder: &mut OpusDecoder,
        payload: &[u8],
        out: &mut [f32],
        fs: usize,
    ) -> Result<usize, sv_core::error::CodecError> {
        // `pcm` MAX_OUTPUT_SAMPLES uzunluğunda; ama yalnız ilk `fs` dilim ödünç alındı.
        // Daha uzun paket `OPUS_BUFFER_TOO_SMALL` ile reddedilir → PLC.
        decoder.decode(payload, out).map(|n| n.min(fs))
    }

    fn mirror_stats(&self, metrics: &PipelineMetrics) {
        use core::sync::atomic::Ordering::Relaxed;
        let recv = self.lanes.recv();
        let s = sum_stats(&self.lanes.get(0).stats(), &self.lanes.get(1).stats());
        metrics.rx_received.store(s.received, Relaxed);
        metrics.rx_rejected.store(s.rejected, Relaxed);
        metrics.rx_played.store(s.played, Relaxed);
        metrics.rx_late.store(s.late, Relaxed);
        metrics.rx_concealed.store(s.concealed, Relaxed);
        metrics.rx_fec_recovered.store(s.fec_recovered, Relaxed);
        metrics.rx_silence_frames.store(s.silence_frames, Relaxed);
        metrics
            .rx_overflow_dropped
            .store(s.overflow_dropped, Relaxed);
        metrics.rx_rebuffers.store(s.rebuffers, Relaxed);
        metrics.rx_resyncs.store(s.resyncs, Relaxed);
        metrics.jitter_us.store(recv.stats().jitter_us, Relaxed);
        metrics
            .jitter_target_ms
            .store(recv.target_delay_ms(), Relaxed);
        metrics
            .jitter_depth_ms
            .store(self.lanes.active().depth_ms(), Relaxed);
        metrics
            .rx_frame_ms
            .store(self.playout_frame().millis(), Relaxed);
        let milli = (self.drift.correction_ppm() * 1000.0) as i64;
        metrics.drift_milli_ppm.store(milli, Relaxed);
    }
}

/// İki şeridin birikimli sayaçlarının toplamı.
fn sum_stats(a: &JitterStats, b: &JitterStats) -> JitterStats {
    JitterStats {
        received: a.received.saturating_add(b.received),
        accepted: a.accepted.saturating_add(b.accepted),
        rejected: a.rejected.saturating_add(b.rejected),
        late: a.late.saturating_add(b.late),
        duplicate: a.duplicate.saturating_add(b.duplicate),
        out_of_range: a.out_of_range.saturating_add(b.out_of_range),
        resyncs: a.resyncs.saturating_add(b.resyncs),
        played: a.played.saturating_add(b.played),
        fec_recovered: a.fec_recovered.saturating_add(b.fec_recovered),
        concealed: a.concealed.saturating_add(b.concealed),
        silence_frames: a.silence_frames.saturating_add(b.silence_frames),
        overflow_dropped: a.overflow_dropped.saturating_add(b.overflow_dropped),
        overflow_skipped: a.overflow_skipped.saturating_add(b.overflow_skipped),
        rebuffers: a.rebuffers.saturating_add(b.rebuffers),
        max_depth_frames: a.max_depth_frames.max(b.max_depth_frames),
        jitter_us: a.jitter_us.max(b.jitter_us),
    }
}
