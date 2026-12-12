//! nnnoiseless (RNNoise portu) `Hafif` NS motoru. Sahibi: T008 (kademe A).
//!
//! - nnnoiseless 16 bit ölçekli değer bekler (±32768): giriş ×32768, çıkış ÷32768.
//! - **RT güvenli DEĞİL; yalnız `eval-engines` feature'ı (dsp_eval, testler).** İlk
//!   `process_frame` çağrısı tembel başlatmayla allocation yapar (S5: 48 allocation).
//!   Kurulumda bir sessiz frame ile ısıtılır, ama FFT planlayıcısı (easyfft) **thread-local**
//!   önbellek kullandığından ısıtma yalnız kuran thread'de geçerlidir: zincir başka bir
//!   thread'de (ses thread'i) işlenince ilk frame yine allocation yapar (T008-A F1;
//!   `tests/no_alloc.rs` bu sınırlamayı açıkça sabitler). Aynı thread'de kurulup işlenirse
//!   ısıtmadan sonra allocation görülmez.
//! - Gecikme [`NNNOISE_LATENCY`] (pencereli örtüşmeli toplama; ölçüm `tests/latency.rs`).

use nnnoiseless::DenoiseState;
use sv_core::audio::BLOCK_10MS;

use crate::chain::BlockProcessor;

/// nnnoiseless algoritmik gecikmesi (48 kHz örnek). Ölçüm: `tests/latency.rs`.
pub const NNNOISE_LATENCY: u32 = 480;

const SCALE: f32 = 32_768.0;

const _: () = assert!(DenoiseState::FRAME_SIZE == BLOCK_10MS);

/// nnnoiseless motoru.
pub struct NnnoiseNs {
    st: Box<DenoiseState<'static>>,
    inp: Box<[f32; BLOCK_10MS]>,
    vad: f32,
}

impl core::fmt::Debug for NnnoiseNs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NnnoiseNs")
            .field("vad", &self.vad)
            .finish_non_exhaustive()
    }
}

impl NnnoiseNs {
    /// Kurar ve bir sessiz frame ile ısıtır (RT dışında; ısıtma yalnız bu thread için).
    pub fn new() -> Self {
        let mut st = DenoiseState::new();
        let silence = [0.0f32; BLOCK_10MS];
        let mut out = [0.0f32; BLOCK_10MS];
        let _ = st.process_frame(&mut out, &silence);
        Self {
            st,
            inp: Box::new([0.0; BLOCK_10MS]),
            vad: 0.0,
        }
    }

    /// Son frame'in konuşma olasılığı (0..1).
    pub fn vad(&self) -> f32 {
        self.vad
    }
}

impl Default for NnnoiseNs {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockProcessor for NnnoiseNs {
    fn name(&self) -> &'static str {
        "nnnoiseless"
    }

    fn latency_samples(&self) -> u32 {
        NNNOISE_LATENCY
    }

    fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        if input.len() != BLOCK_10MS || output.len() != BLOCK_10MS {
            return false;
        }
        for (d, s) in self.inp.iter_mut().zip(input) {
            *d = s * SCALE;
        }
        self.vad = self.st.process_frame(output, &self.inp[..]);
        for s in output.iter_mut() {
            *s /= SCALE;
        }
        true
    }
}
