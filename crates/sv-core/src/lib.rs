//! # sv-core — SefaVoice ortak sözleşmeleri (T001, **dondurulmuş**)
//!
//! Tüm crate'lerin paylaştığı tip ve trait'ler. Değişiklik "sözleşme değişikliği isteği"
//! ile Fable onayından ve entegratör sırasından geçer (ARCHITECTURE §1).
//!
//! | Modül | İçerik |
//! |---|---|
//! | [`audio`] | `AudioFrame` (48 kHz mono f32, sabit kapasite), cihaz biçimi/uzlaşması, `AudioBackend` |
//! | [`pipeline`] | Genişleme noktaları: `TxStage`, `RxStage`, `NoiseSuppressor`, `EncoderControl`, `JitterPolicy`, `PipelineCommand` |
//! | [`net`] | Protokol sürümü, ALPN, exporter etiketleri, kapanış kodları, sınırlar |
//! | [`net::datagram`] | 8 B ses datagramı başlığı + bayraklar, alıcı raporu |
//! | [`net::control`] | Kontrol mesajları (`Hello`, `Auth`, `AuthResult` (Auth yanıtı), mute/deafen, NS, aday, bitrate ipucu, `KeepLeg`, `Bye`, `SasConfirmed`); iki yönlü davetin yanıt kodu T010'da eklenir |
//! | [`net::transport`] | `Transport` + kilitsiz datagram uçları |
//! | [`engine`] | `SessionState`, `EngineEvent`, `SessionCommand` |
//! | [`settings`] | Sürümlü `Settings` |
//! | [`metrics`] | RT güvenli süre histogramı, `CallMetrics` |
//! | [`error`] | Yapılandırılmış hata tipleri |
//! | [`redact`] | Redakte eden sır/IP/anahtar newtype'ları |
//! | [`panic_hook`] | Yükü ayıklayan panik kancası |
//! | [`signal`] | Thread uyandırma sinyali |
//!
//! Kurallar: `unsafe` yok; kütüphane kodunda `unwrap`/`expect`/`panic!` yok; tel
//! ayrıştırıcıları saf, allocation'sız ve panik üretmez (fuzz hedefi: T004); sıcak yol
//! trait'leri çağrı başına allocation gerektirmez.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod audio;
pub mod engine;
pub mod error;
pub mod metrics;
pub mod net;
pub mod panic_hook;
pub mod pipeline;
pub mod redact;
pub mod settings;
pub mod signal;
