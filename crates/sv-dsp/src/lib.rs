//! Klasik DSP zinciri (`sonora`), `TxStage`/`RxStage` ve `NoiseSuppressor` uygulamaları.
//!
//! T008 kademe A: [`chain`] giden/gelen zincir kurulumu (HPF → NS → AGC2 → limiter, kip
//! denetimi), [`sonora_stage`] sonora aşamaları, [`strong`] `Güçlü` motor (T008-B1a: sonora
//! NS VeryHigh + RNN-VAD güdümlü aşağı genişletici). Modül listesi ve bu dosya entegratör sırasıyla değişir
//! (ARCHITECTURE §1).
//!
//! Feature `ai-ns` (varsayılan kapalı; yalnız `sv-app` açar, T025): `Yüksek (yapay zekâ)` —
//! `high` (kip aşaması + DeepFilterNet3 motoru), `isolated` (işçi iş parçacığı), `fallback`
//! (süre koruması). Kapalıyken `NsMode::High`, `Hafif` gibi davranır.
//!
//! Feature `eval-engines` (varsayılan kapalı): nnnoiseless karşılaştırma motoru
//! ([`nnnoise`]). Yalnız `dsp_eval` ve testler içindir; ürün derlemelerine girmez, çünkü
//! zinciri kuran thread'den farklı bir thread'de ilk işlemede allocation yapar (T008-A F1).

pub mod chain;
#[cfg(feature = "ai-ns")]
pub mod fallback;
#[cfg(feature = "ai-ns")]
pub mod high;
#[cfg(feature = "ai-ns")]
pub mod isolated;
#[cfg(feature = "eval-engines")]
pub mod nnnoise;
pub mod sonora_stage;
pub mod strong;
