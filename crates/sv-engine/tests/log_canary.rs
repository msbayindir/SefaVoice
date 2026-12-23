//! Log kanaryası (REVIEW T005-B2): gerçek bir `sendmsg` hatası `quinn_udp`'nin WARN
//! uyarısını (hedef IP:port + kaynak IP) üretir; [`sv_engine::logging::targets`] süzgeciyle
//! bu metin yazılmaz.
//!
//! Tetikleyici: QUIC uç noktası 127.0.0.1'e bağlı, `127.255.255.255:9`'a (loopback yayın
//! adresi) arar. Linux `SO_BROADCAST` olmadan yayın hedefine `sendmsg`'i `EACCES` ile reddeder;
//! paket makineden çıkmaz (loopback). quinn-udp bu hatayı `quinn_udp` hedefinde WARN düzeyinde
//! IP'leriyle loglar.
//!
//! Her kip ayrı alt süreçte çalışır (küresel `tracing` aboneliği ve süreç başına bir kez
//! loglanan quinn-udp uyarısı yüzünden):
//! - `control`: düzeltmeden önceki süzgeç (üçüncü taraf en çok DEBUG). Uyarının gerçekten
//!   üretildiğini ve IP içerdiğini gösterir (kanaryanın dişi).
//! - `fixed`: ürün süzgeci. IP/port biçimi bulunmamalı.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt as _;

const MODE_ENV: &str = "SV_ENGINE_LOG_CANARY_MODE";
const TARGET: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 255, 255, 255)), 9);

/// Düzeltmeden önceki süzgeç (logging.rs'in eski `targets`'ı): üçüncü taraf en çok DEBUG.
fn pre_fix_filter(level: LevelFilter) -> Targets {
    sv_engine::logging::OWN_TARGETS.iter().fold(
        Targets::new().with_default(level.min(LevelFilter::DEBUG)),
        |t, n| t.with_target(*n, level),
    )
}

/// Alt süreç gövdesi: `MODE_ENV` yoksa hiçbir şey yapmaz.
#[test]
fn canary_child() {
    let Some(mode) = std::env::var_os(MODE_ENV) else {
        return;
    };
    let fmt = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false);
    let registry = tracing_subscriber::registry().with(fmt);
    match mode.to_str() {
        Some("control") => {
            tracing::subscriber::set_global_default(
                registry.with(pre_fix_filter(LevelFilter::TRACE)),
            )
            .unwrap();
        }
        Some("fixed") => {
            tracing::subscriber::set_global_default(
                registry.with(sv_engine::logging::targets(LevelFilter::TRACE)),
            )
            .unwrap();
        }
        _ => panic!("bilinmeyen kip"),
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let lo = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let a = sv_net::transport::SvEndpoint::bind(
            lo,
            sv_net::identity::Identity::generate().unwrap(),
            sv_net::transport::EndpointOptions::default(),
        )
        .unwrap();
        let peer = sv_net::identity::Identity::generate().unwrap().public_key();
        let r =
            tokio::time::timeout(Duration::from_millis(1_500), a.dial_pinned(TARGET, peer)).await;
        eprintln!("CANARY-DIAL-DONE ok={}", matches!(r, Ok(Ok(_))));
    });
}

fn run_child(mode: &str) -> String {
    let exe = std::env::current_exe().unwrap();
    let out = std::process::Command::new(exe)
        .args(["--exact", "canary_child", "--nocapture", "--test-threads=1"])
        .env(MODE_ENV, mode)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{mode}: {stdout}\n{stderr}");
    assert!(stderr.contains("CANARY-DIAL-DONE"), "{mode}: {stderr}");
    stderr
}

/// Metinde IPv4 noktalı dörtlü, IPv6 `::` ya da `[`…`]:port` biçimi var mı?
fn find_ip(text: &str) -> Option<String> {
    for line in text.lines() {
        if line.contains("CANARY-DIAL-DONE") {
            continue;
        }
        for tok in line.split(|c: char| !(c.is_ascii_hexdigit() || c == '.' || c == ':')) {
            let parts: Vec<_> = tok.split('.').collect();
            if parts.len() >= 4
                && parts.iter().take(4).all(|p| {
                    let d = p.split(':').next().unwrap_or("");
                    !d.is_empty() && d.len() <= 3 && d.bytes().all(|b| b.is_ascii_digit())
                })
            {
                return Some(line.to_string());
            }
            if tok.contains("::") {
                return Some(line.to_string());
            }
        }
    }
    None
}

#[test]
fn ip_finder_finds_addresses() {
    assert!(find_ip("x destination: 127.255.255.255:9, src_ip: None").is_some());
    assert!(find_ip("dst [::1]:443").is_some());
    assert!(find_ip("peer fe80::1").is_some());
    assert!(find_ip("call: port 4433 dinleniyor; 1.5 s").is_none());
    assert!(find_ip("sürüm 0.11.12").is_none());
}

#[test]
fn quinn_udp_sendmsg_warning_never_reaches_log() {
    let control = run_child("control");
    let leaked = control.contains("quinn_udp") && find_ip(&control).is_some();
    if cfg!(target_os = "linux") {
        // Kanaryanın dişi: düzeltmesiz süzgeçte gerçek uyarı IP ile yazılır.
        assert!(
            leaked,
            "tetikleyici quinn_udp uyarısı üretmedi (kanarya geçersiz):\n{control}"
        );
    } else {
        // Yayın hedefine gönderim her işletim sisteminde reddedilmez; tetiklenemezse
        // açıkça yazılır (sessiz geçiş yok), ürün süzgeci yine denetlenir.
        eprintln!(
            "UYARI: bu platformda kanarya tetiklenemedi (quinn_udp uyarısı: {leaked}); \
             ürün süzgeci yine denetleniyor"
        );
    }
    let fixed = run_child("fixed");
    assert!(!fixed.contains("quinn_udp"), "{fixed}");
    assert!(!fixed.contains("sendmsg"), "{fixed}");
    assert!(find_ip(&fixed).is_none(), "logda IP: {:?}", find_ip(&fixed));
}

// --- T024: IPv6 -------------------------------------------------------------

const MODE_ENV_V6: &str = "SV_ENGINE_LOG_CANARY_MODE_V6";
/// Belgeleme öneki (2001:db8::/32); metinde tanınabilir.
const TARGET_V6: SocketAddr = SocketAddr::new(
    IpAddr::V6(std::net::Ipv6Addr::new(
        0x2001, 0xdb8, 0xca, 0xfe, 0, 0, 0, 9,
    )),
    9,
);
const TARGET_V6_TEXT: &str = "2001:db8:ca:fe";

/// Alt süreç gövdesi (IPv6): `MODE_ENV_V6` yoksa hiçbir şey yapmaz. Tetikleyici: yalnız IPv4
/// soketi olan uçtan IPv6 hedefine yoklama. Çekirdek `sendmsg`'i `EAFNOSUPPORT` ile reddeder
/// (paket çıkmaz, IPv6 gerekmez); quinn-udp hedefi WARN düzeyinde loglar. Ardından IPv6 soketi
/// istenmiş uçtan (varsa `::1`'den) aynı hedef aranır ve yoklanır.
#[test]
fn canary_child_v6() {
    let Some(mode) = std::env::var_os(MODE_ENV_V6) else {
        return;
    };
    let fmt = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false);
    let reg = tracing_subscriber::registry().with(fmt);
    match mode.to_str() {
        Some("control") => {
            tracing::subscriber::set_global_default(reg.with(pre_fix_filter(LevelFilter::TRACE)))
        }
        Some("fixed") => tracing::subscriber::set_global_default(
            reg.with(sv_engine::logging::targets(LevelFilter::TRACE)),
        ),
        _ => panic!("bilinmeyen kip"),
    }
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use sv_net::identity::Identity;
        use sv_net::transport::{EndpointOptions, SvEndpoint};
        let lo = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let id = || Identity::generate().unwrap();
        let v4 = SvEndpoint::bind(lo, id(), EndpointOptions::default()).unwrap();
        let _ = v4.probe(TARGET_V6).await;
        // `::1`'e bağlı soketten belgeleme adresine gönderim makineden çıkamaz.
        let dual = SvEndpoint::bind_with_ipv6(lo, id(), EndpointOptions::default()).unwrap();
        let _ = dual.probe(TARGET_V6).await;
        let dial = dual.dial_pinned(TARGET_V6, id().public_key());
        let _ = tokio::time::timeout(Duration::from_millis(500), dial).await;
        eprintln!("CANARY-DIAL-DONE ipv6={:?}", dual.ipv6_state());
    });
}

/// T024 (j): IPv6 adresi de ürün süzgecinden hiçbir düzeyde geçmez.
#[test]
fn ipv6_address_never_reaches_log() {
    let run = |mode: &str| {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "canary_child_v6",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(MODE_ENV_V6, mode)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{mode}: {stderr}");
        assert!(stderr.contains("CANARY-DIAL-DONE"), "{mode}: {stderr}");
        stderr
    };
    let control = run("control");
    let leaked = control.contains("quinn_udp") && control.contains(TARGET_V6_TEXT);
    if cfg!(target_os = "linux") {
        assert!(
            leaked,
            "tetikleyici IPv6 adresli uyarı üretmedi (kanarya geçersiz):\n{control}"
        );
    } else {
        eprintln!(
            "UYARI: bu platformda IPv6 kanaryası tetiklenemeyebilir (uyarı: {leaked}); ürün \
             süzgeci yine denetleniyor"
        );
    }
    let fixed = run("fixed");
    assert!(!fixed.contains("quinn_udp"), "{fixed}");
    assert!(!fixed.contains(TARGET_V6_TEXT), "{fixed}");
    assert!(find_ip(&fixed).is_none(), "logda IP: {:?}", find_ip(&fixed));
}
