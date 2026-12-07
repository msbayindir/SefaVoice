//! Bellek içi sahte depo (testler). Sahibi: T004.
//!
//! Kaydı gerçek depoyla aynı düz metin blob biçiminde (v1) tutar; böylece kodlama da
//! gidiş-dönüşte sınanır. Kalıcılık ve şifreleme yoktur; yalnızca test ve geliştirme içindir.

use std::sync::{Mutex, MutexGuard, PoisonError};

use zeroize::Zeroizing;

use crate::store::{SecretRecord, SecretStore, SecretsError};

/// Bellek içi sahte depo.
#[derive(Default)]
pub struct MemoryStore {
    blob: Mutex<Option<Zeroizing<Vec<u8>>>>,
}

impl core::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("MemoryStore")
    }
}

impl MemoryStore {
    /// Boş depo.
    pub fn new() -> Self {
        Self::default()
    }

    fn guard(&self) -> MutexGuard<'_, Option<Zeroizing<Vec<u8>>>> {
        self.blob.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ham blobu değiştirir (kurcalama testleri için).
    pub fn set_raw_blob(&self, bytes: Option<&[u8]>) {
        *self.guard() = bytes.map(|b| Zeroizing::new(b.to_vec()));
    }

    /// Ham blobun kopyası (kurcalama testleri için).
    pub fn raw_blob(&self) -> Option<Zeroizing<Vec<u8>>> {
        self.guard().as_ref().map(|b| Zeroizing::new(b.to_vec()))
    }
}

impl SecretStore for MemoryStore {
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError> {
        match self.guard().as_ref() {
            None => Ok(None),
            Some(blob) => SecretRecord::decode(blob).map(Some),
        }
    }

    fn save(&self, record: &SecretRecord) -> Result<(), SecretsError> {
        let encoded = record.encode();
        *self.guard() = Some(Zeroizing::new(encoded.to_vec()));
        Ok(())
    }

    fn erase(&self) -> Result<(), SecretsError> {
        *self.guard() = None;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::store::{IdentitySeed, PinPolicy};
    use sv_core::redact::PublicKey;

    #[test]
    fn roundtrip_forget_renew_and_tamper() {
        let store = MemoryStore::new();
        assert!(store.load().unwrap().is_none());
        let mut rec = SecretRecord::new(IdentitySeed::new([4; 32]));
        rec.pin_peer(PublicKey::from_bytes([5; 32]), 9, PinPolicy::OnlyIfEmpty)
            .unwrap();
        store.save(&rec).unwrap();
        let back = store.load().unwrap().unwrap();
        assert_eq!(back.identity_seed().expose(), &[4; 32]);
        assert_eq!(back.peer().unwrap().public_key.as_bytes(), &[5; 32]);

        // Kurcalanmış blob reddedilir; sessizce yeni kimlik üretilmez.
        let mut raw = store.raw_blob().unwrap();
        raw[5] = 0xFF;
        store.set_raw_blob(Some(&raw));
        assert_eq!(store.load().unwrap_err(), SecretsError::Corrupt);

        store.erase().unwrap();
        assert!(store.load().unwrap().is_none());
    }
}
