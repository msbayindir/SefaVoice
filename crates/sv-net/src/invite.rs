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

// ---------------------------------------------------------------------------------------
// Yanıt kodu (iki yönlü davet, T010; T001-O1)
// ---------------------------------------------------------------------------------------

/// Yanıt kodu biçimi sürümü.
pub const RESPONSE_VERSION: u8 = 1;
/// Yanıt kodu metni öneki. Davet öneki ([`INVITE_TEXT_PREFIX`]) ile karışmaz: davet çözücüsü
/// `SVR1…` metnini, yanıt çözücüsü `SV1…` metnini reddeder (yanlış kutuya yapıştırma).
pub const RESPONSE_TEXT_PREFIX: &str = "SVR1";
/// Kabul edilen en uzun yanıt kodu metni (karakter, ayırıcılar dahil).
pub const MAX_RESPONSE_TEXT_LEN: usize = 512;
/// MAC alan ayırıcı etiketi (davet sırrı başka amaçla kullanılan HMAC'lerle karışmaz).
pub const RESPONSE_MAC_LABEL: &[u8] = b"SefaVoice-response-v1";
/// MAC uzunluğu (HMAC-SHA256, kırpılmaz).
pub const RESPONSE_MAC_LEN: usize = 32;
const RESP_FIXED_LEN: usize = 1 + SESSION_ID_LEN + PUBLIC_KEY_LEN + 1;
/// İkili yanıt kodunun azami uzunluğu (B).
pub const MAX_RESPONSE_BIN_LEN: usize =
    RESP_FIXED_LEN + MAX_CANDIDATES * MAX_CANDIDATE_LEN + RESPONSE_MAC_LEN;
const MAX_RESP_B32_LEN: usize = (MAX_RESPONSE_BIN_LEN * 8).div_ceil(5);
const MAX_RESP_BODY_LEN: usize = MAX_RESPONSE_BIN_LEN - RESPONSE_MAC_LEN;

/// İki yönlü davette katılımcının host'a ilettiği **yanıt kodu** (ADR-002 "Yanıt kodu
/// içeriği"; T001-O1).
///
/// ## İkili biçim v1
/// | Ofset | Uzunluk | Alan |
/// |---|---|---|
/// | 0 | 1 | sürüm = `1` |
/// | 1 | 16 | oturum kimliği (davetteki) |
/// | 17 | 32 | katılımcı Ed25519 açık anahtarı |
/// | 49 | 1 | aday sayısı `n`, `1..=8` |
/// | 50 | … | her aday: aile (`4`/`6`), adres (4/16 B), port (2 B BE); davetle aynı kurallar |
/// | son 32 | 32 | MAC |
///
/// ```text
/// MAC = HMAC-SHA256(key = davet_sırrı (16 B),
///                   msg = "SefaVoice-response-v1" ‖ PROTOCOL_MAJOR (1 B) ‖ host_pk (32 B)
///                         ‖ gövde (sürüm … son aday))
/// ```
/// Metin: `"SVR1"` + büyük harf base32 (dolgusuz). Çözücü davetle aynı toleransları
/// (boşluk/`-`, küçük harf) gösterir; uzunluk her şeyden önce denetlenir; panik yolu yoktur
/// (fuzz hedefi `response_code`).
///
/// **Güvenlik:** MAC davet sırrını bilmeyenin host'a aday enjekte etmesini (yansıtma: host'u
/// keyfi adrese paket göndermeye zorlama) ve başka bir anahtarı sokmasını engeller. MAC'i
/// geçen yanıt yalnızca (a) host'un hangi adresleri arayacağını ve (b) TLS'te iki rolde
/// sabitlenecek katılımcı anahtarını belirler; eşleşme kararı yine Auth + SAS'tır. Davet
/// sırrını ele geçiren saldırgan geçerli yanıt da üretebilir; bu, davetin kendisinin
/// çalınmasıyla aynı risktir (SAS karşılaştırması yakalar).
pub struct ResponseCode {
    session_id: SessionId,
    joiner_pk: PublicKey,
    candidates: CandidateList,
    mac: [u8; RESPONSE_MAC_LEN],
}

impl core::fmt::Debug for ResponseCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ResponseCode")
            .field("session_id", &self.session_id)
            .field("joiner_pk", &self.joiner_pk)
            .field("candidates", &self.candidates.len())
            .finish_non_exhaustive()
    }
}

fn put_candidates(put: &mut impl FnMut(&[u8]), candidates: &CandidateList) {
    for c in candidates.as_slice() {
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
}

fn read_candidates(r: &mut Reader<'_>, err: NetError) -> Result<CandidateList, NetError> {
    let count = usize::from(r.u8().map_err(|_| err)?);
    if count == 0 || count > MAX_CANDIDATES {
        return Err(err);
    }
    let mut candidates = CandidateList::new();
    for _ in 0..count {
        let ip = match r.u8().map_err(|_| err)? {
            FAMILY_V4 => {
                std::net::IpAddr::V4(std::net::Ipv4Addr::from(r.array::<4>().map_err(|_| err)?))
            }
            FAMILY_V6 => {
                std::net::IpAddr::V6(std::net::Ipv6Addr::from(r.array::<16>().map_err(|_| err)?))
            }
            _ => return Err(err),
        };
        let port = u16::from_be_bytes(r.array().map_err(|_| err)?);
        let c = Candidate::new(std::net::SocketAddr::new(ip, port)).map_err(|_| err)?;
        candidates.push(c).map_err(|_| err)?;
    }
    Ok(candidates)
}

/// Metni ayırıcısız, büyük harfli sabit tampona alır ve öneki ayırır; base32'yi çözer.
fn decode_text_b32<const T: usize, const B: usize>(
    text: &str,
    prefix: &str,
    max_b32: usize,
    out: &mut [u8; B],
    err: NetError,
) -> Result<usize, NetError> {
    if text.len() > T {
        return Err(err);
    }
    let mut norm = Zeroizing::new([0u8; T]);
    let mut n = 0usize;
    for b in text.bytes() {
        if b.is_ascii_whitespace() || b == b'-' {
            continue;
        }
        let Some(slot) = norm.get_mut(n) else {
            return Err(err);
        };
        *slot = b.to_ascii_uppercase();
        n = n.saturating_add(1);
    }
    let norm_s = norm.get(..n).ok_or(err)?;
    let b32 = norm_s.strip_prefix(prefix.as_bytes()).ok_or(err)?;
    if b32.len() > max_b32 {
        return Err(err);
    }
    let enc = data_encoding::BASE32_NOPAD;
    let bin_len = enc.decode_len(b32.len()).map_err(|_| err)?;
    let dst = out.get_mut(..bin_len).ok_or(err)?;
    enc.decode_mut(b32, dst).map_err(|_| err)
}

impl ResponseCode {
    /// Oturum kimliği.
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }
    /// Katılımcının açık anahtarı (host bunu iki rolde TLS'te sabitler).
    pub fn joiner_public_key(&self) -> PublicKey {
        self.joiner_pk
    }
    /// Katılımcının adres adayları (yalnız MAC doğrulandıktan sonra kullanılmalı).
    pub fn candidates(&self) -> &CandidateList {
        &self.candidates
    }

    fn encode_body(
        session_id: &SessionId,
        joiner_pk: &PublicKey,
        candidates: &CandidateList,
        out: &mut [u8; MAX_RESP_BODY_LEN],
    ) -> usize {
        let mut pos = 0usize;
        let mut put = |bytes: &[u8]| {
            if let Some(dst) = out.get_mut(pos..pos.saturating_add(bytes.len())) {
                dst.copy_from_slice(bytes);
            }
            pos = pos.saturating_add(bytes.len());
        };
        put(&[RESPONSE_VERSION]);
        put(session_id.as_bytes());
        put(joiner_pk.as_bytes());
        put(&[u8::try_from(candidates.len()).unwrap_or(0)]);
        put_candidates(&mut put, candidates);
        pos
    }

    fn mac_key(secret: &InviteSecret) -> ring::hmac::Key {
        ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.expose())
    }

    fn mac_context(secret: &InviteSecret, host_pk: &PublicKey, body: &[u8]) -> ring::hmac::Context {
        let mut ctx = ring::hmac::Context::with_key(&Self::mac_key(secret));
        ctx.update(RESPONSE_MAC_LABEL);
        ctx.update(&[sv_core::net::PROTOCOL_MAJOR]);
        ctx.update(host_pk.as_bytes());
        ctx.update(body);
        ctx
    }

    /// Katılımcı: davetten yanıt kodu üretir. `candidates` 1..=8 aday olmalı (boşsa
    /// [`NetError::InvalidResponse`]). Dönen metin sır değildir ama IP içerir: loglanmaz.
    pub fn create(
        invite: &InviteCode,
        joiner_pk: PublicKey,
        candidates: &CandidateList,
    ) -> Result<SecretString, NetError> {
        if candidates.is_empty() {
            return Err(NetError::InvalidResponse);
        }
        let mut bin = [0u8; MAX_RESPONSE_BIN_LEN];
        let mut body = [0u8; MAX_RESP_BODY_LEN];
        let n = Self::encode_body(invite.session_id(), &joiner_pk, candidates, &mut body);
        let body = body.get(..n).ok_or(NetError::InvalidResponse)?;
        let tag = Self::mac_context(invite.secret(), &invite.host_public_key(), body).sign();
        let total = n.saturating_add(RESPONSE_MAC_LEN);
        let (b, m) = bin
            .get_mut(..total)
            .ok_or(NetError::InvalidResponse)?
            .split_at_mut(n);
        b.copy_from_slice(body);
        m.copy_from_slice(tag.as_ref().get(..RESPONSE_MAC_LEN).unwrap_or(&[0; 32]));
        let enc = data_encoding::BASE32_NOPAD;
        let src = bin.get(..total).ok_or(NetError::InvalidResponse)?;
        let mut text = String::with_capacity(RESPONSE_TEXT_PREFIX.len() + enc.encode_len(total));
        text.push_str(RESPONSE_TEXT_PREFIX);
        enc.encode_append(src, &mut text);
        Ok(SecretString::new(text))
    }

    /// Metni çözer (yalnız yapı; MAC [`HostInvite::accept_response`]'ta doğrulanır).
    pub fn decode(text: &str) -> Result<Self, NetError> {
        let mut bin = [0u8; MAX_RESPONSE_BIN_LEN];
        let n = decode_text_b32::<MAX_RESPONSE_TEXT_LEN, MAX_RESPONSE_BIN_LEN>(
            text,
            RESPONSE_TEXT_PREFIX,
            MAX_RESP_B32_LEN,
            &mut bin,
            NetError::InvalidResponse,
        )?;
        Self::decode_binary(bin.get(..n).ok_or(NetError::InvalidResponse)?)
    }

    /// İkili yanıt kodu çözücüsü (fuzz hedefi). Yalnız yapıyı denetler.
    pub fn decode_binary(bin: &[u8]) -> Result<Self, NetError> {
        let err = NetError::InvalidResponse;
        if bin.len() > MAX_RESPONSE_BIN_LEN || bin.len() < RESP_FIXED_LEN + RESPONSE_MAC_LEN {
            return Err(err);
        }
        let (body, mac) = bin.split_at(bin.len().saturating_sub(RESPONSE_MAC_LEN));
        let mut r = Reader(body);
        if r.u8().map_err(|_| err)? != RESPONSE_VERSION {
            return Err(err);
        }
        let session_id = SessionId::from_bytes(r.array().map_err(|_| err)?);
        let joiner_pk = PublicKey::from_bytes(r.array().map_err(|_| err)?);
        let candidates = read_candidates(&mut r, err)?;
        if !r.0.is_empty() {
            return Err(err);
        }
        let mut m = [0u8; RESPONSE_MAC_LEN];
        if mac.len() != RESPONSE_MAC_LEN {
            return Err(err);
        }
        m.copy_from_slice(mac);
        Ok(Self {
            session_id,
            joiner_pk,
            candidates,
            mac: m,
        })
    }

    /// MAC'i sabit-zamanlı doğrular (`ring::hmac::verify`).
    fn verify(&self, secret: &InviteSecret, host_pk: &PublicKey) -> bool {
        let mut body = [0u8; MAX_RESP_BODY_LEN];
        let n = Self::encode_body(
            &self.session_id,
            &self.joiner_pk,
            &self.candidates,
            &mut body,
        );
        let Some(body) = body.get(..n) else {
            return false;
        };
        let mut msg =
            Vec::with_capacity(RESPONSE_MAC_LABEL.len() + 1 + PUBLIC_KEY_LEN + body.len());
        msg.extend_from_slice(RESPONSE_MAC_LABEL);
        msg.push(sv_core::net::PROTOCOL_MAJOR);
        msg.extend_from_slice(host_pk.as_bytes());
        msg.extend_from_slice(body);
        ring::hmac::verify(&Self::mac_key(secret), &msg, &self.mac).is_ok()
    }
}

// ---------------------------------------------------------------------------------------
// Adres kodu (T016-C)
// ---------------------------------------------------------------------------------------

/// Adres kodu biçimi sürümü.
pub const ADDRESS_VERSION: u8 = 1;
/// Adres kodu metni öneki. Davet (`SV1`) ve yanıt (`SVR1`) önekleriyle karışmaz: davet ve
/// yanıt çözücüleri `SVA1…` metnini, adres kodu çözücüsü onların metnini reddeder (yanlış
/// kutuya yapıştırmada açık hata: [`AddressCodeError`]).
pub const ADDRESS_TEXT_PREFIX: &str = "SVA1";
/// Kabul edilen en uzun adres kodu metni (karakter, ayırıcılar dahil).
pub const MAX_ADDRESS_TEXT_LEN: usize = 512;
const ADDR_FIXED_LEN: usize = 1 + 1;
/// İkili adres kodunun azami uzunluğu (B).
pub const MAX_ADDRESS_BIN_LEN: usize =
    ADDR_FIXED_LEN + MAX_CANDIDATES * MAX_CANDIDATE_LEN + CHECKSUM_LEN;
const MAX_ADDR_B32_LEN: usize = (MAX_ADDRESS_BIN_LEN * 8).div_ceil(5);

/// Yapıştırılan bir kodun türü (öneke göre; içerik çözülmeden).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeKind {
    /// Davet kodu (`SV1…`).
    Invite,
    /// Yanıt kodu (`SVR1…`).
    Response,
    /// Adres kodu (`SVA1…`).
    Address,
}

/// Metnin hangi kod türüne benzediği (davet çözücüsüyle aynı tolerans: baştaki boşluk/`-`
/// atlanır, büyük/küçük harf duyarsız). Yalnız ilk birkaç anlamlı karaktere bakar; uzunluk
/// sınırını aşan metin `None`. Kodun geçerli olduğunu **söylemez**.
pub fn code_kind(text: &str) -> Option<CodeKind> {
    if text.len() > MAX_ADDRESS_TEXT_LEN.max(MAX_INVITE_TEXT_LEN) {
        return None;
    }
    let mut head = [0u8; 4];
    let mut n = 0usize;
    for b in text.bytes() {
        if b.is_ascii_whitespace() || b == b'-' {
            continue;
        }
        let Some(slot) = head.get_mut(n) else {
            break;
        };
        *slot = b.to_ascii_uppercase();
        n = n.saturating_add(1);
    }
    let head = head.get(..n).unwrap_or(&[]);
    if head.starts_with(ADDRESS_TEXT_PREFIX.as_bytes()) {
        Some(CodeKind::Address)
    } else if head.starts_with(RESPONSE_TEXT_PREFIX.as_bytes()) {
        Some(CodeKind::Response)
    } else if head.starts_with(INVITE_TEXT_PREFIX.as_bytes()) {
        Some(CodeKind::Invite)
    } else {
        None
    }
}

/// Adres kodu çözme hatası (adres içermez; hangi denetimin kaldığı ayırt edilmez).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressCodeError {
    /// Biçim, uzunluk, sürüm, sağlama ya da aday kuralı uymuyor.
    Invalid,
    /// Metin bir davet kodu (yanlış kutu).
    IsInvite,
    /// Metin bir yanıt kodu (yanlış kutu).
    IsResponse,
}

/// T016-C **adres kodu**: eşleşmiş arama hiçbir kayıtlı adrese ulaşamazsa (ör. modemin dış
/// adresi değişti ve karşı NAT kısıtlı) bir tarafın ürettiği, **yalnız o tarafın güncel
/// adres adaylarını** taşıyan kısa kod.
///
/// ## İkili biçim v1
/// | Ofset | Uzunluk | Alan |
/// |---|---|---|
/// | 0 | 1 | sürüm = `1` |
/// | 1 | 1 | aday sayısı `n`, `1..=8` |
/// | 2 | … | her aday: aile (`4`/`6`), adres (4/16 B), port (2 B BE); davetle aynı kurallar |
/// | son 4 | 4 | sağlama: SHA-256(önceki tüm baytlar) ilk 4 baytı (davetle aynı) |
///
/// Metin: `"SVA1"` + büyük harf base32 (dolgusuz). Çözücü davetle aynı toleransları gösterir;
/// uzunluk her şeyden önce denetlenir, sabit tamponla çalışır, panik yolu yoktur (fuzz hedefi
/// `response_code` bu çözücüyü de sınar).
///
/// **Güvenlik:** kod **bilerek kimliksizdir** (anahtar, sır, MAC yok; yeni kriptografi yok).
/// Sağlama yalnız kopyalama hatasını yakalar. Kodu kim üretmiş olursa olsun bağlantı ancak
/// sabitlenmiş anahtarla TLS el sıkışması tamamlanırsa kurulur; sahte kod en çok kullanıcının
/// başlattığı tek aramada birkaç adrese QUIC Initial gönderdirebilir (sınırlar oturum
/// katmanında). Metin sır değildir ama IP içerir: loglanmaz (`Debug` yalnız aday sayısı).
pub struct AddressCode {
    candidates: CandidateList,
}

impl core::fmt::Debug for AddressCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AddressCode")
            .field("candidates", &self.candidates.len())
            .finish()
    }
}

impl AddressCode {
    /// Adres adayları (güvenilmeyen; oturum katmanı süzer).
    pub fn candidates(&self) -> &CandidateList {
        &self.candidates
    }

    fn encode_binary(candidates: &CandidateList, out: &mut [u8; MAX_ADDRESS_BIN_LEN]) -> usize {
        let mut pos = 0usize;
        let mut put = |bytes: &[u8]| {
            if let Some(dst) = out.get_mut(pos..pos.saturating_add(bytes.len())) {
                dst.copy_from_slice(bytes);
            }
            pos = pos.saturating_add(bytes.len());
        };
        put(&[ADDRESS_VERSION]);
        put(&[u8::try_from(candidates.len()).unwrap_or(0)]);
        put_candidates(&mut put, candidates);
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

    /// Adaylardan paylaşılabilir metin üretir. `candidates` 1..=8 aday olmalı (boşsa
    /// [`AddressCodeError::Invalid`]). Dönen metin sır değildir ama IP içerir: loglanmaz.
    pub fn create(candidates: &CandidateList) -> Result<SecretString, AddressCodeError> {
        if candidates.is_empty() {
            return Err(AddressCodeError::Invalid);
        }
        let mut bin = [0u8; MAX_ADDRESS_BIN_LEN];
        let n = Self::encode_binary(candidates, &mut bin);
        let enc = data_encoding::BASE32_NOPAD;
        let src = bin.get(..n).ok_or(AddressCodeError::Invalid)?;
        let mut text = String::with_capacity(ADDRESS_TEXT_PREFIX.len() + enc.encode_len(n));
        text.push_str(ADDRESS_TEXT_PREFIX);
        enc.encode_append(src, &mut text);
        Ok(SecretString::new(text))
    }

    /// Metni çözer. Davet ya da yanıt kodu yapıştırıldıysa ayrı hata (yanlış kutu).
    pub fn decode(text: &str) -> Result<Self, AddressCodeError> {
        if text.len() > MAX_ADDRESS_TEXT_LEN {
            return Err(AddressCodeError::Invalid);
        }
        match code_kind(text) {
            Some(CodeKind::Address) => {}
            Some(CodeKind::Invite) => return Err(AddressCodeError::IsInvite),
            Some(CodeKind::Response) => return Err(AddressCodeError::IsResponse),
            None => return Err(AddressCodeError::Invalid),
        }
        let mut bin = [0u8; MAX_ADDRESS_BIN_LEN];
        let n = decode_text_b32::<MAX_ADDRESS_TEXT_LEN, MAX_ADDRESS_BIN_LEN>(
            text,
            ADDRESS_TEXT_PREFIX,
            MAX_ADDR_B32_LEN,
            &mut bin,
            NetError::InvalidInvite,
        )
        .map_err(|_| AddressCodeError::Invalid)?;
        Self::decode_binary(bin.get(..n).ok_or(AddressCodeError::Invalid)?)
    }

    /// İkili adres kodu çözücüsü (fuzz hedefi): uzunluk, sağlama, sürüm, aday sayısı
    /// (`1..=8`), aile, port ≠ 0 ve `Candidate` kuralları; artık bayt kabul edilmez.
    pub fn decode_binary(bin: &[u8]) -> Result<Self, AddressCodeError> {
        let err = AddressCodeError::Invalid;
        if bin.len() > MAX_ADDRESS_BIN_LEN || bin.len() < ADDR_FIXED_LEN + CHECKSUM_LEN {
            return Err(err);
        }
        let body_len = bin.len().saturating_sub(CHECKSUM_LEN);
        let (body, sum) = bin.split_at(body_len);
        let digest = ring::digest::digest(&ring::digest::SHA256, body);
        if digest.as_ref().get(..CHECKSUM_LEN) != Some(sum) {
            return Err(err);
        }
        let mut r = Reader(body);
        if r.u8().map_err(|_| err)? != ADDRESS_VERSION {
            return Err(err);
        }
        let candidates = read_candidates(&mut r, NetError::InvalidInvite).map_err(|_| err)?;
        if !r.0.is_empty() {
            return Err(err);
        }
        Ok(Self { candidates })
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
    /// İki yönlü davet: MAC'i doğrulanmış yanıt kodundaki katılımcı anahtarı. Ayarlıysa
    /// sunucu rolündeki doğrulayıcı yalnız bu anahtarı kabul eder (iki rolde sabitleme).
    expected_joiner: Option<PublicKey>,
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
                expected_joiner: None,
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

    /// Host açık anahtarı.
    pub fn host_public_key(&self) -> PublicKey {
        self.host_pk
    }

    /// Yanıt kodu kabul edildiyse katılımcının anahtarı (iki yönlü davet).
    pub fn expected_joiner(&self) -> Option<PublicKey> {
        self.lock().expected_joiner
    }

    /// İki yönlü davet: katılımcının yanıt kodunu doğrular ve kabul eder (T010).
    ///
    /// Denetimler (tek kilit altında): davet etkin ve süresi dolmamış; oturum kimliği bu
    /// davetinki; katılımcı anahtarı host'unki değil; MAC (davet sırrıyla) geçerli; davet
    /// başka bir anahtara bağlanmamış. Hata ayrıntısı verilmez ([`NetError::InvalidResponse`];
    /// başka anahtara bağlıysa `AuthRejected(InviteAlreadyUsed)`, süre/iptal
    /// [`NetError::InviteExpired`]). Başarıda katılımcı anahtarı beklenen anahtar olur: bundan
    /// sonra sunucu rolünde yalnız bu anahtar TLS'i tamamlar. Davet henüz bağlanmamışsa yeni
    /// bir yanıt öncekinin yerini alabilir (yanlış yapıştırmayı düzeltme).
    pub fn accept_response(&self, resp: &ResponseCode, now: Instant) -> Result<(), NetError> {
        let mut s = self.lock();
        if s.status != Status::Active || now > self.deadline(&s) {
            return Err(NetError::InviteExpired);
        }
        if resp.session_id().as_bytes() != self.session_id.as_bytes()
            || keys_equal(&resp.joiner_public_key(), &self.host_pk)
            || !resp.verify(&self.secret, &self.host_pk)
        {
            return Err(NetError::InvalidResponse);
        }
        if let Some((bound, _)) = s.bound
            && !keys_equal(&bound, &resp.joiner_public_key())
        {
            return Err(NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed));
        }
        s.expected_joiner = Some(resp.joiner_public_key());
        Ok(())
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
        if let Some(exp) = s.expected_joiner
            && !keys_equal(&exp, joiner_pk)
        {
            // Savunma derinliği: doğrulayıcı başka anahtarı TLS'te zaten reddeder.
            return AuthDecision::Rejected(AuthResultCode::InviteAlreadyUsed);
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

    // --- Yanıt kodu (T010, iki yönlü davet) ---

    fn joiner_cands() -> CandidateList {
        let mut l = CandidateList::new();
        l.push(Candidate::new("203.0.113.9:51000".parse().unwrap()).unwrap())
            .unwrap();
        l.push(Candidate::new("192.168.1.20:51000".parse().unwrap()).unwrap())
            .unwrap();
        l
    }

    const JOINER: [u8; 32] = [0x77; 32];

    fn response(code: &InviteCode) -> ResponseCode {
        let text =
            ResponseCode::create(code, PublicKey::from_bytes(JOINER), &joiner_cands()).unwrap();
        assert!(text.expose().starts_with(RESPONSE_TEXT_PREFIX));
        assert!(text.expose().len() <= MAX_RESPONSE_TEXT_LEN);
        ResponseCode::decode(text.expose()).unwrap()
    }

    #[test]
    fn response_roundtrip_and_accept() {
        let (h, code, now) = make(300);
        let r = response(&code);
        assert_eq!(r.session_id().as_bytes(), code.session_id().as_bytes());
        assert_eq!(r.joiner_public_key().as_bytes(), &JOINER);
        assert_eq!(r.candidates().as_slice(), joiner_cands().as_slice());
        assert!(h.expected_joiner().is_none());
        h.accept_response(&r, now).unwrap();
        assert_eq!(h.expected_joiner().map(|k| *k.as_bytes()), Some(JOINER));
    }

    #[test]
    fn response_text_tolerates_separators_and_case() {
        let (h, code, now) = make(300);
        let text =
            ResponseCode::create(&code, PublicKey::from_bytes(JOINER), &joiner_cands()).unwrap();
        let mut messy = String::new();
        for (i, ch) in text.expose().chars().enumerate() {
            if i > 0 && i % 5 == 0 {
                messy.push(if i % 2 == 0 { '-' } else { ' ' });
            }
            messy.push(ch.to_ascii_lowercase());
        }
        let r = ResponseCode::decode(&messy).unwrap();
        h.accept_response(&r, now).unwrap();
    }

    #[test]
    fn response_with_wrong_secret_or_host_is_rejected() {
        let (h, _code, now) = make(300);
        // Başka davetin (farklı sır, aynı host) yanıtı: oturum kimliği de farklı.
        let (_h2, other, _) = make(300);
        let r = response(&other);
        assert_eq!(h.accept_response(&r, now), Err(NetError::InvalidResponse));
        assert!(h.expected_joiner().is_none());
    }

    /// DÜŞÜK-4: MAC host anahtarını bağlar. Aynı sır ve aynı oturum kimliğiyle, ama farklı
    /// host anahtarıyla kurulmuş davet yanıtı reddeder (yanıt başka bir host'a aktarılamaz).
    #[test]
    fn response_mac_binds_host_key() {
        let (h, code, now) = make(300);
        let r = response(&code);
        assert!(r.verify(&h.secret, &h.host_pk));
        let other_host = PublicKey::from_bytes([0x42; 32]);
        assert!(!r.verify(&h.secret, &other_host));
        let twin = HostInvite {
            session_id: h.session_id,
            host_pk: other_host,
            secret: InviteSecret::new(*h.secret.expose()),
            expires: h.expires,
            state: Mutex::new(State {
                status: Status::Active,
                bound: None,
                failures: 0,
                expected_joiner: None,
            }),
        };
        assert_eq!(
            twin.accept_response(&r, now),
            Err(NetError::InvalidResponse)
        );
        assert!(twin.expected_joiner().is_none());
        // Asıl davet aynı yanıtı kabul eder.
        h.accept_response(&r, now).unwrap();
    }

    #[test]
    fn response_tampering_breaks_mac() {
        let (h, code, now) = make(300);
        let text =
            ResponseCode::create(&code, PublicKey::from_bytes(JOINER), &joiner_cands()).unwrap();
        let b32 = text.expose().strip_prefix(RESPONSE_TEXT_PREFIX).unwrap();
        let bin = data_encoding::BASE32_NOPAD.decode(b32.as_bytes()).unwrap();
        let mut rejected = 0usize;
        for i in 0..bin.len() {
            for bit in [0x01u8, 0x80] {
                let mut t = bin.clone();
                t[i] ^= bit;
                match ResponseCode::decode_binary(&t) {
                    Err(_) => rejected += 1,
                    Ok(r) => {
                        assert!(h.accept_response(&r, now).is_err(), "byte {i} bit {bit:#x}");
                        rejected += 1;
                    }
                }
            }
        }
        assert_eq!(rejected, bin.len() * 2);
        assert!(h.expected_joiner().is_none());
    }

    #[test]
    fn response_with_host_key_as_joiner_is_rejected() {
        let (h, code, now) = make(300);
        let text = ResponseCode::create(&code, code.host_public_key(), &joiner_cands()).unwrap();
        let r = ResponseCode::decode(text.expose()).unwrap();
        assert_eq!(h.accept_response(&r, now), Err(NetError::InvalidResponse));
    }

    #[test]
    fn response_after_expiry_or_revoke_is_rejected() {
        let (h, code, now) = make(10);
        let r = response(&code);
        assert_eq!(
            h.accept_response(&r, now + Duration::from_secs(11)),
            Err(NetError::InviteExpired)
        );
        h.revoke();
        assert_eq!(h.accept_response(&r, now), Err(NetError::InviteExpired));
    }

    #[test]
    fn expected_joiner_restricts_authorize() {
        let (h, code, now) = make(300);
        h.accept_response(&response(&code), now).unwrap();
        let other = PublicKey::from_bytes([0x55; 32]);
        let k = PairKey::new([1; 32]);
        let tag = tag_for(&code, &other, &k);
        assert_eq!(
            h.authorize(&other, &k, &tag, now),
            AuthDecision::Rejected(AuthResultCode::InviteAlreadyUsed)
        );
        let joiner = PublicKey::from_bytes(JOINER);
        let tag = tag_for(&code, &joiner, &k);
        assert_eq!(
            h.authorize(&joiner, &k, &tag, now),
            AuthDecision::Accepted { first: true }
        );
        // Bağlandıktan sonra başka anahtarın yanıtı kabul edilmez.
        let text = ResponseCode::create(&code, other, &joiner_cands()).unwrap();
        let r2 = ResponseCode::decode(text.expose()).unwrap();
        assert_eq!(
            h.accept_response(&r2, now),
            Err(NetError::AuthRejected(AuthResultCode::InviteAlreadyUsed))
        );
    }

    #[test]
    fn response_replaceable_before_binding() {
        let (h, code, now) = make(300);
        let other = PublicKey::from_bytes([0x55; 32]);
        let t1 = ResponseCode::create(&code, other, &joiner_cands()).unwrap();
        h.accept_response(&ResponseCode::decode(t1.expose()).unwrap(), now)
            .unwrap();
        h.accept_response(&response(&code), now).unwrap();
        assert_eq!(h.expected_joiner().map(|k| *k.as_bytes()), Some(JOINER));
    }

    #[test]
    fn response_decode_rejects_bad_shapes() {
        let (_h, code, _) = make(300);
        assert!(
            ResponseCode::create(&code, PublicKey::from_bytes(JOINER), &CandidateList::new())
                .is_err()
        );
        for bad in [
            "",
            "SVR1",
            "SVI1AAAA",
            "SVR1!!!!",
            &"A".repeat(MAX_RESPONSE_TEXT_LEN + 1),
        ] {
            assert_eq!(
                ResponseCode::decode(bad).err(),
                Some(NetError::InvalidResponse),
                "{bad:.20}"
            );
        }
        // Davet metni yanıt olarak yapıştırılırsa reddedilir (ve tersi).
        assert!(ResponseCode::decode(code.encode().expose()).is_err());
        let r =
            ResponseCode::create(&code, PublicKey::from_bytes(JOINER), &joiner_cands()).unwrap();
        assert!(InviteCode::decode(r.expose()).is_err());
        // Sıfır aday, fazla aday, bilinmeyen aile, sürüm, artık bayt.
        let b32 = r.expose().strip_prefix(RESPONSE_TEXT_PREFIX).unwrap();
        let bin = data_encoding::BASE32_NOPAD.decode(b32.as_bytes()).unwrap();
        let count_at = 1 + 16 + 32;
        for (idx, val) in [
            (0usize, 2u8),
            (count_at, 0),
            (count_at, 9),
            (count_at + 1, 7),
        ] {
            let mut t = bin.clone();
            t[idx] = val;
            assert!(
                ResponseCode::decode_binary(&t).is_err(),
                "idx {idx} val {val}"
            );
        }
        let mut longer = bin.clone();
        longer.insert(count_at + 1 + 7, 0);
        assert!(ResponseCode::decode_binary(&longer).is_err());
        for n in 0..bin.len() {
            assert!(
                ResponseCode::decode_binary(&bin[..n]).is_err(),
                "prefix {n}"
            );
        }
    }

    #[test]
    fn response_debug_is_redacted() {
        let (_h, code, _) = make(300);
        let r = response(&code);
        let s = format!("{r:?}");
        assert!(!s.contains("203.0") && !s.contains("192.168"), "{s}");
    }

    // --- T016-C adres kodu -------------------------------------------------------------

    fn addr_cands(n: usize) -> CandidateList {
        let mut l = CandidateList::new();
        for i in 0..n {
            let a = if i % 2 == 0 {
                format!("203.0.113.{}:{}", i + 1, 47820 + i)
            } else {
                format!("[2001:db8::{}]:{}", i + 1, 47820 + i)
            };
            l.push(Candidate::new(a.parse().unwrap()).unwrap()).unwrap();
        }
        l
    }

    fn addr_list(c: &AddressCode) -> Vec<std::net::SocketAddr> {
        c.candidates()
            .as_slice()
            .iter()
            .map(Candidate::socket_addr)
            .collect()
    }

    #[test]
    fn address_code_round_trip_all_sizes() {
        for n in 1..=MAX_CANDIDATES {
            let list = addr_cands(n);
            let text = AddressCode::create(&list).unwrap();
            assert!(text.expose().starts_with(ADDRESS_TEXT_PREFIX));
            assert!(text.expose().len() <= MAX_ADDRESS_TEXT_LEN);
            assert_eq!(code_kind(text.expose()), Some(CodeKind::Address));
            let back = AddressCode::decode(text.expose()).unwrap();
            let want: Vec<_> = list.as_slice().iter().map(Candidate::socket_addr).collect();
            assert_eq!(addr_list(&back), want, "n={n}");
            // Davet çözücüsüyle aynı toleranslar: küçük harf, boşluk, tire.
            let messy: String = text
                .expose()
                .to_ascii_lowercase()
                .chars()
                .enumerate()
                .flat_map(|(i, c)| {
                    if i % 5 == 4 {
                        vec![c, '-', ' ']
                    } else {
                        vec![c]
                    }
                })
                .collect();
            assert_eq!(
                addr_list(&AddressCode::decode(&format!("  {messy}\n")).unwrap()),
                want
            );
        }
        assert_eq!(
            AddressCode::create(&CandidateList::new()).err(),
            Some(AddressCodeError::Invalid)
        );
    }

    /// Yanlış kutuya yapıştırma: üç kod türü birbirini açık hatayla reddeder.
    #[test]
    fn address_code_wrong_kind_is_a_distinct_error_both_ways() {
        let (_h, invite, _) = make(300);
        let inv_text = invite.encode();
        let resp_text =
            ResponseCode::create(&invite, PublicKey::from_bytes(JOINER), &joiner_cands()).unwrap();
        let addr_text = AddressCode::create(&addr_cands(2)).unwrap();
        assert_eq!(code_kind(inv_text.expose()), Some(CodeKind::Invite));
        assert_eq!(code_kind(resp_text.expose()), Some(CodeKind::Response));
        assert_eq!(code_kind(&format!(" sva1{}", "a")), Some(CodeKind::Address));
        assert_eq!(code_kind("hello"), None);
        assert_eq!(code_kind(""), None);
        assert_eq!(
            AddressCode::decode(inv_text.expose()).err(),
            Some(AddressCodeError::IsInvite)
        );
        assert_eq!(
            AddressCode::decode(resp_text.expose()).err(),
            Some(AddressCodeError::IsResponse)
        );
        assert_eq!(
            InviteCode::decode(addr_text.expose()).err(),
            Some(NetError::InvalidInvite)
        );
        assert_eq!(
            ResponseCode::decode(addr_text.expose()).err(),
            Some(NetError::InvalidResponse)
        );
    }

    /// Bozuk/aşırı büyük kod: uzunluk her şeyden önce; tek bit değişimi sağlamada kalır;
    /// sıfır/fazla aday, bilinmeyen aile, port 0, sürüm, artık bayt, her kısa önek reddedilir.
    #[test]
    fn address_code_rejects_corrupted_and_oversized() {
        let text = AddressCode::create(&addr_cands(3)).unwrap();
        for bad in [
            String::new(),
            "SVA1".to_owned(),
            "SVA1!!!!".to_owned(),
            format!("SVA1{}", "A".repeat(MAX_ADDRESS_TEXT_LEN)),
            format!("{} ", text.expose()).repeat(3),
            "x".repeat(10_000),
        ] {
            assert_eq!(
                AddressCode::decode(&bad).err(),
                Some(AddressCodeError::Invalid),
                "{bad:.24}"
            );
        }
        // Metinde tek karakter değişimi: sağlama ya da base32 yakalar.
        let t = text.expose();
        for i in ADDRESS_TEXT_PREFIX.len()..t.len() {
            let mut b = t.as_bytes().to_vec();
            b[i] = if b[i] == b'A' { b'B' } else { b'A' };
            let s = String::from_utf8(b).unwrap();
            assert!(AddressCode::decode(&s).is_err(), "pos {i}");
        }
        let b32 = t.strip_prefix(ADDRESS_TEXT_PREFIX).unwrap();
        let bin = data_encoding::BASE32_NOPAD.decode(b32.as_bytes()).unwrap();
        assert!(AddressCode::decode_binary(&bin).is_ok());
        // Gövde alanlarını değiştirip sağlamayı yeniden hesapla: yapı denetimleri.
        let resum = |mut body: Vec<u8>| {
            let d = ring::digest::digest(&ring::digest::SHA256, &body);
            body.extend_from_slice(&d.as_ref()[..CHECKSUM_LEN]);
            body
        };
        let body = bin[..bin.len() - CHECKSUM_LEN].to_vec();
        assert!(AddressCode::decode_binary(&resum(body.clone())).is_ok());
        // 1+1+(1+4+2)=9: ilk aday IPv4, portu bayt 7..9.
        for (idx, val) in [(0usize, 2u8), (1, 0), (1, 9), (1, 4), (2, 5), (7, 0)] {
            let mut b = body.clone();
            b[idx] = val;
            if idx == 7 {
                b[8] = 0;
            }
            assert!(
                AddressCode::decode_binary(&resum(b)).is_err(),
                "idx {idx} val {val}"
            );
        }
        let mut longer = body.clone();
        longer.push(0);
        assert!(AddressCode::decode_binary(&resum(longer)).is_err());
        for n in 0..bin.len() {
            assert!(AddressCode::decode_binary(&bin[..n]).is_err(), "prefix {n}");
        }
        assert!(AddressCode::decode_binary(&[0u8; MAX_ADDRESS_BIN_LEN + 1]).is_err());
        // En büyük geçerli kod sınırın içinde.
        let max = AddressCode::create(&addr_cands(MAX_CANDIDATES)).unwrap();
        assert!(max.expose().len() <= MAX_ADDRESS_TEXT_LEN);
        let b = data_encoding::BASE32_NOPAD
            .decode(&max.expose().as_bytes()[ADDRESS_TEXT_PREFIX.len()..])
            .unwrap();
        assert!(b.len() <= MAX_ADDRESS_BIN_LEN);
    }

    /// T016-C: sabit vektör (fuzz tohumu `fuzz/seeds/response_code/address` ile aynı metin;
    /// biçim değişirse tohum da yenilenmeli).
    #[test]
    fn address_code_fixed_vector() {
        let text = "SVA1AEBQJSYAOEZLW7YEYCUACTN3P4DCAAINXAAAAAAAAAAAAAAAAAAADO37JOYA53I";
        let c = AddressCode::decode(text).unwrap();
        let got: Vec<std::net::SocketAddr> = c
            .candidates()
            .as_slice()
            .iter()
            .map(Candidate::socket_addr)
            .collect();
        let want: Vec<std::net::SocketAddr> = [
            "203.0.113.50:47999",
            "192.168.1.77:47999",
            "[2001:db8::1]:47999",
        ]
        .iter()
        .map(|a| a.parse().unwrap())
        .collect();
        assert_eq!(got, want);
        assert_eq!(AddressCode::create(c.candidates()).unwrap().expose(), text);
        // Küçük harf ve ayraçlarla yapıştırılsa da (davetle aynı tolerans).
        let lower = text.to_ascii_lowercase();
        assert!(AddressCode::decode(&lower).is_ok());
    }

    #[test]
    fn address_code_debug_is_redacted() {
        let text = AddressCode::create(&addr_cands(2)).unwrap();
        let c = AddressCode::decode(text.expose()).unwrap();
        let s = format!("{c:?} {:?} {text:?}", AddressCodeError::Invalid);
        assert!(!s.contains("203.0") && !s.contains("2001:db8"), "{s}");
        assert!(!s.contains(ADDRESS_TEXT_PREFIX), "{s}");
    }
}
