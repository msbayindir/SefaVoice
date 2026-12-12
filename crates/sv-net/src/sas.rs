//! SAS kelime türetme. Sahibi: T004.
//!
//! ```text
//! S   = TLS-Exporter(label = "EXPORTER-SefaVoice-sas-v1", context = session_id (16 B), L = 8)
//! x   = u64::from_be_bytes(S)
//! w_i = (x >> (64 − 11·(i+1))) & 0x7FF      i = 0..4   (en üst 44 bit → 4 × 11 bit)
//! ```
//! `w_i` 2048 kelimelik listede dizindir (liste ve gösterim UI'nın işi, T006). Pair
//! etiketinden **ayrı** bir exporter etiketi kullanılır (ARCHITECTURE §4). MITM'de iki bacağın
//! TLS oturumları farklı olduğundan exporter, dolayısıyla kelimeler farklı çıkar.

use sv_core::net::{EXPORTER_LABEL_SAS, SAS_MIN_WORDS};
use sv_core::redact::{SasWords, SessionId};

use crate::error::NetError;

/// SAS için exporter çıktısı uzunluğu (B); 44 bit kullanılır.
pub const SAS_EXPORTER_LEN: usize = 8;

/// Exporter çıktısından kelime dizinleri. (Dizinler yapı gereği < 2048; `None` erişilmez.)
pub fn sas_from_exporter(bytes: [u8; SAS_EXPORTER_LEN]) -> Option<SasWords> {
    let x = u64::from_be_bytes(bytes);
    let mut idx = [0u16; SAS_MIN_WORDS];
    let mut shift = 64u32;
    for w in &mut idx {
        shift = shift.saturating_sub(11);
        *w = u16::try_from((x >> shift) & 0x7FF).ok()?;
    }
    SasWords::new(idx)
}

/// Bağlantıdan SAS kelimelerini türetir.
pub fn derive_sas(conn: &quinn::Connection, session_id: &SessionId) -> Result<SasWords, NetError> {
    let mut s = [0u8; SAS_EXPORTER_LEN];
    conn.export_keying_material(&mut s, EXPORTER_LABEL_SAS, session_id.as_bytes())
        .map_err(|_| NetError::Crypto)?;
    sas_from_exporter(s).ok_or(NetError::Crypto)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn bit_layout_vectors() {
        assert_eq!(sas_from_exporter([0; 8]).unwrap().expose(), &[0, 0, 0, 0]);
        assert_eq!(
            sas_from_exporter([0xFF; 8]).unwrap().expose(),
            &[2047, 2047, 2047, 2047]
        );
        // 0x0123456789ABCDEF: üst 44 bit = 0x0123456789A
        // → 00000001001 00011010001 01011001111 00010011010 = 9, 209, 719, 154
        let w = sas_from_exporter(0x0123_4567_89AB_CDEF_u64.to_be_bytes()).unwrap();
        assert_eq!(w.expose(), &[9, 209, 719, 154]);
        // Alt 20 bit kelimeleri etkilemez.
        let w2 = sas_from_exporter(0x0123_4567_89A0_0000_u64.to_be_bytes()).unwrap();
        assert_eq!(w2.expose(), w.expose());
    }
}
