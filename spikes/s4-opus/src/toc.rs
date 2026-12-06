//! Opus packet inspection: TOC byte (RFC 6716 §3.1) and the SILK LBRR header
//! flag (RFC 6716 §4.1 range decoder + §4.2.3 header bits).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mode {
    Silk,
    Hybrid,
    Celt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Bw {
    Nb,
    Mb,
    Wb,
    Swb,
    Fb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toc {
    pub mode: Mode,
    pub bw: Bw,
    /// Frame duration in units of 0.5 ms (5 = 2.5 ms, 40 = 20 ms).
    pub frame_half_ms: u32,
    pub stereo: bool,
    /// Frame-count code c (0..=3).
    pub code: u8,
}

pub fn parse_toc(toc: u8) -> Toc {
    let config = toc >> 3;
    let stereo = (toc >> 2) & 1 == 1;
    let code = toc & 3;
    let (mode, bw, frame_half_ms) = match config {
        0..=11 => {
            let bw = match config / 4 {
                0 => Bw::Nb,
                1 => Bw::Mb,
                _ => Bw::Wb,
            };
            let d = [20, 40, 80, 120][(config % 4) as usize];
            (Mode::Silk, bw, d)
        }
        12..=15 => {
            let bw = if config < 14 { Bw::Swb } else { Bw::Fb };
            let d = [20, 40][(config % 2) as usize];
            (Mode::Hybrid, bw, d)
        }
        _ => {
            let bw = match (config - 16) / 4 {
                0 => Bw::Nb,
                1 => Bw::Wb,
                2 => Bw::Swb,
                _ => Bw::Fb,
            };
            let d = [5, 10, 20, 40][(config % 4) as usize];
            (Mode::Celt, bw, d)
        }
    };
    Toc {
        mode,
        bw,
        frame_half_ms,
        stereo,
        code,
    }
}

/// Minimal range decoder, only what is needed for `ec_dec_bit_logp`.
struct RangeDec<'a> {
    buf: &'a [u8],
    offs: usize,
    rem: u32,
    rng: u32,
    val: u32,
}

const EC_SYM_BITS: u32 = 8;
const EC_CODE_EXTRA: u32 = 7;
const EC_CODE_BOT: u32 = 1 << 23;
const EC_CODE_TOP: u32 = 1 << 31;
const EC_SYM_MAX: u32 = 255;

impl<'a> RangeDec<'a> {
    fn new(buf: &'a [u8]) -> Self {
        let mut d = RangeDec {
            buf,
            offs: 0,
            rem: 0,
            rng: 0,
            val: 0,
        };
        d.rem = d.read_byte();
        d.rng = 1 << EC_CODE_EXTRA;
        d.val = d.rng - 1 - (d.rem >> (EC_SYM_BITS - EC_CODE_EXTRA));
        d.normalize();
        d
    }
    fn read_byte(&mut self) -> u32 {
        if self.offs < self.buf.len() {
            let b = self.buf[self.offs];
            self.offs += 1;
            b as u32
        } else {
            0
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
            self.val = d - s;
        }
        self.rng = if ret { s } else { r - s };
        self.normalize();
        ret
    }
}

/// For a mono 20 ms SILK or hybrid frame payload (bytes after the TOC for
/// code 0), return (VAD flag, LBRR flag). Per RFC 6716 §4.2.3 / silk dec_API.c
/// the first range-coded symbols are one VAD flag per SILK frame followed by
/// the LBRR flag, each with probability 1/2 (logp = 1).
/// The LBRR flag in packet N means "this packet carries redundancy for frame N-1".
pub fn silk_header_flags(frame_payload: &[u8]) -> (bool, bool) {
    let mut d = RangeDec::new(frame_payload);
    let vad = d.bit_logp(1);
    let lbrr = d.bit_logp(1);
    (vad, lbrr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toc_table() {
        // config 15 (hybrid FB 20 ms), mono, code 0 => 15<<3 = 0x78
        let t = parse_toc(0x78);
        assert_eq!(
            (t.mode, t.bw, t.frame_half_ms, t.stereo, t.code),
            (Mode::Hybrid, Bw::Fb, 40, false, 0)
        );
        // config 31 (CELT FB 20 ms) => 0xF8
        let t = parse_toc(0xF8);
        assert_eq!((t.mode, t.bw, t.frame_half_ms), (Mode::Celt, Bw::Fb, 40));
        // config 9 (SILK WB 20 ms) => 0x48
        let t = parse_toc(0x48);
        assert_eq!((t.mode, t.bw, t.frame_half_ms), (Mode::Silk, Bw::Wb, 40));
        // config 1 (SILK NB 20 ms)
        let t = parse_toc(1 << 3);
        assert_eq!((t.mode, t.bw, t.frame_half_ms), (Mode::Silk, Bw::Nb, 40));
    }
}
