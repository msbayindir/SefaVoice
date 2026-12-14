//! Asgari STUN istemcisi kodlayıcısı/ayrıştırıcısı (RFC 5389 Binding; T010).
//!
//! Yalnız **Binding isteği** (özniteliksiz, 20 B) üretilir ve **Binding başarı yanıtından**
//! yalnız `XOR-MAPPED-ADDRESS` okunur. Kimlik doğrulama (`MESSAGE-INTEGRITY`), `FINGERPRINT`,
//! TURN, ICE yoktur. Yanıt **güvenilmeyen girdidir**: her alan sınır denetimlidir, panik
//! yolu yoktur (fuzz hedefi `stun_response`), sonuç yalnızca bir adres adayı üretir — eşin
//! kim olduğuna anahtar karar verir (SECURITY §6).
//!
//! ```text
//! İstek:  type 0x0001 | length 0 | magic cookie 0x2112A442 | transaction id (12 B)
//! Yanıt:  type 0x0101 | length L (4'ün katı, = toplam − 20) | cookie | aynı transaction id
//!         öznitelikler: type (2) | length (2) | değer (4'e dolgulu)
//! XOR-MAPPED-ADDRESS (0x0020): 0x00 | aile (1 = IPv4, 2 = IPv6) | port ⊕ (cookie >> 16)
//!                              | adres ⊕ cookie (IPv4) ya da adres ⊕ (cookie ‖ txid) (IPv6)
//! ```
//!
//! Ret kuralları (hepsi [`StunError`]): 20 B'tan kısa ya da [`MAX_STUN_MESSAGE_LEN`]'den uzun;
//! ilk iki bit ≠ 0; tür ≠ başarı yanıtı; uzunluk alanı gerçek uzunlukla uyuşmuyor ya da 4'ün
//! katı değil; çerez ya da işlem kimliği uyuşmuyor; öznitelik başlığı/değeri sınır dışı;
//! bilinmeyen *anlaşılması zorunlu* öznitelik (RFC 5389 §7.3.3: yanıt atılır); çok fazla
//! öznitelik; `XOR-MAPPED-ADDRESS` yok, aile bilinmiyor ya da uzunluk aileyle uyuşmuyor.

// Ağdan gelen girdi: dizin/aritmetik panik yolu yok.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// STUN başlık uzunluğu (B).
pub const STUN_HEADER_LEN: usize = 20;
/// Kabul edilen en uzun STUN iletisi (B). Binding yanıtı tipik olarak < 100 B'tır; RFC 5389
/// UDP için 548 B'ı aşmamayı önerir. Üst sınır yığın tamponunu belirler.
pub const MAX_STUN_MESSAGE_LEN: usize = 576;
/// İşlem kimliği uzunluğu (B).
pub const STUN_TXID_LEN: usize = 12;
/// RFC 5389 sihirli çerezi.
pub const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
/// İşlenecek en çok öznitelik (kötü niyetli uzun liste döngüsünü sınırlar).
pub const MAX_STUN_ATTRIBUTES: usize = 32;

const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
/// Anlaşılması zorunlu aralıkta tanıdığımız (değerini okumasak da kabul ettiğimiz)
/// öznitelikler: MAPPED-ADDRESS, USERNAME, MESSAGE-INTEGRITY, ERROR-CODE,
/// UNKNOWN-ATTRIBUTES, REALM, NONCE, XOR-MAPPED-ADDRESS.
const KNOWN_REQUIRED: [u16; 8] = [
    0x0001,
    0x0006,
    0x0008,
    0x0009,
    0x000A,
    0x0014,
    0x0015,
    ATTR_XOR_MAPPED_ADDRESS,
];

/// STUN işlem kimliği (CSPRNG'den; yanıtı isteğe bağlar).
pub type TransactionId = [u8; STUN_TXID_LEN];

/// Ayrıştırma hatası (ayrıntı adres içermez).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StunError {
    /// Uzunluk sınır dışı ya da başlık/uzunluk alanı tutarsız.
    Length,
    /// STUN iletisi değil (ilk bitler ya da çerez).
    NotStun,
    /// Beklenen yanıt değil (tür ya da işlem kimliği).
    Unexpected,
    /// Öznitelik biçimi bozuk ya da bilinmeyen zorunlu öznitelik.
    Attribute,
    /// Geçerli `XOR-MAPPED-ADDRESS` yok.
    NoAddress,
}

/// Binding isteğini (20 B, özniteliksiz) yazar.
pub fn encode_binding_request(txid: &TransactionId) -> [u8; STUN_HEADER_LEN] {
    let mut out = [0u8; STUN_HEADER_LEN];
    let (ty, rest) = out.split_at_mut(2);
    ty.copy_from_slice(&BINDING_REQUEST.to_be_bytes());
    let (len, rest) = rest.split_at_mut(2);
    len.copy_from_slice(&0u16.to_be_bytes());
    let (cookie, id) = rest.split_at_mut(4);
    cookie.copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    id.copy_from_slice(txid);
    out
}

/// Paket STUN iletisine benziyor mu (ilk iki bit 0, ≥ 20 B, çerez doğru). QUIC paketleriyle
/// ayırmada ilk eleme; kesin karar [`parse_binding_response`] ve işlem kimliğidir.
pub fn looks_like_stun(pkt: &[u8]) -> bool {
    let Some((head, _)) = pkt.split_first_chunk::<8>() else {
        return false;
    };
    let [b0, _, _, _, c0, c1, c2, c3] = *head;
    (b0 & 0xC0) == 0 && u32::from_be_bytes([c0, c1, c2, c3]) == STUN_MAGIC_COOKIE
}

/// Başlıktaki işlem kimliği (yalnız [`looks_like_stun`] geçen paketlerde anlamlı).
pub fn transaction_id(pkt: &[u8]) -> Option<TransactionId> {
    let id = pkt.get(8..STUN_HEADER_LEN)?;
    let mut out = [0u8; STUN_TXID_LEN];
    out.copy_from_slice(id);
    Some(out)
}

/// Binding başarı yanıtından `XOR-MAPPED-ADDRESS`'i çözer. `txid` isteğin kimliğidir.
pub fn parse_binding_response(pkt: &[u8], txid: &TransactionId) -> Result<SocketAddr, StunError> {
    if pkt.len() < STUN_HEADER_LEN || pkt.len() > MAX_STUN_MESSAGE_LEN {
        return Err(StunError::Length);
    }
    let (header, mut attrs) = pkt.split_at(STUN_HEADER_LEN);
    let Some((h, id)) = header.split_first_chunk::<8>() else {
        return Err(StunError::Length);
    };
    let [t0, t1, l0, l1, c0, c1, c2, c3] = *h;
    if (t0 & 0xC0) != 0 || u32::from_be_bytes([c0, c1, c2, c3]) != STUN_MAGIC_COOKIE {
        return Err(StunError::NotStun);
    }
    let msg_len = usize::from(u16::from_be_bytes([l0, l1]));
    if msg_len != attrs.len() || msg_len % 4 != 0 {
        return Err(StunError::Length);
    }
    if u16::from_be_bytes([t0, t1]) != BINDING_SUCCESS || id != txid.as_slice() {
        return Err(StunError::Unexpected);
    }
    let mut found: Option<SocketAddr> = None;
    let mut count = 0usize;
    while !attrs.is_empty() {
        count = count.saturating_add(1);
        if count > MAX_STUN_ATTRIBUTES {
            return Err(StunError::Attribute);
        }
        let Some((ah, rest)) = attrs.split_first_chunk::<4>() else {
            return Err(StunError::Attribute);
        };
        let [a0, a1, al0, al1] = *ah;
        let ty = u16::from_be_bytes([a0, a1]);
        let len = usize::from(u16::from_be_bytes([al0, al1]));
        let padded = len.checked_add(3).ok_or(StunError::Attribute)? & !3;
        if padded > rest.len() {
            return Err(StunError::Attribute);
        }
        let (value_padded, next) = rest.split_at(padded);
        let value = value_padded.get(..len).ok_or(StunError::Attribute)?;
        if ty < 0x8000 && !KNOWN_REQUIRED.contains(&ty) {
            // RFC 5389 §7.3.3: anlaşılması zorunlu bilinmeyen öznitelik → yanıt atılır.
            return Err(StunError::Attribute);
        }
        if ty == ATTR_XOR_MAPPED_ADDRESS && found.is_none() {
            found = Some(decode_xor_mapped(value, txid)?);
        }
        attrs = next;
    }
    found.ok_or(StunError::NoAddress)
}

fn decode_xor_mapped(value: &[u8], txid: &TransactionId) -> Result<SocketAddr, StunError> {
    let Some((head, addr)) = value.split_first_chunk::<4>() else {
        return Err(StunError::NoAddress);
    };
    let [_, family, p0, p1] = *head;
    let cookie = STUN_MAGIC_COOKIE.to_be_bytes();
    let [k0, k1, _, _] = cookie;
    let port = u16::from_be_bytes([p0 ^ k0, p1 ^ k1]);
    let ip = match family {
        0x01 => {
            let x: [u8; 4] = addr.try_into().map_err(|_| StunError::NoAddress)?;
            let mut o = [0u8; 4];
            for ((d, a), k) in o.iter_mut().zip(x).zip(cookie) {
                *d = a ^ k;
            }
            IpAddr::V4(Ipv4Addr::from(o))
        }
        0x02 => {
            let x: [u8; 16] = addr.try_into().map_err(|_| StunError::NoAddress)?;
            let mut key = [0u8; 16];
            let (kc, kt) = key.split_at_mut(4);
            kc.copy_from_slice(&cookie);
            kt.copy_from_slice(txid);
            let mut o = [0u8; 16];
            for ((d, a), k) in o.iter_mut().zip(x).zip(key) {
                *d = a ^ k;
            }
            IpAddr::V6(Ipv6Addr::from(o))
        }
        _ => return Err(StunError::NoAddress),
    };
    Ok(SocketAddr::new(ip, port))
}

/// Önerilen varsayılan sunucu (yalnız kullanıcı açarsa; T010 STUN kararı, [RESEARCH]).
pub const DEFAULT_STUN_SERVER: &str = "stun.cloudflare.com:3478";
/// STUN varsayılan portu.
pub const STUN_DEFAULT_PORT: u16 = 3478;
/// Sunucu metninin üst sınırı (DNS adı 253 + `:port`).
pub const MAX_STUN_SERVER_LEN: usize = 260;

/// STUN ayarı. **Varsayılan kapalıdır**. Kullanıcının onayını (verildiği sunucuyla) uygulama
/// ayar dosyasında saklar ve açılışta bu doğrulamadan geçirerek verir (T016-A); bu tür yalnız
/// bellekte durur. Kapalıyken [`Self::server`] `None` döner: çağıran hiçbir DNS/ağ işlemi
/// yapmaz.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct StunConfig {
    server: Option<String>,
}

impl core::fmt::Debug for StunConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Sunucu adı da yazılmaz (kullanıcı kendi sunucusunun IP'sini girmiş olabilir).
        f.debug_struct("StunConfig")
            .field("enabled", &self.server.is_some())
            .finish()
    }
}

impl StunConfig {
    /// Kapalı (varsayılan).
    pub const fn disabled() -> Self {
        Self { server: None }
    }

    /// Açık, verilen sunucuyla (`ad[:port]`, `IPv4[:port]` ya da `[IPv6]:port`). Boş metin
    /// önerilen varsayılan sunucuyu seçer. Biçim/uzunluk denetimi burada yapılır; DNS yok.
    pub fn enabled(server: &str) -> Result<Self, crate::error::NetError> {
        let t = server.trim();
        let t = if t.is_empty() { DEFAULT_STUN_SERVER } else { t };
        if t.len() > MAX_STUN_SERVER_LEN
            || !t
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-.:[]_".contains(&b))
        {
            return Err(crate::error::NetError::StunFailed);
        }
        Ok(Self {
            server: Some(t.to_owned()),
        })
    }

    /// Açık mı.
    pub fn is_enabled(&self) -> bool {
        self.server.is_some()
    }

    /// Sunucu metni (yalnız açıksa).
    pub fn server(&self) -> Option<&str> {
        self.server.as_deref()
    }
}

/// Sunucu metnini çözer: IP sabitleri DNS'siz; ad ise çalışma zamanının engelleyici
/// havuzunda (`tokio::net::lookup_host`; ses thread'i değil). Uç noktanın ailesine uyan ilk
/// adres seçilir. Yalnız STUN açıkken çağrılır.
pub async fn resolve_server(
    server: &str,
    want_v6: bool,
) -> Result<SocketAddr, crate::error::NetError> {
    use crate::error::NetError;
    if let Ok(a) = server.parse::<SocketAddr>() {
        return (a.is_ipv6() == want_v6)
            .then_some(a)
            .ok_or(NetError::StunFailed);
    }
    if let Ok(ip) = server.parse::<IpAddr>() {
        let a = SocketAddr::new(ip, STUN_DEFAULT_PORT);
        return (a.is_ipv6() == want_v6)
            .then_some(a)
            .ok_or(NetError::StunFailed);
    }
    let with_port = if server.contains(':') {
        server.to_owned()
    } else {
        format!("{server}:{STUN_DEFAULT_PORT}")
    };
    let addrs = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::lookup_host(with_port),
    )
    .await
    .map_err(|_| NetError::StunFailed)?
    .map_err(|_| NetError::StunFailed)?;
    for a in addrs {
        if a.is_ipv6() == want_v6 {
            return Ok(a);
        }
    }
    Err(NetError::StunFailed)
}

/// Test/fuzz yardımcısı: verilen adresle Binding başarı yanıtı üretir (sahte STUN sunucusu).
/// `extra` öznitelikleri olduğu gibi (dolgulu varsayılarak) eklenir.
pub fn encode_binding_success(
    txid: &TransactionId,
    mapped: SocketAddr,
    extra: &[u8],
    out: &mut [u8; MAX_STUN_MESSAGE_LEN],
) -> Option<usize> {
    let cookie = STUN_MAGIC_COOKIE.to_be_bytes();
    let mut attr = [0u8; 24];
    let alen: usize = match mapped.ip() {
        IpAddr::V4(v4) => {
            let a = attr.get_mut(..12)?;
            a.get_mut(..4)?.copy_from_slice(&[0x00, 0x20, 0x00, 0x08]);
            a.get_mut(4..6)?.copy_from_slice(&[0x00, 0x01]);
            let p = (mapped.port() ^ u16::from_be_bytes([0x21, 0x12])).to_be_bytes();
            a.get_mut(6..8)?.copy_from_slice(&p);
            for ((d, o), k) in a.get_mut(8..12)?.iter_mut().zip(v4.octets()).zip(cookie) {
                *d = o ^ k;
            }
            12
        }
        IpAddr::V6(v6) => {
            attr.get_mut(..4)?
                .copy_from_slice(&[0x00, 0x20, 0x00, 0x14]);
            attr.get_mut(4..6)?.copy_from_slice(&[0x00, 0x02]);
            let p = (mapped.port() ^ u16::from_be_bytes([0x21, 0x12])).to_be_bytes();
            attr.get_mut(6..8)?.copy_from_slice(&p);
            let mut key = [0u8; 16];
            key.get_mut(..4)?.copy_from_slice(&cookie);
            key.get_mut(4..)?.copy_from_slice(txid);
            for ((d, o), k) in attr.get_mut(8..24)?.iter_mut().zip(v6.octets()).zip(key) {
                *d = o ^ k;
            }
            24
        }
    };
    let body = alen.checked_add(extra.len())?;
    let total = body.checked_add(STUN_HEADER_LEN)?;
    if total > MAX_STUN_MESSAGE_LEN {
        return None;
    }
    out.get_mut(..2)?
        .copy_from_slice(&BINDING_SUCCESS.to_be_bytes());
    out.get_mut(2..4)?
        .copy_from_slice(&u16::try_from(body).ok()?.to_be_bytes());
    out.get_mut(4..8)?.copy_from_slice(&cookie);
    out.get_mut(8..20)?.copy_from_slice(txid);
    out.get_mut(20..20usize.checked_add(alen)?)?
        .copy_from_slice(attr.get(..alen)?);
    out.get_mut(20usize.checked_add(alen)?..total)?
        .copy_from_slice(extra);
    Some(total)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    const TX: TransactionId = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

    fn resp(mapped: &str, extra: &[u8]) -> Vec<u8> {
        let mut out = [0u8; MAX_STUN_MESSAGE_LEN];
        let n = encode_binding_success(&TX, mapped.parse().unwrap(), extra, &mut out).unwrap();
        out[..n].to_vec()
    }

    #[test]
    fn request_layout() {
        let r = encode_binding_request(&TX);
        assert_eq!(&r[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(&r[4..8], &[0x21, 0x12, 0xA4, 0x42]);
        assert_eq!(&r[8..], &TX);
        assert!(looks_like_stun(&r));
        assert_eq!(transaction_id(&r), Some(TX));
    }

    /// RFC 5769 §2.2 örnek IPv4 yanıtı (SOFTWARE, MESSAGE-INTEGRITY ve FINGERPRINT dahil;
    /// MAC/parmak izi doğrulanmaz, yalnız adres okunur): 192.0.2.1:32853.
    #[test]
    fn rfc5769_ipv4_vector() {
        let hex = "0101003c2112a442b7e7a701bc34d686fa87dfae\
                   8022000b7465737420766563746f7220\
                   002000080001a147e112a643\
                   000800142b91f599fd9e90c38c7489f92af9ba53f06be7d7\
                   80280004c07d4c96";
        let bytes = data_encoding::HEXLOWER.decode(hex.as_bytes()).unwrap();
        let tx: TransactionId = bytes[8..20].try_into().unwrap();
        let a = parse_binding_response(&bytes, &tx).unwrap();
        assert_eq!(a, "192.0.2.1:32853".parse().unwrap());
    }

    /// RFC 5769 §2.3 örnek IPv6 yanıtı: [2001:db8:1234:5678:11:2233:4455:6677]:32853.
    #[test]
    fn rfc5769_ipv6_vector() {
        let hex = "010100482112a442b7e7a701bc34d686fa87dfae\
                   8022000b7465737420766563746f7220\
                   002000140002a1470113a9faa5d3f179bc25f4b5bed2b9d9\
                   00080014a382954e4be67bf11784c97c8292c275bfe3ed41\
                   80280004c8fb0b4c";
        let bytes = data_encoding::HEXLOWER.decode(hex.as_bytes()).unwrap();
        let tx: TransactionId = bytes[8..20].try_into().unwrap();
        let a = parse_binding_response(&bytes, &tx).unwrap();
        assert_eq!(
            a,
            "[2001:db8:1234:5678:11:2233:4455:6677]:32853"
                .parse()
                .unwrap()
        );
    }

    #[test]
    fn roundtrip_v4_v6_and_optional_attrs() {
        for m in ["203.0.113.9:47000", "[2001:db8::42]:1"] {
            let p = resp(m, &[]);
            assert_eq!(parse_binding_response(&p, &TX).unwrap(), m.parse().unwrap());
        }
        // Anlaşılması isteğe bağlı bilinmeyen öznitelik (SOFTWARE 0x8022) yok sayılır.
        let p = resp(
            "203.0.113.9:47000",
            &[0x80, 0x22, 0x00, 0x01, b'x', 0, 0, 0],
        );
        assert!(parse_binding_response(&p, &TX).is_ok());
    }

    #[test]
    fn rejects_bad_shapes() {
        let good = resp("203.0.113.9:47000", &[]);
        assert_eq!(
            parse_binding_response(&good[..19], &TX),
            Err(StunError::Length)
        );
        // Yanlış işlem kimliği.
        let mut other = TX;
        other[0] ^= 1;
        assert_eq!(
            parse_binding_response(&good, &other),
            Err(StunError::Unexpected)
        );
        // Hata yanıtı türü.
        let mut b = good.clone();
        b[1] = 0x11;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::Unexpected));
        // İlk bitler.
        let mut b = good.clone();
        b[0] = 0x41;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::NotStun));
        // Çerez.
        let mut b = good.clone();
        b[4] = 0;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::NotStun));
        // Uzunluk alanı tutarsız / 4'ün katı değil.
        let mut b = good.clone();
        b[3] = b[3].wrapping_add(4);
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::Length));
        let mut b = good.clone();
        b.push(0);
        b[3] = b[3].wrapping_add(1);
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::Length));
        // Öznitelik uzunluğu sınır dışı.
        let mut b = good.clone();
        b[23] = 0xFF;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::Attribute));
        // Bilinmeyen zorunlu öznitelik.
        let b = resp("203.0.113.9:47000", &[0x7F, 0x00, 0x00, 0x00]);
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::Attribute));
        // Adres yok.
        let mut b = good[..20].to_vec();
        b[2] = 0;
        b[3] = 0;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::NoAddress));
        // Bilinmeyen aile.
        let mut b = good.clone();
        b[25] = 3;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::NoAddress));
        // Aile/uzunluk uyuşmazlığı (IPv6 ailesi, 8 B değer).
        let mut b = good.clone();
        b[25] = 2;
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::NoAddress));
        // Çok uzun.
        let long = vec![0u8; MAX_STUN_MESSAGE_LEN + 1];
        assert_eq!(parse_binding_response(&long, &TX), Err(StunError::Length));
    }

    #[test]
    fn too_many_attributes_rejected() {
        let mut extra = Vec::new();
        for _ in 0..MAX_STUN_ATTRIBUTES {
            extra.extend_from_slice(&[0x80, 0x22, 0x00, 0x00]);
        }
        let b = resp("203.0.113.9:47000", &extra);
        assert_eq!(parse_binding_response(&b, &TX), Err(StunError::Attribute));
    }

    #[test]
    fn quic_packets_are_not_stun() {
        // QUIC uzun başlık (ilk bit 1) ve kısa başlık (sabit bit 0x40).
        let mut q = [0u8; 40];
        q[0] = 0xC3;
        assert!(!looks_like_stun(&q));
        q[0] = 0x43;
        assert!(!looks_like_stun(&q));
        // Sabit bit "grease" ile 0 olsa bile çerez rastlantısı gerekir.
        q[0] = 0x03;
        assert!(!looks_like_stun(&q));
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        // Kaba tarama (fuzz hedefinin özeti): her uzunlukta deterministik sözde-rastgele girdi.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for len in 0..=MAX_STUN_MESSAGE_LEN + 4 {
            let mut v = vec![0u8; len];
            for b in &mut v {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                *b = x as u8;
            }
            if len >= 8 {
                v[0] &= 0x3F;
                v[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            }
            let _ = parse_binding_response(&v, &TX);
        }
    }
}
