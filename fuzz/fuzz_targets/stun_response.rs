//! STUN Binding yanıtı ayrıştırıcısı (T010; güvenilmeyen ağ girdisi). İşlem kimliği girdinin
//! kendisinden alınır ki fuzzer eşleşen yola ulaşsın; ayrıca sabit kimlikle de denenir.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_net::discovery::stun::{looks_like_stun, parse_binding_response, transaction_id};

fuzz_target!(|data: &[u8]| {
    let _ = looks_like_stun(data);
    let _ = parse_binding_response(data, &[0u8; 12]);
    if let Some(txid) = transaction_id(data) {
        // Dönen adres aday kurallarından ayrıca geçer (`SvEndpoint::stun_query`).
        let _ = parse_binding_response(data, &txid);
    }
});
