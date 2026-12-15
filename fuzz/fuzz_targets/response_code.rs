//! İki yönlü davetin yanıt kodu çözücüsü (T010): metin (`SVR1` + base32) ve ikili gövde.
//! Çözülen yanıt yeniden kodlanamaz (MAC davet sırrı ister); yalnız yapı ve sınırlar sınanır.
//!
//! T016-C: aynı hedef adres kodu çözücüsünü de (`SVA1` + base32; ikili gövde) sınar — yeni hedef
//! fuzz crate'inin `Cargo.toml`'unu değiştirmeyi gerektirirdi. Adres kodu kimlik doğrulamasızdır:
//! çözülen kod yeniden kodlanır ve aynı adayları verir (gidiş-dönüş), sınırlar korunur; tür
//! ayrımı (davet/yanıt/adres) hiçbir girdide çökmez.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_net::invite::{AddressCode, ResponseCode, code_kind};

fn check_address(a: &AddressCode) {
    let n = a.candidates().len();
    assert!((1..=sv_core::net::control::MAX_CANDIDATES).contains(&n));
    let text = AddressCode::create(a.candidates()).expect("çözülen kod yeniden kodlanmalı");
    let back = AddressCode::decode(text.expose()).expect("gidiş-dönüş");
    assert_eq!(back.candidates().as_slice(), a.candidates().as_slice());
}

fuzz_target!(|data: &[u8]| {
    let _ = ResponseCode::decode_binary(data);
    if let Ok(a) = AddressCode::decode_binary(data) {
        check_address(&a);
    }
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = code_kind(s);
        if let Ok(r) = ResponseCode::decode(s) {
            assert!(!r.candidates().is_empty());
            assert!(r.candidates().len() <= sv_core::net::control::MAX_CANDIDATES);
        }
        if let Ok(a) = AddressCode::decode(s) {
            check_address(&a);
        }
    }
});
