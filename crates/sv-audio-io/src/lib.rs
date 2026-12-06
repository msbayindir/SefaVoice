//! Windows ses G/Ç: `sv_core::audio::AudioBackend` uygulaması (wasapi), sahte cihaz, cihaz olayları.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod events;
pub mod fake;
pub mod mmcss;
pub mod wasapi_backend;
