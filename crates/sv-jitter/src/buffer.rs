//! Sabit kapasiteli sıra/zaman damgası halkası. Sahibi: T003; uyarlama eklemeleri T009.
//!
//! **Model (ADR-006):** RX pipeline'ı render talebiyle sürülür; her frame periyodunda bir kez
//! [`JitterBuffer::pop`] çağrılır. Zaman dışarıdan verilir (`arrival_us`, `now_us`: yerel
//! monoton µs; testlerde sahte saat). Tampon duvar saatine bakmaz.
//!
//! - İlk paket (ya da yeniden eşleme) oynatma konumunu sabitler; oynatma, o paketin varışından
//!   [`JitterPolicy::target_delay_ms`] sonra başlar (sabit hedef gecikme).
//! - Her `pop` bir frame ilerler ve şunlardan birini döndürür ([`Playout`]): paket, FEC
//!   (frame N eksik, N+1 tamponda ve `FEC` bayraklı), PLC (eksik, FEC yok), sessizlik
//!   (`SILENCE` bayraklı paketten sonraki boşluk: **kayıp sayılmaz, PLC çalışmaz**).
//! - Geç (oynatılmış ya da gizlenmiş konuma ait) ve yinelenen paketler atılır; yeniden
//!   sıralanan paketler kendi yuvalarına yerleşir.
//! - **Taşma:** gecikmenin ölçüsü **açıklıktır** ([`JitterBuffer::depth_frames`]: oynatma
//!   konumundan en uzak tamponlu pakete sıra farkı; politikaya ve kayma denetleyicisine bu
//!   verilir). Taşma kararı **etkin açıklıkla** verilir ([`JitterBuffer::effective_depth_frames`]:
//!   en uzak paket, ikinci en uzaktan birden fazla ilerideyse sayılmaz — tek bir "gelecek" sıra
//!   numaralı paket oynatmayı ileri itemez, T003-D3). Etkin açıklık hedef + fazlalığı aşarsa
//!   ([`PlayoutAdjust::Accelerate`]) en eski konumlar atlanır, ta ki açıklık hedef + 1 frame'e
//!   inene dek (T003'te bir frame fazla atılıyordu, T003-D5). Gerçek paket yalnız bekleyen paket
//!   sayısı ([`JitterBuffer::buffered_frames`]) hedefi aşarken atılır; **boş delikler her zaman
//!   atlanır** (yüksek kayıpta gecikme hedefe geri çekilir, T003-D1). Tarama pop başına bir kez
//!   yapılır (T003-D5). Ses biriktirilmez.
//! - **Genişletme (T009, yalnız politika `Decelerate` derse):** tampon boşken ve politika
//!   hedefin altında olduğumuzu söylerken pop konumu ilerletmez, PLC frame'i döndürür
//!   ([`Playout::Conceal`], `concealed` sayılmaz; [`TimeScaleStats::stretched`]). Böylece
//!   gecikme adımında geç kalacak paketler kendi konumlarında çalınır. Beklenen paket gelince
//!   eklenen gecikme kalıcıdır; paket gelmezse (gerçek kayıp) biriken genişletme kredisi
//!   sonraki boş konumları sessizce atlayarak geri alınır (kayıp bir kez gizlenmiş olur,
//!   [`TimeScaleStats::stretch_absorbed`]). [`FixedPolicy`](crate::policy::FixedPolicy)
//!   varsayılanları hiç `Decelerate` demez: sabit davranış değişmez. Sürekli konuşmada
//!   küçültme kayma denetleyicisinin (±%0.5) ve taşma kuralının işidir.
//! - Ardışık [`JitterConfig::max_conceal_frames`] kayıptan sonra tampon boşsa akış durmuş
//!   sayılır: `Idle`'a dönülür, sonraki paket yeniden tamponlanır.
//!
//! **Kayıp `SILENCE` paketi (gönderici susmada sıra numarasını artırmıyor):** son paket
//! kaybolursa tampon bunu kayıp sanıp PLC çalar. Yeni konuşmanın kırpılmaması için:
//! 1. *`Idle`'a dönüşte* taban, sesi gerçekten çıkışa verilen son frame'e (paket, `SILENCE`
//!    yuvası, FEC ya da taşmada bilinçli atlanan) geri çekilir; yalnız gizlenen (hiç
//!    çalınmamış) son koşu — en çok `max_conceal_frames` konum — yeni çapaya açılır.
//! 2. *Gizleme koşusu sırasında* (oynatılıyor, tampon boş, son pop'lar kayıp) gelen paket,
//!    çıkışa verilen son frame'den yeniyse ve zaman damgası sıra numarasının gerektirdiğinden
//!    en az bir frame ileri sıçramışsa yeni konuşma sayılır ve yeniden eşlenir.
//!
//! Aynı sıra uzayında (göndericinin sıra numarası keyfî sıçramadığı sürece) çıkışa verilmiş
//! frame'ler ve gerisi "geç"tir: oynatılmış ses yeniden çalınmaz (yinelenen/yeniden oynatılan
//! paketler `Late`/`Duplicate`). Yeniden eşlemeden sonra eski sıra uzayından gelen kopyalar
//! için bu garanti yoktur (yeni uzayın tabanına göre değerlendirilirler). **Dürüst sınır:**
//! (a) `Idle`'dan sonra, eski akışın gizlenmiş konumlarından birine ait gerçekten gecikmiş bir
//! paket gelirse hiç çalınmamış ama bayat bir frame çapa olur (en çok `max_conceal_frames`
//! geride; tekrar değildir). Oynatma başlamadan açıklığı taşma eşiğini aşan daha yeni bir
//! paket gelirse çapa o pakete taşınır: bayat paketler ve aradaki konumlar taşmada atılmış
//! sayılır (`overflow_dropped`/`overflow_skipped`), sonradan gelen bayat paketler `Late`'tir;
//! bayat paket taze çapadan sonra gelirse çapayı eşiği aşacak kadar geri alamaz (`Late`).
//! Eşik aşılmazsa (ya da oynatma başladıysa) bayat frame çalınır. (b) Zaman damgası susmada
//! ilerlemiyorsa ve susma `max_conceal_frames`'ten kısaysa yeni konuşmanın gizlenmiş
//! konumlara düşen ilk paketleri hâlâ `Late` atılır (kural 2 zaman damgası sıçramasına
//! dayanır). (c) Yeni konuşma tampon boşalmadan (susma < hedef gecikme) başlarsa zaman
//! damgası tutarsız ilk paketler `TimestampMismatch` ile atılır; tampon boşalıp gizleme
//! başlayınca kural 2 devreye girer.
//!
//! **Güvenlik:** yük uzunluğu ≤ [`MAX_OPUS_PAYLOAD`]; sıra farkı kapasiteyle, zaman damgası
//! sıra numarasıyla tutarlılıkla denetlenir. Tüm bellek kurulumda ayrılır; kötü niyetli
//! girdi belleği büyütemez, panik üretemez (`tests/no_alloc.rs`, özellik testleri).
//!
//! ```
//! use sv_core::net::datagram::{AudioFlags, AudioPacket};
//! use sv_jitter::buffer::{JitterBuffer, JitterConfig, Playout};
//! use sv_jitter::policy::FixedPolicy;
//!
//! let mut jb = JitterBuffer::new(JitterConfig::default(), Box::new(FixedPolicy::new(40, 60)))
//!     .unwrap();
//! let payload = [0xF8u8, 0x01];
//! for seq in 0u16..3 {
//!     let p = AudioPacket {
//!         flags: AudioFlags::empty(),
//!         seq,
//!         timestamp: u32::from(seq) * 960,
//!         payload: &payload,
//!     };
//!     jb.push(&p, u64::from(seq) * 20_000);
//! }
//! assert!(matches!(jb.pop(30_000), Playout::Buffering)); // hedef: 40 ms
//! assert!(matches!(jb.pop(40_000), Playout::Packet { seq: 0, .. }));
//! ```

// Ağdan gelen alanlarla çalışır: dizin/aritmetik panik yolu yok.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use core::fmt;

use sv_core::net::datagram::{
    AudioFlags, AudioPacket, MAX_OPUS_PAYLOAD, seq_delta, timestamp_delta,
};
use sv_core::pipeline::{ArrivalSample, FrameDuration, JitterPolicy, PlayoutAdjust};

/// Kapasite alt sınırı (frame).
pub const MIN_CAPACITY_FRAMES: usize = 4;
/// Kapasite üst sınırı (frame); 20 ms'de ≈ 20 s.
pub const MAX_CAPACITY_FRAMES: usize = 1024;
/// Varsayılan kapasite (frame); 20 ms'de 1.28 s (en büyük uyarlamalı hedef 200 ms + pay).
pub const DEFAULT_CAPACITY_FRAMES: usize = 64;

/// `Idle` ya da sessizlik boşluğunda bu kadar ardışık "geç" paketten sonra akış yeniden
/// eşlenir (göndericinin sıra numarası büyük bir sıçrama yaptıysa takılı kalmamak için).
pub const RESYNC_AFTER_LATE_PACKETS: u16 = 50;

/// Tampon yapılandırması.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitterConfig {
    /// Halka kapasitesi (frame); 2'nin kuvveti, [`MIN_CAPACITY_FRAMES`]..=[`MAX_CAPACITY_FRAMES`].
    pub capacity_frames: usize,
    /// Frame süresi (göndericiyle aynı olmalı; değişirse tampon yeniden kurulur — T009).
    pub frame: FrameDuration,
    /// Tampon boşken bu kadar ardışık kayıptan sonra `Idle`'a dönülür (≥ 1).
    pub max_conceal_frames: u16,
}

impl Default for JitterConfig {
    fn default() -> Self {
        Self {
            capacity_frames: DEFAULT_CAPACITY_FRAMES,
            frame: FrameDuration::Ms20,
            // 200 ms: libopus PLC bu sürede zaten sessizliğe söner.
            max_conceal_frames: 10,
        }
    }
}

/// Yapılandırma hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// Kapasite 2'nin kuvveti değil ya da aralık dışında.
    #[error("jitter: capacity must be a power of two in 4..=1024 frames")]
    Capacity,
    /// `max_conceal_frames` sıfır.
    #[error("jitter: max_conceal_frames must be at least 1")]
    MaxConceal,
}

/// Paket reddi nedeni.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectReason {
    /// Yük [`MAX_OPUS_PAYLOAD`]'dan büyük.
    PayloadTooLarge,
    /// Boş yük, `SILENCE` bayrağı yok.
    EmptyPayload,
    /// Zaman damgası sıra numarasıyla tutarsız.
    TimestampMismatch,
}

/// [`JitterBuffer::push`] sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushOutcome {
    /// Tampona alındı.
    Accepted,
    /// Akış bu paketle yeniden eşlendi (sessizlik boşluğundan sonra yeni konuşma ya da
    /// büyük sıra sıçraması ya da oynatma başlamadan bayat çapanın atlanması); paket tampona
    /// alındı.
    Resynced,
    /// Oynatma konumunun gerisinde: atıldı.
    Late,
    /// Aynı sıra numarası zaten tamponda: atıldı.
    Duplicate,
    /// Kapasitenin ötesinde: atıldı.
    OutOfRange,
    /// Geçersiz: atıldı.
    Rejected(RejectReason),
}

/// Bir frame periyodunda ne çalınacağı. Yükler tampona ödünç bağlıdır (kopya yok).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Playout<'a> {
    /// Henüz paket yok ya da akış durdu: sessizlik çal (kayıp değil).
    Idle,
    /// Hedef gecikme dolmadı: sessizlik çal (kayıp değil).
    Buffering,
    /// Paketi çöz.
    Packet {
        /// Sıra numarası.
        seq: u16,
        /// 48 kHz zaman damgası.
        timestamp: u32,
        /// Bayraklar (`NS_APPLIED` → `RxContext::peer_ns_applied`).
        flags: AudioFlags,
        /// Opus yükü (1..=1275 B).
        payload: &'a [u8],
    },
    /// Frame eksik; bir sonraki paketin LBRR'ından kurtar (`decode_fec(next_payload)`).
    Fec {
        /// Eksik frame'in sıra numarası.
        seq: u16,
        /// Eksik frame'in zaman damgası.
        timestamp: u32,
        /// Bir sonraki paketin yükü (o paket sonraki `pop`'ta ayrıca çözülür).
        next_payload: &'a [u8],
    },
    /// Frame eksik, FEC yok: PLC (`conceal`).
    Conceal {
        /// Eksik frame'in sıra numarası.
        seq: u16,
        /// Eksik frame'in zaman damgası.
        timestamp: u32,
    },
    /// `SILENCE` boşluğu (DTX/susturma): sessizlik çal, PLC çalıştırma, kayıp sayma.
    Silence {
        /// Sıra numarası.
        seq: u16,
        /// Zaman damgası.
        timestamp: u32,
    },
}

impl fmt::Debug for Playout<'_> {
    /// Ses içeriği loglanmaz: yalnızca yük uzunluğu.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Idle => f.write_str("Idle"),
            Self::Buffering => f.write_str("Buffering"),
            Self::Packet {
                seq,
                timestamp,
                flags,
                payload,
            } => f
                .debug_struct("Packet")
                .field("seq", seq)
                .field("timestamp", timestamp)
                .field("flags", flags)
                .field("payload_len", &payload.len())
                .finish(),
            Self::Fec {
                seq,
                timestamp,
                next_payload,
            } => f
                .debug_struct("Fec")
                .field("seq", seq)
                .field("timestamp", timestamp)
                .field("next_payload_len", &next_payload.len())
                .finish(),
            Self::Conceal { seq, timestamp } => f
                .debug_struct("Conceal")
                .field("seq", seq)
                .field("timestamp", timestamp)
                .finish(),
            Self::Silence { seq, timestamp } => f
                .debug_struct("Silence")
                .field("seq", seq)
                .field("timestamp", timestamp)
                .finish(),
        }
    }
}

/// Birikimli istatistikler (alıcı raporu ve `CallMetrics` için).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JitterStats {
    /// Biçimi geçerli gelen paket.
    pub received: u64,
    /// Tampona alınan paket (yeniden eşlemeler dahil).
    pub accepted: u64,
    /// Geçersiz paket.
    pub rejected: u64,
    /// Geç gelip atılan paket.
    pub late: u64,
    /// Yinelenen paket.
    pub duplicate: u64,
    /// Kapasitenin ötesinde gelen paket.
    pub out_of_range: u64,
    /// Yeniden eşleme sayısı.
    pub resyncs: u64,
    /// Çözülmek üzere verilen paket.
    pub played: u64,
    /// FEC ile kurtarılan frame.
    pub fec_recovered: u64,
    /// PLC ile gizlenen frame.
    pub concealed: u64,
    /// Sessizlik boşluğu frame'i (kayıp değil).
    pub silence_frames: u64,
    /// Taşmada atılan gerçek paket (en eski; yalnız dolu yuvalar).
    pub overflow_dropped: u64,
    /// Taşmada atlanan oynatma konumu: atılan paketler + aradaki boş (kayıp) konumlar.
    pub overflow_skipped: u64,
    /// Akış durup `Idle`'a dönme sayısı.
    pub rebuffers: u64,
    /// Görülen en büyük derinlik (frame).
    pub max_depth_frames: u32,
    /// RFC 3550 varış jitter tahmini (µs).
    pub jitter_us: u32,
}

impl JitterStats {
    /// Kayıp frame (FEC + PLC).
    pub const fn lost(&self) -> u64 {
        self.fec_recovered.saturating_add(self.concealed)
    }
}

/// Zaman ölçekleme sayaçları (T009). [`JitterStats`]'tan ayrıdır: o yapı `sv-engine`'de alan
/// alan kopyalanır (sözleşme değişikliği gerektirmeden eklendi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TimeScaleStats {
    /// Tampon boşken konum ilerletilmeden çalınan genişletme (PLC) frame'i. Kayıp sayılmaz
    /// ([`JitterStats::concealed`]'a girmez); gecikmeyi bir frame büyütür.
    pub stretched: u64,
    /// Sonradan kayıp olduğu anlaşılan ve önceki genişletme frame'iyle zaten gizlenmiş olan
    /// konum (ses üretmeden atlandı; [`JitterStats::concealed`]'a eklenir).
    pub stretch_absorbed: u64,
    /// Yüksek kayıpta (T003-D1) açıklık eşiği aşılınca ses üretmeden atlanan boş konum.
    pub holes_skipped: u64,
}

impl TimeScaleStats {
    /// Genişletmenin gecikmeye net etkisi (frame): genişletilen − kayba dönüşen.
    pub const fn net_stretch_frames(&self) -> u64 {
        self.stretched.saturating_sub(self.stretch_absorbed)
    }
}

/// Tek geçişlik halka taraması sonucu (T003-D5).
#[derive(Debug, Clone, Copy, Default)]
struct SpanScan {
    /// Oynatma konumundan itibaren dolu yuva sayısı.
    buffered: u32,
    /// En uzak paket (frame, +1).
    far: u32,
    /// İkinci en uzak paket (frame, +1).
    second: u32,
}

impl SpanScan {
    /// Taşma kararı için açıklık (T003-D3): tek bir "gelecek" paket açıklığı büyütmez. İki ya da
    /// daha çok paket varken `min(en uzak, ikinci en uzak + 1)`; olağan akışta en uzakla aynıdır.
    /// Tek paketle 0 (taşma kararı verilmez).
    fn effective(&self) -> u32 {
        if self.buffered >= 2 {
            self.far.min(self.second.saturating_add(1))
        } else {
            0
        }
    }
}

/// Tampon durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferState {
    /// Paket yok.
    Idle,
    /// Hedef gecikme bekleniyor; oynatma `start_at_us`'de başlar.
    Buffering {
        /// Oynatmanın başlayacağı yerel zaman (µs).
        start_at_us: u64,
    },
    /// Oynatılıyor.
    Playing,
}

#[derive(Clone)]
struct Slot {
    occupied: bool,
    seq: u16,
    timestamp: u32,
    flags: AudioFlags,
    len: u16,
    data: [u8; MAX_OPUS_PAYLOAD],
}

impl Slot {
    const EMPTY: Self = Self {
        occupied: false,
        seq: 0,
        timestamp: 0,
        flags: AudioFlags::empty(),
        len: 0,
        data: [0; MAX_OPUS_PAYLOAD],
    };

    fn payload(&self) -> &[u8] {
        self.data.get(..usize::from(self.len)).unwrap_or(&[])
    }
}

/// Sabit kapasiteli jitter buffer.
pub struct JitterBuffer {
    slots: Box<[Slot]>,
    mask: usize,
    capacity: i32,
    frame_samples: u32,
    frame_ms: u32,
    max_conceal: u16,
    policy: Box<dyn JitterPolicy>,
    state: BufferState,
    next_seq: u16,
    next_ts: u32,
    /// Bu sıra numarası ve gerisi "geç"tir (çalınan ya da gizlenen son frame).
    floor_seq: Option<u16>,
    /// Sesi gerçekten çıkışa verilen (paket, `SILENCE` yuvası, FEC) ya da taşmada bilinçli
    /// atlanan son sıra numarası. Bunun gerisi asla yeniden çalınmaz.
    heard_seq: Option<u16>,
    /// `Idle`'a dönüşte gizlenen son konum. Taban–bu konum arası hiç çalınmamış ama bayat
    /// olabilir (kural 1); yalnız oynatma başlayana kadar anlamlıdır (`Buffering`).
    stale_window_end: Option<u16>,
    in_silence: bool,
    consecutive_missing: u16,
    consecutive_late: u16,
    last_arrival: Option<(u64, u32)>,
    jitter_q4: u64,
    stats: JitterStats,
    /// Konum ilerletmeden çalınan genişletme (PLC) frame'i sayısı, son gerçek oynatmadan beri
    /// (T009). Sonradan delik çıkan konumlar bu krediyle ses üretmeden atlanır.
    stretch_credit: u16,
    time_scale: TimeScaleStats,
}

impl fmt::Debug for JitterBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JitterBuffer")
            .field("capacity", &self.capacity)
            .field("frame_samples", &self.frame_samples)
            .field("state", &self.state)
            .field("next_seq", &self.next_seq)
            .field("in_silence", &self.in_silence)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl JitterBuffer {
    /// Tamponu kurar; tüm bellek burada ayrılır (RT dışında çağrılır).
    pub fn new(config: JitterConfig, policy: Box<dyn JitterPolicy>) -> Result<Self, ConfigError> {
        let cap = config.capacity_frames;
        if !cap.is_power_of_two() || !(MIN_CAPACITY_FRAMES..=MAX_CAPACITY_FRAMES).contains(&cap) {
            return Err(ConfigError::Capacity);
        }
        if config.max_conceal_frames == 0 {
            return Err(ConfigError::MaxConceal);
        }
        let capacity = i32::try_from(cap).map_err(|_| ConfigError::Capacity)?;
        let frame_samples =
            u32::try_from(config.frame.samples()).map_err(|_| ConfigError::Capacity)?;
        Ok(Self {
            slots: vec![Slot::EMPTY; cap].into_boxed_slice(),
            mask: cap.wrapping_sub(1),
            capacity,
            frame_samples,
            frame_ms: config.frame.millis(),
            max_conceal: config.max_conceal_frames,
            policy,
            state: BufferState::Idle,
            next_seq: 0,
            next_ts: 0,
            floor_seq: None,
            heard_seq: None,
            stale_window_end: None,
            in_silence: false,
            consecutive_missing: 0,
            consecutive_late: 0,
            last_arrival: None,
            jitter_q4: 0,
            stats: JitterStats::default(),
            stretch_credit: 0,
            time_scale: TimeScaleStats::default(),
        })
    }

    /// Gelen ses paketini tampona koyar. `arrival_us`: yerel monoton varış zamanı (µs).
    /// Allocation yapmaz.
    pub fn push(&mut self, packet: &AudioPacket<'_>, arrival_us: u64) -> PushOutcome {
        let len = packet.payload.len();
        if len > MAX_OPUS_PAYLOAD {
            return self.reject(RejectReason::PayloadTooLarge);
        }
        let silence = packet.flags.contains(AudioFlags::SILENCE);
        if len == 0 && !silence {
            return self.reject(RejectReason::EmptyPayload);
        }
        self.stats.received = self.stats.received.saturating_add(1);
        self.policy.on_arrival(&ArrivalSample {
            seq: packet.seq,
            timestamp: packet.timestamp,
            arrival_us,
            silence,
        });
        self.update_jitter(arrival_us, packet.timestamp);

        // Kayıp `SILENCE` paketinden sonra yeni konuşma (gizleme koşusu sırasında).
        if self.is_talkspurt_resume(packet) {
            self.consecutive_late = 0;
            // Gizlenen konumlar hiç çalınmadı: taban, çıkışa verilen son frame'e iner.
            self.floor_seq = self.heard_seq;
            return self.resync(packet, arrival_us);
        }

        // Oynatılmış/gizlenmiş konuma ait paket geçtir.
        let mut force_resync = false;
        if let Some(floor) = self.floor_seq
            && seq_delta(packet.seq, floor) <= 0
        {
            self.consecutive_late = self.consecutive_late.saturating_add(1);
            let may_resync =
                self.state == BufferState::Idle || (self.in_silence && self.is_playing());
            if may_resync && self.consecutive_late >= RESYNC_AFTER_LATE_PACKETS {
                force_resync = true;
            } else {
                self.stats.late = self.stats.late.saturating_add(1);
                return PushOutcome::Late;
            }
        }
        self.consecutive_late = 0;

        if force_resync {
            return self.resync(packet, arrival_us);
        }
        if self.state == BufferState::Idle {
            self.anchor(packet, arrival_us);
            return PushOutcome::Accepted;
        }

        let d = i32::from(seq_delta(packet.seq, self.next_seq));
        let ts_ok = self.timestamp_consistent(packet.timestamp, d);
        if self.in_silence && self.is_playing() && (!(0..self.capacity).contains(&d) || !ts_ok) {
            // Sessizlik boşluğundan sonra yeni konuşma: konum yeniden eşlenir (kayıp değil).
            return self.resync(packet, arrival_us);
        }
        if ts_ok && (1..self.capacity).contains(&d) && self.anchor_is_stale(d) {
            return self.reanchor_past_stale(packet, d, arrival_us);
        }
        if d < 0 {
            // Yalnız tamponlama sırasında: yeniden sıralanmış erken paket, çapayı geri alır
            // (gizlenmiş penceredeki bayat paket açıklığı taşırıyorsa geri almaz: DÜŞÜK-B).
            let back = d.unsigned_abs();
            let span = self.depth_frames().saturating_add(back);
            let buffering = matches!(self.state, BufferState::Buffering { .. });
            if buffering
                && ts_ok
                && i64::from(span) <= i64::from(self.capacity)
                && !self.is_stale_rollback(packet.seq, span)
            {
                self.next_seq = packet.seq;
                self.next_ts = packet.timestamp;
                return self.store(packet);
            }
            self.stats.late = self.stats.late.saturating_add(1);
            return PushOutcome::Late;
        }
        if d >= self.capacity {
            self.stats.out_of_range = self.stats.out_of_range.saturating_add(1);
            return PushOutcome::OutOfRange;
        }
        if !ts_ok {
            return self.reject(RejectReason::TimestampMismatch);
        }
        self.store(packet)
    }

    /// Bir frame periyodu ilerler ve ne çalınacağını döndürür. `now_us`: yerel monoton zaman
    /// (µs). Render talebiyle, frame başına bir kez çağrılır. Allocation yapmaz.
    pub fn pop(&mut self, now_us: u64) -> Playout<'_> {
        match self.state {
            BufferState::Idle => return Playout::Idle,
            BufferState::Buffering { start_at_us } => {
                if now_us < start_at_us {
                    return Playout::Buffering;
                }
                self.state = BufferState::Playing;
                self.stale_window_end = None;
            }
            BufferState::Playing => {}
        }

        let scan = self.scan();
        self.stats.max_depth_frames = self.stats.max_depth_frames.max(scan.far);
        // Taşma: gecikmenin ölçüsü açıklıktır (kayıplı ağda dolu yuva sayısı gecikmeyi eksik
        // gösterir); tek bir "gelecek" paket açıklığa sayılmaz (T003-D3).
        let mut buffered = scan.buffered;
        let effective = scan.effective();
        if self.exceeds_span(effective) {
            buffered = self.drop_to_target(effective, buffered);
        }
        // T009: önceki genişletme frame'leri bu konumları zaten gizledi; arkada paket varken
        // baştaki delikler ses üretmeden atlanır (gecikme geri alınır, PLC sayısı = kayıp).
        while self.stretch_credit > 0 && buffered > 0 && !self.in_silence && !self.head_present() {
            self.stretch_credit = self.stretch_credit.saturating_sub(1);
            let seq = self.next_seq;
            self.floor_seq = Some(seq);
            self.consecutive_missing = self.consecutive_missing.saturating_add(1);
            self.stats.concealed = self.stats.concealed.saturating_add(1);
            self.time_scale.stretch_absorbed = self.time_scale.stretch_absorbed.saturating_add(1);
            self.next_seq = seq.wrapping_add(1);
            self.next_ts = self.next_ts.wrapping_add(self.frame_samples);
        }
        // T009 genişletme (NetEq "expand" benzeri): tampon tamamen boş ve politika daha çok
        // gecikme istiyorsa (`Decelerate`) konum ilerletilmeden PLC çalınır. Paket gecikmişse
        // geldiğinde çalınır (gecikme büyüdü); kaybolmuşsa yukarıdaki kural konumu atlar.
        if buffered == 0 && self.may_stretch() {
            self.stretch_credit = self.stretch_credit.saturating_add(1);
            self.time_scale.stretched = self.time_scale.stretched.saturating_add(1);
            return Playout::Conceal {
                seq: self.next_seq,
                timestamp: self.next_ts,
            };
        }

        let seq = self.next_seq;
        let ts = self.next_ts;
        let idx = self.slot_index(seq);
        self.next_seq = seq.wrapping_add(1);
        self.next_ts = ts.wrapping_add(self.frame_samples);

        let hit = self
            .slots
            .get(idx)
            .is_some_and(|s| s.occupied && s.seq == seq);
        if hit {
            let (flags, len) = match self.slots.get_mut(idx) {
                Some(slot) => {
                    slot.occupied = false;
                    (slot.flags, slot.len)
                }
                None => (AudioFlags::empty(), 0),
            };
            self.floor_seq = Some(seq);
            self.heard_seq = Some(seq);
            self.consecutive_missing = 0;
            // Genişletmeyle beklenen paket geldi: eklenen gecikme kalıcıdır.
            self.stretch_credit = 0;
            self.in_silence = flags.contains(AudioFlags::SILENCE);
            if len == 0 {
                self.stats.silence_frames = self.stats.silence_frames.saturating_add(1);
                return Playout::Silence { seq, timestamp: ts };
            }
            self.stats.played = self.stats.played.saturating_add(1);
            let payload = self.slots.get(idx).map_or(&[][..], Slot::payload);
            return Playout::Packet {
                seq,
                timestamp: ts,
                flags,
                payload,
            };
        }

        if self.in_silence {
            self.stats.silence_frames = self.stats.silence_frames.saturating_add(1);
            return Playout::Silence { seq, timestamp: ts };
        }

        // Kayıp: FEC dene → PLC (ADR-004: FEC için N+1 tamponda olmalı).
        self.floor_seq = Some(seq);
        self.consecutive_missing = self.consecutive_missing.saturating_add(1);
        let next = seq.wrapping_add(1);
        let next_idx = self.slot_index(next);
        let fec = self.slots.get(next_idx).is_some_and(|s| {
            s.occupied && s.seq == next && s.len > 0 && s.flags.contains(AudioFlags::FEC)
        });
        if self.consecutive_missing >= self.max_conceal && self.depth_frames() == 0 {
            // Akış durdu: sonraki paket yeniden tamponlanır. Gizlenen (hiç çalınmamış) konumlar
            // yeni çapaya açılır: taban, çıkışa verilen son frame'e geri çekilir (ORTA-1).
            self.state = BufferState::Idle;
            self.stretch_credit = 0;
            self.stats.rebuffers = self.stats.rebuffers.saturating_add(1);
            self.floor_seq = Some(self.idle_floor(seq));
            self.stale_window_end = Some(seq);
        }
        if fec {
            self.heard_seq = Some(seq);
            self.stats.fec_recovered = self.stats.fec_recovered.saturating_add(1);
            let next_payload = self.slots.get(next_idx).map_or(&[][..], Slot::payload);
            Playout::Fec {
                seq,
                timestamp: ts,
                next_payload,
            }
        } else {
            self.stats.concealed = self.stats.concealed.saturating_add(1);
            Playout::Conceal { seq, timestamp: ts }
        }
    }

    /// Oynatma konumundan en uzak tamponlu pakete kadar frame sayısı (0: boş).
    pub fn depth_frames(&self) -> u32 {
        self.scan().far
    }

    /// Oynatma konumundan itibaren tamponda bekleyen (dolu yuva) frame sayısı. Taşma
    /// kararı buna göre verilir: tek bir "çok ileri" paket birikim sayılmaz.
    pub fn buffered_frames(&self) -> u32 {
        self.scan().buffered
    }

    /// Taşma kararında kullanılan açıklık (frame): tek bir "gelecek" paket sayılmaz (T003-D3).
    pub fn effective_depth_frames(&self) -> u32 {
        self.scan().effective()
    }

    /// Zaman ölçekleme sayaçları (T009).
    pub const fn time_scale_stats(&self) -> TimeScaleStats {
        self.time_scale
    }

    /// Derinlik (ms).
    pub fn depth_ms(&self) -> u32 {
        self.frames_to_ms(self.depth_frames())
    }

    /// Politikanın hedef gecikmesi (ms).
    pub fn target_delay_ms(&self) -> u32 {
        self.policy.target_delay_ms()
    }

    /// Birikimli istatistikler (jitter tahmini dahil).
    pub fn stats(&self) -> JitterStats {
        let mut s = self.stats;
        s.jitter_us = u32::try_from(self.jitter_q4 >> 4).unwrap_or(u32::MAX);
        s
    }

    /// Durum.
    pub const fn state(&self) -> BufferState {
        self.state
    }

    /// Oynatılıyor mu.
    pub fn is_playing(&self) -> bool {
        self.state == BufferState::Playing
    }

    /// Frame süresi.
    pub const fn frame_samples(&self) -> u32 {
        self.frame_samples
    }

    /// Tamponu boşaltır ve `Idle`'a döner (yeniden bağlanma, akış yeniden açılışı).
    /// İstatistikler korunur. Allocation yapmaz.
    pub fn reset(&mut self) {
        self.clear_slots();
        self.state = BufferState::Idle;
        self.floor_seq = None;
        self.heard_seq = None;
        self.stale_window_end = None;
        self.in_silence = false;
        self.consecutive_missing = 0;
        self.consecutive_late = 0;
        self.last_arrival = None;
        self.stretch_credit = 0;
        self.policy.reset();
    }

    /// Politikayı değiştirir; eskisini döndürür (çağıran RT dışında düşürür: `Retired`).
    pub fn replace_policy(&mut self, policy: Box<dyn JitterPolicy>) -> Box<dyn JitterPolicy> {
        core::mem::replace(&mut self.policy, policy)
    }

    // --- iç ---

    fn reject(&mut self, reason: RejectReason) -> PushOutcome {
        self.stats.rejected = self.stats.rejected.saturating_add(1);
        PushOutcome::Rejected(reason)
    }

    fn slot_index(&self, seq: u16) -> usize {
        usize::from(seq) & self.mask
    }

    fn frames_to_ms(&self, frames: u32) -> u32 {
        frames.saturating_mul(self.frame_ms)
    }

    fn timestamp_consistent(&self, timestamp: u32, seq_d: i32) -> bool {
        let expected = i64::from(seq_d).saturating_mul(i64::from(self.frame_samples));
        i64::from(timestamp_delta(timestamp, self.next_ts)) == expected
    }

    /// Tek geçişte dolu yuva sayısı, en uzak ve ikinci en uzak paket (T003-D5: pop başına
    /// birden çok O(kapasite) tarama yerine bir tarama).
    fn scan(&self) -> SpanScan {
        let mut s = SpanScan::default();
        for slot in self.slots.iter().filter(|s| s.occupied) {
            let d = seq_delta(slot.seq, self.next_seq);
            if d >= 0 {
                let ahead = u32::from(d.unsigned_abs()).saturating_add(1);
                s.buffered = s.buffered.saturating_add(1);
                if ahead > s.far {
                    s.second = s.far;
                    s.far = ahead;
                } else if ahead > s.second {
                    s.second = ahead;
                }
            }
        }
        s
    }

    /// Oynatma konumundaki paket tamponda mı.
    fn head_present(&self) -> bool {
        let seq = self.next_seq;
        self.slots
            .get(self.slot_index(seq))
            .is_some_and(|s| s.occupied && s.seq == seq)
    }

    /// T009: tampon boşken konum ilerletmeden genişletme yapılabilir mi? Yalnız oynatılırken,
    /// sessizlik dışında, ses duyulmuşken ve politika şu ana kadarki genişletmeye rağmen hâlâ
    /// `Decelerate` diyorsa (genişletme hedefle sınırlı; `FixedPolicy` varsayılanı hiç demez).
    fn may_stretch(&self) -> bool {
        if !self.is_playing() || self.in_silence || self.heard_seq.is_none() {
            return false;
        }
        if i32::from(self.stretch_credit) >= self.capacity {
            return false;
        }
        let stretched_ms = self.frames_to_ms(u32::from(self.stretch_credit));
        self.policy.playout_adjust(stretched_ms) == PlayoutAdjust::Decelerate
    }

    fn clear_slots(&mut self) {
        for slot in self.slots.iter_mut() {
            slot.occupied = false;
        }
    }

    fn anchor(&mut self, packet: &AudioPacket<'_>, arrival_us: u64) {
        self.clear_slots();
        self.next_seq = packet.seq;
        self.next_ts = packet.timestamp;
        self.in_silence = false;
        self.consecutive_missing = 0;
        self.stretch_credit = 0;
        let delay_us = u64::from(self.policy.target_delay_ms()).saturating_mul(1_000);
        self.state = BufferState::Buffering {
            start_at_us: arrival_us.saturating_add(delay_us),
        };
        let _ = self.store(packet);
    }

    fn resync(&mut self, packet: &AudioPacket<'_>, arrival_us: u64) -> PushOutcome {
        self.stats.resyncs = self.stats.resyncs.saturating_add(1);
        self.stale_window_end = None;
        self.anchor(packet, arrival_us);
        PushOutcome::Resynced
    }

    fn store(&mut self, packet: &AudioPacket<'_>) -> PushOutcome {
        let idx = self.slot_index(packet.seq);
        let Some(slot) = self.slots.get_mut(idx) else {
            return PushOutcome::OutOfRange;
        };
        if slot.occupied && slot.seq == packet.seq {
            self.stats.duplicate = self.stats.duplicate.saturating_add(1);
            return PushOutcome::Duplicate;
        }
        let len = packet.payload.len();
        let (Some(dst), Ok(len16)) = (slot.data.get_mut(..len), u16::try_from(len)) else {
            return self.reject(RejectReason::PayloadTooLarge);
        };
        dst.copy_from_slice(packet.payload);
        slot.len = len16;
        slot.seq = packet.seq;
        slot.timestamp = packet.timestamp;
        slot.flags = packet.flags;
        slot.occupied = true;
        self.stats.accepted = self.stats.accepted.saturating_add(1);
        PushOutcome::Accepted
    }

    /// Hedef gecikme (frame, yukarı yuvarlanmış).
    fn target_frames(&self) -> u32 {
        self.policy.target_delay_ms().div_ceil(self.frame_ms.max(1))
    }

    /// Bu açıklık (frame) politikaya göre taşma mı (`Accelerate`)?
    fn exceeds_span(&self, span: u32) -> bool {
        self.policy.playout_adjust(self.frames_to_ms(span)) == PlayoutAdjust::Accelerate
    }

    /// En eski konumları atlar ve kalan bekleyen paket sayısını döndürür. Durma noktası olağan
    /// akıştaki derinliktir: açıklık **hedef + 1** frame (çapadan `hedef` sonra çalan akışta
    /// çalmadan hemen önceki derinlik; T003-D5: eskiden hedefe kadar atılıp bir frame fazla
    /// atılıyordu). Gerçek paket yalnız bekleyen sayısı hedefi aşarken atılır; aradaki ve
    /// baştaki boş konumlar (kayıplar) her durumda atlanır — yüksek kayıpta hedefe geri çekme
    /// (T003-D1). `overflow_skipped` atlanan konumları, `overflow_dropped` yalnız gerçekten
    /// atılan paketleri sayar.
    fn drop_to_target(&mut self, mut span: u32, mut buffered: u32) -> u32 {
        let keep = self.target_frames().saturating_add(1);
        let mut guard = self.slots.len();
        while span > keep && guard > 0 {
            guard = guard.saturating_sub(1);
            let seq = self.next_seq;
            let idx = self.slot_index(seq);
            let occupied = self
                .slots
                .get(idx)
                .is_some_and(|s| s.occupied && s.seq == seq);
            if occupied {
                if buffered <= keep.saturating_sub(1) {
                    break;
                }
                if let Some(slot) = self.slots.get_mut(idx) {
                    slot.occupied = false;
                    self.in_silence = slot.flags.contains(AudioFlags::SILENCE);
                }
                self.stats.overflow_dropped = self.stats.overflow_dropped.saturating_add(1);
                buffered = buffered.saturating_sub(1);
            } else {
                self.time_scale.holes_skipped = self.time_scale.holes_skipped.saturating_add(1);
            }
            span = span.saturating_sub(1);
            self.stats.overflow_skipped = self.stats.overflow_skipped.saturating_add(1);
            // Taşmada bilinçli atlanan konum: asla yeniden çalınmaz.
            self.floor_seq = Some(seq);
            self.heard_seq = Some(seq);
            self.next_seq = seq.wrapping_add(1);
            self.next_ts = self.next_ts.wrapping_add(self.frame_samples);
        }
        buffered
    }

    /// DÜŞÜK-B: oynatma başlamadan, çapa `Idle` öncesi gizlenmiş penceredeyken (kural 1) `d`
    /// ileride gelen paket açıklığı taşma eşiğinin üstüne çıkarıyor mu?
    fn anchor_is_stale(&self, d: i32) -> bool {
        let Some(end) = self.stale_window_end else {
            return false;
        };
        if !matches!(self.state, BufferState::Buffering { .. }) || seq_delta(self.next_seq, end) > 0
        {
            return false;
        }
        let span_if = u32::try_from(d).unwrap_or(0).saturating_add(1);
        self.exceeds_span(self.depth_frames().max(span_if))
    }

    /// DÜŞÜK-B (ters sıra): oynatma başlamadan gizlenmiş penceredeki bayat paket, çapayı
    /// açıklık taşma eşiğini aşacak kadar geri alacak mı? Öyleyse paket geçtir.
    fn is_stale_rollback(&self, seq: u16, span: u32) -> bool {
        self.stale_window_end
            .is_some_and(|end| seq_delta(seq, end) <= 0 && self.exceeds_span(span))
    }

    /// DÜŞÜK-B: bayat çapa ve aradaki konumlar atlanır (taşmada atılmış sayılır), akış yeni
    /// paketle yeniden eşlenir. Atlanan konumlar tabanın içine alınır: sonradan gelen bayat
    /// paketler `Late`'tir. Çıkışa verilmiş ses zaten tabanın gerisindedir.
    fn reanchor_past_stale(
        &mut self,
        packet: &AudioPacket<'_>,
        d: i32,
        arrival_us: u64,
    ) -> PushOutcome {
        let stale = u64::from(self.buffered_frames());
        let skipped = u64::from(d.unsigned_abs());
        self.stats.overflow_dropped = self.stats.overflow_dropped.saturating_add(stale);
        self.stats.overflow_skipped = self.stats.overflow_skipped.saturating_add(skipped);
        let last_skipped = packet.seq.wrapping_sub(1);
        self.floor_seq = Some(last_skipped);
        self.heard_seq = Some(last_skipped);
        self.resync(packet, arrival_us)
    }

    /// `Idle`'a dönerken yeni taban: gizlenen son koşu (en çok `max_conceal` frame) hiç
    /// çalınmadığından tabanın dışında bırakılır; çıkışa verilmiş frame'ler (`heard_seq`)
    /// tabanın içinde kalır. `seq`: son gizlenen konum.
    fn idle_floor(&self, seq: u16) -> u16 {
        let run = self.consecutive_missing.min(self.max_conceal);
        let candidate = seq.wrapping_sub(run);
        match self.heard_seq {
            Some(h) if seq_delta(h, candidate) > 0 && seq_delta(seq, h) >= 0 => h,
            _ => candidate,
        }
    }

    /// Gizleme koşusu sırasında (son `SILENCE` paketi kaybolmuş olabilir) gelen paket yeni
    /// bir konuşmanın başı mı? Koşullar: oynatılıyor, sessizlikte değil, son pop'lar kayıp ve
    /// tampon boş; paket çıkışa verilmiş son frame'den yeni, en çok `max_conceal` geride ya
    /// da kapasite içinde ileride; zaman damgası sıra numarasının gerektirdiğinden en az bir
    /// frame **ileri** sıçramış (gönderici susmada zamanı ilerletti). Gerçekten geç kalmış
    /// paketin zaman damgası tutarlıdır: yeniden eşleme yapmaz.
    fn is_talkspurt_resume(&self, packet: &AudioPacket<'_>) -> bool {
        // Genişletme (T009) sırasında da gizleme koşusu sürüyor sayılır.
        if self.state != BufferState::Playing
            || self.in_silence
            || (self.consecutive_missing == 0 && self.stretch_credit == 0)
        {
            return false;
        }
        if self
            .heard_seq
            .is_some_and(|h| seq_delta(packet.seq, h) <= 0)
        {
            return false;
        }
        let d = i32::from(seq_delta(packet.seq, self.next_seq));
        let back_limit = i32::from(self.max_conceal).saturating_neg();
        if d < back_limit || d >= self.capacity {
            return false;
        }
        let fs = i32::try_from(self.frame_samples).unwrap_or(i32::MAX);
        let expected = self.next_ts.wrapping_add_signed(d.saturating_mul(fs));
        if timestamp_delta(packet.timestamp, expected) < fs {
            return false;
        }
        self.depth_frames() == 0
    }

    /// RFC 3550 §6.4.1 varış jitter'i: J += (|D| − J) / 16 (µs, 4 bit kesirli).
    fn update_jitter(&mut self, arrival_us: u64, timestamp: u32) {
        if let Some((prev_arrival, prev_ts)) = self.last_arrival {
            let arrival_diff = i64::try_from(arrival_us)
                .unwrap_or(i64::MAX)
                .saturating_sub(i64::try_from(prev_arrival).unwrap_or(i64::MAX));
            // örnek → µs: × 1_000_000 / 48_000 = × 125 / 6.
            let ts_diff_us = i64::from(timestamp_delta(timestamp, prev_ts))
                .saturating_mul(125)
                .checked_div(6)
                .unwrap_or(0);
            let d = arrival_diff.saturating_sub(ts_diff_us).unsigned_abs();
            // 1 s'den büyük sapma: akış sıçraması, tahmine katılmaz.
            if d < 1_000_000 {
                self.jitter_q4 = self
                    .jitter_q4
                    .saturating_add(d)
                    .saturating_sub(self.jitter_q4 >> 4);
            }
        }
        self.last_arrival = Some((arrival_us, timestamp));
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::policy::FixedPolicy;

    const F: u32 = 960;
    const PAYLOAD: [u8; 3] = [0xF8, 0xAA, 0x55];

    fn jb(target_ms: u32) -> JitterBuffer {
        JitterBuffer::new(
            JitterConfig::default(),
            Box::new(FixedPolicy::new(target_ms, 60)),
        )
        .unwrap()
    }

    fn pkt(seq: u16, flags: AudioFlags) -> AudioPacket<'static> {
        AudioPacket {
            flags,
            seq,
            timestamp: u32::from(seq).wrapping_mul(F).wrapping_add(12_345),
            payload: &PAYLOAD,
        }
    }

    fn kind(p: &Playout<'_>) -> (&'static str, Option<u16>) {
        match p {
            Playout::Idle => ("idle", None),
            Playout::Buffering => ("buf", None),
            Playout::Packet { seq, .. } => ("pkt", Some(*seq)),
            Playout::Fec { seq, .. } => ("fec", Some(*seq)),
            Playout::Conceal { seq, .. } => ("plc", Some(*seq)),
            Playout::Silence { seq, .. } => ("sil", Some(*seq)),
        }
    }

    #[test]
    fn config_validation() {
        let p = || Box::new(FixedPolicy::default()) as Box<dyn JitterPolicy>;
        for cap in [0usize, 3, 5, 2048, 100] {
            let cfg = JitterConfig {
                capacity_frames: cap,
                ..JitterConfig::default()
            };
            assert_eq!(
                JitterBuffer::new(cfg, p()).err(),
                Some(ConfigError::Capacity)
            );
        }
        let cfg = JitterConfig {
            max_conceal_frames: 0,
            ..JitterConfig::default()
        };
        assert_eq!(
            JitterBuffer::new(cfg, p()).err(),
            Some(ConfigError::MaxConceal)
        );
        let ten = JitterConfig {
            frame: FrameDuration::Ms10,
            capacity_frames: 4,
            ..JitterConfig::default()
        };
        assert_eq!(JitterBuffer::new(ten, p()).unwrap().frame_samples(), 480);
    }

    #[test]
    fn waits_target_delay_then_plays_in_order() {
        let mut b = jb(40);
        assert!(matches!(b.pop(0), Playout::Idle));
        assert_eq!(
            b.push(&pkt(100, AudioFlags::empty()), 1_000),
            PushOutcome::Accepted
        );
        assert!(matches!(b.pop(20_000), Playout::Buffering));
        assert!(matches!(b.pop(40_999), Playout::Buffering));
        b.push(&pkt(101, AudioFlags::empty()), 21_000);
        b.push(&pkt(102, AudioFlags::empty()), 41_000);
        assert_eq!(b.depth_ms(), 60);
        let p = b.pop(41_000);
        assert_eq!(kind(&p), ("pkt", Some(100)));
        if let Playout::Packet {
            payload, timestamp, ..
        } = p
        {
            assert_eq!(payload, &PAYLOAD);
            assert_eq!(timestamp, 100 * F + 12_345);
        }
        assert_eq!(kind(&b.pop(61_000)), ("pkt", Some(101)));
        assert_eq!(kind(&b.pop(81_000)), ("pkt", Some(102)));
        assert_eq!(b.stats().played, 3);
        assert_eq!(b.stats().lost(), 0);
    }

    #[test]
    fn reorder_duplicate_late_and_out_of_range() {
        let mut b = jb(40);
        b.push(&pkt(10, AudioFlags::empty()), 0);
        // Tamponlama sırasında daha erken paket gelir: çapa geri alınır.
        assert_eq!(
            b.push(&pkt(9, AudioFlags::empty()), 1_000),
            PushOutcome::Accepted
        );
        assert_eq!(
            b.push(&pkt(12, AudioFlags::empty()), 2_000),
            PushOutcome::Accepted
        );
        assert_eq!(
            b.push(&pkt(11, AudioFlags::empty()), 3_000),
            PushOutcome::Accepted
        );
        assert_eq!(
            b.push(&pkt(11, AudioFlags::empty()), 3_500),
            PushOutcome::Duplicate
        );
        assert_eq!(
            b.push(&pkt(9 + 64, AudioFlags::empty()), 4_000),
            PushOutcome::OutOfRange
        );
        for want in 9..=12 {
            assert_eq!(kind(&b.pop(40_000)), ("pkt", Some(want)));
        }
        // Oynatılmış paket: geç.
        assert_eq!(
            b.push(&pkt(10, AudioFlags::empty()), 50_000),
            PushOutcome::Late
        );
        // Zaman damgası tutarsız.
        let mut bad = pkt(13, AudioFlags::empty());
        bad.timestamp = bad.timestamp.wrapping_add(1);
        assert_eq!(
            b.push(&bad, 50_000),
            PushOutcome::Rejected(RejectReason::TimestampMismatch)
        );
        let s = b.stats();
        assert_eq!(
            (s.duplicate, s.out_of_range, s.late, s.rejected),
            (1, 1, 1, 1)
        );
    }

    #[test]
    fn missing_frame_uses_fec_only_when_next_present_and_flagged() {
        // Hedef 100 ms: 8 frame'lik (160 ms) tampon taşma eşiğinin (160 ms) altında kalır.
        let mut b = jb(100);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        // 1 kayıp; 2 FEC bayraklı → FEC.
        b.push(&pkt(2, AudioFlags::FEC), 1_000);
        // 3 kayıp; 4 bayraksız → PLC.
        b.push(&pkt(4, AudioFlags::empty()), 2_000);
        // 5 ve 6 kayıp; 7 FEC bayraklı → 5 PLC (N+1=6 yok), 6 FEC.
        b.push(&pkt(7, AudioFlags::FEC), 3_000);
        let got: Vec<_> = (0..8).map(|_| kind(&b.pop(100_000))).collect();
        assert_eq!(
            got,
            vec![
                ("pkt", Some(0)),
                ("fec", Some(1)),
                ("pkt", Some(2)),
                ("plc", Some(3)),
                ("pkt", Some(4)),
                ("plc", Some(5)),
                ("fec", Some(6)),
                ("pkt", Some(7)),
            ]
        );
        let s = b.stats();
        assert_eq!((s.fec_recovered, s.concealed, s.played), (2, 2, 4));
        // FEC ile kurtarılan frame'in paketi sonradan gelirse geçtir.
        assert_eq!(
            b.push(&pkt(1, AudioFlags::empty()), 200_000),
            PushOutcome::Late
        );
    }

    #[test]
    fn silence_gap_is_not_loss_and_runs_no_plc() {
        let mut b = jb(40);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        b.push(&pkt(1, AudioFlags::SILENCE), 20_000);
        let mut t = 40_000;
        assert_eq!(kind(&b.pop(t)), ("pkt", Some(0)));
        t += 20_000;
        assert_eq!(kind(&b.pop(t)), ("pkt", Some(1)));
        // Gönderici sustu: 50 frame boşluk sessizliktir, kayıp değildir.
        for _ in 0..50 {
            t += 20_000;
            assert_eq!(kind(&b.pop(t)).0, "sil");
        }
        let s = b.stats();
        assert_eq!(s.lost(), 0);
        assert_eq!(s.silence_frames, 50);
        assert_eq!(s.rebuffers, 0);
        // Yeni konuşma (sıra paket başına artıyor, zaman damgası sıçradı): yeniden eşleme.
        let resume = AudioPacket {
            flags: AudioFlags::empty(),
            seq: 2,
            timestamp: 999_999,
            payload: &PAYLOAD,
        };
        assert_eq!(b.push(&resume, t), PushOutcome::Resynced);
        assert!(matches!(b.pop(t + 20_000), Playout::Buffering));
        assert_eq!(kind(&b.pop(t + 40_000)), ("pkt", Some(2)));
        assert_eq!(b.stats().lost(), 0);
    }

    #[test]
    fn silence_gap_with_continuing_sequence_needs_no_resync() {
        // Gönderici susturmada sıra/zaman damgasını frame başına ilerletiyor.
        let mut b = jb(40);
        b.push(&pkt(0, AudioFlags::SILENCE), 0);
        let mut t = 40_000;
        assert_eq!(kind(&b.pop(t)), ("pkt", Some(0)));
        for _ in 0..3 {
            t += 20_000;
            assert_eq!(kind(&b.pop(t)).0, "sil");
        }
        assert_eq!(
            b.push(&pkt(6, AudioFlags::empty()), t),
            PushOutcome::Accepted
        );
        t += 20_000;
        assert_eq!(kind(&b.pop(t)), ("sil", Some(4)));
        t += 20_000;
        assert_eq!(kind(&b.pop(t)), ("sil", Some(5)));
        t += 20_000;
        assert_eq!(kind(&b.pop(t)), ("pkt", Some(6)));
        assert_eq!(b.stats().lost(), 0);
        assert_eq!(b.stats().resyncs, 0);
    }

    #[test]
    fn empty_silence_packet_plays_silence() {
        let mut b = jb(20);
        let empty = AudioPacket {
            flags: AudioFlags::SILENCE,
            seq: 5,
            timestamp: 5 * F,
            payload: &[],
        };
        assert_eq!(b.push(&empty, 0), PushOutcome::Accepted);
        assert_eq!(kind(&b.pop(20_000)), ("sil", Some(5)));
        assert_eq!(kind(&b.pop(40_000)), ("sil", Some(6)));
        let bad = AudioPacket {
            flags: AudioFlags::empty(),
            ..empty
        };
        assert_eq!(
            b.push(&bad, 0),
            PushOutcome::Rejected(RejectReason::EmptyPayload)
        );
        let big = [0u8; MAX_OPUS_PAYLOAD + 1];
        let huge = AudioPacket {
            payload: &big,
            ..bad
        };
        assert_eq!(
            b.push(&huge, 0),
            PushOutcome::Rejected(RejectReason::PayloadTooLarge)
        );
    }

    #[test]
    fn stream_stop_returns_to_idle_and_rebuffers() {
        let mut b = jb(40);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        let mut t = 40_000;
        assert_eq!(kind(&b.pop(t)), ("pkt", Some(0)));
        for i in 1..=10u16 {
            t += 20_000;
            assert_eq!(kind(&b.pop(t)), ("plc", Some(i)));
        }
        assert_eq!(b.state(), BufferState::Idle);
        assert_eq!(b.stats().rebuffers, 1);
        assert!(matches!(b.pop(t + 20_000), Playout::Idle));
        // Oynatılmış paket geç sayılır; yenisi yeniden tamponlanır. (Gizlenen 1..=10
        // konumları yeni çapaya açıktır: `lost_silence_packet_does_not_clip_*`.)
        assert_eq!(b.push(&pkt(0, AudioFlags::empty()), t), PushOutcome::Late);
        assert_eq!(
            b.push(&pkt(500, AudioFlags::empty()), t),
            PushOutcome::Accepted
        );
        assert!(matches!(b.pop(t + 20_000), Playout::Buffering));
        assert_eq!(kind(&b.pop(t + 40_000)), ("pkt", Some(500)));
    }

    /// ORTA-1: gönderici susmada sıra numarasını artırmıyor; son (`SILENCE`) paket kayboldu.
    /// Tampon PLC çalıp `Idle`'a döner; yeni konuşmanın ilk paketleri "geç" sayılmamalı.
    #[test]
    fn lost_silence_packet_does_not_clip_next_talkspurt_after_idle() {
        let mut b = jb(40);
        let mut t = 0u64;
        for s in 0..5u16 {
            b.push(&pkt(s, AudioFlags::empty()), t);
            t += 20_000;
        }
        // seq 5 (SILENCE) ağda kayboldu; gönderici sustu (sıra numarası ilerlemiyor).
        let mut pt = 40_000u64;
        for s in 0..5u16 {
            assert_eq!(kind(&b.pop(pt)), ("pkt", Some(s)));
            pt += 20_000;
        }
        for s in 5..15u16 {
            assert_eq!(kind(&b.pop(pt)), ("plc", Some(s)));
            pt += 20_000;
        }
        assert_eq!(b.state(), BufferState::Idle);
        // Oynatılmış ses yeniden çalınmaz.
        assert_eq!(b.push(&pkt(4, AudioFlags::empty()), pt), PushOutcome::Late);
        assert_eq!(b.push(&pkt(0, AudioFlags::empty()), pt), PushOutcome::Late);
        // Yeni konuşma 6'dan sürer (zaman damgası sıra numarasıyla tutarlı: sıçrama yok).
        let mut outcomes = vec![b.push(&pkt(6, AudioFlags::empty()), pt)];
        let mut got = Vec::new();
        for i in 1..=11u16 {
            let at = pt + u64::from(i) * 20_000;
            if 6 + i < 16 {
                outcomes.push(b.push(&pkt(6 + i, AudioFlags::empty()), at));
            }
            got.push(kind(&b.pop(at)));
        }
        assert!(
            outcomes.iter().all(|o| *o != PushOutcome::Late),
            "{outcomes:?}"
        );
        let mut want = vec![("buf", None)];
        want.extend((6..16u16).map(|s| ("pkt", Some(s))));
        assert_eq!(got, want);
        let s = b.stats();
        assert_eq!(s.late, 2, "yalnız oynatılmış 4 ve 0 geç: {s:?}");
        assert_eq!(s.rebuffers, 1);
    }

    /// ORTA-1 (Idle'dan önce): susma kısa, son `SILENCE` paket kayboldu; yeni konuşmanın
    /// zaman damgası sıçradığı için gizleme koşusu sırasında yeniden eşlenir.
    #[test]
    fn lost_silence_packet_short_gap_resyncs_on_timestamp_jump() {
        let mut b = jb(40);
        for s in 0..3u16 {
            b.push(&pkt(s, AudioFlags::empty()), u64::from(s) * 20_000);
        }
        let mut pt = 40_000u64;
        for s in 0..3u16 {
            assert_eq!(kind(&b.pop(pt)), ("pkt", Some(s)));
            pt += 20_000;
        }
        // seq 3 (SILENCE) kayboldu; 3 frame gizlenir.
        for s in 3..6u16 {
            assert_eq!(kind(&b.pop(pt)), ("plc", Some(s)));
            pt += 20_000;
        }
        // Yeni konuşma: sıra 4'ten sürer, zaman damgası 100 ms ileri sıçramış.
        let mut p = pkt(4, AudioFlags::empty());
        p.timestamp = p.timestamp.wrapping_add(5 * F);
        assert_eq!(b.push(&p, pt), PushOutcome::Resynced);
        let mut q = pkt(5, AudioFlags::empty());
        q.timestamp = q.timestamp.wrapping_add(5 * F);
        assert_eq!(b.push(&q, pt + 20_000), PushOutcome::Accepted);
        assert!(matches!(b.pop(pt + 20_000), Playout::Buffering));
        assert_eq!(kind(&b.pop(pt + 40_000)), ("pkt", Some(4)));
        assert_eq!(kind(&b.pop(pt + 60_000)), ("pkt", Some(5)));
        // Gerçekten geç (zaman damgası tutarlı) eski paket yeniden eşleme yapmaz.
        let mut c = jb(40);
        c.push(&pkt(0, AudioFlags::empty()), 0);
        c.push(&pkt(1, AudioFlags::empty()), 20_000);
        assert_eq!(kind(&c.pop(40_000)), ("pkt", Some(0)));
        assert_eq!(kind(&c.pop(60_000)), ("pkt", Some(1)));
        assert_eq!(kind(&c.pop(80_000)), ("plc", Some(2)));
        assert_eq!(kind(&c.pop(100_000)), ("plc", Some(3)));
        assert_eq!(
            c.push(&pkt(2, AudioFlags::empty()), 100_000),
            PushOutcome::Late
        );
        // Oynatılmış paket, zaman damgası sıçramış olsa da yeniden eşleme yapmaz.
        let mut old = pkt(1, AudioFlags::empty());
        old.timestamp = old.timestamp.wrapping_add(50 * F);
        assert_eq!(c.push(&old, 100_000), PushOutcome::Late);
        assert_eq!(c.stats().resyncs, 0);
    }

    #[test]
    fn huge_sequence_jump_recovers_via_resync() {
        let mut b = jb(40);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        let mut t = 40_000;
        b.pop(t);
        // Gönderici sıra numarasını 40000 ileri attı (i16 farkı negatif → "geç" görünür).
        let mut seq = 40_000u16;
        let mut outcomes = Vec::new();
        for _ in 0..80 {
            t += 20_000;
            outcomes.push(b.push(&pkt(seq, AudioFlags::empty()), t));
            seq = seq.wrapping_add(1);
            b.pop(t);
        }
        assert!(outcomes.contains(&PushOutcome::Resynced), "{outcomes:?}");
        assert!(b.stats().resyncs >= 1);
        assert_eq!(*outcomes.last().unwrap(), PushOutcome::Accepted);
    }

    #[test]
    fn overflow_drops_oldest_down_to_target() {
        let mut b = jb(40);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        // 30 frame (600 ms) yığın halinde gelir.
        for s in 1..30 {
            b.push(&pkt(s, AudioFlags::empty()), 1_000);
        }
        let first = kind(&b.pop(40_000));
        // Hedef 40 ms = 2 frame: olağan akıştaki çalma öncesi derinliğe (hedef + 1 = 3 frame)
        // kadar atılır (T003-D5: eskiden bir frame fazla, 28 atılıyordu); oynatma 27'den sürer.
        assert_eq!(first, ("pkt", Some(27)));
        assert_eq!(b.stats().overflow_dropped, 27);
        assert_eq!(b.depth_frames(), 2);
        assert_eq!(b.stats().max_depth_frames, 30);
    }

    /// DÜŞÜK-3: tek bir "çok ileri" paket hızlandırmayı tek başına tetiklememeli: bekleyen
    /// paket sayısı hedefi aşmıyorsa hiçbir şey atılmaz. (2. inceleme ORTA-A: açıklık
    /// kuralıyla, bekleyenler hedefi aşıyorsa en eskiler **hedefe kadar** atılır, altına değil.)
    #[test]
    fn single_far_ahead_packet_does_not_drop_buffered_frames() {
        // Hedef 60 ms = 3 frame: 0, 1 ve aykırı 50 → 3 bekleyen, hedefi aşmıyor.
        let mut b = jb(60);
        for s in 0..2u16 {
            b.push(&pkt(s, AudioFlags::empty()), 0);
        }
        assert_eq!(
            b.push(&pkt(50, AudioFlags::empty()), 0),
            PushOutcome::Accepted
        );
        assert_eq!((b.buffered_frames(), b.depth_frames()), (3, 51));
        let got: Vec<_> = (0..3).map(|_| kind(&b.pop(60_000))).collect();
        assert_eq!(
            got,
            vec![("pkt", Some(0)), ("pkt", Some(1)), ("plc", Some(2))]
        );
        assert_eq!(b.stats().overflow_dropped, 0);
        assert_eq!(b.stats().overflow_skipped, 0);

        // T003-D3 (T009): hedef 40 ms = 2 frame: 0, 1, 2 ve aykırı 50 → 4 bekleyen. Açıklık
        // ikinci en uzak paketle ölçülür (2 → 3 + 1 = 4 frame = 80 ms ≤ 40 + 60): tek "gelecek"
        // paket oynatmayı öne itmez, hiçbir şey atılmaz. (T003'te en eski 2 paket atılıyordu.)
        let mut b = jb(40);
        for s in 0..3u16 {
            b.push(&pkt(s, AudioFlags::empty()), 0);
        }
        b.push(&pkt(50, AudioFlags::empty()), 0);
        assert_eq!(b.effective_depth_frames(), 4);
        let got: Vec<_> = (0..3).map(|_| kind(&b.pop(40_000))).collect();
        assert_eq!(
            got,
            vec![("pkt", Some(0)), ("pkt", Some(1)), ("pkt", Some(2))]
        );
        assert_eq!(b.stats().overflow_dropped, 0);
        assert_eq!(b.stats().overflow_skipped, 0);
        // Gerçek birikim (iki ya da daha çok uzak paket) yine taşma sayılır.
        let mut b = jb(40);
        for s in 0..3u16 {
            b.push(&pkt(s, AudioFlags::empty()), 0);
        }
        b.push(&pkt(49, AudioFlags::empty()), 0);
        b.push(&pkt(50, AudioFlags::empty()), 0);
        assert_eq!(kind(&b.pop(40_000)), ("plc", Some(48)));
        assert_eq!(b.stats().overflow_dropped, 3);
    }

    /// DÜŞÜK-3: gerçekten birikmişse en eski atılır; sayaç yalnız dolu yuvaları sayar.
    #[test]
    fn overflow_with_holes_counts_only_real_frames() {
        let mut b = jb(40);
        // 10 paket, aralarında kayıp (yalnız çift sıra numaraları): 380 ms yayılım.
        for s in (0..20u16).step_by(2) {
            b.push(&pkt(s, AudioFlags::empty()), 0);
        }
        assert_eq!(b.buffered_frames(), 10);
        // Hedef 2 frame: açıklık (ikinci en uzak + 1 = 18) hedef + 1'e inene dek en eski 8
        // gerçek paket (0..=14) atılır, aradaki 7 boş konum atlanır; 16 ve 18 kalır.
        assert_eq!(kind(&b.pop(40_000)), ("plc", Some(15)));
        assert_eq!(b.stats().overflow_dropped, 8);
        assert_eq!(b.stats().overflow_skipped, 15);
        assert_eq!(b.time_scale_stats().holes_skipped, 7);
        assert_eq!(kind(&b.pop(60_000)), ("pkt", Some(16)));
        assert_eq!(kind(&b.pop(80_000)), ("plc", Some(17)));
        assert_eq!(kind(&b.pop(100_000)), ("pkt", Some(18)));
        // Atılan (eski) paket yeniden gelirse çalınmaz.
        assert_eq!(
            b.push(&pkt(14, AudioFlags::empty()), 100_000),
            PushOutcome::Late
        );
    }

    /// DÜŞÜK-B (2. inceleme): 0–9 çalındı, 10–29 kesintide kayboldu, tampon `Idle`'a döndü.
    /// 400 ms geç gelen bayat 10 ile taze 30 birlikte gelir (iki sırayla da). Oynatma
    /// başlamadan çapa taze pakete taşınmalı: 30, 31, … PLC'siz ve taşmasız çalınır; bayat
    /// paketler (sonradan gelen 11 dahil) ve çalınmış ses yeniden çalınmaz. Sıra numarası
    /// sarması da denenir.
    #[test]
    fn stale_anchor_moves_to_fresh_packet_before_playout() {
        for base in [0u16, 65_530] {
            for stale_first in [true, false] {
                // Zaman damgası sıra numarasıyla birlikte sarar (u32 sınırına yakın).
                let p = |i: u16| AudioPacket {
                    flags: AudioFlags::empty(),
                    seq: base.wrapping_add(i),
                    timestamp: (u32::MAX - 20 * F).wrapping_add(u32::from(i) * F),
                    payload: &PAYLOAD,
                };
                let mut b = jb(40);
                let mut got = Vec::new();
                let mut pushes = Vec::new();
                for k in 0..60u16 {
                    let t = u64::from(k) * 20_000;
                    if k < 10 {
                        b.push(&p(k), t);
                    }
                    if k == 30 {
                        let order = if stale_first { [10, 30] } else { [30, 10] };
                        for i in order {
                            pushes.push((i, b.push(&p(i), t)));
                        }
                    }
                    if k == 31 {
                        // Kesintiden kalan başka bir bayat paket ve çalınmış ses.
                        pushes.push((11, b.push(&p(11), t)));
                        pushes.push((5, b.push(&p(5), t)));
                    }
                    if k > 30 {
                        b.push(&p(k), t);
                    }
                    let (name, seq) = kind(&b.pop(t));
                    got.push((name, seq.map(|s| s.wrapping_sub(base))));
                }
                let ctx = format!("base {base} stale_first {stale_first}");
                // 0–9 çalınır, 10–19 gizlenir, ardından Idle.
                let mut want: Vec<(&str, Option<u16>)> = vec![("buf", None), ("buf", None)];
                want.extend((0..10).map(|s| ("pkt", Some(s))));
                want.extend((10..20).map(|s| ("plc", Some(s))));
                want.extend((22..30).map(|_| ("idle", None)));
                // Yeniden tamponlama (40 ms), sonra 30'dan kesintisiz.
                want.extend([("buf", None), ("buf", None)]);
                want.extend((30..58).map(|s| ("pkt", Some(s))));
                assert_eq!(got, want, "{ctx}");
                let late: Vec<_> = pushes
                    .iter()
                    .filter(|(_, o)| *o == PushOutcome::Late)
                    .map(|(i, _)| *i)
                    .collect();
                let s = b.stats();
                if stale_first {
                    assert_eq!(
                        pushes[..2],
                        [(10, PushOutcome::Accepted), (30, PushOutcome::Resynced)],
                        "{ctx}"
                    );
                    assert_eq!(late, vec![11, 5], "{ctx}");
                    // Bayat çapa taşmada atılmış sayılır; 10..=29 konumları atlandı.
                    assert_eq!((s.overflow_dropped, s.overflow_skipped), (1, 20), "{ctx}");
                } else {
                    assert_eq!(
                        pushes[..2],
                        [(30, PushOutcome::Accepted), (10, PushOutcome::Late)],
                        "{ctx}"
                    );
                    assert_eq!(late, vec![10, 11, 5], "{ctx}");
                    assert_eq!((s.overflow_dropped, s.overflow_skipped), (0, 0), "{ctx}");
                }
                assert_eq!(s.concealed, 10, "{ctx}: {s:?}");
            }
        }
    }

    /// DÜŞÜK-B sınırı: gizlenmiş pencereden alınan çapa, açıklık eşiğini aşmayan yeni
    /// paketlerle normal çalınır (kural 1 — kayıp `SILENCE` sonrası yeni konuşma — bozulmaz).
    #[test]
    fn stale_window_anchor_without_overflow_plays_normally() {
        let mut b = jb(40);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        let mut t = 40_000;
        assert_eq!(kind(&b.pop(t)), ("pkt", Some(0)));
        for _ in 1..=10u16 {
            t += 20_000;
            b.pop(t);
        }
        assert_eq!(b.state(), BufferState::Idle);
        // 3 ve 5 (pencere içinde) birlikte: açıklık 3 frame, eşik (100 ms = 5) aşılmaz.
        assert_eq!(
            b.push(&pkt(3, AudioFlags::empty()), t),
            PushOutcome::Accepted
        );
        assert_eq!(
            b.push(&pkt(5, AudioFlags::empty()), t),
            PushOutcome::Accepted
        );
        assert_eq!(
            b.push(&pkt(4, AudioFlags::empty()), t),
            PushOutcome::Accepted
        );
        assert!(matches!(b.pop(t + 20_000), Playout::Buffering));
        for s in 3..=5u16 {
            assert_eq!(kind(&b.pop(t + 40_000)), ("pkt", Some(s)));
        }
        assert_eq!(b.stats().resyncs, 0);
        assert_eq!(b.stats().overflow_dropped, 0);
    }

    #[test]
    fn sequence_wraparound() {
        // Hedef 200 ms: 12 frame (240 ms) taşma eşiğinin (260 ms) altında.
        let mut b = jb(200);
        let mut t = 0;
        let mut seq = 65_530u16;
        // Zaman damgası da sarmalı ve sıra numarasıyla tutarlı ilerler.
        let mut ts = u32::MAX - 2 * F;
        for _ in 0..12 {
            let p = AudioPacket {
                flags: AudioFlags::empty(),
                seq,
                timestamp: ts,
                payload: &PAYLOAD,
            };
            assert_eq!(b.push(&p, t), PushOutcome::Accepted);
            seq = seq.wrapping_add(1);
            ts = ts.wrapping_add(F);
            t += 20_000;
        }
        let mut want = 65_530u16;
        let mut tt = 200_000;
        for _ in 0..12 {
            assert_eq!(kind(&b.pop(tt)), ("pkt", Some(want)));
            want = want.wrapping_add(1);
            tt += 20_000;
        }
    }

    #[test]
    fn replace_policy_and_reset() {
        let mut b = jb(40);
        let old = b.replace_policy(Box::new(FixedPolicy::new(100, 60)));
        assert_eq!(old.target_delay_ms(), 40);
        assert_eq!(b.target_delay_ms(), 100);
        b.push(&pkt(0, AudioFlags::empty()), 0);
        assert!(matches!(b.pop(99_999), Playout::Buffering));
        b.reset();
        assert_eq!(b.state(), BufferState::Idle);
        assert_eq!(b.depth_frames(), 0);
        // reset sonrası taban yok: eski sıra numarası kabul edilir.
        assert_eq!(
            b.push(&pkt(0, AudioFlags::empty()), 0),
            PushOutcome::Accepted
        );
        assert!(format!("{b:?}").contains("JitterBuffer"));
        let p = b.pop(200_000);
        assert!(format!("{p:?}").contains("payload_len"));
    }

    fn adaptive_jb(min_target_ms: u32) -> JitterBuffer {
        use crate::policy::{AdaptiveConfig, AdaptivePolicy};
        JitterBuffer::new(
            JitterConfig::default(),
            Box::new(AdaptivePolicy::new(AdaptiveConfig {
                min_target_ms,
                ..AdaptiveConfig::default()
            })),
        )
        .unwrap()
    }

    /// Sahte saatle akış: `arrival(seq)` `None` ise paket kayıp. Her 20 ms'de önce varışlar,
    /// sonra bir `pop`. Çalınan (tür, sıra) listesi döner.
    fn run_stream(
        b: &mut JitterBuffer,
        frames: u16,
        until_us: u64,
        arrival: impl Fn(u16) -> Option<u64>,
    ) -> Vec<(&'static str, Option<u16>)> {
        let mut got = Vec::new();
        let mut pushed = vec![false; usize::from(frames)];
        let mut t = 0u64;
        while t <= until_us {
            for s in 0..frames {
                if let Some(a) = arrival(s)
                    && a <= t
                    && !pushed[usize::from(s)]
                {
                    pushed[usize::from(s)] = true;
                    b.push(&pkt(s, AudioFlags::empty()), a);
                }
            }
            let p = b.pop(t);
            got.push(kind(&p));
            t += 20_000;
        }
        got
    }

    /// T009: kalıcı gecikme sıçraması (hedeften büyük) → tampon boşalınca konum ilerletilmeden
    /// PLC ile genişletilir; beklenen paket gelince çalınır. Kayıp sayılmaz, geç paket yok.
    #[test]
    fn stretch_absorbs_delay_step_without_loss() {
        let mut b = adaptive_jb(100);
        let arrival = |s: u16| {
            let base = u64::from(s) * 20_000;
            Some(if s >= 10 { base + 150_000 } else { base })
        };
        let got = run_stream(&mut b, 40, 900_000, arrival);
        let stretched: Vec<_> = got.iter().filter(|g| g.0 == "plc").collect();
        assert_eq!(stretched.len(), 3, "{got:?}");
        assert!(stretched.iter().all(|g| g.1 == Some(10)), "{got:?}");
        // Hepsi sırayla, atlamasız çalınır.
        let played: Vec<_> = got.iter().filter(|g| g.0 == "pkt").map(|g| g.1).collect();
        assert_eq!(played, (0..=37u16).map(Some).collect::<Vec<_>>(), "{got:?}");
        let s = b.stats();
        assert_eq!((s.concealed, s.late, s.lost()), (0, 0, 0), "{s:?}");
        let ts = b.time_scale_stats();
        assert_eq!((ts.stretched, ts.stretch_absorbed), (3, 0));
        assert_eq!(ts.net_stretch_frames(), 3);
    }

    /// T009: genişletme sonrası paketlerin kayıp olduğu anlaşılırsa (arkadan paket geldi)
    /// delikler ses üretmeden atlanır: toplam PLC frame'i = kayıp; gecikme hedefe döner.
    #[test]
    fn stretch_credit_turns_into_loss_when_burst_was_lost() {
        let mut b = adaptive_jb(100);
        let arrival = |s: u16| (!(10..20).contains(&s)).then_some(u64::from(s) * 20_000);
        let got = run_stream(&mut b, 40, 800_000, arrival);
        let plc_frames = got.iter().filter(|g| g.0 == "plc").count();
        assert_eq!(plc_frames, 10, "{got:?}");
        let s = b.stats();
        assert_eq!(s.concealed, 10, "{s:?}");
        let ts = b.time_scale_stats();
        assert_eq!(ts.stretched, 4, "{ts:?}");
        assert_eq!(ts.stretch_absorbed, 4, "{ts:?}");
        assert_eq!(ts.net_stretch_frames(), 0);
        // 20, varışından hedef (100 ms) sonra çalınır: gecikme büyümedi.
        let idx20 = got.iter().position(|g| *g == ("pkt", Some(20))).unwrap();
        assert_eq!(idx20 as u64 * 20_000, 20 * 20_000 + 100_000, "{got:?}");
        assert_eq!(s.late, 0);
    }

    /// L1: genişletme → beklenen gerçek paket çalındı (kredi sıfırlanır) → sonra gerçek bir
    /// delik: delik PLC ile **duyulur** (sessizce emilmez); eski genişletme kredisi sonraki
    /// kayıpları yutmaz.
    #[test]
    fn stretch_credit_resets_after_real_packet() {
        let mut b = adaptive_jb(100);
        // 10'dan itibaren +150 ms (genişletme), 20'den sonra gecikme 10 ms'lik adımlarla
        // +100 ms'ye iner (tampon 2–3 frame dolar: delik anında arkada paket var, genişletme
        // değil gerçek kayıp yolu). 25 kayıp.
        let arrival = |s: u16| {
            let base = u64::from(s) * 20_000;
            let extra = match s {
                0..=9 => 0,
                10..=19 => 150_000,
                _ => 150_000 - 10_000 * u64::from((s - 19).min(5)),
            };
            (s != 25).then_some(base + extra)
        };
        // Akış sonu (tampon boşalınca yeni genişletme) ölçüme girmesin: 38 çalınınca dur.
        let got = run_stream(&mut b, 40, 900_000, arrival);
        let ts = b.time_scale_stats();
        assert_eq!(ts.stretched, 3, "{got:?}");
        assert_eq!(ts.stretch_absorbed, 0, "{ts:?} {got:?}");
        assert!(got.contains(&("plc", Some(25))), "{got:?}");
        assert_eq!(b.stats().concealed, 1, "{:?}", b.stats());
        // 26, 24'ten iki frame sonra çalınır (25'in yeri PLC ile doldu; gecikme korunur).
        let i24 = got.iter().position(|g| *g == ("pkt", Some(24))).unwrap();
        let i26 = got.iter().position(|g| *g == ("pkt", Some(26))).unwrap();
        assert_eq!(i26 - i24, 2, "{got:?}");
    }

    /// Uyarlama kapalı (sabit politika, T003): aynı gecikme sıçramasında genişletme yok —
    /// davranış T003 ile aynı (gizleme + geç paket). M2: hedef/fazlalık ne olursa olsun
    /// (`Decelerate`'in eskiden tetiklendiği (100, 20) ve (80, 60) dahil) genişletme 0.
    #[test]
    fn fixed_policy_never_stretches() {
        for (target, excess) in [(40u32, 60u32), (100, 60), (80, 60), (100, 20), (200, 20)] {
            let mut b = JitterBuffer::new(
                JitterConfig::default(),
                Box::new(FixedPolicy::new(target, excess)),
            )
            .unwrap();
            let arrival = |s: u16| {
                let base = u64::from(s) * 20_000;
                Some(if s >= 10 { base + 150_000 } else { base })
            };
            let _ = run_stream(&mut b, 40, 900_000, arrival);
            // Akış sonunda tampon boşalırken de (gizleme koşusu) genişletme yok.
            let ts = b.time_scale_stats();
            assert_eq!(ts.stretched, 0, "FixedPolicy({target}, {excess}): {ts:?}");
            assert_eq!(
                ts,
                TimeScaleStats::default(),
                "FixedPolicy({target}, {excess})"
            );
            if target < 150 {
                // Hedef sıçramayı karşılamıyor: T003 gibi gizleme (+ geç paket).
                assert!(b.stats().concealed > 0, "FixedPolicy({target}, {excess})");
            }
        }
    }

    /// Genişletme sırasında yeni konuşma (zaman damgası sıçramış) reddedilmez, yeniden eşlenir.
    #[test]
    fn talkspurt_resume_during_stretch_resyncs() {
        let mut b = adaptive_jb(100);
        let mut t = 0u64;
        for s in 0..6u16 {
            b.push(&pkt(s, AudioFlags::empty()), t);
            let _ = b.pop(t);
            t += 20_000;
        }
        // Akış durur (son SILENCE kayboldu); tampon boşalınca genişletme başlar.
        let mut kinds = Vec::new();
        for _ in 0..8 {
            kinds.push(kind(&b.pop(t)));
            t += 20_000;
        }
        assert!(b.time_scale_stats().stretched > 0, "{kinds:?}");
        let mut p = pkt(6, AudioFlags::empty());
        p.timestamp = p.timestamp.wrapping_add(50 * F);
        assert_eq!(b.push(&p, t), PushOutcome::Resynced);
    }

    #[test]
    fn jitter_estimate_tracks_arrival_variation() {
        let mut steady = jb(40);
        let mut jittery = jb(40);
        let mut state = 1u64;
        for s in 0..500u16 {
            let base = u64::from(s) * 20_000;
            steady.push(&pkt(s, AudioFlags::empty()), base);
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let jit = (state >> 33) % 10_000;
            jittery.push(&pkt(s, AudioFlags::empty()), base + jit);
            steady.pop(base);
            jittery.pop(base);
        }
        assert_eq!(steady.stats().jitter_us, 0);
        let j = jittery.stats().jitter_us;
        // Düzgün 0..10 ms gecikme: beklenen |D| ≈ 3.3 ms.
        assert!((2_000..5_000).contains(&j), "{j}");
    }
}
