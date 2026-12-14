//! macOS Anahtar Zinciri deposu (ADR-011, T015-B; macOS deneme sürümü).
//!
//! - Kayıt, [`crate::store::SecretRecord::encode`]'un ürettiği düz metin blobudur (DPAPI
//!   uygulamasıyla aynı biçim) ve **oturum (login) anahtar zincirinde** tek bir genel parola
//!   öğesi olarak tutulur: hizmet [`SERVICE`], hesap [`ACCOUNT`]. Şifreleme ve erişim denetimi
//!   anahtar zincirinindir; kendi kriptografimiz yok. Veri koruma anahtar zinciri
//!   (`kSecUseDataProtectionKeychain`) **kullanılmaz**: yetki/profil ister, ad-hoc imzalı
//!   deneme sürümünde yoktur (RESEARCH "macOS deneme sürümü araştırması").
//! - Düz dosyaya yedek **yazılmaz** (ADR-011; ADR-008'i zayıflatırdı).
//! - "Öğe yok" (`errSecItemNotFound`) → `load` için `Ok(None)`, `erase` için `Ok(())`.
//! - Hatalar yalnız `OSStatus` sayısını taşır ([`SecretsError::Platform`]); hizmet/hesap adı,
//!   yol ya da içerik taşımaz. Bu modül log yazmaz.
//! - Bellek: okunan blob [`Zeroizing`] içindedir; yazılan blob `SecretRecord::encode`'un
//!   sıfırlanan tamponudur. Security.framework'ün kendi ara kopyaları (`CFData`) çerçevenin
//!   belleğindedir ve buradan sıfırlanamaz (DPAPI'nin `LocalAlloc` çıktısından farkı budur).
//! - Ad-hoc imzalı her yeni derlemede macOS "SefaVoice anahtar zincirinizdeki … bilgisini
//!   kullanmak istiyor" diye sorabilir (DOĞRULANMADI; kullanıcı "Her Zaman İzin Ver" der).
//!
//! macOS dışında [`KeychainStore`] her işlemde [`SecretsError::Unsupported`] döner (Linux'ta
//! durum eşlemesi saf işlevlerle sınanır; DPAPI deposuyla aynı düzen).

use zeroize::Zeroizing;

use crate::store::{RECORD_LEN, SecretRecord, SecretStore, SecretsError};

/// Anahtar zinciri öğesinin hizmet adı (Anahtar Zinciri Erişimi'nde görünen ad).
pub const SERVICE: &str = "SefaVoice";

/// Anahtar zinciri öğesinin hesap adı (sabit; kullanıcı adı değildir).
pub const ACCOUNT: &str = "identity-record";

/// Okunan blob için üst sınır (B). Kayıt sabit uzunluktadır ([`RECORD_LEN`]); daha büyüğü
/// çözülmeye çalışılmadan reddedilir.
pub const MAX_BLOB_LEN: usize = 4096;

/// `errSecItemNotFound` (Security/SecBase.h): öğe yok.
pub const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// Anahtar zincirinin bu oturumda kullanılamadığını gösteren durumlar (SecBase.h /
/// MacErrors.h): kilitli ya da etkileşimsiz oturum, varsayılan anahtar zinciri yok, yetki
/// eksik, kullanıcı istemi reddetti. Yalnız testlerin "ATLANDI" kararında ve tanılamada
/// kullanılır; uygulama bu durumda da hatayı olduğu gibi gösterir.
pub const UNAVAILABLE_STATUSES: [i32; 8] = [
    -128,   // userCanceledErr
    -25291, // errSecNotAvailable
    -25293, // errSecAuthFailed
    -25294, // errSecNoSuchKeychain
    -25307, // errSecNoDefaultKeychain
    -25308, // errSecInteractionNotAllowed
    -25320, // errSecInDarkWake
    -34018, // errSecMissingEntitlement
];

/// Durum "anahtar zinciri bu oturumda kullanılamıyor" mu ([`UNAVAILABLE_STATUSES`]).
pub fn keychain_unavailable(status: i32) -> bool {
    UNAVAILABLE_STATUSES.contains(&status)
}

/// Okuma sonucunu depo sonucuna çevirir: öğe yok → `Ok(None)`; boş ya da sınırı aşan blob →
/// [`SecretsError::Corrupt`]; diğer durumlar → [`SecretsError::Platform`].
pub fn load_result(
    read: Result<Zeroizing<Vec<u8>>, i32>,
) -> Result<Option<SecretRecord>, SecretsError> {
    match read {
        Err(ERR_SEC_ITEM_NOT_FOUND) => Ok(None),
        Err(status) => Err(SecretsError::Platform(status)),
        Ok(blob) if blob.is_empty() || blob.len() > MAX_BLOB_LEN => Err(SecretsError::Corrupt),
        Ok(blob) => SecretRecord::decode(&blob).map(Some),
    }
}

/// Yazma sonucunu depo sonucuna çevirir.
pub fn save_result(write: Result<(), i32>) -> Result<(), SecretsError> {
    write.map_err(SecretsError::Platform)
}

/// Silme sonucunu depo sonucuna çevirir: öğe yoksa da `Ok`.
pub fn erase_result(delete: Result<(), i32>) -> Result<(), SecretsError> {
    match delete {
        Ok(()) | Err(ERR_SEC_ITEM_NOT_FOUND) => Ok(()),
        Err(status) => Err(SecretsError::Platform(status)),
    }
}

/// Oturum anahtar zincirindeki tek genel parola öğesi.
pub struct KeychainStore {
    service: String,
    account: &'static str,
}

impl core::fmt::Debug for KeychainStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("KeychainStore")
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeychainStore {
    /// Ürün öğesi: hizmet [`SERVICE`], hesap [`ACCOUNT`].
    pub fn new() -> Self {
        Self {
            service: SERVICE.to_owned(),
            account: ACCOUNT,
        }
    }

    /// Yalnız testler: geçici, benzersiz bir hizmet adıyla öğe (ürün öğesine dokunmaz).
    #[cfg(test)]
    fn with_service(service: String) -> Self {
        Self {
            service,
            account: ACCOUNT,
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    //! Security.framework çağrıları (`security-framework` crate'i; bu dosyada `unsafe` yok).
    use security_framework::passwords;
    use zeroize::Zeroizing;

    pub(super) fn read(service: &str, account: &str) -> Result<Zeroizing<Vec<u8>>, i32> {
        passwords::get_generic_password(service, account)
            .map(Zeroizing::new)
            .map_err(|e| e.code())
    }

    pub(super) fn write(service: &str, account: &str, blob: &[u8]) -> Result<(), i32> {
        // Öğe varsa günceller (SecItemAdd → errSecDuplicateItem → SecItemUpdate).
        passwords::set_generic_password(service, account, blob).map_err(|e| e.code())
    }

    pub(super) fn delete(service: &str, account: &str) -> Result<(), i32> {
        passwords::delete_generic_password(service, account).map_err(|e| e.code())
    }
}

#[cfg(target_os = "macos")]
impl SecretStore for KeychainStore {
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
        load_result(imp::read(&self.service, self.account))
    }

    fn save(&self, record: &SecretRecord) -> Result<(), SecretsError> {
        let blob = record.encode();
        save_result(imp::write(&self.service, self.account, &blob[..]))
    }

    fn erase(&self) -> Result<(), SecretsError> {
        erase_result(imp::delete(&self.service, self.account))
    }
}

#[cfg(not(target_os = "macos"))]
impl SecretStore for KeychainStore {
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
        let _ = (&self.service, self.account);
        Err(SecretsError::Unsupported)
    }

    fn save(&self, _record: &SecretRecord) -> Result<(), SecretsError> {
        Err(SecretsError::Unsupported)
    }

    fn erase(&self) -> Result<(), SecretsError> {
        Err(SecretsError::Unsupported)
    }
}

/// Kayıt uzunluğu sınırın içinde kalmalı (derleme zamanı denetimi).
const _: () = assert!(RECORD_LEN <= MAX_BLOB_LEN);

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::store::{IDENTITY_SEED_LEN, IdentitySeed};

    fn blob(seed: u8) -> Zeroizing<Vec<u8>> {
        let r = SecretRecord::new(IdentitySeed::new([seed; IDENTITY_SEED_LEN]));
        Zeroizing::new(r.encode().to_vec())
    }

    /// Saf durum eşlemesi (her işletim sisteminde): öğe yok → `None`/`Ok`; diğer durumlar
    /// sayı olarak; boş/aşırı büyük/bozuk blob → `Corrupt`; geçerli blob çözülür.
    #[test]
    fn status_mapping() {
        assert!(load_result(Err(ERR_SEC_ITEM_NOT_FOUND)).unwrap().is_none());
        assert_eq!(
            load_result(Err(-25308)).unwrap_err(),
            SecretsError::Platform(-25308)
        );
        assert_eq!(
            load_result(Ok(Zeroizing::new(Vec::new()))).unwrap_err(),
            SecretsError::Corrupt
        );
        assert_eq!(
            load_result(Ok(Zeroizing::new(vec![0u8; MAX_BLOB_LEN + 1]))).unwrap_err(),
            SecretsError::Corrupt
        );
        assert_eq!(
            load_result(Ok(Zeroizing::new(vec![0u8; RECORD_LEN]))).unwrap_err(),
            SecretsError::Corrupt,
            "wrong magic"
        );
        let r = load_result(Ok(blob(0x5A))).unwrap().unwrap();
        assert_eq!(r.identity_seed().expose(), &[0x5A; IDENTITY_SEED_LEN]);
        assert!(r.peer().is_none());

        assert_eq!(save_result(Ok(())), Ok(()));
        assert_eq!(save_result(Err(-61)), Err(SecretsError::Platform(-61)));
        assert_eq!(erase_result(Ok(())), Ok(()));
        assert_eq!(erase_result(Err(ERR_SEC_ITEM_NOT_FOUND)), Ok(()));
        assert_eq!(
            erase_result(Err(-25293)),
            Err(SecretsError::Platform(-25293))
        );
    }

    /// Boyut sınırı çözmeden önce uygulanır: bilinmeyen sürümlü (çözücünün
    /// `UnsupportedVersion` döndüreceği) bir başlık sınırı aşınca `Corrupt` olur.
    #[test]
    fn oversized_blob_is_rejected_before_decode() {
        let mut b = blob(0x33).to_vec();
        b[4] = 0xEE; // sürüm baytı (magic'ten sonra): bilinmeyen sürüm
        assert_eq!(
            load_result(Ok(Zeroizing::new(b.clone()))).unwrap_err(),
            SecretsError::UnsupportedVersion(0xEE),
            "sınır içinde: çözücünün hatası"
        );
        b.resize(MAX_BLOB_LEN, 0);
        assert_eq!(
            load_result(Ok(Zeroizing::new(b.clone()))).unwrap_err(),
            SecretsError::UnsupportedVersion(0xEE),
            "tam sınırda hâlâ çözücüye gider"
        );
        b.push(0);
        assert_eq!(
            load_result(Ok(Zeroizing::new(b))).unwrap_err(),
            SecretsError::Corrupt,
            "sınırı aşan blob çözülmeden reddedilir"
        );
    }

    #[test]
    fn unavailable_statuses_are_not_not_found() {
        assert!(keychain_unavailable(-25308));
        assert!(keychain_unavailable(-34018));
        assert!(!keychain_unavailable(ERR_SEC_ITEM_NOT_FOUND));
        assert!(!keychain_unavailable(0));
    }

    /// Hata metni ve `Debug` hizmet/hesap adı ya da içerik taşımaz.
    #[test]
    fn errors_and_debug_carry_no_names() {
        let s = KeychainStore::with_service("sv-test-secret-name".to_owned());
        assert_eq!(format!("{s:?}"), "KeychainStore");
        let e = SecretsError::Platform(-25300).to_string();
        assert!(!e.contains(SERVICE) && !e.contains(ACCOUNT), "{e}");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unsupported_off_macos() {
        let s = KeychainStore::new();
        assert_eq!(s.load().unwrap_err(), SecretsError::Unsupported);
        assert_eq!(s.erase(), Err(SecretsError::Unsupported));
    }

    /// Gerçek oturum anahtar zinciri (yalnız macOS): geçici, benzersiz hizmet adıyla
    /// kaydet → oku → üzerine yaz → sil → yok; ürün öğesine dokunmaz ve sonda temizlenir.
    /// Anahtar zinciri bu oturumda kullanılamıyorsa (CI, kilitli oturum) `--nocapture`
    /// çıktısına açık bir `ATLANDI:` satırı basar ve geçer; diğer her hata testi düşürür.
    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_round_trip_with_throwaway_service() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let service = format!("SefaVoice-test-{}-{nanos}", std::process::id());
        let store = KeychainStore::with_service(service.clone());
        assert_ne!(service, SERVICE);
        // Test hangi noktada düşerse düşsün (panik dahil) geçici öğe silinir.
        struct EraseOnDrop<'a>(&'a KeychainStore);
        impl Drop for EraseOnDrop<'_> {
            fn drop(&mut self) {
                let _ = self.0.erase();
            }
        }
        let _guard = EraseOnDrop(&store);

        match store.load() {
            Ok(None) => {}
            Err(SecretsError::Platform(c)) if keychain_unavailable(c) => {
                println!("ATLANDI: anahtar zinciri kullanılamıyor (OSStatus {c})");
                return;
            }
            other => panic!("ilk okuma: {other:?}"),
        }
        let first = SecretRecord::new(IdentitySeed::new([0x11; IDENTITY_SEED_LEN]));
        match store.save(&first) {
            Ok(()) => {}
            Err(SecretsError::Platform(c)) if keychain_unavailable(c) => {
                println!("ATLANDI: anahtar zincirine yazılamadı (OSStatus {c})");
                return;
            }
            Err(e) => panic!("kaydet: {e:?}"),
        }
        let back = store.load().unwrap().unwrap();
        assert_eq!(back.identity_seed().expose(), &[0x11; IDENTITY_SEED_LEN]);
        // Üzerine yazma (öğe var → güncelleme).
        let second = SecretRecord::new(IdentitySeed::new([0x22; IDENTITY_SEED_LEN]));
        store.save(&second).unwrap();
        let back = store.load().unwrap().unwrap();
        assert_eq!(back.identity_seed().expose(), &[0x22; IDENTITY_SEED_LEN]);
        assert_eq!(store.erase(), Ok(()));
        assert!(store.load().unwrap().is_none(), "silindikten sonra öğe yok");
        assert_eq!(store.erase(), Ok(()), "olmayan öğeyi silmek de Ok");
        println!("anahtar zinciri testi: kaydet/oku/üzerine yaz/sil doğrulandı");
    }
}
