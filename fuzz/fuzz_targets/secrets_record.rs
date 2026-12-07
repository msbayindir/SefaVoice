//! Sır kaydı düz metin blob çözücüsü (DPAPI açtıktan sonra; disk girdisi güvenilmez).
//!
//! Kanonik denetim sürüme göre (T006-O3): v2 kabul edilen blob kanoniktir
//! (`encode() == data`); v1 boş adres listesiyle okunur ve v2'ye yükseltilerek yazılır
//! (`decode(encode())` başarılı, kimlik ve eş aynı, adres listesi boş).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_secrets::store::{RECORD_VERSION, RECORD_VERSION_V1, SecretRecord};

fuzz_target!(|data: &[u8]| {
    let Ok(rec) = SecretRecord::decode(data) else {
        return;
    };
    let enc = rec.encode();
    match data.get(4).copied() {
        Some(RECORD_VERSION) => assert_eq!(&enc[..], data),
        Some(RECORD_VERSION_V1) => {
            assert_eq!(rec.peer_addr_count(), 0);
            let back = SecretRecord::decode(&enc[..]).expect("yükseltilmiş kayıt çözülmeli");
            assert_eq!(back.identity_seed().expose(), rec.identity_seed().expose());
            match (back.peer(), rec.peer()) {
                (None, None) => {}
                (Some(a), Some(b)) => {
                    assert_eq!(a.public_key.as_bytes(), b.public_key.as_bytes());
                    assert_eq!(a.paired_at_unix, b.paired_at_unix);
                }
                _ => panic!("yükseltmede eş değişti"),
            }
            assert_eq!(back.peer_addr_count(), 0);
            assert_eq!(&back.encode()[..], &enc[..]);
        }
        v => panic!("bilinmeyen sürüm kabul edildi: {v:?}"),
    }
});
