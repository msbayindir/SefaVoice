//! AI gürültü bastırma adayları (tract). Model dosyaları güvenilmeyen girdidir: SHA-256 + boyut denetimi.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

#[cfg(feature = "dfn3")]
pub mod dfn3;
pub mod integrity;
pub mod model;
