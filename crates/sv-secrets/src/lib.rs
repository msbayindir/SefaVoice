//! Sır deposu: `SecretStore` trait'i, DPAPI (CurrentUser) uygulaması, bellek içi sahte.
//!
//! Kimlik tohumu + en çok 1 sabitlenmiş eş tek kayıtta tutulur (ADR-008). DPAPI uygulaması
//! yalnızca Windows'ta derlenir; diğer platformlarda `DpapiStore` `Unsupported` döner ve
//! depo mantığı `MemoryStore` ile sınanır. Ağ, log ve telemetri yoktur.

pub mod dpapi;
pub mod memory;
pub mod store;
