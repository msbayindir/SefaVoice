//! TLS yapilandirmasi (spike): Ed25519 sabitleme dogrulayicilari (iki rol),
//! yalnizca TLS 1.3, ALPN `sefavoice/1`, 0-RTT / bilet / oturum devami kapali.
//!
//! Kendi kriptomuz yok: imza dogrulamasi rustls saglayicisina (ring) devredilir;
//! SPKI karsilastirmasi `subtle` ile sabit zamanlidir. Anahtarlar yalnizca test
//! anahtaridir ve hicbir yere yazdirilmaz (Debug redakte).

use std::fmt;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    verify_tls13_signature, verify_tls13_signature_with_raw_key, CryptoProvider,
    WebPkiSupportedAlgorithms,
};
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer,
    UnixTime,
};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, SignatureScheme};
use subtle::ConstantTimeEq;

pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;

pub const ALPN: &[u8] = b"sefavoice/1";
pub const SERVER_NAME: &str = "sefavoice";

/// RFC 8410 Ed25519 SubjectPublicKeyInfo oneki (12 B) + 32 B anahtar = 44 B.
pub const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
/// RFC 8410 PKCS#8 v1 Ed25519 oneki (16 B) + 32 B tohum.
const ED25519_PKCS8_V1_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

/// Test kimligi: Ed25519 anahtar cifti + oz-imzali X.509 (yalnizca tasiyici).
pub struct Identity {
    pub pk: [u8; 32],
    pub spki: Vec<u8>,
    pub cert: CertificateDer<'static>,
    pkcs8: Vec<u8>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identity{<redacted>}")
    }
}

impl Identity {
    pub fn generate() -> Result<Self, BoxErr> {
        use ring::rand::{SecureRandom, SystemRandom};
        let mut seed = [0u8; 32];
        SystemRandom::new().fill(&mut seed).map_err(|_| "rng")?;
        Self::from_seed(&seed)
    }

    pub fn from_seed(seed: &[u8; 32]) -> Result<Self, BoxErr> {
        let mut pkcs8 = Vec::with_capacity(48);
        pkcs8.extend_from_slice(&ED25519_PKCS8_V1_PREFIX);
        pkcs8.extend_from_slice(seed);
        let kp = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
            &PrivatePkcs8KeyDer::from(pkcs8.as_slice()),
            &rcgen::PKCS_ED25519,
        )?;
        let params = rcgen::CertificateParams::new(vec![SERVER_NAME.to_string()])?;
        let cert = params.self_signed(&kp)?;
        let raw = kp.public_key_raw();
        if raw.len() != 32 {
            return Err("ed25519 ham anahtar uzunlugu beklenmedik".into());
        }
        let mut pk = [0u8; 32];
        pk.copy_from_slice(raw);
        let spki = kp.public_key_der();
        if spki.len() != 44 || spki[..12] != ED25519_SPKI_PREFIX[..] || spki[12..] != pk[..] {
            return Err("ed25519 SPKI beklenmedik".into());
        }
        Ok(Self {
            pk,
            spki,
            cert: cert.der().clone(),
            pkcs8,
        })
    }

    pub fn key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8.clone()))
    }

    pub fn signing_key(&self) -> Result<Arc<dyn rustls::sign::SigningKey>, BoxErr> {
        Ok(rustls::crypto::ring::sign::any_eddsa_type(
            &PrivatePkcs8KeyDer::from(self.pkcs8.as_slice()),
        )?)
    }
}

/// Negatif test icin Ed25519 olmayan (ECDSA P-256) sertifika.
pub fn ecdsa_test_cert() -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), BoxErr> {
    let kp = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let cert = rcgen::CertificateParams::new(vec![SERVER_NAME.to_string()])?.self_signed(&kp)?;
    Ok((
        cert.der().clone(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(kp.serialize_der())),
    ))
}

#[derive(Clone)]
pub enum PeerPolicy {
    /// Beklenen esin SPKI DER'i (44 B).
    Pinned(Vec<u8>),
    /// Davet kipi (yalnizca tek yonlu davette host'un sunucu tarafi): her Ed25519 anahtari.
    AnyEd25519,
}

/// Iki rolde (sunucu ve istemci dogrulayicisi) ayni kurallar.
pub struct PeerVerifier {
    policy: PeerPolicy,
    raw_keys: bool,
    algs: WebPkiSupportedAlgorithms,
}

impl fmt::Debug for PeerVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let p = match self.policy {
            PeerPolicy::Pinned(_) => "pinned",
            PeerPolicy::AnyEd25519 => "any-ed25519",
        };
        write!(f, "PeerVerifier{{policy:{p}, raw_keys:{}}}", self.raw_keys)
    }
}

impl PeerVerifier {
    pub fn new(policy: PeerPolicy, raw_keys: bool) -> Self {
        Self {
            policy,
            raw_keys,
            algs: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }
    }

    /// SPKI ayristirir, Ed25519 oldugunu ve (sabitlenmisse) beklenenle sabit
    /// zamanli esitligini denetler. Ad ve gecerlilik tarihleri yok sayilir.
    pub fn check_identity(&self, end_entity: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        let spki: Vec<u8> = if self.raw_keys {
            end_entity.as_ref().to_vec()
        } else {
            let parsed = rustls::server::ParsedCertificate::try_from(end_entity)?;
            parsed.subject_public_key_info().as_ref().to_vec()
        };
        if spki.len() != 44 || spki[..12] != ED25519_SPKI_PREFIX[..] {
            return Err(rustls::Error::InvalidCertificate(
                CertificateError::BadEncoding,
            ));
        }
        match &self.policy {
            PeerPolicy::Pinned(expected) => {
                if bool::from(expected.as_slice().ct_eq(spki.as_slice())) {
                    Ok(())
                } else {
                    Err(rustls::Error::InvalidCertificate(
                        CertificateError::ApplicationVerificationFailure,
                    ))
                }
            }
            PeerPolicy::AnyEd25519 => Ok(()),
        }
    }

    fn verify13(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if dss.scheme != SignatureScheme::ED25519 {
            return Err(rustls::Error::General("yalnizca Ed25519".into()));
        }
        if self.raw_keys {
            verify_tls13_signature_with_raw_key(
                message,
                &SubjectPublicKeyInfoDer::from(cert.as_ref()),
                dss,
                &self.algs,
            )
        } else {
            verify_tls13_signature(message, cert, dss, &self.algs)
        }
    }
}

impl ServerCertVerifier for PeerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.check_identity(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 kapali".into()))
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
        self.raw_keys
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
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.check_identity(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 kapali".into()))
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
        self.raw_keys
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Urun ayarlari: TLS 1.3, ALPN, 0-RTT yok, bilet yok, oturum depolama yok.
pub fn server_crypto(
    me: &Identity,
    peer: PeerPolicy,
    raw_keys: bool,
    alpn: &[u8],
) -> Result<rustls::ServerConfig, BoxErr> {
    let builder = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(PeerVerifier::new(peer, raw_keys)));
    let mut cfg = if raw_keys {
        let ck = Arc::new(rustls::sign::CertifiedKey::new(
            vec![CertificateDer::from(me.spki.clone())],
            me.signing_key()?,
        ));
        builder.with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(ck),
        ))
    } else {
        builder.with_single_cert(vec![me.cert.clone()], me.key_der())?
    };
    cfg.alpn_protocols = vec![alpn.to_vec()];
    cfg.max_early_data_size = 0;
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    Ok(cfg)
}

pub fn client_crypto(
    me: &Identity,
    peer: PeerPolicy,
    raw_keys: bool,
    alpn: &[u8],
) -> Result<rustls::ClientConfig, BoxErr> {
    let builder = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PeerVerifier::new(peer, raw_keys)));
    let mut cfg = if raw_keys {
        let ck = Arc::new(rustls::sign::CertifiedKey::new(
            vec![CertificateDer::from(me.spki.clone())],
            me.signing_key()?,
        ));
        builder.with_client_cert_resolver(Arc::new(
            rustls::client::AlwaysResolvesClientRawPublicKeys::new(ck),
        ))
    } else {
        builder.with_client_auth_cert(vec![me.cert.clone()], me.key_der())?
    };
    harden_client(&mut cfg, alpn);
    Ok(cfg)
}

/// Negatif test: verilen (ornegin ECDSA) sertifika ile istemci.
pub fn client_crypto_with_cert(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    peer: PeerPolicy,
    alpn: &[u8],
) -> Result<rustls::ClientConfig, BoxErr> {
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PeerVerifier::new(peer, false)))
        .with_client_auth_cert(vec![cert], key)?;
    harden_client(&mut cfg, alpn);
    Ok(cfg)
}

fn harden_client(cfg: &mut rustls::ClientConfig, alpn: &[u8]) {
    cfg.alpn_protocols = vec![alpn.to_vec()];
    cfg.enable_early_data = false;
    cfg.resumption = rustls::client::Resumption::disabled();
}

pub fn quinn_server(
    cfg: rustls::ServerConfig,
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ServerConfig, BoxErr> {
    let q = quinn::crypto::rustls::QuicServerConfig::try_from(cfg)?;
    let mut s = quinn::ServerConfig::with_crypto(Arc::new(q));
    s.transport_config(transport);
    Ok(s)
}

pub fn quinn_client(
    cfg: rustls::ClientConfig,
    transport: Arc<quinn::TransportConfig>,
) -> Result<quinn::ClientConfig, BoxErr> {
    let q = quinn::crypto::rustls::QuicClientConfig::try_from(cfg)?;
    let mut c = quinn::ClientConfig::new(Arc::new(q));
    c.transport_config(transport);
    Ok(c)
}

/// Esin Ed25519 acik anahtari — YALNIZCA TLS oturumundan (asla Auth mesajindan).
pub fn peer_ed25519_pk(conn: &quinn::Connection, raw_keys: bool) -> Option<[u8; 32]> {
    let any = conn.peer_identity()?;
    let certs = any.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    let first = certs.first()?;
    let spki: Vec<u8> = if raw_keys {
        first.as_ref().to_vec()
    } else {
        rustls::server::ParsedCertificate::try_from(first)
            .ok()?
            .subject_public_key_info()
            .as_ref()
            .to_vec()
    };
    if spki.len() != 44 || spki[..12] != ED25519_SPKI_PREFIX[..] {
        return None;
    }
    let mut pk = [0u8; 32];
    pk.copy_from_slice(&spki[12..]);
    Some(pk)
}

/// Muzakere edilen ALPN (quinn HandshakeData).
pub fn negotiated_alpn(conn: &quinn::Connection) -> Option<Vec<u8>> {
    let any = conn.handshake_data()?;
    let hd = any
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?;
    hd.protocol.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_accepts_only_expected_key() {
        let a = Identity::generate().expect("a");
        let b = Identity::generate().expect("b");
        let v = PeerVerifier::new(PeerPolicy::Pinned(a.spki.clone()), false);
        assert!(v.check_identity(&a.cert).is_ok());
        assert!(v.check_identity(&b.cert).is_err());
        let any = PeerVerifier::new(PeerPolicy::AnyEd25519, false);
        assert!(any.check_identity(&b.cert).is_ok());
    }

    #[test]
    fn raw_key_mode_compares_spki() {
        let a = Identity::generate().expect("a");
        let b = Identity::generate().expect("b");
        let v = PeerVerifier::new(PeerPolicy::Pinned(a.spki.clone()), true);
        assert!(v
            .check_identity(&CertificateDer::from(a.spki.clone()))
            .is_ok());
        assert!(v
            .check_identity(&CertificateDer::from(b.spki.clone()))
            .is_err());
        // X.509 DER ham anahtar kipinde SPKI degildir -> ret
        assert!(v.check_identity(&a.cert).is_err());
    }

    #[test]
    fn non_ed25519_rejected_even_in_any_mode() {
        let (cert, _key) = ecdsa_test_cert().expect("ecdsa");
        let any = PeerVerifier::new(PeerPolicy::AnyEd25519, false);
        assert!(any.check_identity(&cert).is_err());
    }

    #[test]
    fn seed_derivation_is_deterministic() {
        let s = [7u8; 32];
        let a = Identity::from_seed(&s).expect("a");
        let b = Identity::from_seed(&s).expect("b");
        assert_eq!(a.pk, b.pk);
        assert_eq!(a.spki, b.spki);
    }

    #[test]
    fn configs_build() {
        let a = Identity::generate().expect("a");
        let b = Identity::generate().expect("b");
        for raw in [false, true] {
            let s = server_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), raw, ALPN).expect("s");
            assert_eq!(s.max_early_data_size, 0);
            assert_eq!(s.send_tls13_tickets, 0);
            let c = client_crypto(&b, PeerPolicy::Pinned(a.spki.clone()), raw, ALPN).expect("c");
            assert!(!c.enable_early_data);
            let t = Arc::new(quinn::TransportConfig::default());
            quinn_server(s, t.clone()).expect("qs");
            quinn_client(c, t).expect("qc");
        }
    }
}
