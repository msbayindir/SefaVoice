//! TOC baytından mod/bant okuma (RFC 6716 §3.1) ve SILK LBRR bayrağı (RFC 6716 §4.1, §4.2.3).
//!
//! Tüm işlevler saf, allocation'sız ve panik üretmez: karşıdan gelen (güvenilmeyen) paketler
//! üzerinde çağrılabilir. Paket uzunluğu [`MAX_OPUS_PAYLOAD`] ile sınırlıdır.
//!
//! ```
//! use sv_codec::toc::{OpusBandwidth, OpusMode, Toc};
//!
//! // config 15 (hybrid FB 20 ms), mono, tek frame.
//! let toc = Toc::parse(15 << 3);
//! assert_eq!(toc.mode, OpusMode::Hybrid);
//! assert_eq!(toc.bandwidth, OpusBandwidth::Full);
//! assert_eq!(toc.frame_samples_48k, 960);
//! ```

// Ağdan gelen bayt üzerinde çalışır: dizin/aritmetik panik yolu yok.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use sv_core::net::datagram::MAX_OPUS_PAYLOAD;

/// Opus kodlama modu (TOC yapılandırma numarasından).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OpusMode {
    /// Yalnız SILK (yapılandırma 0–11).
    SilkOnly,
    /// SILK + CELT (yapılandırma 12–15).
    Hybrid,
    /// Yalnız CELT (yapılandırma 16–31).
    CeltOnly,
}

impl OpusMode {
    /// Histogram dizini (0..3).
    pub const fn index(self) -> usize {
        match self {
            Self::SilkOnly => 0,
            Self::Hybrid => 1,
            Self::CeltOnly => 2,
        }
    }
}

/// Ses bandı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OpusBandwidth {
    /// Dar bant (4 kHz).
    Narrow,
    /// Orta bant (6 kHz).
    Medium,
    /// Geniş bant (8 kHz).
    Wide,
    /// Süper geniş bant (12 kHz).
    SuperWide,
    /// Tam bant (20 kHz).
    Full,
}

impl OpusBandwidth {
    /// Histogram dizini (0..5).
    pub const fn index(self) -> usize {
        match self {
            Self::Narrow => 0,
            Self::Medium => 1,
            Self::Wide => 2,
            Self::SuperWide => 3,
            Self::Full => 4,
        }
    }
}

/// Çözülmüş TOC baytı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Toc {
    /// Mod.
    pub mode: OpusMode,
    /// Bant.
    pub bandwidth: OpusBandwidth,
    /// Tek frame'in süresi, 48 kHz örnek (120 = 2.5 ms … 2880 = 60 ms).
    pub frame_samples_48k: u16,
    /// Stereo bayrağı.
    pub stereo: bool,
    /// Frame sayısı kodu `c` (0: tek, 1: iki eşit, 2: iki farklı, 3: değişken).
    pub frame_count_code: u8,
}

impl Toc {
    /// TOC baytını çözer (her bayt geçerli bir TOC'tur).
    pub const fn parse(byte: u8) -> Self {
        let config = byte >> 3;
        let stereo = (byte >> 2) & 1 == 1;
        let frame_count_code = byte & 0x03;
        let (mode, bandwidth, frame_samples_48k) = match config {
            0..=11 => {
                let bw = match config >> 2 {
                    0 => OpusBandwidth::Narrow,
                    1 => OpusBandwidth::Medium,
                    _ => OpusBandwidth::Wide,
                };
                // 10, 20, 40, 60 ms.
                let samples = match config & 0x03 {
                    0 => 480,
                    1 => 960,
                    2 => 1920,
                    _ => 2880,
                };
                (OpusMode::SilkOnly, bw, samples)
            }
            12..=15 => {
                let bw = if config < 14 {
                    OpusBandwidth::SuperWide
                } else {
                    OpusBandwidth::Full
                };
                // 10, 20 ms.
                let samples = if config & 0x01 == 0 { 480 } else { 960 };
                (OpusMode::Hybrid, bw, samples)
            }
            _ => {
                let bw = match (config >> 2) & 0x03 {
                    // 16–19
                    0 => OpusBandwidth::Narrow,
                    // 20–23
                    1 => OpusBandwidth::Wide,
                    // 24–27
                    2 => OpusBandwidth::SuperWide,
                    // 28–31
                    _ => OpusBandwidth::Full,
                };
                // 2.5, 5, 10, 20 ms.
                let samples = match config & 0x03 {
                    0 => 120,
                    1 => 240,
                    2 => 480,
                    _ => 960,
                };
                (OpusMode::CeltOnly, bw, samples)
            }
        };
        Self {
            mode,
            bandwidth,
            frame_samples_48k,
            stereo,
            frame_count_code,
        }
    }
}

/// Paketin TOC'u; boş ya da [`MAX_OPUS_PAYLOAD`]'dan uzun pakette `None`.
pub fn packet_toc(packet: &[u8]) -> Option<Toc> {
    if packet.len() > MAX_OPUS_PAYLOAD {
        return None;
    }
    packet.first().map(|b| Toc::parse(*b))
}

/// Opus paketinin azami süresi (48 kHz örnek): 120 ms (RFC 6716 §3.2.5).
pub const MAX_PACKET_SAMPLES_48K: u32 = 5760;

/// Paketteki frame sayısı (RFC 6716 §3.2); biçim geçersizse `None`.
pub fn packet_frame_count(packet: &[u8]) -> Option<u8> {
    let toc = packet_toc(packet)?;
    match toc.frame_count_code {
        0 => Some(1),
        1 | 2 => Some(2),
        _ => {
            let count = packet.get(1)? & 0x3F;
            if count == 0 { None } else { Some(count) }
        }
    }
}

/// Paketin toplam süresi (48 kHz örnek). Biçim geçersizse ya da 120 ms'yi aşarsa `None`.
/// Decoder'a çıktı tamponu boyutlandırmadan önce sınır denetimi için kullanılır.
pub fn packet_samples_48k(packet: &[u8]) -> Option<u32> {
    let toc = packet_toc(packet)?;
    let frames = packet_frame_count(packet)?;
    let total = u32::from(toc.frame_samples_48k).checked_mul(u32::from(frames))?;
    if total > MAX_PACKET_SAMPLES_48K {
        None
    } else {
        Some(total)
    }
}

/// Paketin LBRR (in-band FEC) taşıyıp taşımadığı.
///
/// - CELT-only paket: `Some(false)` (LBRR yalnız SILK/hybrid'de vardır).
/// - Mono, tek frame'li (kod 0) SILK/hybrid paket: SILK başlığındaki VAD bitlerinden sonra
///   gelen LBRR bayrağı range decoder ile okunur.
/// - Diğerleri (stereo, çok frame'li, boş ya da aşırı uzun): `None` (bilinmiyor).
///
/// Paket N'deki LBRR, frame N−1'in yedeğidir. Sonuç, S4'te libopus
/// `opus_packet_has_lbrr()` ile çapraz denetlenen ayrıştırıcıyla aynıdır.
pub fn has_lbrr(packet: &[u8]) -> Option<bool> {
    let toc = packet_toc(packet)?;
    if toc.mode == OpusMode::CeltOnly {
        return Some(false);
    }
    if toc.stereo || toc.frame_count_code != 0 {
        return None;
    }
    let payload = packet.get(1..)?;
    if payload.is_empty() {
        // DTX/PLC frame: SILK verisi yok.
        return Some(false);
    }
    // SILK frame sayısı: 10/20 ms → 1, 40 ms → 2, 60 ms → 3; her biri için bir VAD biti.
    let silk_frames: u8 = match toc.frame_samples_48k {
        1920 => 2,
        2880 => 3,
        _ => 1,
    };
    let mut dec = RangeDecoder::new(payload);
    for _ in 0..silk_frames {
        let _vad = dec.bit_logp(1);
    }
    Some(dec.bit_logp(1))
}

/// Mod/bant histogramı (TOC ölçümü; ADR-004 "T003 kapısı").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModeHistogram {
    /// Toplam paket.
    pub packets: u64,
    /// Mod başına paket ([`OpusMode::index`]).
    pub modes: [u64; 3],
    /// Bant başına paket ([`OpusBandwidth::index`]).
    pub bandwidths: [u64; 5],
    /// LBRR taşıyan paket.
    pub lbrr: u64,
    /// LBRR durumu okunamayan paket (stereo, çok frame'li).
    pub lbrr_unknown: u64,
    /// 20 ms mono tek frame olmayan paket.
    pub non_20ms_mono: u64,
    /// Geçersiz (boş ya da aşırı uzun) paket.
    pub invalid: u64,
    /// Toplam yük baytı.
    pub bytes: u64,
}

impl ModeHistogram {
    /// Paketi sayar. Allocation yapmaz.
    pub fn record(&mut self, packet: &[u8]) {
        self.packets = self.packets.saturating_add(1);
        let Some(toc) = packet_toc(packet) else {
            self.invalid = self.invalid.saturating_add(1);
            return;
        };
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(packet.len()).unwrap_or(u64::MAX));
        if let Some(m) = self.modes.get_mut(toc.mode.index()) {
            *m = m.saturating_add(1);
        }
        if let Some(b) = self.bandwidths.get_mut(toc.bandwidth.index()) {
            *b = b.saturating_add(1);
        }
        if toc.stereo || toc.frame_count_code != 0 || toc.frame_samples_48k != 960 {
            self.non_20ms_mono = self.non_20ms_mono.saturating_add(1);
        }
        match has_lbrr(packet) {
            Some(true) => self.lbrr = self.lbrr.saturating_add(1),
            Some(false) => {}
            None => self.lbrr_unknown = self.lbrr_unknown.saturating_add(1),
        }
    }

    /// İki histogramın toplamı.
    pub fn merge(&mut self, other: &Self) {
        self.packets = self.packets.saturating_add(other.packets);
        for (a, b) in self.modes.iter_mut().zip(other.modes.iter()) {
            *a = a.saturating_add(*b);
        }
        for (a, b) in self.bandwidths.iter_mut().zip(other.bandwidths.iter()) {
            *a = a.saturating_add(*b);
        }
        self.lbrr = self.lbrr.saturating_add(other.lbrr);
        self.lbrr_unknown = self.lbrr_unknown.saturating_add(other.lbrr_unknown);
        self.non_20ms_mono = self.non_20ms_mono.saturating_add(other.non_20ms_mono);
        self.invalid = self.invalid.saturating_add(other.invalid);
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

// --- range decoder (yalnız `ec_dec_bit_logp` için gereken kısım; RFC 6716 §4.1) ---

const EC_SYM_BITS: u32 = 8;
const EC_CODE_EXTRA: u32 = 7;
const EC_CODE_BOT: u32 = 1 << 23;
const EC_CODE_TOP: u32 = 1 << 31;
const EC_SYM_MAX: u32 = 255;

struct RangeDecoder<'a> {
    buf: &'a [u8],
    offs: usize,
    rem: u32,
    rng: u32,
    val: u32,
}

impl<'a> RangeDecoder<'a> {
    fn new(buf: &'a [u8]) -> Self {
        let mut d = Self {
            buf,
            offs: 0,
            rem: 0,
            rng: 1 << EC_CODE_EXTRA,
            val: 0,
        };
        d.rem = d.read_byte();
        // rng = 128, rem >> 1 <= 127: taşma yok.
        d.val = d
            .rng
            .wrapping_sub(1)
            .wrapping_sub(d.rem >> (EC_SYM_BITS - EC_CODE_EXTRA));
        d.normalize();
        d
    }

    fn read_byte(&mut self) -> u32 {
        match self.buf.get(self.offs) {
            Some(b) => {
                self.offs = self.offs.saturating_add(1);
                u32::from(*b)
            }
            // Tampon bitince sıfır okunur (libopus `ec_read_byte`).
            None => 0,
        }
    }

    fn normalize(&mut self) {
        while self.rng <= EC_CODE_BOT {
            self.rng <<= EC_SYM_BITS;
            let mut sym = self.rem;
            self.rem = self.read_byte();
            sym = ((sym << EC_SYM_BITS) | self.rem) >> (EC_SYM_BITS - EC_CODE_EXTRA);
            self.val =
                ((self.val << EC_SYM_BITS).wrapping_add(EC_SYM_MAX & !sym)) & (EC_CODE_TOP - 1);
        }
    }

    fn bit_logp(&mut self, logp: u32) -> bool {
        let r = self.rng;
        let d = self.val;
        let s = r >> logp;
        let ret = d < s;
        if !ret {
            self.val = d.wrapping_sub(s);
        }
        self.rng = if ret { s } else { r.wrapping_sub(s) };
        self.normalize();
        ret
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

    #[test]
    fn toc_table_matches_rfc6716() {
        // (config, mode, bw, samples)
        let cases = [
            (0u8, OpusMode::SilkOnly, OpusBandwidth::Narrow, 480u16),
            (1, OpusMode::SilkOnly, OpusBandwidth::Narrow, 960),
            (3, OpusMode::SilkOnly, OpusBandwidth::Narrow, 2880),
            (5, OpusMode::SilkOnly, OpusBandwidth::Medium, 960),
            (9, OpusMode::SilkOnly, OpusBandwidth::Wide, 960),
            (11, OpusMode::SilkOnly, OpusBandwidth::Wide, 2880),
            (12, OpusMode::Hybrid, OpusBandwidth::SuperWide, 480),
            (13, OpusMode::Hybrid, OpusBandwidth::SuperWide, 960),
            (14, OpusMode::Hybrid, OpusBandwidth::Full, 480),
            (15, OpusMode::Hybrid, OpusBandwidth::Full, 960),
            (16, OpusMode::CeltOnly, OpusBandwidth::Narrow, 120),
            (21, OpusMode::CeltOnly, OpusBandwidth::Wide, 240),
            (26, OpusMode::CeltOnly, OpusBandwidth::SuperWide, 480),
            (31, OpusMode::CeltOnly, OpusBandwidth::Full, 960),
        ];
        for (config, mode, bw, samples) in cases {
            let t = Toc::parse(config << 3);
            assert_eq!(
                (t.mode, t.bandwidth, t.frame_samples_48k),
                (mode, bw, samples),
                "config {config}"
            );
            assert!(!t.stereo);
            assert_eq!(t.frame_count_code, 0);
        }
        let t = Toc::parse((31 << 3) | 0x04 | 0x03);
        assert!(t.stereo);
        assert_eq!(t.frame_count_code, 3);
    }

    #[test]
    fn frame_count_and_duration_bounds() {
        assert_eq!(packet_toc(&[]), None);
        assert_eq!(packet_samples_48k(&[]), None);
        // Kod 0: 1 frame.
        assert_eq!(packet_samples_48k(&[31 << 3, 0]), Some(960));
        // Kod 1: 2 frame.
        assert_eq!(packet_samples_48k(&[(31 << 3) | 1, 0, 0]), Some(1920));
        // Kod 3: sayı bayt 1'de; eksikse geçersiz.
        assert_eq!(packet_frame_count(&[(31 << 3) | 3]), None);
        assert_eq!(packet_frame_count(&[(31 << 3) | 3, 0]), None);
        assert_eq!(packet_samples_48k(&[(31 << 3) | 3, 6]), Some(5760));
        // 7 × 20 ms = 140 ms > 120 ms: geçersiz.
        assert_eq!(packet_samples_48k(&[(31 << 3) | 3, 7]), None);
        // 48 × 2.5 ms = 120 ms: sınırda geçerli.
        assert_eq!(packet_samples_48k(&[(16 << 3) | 3, 48]), Some(5760));
        // Aşırı uzun paket.
        let big = [31u8 << 3; MAX_OPUS_PAYLOAD + 1];
        assert_eq!(packet_toc(&big), None);
        assert_eq!(has_lbrr(&big), None);
    }

    #[test]
    fn lbrr_flag_basic_cases() {
        // CELT: LBRR yok.
        assert_eq!(has_lbrr(&[31 << 3, 0x12, 0x34]), Some(false));
        // Stereo ya da çok frame'li: bilinmiyor.
        assert_eq!(has_lbrr(&[(15 << 3) | 0x04, 0x00]), None);
        assert_eq!(has_lbrr(&[(15 << 3) | 0x01, 0x00]), None);
        // Boş SILK frame (DTX): LBRR yok.
        assert_eq!(has_lbrr(&[15 << 3]), Some(false));
    }

    #[test]
    fn pseudo_random_packets_never_panic() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut buf = [0u8; MAX_OPUS_PAYLOAD + 4];
        let mut hist = ModeHistogram::default();
        for _ in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % (buf.len() as u64 + 1)) as usize;
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (state.rotate_left((i % 64) as u32) & 0xFF) as u8;
            }
            let p = &buf[..len];
            let _ = packet_samples_48k(p);
            let _ = has_lbrr(p);
            hist.record(p);
        }
        assert_eq!(hist.packets, 20_000);
        assert_eq!(
            hist.modes.iter().sum::<u64>() + hist.invalid,
            hist.packets,
            "her paket ya bir moda ya geçersize sayılır"
        );
    }
}
