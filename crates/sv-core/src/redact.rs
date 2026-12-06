//! Redakte eden newtype'lar (ADR-010, SECURITY §3 #18).
//!
//! Anahtar, davet, sır ve IP adresi **hiçbir log düzeyinde** yazılmaz. Bu modüldeki
//! tiplerin `Debug` (ve varsa `Display`) uygulamaları içerik basmaz; içeriğe yalnızca
//! adı açıkça `expose`/`as_bytes` olan erişimcilerle ulaşılır. Sır tipleri `Drop`'ta
//! sıfırlanır (`zeroize`), `Clone` ve `PartialEq` uygulamaz (sabit-zamanlı olmayan
//! karşılaştırma ve denetimsiz kopya yapılmasın diye).
//!
//! ```
//! use sv_core::redact::{PeerAddr, SecretBytes};
//!
//! let secret = SecretBytes::new([0x41u8; 16]);
//! let addr = PeerAddr::new("192.0.2.10:4433".parse().unwrap());
//! let logged = format!("{secret:?} {addr:?} {addr}");
//! assert!(!logged.contains("65")); // 0x41 = 65
//! assert!(!logged.contains("192.0.2.10"));
//! assert_eq!(addr.expose().port(), 4433);
//! ```

use core::cmp::Ordering;
use core::fmt;
use std::net::SocketAddr;

use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::net::{
    AUTH_TAG_LEN, LEG_ID_LEN, PUBLIC_KEY_LEN, SAS_MIN_WORDS, SAS_WORDLIST_LEN, SESSION_ID_LEN,
};

/// Redakte edilmiş alanların yerine yazılan sabit metin.
pub const REDACTED: &str = "[REDACTED]";

/// Sabit uzunluklu sır bayt dizisi (ör. davet sırrı, exporter çıktısı).
///
/// `Drop`'ta sıfırlanır; `Debug` içerik basmaz; `Display`, `Clone`, `PartialEq` yoktur.
/// Karşılaştırma `sv-net`'te sabit-zamanlı yapılır.
pub struct SecretBytes<const N: usize>([u8; N]);

impl<const N: usize> SecretBytes<N> {
    /// Sırrın bayt uzunluğu.
    pub const LEN: usize = N;

    /// Verilen baytları sahiplenir.
    pub const fn new(bytes: [u8; N]) -> Self {
        Self(bytes)
    }

    /// Dilimden kopyalar; uzunluk `N` değilse `None`.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let mut out = [0u8; N];
        if bytes.len() != N {
            return None;
        }
        out.copy_from_slice(bytes);
        Some(Self(out))
    }

    /// Sır içeriğine açık erişim. Dönen referans loglanmamalıdır.
    pub const fn expose(&self) -> &[u8; N] {
        &self.0
    }
}

impl<const N: usize> Drop for SecretBytes<N> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<const N: usize> ZeroizeOnDrop for SecretBytes<N> {}

impl<const N: usize> fmt::Debug for SecretBytes<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBytes([REDACTED])")
    }
}

/// Sır metin (ör. kullanıcının yapıştırdığı davet ya da yanıt kodu).
///
/// `Drop`'ta sıfırlanır; `Debug` içerik basmaz; `Display`, `Clone`, `PartialEq` yoktur.
pub struct SecretString(String);

impl SecretString {
    /// Verilen metni sahiplenir.
    pub const fn new(text: String) -> Self {
        Self(text)
    }

    /// Sır içeriğine açık erişim. Dönen referans loglanmamalıdır.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Bayt uzunluğu (içerik değil; boyut denetimi için).
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Metin boş mu.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for SecretString {}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString([REDACTED])")
    }
}

/// Genel amaçlı redakte sarmalayıcı: sır olmayan ama kişisel/tanımlayıcı veri
/// (ör. ses cihazı adı) için. Sıfırlama yapmaz; yalnızca `Debug`/`Display` içerik basmaz.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    /// Değeri sarmalar.
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// İçeriğe açık erişim. Dönen referans loglanmamalıdır.
    pub const fn expose(&self) -> &T {
        &self.0
    }

    /// Sarmalayıcıyı açar.
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Eşin ya da yerel aday adresi. `Debug`/`Display` yalnızca adres ailesini yazar,
/// IP ve portu asla yazmaz.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PeerAddr(SocketAddr);

impl PeerAddr {
    /// Adresi sarmalar.
    pub const fn new(addr: SocketAddr) -> Self {
        Self(addr)
    }

    /// Adrese açık erişim (soket çağrıları için). Dönen değer loglanmamalıdır.
    pub const fn expose(&self) -> SocketAddr {
        self.0
    }

    /// IPv6 adresi mi.
    pub const fn is_ipv6(&self) -> bool {
        self.0.is_ipv6()
    }
}

impl From<SocketAddr> for PeerAddr {
    fn from(addr: SocketAddr) -> Self {
        Self(addr)
    }
}

impl fmt::Debug for PeerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_ipv6() {
            f.write_str("PeerAddr(v6, [REDACTED])")
        } else {
            f.write_str("PeerAddr(v4, [REDACTED])")
        }
    }
}

impl fmt::Display for PeerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[IP REDACTED]")
    }
}

/// Ed25519 açık anahtarı (32 B).
///
/// Sır değildir ama tanımlayıcıdır: `Debug` içerik basmaz. `PartialEq` bilerek yoktur;
/// sabitlenmiş anahtar karşılaştırması `sv-net`'te sabit-zamanlı yapılır (ARCHITECTURE §4).
/// Çapraz bağlantı kuralının "sözlük sırasında küçük anahtar" karşılaştırması için
/// [`PublicKey::cmp_lexicographic`] kullanılır (ADR-002).
#[derive(Clone, Copy)]
pub struct PublicKey([u8; PUBLIC_KEY_LEN]);

impl PublicKey {
    /// Baytlardan oluşturur.
    pub const fn from_bytes(bytes: [u8; PUBLIC_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// Ham baytlar.
    pub const fn as_bytes(&self) -> &[u8; PUBLIC_KEY_LEN] {
        &self.0
    }

    /// Sözlük sırası karşılaştırması (ADR-002 çapraz bağlantı kuralı). Sabit-zamanlı değildir;
    /// yetkilendirme kararı için kullanılmaz.
    pub fn cmp_lexicographic(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PublicKey([REDACTED])")
    }
}

/// 16 B oturum kimliği (davette ve Auth MAC girdisinde).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId([u8; SESSION_ID_LEN]);

impl SessionId {
    /// Baytlardan oluşturur.
    pub const fn from_bytes(bytes: [u8; SESSION_ID_LEN]) -> Self {
        Self(bytes)
    }

    /// Ham baytlar.
    pub const fn as_bytes(&self) -> &[u8; SESSION_ID_LEN] {
        &self.0
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionId([REDACTED])")
    }
}

/// Bağlantı (bacak) kimliği: `exporter("EXPORTER-SefaVoice-leg-v1")` çıktısının ilk
/// [`LEG_ID_LEN`] baytı (ADR-002 Ek A). İki taraf aynı değeri hesaplar; `Ord` sözlük
/// sırasıdır ve "en küçük bağlantı kimliği" seçiminde kullanılır.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LegId([u8; LEG_ID_LEN]);

impl LegId {
    /// Baytlardan oluşturur.
    pub const fn from_bytes(bytes: [u8; LEG_ID_LEN]) -> Self {
        Self(bytes)
    }

    /// Ham baytlar.
    pub const fn as_bytes(&self) -> &[u8; LEG_ID_LEN] {
        &self.0
    }
}

impl fmt::Debug for LegId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LegId([REDACTED])")
    }
}

/// `Auth` mesajındaki HMAC-SHA256 etiketi (32 B). Doğrulama `sv-net`'te sabit-zamanlıdır.
#[derive(Clone, Copy)]
pub struct AuthTag([u8; AUTH_TAG_LEN]);

impl AuthTag {
    /// Baytlardan oluşturur.
    pub const fn from_bytes(bytes: [u8; AUTH_TAG_LEN]) -> Self {
        Self(bytes)
    }

    /// Ham baytlar.
    pub const fn as_bytes(&self) -> &[u8; AUTH_TAG_LEN] {
        &self.0
    }
}

impl fmt::Debug for AuthTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthTag([REDACTED])")
    }
}

/// SAS kelimeleri: `EXPORTER-SefaVoice-sas-v1` çıktısından türetilen, 2048 kelimelik
/// listedeki sıra numaraları (ARCHITECTURE §4 "Eşleşme"). Kelime sayısı sabittir
/// ([`SasWords::COUNT`] = [`SAS_MIN_WORDS`]); her indeks `< SAS_WORDLIST_LEN`.
///
/// Kullanıcıya **gösterilir** ama hiçbir düzeyde **loglanmaz**: `Debug` içerik basmaz,
/// `Display` yoktur. İndekslere yalnızca [`SasWords::expose`] ile (UI'da kelimeye
/// çevirmek için) ulaşılır. `Copy`'dir ki [`crate::engine::EngineEvent`] `Copy` kalsın;
/// kalıcı saklanmaz, onay ya da kapanışla anlamını yitirir. Eşitlik karşılaştırması
/// yalnızca testler ve UI içindir; güvenlik kararı kullanıcının gözle karşılaştırmasıdır.
///
/// ```
/// use sv_core::redact::SasWords;
///
/// let sas = SasWords::new([7, 2047, 0, 1234]).unwrap();
/// assert_eq!(sas.expose(), &[7, 2047, 0, 1234]);
/// assert!(!format!("{sas:?}").contains("1234"));
/// assert!(SasWords::new([0, 0, 0, 2048]).is_none()); // liste dışı indeks
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SasWords([u16; SAS_MIN_WORDS]);

impl SasWords {
    /// Kelime sayısı.
    pub const COUNT: usize = SAS_MIN_WORDS;

    /// İndekslerden oluşturur; herhangi biri `>= SAS_WORDLIST_LEN` ise `None`.
    pub fn new(indices: [u16; SAS_MIN_WORDS]) -> Option<Self> {
        if indices.iter().all(|i| usize::from(*i) < SAS_WORDLIST_LEN) {
            Some(Self(indices))
        } else {
            None
        }
    }

    /// Kelime indeksleri (gösterim sırasıyla). Dönen değer loglanmamalıdır.
    pub const fn expose(&self) -> &[u16; SAS_MIN_WORDS] {
        &self.0
    }
}

impl fmt::Debug for SasWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SasWords([REDACTED])")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn secret_bytes_debug_has_no_content() {
        let s = SecretBytes::new([0xABu8; 16]);
        let dbg = format!("{s:?} {s:#?}");
        assert!(!dbg.contains("171"), "{dbg}");
        assert!(!dbg.to_lowercase().contains("ab"), "{dbg}");
        assert!(dbg.contains("REDACTED"));
        assert_eq!(s.expose(), &[0xABu8; 16]);
    }

    #[test]
    fn secret_bytes_from_slice_checks_length() {
        assert!(SecretBytes::<16>::from_slice(&[1u8; 15]).is_none());
        assert!(SecretBytes::<16>::from_slice(&[1u8; 17]).is_none());
        let s = SecretBytes::<16>::from_slice(&[7u8; 16]).unwrap();
        assert_eq!(s.expose(), &[7u8; 16]);
        assert_eq!(SecretBytes::<16>::LEN, 16);
    }

    #[test]
    fn secret_string_debug_has_no_content() {
        let canary = "sv1-INVITE-CANARY-7f3a9";
        let s = SecretString::new(canary.to_owned());
        let dbg = format!("{s:?} {s:#?}");
        assert!(!dbg.contains("CANARY"), "{dbg}");
        assert!(!dbg.contains("7f3a9"), "{dbg}");
        assert_eq!(s.expose(), canary);
        assert_eq!(s.len(), canary.len());
        assert!(!s.is_empty());
    }

    #[test]
    fn peer_addr_never_prints_ip_or_port() {
        for text in ["203.0.113.77:51820", "[2001:db8::1234]:51820"] {
            let addr = PeerAddr::new(text.parse().unwrap());
            let out = format!("{addr:?} {addr:#?} {addr}");
            assert!(!out.contains("203"), "{out}");
            assert!(!out.contains("113"), "{out}");
            assert!(!out.contains("2001"), "{out}");
            assert!(!out.contains("db8"), "{out}");
            assert!(!out.contains("51820"), "{out}");
            assert_eq!(addr.expose().port(), 51820);
        }
    }

    #[test]
    fn identifiers_are_redacted() {
        let pk = PublicKey::from_bytes([0x5Au8; PUBLIC_KEY_LEN]);
        let sid = SessionId::from_bytes([0x5Au8; SESSION_ID_LEN]);
        let leg = LegId::from_bytes([0x5Au8; LEG_ID_LEN]);
        let tag = AuthTag::from_bytes([0x5Au8; AUTH_TAG_LEN]);
        let name = Redacted::new(String::from("Mikrofon (Realtek Audio) 5A"));
        let out = format!("{pk:?} {sid:?} {leg:?} {tag:?} {name:?} {name}");
        assert!(!out.contains("90"), "{out}"); // 0x5A = 90
        assert!(!out.to_lowercase().contains("5a"), "{out}");
        assert!(!out.contains("Realtek"), "{out}");
    }

    #[test]
    fn public_key_lexicographic_order() {
        let mut a = [0u8; PUBLIC_KEY_LEN];
        let mut b = [0u8; PUBLIC_KEY_LEN];
        a[0] = 1;
        b[0] = 2;
        let ka = PublicKey::from_bytes(a);
        let kb = PublicKey::from_bytes(b);
        assert_eq!(ka.cmp_lexicographic(&kb), Ordering::Less);
        assert_eq!(kb.cmp_lexicographic(&ka), Ordering::Greater);
        assert_eq!(ka.cmp_lexicographic(&ka), Ordering::Equal);
    }
}
