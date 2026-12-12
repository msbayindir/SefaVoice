//! STUN Binding yanıtı ayrıştırıcısı (T010; güvenilmeyen ağ girdisi). İşlem kimliği girdinin
//! kendisinden alınır ki fuzzer eşleşen yola ulaşsın; ayrıca sabit kimlikle de denenir.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_net::discovery::stun::{looks_like_stun, parse_binding_response, transaction_id};
use sv_net::transport::stun_mapping_acceptable;

fuzz_target!(|data: &[u8]| {
    let _ = looks_like_stun(data);
    let _ = parse_binding_response(data, &[0u8; 12]);
    if let Some(txid) = transaction_id(data) {
        // Dönen adres sınıf kuralından geçer (`SvEndpoint::stun_query`; DÜŞÜK-3).
        if let Ok(a) = parse_binding_response(data, &txid) {
            let _ = stun_mapping_acceptable(a, false);
        }
    }
});
