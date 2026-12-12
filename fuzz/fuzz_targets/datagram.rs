//! Ses/alıcı raporu datagram ayrıştırıcısı (RX sıcak yolu; ağdan gelen her datagram).
#![no_main]

use libfuzzer_sys::fuzz_target;
use sv_core::net::datagram::{
    Datagram, MAX_DATAGRAM_LEN, encode_audio, encode_receiver_report, parse_datagram,
};

fuzz_target!(|data: &[u8]| {
    let Ok(d) = parse_datagram(data) else {
        return;
    };
    // Kabul edilen her datagram yeniden kodlanabilir ve aynı baytları verir (kanonik).
    let mut out = [0u8; MAX_DATAGRAM_LEN];
    let n = match d {
        Datagram::Audio(a) => encode_audio(a.flags, a.seq, a.timestamp, a.payload, &mut out),
        Datagram::ReceiverReport { seq, report } => encode_receiver_report(seq, &report, &mut out),
    }
    .expect("kabul edilen datagram yeniden kodlanmalı");
    assert_eq!(&out[..n], data, "kanonik olmayan kodlama kabul edildi");
});
