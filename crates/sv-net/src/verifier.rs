//! İstemci/sunucu rolü SPKI sabitleme doğrulayıcıları. Sahibi: T004.
//!
//! Sözleşme (ARCHITECTURE §4, ADR-001 Ek A):
//! - Sertifika RFC 7250 ham açık anahtardır (SPKI DER); ad ve geçerlilik tarihi yoktur.
//!   SPKI ayrıştırılır, **yalnızca Ed25519** kabul edilir, beklenen anahtarla
//!   [`subtle::ConstantTimeEq`] ile sabit-zamanlı karşılaştırılır.
//! - `verify_tls13_signature` **her zaman** rustls sağlayıcısına devredilir (sahiplik kanıtı);
//!   desteklenen şema yalnızca `ED25519`; `verify_tls12_signature` her zaman hata.
//! - İstemci rolü daima sabitlidir (beklenen host anahtarı davetten ya da eş kaydından gelir).
//! - Sunucu rolü: sabitlenmiş anahtar kabul; **bilinmeyen anahtar yalnızca etkin davet varken**
//!   TLS'i tamamlayabilir (ve sonra yalnızca `Auth` gönderebilir — `transport` modülü).
//!   Etkin davet yokken yabancı anahtar TLS düzeyinde reddedilir.
//! - İki yönlü davet (T010): host yanıt kodunu kabul edince davet yalnız yanıt kodundaki
//!   katılımcı anahtarını kabul eder; katılımcı davetle katılırken (yanıt kodu üretmişken)
//!   sunucu rolünde **yalnız davetteki host anahtarını** kabul eder ([`PeerClass::InviteHost`]).
//!   Böylece iki yönlü akışta iki rol de beklenen anahtarı TLS düzeyinde sabitler.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, SignatureScheme};
use subtle::ConstantTimeEq;
use sv_core::redact::PublicKey;

use crate::identity::parse_ed25519_spki;
use crate::invite::{HostInvite, InviteCode};
use crate::tls::ED25519_ONLY;

/// Sunucu tarafı (dinleyen) güven durumu: motor/oturum katmanı günceller, doğrulayıcı okur.
#[derive(Default)]
pub struct ServerTrust {
    state: Mutex<TrustInner>,
}

#[derive(Default, Clone)]
struct TrustInner {
    pinned: Option<PublicKey>,
    invite: Option<Arc<HostInvite>>,
    /// Katılımcı rolü (iki yönlü davet): host'un bizi araması beklenir.
    joining: Option<Arc<InviteCode>>,
}

impl core::fmt::Debug for ServerTrust {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = self.snapshot();
        f.debug_struct("ServerTrust")
            .field("has_pinned", &s.pinned.is_some())
            .field("has_invite", &s.invite.is_some())
            .field("joining", &s.joining.is_some())
            .finish()
    }
}

/// TLS sonrası eşin sınıfı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerClass {
    /// Sabitlenmiş eş: Auth yok, doğrudan `Doğrulanıyor → Bağlı`.
    Pinned,
    /// Bilinmeyen anahtar, etkin davet var: yalnızca `Auth` gönderebilir.
    InviteCandidate,
    /// Katılırken (iki yönlü davet) bizi arayan host: anahtar davettekine eşit. Bu
    /// bağlantıda Auth'u **biz** (katılımcı, sunucu rolünde) göndeririz.
    InviteHost,
    /// Kabul edilmez (TLS'te zaten reddedilmiş olmalı; savunma derinliği).
    Rejected,
}

impl ServerTrust {
    /// Boş güven durumu: hiçbir eş kabul edilmez.
    pub fn new() -> Self {
        Self::default()
    }

    fn snapshot(&self) -> TrustInner {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sabitlenmiş eşi ayarlar/siler ("eşi unut" → `None`).
    pub fn set_pinned(&self, key: Option<PublicKey>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pinned = key;
    }

    /// Etkin daveti ayarlar/siler. Davet açıkken ([`HostInvite::is_open`]) bilinmeyen
    /// anahtarlar TLS'i tamamlayabilir; süre dolunca, iptalde ya da yanınca kendiliğinden kapanır.
    pub fn set_invite(&self, invite: Option<Arc<HostInvite>>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .invite = invite;
    }

    /// Etkin davet (varsa).
    pub fn invite(&self) -> Option<Arc<HostInvite>> {
        self.snapshot().invite
    }

    /// Sabitlenmiş eş (varsa).
    pub fn pinned(&self) -> Option<PublicKey> {
        self.snapshot().pinned
    }

    /// Katılımcı rolünü ayarlar/siler (iki yönlü davet; davet yalnız bellekte).
    pub fn set_joining(&self, invite: Option<Arc<InviteCode>>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .joining = invite;
    }

    /// Katılımcı rolündeki davet (varsa).
    pub fn joining(&self) -> Option<Arc<InviteCode>> {
        self.snapshot().joining
    }

    /// Anahtarı sınıflandırır (sabit-zamanlı karşılaştırma).
    pub fn classify(&self, key: &PublicKey) -> PeerClass {
        let s = self.snapshot();
        // Katılımcı rolü sabitlenmiş eşten önce (T010 inceleme DÜŞÜK-9): aynı host'la yeniden
        // eşleşirken (host hâlâ sabitli) host'un yanıt koduyla araması davet bağlantısıdır
        // (Auth + SAS), sabit kip değil. Katılırken oturum sabit kip aramayı zaten kabul etmez.
        if let Some(j) = s.joining.as_ref()
            && keys_equal(&j.host_public_key(), key)
        {
            return PeerClass::InviteHost;
        }
        if let Some(pinned) = s.pinned
            && keys_equal(&pinned, key)
        {
            return PeerClass::Pinned;
        }
        match s.invite.as_ref() {
            Some(i) if i.is_open(Instant::now()) => match i.expected_joiner() {
                // İki yönlü davet: yanıt kodundan sonra yalnız o anahtar.
                Some(exp) if !keys_equal(&exp, key) => PeerClass::Rejected,
                _ => PeerClass::InviteCandidate,
            },
            _ => PeerClass::Rejected,
        }
    }
}

/// İki açık anahtarın sabit-zamanlı eşitliği.
pub fn keys_equal(a: &PublicKey, b: &PublicKey) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

enum Role {
    /// İstemci rolü: sunucunun anahtarı tam olarak bu olmalı.
    Client { expected: PublicKey },
    /// Sunucu rolü: [`ServerTrust`]'a göre.
    Server { trust: Arc<ServerTrust> },
}

/// İki rolde de aynı kuralları uygulayan doğrulayıcı.
pub struct PeerVerifier {
    role: Role,
    algs: WebPkiSupportedAlgorithms,
}

impl core::fmt::Debug for PeerVerifier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let role = match self.role {
            Role::Client { .. } => "client-pinned",
            Role::Server { .. } => "server",
        };
        write!(f, "PeerVerifier({role})")
    }
}

fn reject() -> rustls::Error {
    rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure)
}

impl PeerVerifier {
    /// İstemci rolü: beklenen sunucu anahtarına sabitli.
    pub fn client(expected: PublicKey) -> Self {
        Self {
            role: Role::Client { expected },
            algs: ED25519_ONLY,
        }
    }

    /// Sunucu rolü: paylaşılan güven durumuna göre.
    pub fn server(trust: Arc<ServerTrust>) -> Self {
        Self {
            role: Role::Server { trust },
            algs: ED25519_ONLY,
        }
    }

    /// Sertifika (SPKI) denetimi: Ed25519 + sabitleme kuralı. İmza burada **değil**,
    /// `verify_tls13_signature`'da doğrulanır (rustls her ikisini de çağırır).
    pub fn check_identity(&self, end_entity: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        let Some(key) = parse_ed25519_spki(end_entity.as_ref()) else {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        };
        match &self.role {
            Role::Client { expected } => {
                if keys_equal(expected, &key) {
                    Ok(())
                } else {
                    Err(reject())
                }
            }
            Role::Server { trust } => match trust.classify(&key) {
                PeerClass::Pinned | PeerClass::InviteCandidate | PeerClass::InviteHost => Ok(()),
                PeerClass::Rejected => Err(reject()),
            },
        }
    }

    fn verify13(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if dss.scheme != SignatureScheme::ED25519 {
            return Err(rustls::Error::PeerIncompatible(
                rustls::PeerIncompatible::NoSignatureSchemesInCommon,
            ));
        }
        // Sahiplik kanıtı: imza, sunulan SPKI'deki anahtarla rustls/ring tarafından doğrulanır.
        verify_tls13_signature_with_raw_key(
            message,
            &SubjectPublicKeyInfoDer::from(cert.as_ref()),
            dss,
            &self.algs,
        )
    }

    fn tls12() -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls13RequiredForQuic,
        ))
    }
}

impl ServerCertVerifier for PeerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if !matches!(self.role, Role::Client { .. }) || !intermediates.is_empty() {
            return Err(reject());
        }
        self.check_identity(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Self::tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verify13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for PeerVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if !matches!(self.role, Role::Server { .. }) || !intermediates.is_empty() {
            return Err(reject());
        }
        self.check_identity(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Self::tls12()
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verify13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    /// RFC 3279 `rsaEncryption` SPKI öneki (1024 bit anahtar; yalnızca biçim, anahtar sahte).
    const RSA_SPKI_PREFIX: [u8; 19] = [
        0x30, 0x81, 0x9f, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01,
        0x01, 0x05, 0x00, 0x03,
    ];

    /// RFC 5480 P-256 SPKI öneki (26 B) + 65 B sıkıştırılmamış nokta.
    const P256_SPKI_PREFIX: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];

    fn cert(bytes: &[u8]) -> CertificateDer<'static> {
        CertificateDer::from(bytes.to_vec())
    }

    #[test]
    fn client_role_pins_exact_key() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let v = PeerVerifier::client(a.public_key());
        assert!(v.check_identity(&cert(&a.spki())).is_ok());
        assert!(v.check_identity(&cert(&b.spki())).is_err());
    }

    #[test]
    fn server_role_pinned_vs_invite_mode() {
        let pinned = Identity::generate().unwrap();
        let stranger = Identity::generate().unwrap();
        let trust = Arc::new(ServerTrust::new());
        let v = PeerVerifier::server(trust.clone());
        // Hiçbir şey ayarlı değil: herkes red.
        assert!(v.check_identity(&cert(&pinned.spki())).is_err());
        trust.set_pinned(Some(pinned.public_key()));
        assert!(v.check_identity(&cert(&pinned.spki())).is_ok());
        assert!(v.check_identity(&cert(&stranger.spki())).is_err());
        assert_eq!(trust.classify(&stranger.public_key()), PeerClass::Rejected);
        // Etkin davet: bilinmeyen anahtar TLS'i tamamlayabilir (yalnızca Auth gönderebilir).
        let invite = test_invite();
        trust.set_invite(Some(invite.clone()));
        assert!(v.check_identity(&cert(&stranger.spki())).is_ok());
        assert_eq!(
            trust.classify(&stranger.public_key()),
            PeerClass::InviteCandidate
        );
        assert_eq!(trust.classify(&pinned.public_key()), PeerClass::Pinned);
        // İptal edilen davet TLS kabulünü hemen kapatır.
        invite.revoke();
        assert!(v.check_identity(&cert(&stranger.spki())).is_err());
        // Eşi unut + davet yok → sabitlenmiş anahtar da red.
        trust.set_invite(None);
        trust.set_pinned(None);
        assert!(v.check_identity(&cert(&pinned.spki())).is_err());
    }

    /// DÜŞÜK-4: iki yönlü davette yanıt kodu kabul edildikten sonra doğrulayıcı yalnız o
    /// katılımcı anahtarını geçirir; başka anahtar `Rejected` (TLS'te reddedilir, `authorize`'a
    /// hiç ulaşmaz). Sabitlenmiş eş etkilenmez.
    #[test]
    fn expected_joiner_restricts_classify_and_tls() {
        let joiner = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();
        let pinned = Identity::generate().unwrap();
        let trust = Arc::new(ServerTrust::new());
        let v = PeerVerifier::server(trust.clone());
        trust.set_pinned(Some(pinned.public_key()));
        let (invite, code) = test_invite_with_code();
        trust.set_invite(Some(invite.clone()));
        assert_eq!(
            trust.classify(&other.public_key()),
            PeerClass::InviteCandidate
        );
        let mut c = sv_core::net::control::CandidateList::new();
        c.push(sv_core::net::control::Candidate::new("127.0.0.2:4000".parse().unwrap()).unwrap())
            .unwrap();
        let text = crate::invite::ResponseCode::create(&code, joiner.public_key(), &c).unwrap();
        let resp = crate::invite::ResponseCode::decode(text.expose()).unwrap();
        invite.accept_response(&resp, Instant::now()).unwrap();
        assert_eq!(
            trust.classify(&joiner.public_key()),
            PeerClass::InviteCandidate
        );
        assert_eq!(trust.classify(&other.public_key()), PeerClass::Rejected);
        assert!(v.check_identity(&cert(&other.spki())).is_err());
        assert!(v.check_identity(&cert(&joiner.spki())).is_ok());
        assert_eq!(trust.classify(&pinned.public_key()), PeerClass::Pinned);
    }

    /// DÜŞÜK-9: katılırken davetin host'u aynı zamanda sabitlenmiş eşse host'un araması
    /// `InviteHost` (davet bağlantısı) sayılır; katılma bitince yine `Pinned`.
    #[test]
    fn joining_host_is_not_shadowed_by_pinned() {
        let host = Identity::generate().unwrap();
        let trust = Arc::new(ServerTrust::new());
        trust.set_pinned(Some(host.public_key()));
        assert_eq!(trust.classify(&host.public_key()), PeerClass::Pinned);
        let mut c = sv_core::net::control::CandidateList::new();
        c.push(sv_core::net::control::Candidate::new("127.0.0.1:4000".parse().unwrap()).unwrap())
            .unwrap();
        let (_h, code) = HostInvite::create(
            host.public_key(),
            c,
            std::time::Duration::from_secs(60),
            0,
            Instant::now(),
        )
        .unwrap();
        let code = InviteCode::decode(code.encode().expose()).unwrap();
        trust.set_joining(Some(Arc::new(code)));
        assert_eq!(trust.classify(&host.public_key()), PeerClass::InviteHost);
        trust.set_joining(None);
        assert_eq!(trust.classify(&host.public_key()), PeerClass::Pinned);
    }

    fn test_invite_with_code() -> (Arc<HostInvite>, InviteCode) {
        let mut c = sv_core::net::control::CandidateList::new();
        c.push(sv_core::net::control::Candidate::new("127.0.0.1:4000".parse().unwrap()).unwrap())
            .unwrap();
        let (h, code) = HostInvite::create(
            PublicKey::from_bytes([9; 32]),
            c,
            std::time::Duration::from_secs(60),
            0,
            Instant::now(),
        )
        .unwrap();
        (Arc::new(h), code)
    }

    fn test_invite() -> Arc<HostInvite> {
        let mut c = sv_core::net::control::CandidateList::new();
        c.push(sv_core::net::control::Candidate::new("127.0.0.1:4000".parse().unwrap()).unwrap())
            .unwrap();
        let (h, _code) = HostInvite::create(
            PublicKey::from_bytes([9; 32]),
            c,
            std::time::Duration::from_secs(60),
            0,
            Instant::now(),
        )
        .unwrap();
        Arc::new(h)
    }

    #[test]
    fn non_ed25519_rejected_even_in_invite_mode() {
        let trust = Arc::new(ServerTrust::new());
        trust.set_invite(Some(test_invite()));
        let v = PeerVerifier::server(trust);
        let mut rsa = RSA_SPKI_PREFIX.to_vec();
        rsa.extend_from_slice(&[0x55; 141]);
        assert!(v.check_identity(&cert(&rsa)).is_err());
        let mut p256 = P256_SPKI_PREFIX.to_vec();
        p256.push(0x04);
        p256.extend_from_slice(&[0x11; 64]);
        assert!(v.check_identity(&cert(&p256)).is_err());
        assert!(v.check_identity(&cert(&[])).is_err());
    }

    #[test]
    fn role_mismatch_and_chains_rejected() {
        let a = Identity::generate().unwrap();
        let client_v = PeerVerifier::client(a.public_key());
        let server_v = PeerVerifier::server(Arc::new(ServerTrust::new()));
        let c = cert(&a.spki());
        // İstemci doğrulayıcısı sunucu rolünde kullanılamaz (ve tersi).
        assert!(
            client_v
                .verify_client_cert(&c, &[], UnixTime::now())
                .is_err()
        );
        let name = ServerName::try_from("sefavoice").unwrap();
        assert!(
            server_v
                .verify_server_cert(&c, &[], &name, &[], UnixTime::now())
                .is_err()
        );
        // Zincir (ara sertifika) kabul edilmez.
        assert!(
            client_v
                .verify_server_cert(&c, std::slice::from_ref(&c), &name, &[], UnixTime::now())
                .is_err()
        );
        assert!(
            client_v
                .verify_server_cert(&c, &[], &name, &[], UnixTime::now())
                .is_ok()
        );
        assert_eq!(
            ServerCertVerifier::supported_verify_schemes(&client_v),
            vec![SignatureScheme::ED25519]
        );
        assert!(ServerCertVerifier::requires_raw_public_keys(&client_v));
        assert!(ClientCertVerifier::client_auth_mandatory(&server_v));
    }
}
