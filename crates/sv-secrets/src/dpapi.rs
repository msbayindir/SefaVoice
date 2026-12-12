//! DPAPI (CurrentUser) uygulaması. Sahibi: T004.
//!
//! Kayıt ([`crate::store::SecretRecord`] v1 düz metin blobu) `CryptProtectData` ile
//! kullanıcıya bağlı olarak şifrelenir; DPAPI blobu bütünlük de sağlar (kurcalanmış ya da
//! başka kullanıcı/PC'deki blob açılmaz → [`SecretsError::Corrupt`]). Uygulamaya özgü sabit
//! "entropi" ek bağlamdır (sır değildir; aynı kullanıcının başka uygulamalarının blobu yanlışlıkla
//! açmasını önler). Arayüz istemi yok (`CRYPTPROTECT_UI_FORBIDDEN`).
//!
//! Dosya yazımı atomiktir: geçici dosyaya yazılır, `sync_all`, sonra yeniden adlandırılır.
//! Hata mesajları dosya yolu taşımaz. Windows dışında [`DpapiStore`] her işlemde
//! [`SecretsError::Unsupported`] döner (Linux'ta depo mantığı `MemoryStore` ile sınanır).

use std::path::{Path, PathBuf};

#[cfg(windows)]
use zeroize::Zeroizing;

use crate::store::{SecretRecord, SecretStore, SecretsError};

/// DPAPI'ye verilen uygulamaya özgü ek bağlam (sır değildir).
pub const DPAPI_ENTROPY: &[u8] = b"SefaVoice/sv-secrets/record-v1";

/// Okunan dosya için üst sınır (B). v1 kaydının DPAPI blobu ~250 B'dir.
pub const MAX_BLOB_FILE_LEN: u64 = 4096;

/// DPAPI (CurrentUser) korumalı tek dosyalık sır deposu.
pub struct DpapiStore {
    path: PathBuf,
}

impl core::fmt::Debug for DpapiStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Yol kullanıcı adını içerebilir: yazılmaz.
        f.write_str("DpapiStore([path REDACTED])")
    }
}

impl DpapiStore {
    /// Verilen dosya yolunu kullanan depo (ör. `%APPDATA%\SefaVoice\secrets.bin`).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Dosya yolu.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn tmp_path(&self) -> PathBuf {
        let mut p = self.path.clone().into_os_string();
        p.push(".tmp");
        PathBuf::from(p)
    }
}

fn io_err(e: &std::io::Error) -> SecretsError {
    SecretsError::Io(e.kind())
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::PCWSTR;
    use zeroize::{Zeroize, Zeroizing};

    use super::DPAPI_ENTROPY;
    use crate::store::SecretsError;

    /// DPAPI'nin `LocalAlloc` ile ayırdığı çıktı tamponu; düşerken (isteğe bağlı sıfırlanıp)
    /// `LocalFree` ile bırakılır.
    struct LocalBlob {
        blob: CRYPT_INTEGER_BLOB,
        wipe: bool,
    }

    impl LocalBlob {
        fn as_slice(&self) -> &[u8] {
            if self.blob.pbData.is_null() {
                return &[];
            }
            // SAFETY: Başarılı CryptProtectData/CryptUnprotectData çağrısından sonra `pbData`,
            // `cbData` bayt uzunluğunda geçerli bir LocalAlloc tamponudur ve `self` yaşadıkça
            // serbest bırakılmaz (yalnızca Drop'ta). u32 → usize genişletmesi kayıpsızdır.
            unsafe { std::slice::from_raw_parts(self.blob.pbData, self.blob.cbData as usize) }
        }
    }

    impl Drop for LocalBlob {
        fn drop(&mut self) {
            if self.blob.pbData.is_null() {
                return;
            }
            if self.wipe {
                // SAFETY: `as_slice` ile aynı gerekçe; tampon bize aittir ve henüz bırakılmadı,
                // başka bir referans yoktur (`&mut self`).
                let s = unsafe {
                    std::slice::from_raw_parts_mut(self.blob.pbData, self.blob.cbData as usize)
                };
                s.zeroize();
            }
            // SAFETY: `pbData` DPAPI tarafından LocalAlloc ile ayrıldı ve bir kez bırakılıyor.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.blob.pbData.cast()))) };
            self.blob.pbData = core::ptr::null_mut();
        }
    }

    fn input_blob(bytes: &[u8]) -> Result<CRYPT_INTEGER_BLOB, SecretsError> {
        let len = u32::try_from(bytes.len()).map_err(|_| SecretsError::Corrupt)?;
        // DPAPI giriş tamponunu yalnızca okur; `*mut` imza gereği.
        Ok(CRYPT_INTEGER_BLOB {
            cbData: len,
            pbData: bytes.as_ptr().cast_mut(),
        })
    }

    pub(super) fn protect(plain: &[u8]) -> Result<Vec<u8>, SecretsError> {
        let input = input_blob(plain)?;
        let entropy = input_blob(DPAPI_ENTROPY)?;
        let mut out = LocalBlob {
            blob: CRYPT_INTEGER_BLOB::default(),
            wipe: false,
        };
        // SAFETY: `input` ve `entropy` çağrı boyunca yaşayan dilimlere işaret eder ve DPAPI
        // onları yalnızca okur; açıklama/istem yapısı yok (null/None); çıktı `out.blob`'a
        // yazılır ve `LocalBlob` tarafından bırakılır.
        unsafe {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out.blob,
            )
        }
        .map_err(|e| SecretsError::Platform(e.code().0))?;
        Ok(out.as_slice().to_vec())
    }

    pub(super) fn unprotect(sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, SecretsError> {
        let input = input_blob(sealed)?;
        let entropy = input_blob(DPAPI_ENTROPY)?;
        let mut out = LocalBlob {
            blob: CRYPT_INTEGER_BLOB::default(),
            wipe: true,
        };
        // SAFETY: `protect` ile aynı; açıklama çıktısı istenmiyor (None). Çıktı düz metin
        // içerdiği için `LocalBlob` bırakmadan önce sıfırlar.
        let res = unsafe {
            CryptUnprotectData(
                &input,
                None,
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out.blob,
            )
        };
        // Kurcalanmış, başka kullanıcıya/PC'ye ait ya da entropisi farklı blob: hepsi "bozuk".
        res.map_err(|_| SecretsError::Corrupt)?;
        Ok(Zeroizing::new(out.as_slice().to_vec()))
    }
}

#[cfg(windows)]
impl SecretStore for DpapiStore {
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
        use std::io::Read;
        let file = match std::fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(&e)),
        };
        let len = file.metadata().map_err(|e| io_err(&e))?.len();
        if len == 0 || len > MAX_BLOB_FILE_LEN {
            return Err(SecretsError::Corrupt);
        }
        let mut sealed = Vec::new();
        file.take(MAX_BLOB_FILE_LEN)
            .read_to_end(&mut sealed)
            .map_err(|e| io_err(&e))?;
        let plain: Zeroizing<Vec<u8>> = imp::unprotect(&sealed)?;
        SecretRecord::decode(&plain).map(Some)
    }

    fn save(&self, record: &SecretRecord) -> Result<(), SecretsError> {
        use std::io::Write;
        let plain = record.encode();
        let sealed = imp::protect(&plain[..])?;
        if let Some(dir) = self.path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(|e| io_err(&e))?;
        }
        let tmp = self.tmp_path();
        {
            let mut f = std::fs::File::create(&tmp).map_err(|e| io_err(&e))?;
            f.write_all(&sealed).map_err(|e| io_err(&e))?;
            f.sync_all().map_err(|e| io_err(&e))?;
        }
        // Windows'ta `rename` var olan hedefin yerine geçer (MOVEFILE_REPLACE_EXISTING).
        std::fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io_err(&e)
        })
    }

    fn erase(&self) -> Result<(), SecretsError> {
        let _ = std::fs::remove_file(self.tmp_path());
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err(&e)),
        }
    }
}

#[cfg(not(windows))]
impl SecretStore for DpapiStore {
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
        let _ = (self.tmp_path(), io_err);
        Err(SecretsError::Unsupported)
    }

    fn save(&self, _record: &SecretRecord) -> Result<(), SecretsError> {
        Err(SecretsError::Unsupported)
    }

    fn erase(&self) -> Result<(), SecretsError> {
        Err(SecretsError::Unsupported)
    }
}

#[cfg(all(test, not(windows)))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests_non_windows {
    use super::*;

    #[test]
    fn unsupported_off_windows_and_debug_hides_path() {
        let s = DpapiStore::new("/home/someone/secret-user-name/secrets.bin");
        assert_eq!(s.load().unwrap_err(), SecretsError::Unsupported);
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("secret-user-name"), "{dbg}");
    }
}

/// Gerçek DPAPI testleri: yalnızca Windows'ta (CI `windows-latest`) koşar.
#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests_windows {
    use super::*;
    use crate::store::{IdentitySeed, PinPolicy};
    use sv_core::redact::PublicKey;

    fn temp_store(tag: &str) -> DpapiStore {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "sv-secrets-test-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        p.push("secrets.bin");
        DpapiStore::new(p)
    }

    #[test]
    fn dpapi_roundtrip() {
        let store = temp_store("rt");
        let _ = store.erase();
        assert!(store.load().unwrap().is_none());
        let mut rec = SecretRecord::new(IdentitySeed::new([0x11; 32]));
        rec.pin_peer(
            PublicKey::from_bytes([0x22; 32]),
            77,
            PinPolicy::OnlyIfEmpty,
        )
        .unwrap();
        store.save(&rec).unwrap();
        // Dosyada düz metin tohum yok.
        let sealed = std::fs::read(store.path()).unwrap();
        assert!(!sealed.windows(32).any(|w| w == [0x11; 32]));
        let back = store.load().unwrap().unwrap();
        assert_eq!(back.identity_seed().expose(), &[0x11; 32]);
        assert_eq!(back.peer().unwrap().public_key.as_bytes(), &[0x22; 32]);
        // Üzerine yazma (eşi unut) ve yeniden okuma.
        let mut rec = back;
        assert!(rec.forget_peer());
        store.save(&rec).unwrap();
        assert!(store.load().unwrap().unwrap().peer().is_none());
        store.erase().unwrap();
        assert!(store.load().unwrap().is_none());
    }

    #[test]
    fn dpapi_tampered_blob_rejected() {
        let store = temp_store("tamper");
        let rec = SecretRecord::new(IdentitySeed::new([0x33; 32]));
        store.save(&rec).unwrap();
        let mut sealed = std::fs::read(store.path()).unwrap();
        let mid = sealed.len() / 2;
        sealed[mid] ^= 0x01;
        std::fs::write(store.path(), &sealed).unwrap();
        assert_eq!(store.load().unwrap_err(), SecretsError::Corrupt);
        // Kesilmiş blob da reddedilir.
        sealed.truncate(10);
        std::fs::write(store.path(), &sealed).unwrap();
        assert_eq!(store.load().unwrap_err(), SecretsError::Corrupt);
        store.erase().unwrap();
    }

    #[test]
    fn dpapi_wrong_entropy_rejected() {
        // Başka bağlamla korunmuş blob bizim entropimizle açılmaz.
        let plain = SecretRecord::new(IdentitySeed::new([0x44; 32])).encode();
        let input = windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr().cast_mut(),
        };
        let mut out = windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB::default();
        // SAFETY: test; giriş dilimi çağrı boyunca yaşar, çıktı aşağıda LocalFree ile bırakılır.
        unsafe {
            windows::Win32::Security::Cryptography::CryptProtectData(
                &input,
                windows::core::PCWSTR::null(),
                None,
                None,
                None,
                windows::Win32::Security::Cryptography::CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
        .unwrap();
        // SAFETY: başarılı çağrı sonrası pbData/cbData geçerli.
        let sealed =
            unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        // SAFETY: DPAPI çıktısı LocalAlloc ile ayrıldı; bir kez bırakılıyor.
        let _ = unsafe {
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(
                out.pbData.cast(),
            )))
        };
        let store = temp_store("entropy");
        if let Some(dir) = store.path().parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(store.path(), &sealed).unwrap();
        assert_eq!(store.load().unwrap_err(), SecretsError::Corrupt);
        store.erase().unwrap();
    }
}
