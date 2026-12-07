//! WASAPI/COM `HRESULT` → [`AudioError`] eşlemesi (platformdan bağımsız, test edilir).

use sv_core::error::AudioError;

/// Hata kodu sabitleri (`audioclient.h`, `winerror.h`). `u32` bit deseni `i32`'ye çevrilir.
#[allow(clippy::cast_possible_wrap)] // HRESULT bit deseni; işaret bilerek değişir.
pub mod codes {
    /// `AUDCLNT_E_DEVICE_INVALIDATED`: uç nokta çıkarıldı/devre dışı.
    pub const AUDCLNT_E_DEVICE_INVALIDATED: i32 = 0x8889_0004_u32 as i32;
    /// `AUDCLNT_E_UNSUPPORTED_FORMAT`.
    pub const AUDCLNT_E_UNSUPPORTED_FORMAT: i32 = 0x8889_0008_u32 as i32;
    /// `AUDCLNT_E_DEVICE_IN_USE` (exclusive kullanımda).
    pub const AUDCLNT_E_DEVICE_IN_USE: i32 = 0x8889_000A_u32 as i32;
    /// `AUDCLNT_E_SERVICE_NOT_RUNNING`.
    pub const AUDCLNT_E_SERVICE_NOT_RUNNING: i32 = 0x8889_0010_u32 as i32;
    /// `AUDCLNT_E_RESOURCES_INVALIDATED` (Windows 10+: kaynaklar geçersizleşti).
    pub const AUDCLNT_E_RESOURCES_INVALIDATED: i32 = 0x8889_0026_u32 as i32;
    /// `E_NOTFOUND` = `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)`: uç nokta yok.
    pub const E_NOTFOUND: i32 = 0x8007_0490_u32 as i32;
    /// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`: kimliği verilen cihaz yok.
    pub const E_FILE_NOT_FOUND: i32 = 0x8007_0002_u32 as i32;
    /// `E_INVALIDARG`.
    pub const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
    /// `E_ACCESSDENIED` (ör. Windows gizlilik ayarı mikrofonu engelliyor).
    pub const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
}

/// `HRESULT`'u yapılandırılmış ses hatasına çevirir. Bilinmeyen kodlar ham değerle
/// [`AudioError::Backend`] olur (kod sır/kişisel veri taşımaz).
pub fn audio_error_from_hresult(hr: i32) -> AudioError {
    match hr {
        codes::AUDCLNT_E_DEVICE_INVALIDATED | codes::AUDCLNT_E_RESOURCES_INVALIDATED => {
            AudioError::DeviceLost
        }
        codes::AUDCLNT_E_UNSUPPORTED_FORMAT => AudioError::FormatUnsupported,
        codes::AUDCLNT_E_DEVICE_IN_USE => AudioError::DeviceBusy,
        codes::E_NOTFOUND | codes::E_FILE_NOT_FOUND => AudioError::DeviceNotFound,
        other => AudioError::Backend(other),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_codes() {
        assert_eq!(
            audio_error_from_hresult(codes::AUDCLNT_E_DEVICE_INVALIDATED),
            AudioError::DeviceLost
        );
        assert_eq!(
            audio_error_from_hresult(codes::AUDCLNT_E_RESOURCES_INVALIDATED),
            AudioError::DeviceLost
        );
        assert_eq!(
            audio_error_from_hresult(codes::AUDCLNT_E_DEVICE_IN_USE),
            AudioError::DeviceBusy
        );
        assert_eq!(
            audio_error_from_hresult(codes::AUDCLNT_E_UNSUPPORTED_FORMAT),
            AudioError::FormatUnsupported
        );
        // S6 CI runner'ında gözlenen kod (uç nokta yok).
        assert_eq!(
            audio_error_from_hresult(codes::E_NOTFOUND),
            AudioError::DeviceNotFound
        );
        assert_eq!(
            audio_error_from_hresult(codes::E_ACCESSDENIED),
            AudioError::Backend(codes::E_ACCESSDENIED)
        );
        assert_eq!(
            format!("{}", audio_error_from_hresult(codes::E_ACCESSDENIED)),
            "audio: backend error 0x80070005"
        );
    }
}
