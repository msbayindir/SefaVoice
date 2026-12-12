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

/// Bitrate kademeleri (bps), yüksekten düşüğe (ARCHITECTURE §7: 64 → 48 → 32 → 24 kbps).
/// Uyarlama (T009, `sv-engine::adapt`) yalnız bu değerleri seçer: karşının raporu ne olursa
/// olsun bitrate bu kümenin dışına çıkamaz.
pub const BITRATE_LADDER_BPS: [u32; 4] = [64_000, 48_000, 32_000, 24_000];

/// En düşük kademenin dizini.
pub const LOWEST_RUNG: usize = BITRATE_LADDER_BPS.len() - 1;

/// FEC'siz son çare kademesi (bps): `Dayanıklı` profilin 32 kbps alt sınırının altında LBRR
/// üretilmez / bant WB'ye düşer (ADR-004 Ek A); bu kademede FEC kapatılır.
pub const LAST_RESORT_BITRATE_BPS: u32 = 24_000;

/// Kademe + FEC isteği → encoder parametreleri (20 ms, DTX kapalı). Kurallar (ADR-004 Ek A):
/// - FEC istenmiyorsa `Kalite` profili, kademe bitrate'i, `packet_loss_perc = 0`.
/// - FEC isteniyorsa ve kademe ≥ 32 kbps: `Dayanıklı`, bitrate `min(kademe, 40 kbps)`,
///   `packet_loss_perc = max(ölçülen, 10)`.
/// - FEC isteniyor ama kademe 24 kbps: FEC'siz son çare (`Kalite` etiketiyle, 24 kbps).
///
/// Kademe dizini [`LOWEST_RUNG`]'a kırpılır; sonuç her zaman [`EncoderParams::validate`]'ten
/// geçer.
///
/// ```
/// use sv_codec::profile::{for_rung, BITRATE_LADDER_BPS};
/// use sv_core::pipeline::CodecProfile;
///
/// let p = for_rung(0, true, 4);
/// assert_eq!((p.profile, p.bitrate_bps, p.fec, p.packet_loss_perc),
///            (CodecProfile::Resilient, 40_000, true, 10));
/// let last = for_rung(99, true, 50);
/// assert_eq!((last.bitrate_bps, last.fec), (24_000, false));
/// assert!(BITRATE_LADDER_BPS.contains(&for_rung(1, false, 0).bitrate_bps));
/// ```
pub fn for_rung(rung: usize, fec: bool, measured_loss_perc: u8) -> EncoderParams {
    let bitrate = BITRATE_LADDER_BPS
        .get(rung.min(LOWEST_RUNG))
        .copied()
        .unwrap_or(LAST_RESORT_BITRATE_BPS);
    if fec && bitrate >= RESILIENT_MIN_BITRATE_BPS {
        return resilient(measured_loss_perc, bitrate);
    }
    EncoderParams {
        bitrate_bps: bitrate,
        ..quality()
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

    #[test]
    fn ladder_is_bounded_and_always_valid() {
        for rung in [0usize, 1, 2, 3, 4, usize::MAX] {
            for fec in [false, true] {
                for loss in [0u8, 1, 9, 10, 50, 100, 255] {
                    let p = for_rung(rung, fec, loss);
                    assert!(p.validate().is_ok(), "{p:?}");
                    assert!((24_000..=64_000).contains(&p.bitrate_bps), "{p:?}");
                    assert!(p.packet_loss_perc <= 100);
                    assert_eq!(p.frame, FrameDuration::Ms20);
                    assert!(!p.dtx);
                    if p.fec {
                        assert_eq!(p.profile, CodecProfile::Resilient);
                        assert!(p.bitrate_bps >= RESILIENT_MIN_BITRATE_BPS);
                        assert!(p.packet_loss_perc >= RESILIENT_MIN_LOSS_PERC);
                    } else {
                        assert_eq!(p.profile, CodecProfile::Quality);
                        assert_eq!(p.packet_loss_perc, 0);
                    }
                }
            }
        }
        assert_eq!(for_rung(0, false, 0), quality());
        assert_eq!(for_rung(2, true, 20).bitrate_bps, 32_000);
        assert_eq!(for_rung(1, true, 20).bitrate_bps, 40_000);
        assert!(!for_rung(LOWEST_RUNG, true, 20).fec);
    }
}
