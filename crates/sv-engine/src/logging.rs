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
//! **Eşleşme (REVIEW T005-N8):** bir ad, hedefle ya **tam** eşleşir ya da hedef `ad::` ile
//! başlar (`sv_engine` ve `sv_engine::pipeline` açık; `sv_enginex`, `calloop` kapalı).
//! `tracing_subscriber::filter::Targets` düz `starts_with` kullandığından (`"call"`
//! `calloop`'u açar) kendi süzgecimiz ([`LogFilter`]) kullanılır.
//!
//! RT thread'leri log yazmaz; süzgeç yalnız RT dışı yazıcı içindir.

use tracing::level_filters::LevelFilter;
use tracing::subscriber::Interest;
use tracing::{Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// Kendi crate'lerimizin ve araç ikililerinin hedef adları (tam ad ya da `ad::` öneki).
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

/// `target`, `name`'e tam eşit mi ya da `name::` ile mi başlıyor (modül sınırında önek).
pub fn target_matches(target: &str, name: &str) -> bool {
    target
        .strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Log hedef süzgeci (küresel `Layer`; kapalı hedefin çağrı yeri hiç kaydedilmez).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogFilter {
    own: LevelFilter,
    third: LevelFilter,
}

impl LogFilter {
    /// Hedef için etkin düzey: [`ALWAYS_OFF_TARGETS`] → kapalı; [`OWN_TARGETS`] → kendi
    /// düzeyimiz; diğerleri → üçüncü taraf düzeyi.
    pub fn level_for(&self, target: &str) -> LevelFilter {
        if ALWAYS_OFF_TARGETS.iter().any(|n| target_matches(target, n)) {
            LevelFilter::OFF
        } else if OWN_TARGETS.iter().any(|n| target_matches(target, n)) {
            self.own
        } else {
            self.third
        }
    }

    /// `target` hedefinde `level` düzeyindeki olay yazılır mı.
    pub fn would_enable(&self, target: &str, level: &Level) -> bool {
        *level <= self.level_for(target)
    }

    fn allows(&self, meta: &Metadata<'_>) -> bool {
        self.would_enable(meta.target(), meta.level())
    }
}

impl<S: Subscriber> Layer<S> for LogFilter {
    fn register_callsite(&self, meta: &'static Metadata<'static>) -> Interest {
        if self.allows(meta) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, meta: &Metadata<'_>, _ctx: Context<'_, S>) -> bool {
        self.allows(meta)
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(self.own.max(self.third))
    }
}

/// Varsayılan süzgeç: kendi hedeflerimiz `level`'da, üçüncü taraf her düzeyde kapalı.
pub fn targets(level: LevelFilter) -> LogFilter {
    targets_with(level, ThirdPartyLogs::Off)
}

/// Süzgeç. Kendi hedeflerimiz `level`'da; üçüncü taraf `third` ile.
pub fn targets_with(level: LevelFilter, third: ThirdPartyLogs) -> LogFilter {
    let third = match third {
        ThirdPartyLogs::Off => LevelFilter::OFF,
        ThirdPartyLogs::DeveloperDiagnostics => level.min(THIRD_PARTY_DIAGNOSTIC_MAX),
    };
    LogFilter { own: level, third }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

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

    /// N8: izin listesi tam ad ya da `ad::` öneki olarak eşleşir; düz önek açmaz.
    #[test]
    fn allow_list_matches_whole_target_segments_only() {
        for third in [ThirdPartyLogs::Off, ThirdPartyLogs::DeveloperDiagnostics] {
            let t = targets_with(LevelFilter::TRACE, third);
            for name in [
                "calloop",
                "calloop::loop_logic",
                "sv_enginex",
                "sv_corex::a",
            ] {
                assert!(
                    t.level_for(name) <= THIRD_PARTY_DIAGNOSTIC_MAX,
                    "{name} kendi hedefimiz sayıldı"
                );
                assert!(!t.would_enable(name, &Level::TRACE), "{name}");
            }
            for name in ["quinn_udp", "quinn_udp::x", "quinn_udp::imp"] {
                assert!(!t.would_enable(name, &Level::ERROR), "{name}");
            }
        }
        let t = targets(LevelFilter::TRACE);
        for name in ["calloop", "sv_enginex", "quinn_udp::x", "callx", "call_"] {
            assert!(!t.would_enable(name, &Level::ERROR), "{name}");
        }
        for name in [
            "sv_engine",
            "sv_engine::pipeline",
            "call",
            "call::x",
            "sv_net::transport",
        ] {
            assert!(t.would_enable(name, &Level::TRACE), "{name}");
        }
        assert!(target_matches("a::b", "a"));
        assert!(!target_matches("ab", "a"));
        assert!(!target_matches("a:b", "a"));
    }

    #[test]
    fn lower_levels_apply_to_own_targets() {
        let t = targets(LevelFilter::WARN);
        assert!(!t.would_enable("sv_engine", &Level::INFO));
        assert!(t.would_enable("sv_engine", &Level::WARN));
        assert!(!t.would_enable("rustls", &Level::ERROR));
    }
}
