//! Davet metni çözücüsü (kullanıcının yapıştırdığı metin: güvenilmeyen girdi).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_net::invite::InviteCode;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    if let Ok(code) = InviteCode::decode(text) {
        let again = InviteCode::decode(code.encode().expose()).expect("yeniden çözülmeli");
        assert_eq!(again.session_id(), code.session_id());
        assert_eq!(again.expires_at_unix(), code.expires_at_unix());
        assert_eq!(
            again.host_public_key().as_bytes(),
            code.host_public_key().as_bytes()
        );
        assert_eq!(again.secret().expose(), code.secret().expose());
        assert_eq!(again.candidates().len(), code.candidates().len());
    }
});
