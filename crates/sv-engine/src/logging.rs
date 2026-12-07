//! Log hedef süzgeci (ADR-010, T004-O8): kendi crate'lerimiz istenen düzeyde, üçüncü taraf
//! hedefler (quinn, rustls, wasapi, tokio…) **en çok DEBUG**. TRACE düzeyindeki üçüncü taraf
//! çıktısı paket içerikleri, adresler ya da anahtar türevleri içerebilir; hiçbir ayarda
//! açılmaz. Kendi kodumuz adres/anahtar/davet yazmaz (redakte eden tipler).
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

/// Üçüncü taraf hedeflerin üst sınırı.
pub const THIRD_PARTY_MAX: LevelFilter = LevelFilter::DEBUG;

/// `level`: kendi crate'lerimizin düzeyi. Diğer tüm hedefler `min(level, DEBUG)`.
pub fn targets(level: LevelFilter) -> Targets {
    let third = level.min(THIRD_PARTY_MAX);
    OWN_TARGETS
        .iter()
        .fold(Targets::new().with_default(third), |t, name| {
            t.with_target(*name, level)
        })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use tracing::Level;

    #[test]
    fn third_party_capped_at_debug() {
        let t = targets(LevelFilter::TRACE);
        for name in [
            "quinn",
            "quinn_proto::connection",
            "rustls::client",
            "wasapi",
            "tokio",
        ] {
            assert!(t.would_enable(name, &Level::DEBUG), "{name}");
            assert!(!t.would_enable(name, &Level::TRACE), "{name}");
        }
        assert!(t.would_enable("sv_net::transport", &Level::TRACE));
        assert!(t.would_enable("call", &Level::TRACE));
    }

    #[test]
    fn lower_levels_apply_to_everyone() {
        let t = targets(LevelFilter::WARN);
        assert!(!t.would_enable("quinn", &Level::INFO));
        assert!(!t.would_enable("sv_engine", &Level::INFO));
        assert!(t.would_enable("sv_engine", &Level::WARN));
        assert!(t.would_enable("rustls", &Level::ERROR));
    }
}
