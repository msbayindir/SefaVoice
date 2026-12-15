//! `SecretStore` trait'i ve kayıt tipleri (kimlik + en çok 1 sabitlenmiş eş + eşin son
//! bilinen adresleri). Sahibi: T004; v2 (eş adresleri): T006-O3.
//!
//! Kimlik tohumu, sabitlenmiş eş ve eşin son bilinen adresleri **tek** bir kayıtta (tek
//! DPAPI blobu) tutulur (ADR-008): eş listesine dışarıdan elle ekleme yapılamaz, kayıt
//! bütünüyle korunur.
//!
//! ## Düz metin blob biçimi v3 (T016-B; DPAPI'nin içinde; sabit [`RECORD_LEN`] = 203 B)
//! v2'nin 171 baytı (sürüm = `3`) + adres yuvası başına **kanıt zamanı** (4 × 8 B, Unix
//! saniye, büyük endian): o adreste sabitlenmiş anahtarla QUIC el sıkışmasının en son
//! tamamlandığı an (kaba; `0` = hiç kanıtlanmadı — ör. eşin yalnız duyurduğu adres).
//! Kullanılmayan yuvanın kanıt zamanı `0` olmak zorundadır. Yalnız kanıtlı adresler hazır
//! beklemede yoklanır ve listenin başına geçebilir (oturum katmanı kuralı).
//!
//! ## v2 (sabit 171 B) — yalnız okunur
//! v2 blobu kanıt alanı olmadan okunur; adresleri **eski (kanıtsız)** işaretlenir
//! ([`SecretRecord::addrs_from_legacy`]). Oturum katmanı yüklerken bunları **kanıtsız**
//! (`0`) olarak v3 biçiminde yazar ([`SecretRecord::migrate_legacy_proofs`]); adres kaybı
//! yoktur, ama hiçbiri gerçek bir el sıkışması kanıtlayana dek yoklanmaz. Yerleşim:
//!
//! | Ofset | Uzunluk | Alan |
//! |---|---|---|
//! | 0 | 4 | sihirli sayı `"SVSR"` |
//! | 4 | 1 | biçim sürümü = `2` |
//! | 5 | 1 | bayraklar: bit0 = eş var; diğer bitler `0` olmak zorunda |
//! | 6 | 32 | Ed25519 kimlik tohumu (RFC 8032 gizli anahtar) |
//! | 38 | 32 | sabitlenmiş eşin Ed25519 açık anahtarı (eş yoksa sıfır) |
//! | 70 | 8 | eşleşme zamanı, Unix saniye, büyük endian (eş yoksa sıfır) |
//! | 78 | 1 | kayıtlı eş adresi sayısı `n`, `0..=`[`MAX_PEER_ADDRS`] (eş yoksa `0`) |
//! | 79 | 4 × 23 | adres yuvaları; ilk `n` dolu, kalanlar tümüyle sıfır |
//!
//! Adres yuvası (23 B): aile (1 B: `4` ya da `6`) · IP (16 B; IPv4 ilk 4 baytta, kalan 12
//! bayt sıfır) · kapı (2 B, büyük endian, `0` olamaz) · IPv6 kapsam kimliği (4 B, büyük
//! endian; IPv4'te sıfır). IP belirtilmemiş (`0.0.0.0`/`::`) ya da çok noktaya yayın olamaz;
//! aynı adres iki kez yer alamaz. Sıra: en son bağlanılan önce.
//!
//! ## v1 (sabit 78 B) — yalnız okunur
//! v2'nin ilk 78 baytı, sürüm = `1`; adres alanı yoktur. v1 kayıt boş adres listesiyle
//! okunur ve ilk yazımda v3'e yükseltilir ([`SecretRecord::encode`] her zaman v3 üretir).
//!
//! Biçim değişikliği sürüm artırımı gerektirir (T004 görev dosyası "Geri alma").

use core::fmt;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

use sv_core::net::PUBLIC_KEY_LEN;
use sv_core::redact::{PeerAddr, PublicKey, SecretBytes};
use zeroize::Zeroizing;

/// Ed25519 kimlik tohumunun uzunluğu (B).
pub const IDENTITY_SEED_LEN: usize = 32;

/// Düz metin kayıt blobunun sihirli sayısı.
pub const RECORD_MAGIC: [u8; 4] = *b"SVSR";

/// Yazılan düz metin kayıt biçimi sürümü (T016-B: adres kanıt zamanları).
pub const RECORD_VERSION: u8 = 3;

/// Okunabilen eski kayıt biçimi sürümü (adresler var, kanıt zamanı yok).
pub const RECORD_VERSION_V2: u8 = 2;

/// Okunabilen eski kayıt biçimi sürümü (adres alanı yok).
pub const RECORD_VERSION_V1: u8 = 1;

/// v1 kayıt blobunun sabit uzunluğu (B).
pub const RECORD_LEN_V1: usize = 4 + 1 + 1 + IDENTITY_SEED_LEN + PUBLIC_KEY_LEN + 8;

/// Kayıtta tutulan en çok eş adresi.
pub const MAX_PEER_ADDRS: usize = 4;

/// Tek adres yuvasının uzunluğu (B): aile + IP + kapı + kapsam kimliği.
pub const ADDR_SLOT_LEN: usize = 1 + 16 + 2 + 4;

/// v2 düz metin kayıt blobunun sabit uzunluğu (B).
pub const RECORD_LEN_V2: usize = RECORD_LEN_V1 + 1 + MAX_PEER_ADDRS * ADDR_SLOT_LEN;

/// Adres başına kanıt zamanı alanının uzunluğu (B; Unix saniye, büyük endian).
pub const PROOF_LEN: usize = 8;

/// Yazılan (v3) düz metin kayıt blobunun sabit uzunluğu (B).
pub const RECORD_LEN: usize = RECORD_LEN_V2 + MAX_PEER_ADDRS * PROOF_LEN;

const FLAG_PEER: u8 = 0x01;
const FAMILY_V4: u8 = 4;
const FAMILY_V6: u8 = 6;

type AddrSlot = [u8; ADDR_SLOT_LEN];

/// Kimlik tohumu (sır). `Debug` içerik basmaz, düşerken sıfırlanır.
pub type IdentitySeed = SecretBytes<IDENTITY_SEED_LEN>;

/// Sır deposu hataları. Mesajlar dosya yolu, anahtar, adres ya da içerik taşımaz.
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
    /// Sabitlenmiş eş yok (ör. eş olmadan adres yazılmak istendi).
    #[error("secrets: no pinned peer")]
    NoPinnedPeer,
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

/// Depolanan tek kayıt: kimlik tohumu + isteğe bağlı sabitlenmiş eş + eşin son bilinen
/// adresleri (yalnız eş varken; en çok [`MAX_PEER_ADDRS`]).
pub struct SecretRecord {
    identity_seed: IdentitySeed,
    peer: Option<PinnedPeer>,
    /// Kodlanmış adres yuvaları (düşerken sıfırlanır); ilk `addr_count` dolu.
    addr_slots: Zeroizing<[AddrSlot; MAX_PEER_ADDRS]>,
    addr_count: u8,
    /// Yuva başına kanıt zamanı (Unix saniye; `0` = kanıtsız). Kullanılmayan yuvada `0`.
    addr_proven: Zeroizing<[u64; MAX_PEER_ADDRS]>,
    /// Adresler v2 kayıttan okundu (kanıt zamanı bilinmiyor); [`Self::migrate_legacy_proofs`]
    /// ya da adres listesinin yeniden yazılması temizler.
    legacy_addrs: bool,
}

impl fmt::Debug for SecretRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Adresler yazılmaz; yalnız sayısı.
        f.debug_struct("SecretRecord")
            .field("identity_seed", &self.identity_seed)
            .field("peer", &self.peer)
            .field("peer_addr_count", &self.addr_count)
            .finish()
    }
}

/// Adres kaydedilebilir mi: kapı `0`, belirtilmemiş ya da çok noktaya yayın IP aranamaz.
fn storable(a: &SocketAddr) -> bool {
    a.port() != 0 && !a.ip().is_unspecified() && !a.ip().is_multicast()
}

fn encode_slot(a: &SocketAddr) -> AddrSlot {
    let mut s = [0u8; ADDR_SLOT_LEN];
    let (family, rest) = s.split_at_mut(1);
    let (ip, rest) = rest.split_at_mut(16);
    let (port, scope) = rest.split_at_mut(2);
    match a {
        SocketAddr::V4(v4) => {
            family.copy_from_slice(&[FAMILY_V4]);
            if let Some(dst) = ip.get_mut(..4) {
                dst.copy_from_slice(&v4.ip().octets());
            }
        }
        SocketAddr::V6(v6) => {
            family.copy_from_slice(&[FAMILY_V6]);
            ip.copy_from_slice(&v6.ip().octets());
            scope.copy_from_slice(&v6.scope_id().to_be_bytes());
        }
    }
    port.copy_from_slice(&a.port().to_be_bytes());
    s
}

/// Dolu yuvayı çözer; geçersizse `None` (katı: kanonik olmayan yuva da reddedilir).
fn decode_slot(s: &AddrSlot) -> Option<SocketAddr> {
    let (family, rest) = s.split_at(1);
    let (ip, rest) = rest.split_at(16);
    let (port, scope) = rest.split_at(2);
    let ip: [u8; 16] = ip.try_into().ok()?;
    let port = u16::from_be_bytes(port.try_into().ok()?);
    let scope = u32::from_be_bytes(scope.try_into().ok()?);
    let addr = match family {
        [FAMILY_V4] => {
            let (v4, pad) = ip.split_at(4);
            if pad.iter().any(|&b| b != 0) || scope != 0 {
                return None;
            }
            let v4: [u8; 4] = v4.try_into().ok()?;
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(v4), port))
        }
        [FAMILY_V6] => SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(ip), port, 0, scope)),
        _ => return None,
    };
    storable(&addr).then_some(addr)
}

impl SecretRecord {
    /// Yeni kimlikle, eşsiz kayıt.
    pub fn new(identity_seed: IdentitySeed) -> Self {
        Self {
            identity_seed,
            peer: None,
            addr_slots: Zeroizing::new([[0u8; ADDR_SLOT_LEN]; MAX_PEER_ADDRS]),
            addr_count: 0,
            addr_proven: Zeroizing::new([0u64; MAX_PEER_ADDRS]),
            legacy_addrs: false,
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

    /// Eşin son bilinen adresleri, en son bağlanılan önce (en çok [`MAX_PEER_ADDRS`]).
    /// Redakte eden tipte döner; değerleri loglanmamalıdır.
    pub fn peer_addrs(&self) -> impl Iterator<Item = PeerAddr> + '_ {
        self.addr_slots
            .iter()
            .take(usize::from(self.addr_count))
            .filter_map(decode_slot)
            .map(PeerAddr::new)
    }

    /// Kayıtlı eş adresi sayısı.
    pub fn peer_addr_count(&self) -> usize {
        usize::from(self.addr_count)
    }

    /// T016-B: eşin adresleri ve kanıt zamanları (Unix saniye; `0` = kanıtsız), kayıt
    /// sırasıyla. Değerler loglanmamalıdır.
    pub fn peer_addrs_proven(&self) -> impl Iterator<Item = (PeerAddr, u64)> + '_ {
        self.addr_slots
            .iter()
            .zip(self.addr_proven.iter())
            .take(usize::from(self.addr_count))
            .filter_map(|(s, t)| decode_slot(s).map(|a| (PeerAddr::new(a), *t)))
    }

    /// T016-B: adresler v2 kayıttan okundu ve kanıt zamanı bilinmiyor.
    pub const fn addrs_from_legacy(&self) -> bool {
        self.legacy_addrs
    }

    /// T016-B geçişi (inceleme ORTA-2): v2'den okunan adresler **korunur** ama hepsi
    /// **kanıtsız** (`0`) kalır. v2 kaydı eşin yalnız duyurduğu ya da davetteki (hiç el
    /// sıkışmayla doğrulanmamış) adresleri de tutabiliyordu; bunlar yoklanmamalıdır. Bir adres
    /// ancak sabitlenmiş anahtarla gerçek bir el sıkışmasında kanıtlanır (sonuç: güncellemeden
    /// sonra hazır bekleme ilk normal aramadan sonra çalışmaya başlar). Eski adres yoksa
    /// etkisiz; `true`: kayıt değişti (çağıran v3 olarak yazar).
    pub fn migrate_legacy_proofs(&mut self) -> bool {
        if !self.legacy_addrs {
            return false;
        }
        self.legacy_addrs = false;
        self.addr_proven.fill(0);
        true
    }

    /// Eşin adres listesini verilen sırayla değiştirir; listede kalan adreslerin kanıt
    /// zamanları korunur, yeni adresler kanıtsız (`0`) girer. Ayrıntı:
    /// [`Self::set_peer_addrs_proven`].
    pub fn set_peer_addrs(&mut self, addrs: &[PeerAddr]) -> Result<bool, SecretsError> {
        let with: Vec<(PeerAddr, u64)> = addrs
            .iter()
            .map(|a| {
                let slot = encode_slot(&a.expose());
                let t = self
                    .addr_slots
                    .iter()
                    .zip(self.addr_proven.iter())
                    .take(usize::from(self.addr_count))
                    .find_map(|(s, t)| (*s == slot).then_some(*t))
                    .unwrap_or(0);
                (*a, t)
            })
            .collect();
        self.set_peer_addrs_proven(&with)
    }

    /// Eşin adres listesini (kanıt zamanlarıyla) verilen sırayla değiştirir. Aranamayan
    /// adresler (kapı `0`, belirtilmemiş/çok noktaya yayın IP) ve yinelenenler atlanır; en çok
    /// [`MAX_PEER_ADDRS`] tutulur (fazlası atılır). IPv6 akış etiketi saklanmaz.
    ///
    /// Liste ya da bir kanıt zamanı gerçekten değiştiyse `Ok(true)`; aynıysa `Ok(false)`
    /// (çağıran diske yazmayabilir). Eş yoksa [`SecretsError::NoPinnedPeer`] ve kayıt
    /// değişmez.
    pub fn set_peer_addrs_proven(
        &mut self,
        addrs: &[(PeerAddr, u64)],
    ) -> Result<bool, SecretsError> {
        if self.peer.is_none() {
            return Err(SecretsError::NoPinnedPeer);
        }
        let mut slots = Zeroizing::new([[0u8; ADDR_SLOT_LEN]; MAX_PEER_ADDRS]);
        let mut proven = Zeroizing::new([0u64; MAX_PEER_ADDRS]);
        let mut n = 0usize;
        for (a, t) in addrs {
            let a = a.expose();
            if !storable(&a) {
                continue;
            }
            let slot = encode_slot(&a);
            let Some((used, free)) = slots.split_at_mut_checked(n) else {
                break;
            };
            if used.contains(&slot) {
                continue;
            }
            let (Some(dst), Some(pt)) = (free.first_mut(), proven.get_mut(n)) else {
                break;
            };
            *dst = slot;
            *pt = *t;
            n += 1;
        }
        let n = u8::try_from(n).map_err(|_| SecretsError::Corrupt)?;
        let changed = n != self.addr_count
            || *slots != *self.addr_slots
            || *proven != *self.addr_proven
            || self.legacy_addrs;
        if changed {
            self.addr_slots = slots;
            self.addr_proven = proven;
            self.addr_count = n;
            self.legacy_addrs = false;
        }
        Ok(changed)
    }

    fn clear_peer_addrs(&mut self) {
        self.addr_slots = Zeroizing::new([[0u8; ADDR_SLOT_LEN]; MAX_PEER_ADDRS]);
        self.addr_proven = Zeroizing::new([0u64; MAX_PEER_ADDRS]);
        self.addr_count = 0;
        self.legacy_addrs = false;
    }

    /// Eşi sabitler. En çok 1 eş: farklı bir eş zaten varsa [`PinPolicy::ReplaceConfirmed`]
    /// olmadan [`SecretsError::PeerAlreadyPinned`] döner. Eş değişirse eski eşin adresleri
    /// silinir; aynı eş yeniden sabitlenirse adresler kalır.
    pub fn pin_peer(
        &mut self,
        public_key: PublicKey,
        paired_at_unix: u64,
        policy: PinPolicy,
    ) -> Result<(), SecretsError> {
        let same = self
            .peer
            .as_ref()
            .is_some_and(|p| p.public_key.as_bytes() == public_key.as_bytes());
        if self.peer.is_some() && !same && policy == PinPolicy::OnlyIfEmpty {
            return Err(SecretsError::PeerAlreadyPinned);
        }
        if !same {
            self.clear_peer_addrs();
        }
        self.peer = Some(PinnedPeer {
            public_key,
            paired_at_unix,
        });
        Ok(())
    }

    /// "Eşi unut": sabitlemeyi ve eşin adreslerini siler. Eş vardıysa `true`. (Etkin
    /// görüşmeyi sonlandırmak ve yeniden bağlanmayı durdurmak oturum katmanının işidir — T006.)
    pub fn forget_peer(&mut self) -> bool {
        self.clear_peer_addrs();
        self.peer.take().is_some()
    }

    /// "Kimliğimi yenile": yeni tohum; eski eş sabitlemesi ve adresleri de silinir (yeniden
    /// eşleşme gerekir).
    pub fn renew_identity(&mut self, new_seed: IdentitySeed) {
        self.identity_seed = new_seed;
        self.peer = None;
        self.clear_peer_addrs();
    }

    /// Düz metin blobu (her zaman v3). Dönen tampon düşerken sıfırlanır.
    pub fn encode(&self) -> Zeroizing<[u8; RECORD_LEN]> {
        let mut out = Zeroizing::new([0u8; RECORD_LEN]);
        let (magic, rest) = out.split_at_mut(4);
        magic.copy_from_slice(&RECORD_MAGIC);
        let (version, rest) = rest.split_at_mut(1);
        version.copy_from_slice(&[RECORD_VERSION]);
        let (flags, rest) = rest.split_at_mut(1);
        let (seed, rest) = rest.split_at_mut(IDENTITY_SEED_LEN);
        seed.copy_from_slice(self.identity_seed.expose());
        let (pk, rest) = rest.split_at_mut(PUBLIC_KEY_LEN);
        let (ts, rest) = rest.split_at_mut(8);
        let (count, rest) = rest.split_at_mut(1);
        let (slots, proofs) = rest.split_at_mut(MAX_PEER_ADDRS * ADDR_SLOT_LEN);
        if let Some(peer) = &self.peer {
            flags.copy_from_slice(&[FLAG_PEER]);
            pk.copy_from_slice(peer.public_key.as_bytes());
            ts.copy_from_slice(&peer.paired_at_unix.to_be_bytes());
            count.copy_from_slice(&[self.addr_count]);
            let used = usize::from(self.addr_count);
            for (dst, src) in slots
                .as_chunks_mut::<ADDR_SLOT_LEN>()
                .0
                .iter_mut()
                .zip(self.addr_slots.iter().take(used))
            {
                dst.copy_from_slice(src);
            }
            for (dst, t) in proofs
                .as_chunks_mut::<PROOF_LEN>()
                .0
                .iter_mut()
                .zip(self.addr_proven.iter().take(used))
            {
                dst.copy_from_slice(&t.to_be_bytes());
            }
        }
        out
    }

    /// Düz metin blobunu çözer (v3; v2 kanıtsız "eski" adreslerle; v1 boş adres listesiyle).
    /// Uzunluk, sihirli sayı, sürüm, ayrılmış bitler, adres yuvaları ve kanıt alanı denetlenir;
    /// kabul edilen v3 blob kanoniktir (`encode` aynı baytları üretir).
    pub fn decode(bytes: &[u8]) -> Result<Self, SecretsError> {
        if bytes.len() < RECORD_LEN_V1 {
            return Err(SecretsError::Corrupt);
        }
        let (head, tail) = bytes.split_at(RECORD_LEN_V1);
        let (magic, rest) = head.split_at(4);
        if magic != RECORD_MAGIC {
            return Err(SecretsError::Corrupt);
        }
        let (version, rest) = rest.split_at(1);
        let (flags, rest) = rest.split_at(1);
        let (&[version], &[flags]) = (version, flags) else {
            return Err(SecretsError::Corrupt);
        };
        let expected_tail = match version {
            RECORD_VERSION_V1 => 0,
            RECORD_VERSION_V2 => RECORD_LEN_V2 - RECORD_LEN_V1,
            RECORD_VERSION => RECORD_LEN - RECORD_LEN_V1,
            v => return Err(SecretsError::UnsupportedVersion(v)),
        };
        if tail.len() != expected_tail {
            return Err(SecretsError::Corrupt);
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
        let mut rec = Self {
            identity_seed,
            peer,
            addr_slots: Zeroizing::new([[0u8; ADDR_SLOT_LEN]; MAX_PEER_ADDRS]),
            addr_count: 0,
            addr_proven: Zeroizing::new([0u64; MAX_PEER_ADDRS]),
            legacy_addrs: false,
        };
        match version {
            RECORD_VERSION_V2 => {
                rec.decode_addrs(tail)?;
                rec.legacy_addrs = rec.addr_count > 0;
            }
            RECORD_VERSION => {
                let (addrs, proofs) = tail
                    .split_at_checked(RECORD_LEN_V2 - RECORD_LEN_V1)
                    .ok_or(SecretsError::Corrupt)?;
                rec.decode_addrs(addrs)?;
                rec.decode_proofs(proofs)?;
            }
            _ => {}
        }
        Ok(rec)
    }

    /// v3 kanıt alanı: kullanılan yuva başına 8 B; kullanılmayan yuvalarda sıfır.
    fn decode_proofs(&mut self, proofs: &[u8]) -> Result<(), SecretsError> {
        let (chunks, extra) = proofs.as_chunks::<PROOF_LEN>();
        if !extra.is_empty() || chunks.len() != MAX_PEER_ADDRS {
            return Err(SecretsError::Corrupt);
        }
        let n = usize::from(self.addr_count);
        for (i, c) in chunks.iter().enumerate() {
            let t = u64::from_be_bytes(*c);
            if i >= n {
                if t != 0 {
                    return Err(SecretsError::Corrupt);
                }
                continue;
            }
            *self.addr_proven.get_mut(i).ok_or(SecretsError::Corrupt)? = t;
        }
        Ok(())
    }

    /// v2/v3 adres alanı: sayı + yuvalar. Eş yoksa her şey sıfır olmalı.
    fn decode_addrs(&mut self, tail: &[u8]) -> Result<(), SecretsError> {
        let (count, slots) = tail.split_first().ok_or(SecretsError::Corrupt)?;
        let n = usize::from(*count);
        if n > MAX_PEER_ADDRS || (self.peer.is_none() && n != 0) {
            return Err(SecretsError::Corrupt);
        }
        let (chunks, extra) = slots.as_chunks::<ADDR_SLOT_LEN>();
        if !extra.is_empty() || chunks.len() != MAX_PEER_ADDRS {
            return Err(SecretsError::Corrupt);
        }
        for (i, &slot) in chunks.iter().enumerate() {
            let dst = self.addr_slots.get_mut(i).ok_or(SecretsError::Corrupt)?;
            if i >= n {
                if slot != [0u8; ADDR_SLOT_LEN] {
                    return Err(SecretsError::Corrupt);
                }
                continue;
            }
            // Geçerli ve kanonik olmalı (yeniden kodlanınca aynı baytlar).
            let a = decode_slot(&slot).ok_or(SecretsError::Corrupt)?;
            if encode_slot(&a) != slot {
                return Err(SecretsError::Corrupt);
            }
            *dst = slot;
        }
        let (used, _) = self
            .addr_slots
            .split_at_checked(n)
            .ok_or(SecretsError::Corrupt)?;
        for (i, s) in used.iter().enumerate() {
            if used.iter().skip(i + 1).any(|o| o == s) {
                return Err(SecretsError::Corrupt);
            }
        }
        self.addr_count = u8::try_from(n).map_err(|_| SecretsError::Corrupt)?;
        Ok(())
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

    fn pa(s: &str) -> PeerAddr {
        PeerAddr::new(s.parse().unwrap())
    }

    fn addrs(rec: &SecretRecord) -> Vec<SocketAddr> {
        rec.peer_addrs().map(|a| a.expose()).collect()
    }

    /// v1 blobu (eski sürümün `encode` çıktısıyla aynı yerleşim), elle kurulur.
    fn v1_blob(seed_b: u8, peer: Option<([u8; 32], u64)>) -> Vec<u8> {
        let mut v = Vec::with_capacity(RECORD_LEN_V1);
        v.extend_from_slice(b"SVSR");
        v.push(1);
        v.push(u8::from(peer.is_some()));
        v.extend_from_slice(&[seed_b; 32]);
        let (pk, ts) = peer.unwrap_or(([0; 32], 0));
        v.extend_from_slice(&pk);
        v.extend_from_slice(&ts.to_be_bytes());
        assert_eq!(v.len(), 78);
        v
    }

    fn paired() -> SecretRecord {
        let mut rec = SecretRecord::new(seed(7));
        rec.pin_peer(PublicKey::from_bytes([9; 32]), 5, PinPolicy::OnlyIfEmpty)
            .unwrap();
        rec
    }

    #[test]
    fn encode_decode_roundtrip_with_and_without_peer() {
        let mut rec = SecretRecord::new(seed(7));
        let enc = rec.encode();
        assert_eq!(enc.len(), RECORD_LEN);
        assert_eq!(RECORD_LEN_V1, 78);
        assert_eq!(RECORD_LEN_V2, 171);
        assert_eq!(RECORD_LEN, 203);
        assert_eq!(enc[4], 3);
        let back = SecretRecord::decode(&enc[..]).unwrap();
        assert_eq!(back.identity_seed().expose(), &[7u8; 32]);
        assert!(back.peer().is_none());
        assert_eq!(back.peer_addr_count(), 0);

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
        assert_eq!(back.peer_addr_count(), 0);
    }

    #[test]
    fn v2_roundtrip_with_addresses_is_canonical() {
        let mut rec = paired();
        let list = [
            pa("203.0.113.7:47820"),
            pa("[2001:db8::7]:47821"),
            pa("192.168.1.20:47000"),
            pa("[fe80::1%3]:47000"),
        ];
        assert!(rec.set_peer_addrs(&list).unwrap());
        let enc = rec.encode();
        let back = SecretRecord::decode(&enc[..]).unwrap();
        assert_eq!(
            addrs(&back),
            list.iter().map(PeerAddr::expose).collect::<Vec<_>>()
        );
        // Kapsam kimliği korunur (bağlantı-yerel IPv6 aranabilsin).
        match addrs(&back)[3] {
            SocketAddr::V6(v6) => assert_eq!(v6.scope_id(), 3),
            SocketAddr::V4(_) => panic!("aile değişti"),
        }
        assert_eq!(&back.encode()[..], &enc[..], "kanonik değil");
        assert_eq!(back.peer().unwrap().public_key.as_bytes(), &[9u8; 32]);
    }

    #[test]
    fn v1_is_read_with_empty_addresses_and_upgraded_on_write() {
        let v1 = v1_blob(3, Some(([0x44; 32], 1_600_000_000)));
        let mut rec = SecretRecord::decode(&v1).unwrap();
        assert_eq!(rec.identity_seed().expose(), &[3u8; 32]);
        let p = rec.peer().unwrap();
        assert_eq!(p.public_key.as_bytes(), &[0x44; 32]);
        assert_eq!(p.paired_at_unix, 1_600_000_000);
        assert_eq!(rec.peer_addr_count(), 0);
        // İlk yazım v2: ilk 78 bayt sürüm dışında aynı, adres alanı eklenir.
        let up = rec.encode();
        assert_eq!(up.len(), RECORD_LEN);
        assert_eq!(up[4], RECORD_VERSION);
        assert_eq!(&up[..4], &v1[..4]);
        assert_eq!(&up[5..RECORD_LEN_V1], &v1[5..]);
        assert!(up[RECORD_LEN_V1..].iter().all(|&b| b == 0));
        // Yükseltilmiş kayda adres yazılabilir ve geri okunur.
        assert!(rec.set_peer_addrs(&[pa("198.51.100.4:9")]).unwrap());
        let back = SecretRecord::decode(&rec.encode()[..]).unwrap();
        assert_eq!(addrs(&back), vec!["198.51.100.4:9".parse().unwrap()]);

        // Eşsiz v1.
        let v1 = v1_blob(1, None);
        let rec = SecretRecord::decode(&v1).unwrap();
        assert!(rec.peer().is_none());
        assert_eq!(rec.peer_addr_count(), 0);
        // v1 uzunluğu v2 sürümüyle (ya da tersi) kabul edilmez.
        let mut bad = v1.clone();
        bad[4] = 2;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        let mut bad = SecretRecord::new(seed(1)).encode().to_vec();
        bad[4] = 1;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        // v1 tutarlılık denetimi sürer.
        let mut bad = v1;
        bad[40] = 1;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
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
        for v in [0u8, 4, 0xFF] {
            let mut bad = *good;
            bad[4] = v;
            assert_eq!(
                SecretRecord::decode(&bad).unwrap_err(),
                SecretsError::UnsupportedVersion(v)
            );
        }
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
        for n in 0..RECORD_LEN_V1 {
            assert!(SecretRecord::decode(&good[..n]).is_err());
        }
    }

    /// v2 blobu (önceki sürümün `encode` çıktısıyla aynı yerleşim): v3'ün ilk 171 baytı,
    /// sürüm baytı 2.
    fn v2_blob_of(rec: &SecretRecord) -> Vec<u8> {
        let mut v = rec.encode()[..RECORD_LEN_V2].to_vec();
        v[4] = RECORD_VERSION_V2;
        v
    }

    /// T016-B geçişi: v2 kayıt adresleri kaybetmeden okunur, adresler "eski" işaretlidir ve
    /// geçişte **kanıtsız** (`0`) kalır (ORTA-2); ilk yazım v3'tür ve geri okunur.
    #[test]
    fn v2_record_migrates_without_losing_addresses() {
        let mut rec = paired();
        let list = [pa("203.0.113.7:47820"), pa("192.168.1.20:47000")];
        rec.set_peer_addrs(&list).unwrap();
        let v2 = v2_blob_of(&rec);
        assert_eq!(v2.len(), 171);
        let mut back = SecretRecord::decode(&v2).unwrap();
        assert!(back.addrs_from_legacy());
        assert_eq!(
            addrs(&back),
            list.iter().map(PeerAddr::expose).collect::<Vec<_>>()
        );
        assert!(back.peer_addrs_proven().all(|(_, t)| t == 0));
        assert!(back.migrate_legacy_proofs());
        assert!(!back.addrs_from_legacy());
        assert!(!back.migrate_legacy_proofs(), "yalnız bir kez");
        assert!(
            back.peer_addrs_proven().all(|(_, t)| t == 0),
            "geçiş kanıt uydurmaz"
        );
        assert_eq!(back.peer_addrs_proven().count(), list.len());
        let v3 = back.encode();
        assert_eq!(v3[4], RECORD_VERSION);
        let again = SecretRecord::decode(&v3[..]).unwrap();
        assert!(!again.addrs_from_legacy());
        assert_eq!(addrs(&again), addrs(&back));
        assert!(again.peer_addrs_proven().all(|(_, t)| t == 0));
        // Adressiz v2 eski sayılmaz (geçiş yazımı gerekmez).
        let empty = SecretRecord::decode(&v2_blob_of(&paired())).unwrap();
        assert!(!empty.addrs_from_legacy());
        // v2 sürümü v3 uzunluğuyla (ya da tersi) kabul edilmez.
        let mut bad = rec.encode().to_vec();
        bad[4] = RECORD_VERSION_V2;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        let mut bad = v2.clone();
        bad[4] = RECORD_VERSION;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
    }

    /// v3: kanıt zamanları yuvayla gider, liste yeniden yazılınca kalan adreslerinki korunur,
    /// yeni adres kanıtsız girer; yalnız zaman değişikliği de değişikliktir; kanonik.
    #[test]
    fn v3_proofs_roundtrip_and_follow_their_address() {
        let mut rec = paired();
        let a = pa("203.0.113.7:47820");
        let b = pa("198.51.100.4:9");
        assert!(rec.set_peer_addrs_proven(&[(a, 100), (b, 0)]).unwrap());
        assert!(!rec.set_peer_addrs_proven(&[(a, 100), (b, 0)]).unwrap());
        assert!(
            rec.set_peer_addrs_proven(&[(a, 200), (b, 0)]).unwrap(),
            "zaman değişti"
        );
        // Eski API: kalan adresin zamanı korunur, yeni adres 0.
        let c = pa("192.0.2.9:1");
        assert!(rec.set_peer_addrs(&[c, a]).unwrap());
        let got: Vec<(SocketAddr, u64)> = rec
            .peer_addrs_proven()
            .map(|(p, t)| (p.expose(), t))
            .collect();
        assert_eq!(got, vec![(c.expose(), 0), (a.expose(), 200)]);
        let enc = rec.encode();
        let back = SecretRecord::decode(&enc[..]).unwrap();
        let got2: Vec<(SocketAddr, u64)> = back
            .peer_addrs_proven()
            .map(|(p, t)| (p.expose(), t))
            .collect();
        assert_eq!(got, got2);
        assert_eq!(&back.encode()[..], &enc[..], "kanonik değil");
        // Kullanılmayan yuvanın kanıt alanı sıfır olmalı; kullanılanınki serbest.
        let mut bad = *enc;
        bad[RECORD_LEN - 1] = 1;
        assert_eq!(
            SecretRecord::decode(&bad).unwrap_err(),
            SecretsError::Corrupt
        );
        let mut ok = *enc;
        ok[RECORD_LEN_V2 + 7] = 0x55;
        assert!(SecretRecord::decode(&ok).is_ok());
        // Eş değişince kanıtlar da silinir.
        rec.pin_peer(
            PublicKey::from_bytes([1; 32]),
            9,
            PinPolicy::ReplaceConfirmed,
        )
        .unwrap();
        assert!(rec.encode()[RECORD_LEN_V1..].iter().all(|&x| x == 0));
    }

    #[test]
    fn decode_rejects_bad_address_fields() {
        let mut rec = paired();
        rec.set_peer_addrs(&[pa("192.0.2.1:1000"), pa("[2001:db8::1]:2000")])
            .unwrap();
        let good = rec.encode();
        assert!(SecretRecord::decode(&good[..]).is_ok());
        let count = RECORD_LEN_V1;
        let slot0 = count + 1;
        let slot1 = slot0 + ADDR_SLOT_LEN;
        let slot2 = slot1 + ADDR_SLOT_LEN;
        let corrupt = |f: &dyn Fn(&mut [u8; RECORD_LEN])| {
            let mut b = *good;
            f(&mut b);
            assert_eq!(
                SecretRecord::decode(&b).unwrap_err(),
                SecretsError::Corrupt,
                "kabul edilmemeliydi"
            );
        };
        // Sayı sınır dışı (5, 0xFF) ya da kullanılmayan yuvayı kapsıyor (3: yuva 2 sıfır).
        corrupt(&|b| b[count] = 5);
        corrupt(&|b| b[count] = 0xFF);
        corrupt(&|b| b[count] = 3);
        // Kullanılmayan yuvada artık bayt.
        corrupt(&|b| b[slot2 + 5] = 1);
        corrupt(&|b| b[RECORD_LEN - 1] = 1);
        // Bilinmeyen aile.
        corrupt(&|b| b[slot0] = 5);
        corrupt(&|b| b[slot0] = 0);
        // IPv4 dolgu/kapsam sıfır değil.
        corrupt(&|b| b[slot0 + 1 + 4] = 1);
        corrupt(&|b| b[slot0 + 1 + 16 + 2 + 3] = 1);
        // Kapı 0.
        corrupt(&|b| {
            b[slot0 + 17] = 0;
            b[slot0 + 18] = 0;
        });
        // Belirtilmemiş IP.
        corrupt(&|b| b[slot0 + 1..slot0 + 5].copy_from_slice(&[0, 0, 0, 0]));
        // Çok noktaya yayın IP.
        corrupt(&|b| b[slot0 + 1..slot0 + 5].copy_from_slice(&[224, 0, 0, 1]));
        // Yinelenen adres.
        corrupt(&|b| {
            let s0: [u8; ADDR_SLOT_LEN] = b[slot0..slot1].try_into().unwrap();
            b[slot1..slot2].copy_from_slice(&s0);
        });
        // Eş yokken adres alanı dolu.
        let bare = SecretRecord::new(seed(1)).encode();
        let mut b = *bare;
        b[count] = 1;
        b[slot0..slot1].copy_from_slice(&good[slot0..slot1]);
        assert_eq!(SecretRecord::decode(&b).unwrap_err(), SecretsError::Corrupt);
    }

    #[test]
    fn address_list_bounds_dedup_and_change_detection() {
        // Eş yokken adres yazılamaz.
        let mut bare = SecretRecord::new(seed(1));
        assert_eq!(
            bare.set_peer_addrs(&[pa("192.0.2.1:1")]).unwrap_err(),
            SecretsError::NoPinnedPeer
        );
        assert_eq!(bare.peer_addr_count(), 0);

        let mut rec = paired();
        // Boş → boş: değişiklik yok.
        assert!(!rec.set_peer_addrs(&[]).unwrap());
        // Aranamayanlar ve yinelenenler atlanır; en çok 4 tutulur.
        let input = [
            pa("0.0.0.0:5"),
            pa("192.0.2.1:0"),
            pa("239.1.1.1:5"),
            pa("192.0.2.1:1"),
            pa("192.0.2.1:1"),
            pa("192.0.2.2:1"),
            pa("192.0.2.3:1"),
            pa("192.0.2.4:1"),
            pa("192.0.2.5:1"),
        ];
        assert!(rec.set_peer_addrs(&input).unwrap());
        assert_eq!(rec.peer_addr_count(), MAX_PEER_ADDRS);
        assert_eq!(
            addrs(&rec),
            ["192.0.2.1:1", "192.0.2.2:1", "192.0.2.3:1", "192.0.2.4:1"]
                .iter()
                .map(|s| s.parse::<SocketAddr>().unwrap())
                .collect::<Vec<_>>()
        );
        // Aynı liste: değişiklik yok (diske yazılmaz).
        assert!(!rec.set_peer_addrs(&input).unwrap());
        // Sıra değişikliği değişikliktir.
        assert!(
            rec.set_peer_addrs(&[pa("192.0.2.2:1"), pa("192.0.2.1:1")])
                .unwrap()
        );
        assert_eq!(rec.peer_addr_count(), 2);
        // Akış etiketi saklanmaz; yalnız ondan farklı adres "değişmedi" sayılır.
        let v6: SocketAddr = "[2001:db8::9]:7".parse().unwrap();
        let SocketAddr::V6(mut v6f) = v6 else {
            panic!()
        };
        v6f.set_flowinfo(77);
        assert!(rec.set_peer_addrs(&[PeerAddr::new(v6)]).unwrap());
        assert!(
            !rec.set_peer_addrs(&[PeerAddr::new(SocketAddr::V6(v6f))])
                .unwrap()
        );
        // Boşaltma.
        assert!(rec.set_peer_addrs(&[]).unwrap());
        assert_eq!(rec.peer_addr_count(), 0);
    }

    #[test]
    fn at_most_one_peer_and_replace_needs_confirmation() {
        let mut rec = SecretRecord::new(seed(1));
        let a = PublicKey::from_bytes([1; 32]);
        let b = PublicKey::from_bytes([2; 32]);
        rec.pin_peer(a, 1, PinPolicy::OnlyIfEmpty).unwrap();
        rec.set_peer_addrs(&[pa("192.0.2.1:1")]).unwrap();
        // Aynı anahtarı yeniden sabitlemek serbest (zaman güncellenir, adresler kalır).
        rec.pin_peer(a, 2, PinPolicy::OnlyIfEmpty).unwrap();
        assert_eq!(rec.peer_addr_count(), 1);
        assert_eq!(
            rec.pin_peer(b, 3, PinPolicy::OnlyIfEmpty).unwrap_err(),
            SecretsError::PeerAlreadyPinned
        );
        assert_eq!(rec.peer().unwrap().public_key.as_bytes(), a.as_bytes());
        assert_eq!(
            rec.peer_addr_count(),
            1,
            "reddedilen değişiklik adresi silmez"
        );
        // Eş değişince eski eşin adresleri silinir.
        rec.pin_peer(b, 4, PinPolicy::ReplaceConfirmed).unwrap();
        assert_eq!(rec.peer().unwrap().public_key.as_bytes(), b.as_bytes());
        assert_eq!(rec.peer_addr_count(), 0);
        assert!(rec.encode()[RECORD_LEN_V1..].iter().all(|&x| x == 0));
    }

    #[test]
    fn forget_and_renew() {
        let mut rec = SecretRecord::new(seed(1));
        assert!(!rec.forget_peer());
        rec.pin_peer(PublicKey::from_bytes([3; 32]), 5, PinPolicy::OnlyIfEmpty)
            .unwrap();
        rec.set_peer_addrs(&[pa("192.0.2.1:1"), pa("192.0.2.2:2")])
            .unwrap();
        assert!(rec.forget_peer());
        assert!(rec.peer().is_none());
        assert_eq!(rec.peer_addr_count(), 0, "unut adresleri de siler");
        assert!(rec.encode()[RECORD_LEN_V1..].iter().all(|&x| x == 0));
        rec.pin_peer(PublicKey::from_bytes([3; 32]), 5, PinPolicy::OnlyIfEmpty)
            .unwrap();
        assert_eq!(rec.peer_addr_count(), 0, "unutulan adres geri gelmez");
        rec.set_peer_addrs(&[pa("192.0.2.1:1")]).unwrap();
        rec.renew_identity(seed(2));
        assert_eq!(rec.identity_seed().expose(), &[2u8; 32]);
        assert!(rec.peer().is_none(), "kimlik yenileme eşleşmeyi siler");
        assert_eq!(rec.peer_addr_count(), 0);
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
        rec.set_peer_addrs(&[pa("203.0.113.77:47820"), pa("[2001:db8::beef]:47821")])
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
        for needle in ["203", "113", "47820", "47821", "2001", "db8", "beef"] {
            assert!(!s.contains(needle), "adres sızdı: {s}");
        }
        assert!(s.contains("peer_addr_count: 2"), "{s}");
        let listed: Vec<String> = rec.peer_addrs().map(|a| format!("{a:?}")).collect();
        for l in &listed {
            assert!(!l.contains("203") && !l.contains("2001"), "{l}");
        }
        // Hata metinleri adres taşımaz.
        for e in [SecretsError::NoPinnedPeer, SecretsError::Corrupt] {
            let t = format!("{e} {e:?}");
            assert!(!t.contains("203") && !t.contains("2001"), "{t}");
        }
    }
}
