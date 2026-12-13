//! "Windows ile başlat" (T012-E): yalnız kullanıcının arayüzdeki açık eylemiyle,
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` altındaki **tek** `SefaVoice` değeri.
//!
//! - **Varsayılan kapalı:** uygulama bu değeri kendiliğinden yazmaz; kayıt defteri tek doğruluk
//!   kaynağıdır (ayar dosyasında kopyası yok), arayüz durumu oradan okur ([`query`]).
//! - **Yönetici gerekmez:** yalnız `HKEY_CURRENT_USER` (kullanıcının kendi kovanı); `HKLM`'ye,
//!   görev zamanlayıcıya ya da başka bir yere dokunulmaz. Süreç yükseltilmez.
//! - **Kapatınca silinir:** [`disable`] değeri siler (yoksa başarı sayılır); anahtarın kendisi
//!   (Windows'un ortak `Run` anahtarı) silinmez.
//! - Değer, çalışan exe'nin **tırnaklı tam yolu**dur (boşluklu yollar için); argüman yok.
//!   Taşınabilir klasör taşınırsa kayıt eski yolu gösterir: [`AutostartState::OtherProgram`]
//!   (arayüz söyler; kullanıcı kapatıp açarak düzeltir).
//! - Yol kullanıcı adını içerebilir: **hiçbir düzeyde loglanmaz**; hatalar yalnız Win32 kodu
//!   taşır.
//!
//! Yol doğrulama ve durum kararı saf işlevlerdir (her işletim sisteminde test edilir); kayıt
//! defteri kabuğu `cfg(windows)`'tur. Windows testleri ürün değerine değil, test sonunda
//! silinen geçici bir `HKCU\Software\SefaVoice-test\…` anahtarına yazar.

/// Windows'un kullanıcı başına otomatik başlatma anahtarı (`HKEY_CURRENT_USER` altında).
pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Değer adı.
pub const VALUE_NAME: &str = "SefaVoice";
/// Komut satırının en uzun hâli (UTF-16 birimi değil, karakter; tırnaklar dahil).
pub const MAX_COMMAND_CHARS: usize = 1_024;

/// Yazılacak yer: `HKEY_CURRENT_USER\<subkey>` altında `<value>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunEntry<'a> {
    /// `HKEY_CURRENT_USER` altındaki anahtar.
    pub subkey: &'a str,
    /// Değer adı.
    pub value: &'a str,
}

/// Ürünün kullandığı yer.
pub const PRODUCT: RunEntry<'static> = RunEntry {
    subkey: RUN_SUBKEY,
    value: VALUE_NAME,
};

/// Otomatik başlatma durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartState {
    /// Kayıt yok (varsayılan).
    Off,
    /// Kayıt bu exe'yi başlatıyor.
    On,
    /// Kayıt var ama başka bir yolu gösteriyor (ör. taşınabilir klasör taşındı).
    OtherProgram,
}

/// Hata (yol ya da değer içeriği taşımaz).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AutostartError {
    /// Exe yolu kullanılamaz (göreli, tırnak/denetim karakteri içeriyor, çok uzun, `.exe`
    /// değil ya da UTF-8 değil).
    #[error("autostart: unusable executable path")]
    InvalidPath,
    /// Kayıt defteri hatası (Win32 kodu).
    #[error("autostart: registry error {0}")]
    Registry(u32),
}

/// Exe yolundan `Run` değerini üretir: `"<yol>"`. Yol mutlak bir Windows yolu (`C:\…` ya da
/// `\\sunucu\…`) olmalı ve `.exe` ile bitmeli; tırnak ve denetim karakteri içermemeli.
pub fn command_for(exe: &str) -> Result<String, AutostartError> {
    let b = exe.as_bytes();
    let drive = b.len() > 3
        && b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.get(1) == Some(&b':')
        && b.get(2) == Some(&b'\\');
    let unc = exe.starts_with(r"\\") && exe.len() > 2;
    let exe_suffix = exe
        .get(exe.len().saturating_sub(4)..)
        .is_some_and(|s| s.eq_ignore_ascii_case(".exe"));
    let clean = !exe.chars().any(|c| c == '"' || c.is_control());
    let fits = exe.chars().count().saturating_add(2) <= MAX_COMMAND_CHARS;
    if (drive || unc) && exe_suffix && clean && fits {
        Ok(format!("\"{exe}\""))
    } else {
        Err(AutostartError::InvalidPath)
    }
}

/// Kayıttaki değer ile beklenen komuttan durumu çıkarır. Windows yolları büyük/küçük harfe
/// duyarsızdır; baştaki/sondaki boşluk yok sayılır.
pub fn classify(stored: Option<&str>, expected: &str) -> AutostartState {
    match stored {
        None => AutostartState::Off,
        Some(s) if s.trim().to_lowercase() == expected.trim().to_lowercase() => AutostartState::On,
        Some(_) => AutostartState::OtherProgram,
    }
}

#[cfg(windows)]
pub use win::{current_exe_command, disable, enable, query, read_value};

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    use super::{AutostartError, AutostartState, MAX_COMMAND_CHARS, RunEntry, classify};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    fn err(e: WIN32_ERROR) -> AutostartError {
        AutostartError::Registry(e.0)
    }

    /// Açık bir kayıt anahtarı; düşünce kapanır.
    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: `self.0` bu türün kurulduğu `RegCreateKeyExW`/`RegOpenKeyExW`
            // çağrısının başarıyla döndürdüğü tutamaçtır ve yalnız burada bir kez kapatılır.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }

    /// Çalışan exe'nin `Run` komutu (`"<tam yol>"`).
    pub fn current_exe_command() -> Result<String, AutostartError> {
        let exe = std::env::current_exe().map_err(|_| AutostartError::InvalidPath)?;
        let s = exe.to_str().ok_or(AutostartError::InvalidPath)?;
        super::command_for(s)
    }

    /// Değeri okur (`None`: anahtar ya da değer yok). Çok uzun/REG_SZ olmayan değer hata.
    pub fn read_value(entry: RunEntry<'_>) -> Result<Option<String>, AutostartError> {
        let subkey = wide(entry.subkey);
        let name = wide(entry.value);
        let mut buf = vec![0u16; MAX_COMMAND_CHARS.saturating_mul(2) + 1];
        let mut bytes = u32::try_from(buf.len().saturating_mul(2)).unwrap_or(u32::MAX);
        // SAFETY: `subkey`/`name` NUL ile biten ve çağrı boyunca yaşayan UTF-16 dizileridir;
        // `buf` en az `bytes` bayt yazılabilir alan sağlar ve `bytes` gerçek boyutunu taşır.
        // `RRF_RT_REG_SZ` yalnız REG_SZ kabul eder ve sonucu NUL ile bitirir.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut bytes),
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(err(rc));
        }
        let units = (bytes as usize / 2).min(buf.len());
        let v = buf.get(..units).unwrap_or(&[]);
        let v = v.split(|c| *c == 0).next().unwrap_or(&[]);
        String::from_utf16(v)
            .map(Some)
            .map_err(|_| AutostartError::InvalidPath)
    }

    /// Durum: kayıttaki değer `expected` komutu mu.
    pub fn query(entry: RunEntry<'_>, expected: &str) -> Result<AutostartState, AutostartError> {
        Ok(classify(read_value(entry)?.as_deref(), expected))
    }

    /// Değeri yazar (yalnız kullanıcı açınca). Anahtar yoksa oluşturulur (HKCU; yönetici
    /// gerekmez).
    pub fn enable(entry: RunEntry<'_>, command: &str) -> Result<(), AutostartError> {
        if command.chars().count() > MAX_COMMAND_CHARS {
            return Err(AutostartError::InvalidPath);
        }
        let subkey = wide(entry.subkey);
        let name = wide(entry.value);
        let data: Vec<u8> = wide(command)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut h = HKEY::default();
        // SAFETY: `subkey` NUL ile biten UTF-16 dizisidir; `h` çağrı sonucu tutamacı alır ve
        // başarıda `Key` ile bir kez kapatılır. Sınıf adı ve güvenlik öznitelikleri yok.
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &raw mut h,
                None,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(err(rc));
        }
        let key = Key(h);
        // SAFETY: `key.0` açık ve yazılabilir bir anahtardır; `name` NUL ile biten UTF-16;
        // `data` sonundaki NUL dahil REG_SZ verisidir ve çağrı boyunca yaşar.
        let rc = unsafe { RegSetValueExW(key.0, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&data)) };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(err(rc))
        }
    }

    /// Değeri siler. Anahtar ya da değer yoksa başarıdır.
    pub fn disable(entry: RunEntry<'_>) -> Result<(), AutostartError> {
        let subkey = wide(entry.subkey);
        let name = wide(entry.value);
        let mut h = HKEY::default();
        // SAFETY: `subkey` NUL ile biten UTF-16 dizisidir; `h` başarıda `Key` ile bir kez
        // kapatılır.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_SET_VALUE,
                &raw mut h,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if rc != ERROR_SUCCESS {
            return Err(err(rc));
        }
        let key = Key(h);
        // SAFETY: `key.0` açık ve yazılabilir bir anahtardır; `name` NUL ile biten UTF-16.
        let rc = unsafe { RegDeleteValueW(key.0, PCWSTR(name.as_ptr())) };
        if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(err(rc))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn product_entry_is_the_per_user_run_key() {
        assert_eq!(
            PRODUCT.subkey,
            r"Software\Microsoft\Windows\CurrentVersion\Run"
        );
        assert_eq!(PRODUCT.value, "SefaVoice");
        // Yalnız kullanıcı kovanı: HKLM ya da Wow6432Node yolu yok.
        assert!(!PRODUCT.subkey.contains("HKEY_LOCAL_MACHINE"));
        assert!(!PRODUCT.subkey.contains("Wow6432Node"));
    }

    #[test]
    fn command_is_the_quoted_absolute_exe_path() {
        assert_eq!(
            command_for(r"C:\Users\a b\SefaVoice\sefavoice.exe").unwrap(),
            r#""C:\Users\a b\SefaVoice\sefavoice.exe""#
        );
        assert_eq!(
            command_for(r"\\nas\share\SefaVoice.EXE").unwrap(),
            r#""\\nas\share\SefaVoice.EXE""#
        );
        for bad in [
            "",
            "sefavoice.exe",
            r"SefaVoice\sefavoice.exe",
            r"C:sefavoice.exe",
            r"C:\x\sefavoice.bat",
            r#"C:\x\a"b.exe"#,
            "C:\\x\\a\nb.exe",
            r"\\",
            "/home/u/sefavoice.exe",
        ] {
            assert_eq!(
                command_for(bad),
                Err(AutostartError::InvalidPath),
                "{bad:?}"
            );
        }
        let long = format!(r"C:\{}.exe", "a".repeat(MAX_COMMAND_CHARS));
        assert_eq!(command_for(&long), Err(AutostartError::InvalidPath));
    }

    #[test]
    fn state_follows_the_stored_value() {
        let me = r#""C:\SefaVoice\sefavoice.exe""#;
        assert_eq!(classify(None, me), AutostartState::Off);
        assert_eq!(classify(Some(me), me), AutostartState::On);
        assert_eq!(
            classify(Some(r#" "c:\sefavoice\SEFAVOICE.exe" "#), me),
            AutostartState::On
        );
        assert_eq!(
            classify(Some(r#""D:\eski\sefavoice.exe""#), me),
            AutostartState::OtherProgram
        );
        assert_eq!(classify(Some(""), me), AutostartState::OtherProgram);
    }

    #[test]
    fn errors_do_not_carry_paths() {
        let e = AutostartError::Registry(5);
        assert_eq!(e.to_string(), "autostart: registry error 5");
        assert!(!format!("{:?}", AutostartError::InvalidPath).contains('\\'));
    }

    /// Windows CI: gerçek kayıt defteri, **geçici** bir HKCU anahtarında (ürünün `Run`
    /// değerine dokunmaz). Aç → değer doğru; kapat → değer silinir; ikinci kapatma da başarılı;
    /// test sonunda geçici anahtar ağacı silinir (panikte de, `Drop`). T012E-D7: boş kalan üst
    /// `Software\SefaVoice-test` anahtarı da silinir (başka bir koşunun alt anahtarı varsa
    /// Windows reddeder: yok sayılır); zaten panik varken temizlik ikinci bir panik üretmez.
    #[cfg(windows)]
    #[test]
    fn registry_round_trip_in_scratch_hkcu_key() {
        use windows::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS,
        };
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyW, RegDeleteTreeW};
        use windows::core::PCWSTR;

        /// Testin anahtar ağacı ve onun (yalnız boşsa silinen) üst anahtarı.
        struct Cleanup {
            tree: Vec<u16>,
            parent: Vec<u16>,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                // SAFETY: `self.tree` NUL ile biten UTF-16 dizisidir; yalnız testin kendi
                // oluşturduğu `Software\SefaVoice-test\autostart-…` ağacı silinir.
                let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(self.tree.as_ptr())) };
                // SAFETY: `self.parent` NUL ile biten UTF-16 dizisidir (`Software\SefaVoice-test`).
                // `RegDeleteKeyW` alt anahtarı olan bir anahtarı silmez: başka bir koşunun ağacı
                // varsa reddedilir ve olduğu gibi kalır.
                let parent_rc =
                    unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(self.parent.as_ptr())) };
                if std::thread::panicking() {
                    // Asıl hata zaten raporlanıyor; ikinci panik süreci durdururdu.
                    return;
                }
                assert!(
                    rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND,
                    "cleanup {rc:?}"
                );
                assert!(
                    parent_rc == ERROR_SUCCESS
                        || parent_rc == ERROR_FILE_NOT_FOUND
                        || parent_rc == ERROR_ACCESS_DENIED,
                    "parent cleanup {parent_rc:?}"
                );
            }
        }

        const PARENT: &str = r"Software\SefaVoice-test";
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = format!(r"{PARENT}\autostart-{}-{nanos}", std::process::id());
        let subkey = format!(r"{root}\Run");
        let entry = RunEntry {
            subkey: &subkey,
            value: "SefaVoiceTest",
        };
        let cleanup = Cleanup {
            tree: root.encode_utf16().chain(Some(0)).collect(),
            parent: PARENT.encode_utf16().chain(Some(0)).collect(),
        };
        let cmd = current_exe_command().unwrap();
        assert!(cmd.starts_with('"') && cmd.ends_with('"'));

        // Varsayılan kapalı; kapatma (anahtar yokken) başarılı.
        assert_eq!(query(entry, &cmd).unwrap(), AutostartState::Off);
        disable(entry).unwrap();
        assert_eq!(read_value(entry).unwrap(), None);
        // Aç.
        enable(entry, &cmd).unwrap();
        assert_eq!(read_value(entry).unwrap().as_deref(), Some(cmd.as_str()));
        assert_eq!(query(entry, &cmd).unwrap(), AutostartState::On);
        assert_eq!(
            query(entry, r#""D:\baska\sefavoice.exe""#).unwrap(),
            AutostartState::OtherProgram
        );
        // Kapat: değer silinir; ikinci kapatma da başarılı.
        disable(entry).unwrap();
        assert_eq!(read_value(entry).unwrap(), None);
        assert_eq!(query(entry, &cmd).unwrap(), AutostartState::Off);
        disable(entry).unwrap();
        drop(cleanup);
        // Ağaç gerçekten silindi.
        assert_eq!(read_value(entry).unwrap(), None);
    }
}
