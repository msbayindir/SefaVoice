//! Örnek türü dönüşümü (i16/i24/i32 → f32 ve f32 → i16). Sahibi: T003.
//!
//! Tüm işlevler allocation'sızdır; `min(kaynaktaki tam örnek, hedef uzunluğu)` kadar örnek
//! dönüştürür ve bu sayıyı döndürür. Tamsayı → f32 ölçeği: tam ölçek = 1.0 (−2^(n−1) → −1.0).
//!
//! ```
//! use sv_core::audio::SampleFormat;
//! use sv_dsp_core::convert::{bytes_to_f32, f32_to_i16};
//!
//! let raw = 16384i16.to_le_bytes();
//! let mut f = [0.0f32; 1];
//! assert_eq!(bytes_to_f32(SampleFormat::I16, &raw, &mut f), 1);
//! assert_eq!(f[0], 0.5);
//! let mut back = [0i16; 1];
//! f32_to_i16(&f, &mut back);
//! assert_eq!(back[0], 16384);
//! ```

use sv_core::audio::SampleFormat;

const I16_SCALE: f32 = 1.0 / 32_768.0;
const I24_SCALE: f32 = 1.0 / 8_388_608.0;
const I32_SCALE: f64 = 1.0 / 2_147_483_648.0;

/// i16 → f32.
pub fn i16_to_f32(src: &[i16], dst: &mut [f32]) -> usize {
    let n = src.len().min(dst.len());
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        *d = f32::from(*s) * I16_SCALE;
    }
    n
}

/// i32 → f32. WASAPI'nin 32-bit kap içindeki 24-bit biçimi (`I24In32`) sola hizalıdır;
/// aynı dönüşüm kullanılır.
pub fn i32_to_f32(src: &[i32], dst: &mut [f32]) -> usize {
    let n = src.len().min(dst.len());
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        // f64 ara adım: i32'nin 31 bitlik çözünürlüğü f32'ye yuvarlanırken taşmaz.
        *d = (f64::from(*s) * I32_SCALE) as f32;
    }
    n
}

/// Paketlenmiş 3 baytlık küçük endian i24 → f32.
pub fn i24_packed_le_to_f32(src: &[u8], dst: &mut [f32]) -> usize {
    let chunks = src.as_chunks::<3>().0;
    for (d, &[b0, b1, b2]) in dst.iter_mut().zip(chunks.iter()) {
        // İşaret genişletme: üç bayt üst 24 bite konur, 8 bit aritmetik kaydırılır.
        let v = i32::from_le_bytes([0, b0, b1, b2]) >> 8;
        *d = v as f32 * I24_SCALE;
    }
    chunks.len().min(dst.len())
}

/// Ham küçük endian baytları cihaz biçiminden f32'ye çevirir (mono/interleaved fark etmez).
pub fn bytes_to_f32(format: SampleFormat, src: &[u8], dst: &mut [f32]) -> usize {
    match format {
        SampleFormat::F32 => convert_chunks::<4>(src, dst, |b| {
            let v = f32::from_le_bytes(b);
            if v.is_finite() { v } else { 0.0 }
        }),
        SampleFormat::I16 => {
            convert_chunks::<2>(src, dst, |b| f32::from(i16::from_le_bytes(b)) * I16_SCALE)
        }
        SampleFormat::I24Packed => i24_packed_le_to_f32(src, dst),
        SampleFormat::I24In32 | SampleFormat::I32 => convert_chunks::<4>(src, dst, |b| {
            (f64::from(i32::from_le_bytes(b)) * I32_SCALE) as f32
        }),
    }
}

fn convert_chunks<const N: usize>(
    src: &[u8],
    dst: &mut [f32],
    f: impl Fn([u8; N]) -> f32,
) -> usize {
    let chunks = src.as_chunks::<N>().0;
    for (d, bytes) in dst.iter_mut().zip(chunks.iter()) {
        *d = f(*bytes);
    }
    chunks.len().min(dst.len())
}

/// f32 → i16 (yuvarlama, [−1, 1] kırpma; NaN → 0).
pub fn f32_to_i16(src: &[f32], dst: &mut [i16]) -> usize {
    let n = src.len().min(dst.len());
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        let v = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        // `as` doygun dönüşümdür; [−32768, 32767] dışına çıkamaz.
        *d = (v * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
    }
    n
}

/// Sonlu olmayan örnekleri (NaN/±∞) sıfırlar; düzeltilen örnek sayısını döndürür.
pub fn sanitize(buf: &mut [f32]) -> usize {
    let mut fixed = 0usize;
    for s in buf.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
            fixed = fixed.saturating_add(1);
        }
    }
    fixed
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::float_cmp
)]
mod tests {
    use super::*;

    #[test]
    fn integer_formats_scale_to_unit_range() {
        let mut out = [0.0f32; 4];
        assert_eq!(i16_to_f32(&[i16::MIN, 0, 16_384, i16::MAX], &mut out), 4);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[1], 0.0);
        assert_eq!(out[2], 0.5);
        assert!((out[3] - 1.0).abs() < 1e-4);

        assert_eq!(i32_to_f32(&[i32::MIN, 1 << 30, 0], &mut out), 3);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[1], 0.5);

        // i24: −2^23, 2^22, −1
        let packed = [0x00, 0x00, 0x80, 0x00, 0x00, 0x40, 0xFF, 0xFF, 0xFF, 0x12];
        assert_eq!(i24_packed_le_to_f32(&packed, &mut out), 3);
        assert_eq!(out[0], -1.0);
        assert_eq!(out[1], 0.5);
        assert!(out[2] < 0.0 && out[2] > -1e-6);
    }

    #[test]
    fn bytes_dispatch_and_partial_input() {
        let mut out = [9.0f32; 3];
        let mut raw = Vec::new();
        raw.extend_from_slice(&0.25f32.to_le_bytes());
        raw.extend_from_slice(&f32::NAN.to_le_bytes());
        raw.push(0xAB); // yarım örnek yok sayılır
        assert_eq!(bytes_to_f32(SampleFormat::F32, &raw, &mut out), 2);
        assert_eq!(out[0], 0.25);
        assert_eq!(out[1], 0.0, "NaN sıfırlanır");
        assert_eq!(out[2], 9.0, "dokunulmaz");
        let raw32 = (1i32 << 30).to_le_bytes();
        assert_eq!(bytes_to_f32(SampleFormat::I24In32, &raw32, &mut out), 1);
        assert_eq!(out[0], 0.5);
        assert_eq!(bytes_to_f32(SampleFormat::I32, &raw32, &mut out[..0]), 0);
        assert_eq!(
            bytes_to_f32(SampleFormat::I24Packed, &[0, 0, 0x40], &mut out),
            1
        );
        assert_eq!(out[0], 0.5);
        assert_eq!(
            bytes_to_f32(SampleFormat::I16, &(-16_384i16).to_le_bytes(), &mut out),
            1
        );
        assert_eq!(out[0], -0.5);
    }

    #[test]
    fn f32_to_i16_clips_and_handles_nan() {
        let mut out = [0i16; 6];
        let n = f32_to_i16(&[2.0, -2.0, f32::NAN, f32::INFINITY, 0.5, -1.0], &mut out);
        assert_eq!(n, 6);
        assert_eq!(out, [32_767, -32_768, 0, 0, 16_384, -32_768]);
        let mut buf = [1.0, f32::NAN, f32::NEG_INFINITY, -0.5];
        assert_eq!(sanitize(&mut buf), 2);
        assert_eq!(buf, [1.0, 0.0, 0.0, -0.5]);
    }
}
