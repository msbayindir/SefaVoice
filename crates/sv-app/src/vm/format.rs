//! Statistics screen: engine measurements → rows of (label, value).
//!
//! Only values the engine really measures are shown (`sv_engine::session::CallStatsView`,
//! `AdaptView`, `StatusView::mode`, `SessionHandle::dropped_events`). Anything missing is
//! [`DASH`]; nothing here invents or fixes a number. RTT is the QUIC network round trip and is
//! labelled as such (never "delay" or "mouth-to-ear").

use sv_core::engine::ConnectionMode;
use sv_engine::session::{AdaptView, CallStatsView};

/// Shown for every value that is not measured (or not available right now).
pub const DASH: &str = "—";

/// RTT row label. Deliberately says what it is (and what it is not).
pub const RTT_LABEL: &str = "Ağ gidiş-dönüş süresi (RTT; konuşma gecikmesi değildir)";

/// Turkish decimal: one digit after the comma.
fn one_decimal(tenths: u64) -> String {
    format!("{},{}", tenths / 10, tenths % 10)
}

/// Microseconds → "12,3 ms" (one decimal); `None` → [`DASH`].
pub fn ms_from_us(us: Option<u32>) -> String {
    us.map_or_else(
        || DASH.to_owned(),
        |v| format!("{} ms", one_decimal((u64::from(v) + 50) / 100)),
    )
}

/// Whole milliseconds; `None` → [`DASH`].
pub fn ms(v: Option<u32>) -> String {
    v.map_or_else(|| DASH.to_owned(), |v| format!("{v} ms"))
}

/// Bits per second → "62,6 kbit/s"; `None` → [`DASH`].
pub fn kbps(bps: Option<u32>) -> String {
    bps.map_or_else(
        || DASH.to_owned(),
        |v| format!("{} kbit/s", one_decimal((u64::from(v) + 50) / 100)),
    )
}

/// `num / den` as a Turkish percentage ("%1,2"); a zero denominator (nothing measured yet) is
/// [`DASH`], not "%0".
pub fn percent(num: u64, den: u64) -> String {
    if den == 0 {
        return DASH.to_owned();
    }
    let tenths = (u128::from(num) * 1000 + u128::from(den) / 2) / u128::from(den);
    format!(
        "%{}",
        one_decimal(u64::try_from(tenths).unwrap_or(u64::MAX))
    )
}

/// Outgoing loss from the peer's last receiver report `(expected, received)`.
pub fn peer_loss(report: Option<(u16, u16)>) -> String {
    match report {
        Some((expected, received)) if expected > 0 => percent(
            u64::from(expected.saturating_sub(received)),
            u64::from(expected),
        ),
        _ => DASH.to_owned(),
    }
}

/// Connection type in plain words (no address). `Unknown`/outside a call → [`DASH`].
pub fn mode_text(mode: ConnectionMode) -> &'static str {
    match mode {
        ConnectionMode::Lan => "yerel ağ",
        ConnectionMode::DirectV4 => "doğrudan (IPv4)",
        ConnectionMode::Ipv6 => "doğrudan (IPv6)",
        ConnectionMode::Punched => "doğrudan (NAT delindi)",
        ConnectionMode::Overlay => "sanal ağ (ör. Tailscale)",
        _ => DASH,
    }
}

/// Inputs of the statistics screen (all from the engine).
#[derive(Debug, Clone, Copy, Default)]
pub struct StatsInput {
    /// A call (provisional or confirmed) is up.
    pub in_call: bool,
    /// Connection mode of the active link.
    pub mode: ConnectionMode,
    /// Call statistics (`None`: no active link / not yet published).
    pub stats: Option<CallStatsView>,
    /// Encoder adaptation state.
    pub adapt: AdaptView,
    /// UI events dropped on a full queue (`None`: no session).
    pub dropped_events: Option<u64>,
}

/// One row.
pub type Row = (&'static str, String);

fn adapt_text(i: &StatsInput) -> String {
    if !i.in_call || i.stats.is_none() {
        return DASH.to_owned();
    }
    let a = i.adapt;
    if !a.enabled {
        return "kapalı".to_owned();
    }
    let rate = if a.bitrate_bps > 0 {
        kbps(Some(a.bitrate_bps))
    } else {
        DASH.to_owned()
    };
    let fec = if a.fec { "açık" } else { "kapalı" };
    format!(
        "açık — hedef {rate}, kayıp koruması (FEC) {fec}, {} değişiklik",
        a.changes
    )
}

/// Builds the statistics rows.
///
/// Network-path values (RTT, UDP rates) come from the QUIC connection and are shown whenever a
/// link is up. Everything sourced from the audio pipeline is shown only when the engine says
/// the pipeline was actually measured (`CallStatsView::pipeline_measured`); otherwise its
/// zero counters are not measurements and every such row is [`DASH`] (T012 MEDIUM-1).
pub fn stats_rows(i: &StatsInput) -> Vec<Row> {
    let s = if i.in_call { i.stats } else { None };
    // Pipeline-sourced rows read only from this.
    let p = s.filter(|v| v.pipeline_measured);
    let count =
        |f: fn(&CallStatsView) -> u64| p.map_or_else(|| DASH.to_owned(), |v| f(&v).to_string());
    let mode = if i.in_call { mode_text(i.mode) } else { DASH };
    vec![
        ("Bağlantı türü", mode.to_owned()),
        (RTT_LABEL, ms_from_us(s.and_then(|v| v.rtt_us))),
        (
            "Gelen ses titreşimi (jitter)",
            ms_from_us(p.and_then(|v| v.jitter_us)),
        ),
        (
            "Gelen kayıp (bu görüşme)",
            p.map_or_else(|| DASH.to_owned(), |v| percent(v.rx_lost, v.rx_frames)),
        ),
        (
            "Giden kayıp (karşı tarafın son raporu)",
            peer_loss(p.and_then(|v| v.peer_report)),
        ),
        ("Ağa giden (UDP)", kbps(s.and_then(|v| v.wire_tx_bps))),
        ("Ağdan gelen (UDP)", kbps(s.and_then(|v| v.wire_rx_bps))),
        (
            "Ses kodlayıcı bit hızı",
            kbps(p.and_then(|v| v.encoder_bitrate_bps)),
        ),
        (
            "Jitter tamponu (derinlik / hedef)",
            match p {
                Some(v) => format!("{} / {}", ms(v.jitter_depth_ms), ms(v.jitter_target_ms)),
                None => DASH.to_owned(),
            },
        ),
        (
            "Gizlenen ses (PLC) oranı",
            p.map_or_else(|| DASH.to_owned(), |v| percent(v.rx_concealed, v.rx_frames)),
        ),
        ("Geç gelen paket", count(|v| v.rx_late)),
        (
            "Zamanında işlenemeyen ses dilimi (gönderme)",
            count(|v| v.tx_deadline_misses),
        ),
        (
            "Zamanında işlenemeyen ses dilimi (alma)",
            count(|v| v.rx_deadline_misses),
        ),
        (
            "Gönderim kuyruğunda atılan paket",
            count(|v| v.tx_dropped_queue_full),
        ),
        (
            "Ses motoru yeniden başlatma",
            count(|v| u64::from(v.pipeline_restarts)),
        ),
        ("Ağa uyarlama", adapt_text(i)),
        (
            "Gösterilemeyen bildirim",
            i.dropped_events
                .map_or_else(|| DASH.to_owned(), |n| n.to_string()),
        ),
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn value<'a>(rows: &'a [Row], label: &str) -> &'a str {
        rows.iter()
            .find(|(l, _)| *l == label)
            .map(|(_, v)| v.as_str())
            .unwrap()
    }

    /// "Not measured → —": without a call (or without published statistics) every value is
    /// the dash; no zero, no constant.
    #[test]
    fn nothing_measured_shows_only_dashes() {
        for i in [
            StatsInput::default(),
            StatsInput {
                in_call: true,
                mode: ConnectionMode::Lan,
                stats: None,
                adapt: AdaptView {
                    enabled: true,
                    bitrate_bps: 32_000,
                    ..AdaptView::default()
                },
                dropped_events: None,
            },
            // Stale statistics after the call ended are not shown.
            StatsInput {
                in_call: false,
                stats: Some(CallStatsView {
                    rtt_us: Some(5_000),
                    rx_frames: 100,
                    ..CallStatsView::default()
                }),
                ..StatsInput::default()
            },
        ] {
            let rows = stats_rows(&i);
            assert_eq!(rows.len(), 17);
            for (label, v) in &rows {
                if *label == "Bağlantı türü" && i.in_call {
                    continue;
                }
                assert_eq!(v, DASH, "{label}");
            }
        }
    }

    /// Measured values are formatted, missing parts of a measurement stay dashes.
    #[test]
    fn measured_values_are_formatted_and_partial_stays_dash() {
        let stats = CallStatsView {
            rtt_us: Some(23_456),
            jitter_us: None,
            jitter_depth_ms: Some(40),
            jitter_target_ms: Some(60),
            rx_frames: 1000,
            rx_lost: 12,
            rx_concealed: 5,
            rx_late: 3,
            tx_deadline_misses: 0,
            rx_deadline_misses: 2,
            pipeline_restarts: 1,
            encoder_bitrate_bps: Some(32_000),
            wire_tx_bps: Some(62_640),
            wire_rx_bps: None,
            peer_report: Some((50, 49)),
            tx_dropped_queue_full: 0,
            pipeline_measured: true,
        };
        let rows = stats_rows(&StatsInput {
            in_call: true,
            mode: ConnectionMode::Punched,
            stats: Some(stats),
            adapt: AdaptView {
                enabled: true,
                bitrate_bps: 24_000,
                fec: true,
                changes: 3,
                encoder_bitrate_bps: 24_000,
            },
            dropped_events: Some(0),
        });
        assert_eq!(value(&rows, "Bağlantı türü"), "doğrudan (NAT delindi)");
        assert_eq!(value(&rows, RTT_LABEL), "23,5 ms");
        assert_eq!(value(&rows, "Gelen ses titreşimi (jitter)"), DASH);
        assert_eq!(value(&rows, "Gelen kayıp (bu görüşme)"), "%1,2");
        assert_eq!(
            value(&rows, "Giden kayıp (karşı tarafın son raporu)"),
            "%2,0"
        );
        assert_eq!(value(&rows, "Ağa giden (UDP)"), "62,6 kbit/s");
        assert_eq!(value(&rows, "Ağdan gelen (UDP)"), DASH);
        assert_eq!(value(&rows, "Ses kodlayıcı bit hızı"), "32,0 kbit/s");
        assert_eq!(
            value(&rows, "Jitter tamponu (derinlik / hedef)"),
            "40 ms / 60 ms"
        );
        assert_eq!(value(&rows, "Gizlenen ses (PLC) oranı"), "%0,5");
        assert_eq!(value(&rows, "Geç gelen paket"), "3");
        assert_eq!(value(&rows, "Zamanında işlenemeyen ses dilimi (alma)"), "2");
        assert_eq!(value(&rows, "Ses motoru yeniden başlatma"), "1");
        assert_eq!(
            value(&rows, "Ağa uyarlama"),
            "açık — hedef 24,0 kbit/s, kayıp koruması (FEC) açık, 3 değişiklik"
        );
        assert_eq!(value(&rows, "Gösterilemeyen bildirim"), "0");
    }

    /// T012 MEDIUM-1: a link is up (RTT and UDP rates measured) but the audio pipeline is not
    /// (no snapshot): its counters are the type's zeros, not measurements, so every
    /// pipeline-sourced row is the dash — never "0" — while the network-path rows are shown.
    #[test]
    fn unmeasured_pipeline_counters_are_dashes_not_zero() {
        let stats = CallStatsView {
            rtt_us: Some(12_000),
            wire_tx_bps: Some(40_000),
            pipeline_measured: false,
            ..CallStatsView::default()
        };
        let rows = stats_rows(&StatsInput {
            in_call: true,
            mode: ConnectionMode::Lan,
            stats: Some(stats),
            adapt: AdaptView::default(),
            dropped_events: Some(0),
        });
        assert_eq!(value(&rows, RTT_LABEL), "12,0 ms", "RTT still shown");
        assert_eq!(value(&rows, "Ağa giden (UDP)"), "40,0 kbit/s");
        for label in [
            "Gelen ses titreşimi (jitter)",
            "Gelen kayıp (bu görüşme)",
            "Giden kayıp (karşı tarafın son raporu)",
            "Ses kodlayıcı bit hızı",
            "Jitter tamponu (derinlik / hedef)",
            "Gizlenen ses (PLC) oranı",
            "Geç gelen paket",
            "Zamanında işlenemeyen ses dilimi (gönderme)",
            "Zamanında işlenemeyen ses dilimi (alma)",
            "Gönderim kuyruğunda atılan paket",
            "Ses motoru yeniden başlatma",
        ] {
            assert_eq!(value(&rows, label), DASH, "{label}");
        }
        // The same zeros, once the engine says the pipeline was measured, are real zeros.
        let rows = stats_rows(&StatsInput {
            in_call: true,
            stats: Some(CallStatsView {
                pipeline_measured: true,
                ..stats
            }),
            ..StatsInput::default()
        });
        assert_eq!(value(&rows, "Geç gelen paket"), "0");
        assert_eq!(value(&rows, "Ses motoru yeniden başlatma"), "0");
    }

    #[test]
    fn rtt_is_never_called_delay_or_mouth_to_ear() {
        let l = RTT_LABEL.to_lowercase();
        assert!(l.contains("gidiş-dönüş"));
        assert!(l.contains("değildir"));
        assert!(!l.contains("ağızdan"));
        for (label, _) in stats_rows(&StatsInput::default()) {
            let l = label.to_lowercase();
            assert!(!l.contains("ağızdan") && !l.contains("kulağa"), "{label}");
        }
    }

    #[test]
    fn formatting_edges() {
        assert_eq!(percent(0, 0), DASH);
        assert_eq!(percent(0, 10), "%0,0");
        assert_eq!(percent(10, 10), "%100,0");
        assert_eq!(peer_loss(Some((0, 0))), DASH);
        assert_eq!(peer_loss(None), DASH);
        assert_eq!(
            peer_loss(Some((10, 12))),
            "%0,0",
            "received > expected saturates"
        );
        assert_eq!(ms_from_us(Some(0)), "0,0 ms");
        assert_eq!(ms_from_us(None), DASH);
        assert_eq!(kbps(None), DASH);
        assert_eq!(mode_text(ConnectionMode::Unknown), DASH);
        // Adaptation off is a real state, not a missing value.
        let rows = stats_rows(&StatsInput {
            in_call: true,
            stats: Some(CallStatsView::default()),
            ..StatsInput::default()
        });
        assert_eq!(value(&rows, "Ağa uyarlama"), "kapalı");
        assert_eq!(value(&rows, "Gelen kayıp (bu görüşme)"), DASH, "0 frames");
    }
}
