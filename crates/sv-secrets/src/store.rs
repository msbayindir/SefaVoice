//! `SecretStore` trait'i ve kayıt tipleri (kimlik + en çok 1 sabitlenmiş eş). Sahibi: T004.
//!
//! Kimlik tohumu ve sabitlenmiş eş kaydı **tek** bir kayıtta (tek DPAPI blobu) tutulur
//! (ADR-008): eş listesine dışarıdan elle ekleme yapılamaz, kayıt bütünüyle korunur.
//!
//! ## Düz metin blob biçimi v1 (DPAPI'nin içinde; sabit 78 B)
//! | Ofset | Uzunluk | Alan |
//! |---|---|---|
//! | 0 | 4 | sihirli sayı `"SVSR"` |
//! | 4 | 1 | biçim sürümü = `1` |
//! | 5 | 1 | bayraklar: bit0 = eş var; diğer bitler `0` olmak zorunda |
//! | 6 | 32 | Ed25519 kimlik tohumu (RFC 8032 gizli anahtar) |
//! | 38 | 32 | sabitlenmiş eşin Ed25519 açık anahtarı (eş yoksa sıfır) |
//! | 70 | 8 | eşleşme zamanı, Unix saniye, büyük endian (eş yoksa sıfır) |
//!
//! Biçim değişikliği sürüm artırımı gerektirir (T004 görev dosyası "Geri alma").

use core::fmt;

use sv_core::net::PUBLIC_KEY_LEN;
use sv_core::redact::{PublicKey, SecretBytes};
use zeroize::Zeroizing;

/// Ed25519 kimlik tohumunun uzunluğu (B).
pub const IDENTITY_SEED_LEN: usize = 32;

/// Düz metin kayıt blobunun sihirli sayısı.
pub const RECORD_MAGIC: [u8; 4] = *b"SVSR";

/// Düz metin kayıt biçimi sürümü.
pub const RECORD_VERSION: u8 = 1;

/// Düz metin kayıt blobunun sabit uzunluğu (B).
pub const RECORD_LEN: usize = 4 + 1 + 1 + IDENTITY_SEED_LEN + PUBLIC_KEY_LEN + 8;

const FLAG_PEER: u8 = 0x01;

/// Kimlik tohumu (sır). `Debug` içerik basmaz, düşerken sıfırlanır.
pub type IdentitySeed = SecretBytes<IDENTITY_SEED_LEN>;

/// Sır deposu hataları. Mesajlar dosya yolu, anahtar ya da içerik taşımaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SecretsError {
    /// Blob bozuk, kurcalanmış ya da başka bir kullanıcı/PC'ye ait (DPAPI açamadı).
    #[error("secrets: record corrupt or not decryptable")]
    Corrupt,
    /// Bilinmeyen kayıt sürümü.
    #[error("secrets: unsupported record version {0}")]
    UnsupportedVersion(u8),
    /// Dosya sistemi hatası (yalnızca tür; yol yazılmaz).
    #[error("secrets: io error ({0:?})")]
    Io(std::io::ErrorKind),
    /// Platform API hatası (ör. DPAPI HRESULT).
    #[error("secrets: platform error 0x{0:08X}")]
    Platform(i32),
    /// Zaten bir sabitlenmiş eş var; değiştirmek açık onay ister ([`PinPolicy::ReplaceConfirmed`]).
    #[error("secrets: a peer is already pinned")]
    PeerAlreadyPinned,
    /// Bu platformda kullanılamıyor.
    #[error("secrets: not supported on this platform")]
    Unsupported,
}

/// Sabitlenmiş eş kaydı (en çok bir tane).
#[derive(Clone, Copy)]
pub struct PinnedPeer {
    /// Eşin Ed25519 açık anahtarı (TLS oturumundan alınmış, SAS ile onaylanmış).
    pub public_key: PublicKey,
    /// Eşleşme (iki taraflı SAS onayı) zamanı, Unix saniye.
    pub paired_at_unix: u64,
}

impl fmt::Debug for PinnedPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedPeer")
            .field("public_key", &self.public_key)
            .field("paired_at_unix", &self.paired_at_unix)
            .finish()
    }
}

/// Sabitleme politikası: en çok 1 eş; değiştirmek açık UI onayı ister (ADR-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinPolicy {
    /// Yalnızca hiç eş yoksa ya da aynı anahtar zaten sabitliyse.
    OnlyIfEmpty,
    /// Kullanıcı eş değişikliğini açıkça onayladı; mevcut eş silinir.
    ReplaceConfirmed,
}

/// Depolanan tek kayıt: kimlik tohumu + isteğe bağlı sabitlenmiş eş.
pub struct SecretRecord {
    identity_seed: IdentitySeed,
    peer: Option<PinnedPeer>,
}

impl fmt::Debug for SecretRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRecord")
            .field("identity_seed", &self.identity_seed)
            .field("peer", &self.peer)
            .finish()
    }
}

impl SecretRecord {
    /// Yeni kimlikle, eşsiz kayıt.
    pub fn new(identity_seed: IdentitySeed) -> Self {
        Self {
            identity_seed,
            peer: None,
        }
    }

    /// Kimlik tohumu.
    pub fn identity_seed(&self) -> &IdentitySeed {
        &self.identity_seed
    }

    /// Sabitlenmiş eş (varsa).
    pub fn peer(&self) -> Option<&PinnedPeer> {
        self.peer.as_ref()
    }

    /// Eşi sabitler. En çok 1 eş: farklı bir eş zaten varsa [`PinPolicy::ReplaceConfirmed`]
    /// olmadan [`SecretsError::PeerAlreadyPinned`] döner.
    pub fn pin_peer(
        &mut self,
        public_key: PublicKey,
        paired_at_unix: u64,
        policy: PinPolicy,
    ) -> Result<(), SecretsError> {
        if let Some(existing) = &self.peer {
            let same = existing.public_key.as_bytes() == public_key.as_bytes();
            if !same && policy == PinPolicy::OnlyIfEmpty {
                return Err(SecretsError::PeerAlreadyPinned);
            }
        }
        self.peer = Some(PinnedPeer {
            public_key,
            paired_at_unix,
        });
        Ok(())
    }

    /// "Eşi unut": sabitlemeyi siler. Eş vardıysa `true`. (Etkin görüşmeyi sonlandırmak ve
    /// yeniden bağlanmayı durdurmak oturum katmanının işidir — T006.)
    pub fn forget_peer(&mut self) -> bool {
        self.peer.take().is_some()
    }

    /// "Kimliğimi yenile": yeni tohum; eski eş sabitlemesi de silinir (yeniden eşleşme gerekir).
    pub fn renew_identity(&mut self, new_seed: IdentitySeed) {
        self.identity_seed = new_seed;
        self.peer = None;
    }

    /// Düz metin blobu (v1). Dönen tampon düşerken sıfırlanır.
    pub fn encode(&self) -> Zeroizing<[u8; RECORD_LEN]> {
        let mut out = Zeroizing::new([0u8; RECORD_LEN]);
        let (magic, rest) = out.split_at_mut(4);
        magic.copy_from_slice(&RECORD_MAGIC);
        let (version, rest) = rest.split_at_mut(1);
        version.copy_from_slice(&[RECORD_VERSION]);
        let (flags, rest) = rest.split_at_mut(1);
        let (seed, rest) = rest.split_at_mut(IDENTITY_SEED_LEN);
        seed.copy_from_slice(self.identity_seed.expose());
        let (pk, ts) = rest.split_at_mut(PUBLIC_KEY_LEN);
        if let Some(peer) = &self.peer {
            flags.copy_from_slice(&[FLAG_PEER]);
            pk.copy_from_slice(peer.public_key.as_bytes());
            ts.copy_from_slice(&peer.paired_at_unix.to_be_bytes());
        }
        out
    }

    /// Düz metin blobunu çözer. Uzunluk, sihirli sayı, sürüm ve ayrılmış bitler denetlenir.
    pub fn decode(bytes: &[u8]) -> Result<Self, SecretsError> {
        let raw: &[u8; RECORD_LEN] = bytes.try_into().map_err(|_| SecretsError::Corrupt)?;
        let (magic, rest) = raw.split_at(4);
        if magic != RECORD_MAGIC {
            return Err(SecretsError::Corrupt);
        }
        let (version, rest) = rest.split_at(1);
        let (flags, rest) = rest.split_at(1);
        let (&[version], &[flags]) = (version, flags) else {
            return Err(SecretsError::Corrupt);
        };
        if version != RECORD_VERSION {
            return Err(SecretsError::UnsupportedVersion(version));
        }
        if flags & !FLAG_PEER != 0 {
            return Err(SecretsError::Corrupt);
        }
        let (seed, rest) = rest.split_at(IDENTITY_SEED_LEN);
        let (pk, ts) = rest.split_at(PUBLIC_KEY_LEN);
        let identity_seed = IdentitySeed::from_slice(seed).ok_or(SecretsError::Corrupt)?;
        let pk: [u8; PUBLIC_KEY_LEN] = pk.try_into().map_err(|_| SecretsError::Corrupt)?;
        let ts: [u8; 8] = ts.try_into().map_err(|_| SecretsError::Corrupt)?;
        let peer = if flags & FLAG_PEER != 0 {
            Some(PinnedPeer {
                public_key: PublicKey::from_bytes(pk),
                paired_at_unix: u64::from_be_bytes(ts),
            })
        } else {
            if pk != [0u8; PUBLIC_KEY_LEN] || ts != [0u8; 8] {
                return Err(SecretsError::Corrupt);
            }
            None
        };
        Ok(Self {
            identity_seed,
            peer,
        })
    }
}

/// Sır deposu: tek kayıt yükle/kaydet/sil.
///
/// Uygulamalar: [`crate::memory::MemoryStore`] (bellek içi sahte, testler) ve
/// `crate::dpapi::DpapiStore` (Windows, DPAPI CurrentUser). Ağ, log ve telemetri yok.
pub trait SecretStore: Send + Sync {
    /// Kaydı yükler; hiç kayıt yoksa `Ok(None)`. Kurcalanmış/başka kullanıcıya ait blob
    /// [`SecretsError::Corrupt`] döner (sessizce yeni kimlik üretilmez).
    fn load(&self) -> Result<Option<SecretRecord>, SecretsError>;

    /// Kaydı (bütünüyle) yazar; varsa öncekinin yerini alır.
    fn save(&self, record: &SecretRecord) -> Result<(), SecretsError>;

    /// Kaydı siler. Kayıt yoksa da `Ok`.
    fn erase(&self) -> Result<(), SecretsError>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn seed(b: u8) -> IdentitySeed {
        IdentitySeed::new([b; IDENTITY_SEED_LEN])
    }

    #[test]
    fn encode_decode_roundtrip_with_and_without_peer() {
        let mut rec = SecretRecord::new(seed(7));
        let enc = rec.encode();
        assert_eq!(enc.len(), RECORD_LEN);
        assert_eq!(RECORD_LEN, 78);
        let back = SecretRecord::decode(&enc[..]).unwrap();
        assert_eq!(back.identity_seed().expose(), &[7u8; 32]);
        assert!(back.peer().is_none());

        rec.pin_peer(
            PublicKey::from_bytes([9; 32]),
            1_700_000_000,
            PinPolicy::OnlyIfEmpty,
        )
        .unwrap();
        let back = SecretRecord::decode(&rec.encode()[..]).unwrap();
        let p = back.peer().unwrap();
        assert_eq!(p.public_key.as_bytes(), &[9u8; 32]);
        assert_eq!(p.paired_at_unix, 1_700_000_000);
    }

    #[test]
    fn decode_rejects_bad_input() {
        let rec = SecretRecord::new(seed(1));
        let good = rec.encode();
        assert_eq!(
            SecretRecord::decode(&good[..RECORD_LEN - 1]).unwrap_err(),
            SecretsError::Corrupt
        );
        let mut long = good.to_vec();
        long.push(0);
        assert_eq!(
            SecretRecord::decode(&long).unwrap_err(),
            SecretsError::Corrupt
        );
        let mut bad = *good;
        bad[0] ^= 1;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        let mut bad = *good;
        bad[4] = 2;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::UnsupportedVersion(2)
        );
        let mut bad = *good;
        bad[5] = 0x80;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        // Eş bayrağı yokken anahtar alanı dolu: tutarsız → ret.
        let mut bad = *good;
        bad[40] = 1;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        assert_eq!(
            SecretRecord::decode(&[]).unwrap_err(),
            SecretsError::Corrupt
        );
    }

    #[test]
    fn at_most_one_peer_and_replace_needs_confirmation() {
        let mut rec = SecretRecord::new(seed(1));
        let a = PublicKey::from_bytes([1; 32]);
        let b = PublicKey::from_bytes([2; 32]);
        rec.pin_peer(a, 1, PinPolicy::OnlyIfEmpty).unwrap();
        // Aynı anahtarı yeniden sabitlemek serbest (zaman güncellenir).
        rec.pin_peer(a, 2, PinPolicy::OnlyIfEmpty).unwrap();
        assert_eq!(
            rec.pin_peer(b, 3, PinPolicy::OnlyIfEmpty).unwrap_err(),
            SecretsError::PeerAlreadyPinned
        );
        assert_eq!(rec.peer().unwrap().public_key.as_bytes(), a.as_bytes());
        rec.pin_peer(b, 4, PinPolicy::ReplaceConfirmed).unwrap();
        assert_eq!(rec.peer().unwrap().public_key.as_bytes(), b.as_bytes());
    }

    #[test]
    fn forget_and_renew() {
        let mut rec = SecretRecord::new(seed(1));
        assert!(!rec.forget_peer());
        rec.pin_peer(PublicKey::from_bytes([3; 32]), 5, PinPolicy::OnlyIfEmpty)
            .unwrap();
        assert!(rec.forget_peer());
        assert!(rec.peer().is_none());
        rec.pin_peer(PublicKey::from_bytes([3; 32]), 5, PinPolicy::OnlyIfEmpty)
            .unwrap();
        rec.renew_identity(seed(2));
        assert_eq!(rec.identity_seed().expose(), &[2u8; 32]);
        assert!(rec.peer().is_none(), "kimlik yenileme eşleşmeyi siler");
    }

    #[test]
    fn debug_never_prints_secrets() {
        let mut rec = SecretRecord::new(seed(0xAB));
        rec.pin_peer(
            PublicKey::from_bytes([0xCD; 32]),
            42,
            PinPolicy::OnlyIfEmpty,
        )
        .unwrap();
        let s = format!("{rec:?} {rec:#?}");
        assert!(
            !s.contains("171") && !s.to_lowercase().contains("ab, "),
            "{s}"
        );
        assert!(
            !s.contains("205") && !s.to_lowercase().contains("cd"),
            "{s}"
        );
    }
}
