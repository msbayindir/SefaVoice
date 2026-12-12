//! Keşif: mDNS örnek adı (T004), yerel aday toplama ve isteğe bağlı STUN (T010; alt modüller
//! [`candidates`], [`stun`]). STUN **varsayılan kapalıdır**; yalnız açık kullanıcı eylemiyle
//! ve QUIC ile aynı UDP soketinden sorgulanır ([`crate::transport::SvEndpoint::stun_query`]).
//!
//! **T004 kapsamında yalnızca örnek adı türetmesi uygulanmıştır** (ADR-002 "mDNS gizliliği"):
//!
//! ```text
//! label = "sv-" ‖ base32_lower_nopad( HMAC-SHA256(key = davet_sırrı, msg = "mdns") )[0..16]
//! ```
//! 16 base32 karakter = 80 bit; yalnızca davet sırrını bilen (davet sahibi ve katılımcı) adı
//! tanır. Ad makine/kullanıcı adı ya da anahtar içermez. Yayın/sorgu soketi (çok noktaya yayın
//! 224.0.0.251:5353) **uygulanmadı**: workspace'te mDNS bağımlılığı yok ve testler yalnızca
//! loopback kullanabildiği için çok noktaya yayın sınanamaz → rapor "Sapmalar".

use ring::hmac;

pub mod candidates;
pub mod stun;

use crate::auth::InviteSecret;

/// Örnek adı öneki.
pub const MDNS_LABEL_PREFIX: &str = "sv-";
/// Önekten sonraki karakter sayısı.
pub const MDNS_LABEL_CHARS: usize = 16;
/// HMAC mesajı.
pub const MDNS_HMAC_MSG: &[u8] = b"mdns";

/// Davet sırrından mDNS örnek adı (DNS etiketi: küçük harf, ≤63 karakter).
pub fn instance_label(secret: &InviteSecret) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose());
    let tag = hmac::sign(&key, MDNS_HMAC_MSG);
    let enc = data_encoding::BASE32_NOPAD.encode(tag.as_ref());
    let mut out = String::with_capacity(MDNS_LABEL_PREFIX.len() + MDNS_LABEL_CHARS);
    out.push_str(MDNS_LABEL_PREFIX);
    out.extend(
        enc.chars()
            .take(MDNS_LABEL_CHARS)
            .map(|c| c.to_ascii_lowercase()),
    );
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn label_is_short_opaque_and_secret_bound() {
        let a = instance_label(&InviteSecret::new([1; 16]));
        let b = instance_label(&InviteSecret::new([2; 16]));
        assert_eq!(a.len(), 3 + 16);
        assert!(a.starts_with("sv-"));
        assert_ne!(a, b);
        assert!(
            a.chars()
                .all(|c| c == '-' || c.is_ascii_lowercase() || c.is_ascii_digit())
        );
        assert_eq!(a, instance_label(&InviteSecret::new([1; 16])));
        // Ad, makine/kullanıcı adı içermez (yalnızca HMAC çıktısı).
        let host = std::env::var("HOSTNAME").unwrap_or_default().to_lowercase();
        if host.len() >= 4 {
            assert!(!a.contains(&host));
        }
    }
}
