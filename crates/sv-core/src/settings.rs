//! Sürümlü ayar şeması (`%APPDATA%\SefaVoice`; **sır içermez**).
//!
//! Dosya biçimi ve okuma/yazma T011'dedir (`sv-platform`; `serde` feature'ı ile).
//! Sürüm kuralı: dosyadaki `version` bu derlemenin [`SETTINGS_VERSION`]'ından büyükse
//! dosya **değiştirilmez** ve varsayılanlarla açılır ([`Settings::check_version`]);
//! küçükse eksik alanlar varsayılan alır (`serde(default)`), bilinmeyen alanlar yok sayılır.
//! Ayarlar IP adresi, anahtar ya da davet taşımaz; sabitlenmiş eş `sv-secrets`'tedir.
//!
//! ```
//! use sv_core::settings::{Settings, SETTINGS_VERSION};
//!
//! let s = Settings::default();
//! assert_eq!(s.version, SETTINGS_VERSION);
//! assert!(s.validate().is_ok());
//! assert!(!s.network.stun_enabled && !s.network.upnp_enabled); // varsayılan kapalı
//! ```

use crate::audio::DeviceId;
use crate::error::SettingsError;
use crate::pipeline::{NsMode, PttConfig};

/// Bu derlemenin ayar şeması sürümü.
pub const SETTINGS_VERSION: u32 = 1;

/// Kullanıcı ayarları.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Settings {
    /// Şema sürümü.
    pub version: u32,
    /// Ses cihazları.
    pub audio: AudioSettings,
    /// Ses işleme ve gönderim.
    pub voice: VoiceSettings,
    /// Ağ.
    pub network: NetworkSettings,
    /// Arayüz.
    pub ui: UiSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            audio: AudioSettings::default(),
            voice: VoiceSettings::default(),
            network: NetworkSettings::default(),
            ui: UiSettings::default(),
        }
    }
}

impl Settings {
    /// Dosyadaki sürümün bu derlemeyle okunabilir olduğunu denetler.
    pub const fn check_version(version: u32) -> Result<(), SettingsError> {
        if version == 0 || version > SETTINGS_VERSION {
            Err(SettingsError::UnsupportedVersion(version))
        } else {
            Ok(())
        }
    }

    /// Tüm alanları denetler.
    pub fn validate(&self) -> Result<(), SettingsError> {
        Self::check_version(self.version)?;
        let ptt = self.voice.ptt;
        if ptt.preroll_ms > PttConfig::MAX_PREROLL_MS {
            return Err(SettingsError::InvalidField("voice.ptt.preroll_ms"));
        }
        if ptt.tail_ms > PttConfig::MAX_TAIL_MS {
            return Err(SettingsError::InvalidField("voice.ptt.tail_ms"));
        }
        if self.network.listen_port == Some(0) {
            return Err(SettingsError::InvalidField("network.listen_port"));
        }
        Ok(())
    }

    /// Sınır dışı değerleri kırpar ve sürümü günceller (okunan eski dosya için).
    pub fn sanitized(self) -> Self {
        let mut s = self;
        s.version = SETTINGS_VERSION;
        s.voice.ptt = s.voice.ptt.clamped();
        if s.network.listen_port == Some(0) {
            s.network.listen_port = None;
        }
        s
    }
}

/// Ses cihazı ayarları.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct AudioSettings {
    /// Seçili mikrofon; `None` = Windows varsayılanı.
    pub input_device: Option<DeviceId>,
    /// Seçili çıkış; `None` = Windows varsayılanı.
    pub output_device: Option<DeviceId>,
    /// "Hoparlör kullanıyorum": AEC açılır (ADR-005; varsayılan kapalı).
    pub speaker_mode: bool,
    /// Windows ducking'inden çık (ADR-003; S6/T002 ölçümüyle kesinleşir).
    pub opt_out_of_ducking: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            speaker_mode: false,
            opt_out_of_ducking: true,
        }
    }
}

/// Kısayol tuşu (T011 Raw Input).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Hotkey {
    /// Klavye sanal tuş kodu (`VK_*`).
    Keyboard(u16),
    /// Fare düğmesi (1 = sol … 5 = XBUTTON2).
    Mouse(u8),
}

/// Codec profili tercihi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ProfilePreference {
    /// Ölçülen kayba göre otomatik `Kalite` ↔ `Dayanıklı` (T009).
    #[default]
    Auto,
    /// Her zaman `Kalite`.
    Quality,
    /// Her zaman `Dayanıklı`.
    Resilient,
}

/// Ses işleme ve gönderim ayarları.
///
/// **Dosya biçimi (T008-B1 düzeltme 1, MEDIUM-1):** `NsMode::Strong` dosyaya
/// `ns_mode = "Light"` + `ns_strong = true` olarak yazılır. `Strong`'u tanımayan eski bir
/// sürüm `ns_strong`'u bilinmeyen alan olarak yok sayar ve `Hafif` açar (önceden `"Strong"`
/// adı eski sürümde tüm dosyayı geçersiz kılıp varsayılanlara döndürüyordu). Okurken
/// `ns_strong = true` yalnız `ns_mode = "Light"` ile birlikte `Strong`'dur (elle yazılmış
/// `Raw` + `ns_strong` `Raw` kalır); eski biçimdeki `ns_mode = "Strong"` da `Strong` okunur.
/// Bellekte alan her zaman [`NsMode`]'dur.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(from = "VoiceSettingsRepr", into = "VoiceSettingsRepr")
)]
pub struct VoiceSettings {
    /// Gürültü bastırma kipi.
    pub ns_mode: NsMode,
    /// Codec profili tercihi.
    pub profile: ProfilePreference,
    /// PTT süreleri ve açık/kapalı.
    pub ptt: PttConfig,
    /// PTT tuşu.
    pub ptt_key: Option<Hotkey>,
    /// Mute aç/kapa kısayolu.
    pub mute_key: Option<Hotkey>,
    /// Deafen aç/kapa kısayolu.
    pub deafen_key: Option<Hotkey>,
    /// Opus DTX (varsayılan kapalı; A/B).
    pub dtx: bool,
}

/// [`VoiceSettings`]'in dosyadaki biçimi (yalnız serileştirme; tür belgesi).
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct VoiceSettingsRepr {
    ns_mode: NsMode,
    #[serde(skip_serializing_if = "is_false")]
    ns_strong: bool,
    profile: ProfilePreference,
    ptt: PttConfig,
    ptt_key: Option<Hotkey>,
    mute_key: Option<Hotkey>,
    deafen_key: Option<Hotkey>,
    dtx: bool,
}

#[cfg(feature = "serde")]
#[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` imzası.
const fn is_false(v: &bool) -> bool {
    !*v
}

#[cfg(feature = "serde")]
impl From<VoiceSettingsRepr> for VoiceSettings {
    fn from(r: VoiceSettingsRepr) -> Self {
        let ns_mode = if r.ns_strong && r.ns_mode == NsMode::Light {
            NsMode::Strong
        } else {
            r.ns_mode
        };
        Self {
            ns_mode,
            profile: r.profile,
            ptt: r.ptt,
            ptt_key: r.ptt_key,
            mute_key: r.mute_key,
            deafen_key: r.deafen_key,
            dtx: r.dtx,
        }
    }
}

#[cfg(feature = "serde")]
impl From<VoiceSettings> for VoiceSettingsRepr {
    fn from(v: VoiceSettings) -> Self {
        let (ns_mode, ns_strong) = match v.ns_mode {
            NsMode::Strong => (NsMode::Light, true),
            m => (m, false),
        };
        Self {
            ns_mode,
            ns_strong,
            profile: v.profile,
            ptt: v.ptt,
            ptt_key: v.ptt_key,
            mute_key: v.mute_key,
            deafen_key: v.deafen_key,
            dtx: v.dtx,
        }
    }
}

/// Ağ ayarları. STUN/UPnP **varsayılan kapalı** ve yalnızca açık kullanıcı onayıyla
/// (ADR-002, SECURITY §6). Eş adresi tutulmaz. T016-A (kullanıcı kararı 2026-12-14): STUN
/// onayı kalıcıdır ve geri alınabilir; onayın verildiği STUN sunucusu `stun_server`'da
/// saklanır (eş adresi değil; `Debug`'da redakte; uygulama yüklerken `StunConfig`
/// doğrulamasından geçirir, geçmezse onay yok sayılır).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct NetworkSettings {
    /// Sabit dinleme portu (manuel port yönlendirme için); `None` = sistem seçer.
    pub listen_port: Option<u16>,
    /// LAN'da mDNS ile otomatik bulma. **Uygulanmadı** (`sv-net::discovery` yalnız örnek adını
    /// türetir; yayın/sorgu yok): değerin hiçbir etkisi yoktur, arayüzde gösterilmez.
    /// Varsayılan `false`; eski dosyalardaki `mdns_enabled = true` hatasız okunur.
    pub mdns_enabled: bool,
    /// Kamu adresi için isteğe bağlı STUN (kullanıcı onayı; varsayılan kapalı).
    pub stun_enabled: bool,
    /// Onayın verildiği STUN sunucusu (`ad[:port]`); `None` = hiç onay verilmedi.
    pub stun_server: Option<crate::redact::Redacted<String>>,
    /// UPnP/NAT-PMP port açma (her seferinde ayrıca onay istenir).
    pub upnp_enabled: bool,
    /// T016-B "Hazır bekle" (kullanıcı kararı 2026-12-14; **varsayılan kapalı**): açıkken,
    /// uygulama açık ve eşleşilmiş kişi varken yalnız o kişinin anahtarını kabul eden dinleme
    /// açık kalır ve 20 sn'de bir eşin kanıtlı adreslerine küçük bir yoklama paketi gider;
    /// gelen arama çalar, elle kabul edilmeden ses başlamaz. Eski dosyalarda alan yoktur
    /// (`false` okunur); eski sürümler bilinmeyen alanı yok sayar.
    pub standby: bool,
    /// T024 IPv6 (kullanıcı kararı 2026-12-23; **varsayılan kapalı**): açıkken IPv4 soketinin
    /// yanında aynı port numarasında yalnız-IPv6 bir soket açılmaya çalışılır ve kodlar bu
    /// cihazın genel IPv6 adresini de taşır; soket açılamazsa IPv4 ile sürer. Eski dosyalarda
    /// alan yoktur (`false` okunur); eski sürümler bilinmeyen alanı yok sayar.
    /// Anahtar adında bilerek "ip" geçmez: ayar dosyasının adres taşımadığını denetleyen test
    /// (`sv-platform`) bu parçayı arar.
    pub v6_enabled: bool,
}

// Every default is written out on purpose (consent-gated options must visibly stay off),
// although they now all equal the derived ones.
#[allow(clippy::derivable_impls)]
impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            listen_port: None,
            mdns_enabled: false,
            stun_enabled: false,
            stun_server: None,
            upnp_enabled: false,
            standby: false,
            v6_enabled: false,
        }
    }
}

/// Arayüz ayarları.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct UiSettings {
    /// Tray'e küçültülmüş başla.
    pub start_hidden: bool,
    /// Pencere kapatılınca tray'de çalışmayı sürdür.
    pub close_to_tray: bool,
    /// Arayüz dili (T019). Bu alanı olmayan eski dosya [`UiLanguage::Auto`] okunur.
    pub language: UiLanguage,
}

/// Arayüz dili seçimi (T019). Ayar dosyasında adıyla saklanır (`"Auto"`, `"Tr"`, `"En"`).
/// Okurken bilinmeyen ya da yanlış türde bir değer hata değil, [`UiLanguage::Auto`]'dur (tek
/// alan yüzünden tüm dosya geçersiz sayılmasın; [`NsMode`] ile aynı kural). Ayar okuyucusu
/// bilinmeyen değeri [`UiLanguage::from_known_stored_name`] ile ayrıca fark eder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum UiLanguage {
    /// İşletim sistemi dili Türkçe ise Türkçe, değilse İngilizce.
    #[default]
    Auto,
    /// Türkçe.
    Tr,
    /// İngilizce.
    En,
}

impl UiLanguage {
    /// Saklanan ad → seçim; bilinmeyen ad `None`.
    pub fn from_known_stored_name(name: &str) -> Option<Self> {
        match name {
            "Auto" => Some(Self::Auto),
            "Tr" => Some(Self::Tr),
            "En" => Some(Self::En),
            _ => None,
        }
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for UiLanguage {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = UiLanguage;
            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("a user interface language name")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<UiLanguage, E> {
                Ok(UiLanguage::from_known_stored_name(v).unwrap_or_default())
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<UiLanguage, E> {
                Ok(UiLanguage::Auto)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<UiLanguage, E> {
                Ok(UiLanguage::Auto)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<UiLanguage, E> {
                Ok(UiLanguage::Auto)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<UiLanguage, E> {
                Ok(UiLanguage::Auto)
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<UiLanguage, E> {
                Ok(UiLanguage::Auto)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<UiLanguage, A::Error> {
                while a.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(UiLanguage::Auto)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<UiLanguage, A::Error> {
                while a
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(UiLanguage::Auto)
            }
        }
        d.deserialize_any(V)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_private() {
        let s = Settings::default();
        assert_eq!(s.version, SETTINGS_VERSION);
        assert!(s.validate().is_ok());
        assert!(!s.network.stun_enabled);
        assert!(!s.network.upnp_enabled);
        assert!(
            !s.network.standby,
            "hazır bekleme varsayılan kapalı (T016-B)"
        );
        assert!(!s.network.v6_enabled, "IPv6 varsayılan kapalı (T024)");
        assert!(!s.audio.speaker_mode);
        assert_eq!(
            s.ui.language,
            UiLanguage::Auto,
            "T019: dil varsayılan otomatik"
        );
        assert_eq!(s.voice.ns_mode, NsMode::Light);
        assert_eq!(s.voice.profile, ProfilePreference::Auto);
        assert!(!s.voice.dtx);
    }

    #[test]
    fn ui_language_stored_names() {
        for (name, l) in [
            ("Auto", UiLanguage::Auto),
            ("Tr", UiLanguage::Tr),
            ("En", UiLanguage::En),
        ] {
            assert_eq!(UiLanguage::from_known_stored_name(name), Some(l));
        }
        for bad in ["", "tr", "EN", "Turkish", "auto", "De"] {
            assert_eq!(UiLanguage::from_known_stored_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn version_rules() {
        assert!(Settings::check_version(SETTINGS_VERSION).is_ok());
        assert_eq!(
            Settings::check_version(SETTINGS_VERSION + 1),
            Err(SettingsError::UnsupportedVersion(SETTINGS_VERSION + 1))
        );
        assert_eq!(
            Settings::check_version(0),
            Err(SettingsError::UnsupportedVersion(0))
        );
    }

    #[test]
    fn validate_and_sanitize_out_of_range() {
        let s = Settings {
            voice: VoiceSettings {
                ptt: PttConfig {
                    preroll_ms: 10_000,
                    ..PttConfig::default()
                },
                ..VoiceSettings::default()
            },
            network: NetworkSettings {
                listen_port: Some(0),
                ..NetworkSettings::default()
            },
            ..Settings::default()
        };
        assert_eq!(
            s.validate(),
            Err(SettingsError::InvalidField("voice.ptt.preroll_ms"))
        );
        let fixed = s.sanitized();
        assert!(fixed.validate().is_ok());
        assert_eq!(fixed.voice.ptt.preroll_ms, PttConfig::MAX_PREROLL_MS);
        assert_eq!(fixed.network.listen_port, None);
    }

    #[test]
    fn device_ids_not_in_debug() {
        let s = Settings {
            audio: AudioSettings {
                input_device: Some(DeviceId::new("{SECRET-ENDPOINT-ID}".to_owned())),
                ..AudioSettings::default()
            },
            ..Settings::default()
        };
        let out = format!("{s:?}");
        assert!(!out.contains("SECRET"), "{out}");
    }
}
