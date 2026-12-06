//! Ses datagramı tel biçimi (ARCHITECTURE §3).
//!
//! Her datagram 8 baytlık bir başlıkla başlar (tüm çok baytlı alanlar büyük endian):
//!
//! | Bayt | Alan |
//! |---|---|
//! | 0 | üst 4 bit: sürüm ([`DATAGRAM_VERSION`]); alt 4 bit: tip ([`DatagramKind`]) |
//! | 1 | bayraklar ([`AudioFlags`]); ayrılmış bitler sıfır olmalı |
//! | 2–3 | 16-bit sıra numarası (sarmalı) |
//! | 4–7 | 32-bit, 48 kHz örnek zaman damgası (sarmalı) |
//!
//! Tipler:
//! - [`DatagramKind::Audio`]: başlık + Opus yükü (≤ [`MAX_OPUS_PAYLOAD`] B).
//! - [`DatagramKind::ReceiverReport`]: başlık (bayraklar 0, zaman damgası 0 — ayrılmış,
//!   sıfır değilse reddedilir; sıra = rapor sayacı) +
//!   [`RECEIVER_REPORT_LEN`] B sabit gövde ([`ReceiverReport`]); saniyede bir.
//!
//! Ayrıştırıcılar saf fonksiyondur (`&[u8] -> Result`), allocation yapmaz, panik üretmez
//! ve fuzz hedefi olmaya uygundur (T004). Sürüm, tip, ayrılmış bit ve uzunluk denetimi
//! burada yapılır; sıra/zaman damgasının jitter buffer durumuna göre aralık denetimi
//! `sv-jitter`'dedir (yardımcılar: [`seq_delta`], [`timestamp_delta`]).
//!
//! ```
//! use sv_core::net::datagram::{
//!     encode_audio, parse_datagram, AudioFlags, Datagram, MAX_DATAGRAM_LEN,
//! };
//!
//! let mut buf = [0u8; MAX_DATAGRAM_LEN];
//! let flags = AudioFlags::NS_APPLIED;
//! let n = encode_audio(flags, 7, 960, &[0xF8, 0xFF, 0xFE], &mut buf).unwrap();
//! match parse_datagram(&buf[..n]).unwrap() {
//!     Datagram::Audio(p) => {
//!         assert_eq!(p.seq, 7);
//!         assert_eq!(p.timestamp, 960);
//!         assert!(p.flags.contains(AudioFlags::NS_APPLIED));
//!         assert_eq!(p.payload, &[0xF8u8, 0xFF, 0xFE][..]);
//!     }
//!     Datagram::ReceiverReport { .. } => unreachable!(),
//! }
//! // Sürüm 2 reddedilir.
//! buf[0] = 0x20;
//! assert!(parse_datagram(&buf[..n]).is_err());
//! ```

// Tel ayrıştırıcısı: dizin/aritmetik panik yolu yok (D11).
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use core::fmt;

use crate::error::WireError;

/// Datagram tel biçimi sürümü (başlığın üst 4 biti).
pub const DATAGRAM_VERSION: u8 = 1;

/// Başlık uzunluğu (B).
pub const HEADER_LEN: usize = 8;

/// Azami Opus yükü (B), RFC 6716.
pub const MAX_OPUS_PAYLOAD: usize = 1275;

/// Azami datagram uzunluğu (B): başlık + azami Opus yükü.
pub const MAX_DATAGRAM_LEN: usize = HEADER_LEN + MAX_OPUS_PAYLOAD;

/// Alıcı raporu gövdesinin uzunluğu (B).
pub const RECEIVER_REPORT_LEN: usize = 16;

/// Datagram tipi (başlığın alt 4 biti).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatagramKind {
    /// Opus ses frame'i.
    Audio,
    /// Alıcı raporu (saniyede bir).
    ReceiverReport,
}

impl DatagramKind {
    /// Tel üzerindeki 4 bitlik kod.
    pub const fn code(self) -> u8 {
        match self {
            Self::Audio => 0,
            Self::ReceiverReport => 1,
        }
    }

    /// 4 bitlik koddan çözer; bilinmeyen kod `None`.
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Audio),
            1 => Some(Self::ReceiverReport),
            _ => None,
        }
    }
}

/// Ses datagramı bayrakları.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AudioFlags(u8);

impl AudioFlags {
    /// DTX ya da susturma: bu frame'den sonraki boşluk **kayıp sayılmaz**, PLC çalıştırılmaz
    /// (ARCHITECTURE §6).
    pub const SILENCE: Self = Self(0x01);
    /// Gönderen gürültü bastırma uyguladı; alıcıda AI NS çalışmaz (ADR-005).
    pub const NS_APPLIED: Self = Self(0x02);
    /// Paket Opus FEC (LBRR) verisi taşıyor.
    pub const FEC: Self = Self(0x04);
    /// Tanımlı bitlerin maskesi; diğer bitler ayrılmıştır ve sıfır olmalıdır.
    pub const KNOWN_MASK: u8 = 0x07;

    /// Bayrak yok.
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Ham bayt.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Ham bayttan çözer; ayrılmış bit varsa `None`.
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if (bits & !Self::KNOWN_MASK) != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    /// `other`'daki tüm bitler bu kümede mi.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// İki kümenin birleşimi.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// `other`'daki bitleri `on` değerine göre açar ya da kapatır.
    pub const fn with(self, other: Self, on: bool) -> Self {
        if on {
            Self(self.0 | other.0)
        } else {
            Self(self.0 & !other.0)
        }
    }
}

impl fmt::Debug for AudioFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioFlags")
            .field("silence", &self.contains(Self::SILENCE))
            .field("ns_applied", &self.contains(Self::NS_APPLIED))
            .field("fec", &self.contains(Self::FEC))
            .finish()
    }
}

/// Çözülmüş 8 baytlık başlık.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DatagramHeader {
    /// Datagram tipi.
    pub kind: DatagramKind,
    /// Bayraklar (alıcı raporunda boş olmalı).
    pub flags: AudioFlags,
    /// 16-bit sıra numarası.
    pub seq: u16,
    /// 32-bit, 48 kHz zaman damgası.
    pub timestamp: u32,
}

impl DatagramHeader {
    /// Başlığı 8 bayta kodlar.
    pub const fn encode(&self) -> [u8; HEADER_LEN] {
        let seq = self.seq.to_be_bytes();
        let ts = self.timestamp.to_be_bytes();
        [
            (DATAGRAM_VERSION << 4) | self.kind.code(),
            self.flags.bits(),
            seq[0],
            seq[1],
            ts[0],
            ts[1],
            ts[2],
            ts[3],
        ]
    }

    /// Girdinin ilk 8 baytını başlık olarak çözer (sürüm, tip ve bayrak denetimiyle).
    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let Some((head, _)) = bytes.split_first_chunk::<HEADER_LEN>() else {
            return Err(WireError::TooShort);
        };
        let [b0, b1, s0, s1, t0, t1, t2, t3] = *head;
        let version = b0 >> 4;
        if version != DATAGRAM_VERSION {
            return Err(WireError::UnsupportedVersion(version));
        }
        let kind_code = b0 & 0x0F;
        let Some(kind) = DatagramKind::from_code(kind_code) else {
            return Err(WireError::UnknownKind(kind_code));
        };
        let Some(flags) = AudioFlags::from_bits(b1) else {
            return Err(WireError::ReservedBitsSet);
        };
        Ok(Self {
            kind,
            flags,
            seq: u16::from_be_bytes([s0, s1]),
            timestamp: u32::from_be_bytes([t0, t1, t2, t3]),
        })
    }
}

/// Çözülmüş ses paketi; yük girdiye ödünç bağlıdır (kopya yok).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AudioPacket<'a> {
    /// Bayraklar.
    pub flags: AudioFlags,
    /// Sıra numarası.
    pub seq: u16,
    /// 48 kHz zaman damgası.
    pub timestamp: u32,
    /// Opus yükü (1..=1275 B; [`AudioFlags::SILENCE`] ile 0 B olabilir).
    pub payload: &'a [u8],
}

impl fmt::Debug for AudioPacket<'_> {
    /// Ses içeriği loglanmaz: yalnızca yük uzunluğu yazılır.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioPacket")
            .field("flags", &self.flags)
            .field("seq", &self.seq)
            .field("timestamp", &self.timestamp)
            .field("payload_len", &self.payload.len())
            .finish()
    }
}

/// Alıcı raporu gövdesi (16 B, büyük endian). Karşıdan gelen güvenilmeyen girdidir:
/// ayrıştırıcı tutarlılık denetler, tüketici (T009) ayrıca değerleri sınırlar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ReceiverReport {
    /// Raporun kapsadığı süre (ms), 1..=10000.
    pub interval_ms: u16,
    /// Aralıkta beklenen ses paketi sayısı (sıra numarasından).
    pub expected: u16,
    /// Aralıkta alınan ses paketi sayısı (≤ `expected`).
    pub received: u16,
    /// Oynatma için geç kalıp atılan paket sayısı.
    pub late: u16,
    /// PLC ile gizlenen frame sayısı.
    pub concealed: u16,
    /// FEC ile kurtarılan frame sayısı.
    pub fec_recovered: u16,
    /// Varış jitter tahmini (ms).
    pub jitter_ms: u16,
    /// Jitter buffer derinliği (ms).
    pub buffer_depth_ms: u16,
}

impl ReceiverReport {
    /// `interval_ms` alanının üst sınırı.
    pub const MAX_INTERVAL_MS: u16 = 10_000;

    /// Gövdeyi kodlar.
    pub const fn encode(&self) -> [u8; RECEIVER_REPORT_LEN] {
        let a = self.interval_ms.to_be_bytes();
        let b = self.expected.to_be_bytes();
        let c = self.received.to_be_bytes();
        let d = self.late.to_be_bytes();
        let e = self.concealed.to_be_bytes();
        let g = self.fec_recovered.to_be_bytes();
        let h = self.jitter_ms.to_be_bytes();
        let i = self.buffer_depth_ms.to_be_bytes();
        [
            a[0], a[1], b[0], b[1], c[0], c[1], d[0], d[1], e[0], e[1], g[0], g[1], h[0], h[1],
            i[0], i[1],
        ]
    }

    /// Tam olarak [`RECEIVER_REPORT_LEN`] baytlık gövdeyi çözer ve tutarlılığı denetler.
    pub fn decode(body: &[u8]) -> Result<Self, WireError> {
        let raw: &[u8; RECEIVER_REPORT_LEN] = match body.try_into() {
            Ok(raw) => raw,
            Err(_) if body.len() < RECEIVER_REPORT_LEN => return Err(WireError::TooShort),
            Err(_) => return Err(WireError::TrailingBytes),
        };
        let [
            a0,
            a1,
            b0,
            b1,
            c0,
            c1,
            d0,
            d1,
            e0,
            e1,
            g0,
            g1,
            h0,
            h1,
            i0,
            i1,
        ] = *raw;
        let report = Self {
            interval_ms: u16::from_be_bytes([a0, a1]),
            expected: u16::from_be_bytes([b0, b1]),
            received: u16::from_be_bytes([c0, c1]),
            late: u16::from_be_bytes([d0, d1]),
            concealed: u16::from_be_bytes([e0, e1]),
            fec_recovered: u16::from_be_bytes([g0, g1]),
            jitter_ms: u16::from_be_bytes([h0, h1]),
            buffer_depth_ms: u16::from_be_bytes([i0, i1]),
        };
        if !report.is_consistent() {
            return Err(WireError::InvalidField);
        }
        Ok(report)
    }

    /// Alan tutarlılığı: `interval_ms` 1..=[`Self::MAX_INTERVAL_MS`] ve `received <= expected`.
    pub fn is_consistent(&self) -> bool {
        (1..=Self::MAX_INTERVAL_MS).contains(&self.interval_ms) && self.received <= self.expected
    }

    /// Aralıktaki kayıp oranı (binde), `expected == 0` iken 0.
    pub fn loss_permille(&self) -> u16 {
        if self.expected == 0 {
            return 0;
        }
        // `received <= expected` decode'da garanti edilir; elle kurulan değerde de taşmasız.
        let lost = u32::from(self.expected.saturating_sub(self.received));
        let permille = lost
            .saturating_mul(1000)
            .checked_div(u32::from(self.expected))
            .unwrap_or(0);
        u16::try_from(permille).unwrap_or(1000)
    }
}

/// Çözülmüş datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datagram<'a> {
    /// Ses paketi.
    Audio(AudioPacket<'a>),
    /// Alıcı raporu.
    ReceiverReport {
        /// Rapor sayacı (başlıktaki sıra alanı).
        seq: u16,
        /// Rapor gövdesi.
        report: ReceiverReport,
    },
}

/// Tam bir datagramı ayrıştırır (başlık + gövde). Allocation yapmaz, panik üretmez.
pub fn parse_datagram(bytes: &[u8]) -> Result<Datagram<'_>, WireError> {
    if bytes.len() > MAX_DATAGRAM_LEN {
        return Err(WireError::TooLong);
    }
    let header = DatagramHeader::decode(bytes)?;
    let body = bytes.get(HEADER_LEN..).unwrap_or(&[]);
    match header.kind {
        DatagramKind::Audio => {
            if body.is_empty() && !header.flags.contains(AudioFlags::SILENCE) {
                return Err(WireError::TooShort);
            }
            Ok(Datagram::Audio(AudioPacket {
                flags: header.flags,
                seq: header.seq,
                timestamp: header.timestamp,
                payload: body,
            }))
        }
        DatagramKind::ReceiverReport => {
            if header.flags != AudioFlags::empty() || header.timestamp != 0 {
                return Err(WireError::ReservedBitsSet);
            }
            Ok(Datagram::ReceiverReport {
                seq: header.seq,
                report: ReceiverReport::decode(body)?,
            })
        }
    }
}

/// Ses datagramını `out`'a kodlar, yazılan bayt sayısını döndürür. Allocation yapmaz.
///
/// Yük 1..=[`MAX_OPUS_PAYLOAD`] B olmalıdır; [`AudioFlags::SILENCE`] ile boş yük kabul edilir.
pub fn encode_audio(
    flags: AudioFlags,
    seq: u16,
    timestamp: u32,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, WireError> {
    if payload.len() > MAX_OPUS_PAYLOAD {
        return Err(WireError::TooLong);
    }
    if payload.is_empty() && !flags.contains(AudioFlags::SILENCE) {
        return Err(WireError::TooShort);
    }
    let total = HEADER_LEN.saturating_add(payload.len());
    let Some(dst) = out.get_mut(..total) else {
        return Err(WireError::BufferTooSmall);
    };
    let header = DatagramHeader {
        kind: DatagramKind::Audio,
        flags,
        seq,
        timestamp,
    };
    let (head, body) = dst.split_at_mut(HEADER_LEN);
    head.copy_from_slice(&header.encode());
    body.copy_from_slice(payload);
    Ok(total)
}

/// Alıcı raporu datagramını `out`'a kodlar, yazılan bayt sayısını döndürür.
pub fn encode_receiver_report(
    seq: u16,
    report: &ReceiverReport,
    out: &mut [u8],
) -> Result<usize, WireError> {
    if !report.is_consistent() {
        return Err(WireError::InvalidField);
    }
    let total = HEADER_LEN + RECEIVER_REPORT_LEN;
    let Some(dst) = out.get_mut(..total) else {
        return Err(WireError::BufferTooSmall);
    };
    let header = DatagramHeader {
        kind: DatagramKind::ReceiverReport,
        flags: AudioFlags::empty(),
        seq,
        timestamp: 0,
    };
    let (head, body) = dst.split_at_mut(HEADER_LEN);
    head.copy_from_slice(&header.encode());
    body.copy_from_slice(&report.encode());
    Ok(total)
}

/// Sarmalı 16-bit sıra farkı: `newer - older`, [-32768, 32767] aralığında.
/// Pozitif değer `newer`'ın ileride olduğunu gösterir.
pub const fn seq_delta(newer: u16, older: u16) -> i16 {
    newer.wrapping_sub(older) as i16
}

/// Sarmalı 32-bit zaman damgası farkı (örnek): `newer - older`.
pub const fn timestamp_delta(newer: u32, older: u32) -> i32 {
    newer.wrapping_sub(older) as i32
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

    fn sample_report() -> ReceiverReport {
        ReceiverReport {
            interval_ms: 1000,
            expected: 50,
            received: 48,
            late: 1,
            concealed: 2,
            fec_recovered: 1,
            jitter_ms: 7,
            buffer_depth_ms: 40,
        }
    }

    #[test]
    fn audio_roundtrip_all_flag_combinations() {
        let payload = [0x11u8; 160];
        for bits in 0..=AudioFlags::KNOWN_MASK {
            let flags = AudioFlags::from_bits(bits).unwrap();
            let mut buf = [0u8; MAX_DATAGRAM_LEN];
            let n = encode_audio(flags, 0xFFFF, 0xDEAD_BEEF, &payload, &mut buf).unwrap();
            assert_eq!(n, HEADER_LEN + payload.len());
            match parse_datagram(&buf[..n]).unwrap() {
                Datagram::Audio(p) => {
                    assert_eq!(p.flags, flags);
                    assert_eq!(p.seq, 0xFFFF);
                    assert_eq!(p.timestamp, 0xDEAD_BEEF);
                    assert_eq!(p.payload, &payload[..]);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn header_layout_is_fixed() {
        let h = DatagramHeader {
            kind: DatagramKind::Audio,
            flags: AudioFlags::SILENCE.union(AudioFlags::FEC),
            seq: 0x0102,
            timestamp: 0x0304_0506,
        };
        assert_eq!(h.encode(), [0x10, 0x05, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
        assert_eq!(DatagramHeader::decode(&h.encode()).unwrap(), h);
    }

    #[test]
    fn max_payload_accepted_and_oversize_rejected() {
        let mut buf = [0u8; MAX_DATAGRAM_LEN + 1];
        let payload = [0u8; MAX_OPUS_PAYLOAD + 1];
        assert_eq!(
            encode_audio(AudioFlags::empty(), 1, 1, &payload, &mut buf),
            Err(WireError::TooLong)
        );
        let n = encode_audio(
            AudioFlags::empty(),
            1,
            1,
            &payload[..MAX_OPUS_PAYLOAD],
            &mut buf,
        )
        .unwrap();
        assert_eq!(n, MAX_DATAGRAM_LEN);
        assert!(parse_datagram(&buf[..n]).is_ok());
        // Elle büyütülmüş datagram reddedilir.
        assert_eq!(
            parse_datagram(&buf[..MAX_DATAGRAM_LEN + 1]),
            Err(WireError::TooLong)
        );
    }

    #[test]
    fn empty_payload_only_with_silence() {
        let mut buf = [0u8; HEADER_LEN];
        assert_eq!(
            encode_audio(AudioFlags::empty(), 1, 1, &[], &mut buf),
            Err(WireError::TooShort)
        );
        let n = encode_audio(AudioFlags::SILENCE, 1, 1, &[], &mut buf).unwrap();
        assert_eq!(n, HEADER_LEN);
        assert!(matches!(
            parse_datagram(&buf[..n]),
            Ok(Datagram::Audio(AudioPacket { payload: &[], .. }))
        ));
        let mut no_silence = buf;
        no_silence[1] = 0;
        assert_eq!(parse_datagram(&no_silence), Err(WireError::TooShort));
    }

    #[test]
    fn rejects_bad_headers() {
        let mut buf = [0u8; 16];
        let n = encode_audio(AudioFlags::empty(), 1, 1, &[1, 2, 3], &mut buf).unwrap();
        let good = buf;
        assert!(parse_datagram(&good[..n]).is_ok());

        for len in 0..HEADER_LEN {
            assert_eq!(parse_datagram(&good[..len]), Err(WireError::TooShort));
        }
        let mut v0 = good;
        v0[0] = 0x00;
        assert_eq!(
            parse_datagram(&v0[..n]),
            Err(WireError::UnsupportedVersion(0))
        );
        let mut v15 = good;
        v15[0] = 0xF0;
        assert_eq!(
            parse_datagram(&v15[..n]),
            Err(WireError::UnsupportedVersion(15))
        );
        for kind in 2..=0x0Fu8 {
            let mut k = good;
            k[0] = 0x10 | kind;
            assert_eq!(parse_datagram(&k[..n]), Err(WireError::UnknownKind(kind)));
        }
        for bit in 3..8 {
            let mut r = good;
            r[1] = 1 << bit;
            assert_eq!(parse_datagram(&r[..n]), Err(WireError::ReservedBitsSet));
        }
    }

    #[test]
    fn encode_reports_small_buffer() {
        let mut small = [0u8; HEADER_LEN + 2];
        assert_eq!(
            encode_audio(AudioFlags::empty(), 1, 1, &[1, 2, 3], &mut small),
            Err(WireError::BufferTooSmall)
        );
        let mut rr = [0u8; HEADER_LEN + RECEIVER_REPORT_LEN - 1];
        assert_eq!(
            encode_receiver_report(1, &sample_report(), &mut rr),
            Err(WireError::BufferTooSmall)
        );
    }

    #[test]
    fn receiver_report_roundtrip_and_validation() {
        let report = sample_report();
        let mut buf = [0u8; MAX_DATAGRAM_LEN];
        let n = encode_receiver_report(9, &report, &mut buf).unwrap();
        assert_eq!(n, HEADER_LEN + RECEIVER_REPORT_LEN);
        assert_eq!(
            parse_datagram(&buf[..n]).unwrap(),
            Datagram::ReceiverReport { seq: 9, report }
        );
        assert_eq!(report.loss_permille(), 40);

        // Kısa ve uzun gövde.
        assert_eq!(parse_datagram(&buf[..n - 1]), Err(WireError::TooShort));
        assert_eq!(parse_datagram(&buf[..n + 1]), Err(WireError::TrailingBytes));
        // Rapor bayrak taşıyamaz.
        let mut flagged = buf;
        flagged[1] = AudioFlags::FEC.bits();
        assert_eq!(
            parse_datagram(&flagged[..n]),
            Err(WireError::ReservedBitsSet)
        );
        // Ayrılmış zaman damgası sıfır olmalı (her bayt ayrı ayrı).
        for i in 4..HEADER_LEN {
            let mut stamped = buf;
            stamped[i] = 1;
            assert_eq!(
                parse_datagram(&stamped[..n]),
                Err(WireError::ReservedBitsSet),
                "timestamp byte {i}"
            );
        }
        // received > expected tutarsız.
        let bad = ReceiverReport {
            received: 51,
            ..report
        };
        let mut body = [0u8; HEADER_LEN + RECEIVER_REPORT_LEN];
        body[..HEADER_LEN].copy_from_slice(&buf[..HEADER_LEN]);
        body[HEADER_LEN..].copy_from_slice(&bad.encode());
        assert_eq!(parse_datagram(&body), Err(WireError::InvalidField));
        assert_eq!(
            encode_receiver_report(1, &bad, &mut buf),
            Err(WireError::InvalidField)
        );
        // interval 0 ve sınır üstü.
        for interval in [0u16, ReceiverReport::MAX_INTERVAL_MS + 1] {
            let bad = ReceiverReport {
                interval_ms: interval,
                ..report
            };
            assert_eq!(
                ReceiverReport::decode(&bad.encode()),
                Err(WireError::InvalidField)
            );
        }
        assert_eq!(ReceiverReport::default().loss_permille(), 0);
    }

    #[test]
    fn wrapping_deltas() {
        assert_eq!(seq_delta(1, 0xFFFF), 2);
        assert_eq!(seq_delta(0xFFFF, 1), -2);
        assert_eq!(seq_delta(5, 5), 0);
        assert_eq!(timestamp_delta(480, u32::MAX - 479), 960);
        assert_eq!(timestamp_delta(0, 960), -960);
    }

    #[test]
    fn pseudo_random_input_never_panics() {
        // Deterministik xorshift: fuzz yerine geçmez (T004), panik/taşma regresyonu yakalar.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut buf = [0u8; MAX_DATAGRAM_LEN + 8];
        for _ in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = (state % (buf.len() as u64 + 1)) as usize;
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (state.rotate_left((i % 64) as u32) & 0xFF) as u8;
            }
            // İlk baytı bazen geçerli sürüme zorla ki gövde yolları da çalışsın.
            if state & 1 == 1 {
                buf[0] = 0x10 | (buf[0] & 0x01);
                buf[1] &= AudioFlags::KNOWN_MASK;
            }
            let _ = parse_datagram(&buf[..len]);
        }
    }
}
