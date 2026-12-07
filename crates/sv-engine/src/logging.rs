//! Log hedef süzgeci (ADR-010, T004-O8, REVIEW T005-B2).
//!
//! **Varsayılan:** yalnız kendi crate'lerimizin ([`OWN_TARGETS`]) hedefleri istenen düzeyde
//! açıktır; **üçüncü taraf hedeflerin tamamı (quinn, quinn_proto, quinn_udp, rustls, wasapi,
//! cpal, tokio…) her düzeyde KAPALIDIR** (ERROR dahil). Gerekçe: `quinn_udp` `sendmsg`
//! hatasında (ağ kopması, uykudan dönüş, Wi-Fi değişimi) **WARN** düzeyinde hedef IP:port ve
//! kaynak IP'yi yazar; "IP hiçbir log düzeyinde yazılmaz" kuralı (SECURITY #18) üçüncü taraf
//! metnini denetleyemediğimiz için ancak hedefi kapatarak sağlanır. Kendi kodumuz
//! adres/anahtar/davet yazmaz (redakte eden tipler).
//!
//! **Tanılama anahtarı** ([`ThirdPartyLogs::DeveloperDiagnostics`]): yalnız geliştirici
//! içindir. Üçüncü taraf hedefleri en çok DEBUG düzeyinde açar; **IP adresi ve port
//! sızdırabilir** (ör. `quinn_proto` bağlantı olayları). Ürün derlemesinde ve kullanıcıdan
//! toplanan loglarda kullanılmaz. Bu anahtar da [`ALWAYS_OFF_TARGETS`]'i (`quinn_udp`) asla
//! açmaz.
//!
//! RT thread'leri log yazmaz; süzgeç yalnız RT dışı yazıcı içindir.

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;

/// Kendi crate'lerimizin ve araç ikililerinin hedef önekleri.
pub const OWN_TARGETS: &[&str] = &[
    "sv_core",
    "sv_audio_io",
    "sv_dsp_core",
    "sv_dsp",
    "sv_ai",
    "sv_codec",
    "sv_jitter",
    "sv_net",
    "sv_engine",
    "sv_platform",
    "sv_secrets",
    "sv_ui",
    "sv_app",
    "sv_tools",
    "call",
    "loopback",
    "codec_sim",
];

/// Tanılama anahtarı açıkken bile kapalı kalan üçüncü taraf hedefler: `sendmsg` hatasında
/// hedef/kaynak IP yazar (quinn-udp 0.5, `log_sendmsg_error`).
pub const ALWAYS_OFF_TARGETS: &[&str] = &["quinn_udp"];

/// Tanılama anahtarında üçüncü taraf hedeflerin üst sınırı (TRACE paket içeriği ve anahtar
/// türevi içerebilir; hiçbir ayarda açılmaz).
pub const THIRD_PARTY_DIAGNOSTIC_MAX: LevelFilter = LevelFilter::DEBUG;

/// Üçüncü taraf log hedefleri.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThirdPartyLogs {
    /// Hepsi kapalı (varsayılan; ürün).
    #[default]
    Off,
    /// **Yalnız geliştirici:** en çok DEBUG; IP/port sızdırabilir. [`ALWAYS_OFF_TARGETS`]
    /// yine kapalı.
    DeveloperDiagnostics,
}

/// Varsayılan süzgeç: kendi hedeflerimiz `level`'da, üçüncü taraf her düzeyde kapalı.
pub fn targets(level: LevelFilter) -> Targets {
    targets_with(level, ThirdPartyLogs::Off)
}

/// Süzgeç. Kendi hedeflerimiz `level`'da; üçüncü taraf `third` ile.
pub fn targets_with(level: LevelFilter, third: ThirdPartyLogs) -> Targets {
    let default = match third {
        ThirdPartyLogs::Off => LevelFilter::OFF,
        ThirdPartyLogs::DeveloperDiagnostics => level.min(THIRD_PARTY_DIAGNOSTIC_MAX),
    };
    let t = OWN_TARGETS
        .iter()
        .fold(Targets::new().with_default(default), |t, name| {
            t.with_target(*name, level)
        });
    ALWAYS_OFF_TARGETS
        .iter()
        .fold(t, |t, name| t.with_target(*name, LevelFilter::OFF))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use tracing::Level;

    const THIRD: [&str; 9] = [
        "quinn",
        "quinn_proto::connection",
        "quinn_udp",
        "quinn_udp::imp",
        "rustls::client",
        "wasapi",
        "cpal",
        "tokio",
        "h2",
    ];

    #[test]
    fn third_party_off_at_every_level_by_default() {
        for level in [LevelFilter::TRACE, LevelFilter::INFO, LevelFilter::ERROR] {
            let t = targets(level);
            for name in THIRD {
                for l in [Level::ERROR, Level::WARN, Level::INFO, Level::DEBUG] {
                    assert!(!t.would_enable(name, &l), "{name} {l}");
                }
            }
        }
        let t = targets(LevelFilter::TRACE);
        assert!(t.would_enable("sv_net::transport", &Level::TRACE));
        assert!(t.would_enable("call", &Level::TRACE));
    }

    #[test]
    fn diagnostics_cap_at_debug_and_never_open_quinn_udp() {
        let t = targets_with(LevelFilter::TRACE, ThirdPartyLogs::DeveloperDiagnostics);
        for name in [
            "quinn",
            "quinn_proto::connection",
            "rustls::client",
            "wasapi",
        ] {
            assert!(t.would_enable(name, &Level::DEBUG), "{name}");
            assert!(!t.would_enable(name, &Level::TRACE), "{name}");
        }
        for l in [Level::ERROR, Level::WARN, Level::DEBUG] {
            assert!(!t.would_enable("quinn_udp", &l));
            assert!(!t.would_enable("quinn_udp::imp", &l));
        }
    }

    #[test]
    fn lower_levels_apply_to_own_targets() {
        let t = targets(LevelFilter::WARN);
        assert!(!t.would_enable("sv_engine", &Level::INFO));
        assert!(t.would_enable("sv_engine", &Level::WARN));
        assert!(!t.would_enable("rustls", &Level::ERROR));
    }
}
