//! Cihaz örnek biçimi ↔ aralıklı `f32` dönüşümü ve karışım biçimi sınıflandırması.
//!
//! Platformdan bağımsızdır (Linux'ta test edilir). Dönüşümler allocation yapmaz ve panik
//! üretmez: girdi/çıktı dilimlerinin kısa olanı kadar örnek işlenir, işlenen sayı döner.
//!
//! **Biçim uzlaşması (ADR-003):** arka uç cihazın karışım biçimini olduğu gibi kabul eder;
//! [`classify_mix_format`] WASAPI `WAVEFORMATEXTENSIBLE` alanlarını [`SampleFormat`]'a
//! çevirir. Mono indirme ve 48 kHz'e çevirme pipeline'ın işidir.
//!
//! 24-bit-in-32 (`wBitsPerSample = 32`, `wValidBitsPerSample = 24`) verisi WAVEFORMATEXTENSIBLE
//! kuralı gereği **sola yaslıdır** (geçerli bitler en anlamlı bitlerdedir); bu yüzden 32-bit
//! tamsayıyla aynı ölçekle okunur, yazarken en düşük 8 bit sıfırlanır.

use sv_core::audio::{DeviceFormat, SampleFormat};
use sv_core::error::AudioError;

/// Örnek başına bayt (kap boyutu).
pub const fn bytes_per_sample(format: SampleFormat) -> usize {
    match format {
        SampleFormat::I16 => 2,
        SampleFormat::I24Packed => 3,
        SampleFormat::F32 | SampleFormat::I24In32 | SampleFormat::I32 => 4,
    }
}

/// Kare (tüm kanallar) başına bayt; taşmada `None`.
pub fn bytes_per_frame(format: &DeviceFormat) -> Option<usize> {
    bytes_per_sample(format.sample_format).checked_mul(usize::from(format.channels))
}

/// WASAPI karışım biçimi alanları (WAVEFORMATEXTENSIBLE'dan okunan ham değerler).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawMixFormat {
    /// `nSamplesPerSec`.
    pub sample_rate_hz: u32,
    /// `nChannels`.
    pub channels: u16,
    /// Alt biçim IEEE float mı (değilse PCM tamsayı).
    pub is_float: bool,
    /// `wBitsPerSample` (kap boyutu).
    pub container_bits: u16,
    /// `wValidBitsPerSample` (0 = kap boyutuyla aynı).
    pub valid_bits: u16,
    /// `nBlockAlign`.
    pub block_align: u32,
}

/// Ham karışım biçimini desteklenen [`DeviceFormat`]'a çevirir.
///
/// Desteklenmeyen birleşimler (8-bit, 64-bit float, tutarsız `nBlockAlign`, aralık dışı
/// hız/kanal) [`AudioError::FormatUnsupported`] döndürür.
pub fn classify_mix_format(raw: &RawMixFormat) -> Result<DeviceFormat, AudioError> {
    let valid = if raw.valid_bits == 0 {
        raw.container_bits
    } else {
        raw.valid_bits
    };
    let sample_format = match (raw.is_float, raw.container_bits, valid) {
        (true, 32, 32) => SampleFormat::F32,
        (false, 16, 16) => SampleFormat::I16,
        (false, 24, 24) => SampleFormat::I24Packed,
        (false, 32, 24) => SampleFormat::I24In32,
        (false, 32, 32) => SampleFormat::I32,
        _ => return Err(AudioError::FormatUnsupported),
    };
    let format = DeviceFormat {
        sample_rate_hz: raw.sample_rate_hz,
        channels: raw.channels,
        sample_format,
    };
    format.validate()?;
    let expected_align = bytes_per_frame(&format).ok_or(AudioError::FormatUnsupported)?;
    if usize::try_from(raw.block_align).ok() != Some(expected_align) {
        return Err(AudioError::FormatUnsupported);
    }
    Ok(format)
}

const I16_SCALE: f32 = 32_768.0;
const I24_SCALE: f32 = 8_388_608.0;
const I32_SCALE: f64 = 2_147_483_648.0;

/// `bytes` (cihaz biçimi, little-endian) → `out` (aralıklı `f32`). Çözülen örnek sayısını
/// döndürür: `min(bytes.len() / örnek_boyu, out.len())`. RT güvenli.
pub fn decode_interleaved(format: SampleFormat, bytes: &[u8], out: &mut [f32]) -> usize {
    match format {
        SampleFormat::F32 => decode_with::<4>(bytes, out, |b| {
            let v = f32::from_le_bytes(b);
            if v.is_finite() { v } else { 0.0 }
        }),
        SampleFormat::I16 => {
            decode_with::<2>(bytes, out, |b| f32::from(i16::from_le_bytes(b)) / I16_SCALE)
        }
        SampleFormat::I24Packed => decode_with::<3>(bytes, out, |b| {
            // İşaret genişletme: 3 baytı 32-bit'in üst baytlarına koyup 8 bit sağa kaydır.
            let v = i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
            #[allow(clippy::cast_precision_loss)] // 24 bit f32 mantisine sığar.
            let f = v as f32;
            f / I24_SCALE
        }),
        SampleFormat::I24In32 | SampleFormat::I32 => decode_with::<4>(bytes, out, |b| {
            let v = i32::from_le_bytes(b);
            #[allow(clippy::cast_possible_truncation)] // [-1, 1) aralığı f32'ye sığar.
            let f = (f64::from(v) / I32_SCALE) as f32;
            f
        }),
    }
}

#[inline]
fn decode_with<const N: usize>(bytes: &[u8], out: &mut [f32], f: impl Fn([u8; N]) -> f32) -> usize {
    let mut n = 0;
    for (b, o) in bytes.as_chunks::<N>().0.iter().zip(out.iter_mut()) {
        *o = f(*b);
        n += 1;
    }
    n
}

/// Örneği `[-1, 1]` aralığına kırpar; NaN/sonsuz → 0. Cihaza aralık dışı değer gitmez.
#[inline]
pub fn sanitize(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// `input` (aralıklı `f32`) → `out` (cihaz biçimi, little-endian). Yazılan örnek sayısını
/// döndürür: `min(input.len(), out.len() / örnek_boyu)`. Değerler kırpılır ([`sanitize`]).
/// RT güvenli.
pub fn encode_interleaved(format: SampleFormat, input: &[f32], out: &mut [u8]) -> usize {
    match format {
        SampleFormat::F32 => encode_with::<4>(input, out, |v| sanitize(v).to_le_bytes()),
        SampleFormat::I16 => encode_with::<2>(input, out, |v| {
            #[allow(clippy::cast_possible_truncation)] // kırpılmış ve yuvarlanmış: i16 aralığında.
            let s = (sanitize(v) * I16_SCALE).round().clamp(-32_768.0, 32_767.0) as i16;
            s.to_le_bytes()
        }),
        SampleFormat::I24Packed => encode_with::<3>(input, out, |v| {
            #[allow(clippy::cast_possible_truncation)] // kırpılmış: 24-bit aralığında.
            let s = (sanitize(v) * I24_SCALE)
                .round()
                .clamp(-8_388_608.0, 8_388_607.0) as i32;
            let b = s.to_le_bytes();
            [b[0], b[1], b[2]]
        }),
        SampleFormat::I24In32 => encode_with::<4>(input, out, |v| {
            #[allow(clippy::cast_possible_truncation)] // kırpılmış: 24-bit aralığında.
            let s = (sanitize(v) * I24_SCALE)
                .round()
                .clamp(-8_388_608.0, 8_388_607.0) as i32;
            // Sola yaslı: geçerli 24 bit üstte, alt 8 bit sıfır.
            s.wrapping_shl(8).to_le_bytes()
        }),
        SampleFormat::I32 => encode_with::<4>(input, out, |v| {
            #[allow(clippy::cast_possible_truncation)] // kırpılmış: i32 aralığında.
            let s = (f64::from(sanitize(v)) * I32_SCALE)
                .round()
                .clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
            s.to_le_bytes()
        }),
    }
}

#[inline]
fn encode_with<const N: usize>(input: &[f32], out: &mut [u8], f: impl Fn(f32) -> [u8; N]) -> usize {
    let mut n = 0;
    for (chunk, v) in out.as_chunks_mut::<N>().0.iter_mut().zip(input.iter()) {
        *chunk = f(*v);
        n += 1;
    }
    n
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const ALL: [SampleFormat; 5] = [
        SampleFormat::F32,
        SampleFormat::I16,
        SampleFormat::I24Packed,
        SampleFormat::I24In32,
        SampleFormat::I32,
    ];

    fn raw(is_float: bool, container: u16, valid: u16, ch: u16, rate: u32) -> RawMixFormat {
        RawMixFormat {
            sample_rate_hz: rate,
            channels: ch,
            is_float,
            container_bits: container,
            valid_bits: valid,
            block_align: u32::from(ch) * u32::from(container / 8),
        }
    }

    #[test]
    fn classify_common_mix_formats() {
        // Windows varsayılanı: 48 kHz stereo float.
        let f = classify_mix_format(&raw(true, 32, 32, 2, 48_000)).unwrap();
        assert_eq!(f.sample_format, SampleFormat::F32);
        assert_eq!((f.sample_rate_hz, f.channels), (48_000, 2));
        // 44.1 kHz stereo i16: biçim olduğu gibi bildirilir (ADR-003 kabul kriteri).
        let f = classify_mix_format(&raw(false, 16, 16, 2, 44_100)).unwrap();
        assert_eq!(
            f,
            DeviceFormat {
                sample_rate_hz: 44_100,
                channels: 2,
                sample_format: SampleFormat::I16
            }
        );
        assert_eq!(
            classify_mix_format(&raw(false, 24, 24, 1, 96_000))
                .unwrap()
                .sample_format,
            SampleFormat::I24Packed
        );
        assert_eq!(
            classify_mix_format(&raw(false, 32, 24, 8, 48_000))
                .unwrap()
                .sample_format,
            SampleFormat::I24In32
        );
        assert_eq!(
            classify_mix_format(&raw(false, 32, 0, 2, 48_000))
                .unwrap()
                .sample_format,
            SampleFormat::I32
        );
    }

    #[test]
    fn classify_rejects_unsupported() {
        let bad = [
            raw(false, 8, 8, 2, 48_000),   // 8-bit
            raw(true, 64, 64, 2, 48_000),  // f64
            raw(true, 16, 16, 2, 48_000),  // f16
            raw(false, 32, 20, 2, 48_000), // 20-in-32
            raw(true, 32, 32, 0, 48_000),  // 0 kanal
            raw(true, 32, 32, 33, 48_000), // çok kanal
            raw(true, 32, 32, 2, 4_000),   // düşük hız
            raw(true, 32, 32, 2, 768_000), // yüksek hız
        ];
        for r in bad {
            assert_eq!(
                classify_mix_format(&r),
                Err(AudioError::FormatUnsupported),
                "{r:?}"
            );
        }
        let mut misaligned = raw(true, 32, 32, 2, 48_000);
        misaligned.block_align = 6;
        assert_eq!(
            classify_mix_format(&misaligned),
            Err(AudioError::FormatUnsupported)
        );
    }

    #[test]
    fn roundtrip_all_formats() {
        let input: Vec<f32> = (0..1000)
            .map(|i| ((i as f32) * 0.013).sin() * 0.9)
            .chain([0.0, -1.0, 0.999, -0.5, 0.25])
            .collect();
        for fmt in ALL {
            let mut bytes = vec![0u8; input.len() * bytes_per_sample(fmt)];
            assert_eq!(encode_interleaved(fmt, &input, &mut bytes), input.len());
            let mut out = vec![0f32; input.len()];
            assert_eq!(decode_interleaved(fmt, &bytes, &mut out), input.len());
            let tol = match fmt {
                SampleFormat::F32 => 0.0,
                SampleFormat::I16 => 1.0 / 32_768.0,
                _ => 1.0 / 8_388_608.0 * 2.0,
            };
            for (a, b) in input.iter().zip(&out) {
                assert!((a - b).abs() <= tol, "{fmt:?}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn known_bit_patterns() {
        let mut out = [0f32; 2];
        // i16: 0x4000 = 0.5, 0x8000 = -1.0
        decode_interleaved(SampleFormat::I16, &[0x00, 0x40, 0x00, 0x80], &mut out);
        assert_eq!(out, [0.5, -1.0]);
        // 24 packed: 0x400000 = 0.5, 0x800000 = -1.0
        decode_interleaved(
            SampleFormat::I24Packed,
            &[0x00, 0x00, 0x40, 0x00, 0x00, 0x80],
            &mut out,
        );
        assert_eq!(out, [0.5, -1.0]);
        // 24-in-32 sola yaslı: 0x40000000 = 0.5
        decode_interleaved(
            SampleFormat::I24In32,
            &[0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x80],
            &mut out,
        );
        assert_eq!(out, [0.5, -1.0]);
        let mut b = [0u8; 4];
        encode_interleaved(SampleFormat::I24In32, &[0.5], &mut b);
        assert_eq!(b, [0x00, 0x00, 0x00, 0x40]);
    }

    #[test]
    fn encode_clamps_and_sanitizes() {
        let input = [2.0, -3.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
        for fmt in ALL {
            let mut bytes = vec![0u8; input.len() * bytes_per_sample(fmt)];
            encode_interleaved(fmt, &input, &mut bytes);
            let mut out = [9f32; 5];
            decode_interleaved(fmt, &bytes, &mut out);
            assert!(out[0] > 0.99 && out[0] <= 1.0, "{fmt:?} {out:?}");
            assert!((out[1] + 1.0).abs() < 1e-6, "{fmt:?} {out:?}");
            assert_eq!(&out[2..], &[0.0, 0.0, 0.0], "{fmt:?}");
        }
        // Cihazdan gelen NaN float da sıfırlanır.
        let mut out = [1f32; 1];
        decode_interleaved(SampleFormat::F32, &f32::NAN.to_le_bytes(), &mut out);
        assert_eq!(out, [0.0]);
    }

    #[test]
    fn short_buffers_are_bounded() {
        let mut out = [0f32; 3];
        // 5 bayt i16 → 2 örnek (artık bayt yok sayılır); çıktı 3 → 2.
        assert_eq!(decode_interleaved(SampleFormat::I16, &[0; 5], &mut out), 2);
        // Çıktı kısa: 10 örneklik girdi, 3 örneklik çıktı.
        assert_eq!(decode_interleaved(SampleFormat::I16, &[0; 20], &mut out), 3);
        let mut bytes = [0u8; 7];
        assert_eq!(
            encode_interleaved(SampleFormat::F32, &[0.1; 10], &mut bytes),
            1
        );
        assert_eq!(
            encode_interleaved(SampleFormat::I24Packed, &[0.1; 1], &mut bytes),
            1
        );
        assert_eq!(decode_interleaved(SampleFormat::F32, &[], &mut out), 0);
    }

    #[test]
    fn frame_sizes() {
        let f = DeviceFormat {
            sample_rate_hz: 44_100,
            channels: 2,
            sample_format: SampleFormat::I24Packed,
        };
        assert_eq!(bytes_per_frame(&f), Some(6));
    }
}
