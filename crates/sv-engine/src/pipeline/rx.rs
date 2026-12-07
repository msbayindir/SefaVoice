//! RX çekirdeği: alım ucu → jitter buffer → Opus decode/FEC/PLC → `RxChain` → limiter →
//! tek resampler (hız + kayma) → render halkası.
//!
//! **Render talebiyle sürülür (ADR-006):** [`RxCore::produce`] yalnız render halkası hedef
//! düzeyin altındayken blok üretir; pipeline thread'i yalnız render uyandırma sinyaliyle
//! (`RenderWiring::wake`) çağırır. Serbest zamanlayıcı yoktur; canlılık zaman aşımında
//! yalnız komutlar ve alım kuyruğu işlenir, ses üretilmez.

use sv_audio_io::processor::{MonotonicClock, RtClock, elapsed_us};
use sv_codec::decoder::{MAX_OUTPUT_SAMPLES, OpusDecoder};
use sv_core::audio::{AudioFrame, BLOCK_10MS, FRAME_20MS, SAMPLES_PER_MS};
use sv_core::net::datagram::{AudioFlags, Datagram, MAX_DATAGRAM_LEN, parse_datagram};
use sv_core::net::transport::DatagramReceiver;
use sv_core::pipeline::{JitterPolicy, PipelineCommand, Retired, RxChain, RxContext};
use sv_dsp_core::limiter::{LimiterConfig, SoftLimiter};
use sv_jitter::buffer::{JitterBuffer, JitterConfig, Playout};
use sv_jitter::drift::{DriftConfig, DriftController};

use super::PipelineError;
use super::front::RenderBackEnd;
use super::metrics::PipelineMetrics;

/// Bir turda alım kuyruğundan en çok çekilen datagram (ağ RX SPSC kapasitesi 16'nın 4 katı;
/// tur süresini sınırlar).
pub const MAX_DATAGRAMS_PER_CYCLE: usize = 64;

/// Bir uyanışta üretilen en çok 10 ms blok (100 ms). Render halkası hedefi bundan küçüktür;
/// sınır yalnız hatalı bir halkaya karşı korumadır.
pub const MAX_BLOCKS_PER_CYCLE: u32 = 10;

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

/// RX çekirdeği.
pub struct RxCore {
    jitter: JitterBuffer,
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
        let jitter =
            JitterBuffer::new(jitter, policy).map_err(|_| PipelineError::Config("jitter"))?;
        let decoder = OpusDecoder::new().map_err(PipelineError::Codec)?;
        let drift = DriftController::new(drift).map_err(|_| PipelineError::Config("drift"))?;
        let limiter = SoftLimiter::new(LimiterConfig::default())
            .map_err(|_| PipelineError::Config("limiter"))?;
        let block = AudioFrame::silence(BLOCK_10MS).map_err(|_| PipelineError::Internal)?;
        Ok(Self {
            jitter,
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

    /// Jitter tamponunun anlık derinliği (ms).
    pub fn jitter_depth_ms(&self) -> u32 {
        self.jitter.depth_ms()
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
                let old = self.jitter.replace_policy(p);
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
                    let _ = self.jitter.push(&pkt, now_us);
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
        let fs = self.frame_samples;
        self.pcm_pos = 0;
        self.pcm_len = fs;
        let (res, concealed, ts) = {
            let Some(out) = self.pcm.get_mut(..fs) else {
                self.pcm_len = 0;
                return;
            };
            match self.jitter.pop(now_us) {
                Playout::Idle | Playout::Buffering => {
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
        if !self.jitter.is_playing() {
            return;
        }
        let pending = self.pcm_len.saturating_sub(self.pcm_pos);
        let depth = f64::from(self.jitter.depth_ms()) + (pending as f64) / (SAMPLES_PER_MS as f64);
        let half_frame_ms = (self.frame_samples as f64) / (2.0 * SAMPLES_PER_MS as f64);
        let target = f64::from(self.jitter.target_delay_ms()) + half_frame_ms;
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
        let s = self.jitter.stats();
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
        metrics.jitter_us.store(s.jitter_us, Relaxed);
        metrics
            .jitter_target_ms
            .store(self.jitter.target_delay_ms(), Relaxed);
        metrics
            .jitter_depth_ms
            .store(self.jitter.depth_ms(), Relaxed);
        let milli = (self.drift.correction_ppm() * 1000.0) as i64;
        metrics.drift_milli_ppm.store(milli, Relaxed);
    }
}
