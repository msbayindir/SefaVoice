//! Windows ses G/Ç: `sv_core::audio::AudioBackend` uygulaması (wasapi), sahte cihaz, cihaz olayları.
//!
//! T002: `wasapi_backend` ve `mmcss` yalnız Windows'ta derlenir; T015-A: `cpal_backend`
//! yalnız macOS'ta (CoreAudio, ADR-011); diğer modüller (`cpal_policy` dahil) platformdan
//! bağımsızdır. T015 düzeltme 2: `mac_thread` macOS'ta pipeline thread'leri için MMCSS
//! karşılığı (saf hesap kısmı her yerde derlenir ve test edilir). Modül listesi ve bu dosya
//! entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod convert;
pub mod cpal_backend;
pub mod cpal_policy;
pub mod events;
pub mod fake;
pub mod hresult;
pub mod mac_thread;
pub mod mmcss;
pub mod processor;
pub mod ring;
pub mod stats;
pub mod stream;
pub mod supervisor;
pub mod wake;
pub mod wasapi_backend;
