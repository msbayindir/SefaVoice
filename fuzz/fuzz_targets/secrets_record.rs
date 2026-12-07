//! Sır kaydı düz metin blob çözücüsü (DPAPI açtıktan sonra; disk girdisi güvenilmez).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_secrets::store::SecretRecord;

fuzz_target!(|data: &[u8]| {
    if let Ok(rec) = SecretRecord::decode(data) {
        // Katı çözücü: kabul edilen blob kanoniktir.
        assert_eq!(&rec.encode()[..], data);
    }
});
