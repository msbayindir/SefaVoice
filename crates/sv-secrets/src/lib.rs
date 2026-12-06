//! Sır deposu: `SecretStore` trait'i, DPAPI (CurrentUser) uygulaması, bellek içi sahte.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod dpapi;
pub mod memory;
pub mod store;
