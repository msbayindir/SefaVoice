//! Davet ve (T010) yanıt kodu kodlama/çözme, bellek içi yaşam döngüsü. Sahibi: T004.
//!
//! ## Davet ikili biçimi v1 (ADR-002)
//! | Ofset | Uzunluk | Alan |
//! |---|---|---|
//! | 0 | 1 | sürüm = `1` |
//! | 1 | 16 | oturum kimliği |
//! | 17 | 32 | host Ed25519 açık anahtarı |
//! | 49 | 8 | son kullanma, Unix saniye, büyük endian |
//! | 57 | 16 | tek kullanımlık davet sırrı |
//! | 73 | 1 | aday sayısı `n`, `1..=8` |
//! | 74 | … | her aday: aile (`4`/`6`), adres (4/16 B), port (2 B BE) |
//! | son 4 | 4 | sağlama: SHA-256(önceki tüm baytlar) ilk 4 baytı |
//!
//! Metin: `"SV1"` + büyük harf base32 (dolgusuz, RFC 4648). Çözücü boşluk/`-` ayırıcılarını
//! atlar, büyük/küçük harf duyarsızdır; **her şeyden önce** metin uzunluğunu
//! ([`MAX_INVITE_TEXT_LEN`]) denetler, sabit tamponlarla çalışır ve panik üretmez (fuzz hedefi).
//! Adaylar `sv_core` `Candidate` kurallarıyla süzülür (port 0, belirsiz, çoklu yayın, yayın,
//! IPv4-eşlenik ret).
//!
//! ## Host tarafı yaşam döngüsü ([`HostInvite`], yalnızca bellekte)
//! Oluştur → (iptal | süre | ilk başarılı Auth). Hatalı Auth daveti **yakmaz**: bağlantı başına
//! tek Auth denemesi vardır, hatalı etiket o bağlantıyı kapatır ve [`HostInvite::failures`]
//! sayacına eklenir (O4: yakma, yabancının meşru katılımcıyı dışarıda bırakmasına izin
//! veriyordu). Kaba kuvvet 128 bit sır + 5 s Auth süresi + önek başına tek Auth adayı
//! ([`crate::limits`]) ile sınırlanır. **İlk başarılı Auth daveti o katılımcı
//! anahtarına bağlar** (N7); aynı anahtardan ikinci Auth (çapraz bağlantının diğer bacağı) kabul,
//! başka her anahtar `InviteAlreadyUsed`. Karar tek kilit altında verilir → iki eşzamanlı Auth'ta
//! yarış yok. Uygulama yeniden başlarsa davet yoktur (TLS düzeyinde ret).

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ring::rand::{SecureRandom, SystemRandom};
use sv_core::net::control::{AuthResultCode, Candidate, CandidateList, MAX_CANDIDATES};
use sv_core::net::{INVITE_SECRET_LEN, PUBLIC_KEY_LEN, SESSION_ID_LEN, limits};
use sv_core::redact::{AuthTag, PublicKey, SecretString, SessionId};
use zeroize::{Zeroize, Zeroizing};

use crate::auth::{InviteSecret, PairKey, verify_tag};
use crate::error::NetError;
use crate::verifier::keys_equal;

/// Davet biçimi sürümü.
pub const INVITE_VERSION: u8 = 1;
/// Davet metni öneki.
pub const INVITE_TEXT_PREFIX: &str = "SV1";
/// Kabul edilen en uzun davet metni (karakter, ayırıcılar dahil).
pub const MAX_INVITE_TEXT_LEN: usize = 512;
const FIXED_LEN: usize = 1 + SESSION_ID_LEN + PUBLIC_KEY_LEN + 8 + INVITE_SECRET_LEN + 1;
const CHECKSUM_LEN: usize = 4;
const MAX_CANDIDATE_LEN: usize = 1 + 16 + 2;
/// İkili davetin azami uzunluğu (B).
pub const MAX_INVITE_BIN_LEN: usize = FIXED_LEN + MAX_CANDIDATES * MAX_CANDIDATE_LEN + CHECKSUM_LEN;
const MAX_B32_LEN: usize = (MAX_INVITE_BIN_LEN * 8).div_ceil(5);
const FAMILY_V4: u8 = 4;
const FAMILY_V6: u8 = 6;

/// Katılımcının kendi saatiyle son kullanmaya tanıdığı sapma payı (s).
pub const CLOCK_SKEW_SECS: u64 = 60;

/// Aynı katılımcı anahtarının ikinci Auth'u için bağlanmadan sonraki asgari süre (çapraz
/// bağlantının diğer bacağı; davetin süresi bu arada dolsa da).
pub const SAME_KEY_GRACE: Duration = Duration::from_secs(30);

/// Çözülmüş davet (katılımcı tarafı) ya da host'un ürettiği davet.
pub struct InviteCode {
    session_id: SessionId,
    host_pk: PublicKey,
    expires_at_unix: u64,
    secret: InviteSecret,
    candidates: CandidateList,
}

impl core::fmt::Debug for InviteCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InviteCode")
            .field("session_id", &self.session_id)
            .field("host_pk", &self.host_pk)
            .field("candidates", &self.candidates.len())
            .field("secret", &self.secret)
            .finish()
    }
}

impl InviteCode {
    /// Oturum kimliği.
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }
    /// Host açık anahtarı (katılımcının TLS'te sabitleyeceği anahtar).
    pub fn host_public_key(&self) -> PublicKey {
        self.host_pk
    }
    /// Son kullanma (Unix s).
    pub fn expires_at_unix(&self) -> u64 {
        self.expires_at_unix
    }
    /// Davet sırrı.
    pub fn secret(&self) -> &InviteSecret {
        &self.secret
    }
    /// Adres adayları.
    pub fn candidates(&self) -> &CandidateList {
        &self.candidates
    }

    /// Katılımcı saatine göre süre denetimi. Ömrü azami değerden (+ sapma) uzun görünen
    /// davetler de reddedilir.
    pub fn check_expiry(&self, now_unix: u64) -> Result<(), NetError> {
        if now_unix > self.expires_at_unix.saturating_add(CLOCK_SKEW_SECS) {
            return Err(NetError::InviteExpired);
        }
        let max_ahead = u64::from(limits::INVITE_MAX_TTL_SECS).saturating_add(CLOCK_SKEW_SECS);
        if self.expires_at_unix > now_unix.saturating_add(max_ahead) {
            return Err(NetError::InvalidInvite);
        }
        Ok(())
    }

    fn encode_binary(&self, out: &mut [u8; MAX_INVITE_BIN_LEN]) -> usize {
        let mut pos = 0usize;
        let mut put = |bytes: &[u8]| {
            if let Some(dst) = out.get_mut(pos..pos.saturating_add(bytes.len())) {
                dst.copy_from_slice(bytes);
            }
            pos = pos.saturating_add(bytes.len());
        };
        put(&[INVITE_VERSION]);
        put(self.session_id.as_bytes());
        put(self.host_pk.as_bytes());
        put(&self.expires_at_unix.to_be_bytes());
        put(self.secret.expose());
        put(&[u8::try_from(self.candidates.len()).unwrap_or(0)]);
        for c in self.candidates.as_slice() {
            let addr = c.socket_addr();
            match addr.ip() {
                std::net::IpAddr::V4(ip) => {
                    put(&[FAMILY_V4]);
                    put(&ip.octets());
                }
                std::net::IpAddr::V6(ip) => {
                    put(&[FAMILY_V6]);
                    put(&ip.octets());
                }
            }
            put(&addr.port().to_be_bytes());
        }
        let body_len = pos;
        let digest =
            ring::digest::digest(&ring::digest::SHA256, out.get(..body_len).unwrap_or(&[]));
        let sum = digest
            .as_ref()
            .get(..CHECKSUM_LEN)
            .unwrap_or(&[0; CHECKSUM_LEN]);
        if let Some(dst) = out.get_mut(body_len..body_len.saturating_add(CHECKSUM_LEN)) {
            dst.copy_from_slice(sum);
        }
        body_len.saturating_add(CHECKSUM_LEN)
    }

    /// Paylaşılabilir metin (sır içerir: `SecretString`, düşerken sıfırlanır).
    pub fn encode(&self) -> SecretString {
        let mut bin = Zeroizing::new([0u8; MAX_INVITE_BIN_LEN]);
        let n = self.encode_binary(&mut bin);
        let enc = data_encoding::BASE32_NOPAD;
        let src = bin.get(..n).unwrap_or(&[]);
        let mut text = String::with_capacity(INVITE_TEXT_PREFIX.len() + enc.encode_len(n));
        text.push_str(INVITE_TEXT_PREFIX);
        enc.encode_append(src, &mut text);
        SecretString::new(text)
    }

    /// Davet metnini çözer. Hata ayrıntısı (hangi alan) bilerek dışa verilmez.
    pub fn decode(text: &str) -> Result<Self, NetError> {
        if text.len() > MAX_INVITE_TEXT_LEN {
            return Err(NetError::InvalidInvite);
        }
        // Ayırıcısız, büyük harfli kopya (sabit tampon; sır içerir → sıfırlanır).
        let mut norm = Zeroizing::new([0u8; MAX_INVITE_TEXT_LEN]);
        let mut n = 0usize;
        for b in text.bytes() {
            if b.is_ascii_whitespace() || b == b'-' {
                continue;
            }
            let Some(slot) = norm.get_mut(n) else {
                return Err(NetError::InvalidInvite);
            };
            *slot = b.to_ascii_uppercase();
            n = n.saturating_add(1);
        }
        let norm_s = norm.get(..n).ok_or(NetError::InvalidInvite)?;
        let b32 = norm_s
            .strip_prefix(INVITE_TEXT_PREFIX.as_bytes())
            .ok_or(NetError::InvalidInvite)?;
        if b32.len() > MAX_B32_LEN {
            return Err(NetError::InvalidInvite);
        }
        let enc = data_encoding::BASE32_NOPAD;
        let bin_len = enc
            .decode_len(b32.len())
            .map_err(|_| NetError::InvalidInvite)?;
        let mut bin = Zeroizing::new([0u8; MAX_INVITE_BIN_LEN]);
        let dst = bin.get_mut(..bin_len).ok_or(NetError::InvalidInvite)?;
        let written = enc
            .decode_mut(b32, dst)
            .map_err(|_| NetError::InvalidInvite)?;
        Self::decode_binary(bin.get(..written).ok_or(NetError::InvalidInvite)?)
    }

    /// İkili davet çözücü (fuzz hedefi).
    pub fn decode_binary(bin: &[u8]) -> Result<Self, NetError> {
        if bin.len() > MAX_INVITE_BIN_LEN || bin.len() < FIXED_LEN + CHECKSUM_LEN {
            return Err(NetError::InvalidInvite);
        }
        let body_len = bin.len().saturating_sub(CHECKSUM_LEN);
        let (body, sum) = bin.split_at(body_len);
        let digest = ring::digest::digest(&ring::digest::SHA256, body);
        let expected = digest
            .as_ref()
            .get(..CHECKSUM_LEN)
            .ok_or(NetError::InvalidInvite)?;
        if expected != sum {
            return Err(NetError::InvalidInvite);
        }
        let mut r = Reader(body);
        if r.u8()? != INVITE_VERSION {
            return Err(NetError::InvalidInvite);
        }
        let session_id = SessionId::from_bytes(r.array()?);
        let host_pk = PublicKey::from_bytes(r.array()?);
        let expires_at_unix = u64::from_be_bytes(r.array()?);
        let mut secret_bytes: [u8; INVITE_SECRET_LEN] = r.array()?;
        let secret = InviteSecret::new(secret_bytes);
        secret_bytes.zeroize();
        let count = usize::from(r.u8()?);
        if count == 0 || count > MAX_CANDIDATES {
            return Err(NetError::InvalidInvite);
        }
        let mut candidates = CandidateList::new();
        for _ in 0..count {
            let ip = match r.u8()? {
                FAMILY_V4 => std::net::IpAddr::V4(std::net::Ipv4Addr::from(r.array::<4>()?)),
                FAMILY_V6 => std::net::IpAddr::V6(std::net::Ipv6Addr::from(r.array::<16>()?)),
                _ => return Err(NetError::InvalidInvite),
            };
            let port = u16::from_be_bytes(r.array()?);
            let c = Candidate::new(std::net::SocketAddr::new(ip, port))
                .map_err(|_| NetError::InvalidInvite)?;
            candidates.push(c).map_err(|_| NetError::InvalidInvite)?;
        }
        if !r.0.is_empty() {
            return Err(NetError::InvalidInvite);
        }
        Ok(Self {
            session_id,
            host_pk,
            expires_at_unix,
            secret,
            candidates,
        })
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N], NetError> {
        let (head, tail) = self
            .0
            .split_first_chunk::<N>()
            .ok_or(NetError::InvalidInvite)?;
        self.0 = tail;
        Ok(*head)
    }
    fn u8(&mut self) -> Result<u8, NetError> {
        let [b] = self.array::<1>()?;
        Ok(b)
    }
}

/// Host'un Auth kararı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthDecision {
    /// Kabul. `first`: daveti bu Auth bağladı (aksi halde aynı anahtarın ikinci bacağı).
    Accepted {
        /// Daveti ilk kez bağlayan Auth mı.
        first: bool,
    },
    /// Ret; katılımcıya gönderilecek kod.
    Rejected(AuthResultCode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Active,
    Revoked,
}

struct State {
    status: Status,
    bound: Option<(PublicKey, Instant)>,
    failures: u32,
}

/// Host tarafı etkin davet (yalnızca bellekte).
pub struct HostInvite {
    session_id: SessionId,
    host_pk: PublicKey,
    secret: InviteSecret,
    expires: Instant,
    state: Mutex<State>,
}

impl core::fmt::Debug for HostInvite {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HostInvite([REDACTED])")
    }
}

impl HostInvite {
    /// Yeni davet üretir (CSPRNG). `ttl` [`limits::INVITE_MAX_TTL_SECS`]'e kırpılır.
    pub fn create(
        host_pk: PublicKey,
        candidates: CandidateList,
        ttl: Duration,
        now_unix: u64,
        now: Instant,
    ) -> Result<(Self, InviteCode), NetError> {
        if candidates.is_empty() {
            return Err(NetError::InvalidInvite);
        }
        let ttl = ttl.min(Duration::from_secs(u64::from(limits::INVITE_MAX_TTL_SECS)));
        let rng = SystemRandom::new();
        let mut sid = [0u8; SESSION_ID_LEN];
        let mut secret = Zeroizing::new([0u8; INVITE_SECRET_LEN]);
        rng.fill(&mut sid).map_err(|_| NetError::Crypto)?;
        rng.fill(&mut secret[..]).map_err(|_| NetError::Crypto)?;
        let session_id = SessionId::from_bytes(sid);
        let code = InviteCode {
            session_id,
            host_pk,
            expires_at_unix: now_unix.saturating_add(ttl.as_secs()),
            secret: InviteSecret::new(*secret),
            candidates,
        };
        let host = Self {
            session_id,
            host_pk,
            secret: InviteSecret::new(*secret),
            expires: now.checked_add(ttl).ok_or(NetError::InvalidInvite)?,
            state: Mutex::new(State {
                status: Status::Active,
                bound: None,
                failures: 0,
            }),
        };
        Ok((host, code))
    }

    /// Oturum kimliği.
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Host daveti iptal eder.
    pub fn revoke(&self) {
        self.lock().status = Status::Revoked;
    }

    /// Bilinmeyen anahtarlar TLS'i tamamlayabilir mi (davet etkin ve süresi dolmamış ya da
    /// bağlı anahtarın ikinci bacağı için pencere açık)?
    pub fn is_open(&self, now: Instant) -> bool {
        let s = self.lock();
        if s.status != Status::Active {
            return false;
        }
        now <= self.deadline(&s)
    }

    fn deadline(&self, s: &State) -> Instant {
        match s.bound {
            Some((_, at)) => self
                .expires
                .max(at.checked_add(SAME_KEY_GRACE).unwrap_or(at)),
            None => self.expires,
        }
    }

    /// Hatalı Auth sayısı (tanılama; daveti sonlandırmaz).
    pub fn failures(&self) -> u32 {
        self.lock().failures
    }

    /// Daveti bağlayan katılımcı anahtarı (varsa).
    pub fn bound_key(&self) -> Option<PublicKey> {
        self.lock().bound.map(|(k, _)| k)
    }

    /// Auth'u değerlendirir. `joiner_pk` ve `k` TLS oturumundan gelir. Tek kilit altında.
    pub fn authorize(
        &self,
        joiner_pk: &PublicKey,
        k: &PairKey,
        tag: &AuthTag,
        now: Instant,
    ) -> AuthDecision {
        let mut s = self.lock();
        match s.status {
            Status::Revoked => {
                return AuthDecision::Rejected(AuthResultCode::InviteRevoked);
            }
            Status::Active => {}
        }
        let same_key = match s.bound {
            Some((bound, _)) if !keys_equal(&bound, joiner_pk) => {
                return AuthDecision::Rejected(AuthResultCode::InviteAlreadyUsed);
            }
            Some(_) => true,
            None => false,
        };
        if now > self.deadline(&s) {
            return AuthDecision::Rejected(AuthResultCode::InviteExpired);
        }
        if !verify_tag(
            &self.secret,
            &self.host_pk,
            joiner_pk,
            &self.session_id,
            k,
            tag,
        ) {
            s.failures = s.failures.saturating_add(1);
            return AuthDecision::Rejected(AuthResultCode::AuthFailed);
        }
        if same_key {
            AuthDecision::Accepted { first: false }
        } else {
            s.bound = Some((*joiner_pk, now));
            AuthDecision::Accepted { first: true }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::auth::compute_tag;
    use std::sync::Arc;

    fn cands() -> CandidateList {
        let mut l = CandidateList::new();
        l.push(Candidate::new("198.51.100.7:47000".parse().unwrap()).unwrap())
            .unwrap();
        l.push(Candidate::new("[2001:db8::7]:47000".parse().unwrap()).unwrap())
            .unwrap();
        l
    }

    fn make(ttl: u64) -> (HostInvite, InviteCode, Instant) {
        let now = Instant::now();
        let (h, c) = HostInvite::create(
            PublicKey::from_bytes([0x10; 32]),
            cands(),
            Duration::from_secs(ttl),
            1_000_000,
            now,
        )
        .unwrap();
        (h, c, now)
    }

    #[test]
    fn encode_decode_roundtrip() {
        let (_h, code, _) = make(300);
        let text = code.encode();
        assert!(text.expose().starts_with("SV1"));
        // 2 aday (v4 + v6): 74 + 7 + 19 + 4 = 104 B → 167 base32 karakter + önek.
        assert_eq!(text.len(), 3 + 167);
        let back = InviteCode::decode(text.expose()).unwrap();
        assert_eq!(back.session_id(), code.session_id());
        assert_eq!(back.host_public_key().as_bytes(), &[0x10; 32]);
        assert_eq!(back.expires_at_unix(), 1_000_300);
        assert_eq!(back.secret().expose(), code.secret().expose());
        assert_eq!(back.candidates(), code.candidates());
        // Küçük harf, boşluk ve tire ayırıcıları tolere edilir.
        let mut sloppy = String::new();
        for (i, ch) in text.expose().chars().enumerate() {
            sloppy.push(ch.to_ascii_lowercase());
            if i % 5 == 4 {
                sloppy.push(if i % 2 == 0 { '-' } else { ' ' });
            }
        }
        sloppy.push('\n');
        let back = InviteCode::decode(&sloppy).unwrap();
        assert_eq!(back.session_id(), code.session_id());
    }

    #[test]
    fn decode_rejects_tampering_and_bad_shapes() {
        let (_h, code, _) = make(300);
        let text = code.encode().expose().to_owned();
        // Her konumda tek karakter değişimi sağlamayı bozar (ya da base32 geçersizdir).
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        for i in 3..text.len() {
            let mut b = text.clone().into_bytes();
            let orig = b[i];
            b[i] = alphabet.iter().copied().find(|&c| c != orig).unwrap();
            let t = String::from_utf8(b).unwrap();
            assert!(InviteCode::decode(&t).is_err(), "pos {i}");
        }
        assert!(InviteCode::decode("").is_err());
        assert!(InviteCode::decode("SV1").is_err());
        assert!(InviteCode::decode(&text[3..]).is_err(), "önek zorunlu");
        assert!(InviteCode::decode(&format!("SV2{}", &text[3..])).is_err());
        assert!(InviteCode::decode(&"A".repeat(MAX_INVITE_TEXT_LEN + 1)).is_err());
        assert!(InviteCode::decode(&format!("{text}AA")).is_err());
        assert!(InviteCode::decode("SV1ü").is_err());
    }

    #[test]
    fn decode_binary_field_rules() {
        let (_h, code, _) = make(300);
        let mut bin = [0u8; MAX_INVITE_BIN_LEN];
        let n = code.encode_binary(&mut bin);
        assert!(InviteCode::decode_binary(&bin[..n]).is_ok());
        let fix = |mut b: Vec<u8>| {
            let body = b.len() - 4;
            let d = ring::digest::digest(&ring::digest::SHA256, &b[..body]);
            b[body..].copy_from_slice(&d.as_ref()[..4]);
            b
        };
        // Sürüm 2.
        let mut b = bin[..n].to_vec();
        b[0] = 2;
        assert!(InviteCode::decode_binary(&fix(b)).is_err());
        // Aday sayısı 0 ve 9.
        for count in [0u8, 9] {
            let mut b = bin[..n].to_vec();
            b[73] = count;
            assert!(InviteCode::decode_binary(&fix(b)).is_err());
        }
        // Bilinmeyen aile.
        let mut b = bin[..n].to_vec();
        b[74] = 5;
        assert!(InviteCode::decode_binary(&fix(b)).is_err());
        // Port 0.
        let mut b = bin[..n].to_vec();
        b[79] = 0;
        b[80] = 0;
        assert!(InviteCode::decode_binary(&fix(b)).is_err());
        // Fazladan bayt.
        let mut b = bin[..n - 4].to_vec();
        b.push(0);
        b.extend_from_slice(&[0; 4]);
        assert!(InviteCode::decode_binary(&fix(b)).is_err());
        // Kısa.
        assert!(InviteCode::decode_binary(&bin[..20]).is_err());
    }

    #[test]
    fn joiner_side_expiry() {
        let (_h, code, _) = make(300);
        assert!(code.check_expiry(1_000_000).is_ok());
        assert!(code.check_expiry(1_000_300 + CLOCK_SKEW_SECS).is_ok());
        assert_eq!(
            code.check_expiry(1_000_301 + CLOCK_SKEW_SECS).unwrap_err(),
            NetError::InviteExpired
        );
        // Saat çok gerideyse (ömür > 15 dk + sapma görünür) ret.
        assert_eq!(
            code.check_expiry(1_000_300 - 15 * 60 - CLOCK_SKEW_SECS - 1)
                .unwrap_err(),
            NetError::InvalidInvite
        );
    }

    #[test]
    fn ttl_is_capped_and_empty_candidates_rejected() {
        let now = Instant::now();
        let (_h, c) = HostInvite::create(
            PublicKey::from_bytes([1; 32]),
            cands(),
            Duration::from_secs(3600),
            0,
            now,
        )
        .unwrap();
        assert_eq!(c.expires_at_unix(), 15 * 60);
        assert!(
            HostInvite::create(
                PublicKey::from_bytes([1; 32]),
                CandidateList::new(),
                Duration::from_secs(60),
                0,
                now
            )
            .is_err()
        );
    }

    fn tag_for(code: &InviteCode, joiner: &PublicKey, k: &PairKey) -> AuthTag {
        compute_tag(
            code.secret(),
            &code.host_public_key(),
            joiner,
            code.session_id(),
            k,
        )
    }

    #[test]
    fn n7_lifecycle_bind_same_key_other_key() {
        let (h, code, now) = make(300);
        let a = PublicKey::from_bytes([0xA1; 32]);
        let b = PublicKey::from_bytes([0xB2; 32]);
        let k1 = PairKey::new([1; 32]);
        let k2 = PairKey::new([2; 32]);
        assert!(h.is_open(now));
        // İlk Auth daveti A'ya bağlar.
        assert_eq!(
            h.authorize(&a, &k1, &tag_for(&code, &a, &k1), now),
            AuthDecision::Accepted { first: true }
        );
        assert_eq!(h.bound_key().unwrap().as_bytes(), a.as_bytes());
        // A'nın ikinci bacağı (başka K) kabul.
        assert_eq!(
            h.authorize(&a, &k2, &tag_for(&code, &a, &k2), now),
            AuthDecision::Accepted { first: false }
        );
        // B geçerli sırla bile: davet kullanılmış.
        assert_eq!(
            h.authorize(&b, &k2, &tag_for(&code, &b, &k2), now),
            AuthDecision::Rejected(AuthResultCode::InviteAlreadyUsed)
        );
        // Tekrar oynatma: A'nın k1 etiketi başka bağlantıda (k2) geçmez.
        assert_eq!(
            h.authorize(&a, &k2, &tag_for(&code, &a, &k1), now),
            AuthDecision::Rejected(AuthResultCode::AuthFailed)
        );
    }

    #[test]
    fn failures_do_not_burn_revoke_and_expiry_do() {
        let (h, code, now) = make(300);
        let a = PublicKey::from_bytes([0xA1; 32]);
        let x = PublicKey::from_bytes([0xEE; 32]);
        let k = PairKey::new([1; 32]);
        let bad = AuthTag::from_bytes([0; 32]);
        for i in 0..20 {
            assert_eq!(
                h.authorize(&x, &k, &bad, now),
                AuthDecision::Rejected(AuthResultCode::AuthFailed),
                "{i}"
            );
        }
        assert_eq!(h.failures(), 20);
        assert!(h.is_open(now));
        assert!(h.bound_key().is_none());
        assert_eq!(
            h.authorize(&a, &k, &tag_for(&code, &a, &k), now),
            AuthDecision::Accepted { first: true }
        );

        let (h, code, now) = make(300);
        h.revoke();
        assert!(!h.is_open(now));
        assert_eq!(
            h.authorize(&a, &k, &tag_for(&code, &a, &k), now),
            AuthDecision::Rejected(AuthResultCode::InviteRevoked)
        );

        let (h, code, now) = make(300);
        let later = now + Duration::from_secs(301);
        assert!(!h.is_open(later));
        assert_eq!(
            h.authorize(&a, &k, &tag_for(&code, &a, &k), later),
            AuthDecision::Rejected(AuthResultCode::InviteExpired)
        );
    }

    #[test]
    fn same_key_grace_after_expiry() {
        let (h, code, now) = make(10);
        let a = PublicKey::from_bytes([0xA1; 32]);
        let k = PairKey::new([1; 32]);
        let t9 = now + Duration::from_secs(9);
        assert_eq!(
            h.authorize(&a, &k, &tag_for(&code, &a, &k), t9),
            AuthDecision::Accepted { first: true }
        );
        let t20 = now + Duration::from_secs(20);
        assert!(h.is_open(t20));
        assert_eq!(
            h.authorize(&a, &k, &tag_for(&code, &a, &k), t20),
            AuthDecision::Accepted { first: false }
        );
        let t40 = now + Duration::from_secs(40);
        assert_eq!(
            h.authorize(&a, &k, &tag_for(&code, &a, &k), t40),
            AuthDecision::Rejected(AuthResultCode::InviteExpired)
        );
    }

    #[test]
    fn concurrent_different_joiners_exactly_one_wins() {
        for round in 0..200 {
            let (h, code, now) = make(300);
            let h = Arc::new(h);
            let code = Arc::new(code);
            let barrier = Arc::new(std::sync::Barrier::new(4));
            let mut handles = Vec::new();
            for j in 0..4u8 {
                let (h, code, barrier) = (h.clone(), code.clone(), barrier.clone());
                handles.push(std::thread::spawn(move || {
                    let pk = PublicKey::from_bytes([j + 1; 32]);
                    let k = PairKey::new([j; 32]);
                    let tag = tag_for(&code, &pk, &k);
                    barrier.wait();
                    h.authorize(&pk, &k, &tag, now)
                }));
            }
            let results: Vec<_> = handles.into_iter().map(|t| t.join().unwrap()).collect();
            let wins = results
                .iter()
                .filter(|r| matches!(r, AuthDecision::Accepted { .. }))
                .count();
            let used = results
                .iter()
                .filter(|r| **r == AuthDecision::Rejected(AuthResultCode::InviteAlreadyUsed))
                .count();
            assert_eq!((wins, used), (1, 3), "round {round}: {results:?}");
        }
    }

    #[test]
    fn debug_is_redacted() {
        let (h, code, _) = make(300);
        let s = format!("{h:?} {code:?}");
        assert!(!s.contains("198.51") && !s.contains("2001"), "{s}");
        assert!(s.contains("REDACTED"));
    }
}
