//! Tohum corpus üretici: `cargo run --bin gen_seeds -- <çıkış-dizini>`.
//! Ürün kodlayıcılarıyla geçerli örnekler yazar (sabit, sır içermeyen test değerleri);
//! eski biçim (v1 sır kaydı) tohumları sabit baytlarla üretilir.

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
use sv_core::redact::{AuthTag, LegId, PeerAddr, PublicKey, SecretBytes};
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
        // T016-B (0x0B, gövdesiz).
        ControlMessage::CallAccepted,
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

    // T010: yanıt kodu (metin ve ikili) — davet rastgele değer içerir, her koşuda değişir.
    let decoded = sv_net::invite::InviteCode::decode(text.expose()).expect("davet");
    let mut rc = CandidateList::new();
    for a in [
        "203.0.113.9:51000",
        "[2001:db8::9]:51000",
        "192.168.1.20:51000",
    ] {
        rc.push(Candidate::new(a.parse().expect("adres")).expect("aday"))
            .expect("liste");
    }
    let resp = sv_net::invite::ResponseCode::create(&decoded, PublicKey::from_bytes([9; 32]), &rc)
        .expect("yanıt");
    write(dir, "response_code", "response", resp.expose().as_bytes());
    write(
        dir,
        "response_code",
        "response_bin",
        &data_encoding_free_decode(&resp.expose()[4..]),
    );

    // T010: STUN Binding yanıtları (belirlenimci).
    use sv_net::discovery::stun::{MAX_STUN_MESSAGE_LEN, encode_binding_success};
    let txid = [0xA5u8; 12];
    let mut sb = [0u8; MAX_STUN_MESSAGE_LEN];
    for (name, addr, extra) in [
        ("v4", "192.0.2.1:32853", &[][..]),
        (
            "v6",
            "[2001:db8:1234:5678:11:2233:4455:6677]:32853",
            &[][..],
        ),
        // Bilinmeyen isteğe bağlı öznitelik (0x8022 SOFTWARE, 4 B) ile.
        (
            "v4_software",
            "198.51.100.7:47000",
            &[0x80, 0x22, 0, 4, b't', b'e', b's', b't'][..],
        ),
    ] {
        let n = encode_binding_success(&txid, addr.parse().expect("adres"), extra, &mut sb)
            .expect("stun");
        write(dir, "stun_response", name, &sb[..n]);
    }

    // v1 tohumları: ürün kodlayıcısı artık yalnız v2 yazar; v1 (eski kayıt, okunup
    // yükseltilir) sabit baytlarla üretilir ki üretici yeniden çalışınca v2 yazmasın.
    write(dir, "secrets_record", "no_peer", &v1_record(None, [1; 32]));
    write(
        dir,
        "secrets_record",
        "peer",
        &v1_record(Some(([2; 32], 1_700_000_000)), [1; 32]),
    );

    // v3 tohumları (T016-B: adres kanıt zamanları): ürün kodlayıcısıyla. Önceki `v2_*`
    // tohumları (171 B) depoda sabit dosya olarak kalır; ürün kodlayıcısı artık v3 yazar.
    let mut rec = SecretRecord::new(SecretBytes::new([0x11; 32]));
    write(dir, "secrets_record", "v3_no_peer", &rec.encode()[..]);
    rec.pin_peer(
        PublicKey::from_bytes([0x22; 32]),
        1_700_000_000,
        PinPolicy::OnlyIfEmpty,
    )
    .expect("sabitle");
    write(dir, "secrets_record", "v3_peer_no_addrs", &rec.encode()[..]);
    set_addrs(&mut rec, &["192.0.2.10:47820", "[2001:db8::10]:47821"]);
    write(dir, "secrets_record", "v3_peer_addrs", &rec.encode()[..]);
    set_addrs(
        &mut rec,
        &[
            "198.51.100.7:47820",
            "192.168.1.20:47000",
            "[fe80::1%3]:47000",
            "203.0.113.9:1",
        ],
    );
    write(dir, "secrets_record", "v3_peer_4_addrs", &rec.encode()[..]);
    let proven: Vec<(PeerAddr, u64)> = rec
        .peer_addrs_proven()
        .zip([1_800_000_000u64, 0, 1_799_000_000, 0])
        .map(|((a, _), t)| (a, t))
        .collect();
    assert!(rec.set_peer_addrs_proven(&proven).expect("kanıt"));
    write(dir, "secrets_record", "v3_peer_4_addrs_proven", &rec.encode()[..]);
}

/// v1 sır kaydı (78 B): `"SVSR"`, sürüm `1`, eş bayrağı, 32 B kimlik tohumu,
/// 32 B eş anahtarı, 8 B eşleşme zamanı (big-endian). Eş yoksa son 40 B sıfır.
fn v1_record(peer: Option<([u8; 32], u64)>, seed: [u8; 32]) -> Vec<u8> {
    let mut v = Vec::with_capacity(78);
    v.extend_from_slice(b"SVSR");
    v.push(1);
    v.push(u8::from(peer.is_some()));
    v.extend_from_slice(&seed);
    let (pk, at) = peer.unwrap_or(([0; 32], 0));
    v.extend_from_slice(&pk);
    v.extend_from_slice(&at.to_be_bytes());
    assert_eq!(v.len(), sv_secrets::store::RECORD_LEN_V1);
    v
}

fn set_addrs(rec: &mut SecretRecord, addrs: &[&str]) {
    let list: Vec<PeerAddr> = addrs
        .iter()
        .map(|a| PeerAddr::new(a.parse::<SocketAddr>().expect("adres")))
        .collect();
    assert!(rec.set_peer_addrs(&list).expect("adresler"));
    assert_eq!(rec.peer_addr_count(), addrs.len());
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
