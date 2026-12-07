//! Eşzamanlı arama, çapraz bağlantı tekilleştirme, aday yönetimi. Sahibi: T010.
//!
//! T004 burada yalnızca ADR-002 Ek A'nın **deterministik bacak seçimi** yapı taşlarını
//! sağlar (N7 / T000-O1 doğrulaması için): exporter türevli bacak kimliği ve iki tarafın da
//! aynı sonucu hesapladığı seçim kuralı. Eşzamanlı arama döngüsü, `KeepLeg` penceresi ve
//! aday yönetimi T010'dadır.
//!
//! ```text
//! leg_id = TLS-Exporter(label = "EXPORTER-SefaVoice-leg-v1", context = "" (boş), L = 16)
//! Tutulan bacak = açık anahtarı sözlük sırasında küçük olan tarafın BAŞLATTIĞI bacaklar
//!                 arasından leg_id'si sözlük sırasında en küçük olan.
//! ```
//! İki taraf aynı bağlantı için aynı `leg_id`'yi görür (aynı TLS oturumu); "ilk görülen" gibi
//! yerel sıraya dayanılmaz.
//!
//! **Davet kipi (Ek A genişletmesi, ADR notu bekliyor):** davet kipinde bütün bacakları
//! katılımcı başlatır (host katılımcının adresini bilmez). Küçük anahtarlı taraf host ise
//! "küçük tarafın başlattığı bacak" kümesi hiç dolmaz; bu yüzden davet kipinde
//! [`select_leg_invite`] kullanılır: tutulan = tüm doğrulanmış bacaklar arasında en küçük
//! `leg_id`. `KeepLeg`'i yine küçük anahtarlı taraf gönderir; diğer taraf kendi seçimiyle
//! karşılaştırır. Sabitlenmiş kipte [`select_leg`] değişmeden kalır (orada küçük tarafın
//! bacağı yolda olabilir; geri düşüş iki tarafı farklı sonuca götürebilirdi).

use core::cmp::Ordering;

use sv_core::net::{EXPORTER_LABEL_LEG, LEG_ID_LEN};
use sv_core::redact::{LegId, PublicKey};

use crate::error::NetError;

/// Bağlantının bacak kimliği (iki tarafta aynı).
pub fn leg_id(conn: &quinn::Connection) -> Result<LegId, NetError> {
    let mut out = [0u8; LEG_ID_LEN];
    conn.export_keying_material(&mut out, EXPORTER_LABEL_LEG, b"")
        .map_err(|_| NetError::Crypto)?;
    Ok(LegId::from_bytes(out))
}

/// Bir bacak hakkında yerel bilgi.
#[derive(Debug, Clone, Copy)]
pub struct LegInfo {
    /// Exporter türevli kimlik.
    pub id: LegId,
    /// Bu bacağı yerel taraf mı başlattı (istemci rolü)?
    pub initiated_locally: bool,
}

/// Tutulacak bacağın dizini; uygun bacak yoksa `None` (küçük anahtarlı tarafın başlattığı
/// bacak henüz yok → beklenir ya da pencere dolunca yeniden aranır).
pub fn select_leg(local: &PublicKey, peer: &PublicKey, legs: &[LegInfo]) -> Option<usize> {
    let local_is_smaller = local.cmp_lexicographic(peer) == Ordering::Less;
    legs.iter()
        .enumerate()
        // Küçük anahtarlı taraf başlattıysa: yerelde küçüksek yerel başlattıklarımız,
        // değilsek eşin başlattıkları (bizde "gelen").
        .filter(|(_, l)| l.initiated_locally == local_is_smaller)
        .min_by(|(_, a), (_, b)| a.id.cmp(&b.id))
        .map(|(i, _)| i)
}

/// Davet kipi: tüm bacaklar arasında en küçük `leg_id`'li bacağın dizini (bacak yoksa `None`).
pub fn select_leg_invite(legs: &[LegInfo]) -> Option<usize> {
    legs.iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.id.cmp(&b.id))
        .map(|(i, _)| i)
}

/// Bu taraf `KeepLeg` bildirimini gönderen taraf mı (küçük anahtarlı taraf)?
pub fn sends_keep_leg(local: &PublicKey, peer: &PublicKey) -> bool {
    local.cmp_lexicographic(peer) == Ordering::Less
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_choose_same_leg() {
        let small = PublicKey::from_bytes([1; 32]);
        let big = PublicKey::from_bytes([2; 32]);
        // Üç bacak: iki tanesini küçük taraf başlattı (id 0x30, 0x20), birini büyük (0x10).
        let ids = [0x30u8, 0x10, 0x20];
        let by_small = [true, false, true];
        let small_view: Vec<LegInfo> = ids
            .iter()
            .zip(by_small)
            .map(|(&i, s)| LegInfo {
                id: LegId::from_bytes([i; 16]),
                initiated_locally: s,
            })
            .collect();
        let big_view: Vec<LegInfo> = ids
            .iter()
            .zip(by_small)
            .map(|(&i, s)| LegInfo {
                id: LegId::from_bytes([i; 16]),
                initiated_locally: !s,
            })
            .collect();
        let a = select_leg(&small, &big, &small_view).unwrap();
        let b = select_leg(&big, &small, &big_view).unwrap();
        assert_eq!(a, 2);
        assert_eq!(a, b);
        assert!(sends_keep_leg(&small, &big));
        assert!(!sends_keep_leg(&big, &small));
        // Küçük tarafın başlattığı bacak yoksa seçim yok.
        let only_big = [LegInfo {
            id: LegId::from_bytes([0; 16]),
            initiated_locally: false,
        }];
        assert_eq!(select_leg(&small, &big, &only_big), None);
    }

    #[test]
    fn invite_mode_selects_min_id_regardless_of_initiator() {
        let ids = [0x30u8, 0x10, 0x20];
        let joiner: Vec<LegInfo> = ids
            .iter()
            .map(|&i| LegInfo {
                id: LegId::from_bytes([i; 16]),
                initiated_locally: true,
            })
            .collect();
        let host: Vec<LegInfo> = joiner
            .iter()
            .rev()
            .map(|l| LegInfo {
                id: l.id,
                initiated_locally: false,
            })
            .collect();
        let j = select_leg_invite(&joiner).unwrap();
        let h = select_leg_invite(&host).unwrap();
        assert_eq!(joiner[j].id, host[h].id);
        assert_eq!(joiner[j].id, LegId::from_bytes([0x10; 16]));
        assert_eq!(select_leg_invite(&[]), None);
    }
}
