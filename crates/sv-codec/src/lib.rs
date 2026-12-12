//! Opus sarmalayıcı: 48 kHz mono, `sv_core::pipeline::EncoderControl` uygulaması, TOC yardımcıları.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod decoder;
pub mod encoder;
pub mod profile;
pub mod toc;
