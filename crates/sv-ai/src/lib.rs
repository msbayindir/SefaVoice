//! AI gürültü bastırma adayları. Model dosyaları güvenilmeyen girdidir: SHA-256 + boyut denetimi.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevde (T008) yazılır. Çıkarım
//! bağımlılıkları T008 bake-off'undan sonra entegratör sırasıyla eklenir (ADR-005 Ek B).
//! Modül listesi ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod integrity;
pub mod model;
