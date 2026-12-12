//! İki yönlü davetin yanıt kodu çözücüsü (T010): metin (`SVR1` + base32) ve ikili gövde.
//! Çözülen yanıt yeniden kodlanamaz (MAC davet sırrı ister); yalnız yapı ve sınırlar sınanır.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_net::invite::ResponseCode;

fuzz_target!(|data: &[u8]| {
    let _ = ResponseCode::decode_binary(data);
    if let Ok(s) = std::str::from_utf8(data) {
        if let Ok(r) = ResponseCode::decode(s) {
            assert!(!r.candidates().is_empty());
            assert!(r.candidates().len() <= sv_core::net::control::MAX_CANDIDATES);
        }
    }
});
