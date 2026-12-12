//! Kontrol stream çerçevesi: 2 B önek (gövde okunmadan denetlenir) + gövde çözücü.
//! Girdi, art arda çerçeveler olarak okunur (stream'in gördüğü bayt dizisi).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_core::net::control::{
    ControlMessage, FRAME_PREFIX_LEN, MAX_BODY_LEN, MAX_FRAME_LEN, body_len_from_prefix,
};

fuzz_target!(|data: &[u8]| {
    let mut rest = data;
    let mut body_buf = [0u8; MAX_BODY_LEN];
    while rest.len() >= FRAME_PREFIX_LEN {
        let (prefix, tail) = rest.split_at(FRAME_PREFIX_LEN);
        let Ok(len) = body_len_from_prefix([prefix[0], prefix[1]]) else {
            return;
        };
        assert!((1..=MAX_BODY_LEN).contains(&len));
        if tail.len() < len {
            return;
        }
        let (body, tail) = tail.split_at(len);
        // Üretimdeki gibi sabit tampona kopyala.
        body_buf[..len].copy_from_slice(body);
        if let Ok(msg) = ControlMessage::decode_body(&body_buf[..len]) {
            // Kabul edilen mesaj yeniden kodlanır ve yeniden çözülür (aynı bayt).
            let mut frame = [0u8; MAX_FRAME_LEN];
            let n = msg.encode_frame(&mut frame).expect("yeniden kodlanmalı");
            let again = ControlMessage::decode_body(&frame[FRAME_PREFIX_LEN..n])
                .expect("yeniden çözülmeli");
            let mut frame2 = [0u8; MAX_FRAME_LEN];
            let n2 = again.encode_frame(&mut frame2).expect("yeniden kodlanmalı");
            assert_eq!(&frame[..n], &frame2[..n2]);
            assert_eq!(msg.kind_code(), again.kind_code());
        } else {
            return;
        }
        rest = tail;
    }
});
