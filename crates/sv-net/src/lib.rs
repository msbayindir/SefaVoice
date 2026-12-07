//! QUIC transport (`sv_core::net::Transport` uygulaması), kimlik, TLS doğrulayıcıları, davet, Auth, SAS, keşif, bozma katmanı.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod auth;
pub mod congestion;
pub mod discovery;
pub mod error;
pub mod identity;
pub mod impair;
pub mod invite;
pub mod limits;
pub mod punch;
pub mod sas;
pub mod tls;
pub mod transport;
pub mod verifier;
