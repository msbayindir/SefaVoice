//! İkili davet çözücüsü. Sağlama toplamı (SHA-256 ilk 4 B) rastgele girdilerin çoğunu
//! erken reddeder; fuzzer'ın gövdeye ulaşması için girdinin ilk baytı 0xFF ise geçerli
//! sağlama toplamı hedef içinde eklenir (gövde ayrıştırıcısı ayrıca sınanır).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_net::invite::{InviteCode, MAX_INVITE_BIN_LEN};

fuzz_target!(|data: &[u8]| {
    let _ = InviteCode::decode_binary(data);
    if let Some((&0xFF, body)) = data.split_first() {
        if body.len() + 4 > MAX_INVITE_BIN_LEN {
            return;
        }
        let mut buf = [0u8; MAX_INVITE_BIN_LEN];
        buf[..body.len()].copy_from_slice(body);
        let d = ring_sha256(body);
        buf[body.len()..body.len() + 4].copy_from_slice(&d[..4]);
        if let Ok(code) = InviteCode::decode_binary(&buf[..body.len() + 4]) {
            // Metin biçimine çevrilip geri çözülür.
            let again = InviteCode::decode(code.encode().expose()).expect("yeniden çözülmeli");
            assert_eq!(again.session_id(), code.session_id());
            assert_eq!(again.candidates().len(), code.candidates().len());
        }
    }
});

fn ring_sha256(b: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, b);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}
