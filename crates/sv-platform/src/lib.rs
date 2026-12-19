//! Windows platform thread'i: Raw Input PTT, tray, güç/ağ bildirimleri, tek örnek, ayar dosyası.
//!
//! T001 iskeleti: modüller boştur; içerik sahip görevlerde yazılır. Modül listesi
//! ve bu dosya entegratör sırasıyla değişir (ARCHITECTURE §1).

pub mod alert;
pub mod autostart;
pub mod ll_hook;
pub mod mac_tap;
pub mod message_window;
pub mod network;
pub mod power;
pub mod raw_input;
pub mod settings_store;
pub mod single_instance;
pub mod tray;
