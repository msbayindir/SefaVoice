//! Opus decoder: normal, FEC, PLC. Sahibi: T003.
//!
//! 48 kHz mono. Karar sırası (ADR-004, ADR-006) jitter buffer'dadır: frame N eksikse ve
//! N+1 tamponda LBRR taşıyorsa [`OpusDecoder::decode_fec`] (N+1'in yükü, N'nin süresi),
//! değilse [`OpusDecoder::conceal`] (PLC); `SILENCE` boşluğunda decoder çağrılmaz.
//!
//! **Girdi denetimi:** yük 1..=[`MAX_OPUS_PAYLOAD`] B olmalı ve TOC'tan okunan süre
//! çıktı tamponuna sığmalıdır; aksi hâlde libopus'a gitmeden hata döner. libopus hata
//! kodları yutulmaz ([`CodecError::Backend`]). Allocation yapmaz.
//!
//! ```
//! use sv_codec::decoder::OpusDecoder;
//! use sv_codec::encoder::OpusEncoder;
//! use sv_codec::profile;
//! use sv_core::net::datagram::MAX_OPUS_PAYLOAD;
//!
//! let mut enc = OpusEncoder::new(&profile::quality()).unwrap();
//! let mut dec = OpusDecoder::new().unwrap();
//! let mut pkt = [0u8; MAX_OPUS_PAYLOAD];
//! let n = enc.encode(&[0.0f32; 960], &mut pkt).unwrap().len;
//! let mut pcm = [0.0f32; 960];
//! assert_eq!(dec.decode(&pkt[..n], &mut pcm).unwrap(), 960);
//! assert_eq!(dec.conceal(&mut pcm).unwrap(), 960); // kayıp frame: PLC
//! ```

use opus::Channels;
use sv_core::audio::SAMPLE_RATE_HZ;
use sv_core::error::CodecError;
use sv_core::net::datagram::MAX_OPUS_PAYLOAD;

use crate::encoder::{OPUS_BAD_ARG, backend_error};
use crate::toc::{MAX_PACKET_SAMPLES_48K, packet_samples_48k};

/// PLC/FEC çıktı uzunluğunun katı olması gereken birim (2.5 ms @ 48 kHz).
pub const MIN_FRAME_SAMPLES: usize = 120;

/// Bir çağrıda üretilebilecek en uzun çıktı (120 ms @ 48 kHz).
pub const MAX_OUTPUT_SAMPLES: usize = MAX_PACKET_SAMPLES_48K as usize;

/// 48 kHz mono Opus decoder.
pub struct OpusDecoder {
    inner: opus::Decoder,
}

impl core::fmt::Debug for OpusDecoder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OpusDecoder").finish_non_exhaustive()
    }
}

impl OpusDecoder {
    /// Decoder'ı kurar. RT dışında çağrılır (libopus bellek ayırır).
    pub fn new() -> Result<Self, CodecError> {
        let inner =
            opus::Decoder::new(SAMPLE_RATE_HZ, Channels::Mono).map_err(|e| backend_error(&e))?;
        Ok(Self { inner })
    }

    /// Alınan paketi çözer, `out`'a yazılan örnek sayısını döndürür.
    ///
    /// Hatalar: boş yük → `Backend(OPUS_INVALID_PACKET)`; > 1275 B → `PacketTooLarge`;
    /// TOC biçimi geçersiz → `Backend(OPUS_INVALID_PACKET)`; süre `out`'a sığmıyor →
    /// `Backend(OPUS_BUFFER_TOO_SMALL)`; libopus hatası → `Backend(kod)`.
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize, CodecError> {
        let out = Self::checked_output(packet, out)?;
        self.inner
            .decode_float(packet, out, false)
            .map_err(|e| backend_error(&e))
    }

    /// Kayıp frame'i bir sonraki paketin LBRR yedeğinden kurtarır. `out.len()` kayıp frame'in
    /// süresi olmalıdır (ör. 960); 2.5 ms'nin katı değilse `Backend(OPUS_BAD_ARG)`.
    /// Paket LBRR taşımıyorsa libopus kendiliğinden PLC uygular (bayrağı jitter buffer denetler).
    pub fn decode_fec(&mut self, next_packet: &[u8], out: &mut [f32]) -> Result<usize, CodecError> {
        Self::validate_payload(next_packet)?;
        let out = Self::checked_plc_output(out)?;
        self.inner
            .decode_float(next_packet, out, true)
            .map_err(|e| backend_error(&e))
    }

    /// Veri yokken PLC ile `out.len()` örnek üretir (2.5 ms'nin katı olmalı).
    pub fn conceal(&mut self, out: &mut [f32]) -> Result<usize, CodecError> {
        let out = Self::checked_plc_output(out)?;
        self.inner
            .decode_float(&[], out, false)
            .map_err(|e| backend_error(&e))
    }

    /// Decoder durumunu sıfırlar (yeniden bağlanma, akış yeniden başlangıcı).
    pub fn reset(&mut self) -> Result<(), CodecError> {
        self.inner.reset_state().map_err(|e| backend_error(&e))
    }

    fn validate_payload(packet: &[u8]) -> Result<(), CodecError> {
        if packet.len() > MAX_OPUS_PAYLOAD {
            return Err(CodecError::PacketTooLarge);
        }
        if packet.is_empty() {
            return Err(CodecError::Backend(opusic_sys::OPUS_INVALID_PACKET));
        }
        Ok(())
    }

    fn checked_output<'o>(packet: &[u8], out: &'o mut [f32]) -> Result<&'o mut [f32], CodecError> {
        Self::validate_payload(packet)?;
        let Some(samples) = packet_samples_48k(packet) else {
            return Err(CodecError::Backend(opusic_sys::OPUS_INVALID_PACKET));
        };
        let samples = usize::try_from(samples).unwrap_or(usize::MAX);
        if samples > out.len() {
            return Err(CodecError::Backend(opusic_sys::OPUS_BUFFER_TOO_SMALL));
        }
        // libopus'a yalnız gereken uzunluk verilir (sarmalayıcıdaki `i32` dönüşümü taşmaz).
        out.get_mut(..samples)
            .ok_or(CodecError::Backend(opusic_sys::OPUS_BUFFER_TOO_SMALL))
    }

    fn checked_plc_output(out: &mut [f32]) -> Result<&mut [f32], CodecError> {
        let n = out.len();
        if n == 0 || n > MAX_OUTPUT_SAMPLES || !n.is_multiple_of(MIN_FRAME_SAMPLES) {
            return Err(CodecError::Backend(OPUS_BAD_ARG));
        }
        Ok(out)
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
    use crate::encoder::OpusEncoder;
    use crate::profile;
    use sv_core::pipeline::EncoderControl;

    fn speechish(n_frames: usize) -> Vec<f32> {
        // Genlik modülasyonlu iki harmonik: SILK/hybrid'e girmesi için konuşmaya benzer zarf.
        (0..n_frames * 960)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let env = 0.5 + 0.5 * (2.0 * core::f32::consts::PI * 3.0 * t).sin();
                let f0 = 140.0 + 20.0 * (2.0 * core::f32::consts::PI * 0.5 * t).sin();
                0.25 * env
                    * ((2.0 * core::f32::consts::PI * f0 * t).sin()
                        + 0.5 * (2.0 * core::f32::consts::PI * 2.0 * f0 * t).sin())
            })
            .collect()
    }

    fn encode_all(params: &sv_core::pipeline::EncoderParams, pcm: &[f32]) -> Vec<Vec<u8>> {
        let mut enc = OpusEncoder::new(params).unwrap();
        let mut buf = [0u8; MAX_OPUS_PAYLOAD];
        pcm.as_chunks::<960>()
            .0
            .iter()
            .map(|f| {
                let n = enc.encode(f, &mut buf).unwrap().len;
                buf[..n].to_vec()
            })
            .collect()
    }

    #[test]
    fn malformed_and_oversized_packets_are_rejected_without_panic() {
        let mut dec = OpusDecoder::new().unwrap();
        let mut out = [0.0f32; 960];
        assert_eq!(
            dec.decode(&[], &mut out),
            Err(CodecError::Backend(opusic_sys::OPUS_INVALID_PACKET))
        );
        let big = [0xF8u8; MAX_OPUS_PAYLOAD + 1];
        assert_eq!(dec.decode(&big, &mut out), Err(CodecError::PacketTooLarge));
        assert_eq!(
            dec.decode_fec(&big, &mut out),
            Err(CodecError::PacketTooLarge)
        );
        // 60 ms SILK paketi 20 ms tampona sığmaz.
        assert_eq!(
            dec.decode(&[(3 << 3), 0, 0], &mut out),
            Err(CodecError::Backend(opusic_sys::OPUS_BUFFER_TOO_SMALL))
        );
        // Kod 3, sayı 0: geçersiz.
        assert_eq!(
            dec.decode(&[(31 << 3) | 3, 0], &mut out),
            Err(CodecError::Backend(opusic_sys::OPUS_INVALID_PACKET))
        );
        // PLC uzunluğu 2.5 ms'nin katı değil.
        assert_eq!(
            dec.conceal(&mut out[..100]),
            Err(CodecError::Backend(OPUS_BAD_ARG))
        );
        assert_eq!(dec.conceal(&mut []), Err(CodecError::Backend(OPUS_BAD_ARG)));

        // Rastgele baytlar: ya hata ya geçerli uzunluk; asla panik ya da taşma yok.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut buf = [0u8; MAX_OPUS_PAYLOAD];
        for _ in 0..3_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let len = 1 + (state % MAX_OPUS_PAYLOAD as u64) as usize;
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (state.rotate_left((i % 64) as u32) & 0xFF) as u8;
            }
            match dec.decode(&buf[..len], &mut out) {
                Ok(n) => assert!(n <= out.len()),
                Err(CodecError::Backend(code)) => assert!(code < 0),
                Err(e) => panic!("beklenmeyen hata {e:?}"),
            }
            let _ = dec.decode_fec(&buf[..len], &mut out);
        }
        dec.reset().unwrap();
    }

    #[test]
    fn fec_recovers_better_than_plc() {
        // Dayanıklı profil: kayıp frame'i bir sonraki paketin LBRR'ı kurtarır.
        let pcm = speechish(150);
        let pkts = encode_all(&profile::resilient(10, 32_000), &pcm);
        let mut reference = vec![0.0f32; pkts.len() * 960];
        let mut dref = OpusDecoder::new().unwrap();
        for (i, p) in pkts.iter().enumerate() {
            dref.decode(p, &mut reference[i * 960..(i + 1) * 960])
                .unwrap();
        }
        let mut dfec = OpusDecoder::new().unwrap();
        let mut dplc = OpusDecoder::new().unwrap();
        let (mut sig, mut err_fec, mut err_plc) = (0.0f64, 0.0f64, 0.0f64);
        let mut a = [0.0f32; 960];
        let mut b = [0.0f32; 960];
        let (mut lost, mut lbrr) = (0usize, 0usize);
        for k in 0..pkts.len() - 1 {
            if k >= 20 && k % 10 == 5 {
                lost += 1;
                lbrr += usize::from(crate::toc::has_lbrr(&pkts[k + 1]).unwrap_or(false));
                dfec.decode_fec(&pkts[k + 1], &mut a).unwrap();
                dplc.conceal(&mut b).unwrap();
                let r = &reference[k * 960..(k + 1) * 960];
                for i in 0..960 {
                    sig += f64::from(r[i]).powi(2);
                    err_fec += f64::from(r[i] - a[i]).powi(2);
                    err_plc += f64::from(r[i] - b[i]).powi(2);
                }
            } else {
                dfec.decode(&pkts[k], &mut a).unwrap();
                dplc.decode(&pkts[k], &mut b).unwrap();
            }
        }
        assert!(lbrr * 2 > lost, "LBRR {lbrr}/{lost}");
        let snr = |e: f64| 10.0 * (sig / e.max(1e-12)).log10();
        let (snr_fec, snr_plc) = (snr(err_fec), snr(err_plc));
        assert!(
            snr_fec > snr_plc + 6.0,
            "FEC SNR {snr_fec:.1} dB, PLC SNR {snr_plc:.1} dB"
        );
    }

    #[test]
    fn quality_profile_roundtrip() {
        let pcm = speechish(20);
        let pkts = encode_all(&profile::quality(), &pcm);
        let mut dec = OpusDecoder::new().unwrap();
        let mut out = [0.0f32; 960];
        for p in &pkts {
            assert!(!p.is_empty() && p.len() <= MAX_OPUS_PAYLOAD);
            assert_eq!(dec.decode(p, &mut out).unwrap(), 960);
        }
        // Uzun tampon: yalnız paket süresi kadar yazılır.
        let mut long = [0.0f32; MAX_OUTPUT_SAMPLES];
        assert_eq!(dec.decode(&pkts[0], &mut long).unwrap(), 960);
        let enc = OpusEncoder::new(&profile::quality()).unwrap();
        assert_eq!(enc.current(), profile::quality());
    }
}
