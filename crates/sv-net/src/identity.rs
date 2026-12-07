//! Ed25519 kimlik ve RFC 7250 ham açık anahtar. Sahibi: T004.
//!
//! Kimlik, 32 B Ed25519 tohumundan (RFC 8032 gizli anahtar) türetilir; tohum `sv-secrets`
//! deposunda tutulur. TLS'te X.509 yerine **RFC 7250 ham açık anahtar** sunulur
//! (ADR-001 Ek A): telde yalnızca 44 B'lık Ed25519 `SubjectPublicKeyInfo` gider.
//! İmzalama rustls'in ring tabanlı anahtarına devredilir; kendi kriptomuz yok.

use std::sync::Arc;

use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::sign::SigningKey;
use sv_core::net::PUBLIC_KEY_LEN;
use sv_core::redact::{PublicKey, SecretBytes};
use zeroize::Zeroizing;

use crate::error::NetError;

/// Ed25519 tohum uzunluğu (B).
pub const SEED_LEN: usize = 32;

/// RFC 8410 Ed25519 `SubjectPublicKeyInfo` öneki (12 B); ardından 32 B anahtar gelir.
pub const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Ed25519 SPKI DER uzunluğu (B).
pub const ED25519_SPKI_LEN: usize = ED25519_SPKI_PREFIX.len() + PUBLIC_KEY_LEN;

/// RFC 8410 PKCS#8 v1 Ed25519 öneki (16 B); ardından 32 B tohum gelir.
const ED25519_PKCS8_V1_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];
const PKCS8_LEN: usize = ED25519_PKCS8_V1_PREFIX.len() + SEED_LEN;

/// Açık anahtar için Ed25519 SPKI DER (44 B).
pub fn spki_for(public_key: &PublicKey) -> [u8; ED25519_SPKI_LEN] {
    let mut out = [0u8; ED25519_SPKI_LEN];
    let (head, tail) = out.split_at_mut(ED25519_SPKI_PREFIX.len());
    head.copy_from_slice(&ED25519_SPKI_PREFIX);
    tail.copy_from_slice(public_key.as_bytes());
    out
}

/// SPKI DER'i ayrıştırır: yalnızca tam 44 B, RFC 8410 Ed25519 öneki. Başka algoritma
/// (RSA, ECDSA…) ya da biçim `None`.
pub fn parse_ed25519_spki(spki: &[u8]) -> Option<PublicKey> {
    let raw: &[u8; ED25519_SPKI_LEN] = spki.try_into().ok()?;
    let (prefix, key) = raw.split_at(ED25519_SPKI_PREFIX.len());
    if prefix != ED25519_SPKI_PREFIX {
        return None;
    }
    let key: [u8; PUBLIC_KEY_LEN] = key.try_into().ok()?;
    Some(PublicKey::from_bytes(key))
}

/// Yerel kimlik: Ed25519 tohumu + açık anahtar. `Debug` içerik basmaz; tohum düşerken sıfırlanır.
pub struct Identity {
    seed: SecretBytes<SEED_LEN>,
    public_key: PublicKey,
}

impl core::fmt::Debug for Identity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Identity([REDACTED])")
    }
}

impl Identity {
    /// İşletim sisteminin CSPRNG'sinden yeni kimlik.
    pub fn generate() -> Result<Self, NetError> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        SystemRandom::new()
            .fill(&mut seed[..])
            .map_err(|_| NetError::Crypto)?;
        Self::from_seed(SecretBytes::new(*seed))
    }

    /// Depodaki tohumdan kimlik.
    pub fn from_seed(seed: SecretBytes<SEED_LEN>) -> Result<Self, NetError> {
        let pair =
            Ed25519KeyPair::from_seed_unchecked(seed.expose()).map_err(|_| NetError::Crypto)?;
        let pk: [u8; PUBLIC_KEY_LEN] = pair
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| NetError::Crypto)?;
        Ok(Self {
            seed,
            public_key: PublicKey::from_bytes(pk),
        })
    }

    /// Tohum (yalnızca depoya yazmak için).
    pub fn seed(&self) -> &SecretBytes<SEED_LEN> {
        &self.seed
    }

    /// Açık anahtar.
    pub fn public_key(&self) -> PublicKey {
        self.public_key
    }

    /// Ham açık anahtar sertifikası olarak sunulan SPKI DER.
    pub fn spki(&self) -> [u8; ED25519_SPKI_LEN] {
        spki_for(&self.public_key)
    }

    /// rustls imzalama anahtarı (ring, Ed25519). Geçici PKCS#8 tamponu sıfırlanır.
    pub fn signing_key(&self) -> Result<Arc<dyn SigningKey>, NetError> {
        let mut pkcs8 = Zeroizing::new([0u8; PKCS8_LEN]);
        let (head, tail) = pkcs8.split_at_mut(ED25519_PKCS8_V1_PREFIX.len());
        head.copy_from_slice(&ED25519_PKCS8_V1_PREFIX);
        tail.copy_from_slice(self.seed.expose());
        rustls::crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(&pkcs8[..]))
            .map_err(|_| NetError::Crypto)
    }
}

/// Kullanıcıya gösterilen parmak izi: SHA-256(açık anahtar) ilk 8 baytı, 4'lü onaltılık
/// gruplar. Sır değildir ama yine de loglanmaz (yalnızca UI).
pub fn fingerprint(public_key: &PublicKey) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, public_key.as_bytes());
    let mut out = String::with_capacity(19);
    for (i, b) in digest.as_ref().iter().take(8).enumerate() {
        if i > 0 && i % 2 == 0 {
            out.push('-');
        }
        out.push_str(&format!("{b:02X}"));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn rfc8032_test_vector_1() {
        // RFC 8032 §7.1 TEST 1.
        let seed: [u8; 32] =
            hex32("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
        let id = Identity::from_seed(SecretBytes::new(seed)).unwrap();
        assert_eq!(
            id.public_key().as_bytes(),
            &hex32("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
        );
        let spki = id.spki();
        assert_eq!(spki.len(), 44);
        assert_eq!(
            parse_ed25519_spki(&spki).unwrap().as_bytes(),
            id.public_key().as_bytes()
        );
        let sk = id.signing_key().unwrap();
        assert_eq!(sk.algorithm(), rustls::SignatureAlgorithm::ED25519);
    }

    #[test]
    fn spki_parser_rejects_other_shapes() {
        let id = Identity::generate().unwrap();
        let spki = id.spki();
        assert!(parse_ed25519_spki(&spki[..43]).is_none());
        let mut long = spki.to_vec();
        long.push(0);
        assert!(parse_ed25519_spki(&long).is_none());
        let mut bad = spki;
        bad[8] = 0x71; // Ed448 OID
        assert!(parse_ed25519_spki(&bad).is_none());
        assert!(parse_ed25519_spki(&[]).is_none());
    }

    #[test]
    fn generate_is_random_and_debug_redacted() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        assert_ne!(a.public_key().as_bytes(), b.public_key().as_bytes());
        assert_eq!(format!("{a:?}"), "Identity([REDACTED])");
        let fp = fingerprint(&a.public_key());
        assert_eq!(fp.len(), 19);
    }

    pub(crate) fn hex32(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }
}
