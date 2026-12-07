//! Tohum corpus üretici: `cargo run --bin gen_seeds -- <çıkış-dizini>`.
//! Ürün kodlayıcılarıyla geçerli örnekler yazar (sabit, sır içermeyen test değerleri).

use std::net::SocketAddr;
use std::path::Path;
use std::time::Instant;

use sv_core::net::control::{
    AuthResultCode, ByeReason, Candidate, CandidateList, Capabilities, ControlMessage,
    MAX_FRAME_LEN,
};
use sv_core::net::datagram::{
    AudioFlags, MAX_DATAGRAM_LEN, ReceiverReport, encode_audio, encode_receiver_report,
};
use sv_core::redact::{AuthTag, LegId, PublicKey, SecretBytes};
use sv_net::invite::HostInvite;
use sv_secrets::store::{PinPolicy, SecretRecord};

fn write(dir: &Path, target: &str, name: &str, data: &[u8]) {
    let d = dir.join(target);
    std::fs::create_dir_all(&d).expect("dizin");
    std::fs::write(d.join(name), data).expect("yaz");
}

fn main() {
    let out = std::env::args().nth(1).expect("çıkış dizini");
    let dir = Path::new(&out);

    let mut b = [0u8; MAX_DATAGRAM_LEN];
    let n = encode_audio(AudioFlags::empty(), 1, 960, &[0x55; 60], &mut b).expect("ses");
    write(dir, "datagram", "audio", &b[..n]);
    let n = encode_audio(AudioFlags::SILENCE, 2, 1920, &[], &mut b).expect("sessizlik");
    write(dir, "datagram", "silence", &b[..n]);
    let rr = ReceiverReport {
        interval_ms: 1000,
        expected: 50,
        received: 48,
        late: 1,
        concealed: 2,
        fec_recovered: 0,
        jitter_ms: 7,
        buffer_depth_ms: 40,
    };
    let n = encode_receiver_report(3, &rr, &mut b).expect("rapor");
    write(dir, "datagram", "rr", &b[..n]);

    let mut cl = CandidateList::new();
    for a in ["127.0.0.1:4000", "[::1]:4001"] {
        let a: SocketAddr = a.parse().expect("adres");
        cl.push(Candidate::new(a).expect("aday")).expect("liste");
    }
    let msgs = [
        ControlMessage::Hello {
            major: 1,
            minor: 0,
            capabilities: Capabilities::RECEIVER_REPORT,
        },
        ControlMessage::Auth {
            tag: AuthTag::from_bytes([7; 32]),
        },
        ControlMessage::AuthResult {
            code: AuthResultCode::InviteAlreadyUsed,
        },
        ControlMessage::MediaState {
            muted: true,
            deafened: false,
        },
        ControlMessage::NsState { applied: true },
        ControlMessage::CandidateUpdate { candidates: cl },
        ControlMessage::BitrateHint {
            max_bitrate_bps: 24_000,
        },
        ControlMessage::KeepLeg {
            leg: LegId::from_bytes([9; 16]),
        },
        ControlMessage::Bye {
            reason: ByeReason::Hangup,
        },
        ControlMessage::SasConfirmed,
    ];
    let mut all = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        let mut f = [0u8; MAX_FRAME_LEN];
        let n = m.encode_frame(&mut f).expect("çerçeve");
        write(dir, "control_frame", &format!("m{i}"), &f[..n]);
        all.extend_from_slice(&f[..n]);
    }
    write(dir, "control_frame", "all", &all);

    let (_h, code) = HostInvite::create(
        PublicKey::from_bytes([3; 32]),
        cl,
        std::time::Duration::from_secs(300),
        1_700_000_000,
        Instant::now(),
    )
    .expect("davet");
    let text = code.encode();
    write(dir, "invite_text", "invite", text.expose().as_bytes());
    let raw = data_encoding_free_decode(&text.expose()[3..]);
    write(dir, "invite_binary", "invite", &raw);
    let mut body = vec![0xFF];
    body.extend_from_slice(&raw[..raw.len() - 4]);
    write(dir, "invite_binary", "invite_body", &body);

    let mut rec = SecretRecord::new(SecretBytes::new([1; 32]));
    write(dir, "secrets_record", "no_peer", &rec.encode()[..]);
    rec.pin_peer(
        PublicKey::from_bytes([2; 32]),
        1_700_000_000,
        PinPolicy::OnlyIfEmpty,
    )
    .expect("sabitle");
    write(dir, "secrets_record", "peer", &rec.encode()[..]);
}

/// RFC 4648 base32 (dolgusuz) çözücü; ek bağımlılık olmadan tohum üretmek için.
fn data_encoding_free_decode(s: &str) -> Vec<u8> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = A.iter().position(|&x| x == c).expect("base32") as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}
