//! Jitter buffer, `sv_core::pipeline::JitterPolicy` uygulamaları ve kayma denetleyici.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod buffer;
pub mod drift;
pub mod policy;
