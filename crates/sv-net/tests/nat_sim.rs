//! Süreç içi NAT benzetimiyle delik açma (T010). Gerçek `SvEndpoint` + gerçek QUIC, sanal
//! UDP ağı üzerinde ([`sv_net::impair::simnet`]): iki taraf NAT arkasında, dış adreslerini
//! sanal ağdaki **sahte** STUN sunucusundan (aynı soketten) öğrenir, davet + yanıt kodu
//! alışverişi yapar ve **aynı anda** birbirini arar. Gerçek ağ ya da dış sunucu yoktur.
//!
//! Beklenen sonuçlar (RFC 4787 davranışları):
//! - koni (port kısıtlı) ↔ koni (port kısıtlı): delinir;
//! - tam koni ↔ simetrik: delinir (simetrik taraf yeni eşlemeyle gelir, tam koni kabul eder);
//! - port kısıtlı ↔ simetrik ve simetrik ↔ simetrik: **delinmez** (relay gerekir; T010 kapsamı
//!   dışında, relay tasarım notu) — test bu sınırlamayı açıkça belgeler.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sv_core::net::control::{Candidate, CandidateList};
use sv_net::discovery::stun::{
    MAX_STUN_MESSAGE_LEN, encode_binding_success, looks_like_stun, transaction_id,
};
use sv_net::identity::Identity;
use sv_net::impair::simnet::{NatKind, SimNet};
use sv_net::invite::{InviteCode, ResponseCode};
use sv_net::limits::HandshakeGate;
use sv_net::transport::{EndpointOptions, SvEndpoint};

fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

fn cands(addr: SocketAddr) -> CandidateList {
    let mut l = CandidateList::new();
    l.push(Candidate::new(addr).unwrap()).unwrap();
    l
}

fn ep(net: &SimNet, at: SocketAddr) -> SvEndpoint {
    SvEndpoint::with_abstract_socket(
        net.bind(at),
        Identity::generate().unwrap(),
        EndpointOptions::default(),
        HandshakeGate::new(Instant::now()),
    )
    .unwrap()
}

/// Sanal ağdaki sahte STUN sunucusu (gördüğü kaynak adresi döndürür).
fn fake_stun(net: &SimNet, at: SocketAddr) -> tokio::task::JoinHandle<()> {
    let sock = net.bind(at);
    tokio::spawn(async move {
        loop {
            let (req, from) = sock.recv_from().await;
            if !looks_like_stun(&req) {
                continue;
            }
            let Some(txid) = transaction_id(&req) else {
                continue;
            };
            let mut out = [0u8; MAX_STUN_MESSAGE_LEN];
            if let Some(n) = encode_binding_success(&txid, from, &[], &mut out) {
                sock.send_to(&out[..n], from);
            }
        }
    })
}

/// İki yönlü davetle eşzamanlı arama; `window` içinde en az bir bacak kurulursa süreyi döner.
async fn punch(host_nat: Option<NatKind>, joiner_nat: Option<NatKind>) -> Option<Duration> {
    let net = SimNet::new();
    let host_in = SocketAddr::new(ip(10, 0, 0, 2), 5000);
    let joiner_in = SocketAddr::new(ip(10, 1, 0, 2), 6000);
    if let Some(k) = host_nat {
        net.add_nat(ip(198, 51, 100, 1), k, &[host_in.ip()]);
    }
    if let Some(k) = joiner_nat {
        net.add_nat(ip(203, 0, 113, 1), k, &[joiner_in.ip()]);
    }
    let stun = SocketAddr::new(ip(192, 0, 2, 10), 3478);
    let stun_task = fake_stun(&net, stun);
    let host = ep(&net, host_in);
    let joiner = ep(&net, joiner_in);

    // Dış adresler (QUIC ile aynı soketten STUN). NAT'sız uçta iç adres özeldir (10/8) ve
    // STUN sonucu olarak reddedilir (DÜŞÜK-3); orada uç doğrudan kendi adresini kullanır.
    let host_pub = match host_nat {
        Some(_) => host.stun_query(stun).await.unwrap(),
        None => host_in,
    };
    let joiner_pub = match joiner_nat {
        Some(_) => joiner.stun_query(stun).await.unwrap(),
        None => joiner_in,
    };
    if host_nat.is_some() {
        assert_eq!(host_pub.ip(), ip(198, 51, 100, 1));
    }

    let (_inv, code) = host
        .host_invite(cands(host_pub), Duration::from_secs(300))
        .unwrap();
    let code = Arc::new(InviteCode::decode(code.encode().expose()).unwrap());
    joiner.set_joining(Some(code.clone()));
    joiner.set_listening(true);
    let text = ResponseCode::create(&code, joiner.public_key(), &cands(joiner_pub)).unwrap();
    let (jpk, _) = host
        .accept_response(&ResponseCode::decode(text.expose()).unwrap())
        .unwrap();

    let host = Arc::new(host);
    let joiner = Arc::new(joiner);
    let t0 = Instant::now();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<&'static str>(8);
    let mut tasks = Vec::new();
    {
        let (h, tx) = (host.clone(), tx.clone());
        tasks.push(tokio::spawn(async move {
            if h.dial_joiner(joiner_pub, jpk).await.is_ok() {
                let _ = tx.send("host→joiner").await;
            }
        }));
    }
    {
        let (j, c, tx) = (joiner.clone(), code.clone(), tx.clone());
        tasks.push(tokio::spawn(async move {
            if j.dial_invite(host_pub, &c).await.is_ok() {
                let _ = tx.send("joiner→host").await;
            }
        }));
    }
    drop(tx);
    let got = tokio::time::timeout(Duration::from_secs(8), rx.recv())
        .await
        .ok()
        .flatten();
    for t in tasks {
        t.abort();
    }
    stun_task.abort();
    got.map(|_| t0.elapsed())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_nat_connects() {
    assert!(punch(None, None).await.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cone_to_cone_punches() {
    for _ in 0..3 {
        let d = punch(Some(NatKind::PortRestricted), Some(NatKind::PortRestricted))
            .await
            .expect("port kısıtlı koni ↔ koni delinmeli");
        println!("ölçüm: koni↔koni delme {d:?} (sanal ağ, gecikmesiz)");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_cone_to_symmetric_punches() {
    assert!(
        punch(Some(NatKind::FullCone), Some(NatKind::Symmetric))
            .await
            .is_some()
    );
    assert!(
        punch(Some(NatKind::Symmetric), Some(NatKind::FullCone))
            .await
            .is_some()
    );
}

/// Bilinen sınırlama: simetrik NAT'ı port kısıtlı ya da simetrik NAT'la doğrudan delmek
/// mümkün değildir (relay gerekir). Bu test sınırlamayı belgeler; geçmesi "delinemedi"
/// demektir.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn symmetric_against_restricted_does_not_punch() {
    assert!(
        punch(Some(NatKind::PortRestricted), Some(NatKind::Symmetric))
            .await
            .is_none()
    );
    assert!(
        punch(Some(NatKind::Symmetric), Some(NatKind::Symmetric))
            .await
            .is_none()
    );
}
