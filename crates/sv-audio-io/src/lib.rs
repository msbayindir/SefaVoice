//! Windows ses G/Ç: `sv_core::audio::AudioBackend` uygulaması (wasapi), sahte cihaz, cihaz olayları.
//!
//! T002: `wasapi_backend` ve `mmcss` yalnız Windows'ta derlenir; T015-A: `cpal_backend`
//! yalnız macOS'ta (CoreAudio, ADR-011); diğer modüller (`cpal_policy` dahil) platformdan
//! bağımsızdır. Modül listesi ve bu dosya entegratör sırasıyla değişir
//! (ARCHITECTURE §1).

pub mod convert;
pub mod cpal_backend;
pub mod cpal_policy;
pub mod events;
pub mod fake;
pub mod hresult;
pub mod mmcss;
pub mod processor;
pub mod ring;
pub mod stats;
pub mod stream;
pub mod supervisor;
pub mod wake;
pub mod wasapi_backend;
