//! T000/S2 spike — quinn datagram (64 kbps / 20 ms sahte ses) surec ici bozma
//! altinda; gonderim tamponu (~3-5 frame) yuzunden ag kaybinin otesinde atilan
//! frame orani (ADR-001 karar kurali); RFC 7250 ham acik anahtar uctan uca;
//! TLS 1.3-only + ALPN + 0-RTT/bilet kapali dogrulamasi; telde baslik yuku/CID.
//!
//! YALNIZCA 127.0.0.1; dis ag istegi yok. Anahtarlar calisma aninda uretilen
//! test anahtarlaridir; IP/anahtar/sir yazdirilmaz. Atilabilir spike kodu.

mod cc;
mod json;
mod proxy;
mod tickets;
mod tlsconf;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use quinn::{Connection, Endpoint, VarInt};

use json::J;
use proxy::{Impair, Loss, Stall, StallMode};
use tlsconf::{BoxErr, Identity, PeerPolicy, ALPN, SERVER_NAME};

const FRAME: Duration = Duration::from_millis(20);
const FRAMES_PER_SEC: u64 = 50;
/// 64 kbps x 20 ms = 160 B Opus yuku + 8 B uygulama basligi (ARCHITECTURE §3).
const PAYLOAD: usize = 168;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const DRAIN: Duration = Duration::from_secs(2);
const FLOOR_BYTES: u64 = 16_000;
const DECISION_THRESHOLD: f64 = 0.01;

fn lo() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

fn transport(dg_send_buf: usize, floor: Option<u64>) -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    t.max_idle_timeout(Some(quinn::IdleTimeout::from(VarInt::from_u32(15_000))));
    t.max_concurrent_bidi_streams(VarInt::from_u32(1));
    t.max_concurrent_uni_streams(VarInt::from_u32(0));
    t.datagram_receive_buffer_size(Some(64 * 1024));
    t.datagram_send_buffer_size(dg_send_buf);
    if let Some(f) = floor {
        t.congestion_controller_factory(Arc::new(cc::FloorFactory::new(f)));
    }
    Arc::new(t)
}

fn stats_of(v: &mut [f64]) -> (f64, f64, f64, f64, f64, f64) {
    // (min, p50, p95, p99, max, avg)
    if v.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let q = |p: f64| -> f64 {
        let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
        v[idx.min(v.len() - 1)]
    };
    let avg = v.iter().sum::<f64>() / v.len() as f64;
    (v[0], q(0.5), q(0.95), q(0.99), v[v.len() - 1], avg)
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

// ---------------------------------------------------------------- yardimcilar

struct Check {
    name: &'static str,
    pass: bool,
    detail: String,
}

impl Check {
    fn to_json(&self) -> J {
        J::obj(vec![
            ("name", self.name.into()),
            ("pass", self.pass.into()),
            ("detail", self.detail.clone().into()),
        ])
    }
}

async fn connect(
    ep: &Endpoint,
    cfg: quinn::ClientConfig,
    addr: SocketAddr,
) -> Result<Connection, BoxErr> {
    let connecting = ep
        .connect_with(cfg, addr, SERVER_NAME)
        .map_err(|_| "connect-error")?;
    let conn = tokio::time::timeout(IO_TIMEOUT, connecting)
        .await
        .map_err(|_| "connect timeout")??;
    Ok(conn)
}

type HsOut = (
    Result<Connection, String>,
    Result<Connection, String>,
    Endpoint,
    Endpoint,
);

async fn handshake_pair(
    server_cfg: quinn::ServerConfig,
    client_cfg: quinn::ClientConfig,
) -> Result<HsOut, BoxErr> {
    let sep = Endpoint::server(server_cfg, lo())?;
    let cep = Endpoint::client(lo())?;
    let saddr = sep.local_addr()?;
    let sep2 = sep.clone();
    let st = tokio::spawn(async move {
        match tokio::time::timeout(IO_TIMEOUT, sep2.accept()).await {
            Ok(Some(inc)) => match inc.accept() {
                Ok(connecting) => match tokio::time::timeout(IO_TIMEOUT, connecting).await {
                    Ok(Ok(c)) => Ok(c),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err("timeout".to_string()),
                },
                Err(e) => Err(e.to_string()),
            },
            Ok(None) => Err("endpoint closed".to_string()),
            Err(_) => Err("no incoming (timeout)".to_string()),
        }
    });
    let c = match cep.connect_with(client_cfg, saddr, SERVER_NAME) {
        Ok(connecting) => match tokio::time::timeout(IO_TIMEOUT, connecting).await {
            Ok(Ok(c)) => Ok(c),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("timeout".to_string()),
        },
        Err(_) => Err("connect-error".to_string()),
    };
    let s = st.await.unwrap_or_else(|e| Err(e.to_string()));
    Ok((c, s, sep, cep))
}

fn peer_first_cert(conn: &Connection) -> Option<Vec<u8>> {
    let any = conn.peer_identity()?;
    let certs = any
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .ok()?;
    certs.first().map(|c| c.as_ref().to_vec())
}

fn err_detail(r: &Result<Connection, String>) -> String {
    match r {
        Ok(_) => "CONNECTED".to_string(),
        Err(e) => format!("err({e})"),
    }
}

// ---------------------------------------------------------------- zamanlayici kalibrasyonu

async fn timer_calibration() -> J {
    let mut tok = Vec::with_capacity(50);
    for _ in 0..50 {
        let t = Instant::now();
        tokio::time::sleep(Duration::from_millis(1)).await;
        tok.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let std_v = tokio::task::spawn_blocking(|| {
        let mut v = Vec::with_capacity(50);
        for _ in 0..50 {
            let t = Instant::now();
            std::thread::sleep(Duration::from_millis(1));
            v.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        v
    })
    .await
    .unwrap_or_default();
    let mut tok2 = tok.clone();
    let mut std2 = std_v.clone();
    let (_, tp50, _, _, tmax, tavg) = stats_of(&mut tok2);
    let (_, sp50, _, _, smax, savg) = stats_of(&mut std2);
    J::obj(vec![
        (
            "tokio_sleep_1ms_ms",
            J::obj(vec![
                ("avg", r3(tavg).into()),
                ("p50", r3(tp50).into()),
                ("max", r3(tmax).into()),
            ]),
        ),
        (
            "std_thread_sleep_1ms_ms",
            J::obj(vec![
                ("avg", r3(savg).into()),
                ("p50", r3(sp50).into()),
                ("max", r3(smax).into()),
            ]),
        ),
    ])
}

// ---------------------------------------------------------------- TLS / yapilandirma denetimleri

async fn tls_checks(dg_overhead_runtime: &mut Option<usize>) -> Result<(Vec<Check>, J), BoxErr> {
    let a = Identity::generate()?;
    let b = Identity::generate()?;
    let c = Identity::generate()?;
    let t = transport(1024 * 1024, None);
    let mut out = Vec::new();
    let mut extra: Vec<(&str, J)> = Vec::new();

    // 1) RFC 7250 ham acik anahtar, iki yonde (sunucu + istemci kimligi), quinn ile.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&b, PeerPolicy::Pinned(a.spki.clone()), true, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), true, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    {
        let (cr, sr, _sep, _cep) = &r;
        let (pass, detail) = match (cr, sr) {
            (Ok(cc), Ok(sc)) => {
                let c_sees = peer_first_cert(cc);
                let s_sees = peer_first_cert(sc);
                let c_ok = c_sees.as_deref() == Some(b.spki.as_slice());
                let s_ok = s_sees.as_deref() == Some(a.spki.as_slice());
                let c_len = c_sees.map(|v| v.len()).unwrap_or(0);
                let s_len = s_sees.map(|v| v.len()).unwrap_or(0);
                // datagram iki yonde
                let dg1 = cc.send_datagram(Bytes::from_static(b"ping")).is_ok();
                let got1 = matches!(
                    tokio::time::timeout(IO_TIMEOUT, sc.read_datagram()).await,
                    Ok(Ok(ref d)) if d[..] == b"ping"[..]
                );
                let dg2 = sc.send_datagram(Bytes::from_static(b"pong")).is_ok();
                let got2 = matches!(
                    tokio::time::timeout(IO_TIMEOUT, cc.read_datagram()).await,
                    Ok(Ok(ref d)) if d[..] == b"pong"[..]
                );
                let alpn = tlsconf::negotiated_alpn(cc).as_deref() == Some(ALPN);
                // Datagram nesnesi ek yuku: bos tamponda buffer - space
                let space = cc.datagram_send_buffer_space();
                *dg_overhead_runtime = Some((1024 * 1024usize).saturating_sub(space));
                extra.push((
                    "max_datagram_size_loopback",
                    cc.max_datagram_size().map(|v| v as u64).into(),
                ));
                (
                    c_ok && s_ok && dg1 && got1 && dg2 && got2 && alpn,
                    format!(
                        "client_sees_server_spki={c_ok}({c_len}B) server_sees_client_spki={s_ok}({s_len}B) datagram_c2s={got1} datagram_s2c={got2} alpn={alpn}"
                    ),
                )
            }
            _ => (
                false,
                format!("client={} server={}", err_detail(cr), err_detail(sr)),
            ),
        };
        out.push(Check {
            name: "rfc7250_raw_public_key_e2e_quinn",
            pass,
            detail,
        });
    }

    // 2) RPK: yanlis sabitlenmis anahtar -> ret.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&b, PeerPolicy::Pinned(a.spki.clone()), true, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&a, PeerPolicy::Pinned(c.spki.clone()), true, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    out.push(Check {
        name: "rfc7250_wrong_pinned_key_rejected",
        pass: r.0.is_err() && r.1.is_err(),
        detail: format!("client={} server={}", err_detail(&r.0), err_detail(&r.1)),
    });

    // 3) Istemci yalnizca RPK, sunucu yalnizca X.509 -> sessiz geri dusus yok, ret.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&b, PeerPolicy::Pinned(a.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), true, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    out.push(Check {
        name: "rfc7250_vs_x509_mismatch_rejected_no_downgrade",
        pass: r.0.is_err() && r.1.is_err(),
        detail: format!("client={} server={}", err_detail(&r.0), err_detail(&r.1)),
    });

    // 4) Urun yapilandirmasi (X.509 tasiyici): TLS 1.3-only + ALPN muzakeresi.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&b, PeerPolicy::Pinned(a.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    {
        let (cr, sr, _s, _c) = &r;
        let (pass, detail) = match (cr, sr) {
            (Ok(cc), Ok(sc)) => {
                let a1 = tlsconf::negotiated_alpn(cc);
                let a2 = tlsconf::negotiated_alpn(sc);
                let ok = a1.as_deref() == Some(ALPN) && a2.as_deref() == Some(ALPN);
                (
                    ok,
                    format!(
                        "alpn_client={:?} alpn_server={:?}",
                        a1.map(|v| String::from_utf8_lossy(&v).to_string()),
                        a2.map(|v| String::from_utf8_lossy(&v).to_string())
                    ),
                )
            }
            _ => (
                false,
                format!("client={} server={}", err_detail(cr), err_detail(sr)),
            ),
        };
        out.push(Check {
            name: "product_config_tls13_alpn_sefavoice1",
            pass,
            detail,
        });
    }

    // 5) Bilet / 0-RTT: urun sunucusu bilet vermemeli; istemci 0-RTT deneyememeli.
    {
        let store = Arc::new(tickets::CountingStore::new());
        let mut ccfg = tlsconf::client_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), false, ALPN)?;
        // En kotu durum: istemci bilet saklamaya ve early data'ya acik.
        ccfg.resumption = rustls::client::Resumption::store(store.clone());
        ccfg.enable_early_data = true;
        let scfg = tlsconf::quinn_server(
            tlsconf::server_crypto(&b, PeerPolicy::Pinned(a.spki.clone()), false, ALPN)?,
            t.clone(),
        )?;
        let (inserted, zrtt, accepted) =
            ticket_probe(scfg, tlsconf::quinn_client(ccfg, t.clone())?, &store).await?;
        out.push(Check {
            name: "product_server_issues_no_tickets_no_0rtt",
            pass: inserted == 0 && !zrtt,
            detail: format!("tickets_received={inserted} zero_rtt_possible={zrtt} zero_rtt_accepted={accepted:?}"),
        });
    }
    // 5b) Kontrol: quinn'in hazir sunucusu (with_single_cert) bilet verir -> olcum duyarli mi?
    {
        let store = Arc::new(tickets::CountingStore::new());
        let mut ccfg = tlsconf::client_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), false, ALPN)?;
        ccfg.resumption = rustls::client::Resumption::store(store.clone());
        ccfg.enable_early_data = true;
        let scfg = control_server(&b, t.clone())?;
        let (inserted, zrtt, accepted) =
            ticket_probe(scfg, tlsconf::quinn_client(ccfg, t.clone())?, &store).await?;
        out.push(Check {
            name: "control_quinn_default_server_issues_tickets_0rtt",
            pass: inserted > 0 && zrtt,
            detail: format!("tickets_received={inserted} zero_rtt_possible={zrtt} zero_rtt_accepted={accepted:?} (kontrol: olcumun duyarliligi)"),
        });
    }
    // 5c) Urun istemcisi (Resumption::disabled, early data kapali) kontrol sunucusuna karsi bile 0-RTT denemez.
    {
        let store = Arc::new(tickets::CountingStore::new());
        let ccfg = tlsconf::client_crypto(&a, PeerPolicy::Pinned(b.spki.clone()), false, ALPN)?;
        let scfg = control_server(&b, t.clone())?;
        let (_inserted, zrtt, _acc) =
            ticket_probe(scfg, tlsconf::quinn_client(ccfg, t.clone())?, &store).await?;
        out.push(Check {
            name: "product_client_never_attempts_0rtt",
            pass: !zrtt,
            detail: format!("zero_rtt_possible={zrtt}"),
        });
    }

    extra.push((
        "size_of_quinn_proto_Datagram",
        std::mem::size_of::<quinn_proto::Datagram>().into(),
    ));
    extra.push((
        "datagram_buffer_overhead_runtime",
        (*dg_overhead_runtime).into(),
    ));
    Ok((out, J::obj(extra)))
}

/// Kontrol sunucusu: quinn `ServerConfig::with_single_cert` ile ayni rustls
/// varsayilanlari (bilet/oturum depolama acik, max_early_data_size = u32::MAX),
/// QUIC'te ALPN zorunlu oldugu icin yalnizca ALPN eklendi.
fn control_server(
    b: &Identity,
    t: Arc<quinn::TransportConfig>,
) -> Result<quinn::ServerConfig, BoxErr> {
    let mut s = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_no_client_auth()
    .with_single_cert(vec![b.cert.clone()], b.key_der())?;
    s.alpn_protocols = vec![ALPN.to_vec()];
    s.max_early_data_size = u32::MAX;
    tlsconf::quinn_server(s, t)
}

async fn ticket_probe(
    server_cfg: quinn::ServerConfig,
    client_cfg: quinn::ClientConfig,
    store: &Arc<tickets::CountingStore>,
) -> Result<(usize, bool, Option<bool>), BoxErr> {
    let sep = Endpoint::server(server_cfg, lo())?;
    let saddr = sep.local_addr()?;
    let sep2 = sep.clone();
    tokio::spawn(async move {
        while let Some(inc) = sep2.accept().await {
            tokio::spawn(async move {
                if let Ok(cn) = inc.accept() {
                    if let Ok(c) = cn.await {
                        let _ = tokio::time::timeout(Duration::from_secs(3), c.closed()).await;
                    }
                }
            });
        }
    });
    let cep = Endpoint::client(lo())?;
    let c1 = connect(&cep, client_cfg.clone(), saddr).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    c1.close(VarInt::from_u32(0), b"");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let inserted = store.inserted();
    let connecting = cep
        .connect_with(client_cfg, saddr, SERVER_NAME)
        .map_err(|_| "connect-error")?;
    let (zrtt, accepted) = match connecting.into_0rtt() {
        Ok((conn, acc)) => {
            let a = tokio::time::timeout(IO_TIMEOUT, acc).await.ok();
            conn.close(VarInt::from_u32(0), b"");
            (true, a)
        }
        Err(connecting) => {
            let conn = tokio::time::timeout(IO_TIMEOUT, connecting)
                .await
                .map_err(|_| "timeout")??;
            conn.close(VarInt::from_u32(0), b"");
            (false, None)
        }
    };
    sep.close(VarInt::from_u32(0), b"");
    cep.close(VarInt::from_u32(0), b"");
    Ok((inserted, zrtt, accepted))
}

// ---------------------------------------------------------------- senaryolar

struct Scenario {
    id: &'static str,
    rtt_ms: u64,
    loss: Loss,
    stall: Option<Stall>,
    buf_frames: usize,
    floor: Option<u64>,
    secs: u64,
    decision: bool,
}

struct SendOut {
    ok: u64,
    err: u64,
    wake_late_ms: Vec<f64>,
    // (t_s, app_ok_cum, quinn_tx_dg_cum, cwnd, rtt_ms, lost_pkts, congestion_events)
    timeline: Vec<(u64, u64, u64, u64, f64, u64, u64)>,
}

fn sender(conn: Connection, n: u64, t0: Instant) -> SendOut {
    let base = conn.stats();
    let mut buf = [0u8; PAYLOAD];
    let mut ok = 0u64;
    let mut err = 0u64;
    let mut wake_late_ms = Vec::with_capacity(n as usize);
    let mut timeline = Vec::new();
    for seq in 0..n {
        let target = t0 + FRAME * (seq as u32);
        let now = Instant::now();
        if target > now {
            std::thread::sleep(target - now);
        }
        let woke = Instant::now();
        wake_late_ms.push(woke.saturating_duration_since(target).as_secs_f64() * 1000.0);
        let sent_ns = t0.elapsed().as_nanos() as u64;
        buf[..8].copy_from_slice(&seq.to_le_bytes());
        buf[8..16].copy_from_slice(&sent_ns.to_le_bytes());
        match conn.send_datagram(Bytes::copy_from_slice(&buf)) {
            Ok(()) => ok += 1,
            Err(_) => err += 1,
        }
        if (seq + 1) % FRAMES_PER_SEC == 0 {
            let s = conn.stats();
            timeline.push((
                (seq + 1) / FRAMES_PER_SEC,
                ok,
                s.frame_tx.datagram - base.frame_tx.datagram,
                s.path.cwnd,
                s.path.rtt.as_secs_f64() * 1000.0,
                s.path.lost_packets - base.path.lost_packets,
                s.path.congestion_events - base.path.congestion_events,
            ));
        }
    }
    SendOut {
        ok,
        err,
        wake_late_ms,
        timeline,
    }
}

struct RecvOut {
    uniq: u64,
    dups: u64,
    bad: u64,
    // (seq, one-way delay ms)
    delays: Vec<(u64, f64)>,
}

async fn receiver(conn: Connection, n: u64, t0: Instant, end: tokio::time::Instant) -> RecvOut {
    let mut seen = vec![false; n as usize];
    let mut delays = Vec::with_capacity(n as usize);
    let mut uniq = 0u64;
    let mut dups = 0u64;
    let mut bad = 0u64;
    loop {
        match tokio::time::timeout_at(end, conn.read_datagram()).await {
            Ok(Ok(d)) => {
                let now_ns = t0.elapsed().as_nanos() as u64;
                if d.len() != PAYLOAD {
                    bad += 1;
                    continue;
                }
                let mut s8 = [0u8; 8];
                s8.copy_from_slice(&d[..8]);
                let seq = u64::from_le_bytes(s8);
                s8.copy_from_slice(&d[8..16]);
                let sent = u64::from_le_bytes(s8);
                if seq >= n {
                    bad += 1;
                    continue;
                }
                if seen[seq as usize] {
                    dups += 1;
                    continue;
                }
                seen[seq as usize] = true;
                uniq += 1;
                delays.push((seq, now_ns.saturating_sub(sent) as f64 / 1e6));
            }
            _ => break,
        }
    }
    RecvOut {
        uniq,
        dups,
        bad,
        delays,
    }
}

struct DirResult {
    json: J,
    excess_rate: f64,
    app_ok: u64,
    buffer_drop: u64,
    net_loss: u64,
    p95: f64,
    p99: f64,
    late60: u64,
}

#[allow(clippy::too_many_arguments)]
fn dir_metrics(
    send: &SendOut,
    recv: &RecvOut,
    tx_dg: u64,
    rx_dg: u64,
    proxy_st: &proxy::DirStats,
    end_stats: &quinn::ConnectionStats,
    secs: u64,
) -> DirResult {
    let app_ok = send.ok;
    let buffer_drop = app_ok.saturating_sub(tx_dg);
    let net_loss = tx_dg.saturating_sub(rx_dg);
    let rx_buf_drop = rx_dg.saturating_sub(recv.uniq);
    let mut d: Vec<f64> = recv.delays.iter().map(|(_, x)| *x).collect();
    let (min, p50, p95, p99, max, avg) = stats_of(&mut d);
    let late60 = recv.delays.iter().filter(|(_, x)| *x > min + 60.0).count() as u64;
    let late100 = recv.delays.iter().filter(|(_, x)| *x > min + 100.0).count() as u64;
    let excess_rate = if app_ok > 0 {
        buffer_drop as f64 / app_ok as f64
    } else {
        f64::NAN
    };
    let eff_loss60 = if app_ok > 0 {
        (app_ok.saturating_sub(recv.uniq) + late60) as f64 / app_ok as f64
    } else {
        f64::NAN
    };
    let mut wl = send.wake_late_ms.clone();
    let (_, wl50, wl95, wl99, wlmax, _) = stats_of(&mut wl);
    // saniye basina: gonderilen saniyeye gore teslim / gec
    let mut per_sec_deliv = vec![0u64; secs as usize];
    let mut per_sec_late = vec![0u64; secs as usize];
    for (seq, x) in &recv.delays {
        let s = (*seq / FRAMES_PER_SEC) as usize;
        if s < per_sec_deliv.len() {
            per_sec_deliv[s] += 1;
            if *x > min + 60.0 {
                per_sec_late[s] += 1;
            }
        }
    }
    let timeline: Vec<J> = send
        .timeline
        .iter()
        .map(|(ts, okc, txc, cwnd, rtt, lost, ce)| {
            let i = (*ts as usize).saturating_sub(1);
            J::obj(vec![
                ("t_s", (*ts).into()),
                ("app_sent_cum", (*okc).into()),
                ("quinn_tx_dg_cum", (*txc).into()),
                ("buffer_drop_cum", okc.saturating_sub(*txc).into()),
                ("cwnd", (*cwnd).into()),
                ("rtt_ms", r3(*rtt).into()),
                ("lost_pkts_cum", (*lost).into()),
                ("congestion_events_cum", (*ce).into()),
                (
                    "delivered_of_this_second",
                    per_sec_deliv.get(i).copied().unwrap_or(0).into(),
                ),
                (
                    "late60_of_this_second",
                    per_sec_late.get(i).copied().unwrap_or(0).into(),
                ),
            ])
        })
        .collect();
    let json = J::obj(vec![
        ("app_sent_ok", app_ok.into()),
        ("app_send_err", send.err.into()),
        ("quinn_tx_datagram_frames", tx_dg.into()),
        ("quinn_rx_datagram_frames", rx_dg.into()),
        ("send_buffer_drops", buffer_drop.into()),
        ("send_buffer_drop_rate_pct", r3(excess_rate * 100.0).into()),
        ("network_lost_frames", net_loss.into()),
        (
            "network_loss_rate_pct",
            r3(if tx_dg > 0 {
                net_loss as f64 / tx_dg as f64 * 100.0
            } else {
                f64::NAN
            })
            .into(),
        ),
        ("rx_buffer_or_dup_drops", rx_buf_drop.into()),
        ("app_received_unique", recv.uniq.into()),
        ("dups", recv.dups.into()),
        ("bad", recv.bad.into()),
        (
            "one_way_delay_ms",
            J::obj(vec![
                ("min", r3(min).into()),
                ("p50", r3(p50).into()),
                ("p95", r3(p95).into()),
                ("p99", r3(p99).into()),
                ("max", r3(max).into()),
                ("avg", r3(avg).into()),
            ]),
        ),
        ("late_gt_min_plus_60ms", late60.into()),
        ("late_gt_min_plus_100ms", late100.into()),
        (
            "effective_audio_loss_pct_with_60ms_jb",
            r3(eff_loss60 * 100.0).into(),
        ),
        (
            "sender_wake_lateness_ms",
            J::obj(vec![
                ("p50", r3(wl50).into()),
                ("p95", r3(wl95).into()),
                ("p99", r3(wl99).into()),
                ("max", r3(wlmax).into()),
            ]),
        ),
        (
            "proxy",
            J::obj(vec![
                (
                    "rx_pkts_active",
                    proxy_st
                        .rx_active
                        .load(std::sync::atomic::Ordering::Relaxed)
                        .into(),
                ),
                (
                    "dropped_loss",
                    proxy_st
                        .dropped_loss
                        .load(std::sync::atomic::Ordering::Relaxed)
                        .into(),
                ),
                (
                    "dropped_stall",
                    proxy_st
                        .dropped_stall
                        .load(std::sync::atomic::Ordering::Relaxed)
                        .into(),
                ),
                (
                    "held_stall",
                    proxy_st
                        .held
                        .load(std::sync::atomic::Ordering::Relaxed)
                        .into(),
                ),
            ]),
        ),
        (
            "sender_path_end",
            J::obj(vec![
                (
                    "rtt_ms",
                    r3(end_stats.path.rtt.as_secs_f64() * 1000.0).into(),
                ),
                (
                    "min_rtt_ms",
                    r3(end_stats.path.min_rtt.as_secs_f64() * 1000.0).into(),
                ),
                ("cwnd", end_stats.path.cwnd.into()),
                ("congestion_events", end_stats.path.congestion_events.into()),
                ("lost_packets", end_stats.path.lost_packets.into()),
                ("sent_packets", end_stats.path.sent_packets.into()),
                ("current_mtu", u64::from(end_stats.path.current_mtu).into()),
            ]),
        ),
        ("timeline_per_second", J::Arr(timeline)),
    ]);
    DirResult {
        json,
        excess_rate,
        app_ok,
        buffer_drop,
        net_loss,
        p95,
        p99,
        late60,
    }
}

struct ScenarioOut {
    json: J,
    md: String,
    a2b_excess: f64,
    b2a_excess: f64,
    modal_size: Option<(usize, u64)>,
    top_sizes: Vec<(usize, u64)>,
    cids_a2b: Vec<(u8, u8)>,
    cids_b2a: Vec<(u8, u8)>,
}

fn loss_desc(l: &Loss) -> String {
    match l {
        Loss::None => "yok".to_string(),
        Loss::Bernoulli(p) => format!("rastgele %{:.1}", p * 100.0),
        Loss::Burst { p_gb, p_bg } => format!(
            "patlama GE p_gb={p_gb} p_bg={p_bg} (ort. %{:.1}, ort. patlama {:.1} pkt)",
            p_gb / (p_gb + p_bg) * 100.0,
            1.0 / p_bg
        ),
    }
}

fn stall_desc(s: &Option<Stall>) -> String {
    match s {
        None => "-".to_string(),
        Some(s) => format!(
            "{} ms @ {} s ({})",
            s.dur.as_millis(),
            s.at.as_secs(),
            match s.mode {
                StallMode::Drop => "at",
                StallMode::Hold => "tut",
            }
        ),
    }
}

async fn run_scenario(
    sc: &Scenario,
    a: &Identity,
    b: &Identity,
    dg_overhead: usize,
    seed: u64,
) -> Result<ScenarioOut, BoxErr> {
    let buf = sc.buf_frames * (PAYLOAD + dg_overhead);
    let t = transport(buf, sc.floor);
    let bep = Endpoint::server(
        tlsconf::quinn_server(
            tlsconf::server_crypto(b, PeerPolicy::Pinned(a.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        lo(),
    )?;
    let baddr = bep.local_addr()?;
    let imp = Impair {
        one_way: Duration::from_millis(sc.rtt_ms / 2),
        loss: sc.loss,
        stall: sc.stall,
    };
    let px = proxy::Proxy::start(baddr, imp, seed)?;
    let aep = Endpoint::client(lo())?;
    let acfg = tlsconf::quinn_client(
        tlsconf::client_crypto(a, PeerPolicy::Pinned(b.spki.clone()), false, ALPN)?,
        t.clone(),
    )?;
    let bacc = {
        let bep = bep.clone();
        tokio::spawn(async move {
            let inc = bep.accept().await.ok_or("no incoming")?;
            let c = inc.accept()?.await?;
            Ok::<Connection, BoxErr>(c)
        })
    };
    let conn_a = connect(&aep, acfg, px.front).await?;
    let conn_b = tokio::time::timeout(IO_TIMEOUT, bacc)
        .await
        .map_err(|_| "accept timeout")???;
    // RTT tahmini otursun.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let space_a = conn_a.datagram_send_buffer_space();
    let max_dg = conn_a.max_datagram_size();

    let n = sc.secs * FRAMES_PER_SEC;
    let t0 = px.activate();
    let base_a = conn_a.stats();
    let base_b = conn_b.stats();
    let end = tokio::time::Instant::from_std(t0 + Duration::from_secs(sc.secs) + DRAIN);
    let ra = tokio::spawn(receiver(conn_b.clone(), n, t0, end)); // A->B, B'de
    let rb = tokio::spawn(receiver(conn_a.clone(), n, t0, end)); // B->A, A'da
    let sa = {
        let c = conn_a.clone();
        tokio::task::spawn_blocking(move || sender(c, n, t0))
    };
    let sb = {
        let c = conn_b.clone();
        tokio::task::spawn_blocking(move || sender(c, n, t0))
    };
    let send_a = sa.await?;
    let send_b = sb.await?;
    let recv_ab = ra.await?;
    let recv_ba = rb.await?;
    let end_a = conn_a.stats();
    let end_b = conn_b.stats();

    let tx_ab = end_a.frame_tx.datagram - base_a.frame_tx.datagram;
    let rx_ab = end_b.frame_rx.datagram - base_b.frame_rx.datagram;
    let tx_ba = end_b.frame_tx.datagram - base_b.frame_tx.datagram;
    let rx_ba = end_a.frame_rx.datagram - base_a.frame_rx.datagram;
    let ab = dir_metrics(&send_a, &recv_ab, tx_ab, rx_ab, &px.a2b, &end_a, sc.secs);
    let ba = dir_metrics(&send_b, &recv_ba, tx_ba, rx_ba, &px.b2a, &end_b, sc.secs);

    let modal_size = px.a2b.modal_short_size();
    let top_sizes = px.a2b.top_sizes(5);
    let cids_a2b = px.a2b.cids();
    let cids_b2a = px.b2a.cids();
    conn_a.close(VarInt::from_u32(0), b"done");
    conn_b.close(VarInt::from_u32(0), b"done");
    aep.close(VarInt::from_u32(0), b"done");
    bep.close(VarInt::from_u32(0), b"done");
    tokio::task::spawn_blocking(move || px.stop()).await?;

    let cc_name = match sc.floor {
        Some(f) => format!("cubic+floor({f} B)"),
        None => "cubic (quinn varsayilan)".to_string(),
    };
    let json = J::obj(vec![
        ("id", sc.id.into()),
        ("rtt_ms_configured", sc.rtt_ms.into()),
        ("loss", loss_desc(&sc.loss).into()),
        ("stall", stall_desc(&sc.stall).into()),
        ("send_buffer_frames", sc.buf_frames.into()),
        ("datagram_send_buffer_size_bytes", buf.into()),
        ("buffer_space_at_start", space_a.into()),
        ("max_datagram_size", max_dg.map(|v| v as u64).into()),
        ("congestion_controller", cc_name.clone().into()),
        ("duration_s", sc.secs.into()),
        ("frames_per_direction", n.into()),
        ("decision_scenario", sc.decision.into()),
        ("a_to_b", ab.json),
        ("b_to_a", ba.json),
    ]);
    let md = format!(
        "| {} | {} | {} | {} | {} | {} | {}/{} ({:.2}%) | {}/{} ({:.2}%) | {} / {} | {:.1} / {:.1} | {} |\n",
        sc.id,
        sc.rtt_ms,
        loss_desc(&sc.loss),
        stall_desc(&sc.stall),
        sc.buf_frames,
        cc_name,
        ab.buffer_drop,
        ab.app_ok,
        ab.excess_rate * 100.0,
        ba.buffer_drop,
        ba.app_ok,
        ba.excess_rate * 100.0,
        ab.net_loss,
        ba.net_loss,
        ab.p95,
        ab.p99,
        ab.late60
    );
    Ok(ScenarioOut {
        json,
        md,
        a2b_excess: ab.excess_rate,
        b2a_excess: ba.excess_rate,
        modal_size,
        top_sizes,
        cids_a2b,
        cids_b2a,
    })
}

fn scenarios() -> Vec<Scenario> {
    let ge = Loss::Burst {
        p_gb: 0.0105,
        p_bg: 0.2,
    };
    let stall_drop = Some(Stall {
        at: Duration::from_secs(10),
        dur: Duration::from_secs(2),
        mode: StallMode::Drop,
    });
    let stall_hold = Some(Stall {
        at: Duration::from_secs(10),
        dur: Duration::from_secs(2),
        mode: StallMode::Hold,
    });
    vec![
        Scenario {
            id: "clean",
            rtt_ms: 0,
            loss: Loss::None,
            stall: None,
            buf_frames: 5,
            floor: None,
            secs: 20,
            decision: false,
        },
        Scenario {
            id: "rtt50_loss1",
            rtt_ms: 50,
            loss: Loss::Bernoulli(0.01),
            stall: None,
            buf_frames: 5,
            floor: None,
            secs: 30,
            decision: false,
        },
        Scenario {
            id: "rtt200_loss5_buf5",
            rtt_ms: 200,
            loss: Loss::Bernoulli(0.05),
            stall: None,
            buf_frames: 5,
            floor: None,
            secs: 60,
            decision: true,
        },
        Scenario {
            id: "rtt200_loss5_buf3",
            rtt_ms: 200,
            loss: Loss::Bernoulli(0.05),
            stall: None,
            buf_frames: 3,
            floor: None,
            secs: 60,
            decision: true,
        },
        // Kosu 2: karar senaryolarinin farkli tohumla tekrari (kosu 1'de buf5
        // sirasinda runner CPU acligi -> gonderici uyanma gecikmesi p95 21 ms).
        Scenario {
            id: "rtt200_loss5_buf5_r2",
            rtt_ms: 200,
            loss: Loss::Bernoulli(0.05),
            stall: None,
            buf_frames: 5,
            floor: None,
            secs: 60,
            decision: true,
        },
        Scenario {
            id: "rtt200_loss5_buf3_r2",
            rtt_ms: 200,
            loss: Loss::Bernoulli(0.05),
            stall: None,
            buf_frames: 3,
            floor: None,
            secs: 60,
            decision: true,
        },
        Scenario {
            id: "rtt50_burst5",
            rtt_ms: 50,
            loss: ge,
            stall: None,
            buf_frames: 5,
            floor: None,
            secs: 30,
            decision: false,
        },
        Scenario {
            id: "rtt200_burst5",
            rtt_ms: 200,
            loss: ge,
            stall: None,
            buf_frames: 5,
            floor: None,
            secs: 30,
            decision: false,
        },
        Scenario {
            id: "rtt50_stall2s_drop",
            rtt_ms: 50,
            loss: Loss::None,
            stall: stall_drop,
            buf_frames: 5,
            floor: None,
            secs: 30,
            decision: false,
        },
        Scenario {
            id: "rtt50_stall2s_hold",
            rtt_ms: 50,
            loss: Loss::None,
            stall: stall_hold,
            buf_frames: 5,
            floor: None,
            secs: 30,
            decision: false,
        },
        Scenario {
            id: "rtt200_loss5_buf5_floor",
            rtt_ms: 200,
            loss: Loss::Bernoulli(0.05),
            stall: None,
            buf_frames: 5,
            floor: Some(FLOOR_BYTES),
            secs: 60,
            decision: false,
        },
        Scenario {
            id: "rtt50_stall2s_drop_floor",
            rtt_ms: 50,
            loss: Loss::None,
            stall: stall_drop,
            buf_frames: 5,
            floor: Some(FLOOR_BYTES),
            secs: 30,
            decision: false,
        },
    ]
}

// ---------------------------------------------------------------- ana akis

async fn real_main(out_dir: String) -> Result<bool, BoxErr> {
    std::fs::create_dir_all(&out_dir)?;
    println!("S2: yalnizca 127.0.0.1; GitHub-hosted windows-latest runner (paylasimli vCPU; PC-A degil).");
    println!("S2: zamanlayici kalibrasyonu...");
    let calib = timer_calibration().await;
    println!("S2: TLS / yapilandirma denetimleri...");
    let mut dg_overhead_rt = None;
    let (checks, extra) = tls_checks(&mut dg_overhead_rt).await?;
    for c in &checks {
        println!(
            "  {} {} — {}",
            if c.pass { "GECTI" } else { "KALDI" },
            c.name,
            c.detail
        );
    }
    let dg_overhead = dg_overhead_rt.unwrap_or(std::mem::size_of::<quinn_proto::Datagram>());
    println!(
        "S2: Datagram nesne ek yuku (tampon muhasebesi) = {dg_overhead} B; frame basina tampon = {} B",
        PAYLOAD + dg_overhead
    );

    let a = Identity::generate()?;
    let b = Identity::generate()?;
    let mut sc_json = Vec::new();
    let mut md_rows = String::new();
    let mut decision_max = 0.0f64;
    let mut decision_ran = false;
    let mut overhead_j = J::Null;
    for (i, sc) in scenarios().iter().enumerate() {
        println!("S2: senaryo {} ({} s)...", sc.id, sc.secs);
        let so = run_scenario(sc, &a, &b, dg_overhead, 0x5EFA_2000 + i as u64).await?;
        print!("{}", so.md);
        if sc.decision {
            decision_ran = true;
            decision_max = decision_max.max(so.a2b_excess).max(so.b2a_excess);
        }
        if sc.id == "clean" {
            let modal = so.modal_size;
            overhead_j = J::obj(vec![
                ("payload_bytes", PAYLOAD.into()),
                ("modal_udp_payload_bytes_a2b", modal.map(|m| m.0).into()),
                ("modal_count", modal.map(|m| m.1).into()),
                (
                    "quic_overhead_bytes_modal",
                    modal.map(|m| m.0 as i64 - PAYLOAD as i64).into(),
                ),
                (
                    "ipv4_wire_kbps_at_50pps_modal",
                    modal.map(|m| r3((m.0 + 28) as f64 * 8.0 * 50.0 / 1000.0)).into(),
                ),
                (
                    "ipv6_wire_kbps_at_50pps_modal",
                    modal.map(|m| r3((m.0 + 48) as f64 * 8.0 * 50.0 / 1000.0)).into(),
                ),
                (
                    "top_sizes_a2b",
                    J::Arr(
                        so.top_sizes
                            .iter()
                            .map(|(s, c)| J::obj(vec![("size", (*s).into()), ("count", (*c).into())]))
                            .collect(),
                    ),
                ),
                (
                    "long_header_cid_lens_a2b_dcid_scid",
                    J::Arr(
                        so.cids_a2b
                            .iter()
                            .map(|(d, s)| J::obj(vec![("dcid", u32::from(*d).into()), ("scid", u32::from(*s).into())]))
                            .collect(),
                    ),
                ),
                (
                    "long_header_cid_lens_b2a_dcid_scid",
                    J::Arr(
                        so.cids_b2a
                            .iter()
                            .map(|(d, s)| J::obj(vec![("dcid", u32::from(*d).into()), ("scid", u32::from(*s).into())]))
                            .collect(),
                    ),
                ),
                (
                    "note",
                    "Iki yon de ses gonderdigi icin 1-RTT paketlerde ACK cercevesi de olabilir; modal boyut ACK'li/ACK'siz karisimin en sik degeridir.".into(),
                ),
            ]);
        }
        sc_json.push(so.json);
        md_rows.push_str(&so.md);
    }

    let decision = if !decision_ran {
        "SONUCSUZ"
    } else if decision_max > DECISION_THRESHOLD {
        "OZEL_DENETLEYICI_GEREKLI (>%1)"
    } else {
        "CUBIC_KALIR (<=%1)"
    };
    let checks_ok = checks.iter().all(|c| c.pass);
    let report = J::obj(vec![
        ("spike", "S2".into()),
        (
            "environment_note",
            "GitHub-hosted windows-latest runner (paylasimli vCPU; PC-A degil); 127.0.0.1; surec ici UDP vekili ile bozma".into(),
        ),
        ("timer_calibration", calib),
        ("checks", J::Arr(checks.iter().map(Check::to_json).collect())),
        ("config_measurements", extra),
        ("datagram_buffer_overhead_bytes_used", dg_overhead.into()),
        ("wire_overhead", overhead_j),
        ("scenarios", J::Arr(sc_json)),
        (
            "decision_rule",
            J::obj(vec![
                ("rule", "RTT 200 ms + %5 kayip: ag kaybinin otesinde gonderim tamponunda atilan frame orani > %1 => ozel denetleyici".into()),
                ("max_send_buffer_drop_rate_pct_in_decision_scenarios", r3(decision_max * 100.0).into()),
                ("result", decision.into()),
            ]),
        ),
    ]);
    std::fs::write(format!("{out_dir}/s2-result.json"), report.render())?;

    let mut md = String::new();
    md.push_str("## S2 — quinn datagram + tikaniklik denetimi (surec ici bozma)\n\n");
    md.push_str("Ortam: GitHub-hosted windows-latest runner (paylasimli vCPU; PC-A degil), 127.0.0.1 + surec ici UDP vekili.\n\n");
    md.push_str("| Denetim | Sonuc | Ayrinti |\n|---|---|---|\n");
    for c in &checks {
        md.push_str(&format!(
            "| {} | {} | {} |\n",
            c.name,
            if c.pass { "GECTI" } else { "KALDI" },
            c.detail.replace('|', "/")
        ));
    }
    md.push_str(&format!(
        "\nDatagram tampon muhasebesi: frame basina {} B ({} B yuk + {} B `Datagram` nesnesi).\n\n",
        PAYLOAD + dg_overhead,
        PAYLOAD,
        dg_overhead
    ));
    md.push_str("| Senaryo | RTT ms | Kayip | Takilma | Tampon (frame) | CC | A->B tampon atimi | B->A tampon atimi | Ag kaybi A->B / B->A (frame) | A->B tek yon p95/p99 ms | A->B gec(>min+60ms) |\n|---|---|---|---|---|---|---|---|---|---|---|\n");
    md.push_str(&md_rows);
    md.push_str(&format!(
        "\n**ADR-001 karar kurali (RTT 200 + %5, tampon 3 ve 5 frame):** azami tampon atimi %{:.3} -> **{}**\n\n",
        decision_max * 100.0,
        decision
    ));
    std::fs::write(format!("{out_dir}/s2-summary.md"), &md)?;
    println!("{md}");
    Ok(checks_ok)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = args
        .iter()
        .position(|a| a == "--out")
        .and_then(|i| args.get(i + 1).cloned())
        .unwrap_or_else(|| "out".to_string());
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("S2 FATAL: runtime: {e}");
            std::process::exit(1);
        }
    };
    let code = match rt.block_on(real_main(out_dir)) {
        Ok(true) => 0,
        Ok(false) => 2,
        Err(e) => {
            eprintln!("S2 FATAL: {e}");
            1
        }
    };
    std::process::exit(code);
}
