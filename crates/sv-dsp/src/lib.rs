//! Klasik DSP zinciri (`sonora`), `TxStage`/`RxStage` ve `NoiseSuppressor` uygulamaları.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod chain;
pub mod fallback;
pub mod isolated;
pub mod nnnoise;
pub mod sonora_stage;
