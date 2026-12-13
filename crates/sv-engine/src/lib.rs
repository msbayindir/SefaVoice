//! Motor: TX/RX pipeline, denetleyici, oturum durum makinesi, uyarlama, platform olayları.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod adapt;
pub mod controller;
pub mod events;
pub mod logging;
pub mod meter;
pub mod mic_test;
pub mod pipeline;
pub mod session;
