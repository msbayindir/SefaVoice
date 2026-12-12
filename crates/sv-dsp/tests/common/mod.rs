//! sv-dsp entegrasyon testleri için ortak yardımcılar.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

pub mod synth;

use sv_core::audio::{AudioFrame, BLOCK_10MS};
use sv_core::pipeline::{TxChain, TxContext};

/// Sinyali 10 ms bloklar hâlinde zincirden geçirir (son eksik blok sıfırla doldurulur).
pub fn run_chain(chain: &mut TxChain, x: &[f32], muted: bool) -> Vec<f32> {
    let mut out = Vec::with_capacity(x.len() + BLOCK_10MS);
    let mut block = AudioFrame::silence(BLOCK_10MS).unwrap();
    let mut ts = 0u32;
    for chunk in x.chunks(BLOCK_10MS) {
        let b = block.as_mut_slice();
        b.fill(0.0);
        b[..chunk.len()].copy_from_slice(chunk);
        let ctx = TxContext {
            timestamp: ts,
            muted,
        };
        let _ = chain.process(&mut block, &ctx);
        out.extend_from_slice(&block.as_slice()[..chunk.len()]);
        ts = ts.wrapping_add(BLOCK_10MS as u32);
    }
    out
}
