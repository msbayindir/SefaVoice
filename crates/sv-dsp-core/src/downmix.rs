//! Mono indirme (capture) ve mono → çok kanal çoğaltma (render). Sahibi: T003.
//!
//! Allocation'sız; yazılan frame sayısını döndürür. Kanal sayısı 0 ise hiçbir şey yazılmaz.
//!
//! ```
//! use sv_dsp_core::downmix::{downmix_to_mono, upmix_mono};
//!
//! let stereo = [1.0f32, 0.0, 0.5, 0.5];
//! let mut mono = [0.0f32; 2];
//! assert_eq!(downmix_to_mono(&stereo, 2, &mut mono), 2);
//! assert_eq!(mono, [0.5, 0.5]);
//! let mut out = [0.0f32; 4];
//! assert_eq!(upmix_mono(&mono, 2, &mut out), 2);
//! assert_eq!(out, [0.5, 0.5, 0.5, 0.5]);
//! ```

/// Aralıklı (interleaved) çok kanallı girdiyi kanalların ortalamasıyla mono'ya indirir.
/// Yazılan frame: `min(girdi / kanal, out.len())`.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize, out: &mut [f32]) -> usize {
    if channels == 0 {
        return 0;
    }
    if channels == 1 {
        let n = interleaved.len().min(out.len());
        for (d, s) in out.iter_mut().zip(interleaved.iter()) {
            *d = *s;
        }
        return n;
    }
    let scale = 1.0 / channels as f32;
    let mut n = 0usize;
    for (d, frame) in out.iter_mut().zip(interleaved.chunks_exact(channels)) {
        *d = frame.iter().sum::<f32>() * scale;
        n = n.saturating_add(1);
    }
    n
}

/// Mono girdiyi tüm kanallara kopyalar (aralıklı çıktı). Yazılan frame:
/// `min(mono.len(), out.len() / kanal)`.
pub fn upmix_mono(mono: &[f32], channels: usize, out: &mut [f32]) -> usize {
    if channels == 0 {
        return 0;
    }
    let mut n = 0usize;
    for (frame, s) in out.chunks_exact_mut(channels).zip(mono.iter()) {
        frame.fill(*s);
        n = n.saturating_add(1);
    }
    n
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]
mod tests {
    use super::*;

    #[test]
    fn downmix_averages_and_bounds_lengths() {
        let six = [
            0.6f32, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 9.0,
        ];
        let mut out = [7.0f32; 4];
        // 13 örnek / 6 kanal = 2 tam frame; artık örnek yok sayılır.
        assert_eq!(downmix_to_mono(&six, 6, &mut out), 2);
        assert!((out[0] - 0.1).abs() < 1e-6);
        assert_eq!(out[1], 1.0);
        assert_eq!(out[2], 7.0);
        assert_eq!(downmix_to_mono(&six, 0, &mut out), 0);
        assert_eq!(downmix_to_mono(&six, 1, &mut out), 4);
        assert_eq!(out[0], 0.6);
        let mut small = [0.0f32; 1];
        assert_eq!(downmix_to_mono(&six, 2, &mut small), 1);
    }

    #[test]
    fn upmix_duplicates() {
        let mut out = [0.0f32; 7];
        assert_eq!(upmix_mono(&[0.25, -0.5, 1.0], 3, &mut out), 2);
        assert_eq!(out[..6], [0.25, 0.25, 0.25, -0.5, -0.5, -0.5]);
        assert_eq!(out[6], 0.0);
        assert_eq!(upmix_mono(&[1.0], 0, &mut out), 0);
    }
}
