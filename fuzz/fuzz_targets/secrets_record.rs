//! Sır kaydı düz metin blob çözücüsü (DPAPI açtıktan sonra; disk girdisi güvenilmez).
//!
//! Kanonik denetim sürüme göre (T006-O3, T016-B): v3 kabul edilen blob kanoniktir
//! (`encode() == data`); v2 adresleri kanıtsız ("eski") okunur ve v3'e yükseltilerek yazılır
//! (adresler aynı sırada, kanıt zamanları 0); v1 boş adres listesiyle okunur ve v3'e yükseltilir
//! (`decode(encode())` başarılı, kimlik ve eş aynı, adres listesi boş).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_secrets::store::{RECORD_VERSION, RECORD_VERSION_V1, RECORD_VERSION_V2, SecretRecord};

fuzz_target!(|data: &[u8]| {
    let Ok(rec) = SecretRecord::decode(data) else {
        return;
    };
    let enc = rec.encode();
    match data.get(4).copied() {
        Some(RECORD_VERSION) => {
            assert_eq!(&enc[..], data);
            assert!(!rec.addrs_from_legacy());
        }
        Some(RECORD_VERSION_V2) => {
            assert_eq!(rec.addrs_from_legacy(), rec.peer_addr_count() > 0);
            assert!(rec.peer_addrs_proven().all(|(_, t)| t == 0));
            let back = SecretRecord::decode(&enc[..]).expect("yükseltilmiş kayıt çözülmeli");
            assert!(!back.addrs_from_legacy());
            assert_eq!(back.identity_seed().expose(), rec.identity_seed().expose());
            assert_eq!(back.peer().is_some(), rec.peer().is_some());
            let a: Vec<_> = back.peer_addrs().map(|p| p.expose()).collect();
            let b: Vec<_> = rec.peer_addrs().map(|p| p.expose()).collect();
            assert_eq!(a, b, "yükseltmede adres kaybı");
            assert_eq!(&back.encode()[..], &enc[..]);
        }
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
