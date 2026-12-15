//! T016-C: gelen arama uyarı sesi — işletim sisteminin standart uyarı sesi.
//!
//! SefaVoice'un ses hattından ve cihazlarından **geçmez**: Windows'ta `MessageBeep`
//! (sistemin "Yıldız işareti" sesi) çalınır; ses sistem ses düzeninden gelir. Yalnız UI/kontrol
//! thread'inden çağrılır, asla ses thread'inden değil. Hata sessizce yok sayılır (uyarı
//! sesi yalnız yardımcıdır; pencere dikkat isteği ayrıca durur).
//!
//! macOS'ta `NSBeep()` sv-app'ten çağrılır (`objc2-app-kit` yalnız sv-app'in macOS
//! bağımlılığıdır; sv-platform'a yeni bağımlılık kenarı eklenmez). Diğer hedeflerde no-op.

/// Gelen arama için sistem uyarı sesini bir kez çalar (Windows); diğer hedeflerde hiçbir şey
/// yapmaz. Engellemez: ses sistem tarafından eşzamansız çalınır.
pub fn incoming_call_beep() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Diagnostics::Debug::MessageBeep;
        use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;
        // SAFETY: `MessageBeep` yalnız bir bayrak değeri alır, işaretçi ya da arabellek
        // almaz; sesi eşzamansız kuyruğa koyup hemen döner. Herhangi bir thread'den
        // çağrılabilir. Dönüş değeri (başarısızlık) bilinçli olarak yok sayılır.
        let _ = unsafe { MessageBeep(MB_ICONASTERISK) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg_attr(windows, ignore = "gerçek ses çalar; elle test")]
    fn beep_is_callable_and_does_not_panic() {
        // Linux/CI'da no-op; Windows'ta sesi gerçekten çalar (duyulabilirlik elle test).
        super::incoming_call_beep();
    }
}
