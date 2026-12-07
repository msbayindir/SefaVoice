//! HMAC-SHA256 + TLS exporter Auth. Sahibi: T004.
//!
//! Standart yapı taşları (özel kripto değil): TLS 1.3 exporter (RFC 8446 §7.5) kanal
//! bağlaması + HMAC-SHA256 (RFC 2104). Bayt düzeyinde tarif:
//!
//! ```text
//! K   = TLS-Exporter(label = "EXPORTER-SefaVoice-pair-v1", context = session_id (16 B), L = 32)
//! msg = PROTOCOL_MAJOR (1 B, = 0x01)
//!     ‖ "host"   (4 B ASCII)   ‖ host_pk   (32 B, Ed25519, TLS'ten)
//!     ‖ "joiner" (6 B ASCII)   ‖ joiner_pk (32 B, Ed25519, TLS'ten)
//!     ‖ session_id (16 B)      ‖ K (32 B)
//!     = 123 B, tüm alanlar sabit uzunluklu
//! tag = HMAC-SHA256(key = invite_secret (16 B), msg)   (32 B)
//! ```
//!
//! - Auth'u **davet rolündeki katılımcı** gönderir; host `ring::hmac::verify` ile sabit-zamanlı
//!   doğrular. İki açık anahtar da **yalnızca TLS oturumundan** alınır, asla mesajdan.
//! - `K` her TLS oturumunda farklıdır → başka bağlantıda tekrar oynatılan etiket geçmez.
//! - Bağlantı başına tek deneme; hata bağlantıyı kapatır; 5 hata daveti yakar (`invite`).

use ring::hmac;
use sv_core::net::{
    AUTH_TAG_LEN, EXPORTER_KEY_LEN, EXPORTER_LABEL_PAIR, INVITE_SECRET_LEN, PROTOCOL_MAJOR,
    PUBLIC_KEY_LEN, SESSION_ID_LEN,
};
use sv_core::redact::{AuthTag, PublicKey, SecretBytes, SessionId};
use zeroize::Zeroizing;

use crate::error::NetError;

/// Auth mesajının uzunluğu (B).
pub const AUTH_MESSAGE_LEN: usize =
    1 + 4 + PUBLIC_KEY_LEN + 6 + PUBLIC_KEY_LEN + SESSION_ID_LEN + EXPORTER_KEY_LEN;

/// Exporter'dan türetilen Auth anahtarı `K` (sır; düşerken sıfırlanır).
pub type PairKey = SecretBytes<EXPORTER_KEY_LEN>;

/// Davet sırrı.
pub type InviteSecret = SecretBytes<INVITE_SECRET_LEN>;

/// Bağlantıdan `K`'yı türetir (TLS exporter).
pub fn pair_key(conn: &quinn::Connection, session_id: &SessionId) -> Result<PairKey, NetError> {
    let mut k = Zeroizing::new([0u8; EXPORTER_KEY_LEN]);
    conn.export_keying_material(&mut k[..], EXPORTER_LABEL_PAIR, session_id.as_bytes())
        .map_err(|_| NetError::Crypto)?;
    Ok(PairKey::new(*k))
}

/// Auth mesajını (123 B) kurar. Dönen tampon `K` içerdiği için düşerken sıfırlanır.
pub fn auth_message(
    host_pk: &PublicKey,
    joiner_pk: &PublicKey,
    session_id: &SessionId,
    k: &PairKey,
) -> Zeroizing<[u8; AUTH_MESSAGE_LEN]> {
    let mut m = Zeroizing::new([0u8; AUTH_MESSAGE_LEN]);
    let parts: [&[u8]; 7] = [
        &[PROTOCOL_MAJOR],
        b"host",
        host_pk.as_bytes(),
        b"joiner",
        joiner_pk.as_bytes(),
        session_id.as_bytes(),
        k.expose(),
    ];
    let mut rest: &mut [u8] = &mut m[..];
    for p in parts {
        let (head, tail) = rest.split_at_mut(p.len());
        head.copy_from_slice(p);
        rest = tail;
    }
    m
}

/// Katılımcı: Auth etiketini hesaplar.
pub fn compute_tag(
    secret: &InviteSecret,
    host_pk: &PublicKey,
    joiner_pk: &PublicKey,
    session_id: &SessionId,
    k: &PairKey,
) -> AuthTag {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose());
    let msg = auth_message(host_pk, joiner_pk, session_id, k);
    let tag = hmac::sign(&key, &msg[..]);
    let mut out = [0u8; AUTH_TAG_LEN];
    out.copy_from_slice(tag.as_ref());
    AuthTag::from_bytes(out)
}

/// Host: etiketi sabit-zamanlı doğrular (`ring::hmac::verify`).
pub fn verify_tag(
    secret: &InviteSecret,
    host_pk: &PublicKey,
    joiner_pk: &PublicKey,
    session_id: &SessionId,
    k: &PairKey,
    tag: &AuthTag,
) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose());
    let msg = auth_message(host_pk, joiner_pk, session_id, k);
    hmac::verify(&key, &msg[..], tag.as_bytes()).is_ok()
}

/// Test vektörleri (SECURITY.md ekine teslim). `cargo test` ile ring'e karşı, ayrıca
/// bağımsız bir HMAC uygulamasıyla (Python `hmac`, rapor) doğrulandı.
pub mod vectors {
    /// Bir test vektörü: girdiler ve beklenen etiket (onaltılık).
    #[derive(Debug, Clone, Copy)]
    pub struct AuthVector {
        /// Davet sırrı (16 B).
        pub secret: &'static str,
        /// Host açık anahtarı (32 B).
        pub host_pk: &'static str,
        /// Katılımcı açık anahtarı (32 B).
        pub joiner_pk: &'static str,
        /// Oturum kimliği (16 B).
        pub session_id: &'static str,
        /// Exporter çıktısı K (32 B).
        pub k: &'static str,
        /// Beklenen HMAC-SHA256 etiketi (32 B).
        pub tag: &'static str,
    }

    /// Üç vektör: artan baytlar, sabit desenler, RFC 8032 anahtarları.
    pub const AUTH_VECTORS: [AuthVector; 3] = [
        AuthVector {
            secret: "000102030405060708090a0b0c0d0e0f",
            host_pk: "101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f",
            joiner_pk: "303132333435363738393a3b3c3d3e3f404142434445464748494a4b4c4d4e4f",
            session_id: "505152535455565758595a5b5c5d5e5f",
            k: "606162636465666768696a6b6c6d6e6f707172737475767778797a7b7c7d7e7f",
            tag: "29eeda97e2d64f169addeaede579a28295c24627a6d4215e2bb1221660194a4e",
        },
        AuthVector {
            secret: "ffffffffffffffffffffffffffffffff",
            host_pk: "0000000000000000000000000000000000000000000000000000000000000000",
            joiner_pk: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            session_id: "a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5",
            k: "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a",
            tag: "c177367335b823d3d948db184605f8a2f0c8af8436df2f8a4c9cc36210df09db",
        },
        AuthVector {
            secret: "8f1c3b2a6d5e4f70918273645546b7c8",
            host_pk: "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            joiner_pk: "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            session_id: "0123456789abcdeffedcba9876543210",
            k: "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00",
            tag: "2948243ad3f1e1b99e66c3d2ccf5c92d2df736be71132daa31342d639b4064ca",
        },
    ];
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::vectors::AUTH_VECTORS;
    use super::*;

    fn hex<const N: usize>(s: &str) -> [u8; N] {
        assert_eq!(s.len(), N * 2, "{s}");
        let mut out = [0u8; N];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }

    fn to_hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn message_layout() {
        let host = PublicKey::from_bytes([0x11; 32]);
        let joiner = PublicKey::from_bytes([0x22; 32]);
        let sid = SessionId::from_bytes([0x33; 16]);
        let k = PairKey::new([0x44; 32]);
        let m = auth_message(&host, &joiner, &sid, &k);
        assert_eq!(AUTH_MESSAGE_LEN, 123);
        assert_eq!(m[0], 1);
        assert_eq!(&m[1..5], b"host");
        assert_eq!(&m[5..37], &[0x11; 32]);
        assert_eq!(&m[37..43], b"joiner");
        assert_eq!(&m[43..75], &[0x22; 32]);
        assert_eq!(&m[75..91], &[0x33; 16]);
        assert_eq!(&m[91..123], &[0x44; 32]);
    }

    #[test]
    fn vectors_match() {
        for (i, v) in AUTH_VECTORS.iter().enumerate() {
            let secret = InviteSecret::new(hex::<16>(v.secret));
            let host = PublicKey::from_bytes(hex::<32>(v.host_pk));
            let joiner = PublicKey::from_bytes(hex::<32>(v.joiner_pk));
            let sid = SessionId::from_bytes(hex::<16>(v.session_id));
            let k = PairKey::new(hex::<32>(v.k));
            let tag = compute_tag(&secret, &host, &joiner, &sid, &k);
            let got = to_hex(tag.as_bytes());
            println!(
                "vector {i}: msg={} tag={got}",
                to_hex(&auth_message(&host, &joiner, &sid, &k)[..])
            );
            if !v.tag.is_empty() {
                assert_eq!(got, v.tag, "vector {i}");
            }
            assert!(verify_tag(&secret, &host, &joiner, &sid, &k, &tag));
        }
        assert!(
            AUTH_VECTORS.iter().all(|v| !v.tag.is_empty()),
            "vektör etiketleri doldurulmalı"
        );
    }

    #[test]
    fn any_field_change_breaks_tag() {
        let secret = InviteSecret::new([1; 16]);
        let host = PublicKey::from_bytes([2; 32]);
        let joiner = PublicKey::from_bytes([3; 32]);
        let sid = SessionId::from_bytes([4; 16]);
        let k = PairKey::new([5; 32]);
        let tag = compute_tag(&secret, &host, &joiner, &sid, &k);
        assert!(verify_tag(&secret, &host, &joiner, &sid, &k, &tag));
        assert!(!verify_tag(
            &InviteSecret::new([9; 16]),
            &host,
            &joiner,
            &sid,
            &k,
            &tag
        ));
        assert!(
            !verify_tag(&secret, &joiner, &host, &sid, &k, &tag),
            "roller değişmez"
        );
        assert!(!verify_tag(
            &secret,
            &host,
            &PublicKey::from_bytes([7; 32]),
            &sid,
            &k,
            &tag
        ));
        assert!(!verify_tag(
            &secret,
            &host,
            &joiner,
            &SessionId::from_bytes([8; 16]),
            &k,
            &tag
        ));
        assert!(!verify_tag(
            &secret,
            &host,
            &joiner,
            &sid,
            &PairKey::new([6; 32]),
            &tag
        ));
        let mut bad = *tag.as_bytes();
        bad[31] ^= 1;
        assert!(!verify_tag(
            &secret,
            &host,
            &joiner,
            &sid,
            &k,
            &AuthTag::from_bytes(bad)
        ));
    }
}
