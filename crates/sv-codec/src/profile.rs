//! `Kalite` / `Dayanıklı` profil sabitleri (ADR-004 Ek A). Sahibi: T003.
//!
//! - **Kalite:** ~64 kbps, VOIP, FEC kapalı, koruma PLC.
//! - **Dayanıklı:** 32–40 kbps, VOIP, FEC açık, `packet_loss_perc = max(ölçülen, 10)`;
//!   bitrate alt sınırı 32 kbps (altında LBRR/bant düşer — S4).
//!
//! Profil geçişi ve histerezis T009'dadır; burası yalnızca ADR'ye uygun parametre üretir.
//!
//! ```
//! use sv_codec::profile;
//! use sv_core::pipeline::CodecProfile;
//!
//! let q = profile::for_profile(CodecProfile::Quality, 3);
//! assert!(!q.fec);
//! let r = profile::for_profile(CodecProfile::Resilient, 3);
//! assert!(r.fec);
//! assert_eq!(r.packet_loss_perc, 10); // max(3, 10)
//! assert!(r.validate().is_ok());
//! ```

use sv_core::pipeline::{CodecProfile, EncoderParams, FrameDuration};

/// Kodlayıcı karmaşıklığı (ADR-004).
pub const COMPLEXITY: i32 = 10;

/// `Kalite` hedef bitrate'i (bps).
pub const QUALITY_BITRATE_BPS: u32 = 64_000;

/// `Dayanıklı` bitrate alt sınırı (bps); ADR-004 Ek A.
pub const RESILIENT_MIN_BITRATE_BPS: u32 = EncoderParams::RESILIENT_MIN_BITRATE_BPS;

/// `Dayanıklı` bitrate üst sınırı (bps).
pub const RESILIENT_MAX_BITRATE_BPS: u32 = 40_000;

/// `Dayanıklı` başlangıç bitrate'i (bps): aralığın üstü; T009 32 kbps'e kadar inebilir.
pub const RESILIENT_DEFAULT_BITRATE_BPS: u32 = RESILIENT_MAX_BITRATE_BPS;

/// `Dayanıklı` profilde asgari `packet_loss_perc` (ADR-004 Ek A; 0 iken LBRR üretilmez).
pub const RESILIENT_MIN_LOSS_PERC: u8 = EncoderParams::RESILIENT_MIN_LOSS_PERC;

/// `Kalite` parametreleri (20 ms, DTX kapalı).
pub fn quality() -> EncoderParams {
    EncoderParams {
        profile: CodecProfile::Quality,
        bitrate_bps: QUALITY_BITRATE_BPS,
        fec: false,
        packet_loss_perc: 0,
        dtx: false,
        frame: FrameDuration::Ms20,
    }
}

/// `Dayanıklı` parametreleri: `packet_loss_perc = max(ölçülen, 10)` (≤ 100), bitrate
/// [`RESILIENT_MIN_BITRATE_BPS`]..=[`RESILIENT_MAX_BITRATE_BPS`] aralığına kırpılır.
pub fn resilient(measured_loss_perc: u8, bitrate_bps: u32) -> EncoderParams {
    EncoderParams {
        profile: CodecProfile::Resilient,
        bitrate_bps: bitrate_bps.clamp(RESILIENT_MIN_BITRATE_BPS, RESILIENT_MAX_BITRATE_BPS),
        fec: true,
        packet_loss_perc: measured_loss_perc.clamp(RESILIENT_MIN_LOSS_PERC, 100),
        dtx: false,
        frame: FrameDuration::Ms20,
    }
}

/// Profilin varsayılan parametreleri (ölçülen kayıp yüzdesiyle).
pub fn for_profile(profile: CodecProfile, measured_loss_perc: u8) -> EncoderParams {
    match profile {
        CodecProfile::Quality => quality(),
        CodecProfile::Resilient => resilient(measured_loss_perc, RESILIENT_DEFAULT_BITRATE_BPS),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn profiles_follow_adr004_annex_a() {
        let q = quality();
        assert_eq!(q.profile, CodecProfile::Quality);
        assert_eq!(q.bitrate_bps, 64_000);
        assert!(!q.fec && !q.dtx);
        assert!(q.validate().is_ok());

        for measured in [0u8, 5, 10, 37, 100, 255] {
            let r = resilient(measured, 24_000);
            assert!(r.fec);
            assert!(r.packet_loss_perc >= RESILIENT_MIN_LOSS_PERC);
            assert!(r.packet_loss_perc <= 100);
            assert_eq!(r.bitrate_bps, RESILIENT_MIN_BITRATE_BPS);
            assert!(r.validate().is_ok(), "{r:?}");
        }
        assert_eq!(resilient(20, 64_000).bitrate_bps, RESILIENT_MAX_BITRATE_BPS);
        assert_eq!(resilient(20, 36_000).bitrate_bps, 36_000);
        assert_eq!(resilient(20, 36_000).packet_loss_perc, 20);
        assert_eq!(
            for_profile(CodecProfile::Resilient, 0).bitrate_bps,
            RESILIENT_DEFAULT_BITRATE_BPS
        );
    }
}
