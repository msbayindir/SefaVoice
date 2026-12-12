//! Opus encoder + `EncoderControl`. Sahibi: T003 (DRED/profil: T009).
//!
//! 48 kHz mono, `VOIP`, VBR, complexity 10 (ADR-004). Frame süresi
//! [`EncoderParams::frame`] ile seçilir (20 ms varsayılan, 10 ms isteğe bağlı).
//!
//! **RT sözleşmesi:** [`OpusEncoder::encode`] ve [`EncoderControl::apply`] Rust tarafında
//! allocation yapmaz (test: `tests/no_alloc.rs`); çıktı tamponu çağırandan gelir.
//! libopus hata kodları yutulmaz: [`CodecError::Backend`] olarak döner.
//!
//! ```
//! use sv_codec::encoder::OpusEncoder;
//! use sv_codec::profile;
//! use sv_core::net::datagram::MAX_OPUS_PAYLOAD;
//!
//! let mut enc = OpusEncoder::new(&profile::quality()).unwrap();
//! let pcm = [0.0f32; 960];
//! let mut out = [0u8; MAX_OPUS_PAYLOAD];
//! let frame = enc.encode(&pcm, &mut out).unwrap();
//! assert!(frame.len >= 1 && frame.len <= MAX_OPUS_PAYLOAD);
//! ```

use opus::{Application, Bitrate, Channels};
use sv_core::audio::SAMPLE_RATE_HZ;
use sv_core::error::CodecError;
use sv_core::net::datagram::MAX_OPUS_PAYLOAD;
use sv_core::pipeline::{EncoderControl, EncoderParams};

use crate::profile::COMPLEXITY;
use crate::toc::{Toc, has_lbrr};

/// libopus `OPUS_BAD_ARG`: geçersiz frame uzunluğu gibi argüman hataları için de kullanılır
/// (libopus aynı girdide aynı kodu döndürür).
pub const OPUS_BAD_ARG: i32 = opusic_sys::OPUS_BAD_ARG;

/// `opus::Error`'u sv-core hata tipine çevirir (kod korunur).
pub(crate) fn backend_error(e: &opus::Error) -> CodecError {
    CodecError::Backend(e.code() as i32)
}

/// Bir encode çağrısının sonucu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodedFrame {
    /// Yazılan bayt (1..=[`MAX_OPUS_PAYLOAD`]).
    pub len: usize,
    /// Paketin TOC'u.
    pub toc: Toc,
    /// Paket önceki frame'in LBRR yedeğini taşıyor (datagram `FEC` bayrağı için).
    pub lbrr: bool,
    /// DTX açıkken libopus ≤ 2 B döndürdü: paket gönderilmeyebilir (gönderen, son gönderilen
    /// pakete `SILENCE` bayrağı koyar; ARCHITECTURE §6).
    pub dtx: bool,
}

/// 48 kHz mono Opus encoder.
pub struct OpusEncoder {
    inner: opus::Encoder,
    params: EncoderParams,
    lookahead_samples: u32,
}

impl core::fmt::Debug for OpusEncoder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OpusEncoder")
            .field("params", &self.params)
            .field("lookahead_samples", &self.lookahead_samples)
            .finish_non_exhaustive()
    }
}

impl OpusEncoder {
    /// Encoder'ı kurar ve `params`'ı uygular. RT dışında çağrılır (libopus bellek ayırır).
    pub fn new(params: &EncoderParams) -> Result<Self, CodecError> {
        params.validate()?;
        Self::build(params)
    }

    /// **Yalnız ölçüm aracı içindir** (`codec_sim --matrix`, ADR-004 "T003 kapısı"):
    /// [`EncoderParams::validate`]'i bilinçli olarak atlar; böylece ürün yolunda reddedilen
    /// ayarlar (ör. FEC=1 + `packet_loss_perc = 0`) histogram için ölçülebilir. libopus'un
    /// kendi argüman denetimi sürer. Ürün kodunda [`OpusEncoder::new`] kullanılır;
    /// [`EncoderControl::apply`] her zaman doğrular.
    #[doc(hidden)]
    pub fn new_unvalidated_for_measurement(params: &EncoderParams) -> Result<Self, CodecError> {
        Self::build(params)
    }

    fn build(params: &EncoderParams) -> Result<Self, CodecError> {
        let mut inner = opus::Encoder::new(SAMPLE_RATE_HZ, Channels::Mono, Application::Voip)
            .map_err(|e| backend_error(&e))?;
        inner.set_vbr(true).map_err(|e| backend_error(&e))?;
        inner
            .set_complexity(COMPLEXITY)
            .map_err(|e| backend_error(&e))?;
        let lookahead = inner.get_lookahead().map_err(|e| backend_error(&e))?;
        let mut enc = Self {
            inner,
            params: *params,
            lookahead_samples: u32::try_from(lookahead).unwrap_or(0),
        };
        enc.write_all(params)?;
        Ok(enc)
    }

    /// Kodlayıcı gecikmesi (lookahead, 48 kHz örnek).
    pub const fn lookahead_samples(&self) -> u32 {
        self.lookahead_samples
    }

    /// Bir frame kodlar. `pcm.len()` etkin frame süresine ([`EncoderParams::frame`]) eşit
    /// olmalıdır; değilse `Backend(OPUS_BAD_ARG)`. Çıktı en fazla [`MAX_OPUS_PAYLOAD`]
    /// bayttır (fazlası kullanılmaz). Allocation yapmaz.
    pub fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<EncodedFrame, CodecError> {
        if pcm.len() != self.params.frame.samples() {
            return Err(CodecError::Backend(OPUS_BAD_ARG));
        }
        let cap = out.len().min(MAX_OPUS_PAYLOAD);
        let Some(dst) = out.get_mut(..cap) else {
            return Err(CodecError::Backend(OPUS_BAD_ARG));
        };
        let len = self
            .inner
            .encode_float(pcm, dst)
            .map_err(|e| backend_error(&e))?;
        let Some(packet) = dst.get(..len) else {
            return Err(CodecError::PacketTooLarge);
        };
        let Some(&toc_byte) = packet.first() else {
            return Err(CodecError::Backend(opusic_sys::OPUS_INTERNAL_ERROR));
        };
        Ok(EncodedFrame {
            len,
            toc: Toc::parse(toc_byte),
            lbrr: has_lbrr(packet).unwrap_or(false),
            dtx: self.params.dtx && len <= 2,
        })
    }

    /// Kodlayıcı durumunu sıfırlar (ayarlar korunur). Allocation yapmaz.
    pub fn reset(&mut self) -> Result<(), CodecError> {
        self.inner.reset_state().map_err(|e| backend_error(&e))
    }

    /// Tüm CTL'leri yazar; her başarılı adımda `self.params` güncellenir, böylece hata
    /// durumunda [`EncoderControl::current`] gerçekten uygulanmış değerleri gösterir.
    fn write_all(&mut self, params: &EncoderParams) -> Result<(), CodecError> {
        let bitrate =
            i32::try_from(params.bitrate_bps).map_err(|_| CodecError::BitrateOutOfRange)?;
        self.inner
            .set_bitrate(Bitrate::Bits(bitrate))
            .map_err(|e| backend_error(&e))?;
        self.params.bitrate_bps = params.bitrate_bps;
        self.inner
            .set_packet_loss_perc(i32::from(params.packet_loss_perc))
            .map_err(|e| backend_error(&e))?;
        self.params.packet_loss_perc = params.packet_loss_perc;
        self.inner
            .set_inband_fec(params.fec)
            .map_err(|e| backend_error(&e))?;
        self.params.fec = params.fec;
        self.inner
            .set_dtx(params.dtx)
            .map_err(|e| backend_error(&e))?;
        self.params.dtx = params.dtx;
        // Frame süresi encode girdisinin uzunluğuyla seçilir (CTL yok).
        self.params.frame = params.frame;
        self.params.profile = params.profile;
        Ok(())
    }
}

impl EncoderControl for OpusEncoder {
    /// Parametreleri doğrular ve libopus CTL'leriyle uygular. Yalnız değişen alanlar
    /// yazılır; frame sınırında, pipeline thread'inde çağrılır. Allocation yapmaz.
    ///
    /// Doğrulama [`EncoderParams::validate`]'tir (FEC açık + `packet_loss_perc = 0` reddedilir).
    /// ADR-004 Ek A'ya uygun değerler için [`crate::profile`] yardımcılarını kullanın.
    fn apply(&mut self, params: &EncoderParams) -> Result<(), CodecError> {
        params.validate()?;
        let cur = self.params;
        if cur.bitrate_bps != params.bitrate_bps {
            let bitrate =
                i32::try_from(params.bitrate_bps).map_err(|_| CodecError::BitrateOutOfRange)?;
            self.inner
                .set_bitrate(Bitrate::Bits(bitrate))
                .map_err(|e| backend_error(&e))?;
            self.params.bitrate_bps = params.bitrate_bps;
        }
        // Sıra: önce kayıp tahmini, sonra FEC (FEC açılırken plp > 0 olsun).
        if cur.packet_loss_perc != params.packet_loss_perc {
            self.inner
                .set_packet_loss_perc(i32::from(params.packet_loss_perc))
                .map_err(|e| backend_error(&e))?;
            self.params.packet_loss_perc = params.packet_loss_perc;
        }
        if cur.fec != params.fec {
            self.inner
                .set_inband_fec(params.fec)
                .map_err(|e| backend_error(&e))?;
            self.params.fec = params.fec;
        }
        if cur.dtx != params.dtx {
            self.inner
                .set_dtx(params.dtx)
                .map_err(|e| backend_error(&e))?;
            self.params.dtx = params.dtx;
        }
        self.params.frame = params.frame;
        self.params.profile = params.profile;
        Ok(())
    }

    fn current(&self) -> EncoderParams {
        self.params
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::profile;
    use crate::toc::OpusMode;
    use sv_core::pipeline::{CodecProfile, FrameDuration};

    fn tone(len: usize, phase: &mut f32) -> Vec<f32> {
        (0..len)
            .map(|_| {
                *phase += 2.0 * core::f32::consts::PI * 440.0 / 48_000.0;
                0.3 * phase.sin()
            })
            .collect()
    }

    #[test]
    fn rejects_wrong_frame_length_and_bad_params() {
        let mut enc = OpusEncoder::new(&profile::quality()).unwrap();
        let mut out = [0u8; MAX_OPUS_PAYLOAD];
        assert_eq!(
            enc.encode(&[0.0; 480], &mut out),
            Err(CodecError::Backend(OPUS_BAD_ARG))
        );
        assert_eq!(
            enc.encode(&[0.0; 961], &mut out),
            Err(CodecError::Backend(OPUS_BAD_ARG))
        );
        // Tampon çok küçük: libopus hatası yutulmaz.
        let mut tiny = [0u8; 0];
        assert!(matches!(
            enc.encode(&[0.1; 960], &mut tiny),
            Err(CodecError::Backend(_))
        ));
        let bad = EncoderParams {
            fec: true,
            packet_loss_perc: 0,
            ..profile::quality()
        };
        assert_eq!(enc.apply(&bad), Err(CodecError::FecWithoutLossEstimate));
        assert_eq!(enc.current(), profile::quality(), "hata sonrası değişmez");
        assert!(OpusEncoder::new(&bad).is_err());
        // Ölçüm yolu doğrulamayı atlar; ürün `apply`'ı yine reddeder.
        let mut m = OpusEncoder::new_unvalidated_for_measurement(&bad).unwrap();
        assert_eq!(m.current(), bad);
        assert!(m.encode(&[0.1; 960], &mut out).is_ok());
        assert_eq!(m.apply(&bad), Err(CodecError::FecWithoutLossEstimate));
    }

    #[test]
    fn apply_switches_profile_and_frame_duration() {
        let mut enc = OpusEncoder::new(&profile::quality()).unwrap();
        assert!(enc.lookahead_samples() > 0);
        let mut out = [0u8; MAX_OPUS_PAYLOAD];
        let mut phase = 0.0;
        let r = profile::resilient(10, 32_000);
        enc.apply(&r).unwrap();
        assert_eq!(enc.current(), r);
        assert_eq!(enc.current().profile, CodecProfile::Resilient);
        // Birkaç frame sonra LBRR üretilmeli (önceki frame'in yedeği).
        let mut lbrr = 0;
        for _ in 0..20 {
            let f = enc.encode(&tone(960, &mut phase), &mut out).unwrap();
            assert_ne!(f.toc.mode, OpusMode::CeltOnly);
            lbrr += usize::from(f.lbrr);
        }
        assert!(lbrr > 10, "LBRR {lbrr}/20");

        let ten = EncoderParams {
            frame: FrameDuration::Ms10,
            ..r
        };
        enc.apply(&ten).unwrap();
        let f = enc.encode(&tone(480, &mut phase), &mut out).unwrap();
        assert_eq!(f.toc.frame_samples_48k, 480);
        assert!(enc.encode(&tone(960, &mut phase), &mut out).is_err());
        enc.reset().unwrap();
    }

    #[test]
    fn lbrr_parser_matches_libopus() {
        // Bizim saf Rust ayrıştırıcımız ile libopus `opus_packet_has_lbrr()` aynı sonucu vermeli.
        let mut phase = 0.0;
        let mut out = [0u8; MAX_OPUS_PAYLOAD];
        let (mut checked, mut ours_true) = (0usize, 0usize);
        for (bitrate, fec, plp) in [
            (24_000u32, true, 10u8),
            (32_000, true, 10),
            (40_000, true, 20),
            (64_000, true, 5),
            (64_000, false, 0),
        ] {
            let params = EncoderParams {
                bitrate_bps: bitrate,
                fec,
                packet_loss_perc: plp,
                ..profile::quality()
            };
            let mut enc = OpusEncoder::new(&params).unwrap();
            for i in 0..100 {
                let pcm = if i % 17 < 3 {
                    vec![0.0; 960]
                } else {
                    tone(960, &mut phase)
                };
                let f = enc.encode(&pcm, &mut out).unwrap();
                let p = &out[..f.len];
                // SAFETY: işaretçi ve uzunluk canlı `p` diliminden gelir; libopus yalnız okur.
                let lib = unsafe { opusic_sys::opus_packet_has_lbrr(p.as_ptr(), p.len() as i32) };
                assert!(lib >= 0, "libopus hata {lib}");
                assert_eq!(
                    has_lbrr(p),
                    Some(lib == 1),
                    "{bitrate} {fec} {plp} frame {i}"
                );
                checked += 1;
                ours_true += usize::from(lib == 1);
            }
        }
        assert_eq!(checked, 500);
        assert!(ours_true > 100);
    }

    #[test]
    fn dtx_flag_on_silence() {
        let params = EncoderParams {
            dtx: true,
            ..profile::quality()
        };
        let mut enc = OpusEncoder::new(&params).unwrap();
        let mut out = [0u8; MAX_OPUS_PAYLOAD];
        let mut dtx = 0;
        for _ in 0..50 {
            let f = enc.encode(&[0.0; 960], &mut out).unwrap();
            dtx += usize::from(f.dtx);
        }
        assert!(dtx > 0, "DTX açıkken sessizlikte ≤2 B paket beklenir");
    }
}
