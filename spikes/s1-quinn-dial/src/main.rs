//! T000/S1 spike — tek UDP soketinde sunucu+istemci (quinn Endpoint), eszamanli
//! cift arama, capraz baglanti tekillestirme (kucuk acik anahtarin baslattigi
//! kalir), sabitlenmis Ed25519 dogrulayicilari ve HMAC+exporter Auth (N7).
//!
//! Varsayilan kip: YALNIZCA 127.0.0.1 loopback; dis ag istegi yok.
//! `nat` kipi yalnizca kullanicinin iki kendi PC'si arasinda elle kosu icindir
//! (bkz. RESULT.md); CI'da calistirilmaz. Hicbir kipte IP adresi, anahtar veya
//! sir yazdirilmaz. Atilabilir spike kodu; urune tasinmaz.

mod auth;
mod json;
mod tlsconf;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use quinn::{Connection, Endpoint, VarInt};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use auth::{AuthOutcome, Invite, InviteState, InviteStats};
use json::J;
use tlsconf::{BoxErr, Identity, PeerPolicy, ALPN, SERVER_NAME};

const DUP_CLOSE: u32 = 0x5356_0D01;
const AUTH_CLOSE: u32 = 0x5356_0A01;
const MSG_AUTH: u8 = 0x01;
const CODE_LOCAL_ERR: u8 = 0xF0;
const CODE_NO_REPLY: u8 = 0xF1;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const N_TRIALS: usize = 100;
const TRIAL_WINDOW: Duration = Duration::from_secs(3);
const TRIAL_GRACE: Duration = Duration::from_millis(200);
const FALLBACK_WAIT: Duration = Duration::from_millis(1000);
const SETTLE: Duration = Duration::from_millis(200);
const SEED: u64 = 0x5EFA_0001;
const LEG_LABEL: &[u8] = b"EXPORTER-SefaVoice-spike-legid";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn lo() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(5)));
    t.max_idle_timeout(Some(quinn::IdleTimeout::from(VarInt::from_u32(15_000))));
    t.max_concurrent_bidi_streams(VarInt::from_u32(1));
    t.max_concurrent_uni_streams(VarInt::from_u32(0));
    t.datagram_receive_buffer_size(Some(64 * 1024));
    t.datagram_send_buffer_size(1024 * 1024);
    Arc::new(t)
}

// ---------------------------------------------------------------- roller

#[derive(Clone)]
enum Role {
    Host {
        state: Arc<Mutex<InviteState>>,
        outcomes: Arc<Mutex<HashMap<usize, AuthOutcome>>>,
    },
    Joiner {
        invite: Invite,
        host_pk: [u8; 32],
        results: Arc<Mutex<HashMap<usize, u8>>>,
    },
}

async fn joiner_auth(
    conn: &Connection,
    invite: &Invite,
    my_pk: &[u8; 32],
    host_pk: &[u8; 32],
    tag_override: Option<[u8; 32]>,
) -> (u8, [u8; 32]) {
    let mut k = [0u8; 32];
    if conn
        .export_keying_material(&mut k, auth::PAIR_LABEL, &invite.session_id)
        .is_err()
    {
        return (CODE_LOCAL_ERR, [0u8; 32]);
    }
    let tag = match tag_override {
        Some(t) => t,
        None => auth::auth_tag(invite.secret(), host_pk, my_pk, &invite.session_id, &k),
    };
    let (mut send, mut recv) = match tokio::time::timeout(IO_TIMEOUT, conn.open_bi()).await {
        Ok(Ok(x)) => x,
        _ => return (CODE_LOCAL_ERR, tag),
    };
    let mut msg = [0u8; 33];
    msg[0] = MSG_AUTH;
    msg[1..].copy_from_slice(&tag);
    if send.write_all(&msg).await.is_err() {
        return (CODE_LOCAL_ERR, tag);
    }
    let _ = send.finish();
    let mut st = [0u8; 1];
    match tokio::time::timeout(IO_TIMEOUT, recv.read_exact(&mut st)).await {
        Ok(Ok(())) => (st[0], tag),
        _ => (CODE_NO_REPLY, tag),
    }
}

async fn host_auth(
    conn: Connection,
    state: Arc<Mutex<InviteState>>,
    host_pk: [u8; 32],
) -> Option<AuthOutcome> {
    // Esin anahtari yalnizca TLS oturumundan.
    let joiner_pk = match tlsconf::peer_ed25519_pk(&conn, false) {
        Some(pk) => pk,
        None => {
            conn.close(VarInt::from_u32(AUTH_CLOSE), b"auth");
            return None;
        }
    };
    let (mut send, mut recv) = match tokio::time::timeout(IO_TIMEOUT, conn.accept_bi()).await {
        Ok(Ok(x)) => x,
        _ => return None,
    };
    let mut msg = [0u8; 33];
    match tokio::time::timeout(IO_TIMEOUT, recv.read_exact(&mut msg)).await {
        Ok(Ok(())) => {}
        _ => return None,
    }
    if msg[0] != MSG_AUTH {
        conn.close(VarInt::from_u32(AUTH_CLOSE), b"auth");
        return None;
    }
    let session_id = lock(&state).session_id();
    let mut k = [0u8; 32];
    if conn
        .export_keying_material(&mut k, auth::PAIR_LABEL, &session_id)
        .is_err()
    {
        return None;
    }
    let outcome = lock(&state).on_auth(&host_pk, &joiner_pk, &k, &msg[1..]);
    let _ = send.write_all(&[outcome.code()]).await;
    let _ = send.finish();
    if !outcome.accepted() {
        // Bağlantı başına tek deneme; hata bağlantıyı kapatır.
        tokio::time::sleep(Duration::from_millis(100)).await;
        conn.close(VarInt::from_u32(AUTH_CLOSE), b"auth");
    }
    Some(outcome)
}

fn spawn_role_task(role: &Role, conn: Connection, my_pk: [u8; 32]) {
    match role.clone() {
        Role::Host { state, outcomes } => {
            tokio::spawn(async move {
                let id = conn.stable_id();
                if let Some(o) = host_auth(conn, state, my_pk).await {
                    lock(&outcomes).insert(id, o);
                }
            });
        }
        Role::Joiner {
            invite,
            host_pk,
            results,
        } => {
            tokio::spawn(async move {
                let id = conn.stable_id();
                let (code, _) = joiner_auth(&conn, &invite, &my_pk, &host_pk, None).await;
                lock(&results).insert(id, code);
            });
        }
    }
}

// ---------------------------------------------------------------- tek taraf

struct DialPlan {
    peer_addr: SocketAddr,
    client_cfg: quinn::ClientConfig,
    delay: Duration,
    redial_every: Option<Duration>,
}

type Legs = Arc<Mutex<Vec<(Connection, bool)>>>;

struct SideOut {
    legs: Legs,
    errors: Vec<String>,
    dup_closed: u32,
    survivor: Option<Connection>,
    first_leg: Option<Instant>,
}

/// Bir uç: ayni Endpoint (tek UDP soketi) uzerinde hem kabul eder hem arar.
/// Capraz baglanti kurali: baslatani sozluk sirasinda kucuk acik anahtar olan
/// bacak kalir; digeri DUP koduyla kapatilir. Tercih edilen bacak hic gelmezse
/// (pencere sonunda) diger bacak korunur.
async fn run_side(
    endpoint: Endpoint,
    my_pk: [u8; 32],
    peer_pk: [u8; 32],
    plan: Option<DialPlan>,
    role: Role,
    start: Arc<tokio::sync::Barrier>,
    grace: Duration,
    window: Duration,
) -> SideOut {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<(Connection, bool), String>>();
    {
        let ep = endpoint.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let r = match incoming.accept() {
                        Ok(connecting) => connecting
                            .await
                            .map(|c| (c, false))
                            .map_err(|e| format!("in: {e}")),
                        Err(e) => Err(format!("in-accept: {e}")),
                    };
                    let _ = tx.send(r);
                });
            }
        });
    }
    start.wait().await;
    let dial_stop = Arc::new(AtomicBool::new(false));
    if let Some(plan) = plan {
        let ep = endpoint.clone();
        let tx = tx.clone();
        let stop = dial_stop.clone();
        tokio::spawn(async move {
            if !plan.delay.is_zero() {
                tokio::time::sleep(plan.delay).await;
            }
            loop {
                let tx2 = tx.clone();
                match ep.connect_with(plan.client_cfg.clone(), plan.peer_addr, SERVER_NAME) {
                    Ok(connecting) => {
                        tokio::spawn(async move {
                            let r = connecting
                                .await
                                .map(|c| (c, true))
                                .map_err(|e| format!("out: {e}"));
                            let _ = tx2.send(r);
                        });
                    }
                    Err(_) => {
                        // ConnectError metni adres icerebilir; yazdirilmaz.
                        let _ = tx2.send(Err("connect-error".to_string()));
                    }
                }
                match plan.redial_every {
                    Some(d) => {
                        tokio::time::sleep(d).await;
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    None => break,
                }
            }
        });
    }
    drop(tx);

    let i_am_small = my_pk < peer_pk;
    let legs: Legs = Arc::new(Mutex::new(Vec::new()));
    let mut preferred: Option<Connection> = None;
    let mut fallback: Option<Connection> = None;
    let mut errors = Vec::new();
    let mut dup_closed = 0u32;
    let mut first_leg = None;
    let mut deadline = tokio::time::Instant::now() + window;
    loop {
        let ev = match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(ev)) => ev,
            _ => break,
        };
        let (conn, outgoing) = match ev {
            Ok(x) => x,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        if first_leg.is_none() {
            first_leg = Some(Instant::now());
        }
        lock(&legs).push((conn.clone(), outgoing));
        // Auth her bacakta hemen (en kotu durum: tekillestirmeden once).
        spawn_role_task(&role, conn.clone(), my_pk);
        let initiator_is_small = outgoing == i_am_small;
        if initiator_is_small && preferred.is_none() {
            if let Some(f) = fallback.take() {
                f.close(VarInt::from_u32(DUP_CLOSE), b"dup");
                dup_closed += 1;
            }
            preferred = Some(conn);
            dial_stop.store(true, Ordering::Relaxed);
            let g = tokio::time::Instant::now() + grace;
            if g < deadline {
                deadline = g;
            }
        } else if preferred.is_some() || fallback.is_some() {
            conn.close(VarInt::from_u32(DUP_CLOSE), b"dup");
            dup_closed += 1;
        } else {
            fallback = Some(conn);
            let g = tokio::time::Instant::now() + FALLBACK_WAIT;
            if g < deadline {
                deadline = g;
            }
        }
    }
    dial_stop.store(true, Ordering::Relaxed);
    // Pencereden sonra gelen bacaklar kapatilir.
    {
        let legs2 = legs.clone();
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let Ok((conn, outgoing)) = ev {
                    conn.close(VarInt::from_u32(DUP_CLOSE), b"dup-late");
                    lock(&legs2).push((conn, outgoing));
                }
            }
        });
    }
    SideOut {
        legs,
        errors,
        dup_closed,
        survivor: preferred.or(fallback),
        first_leg,
    }
}

fn alive(legs: &Legs) -> Vec<(Connection, bool)> {
    lock(legs)
        .iter()
        .filter(|(c, _)| c.close_reason().is_none())
        .cloned()
        .collect()
}

fn leg_tag(c: &Connection) -> Option<[u8; 16]> {
    let mut t = [0u8; 16];
    c.export_keying_material(&mut t, LEG_LABEL, b"").ok()?;
    Some(t)
}

// ---------------------------------------------------------------- deneme

struct TrialRes {
    ok: bool,
    legs_host: usize,
    legs_joiner: usize,
    alive_host: usize,
    alive_joiner: usize,
    same_conn: bool,
    initiator_ok: bool,
    host_small: bool,
    stats: InviteStats,
    pairing: u32,
    joiner_ok: bool,
    dup_closed: u32,
    ms: f64,
    errors: Vec<String>,
}

async fn trial(rng: &mut StdRng, max_offset_ms: u64) -> Result<TrialRes, BoxErr> {
    let host = Identity::generate()?;
    let joiner = Identity::generate()?;
    let invite = Invite::generate()?;
    let state = Arc::new(Mutex::new(InviteState::new(invite.clone())));
    let outcomes: Arc<Mutex<HashMap<usize, AuthOutcome>>> = Arc::new(Mutex::new(HashMap::new()));
    let results: Arc<Mutex<HashMap<usize, u8>>> = Arc::new(Mutex::new(HashMap::new()));
    let t = transport();
    // Iki yonlu davet: iki taraf da karsi anahtari bilir, iki rolde sabitler.
    let host_ep = Endpoint::server(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&host, PeerPolicy::Pinned(joiner.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        lo(),
    )?;
    let joiner_ep = Endpoint::server(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&joiner, PeerPolicy::Pinned(host.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        lo(),
    )?;
    let host_addr = host_ep.local_addr()?;
    let joiner_addr = joiner_ep.local_addr()?;
    let host_cc = tlsconf::quinn_client(
        tlsconf::client_crypto(&host, PeerPolicy::Pinned(joiner.spki.clone()), false, ALPN)?,
        t.clone(),
    )?;
    let joiner_cc = tlsconf::quinn_client(
        tlsconf::client_crypto(&joiner, PeerPolicy::Pinned(host.spki.clone()), false, ALPN)?,
        t.clone(),
    )?;
    let (hd, jd) = if max_offset_ms == 0 {
        (0u64, 0u64)
    } else {
        let off = rng.gen_range(0..=max_offset_ms);
        if rng.gen_bool(0.5) {
            (off, 0)
        } else {
            (0, off)
        }
    };
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let t0 = Instant::now();
    let h = tokio::spawn(run_side(
        host_ep.clone(),
        host.pk,
        joiner.pk,
        Some(DialPlan {
            peer_addr: joiner_addr,
            client_cfg: host_cc,
            delay: Duration::from_millis(hd),
            redial_every: None,
        }),
        Role::Host {
            state: state.clone(),
            outcomes: outcomes.clone(),
        },
        barrier.clone(),
        TRIAL_GRACE,
        TRIAL_WINDOW,
    ));
    let j = tokio::spawn(run_side(
        joiner_ep.clone(),
        joiner.pk,
        host.pk,
        Some(DialPlan {
            peer_addr: host_addr,
            client_cfg: joiner_cc,
            delay: Duration::from_millis(jd),
            redial_every: None,
        }),
        Role::Joiner {
            invite: invite.clone(),
            host_pk: host.pk,
            results: results.clone(),
        },
        barrier,
        TRIAL_GRACE,
        TRIAL_WINDOW,
    ));
    let ho = h.await?;
    let jo = j.await?;
    let hs_id = ho.survivor.as_ref().map(|c| c.stable_id());
    let js_id = jo.survivor.as_ref().map(|c| c.stable_id());
    let wait_until = Instant::now() + Duration::from_secs(2);
    loop {
        let h_done = match hs_id {
            Some(id) => lock(&outcomes).contains_key(&id),
            None => true,
        };
        let j_done = match js_id {
            Some(id) => lock(&results).contains_key(&id),
            None => true,
        };
        if (h_done && j_done) || Instant::now() > wait_until {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(SETTLE).await;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;

    let ah = alive(&ho.legs);
    let aj = alive(&jo.legs);
    let legs_host = lock(&ho.legs).len();
    let legs_joiner = lock(&jo.legs).len();
    let host_small = host.pk < joiner.pk;
    let mut same_conn = false;
    let mut initiator_ok = false;
    let mut pairing = 0u32;
    let mut joiner_ok = false;
    if ah.len() == 1 && aj.len() == 1 {
        let (hc, h_out) = &ah[0];
        let (jc, j_out) = &aj[0];
        same_conn = match (leg_tag(hc), leg_tag(jc)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        // Kalan baglantiyi kucuk anahtarli taraf baslatmis olmali (iki gozden de).
        initiator_ok = *h_out == host_small && *j_out == !host_small;
        if let Some(o) = lock(&outcomes).get(&hc.stable_id()) {
            if o.accepted() {
                pairing = 1;
            }
        }
        if let Some(c) = lock(&results).get(&jc.stable_id()) {
            joiner_ok = *c == auth::CODE_ACCEPTED_FIRST || *c == auth::CODE_ACCEPTED_SAME_KEY;
        }
    }
    let stats = lock(&state).stats;
    let ok = ah.len() == 1
        && aj.len() == 1
        && same_conn
        && initiator_ok
        && stats.binds == 1
        && stats.rejected_other_key == 0
        && stats.rejected_bad_mac == 0
        && stats.rejected_burned == 0
        && pairing == 1
        && joiner_ok;
    let mut errors = ho.errors;
    errors.extend(jo.errors);
    host_ep.close(VarInt::from_u32(0), b"done");
    joiner_ep.close(VarInt::from_u32(0), b"done");
    Ok(TrialRes {
        ok,
        legs_host,
        legs_joiner,
        alive_host: ah.len(),
        alive_joiner: aj.len(),
        same_conn,
        initiator_ok,
        host_small,
        stats,
        pairing,
        joiner_ok,
        dup_closed: ho.dup_closed + jo.dup_closed,
        ms,
        errors,
    })
}

fn summarize(name: &str, rs: &[TrialRes]) -> (J, String, bool) {
    let n = rs.len();
    let pass = rs.iter().filter(|r| r.ok).count();
    let both_legs = rs
        .iter()
        .filter(|r| r.legs_host >= 2 && r.legs_joiner >= 2)
        .count();
    let same_key_seen = rs.iter().filter(|r| r.stats.accepted_same_key > 0).count();
    let host_small = rs.iter().filter(|r| r.host_small).count();
    let binds_one = rs.iter().filter(|r| r.stats.binds == 1).count();
    let pairing_one = rs.iter().filter(|r| r.pairing == 1).count();
    let mut ms: Vec<f64> = rs.iter().map(|r| r.ms).collect();
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg = if n > 0 {
        ms.iter().sum::<f64>() / n as f64
    } else {
        0.0
    };
    let max = ms.last().copied().unwrap_or(0.0);
    let dup_total: u32 = rs.iter().map(|r| r.dup_closed).sum();
    let failures: Vec<J> = rs
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.ok)
        .take(10)
        .map(|(i, r)| {
            J::obj(vec![
                ("trial", i.into()),
                ("legs_host", r.legs_host.into()),
                ("legs_joiner", r.legs_joiner.into()),
                ("alive_host", r.alive_host.into()),
                ("alive_joiner", r.alive_joiner.into()),
                ("same_conn", r.same_conn.into()),
                ("initiator_ok", r.initiator_ok.into()),
                ("binds", r.stats.binds.into()),
                ("accepted_same_key", r.stats.accepted_same_key.into()),
                ("rejected_other_key", r.stats.rejected_other_key.into()),
                ("rejected_bad_mac", r.stats.rejected_bad_mac.into()),
                ("pairing", r.pairing.into()),
                ("joiner_ok", r.joiner_ok.into()),
                ("errors", r.errors.clone().into()),
            ])
        })
        .collect();
    let all_ok = pass == n;
    let j = J::obj(vec![
        ("name", name.into()),
        ("trials", n.into()),
        ("pass", pass.into()),
        ("both_sides_saw_two_legs", both_legs.into()),
        ("second_auth_same_key_seen", same_key_seen.into()),
        ("binds_exactly_one", binds_one.into()),
        ("pairing_exactly_one", pairing_one.into()),
        ("host_key_smaller", host_small.into()),
        ("dup_closes_total", dup_total.into()),
        ("trial_ms_avg", avg.into()),
        ("trial_ms_max", max.into()),
        ("failures_first10", J::Arr(failures)),
    ]);
    let md = format!(
        "| {name} | {pass}/{n} | {both_legs} | {same_key_seen} | {binds_one} | {pairing_one} | {host_small} | {avg:.0} / {max:.0} |\n"
    );
    (j, md, all_ok)
}

// ---------------------------------------------------------------- TLS denetimleri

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

/// TLS 1.3'te istemci el sikismasini sunucu istemci sertifikasini dogrulamadan
/// once tamamlar; bu yuzden istemci tarafinda "baglandi" gorulup ardindan sunucu
/// tarafindan kapatilma beklenen davranistir. Ret = sunucu hata verdi VE istemci
/// baglantisi en gec 2 s icinde kapandi (hic kullanilabilir baglanti kalmadi).
async fn both_failed(name: &'static str, r: &HsOut) -> Check {
    let (c, s, _, _) = r;
    let client_closed = match c {
        Err(_) => true,
        Ok(conn) => tokio::time::timeout(Duration::from_secs(2), conn.closed())
            .await
            .is_ok(),
    };
    let pass = client_closed && s.is_err();
    let detail = format!(
        "client={} server={}",
        match c {
            Ok(_) if client_closed => "CONNECTED_THEN_CLOSED_BY_PEER".to_string(),
            Ok(_) => "CONNECTED_STILL_OPEN".to_string(),
            Err(e) => format!("err({e})"),
        },
        match s {
            Ok(_) => "CONNECTED".to_string(),
            Err(e) => format!("err({e})"),
        }
    );
    Check { name, pass, detail }
}

async fn tls_checks() -> Result<Vec<Check>, BoxErr> {
    let h = Identity::generate()?;
    let j = Identity::generate()?;
    let c = Identity::generate()?;
    let t = transport();
    let mut out = Vec::new();

    // 1) Sabitlenmis sunucu bilinmeyen istemci anahtarini TLS'te reddeder.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&h, PeerPolicy::Pinned(j.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&c, PeerPolicy::Pinned(h.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    out.push(both_failed("pinned_server_rejects_unknown_client_key", &r).await);

    // 2) Istemci beklenmeyen sunucu anahtarini reddeder.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&c, PeerPolicy::AnyEd25519, false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&j, PeerPolicy::Pinned(h.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    out.push(both_failed("client_rejects_unexpected_server_key", &r).await);

    // 3) ALPN uyusmazligi reddedilir.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&h, PeerPolicy::Pinned(j.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&j, PeerPolicy::Pinned(h.spki.clone()), false, b"other/1")?,
            t.clone(),
        )?,
    )
    .await?;
    out.push(both_failed("alpn_mismatch_rejected", &r).await);

    // 4) Davet kipinde bile Ed25519 olmayan istemci sertifikasi reddedilir.
    let (ecert, ekey) = tlsconf::ecdsa_test_cert()?;
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&h, PeerPolicy::AnyEd25519, false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto_with_cert(
                ecert,
                ekey,
                PeerPolicy::Pinned(h.spki.clone()),
                ALPN,
            )?,
            t.clone(),
        )?,
    )
    .await?;
    out.push(both_failed("non_ed25519_client_rejected_in_invite_mode", &r).await);

    // 5) Olumlu: iki rolde sabitleme; exporter esit; esin anahtari TLS'ten; ALPN.
    let r = handshake_pair(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&h, PeerPolicy::Pinned(j.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        tlsconf::quinn_client(
            tlsconf::client_crypto(&j, PeerPolicy::Pinned(h.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
    )
    .await?;
    let (cr, sr, _sep, _cep) = &r;
    let (pass, detail) = match (cr, sr) {
        (Ok(cc), Ok(sc)) => {
            let mut a = [0u8; 32];
            let mut b = [0u8; 32];
            let ea = cc
                .export_keying_material(&mut a, auth::PAIR_LABEL, b"ctx")
                .is_ok();
            let eb = sc
                .export_keying_material(&mut b, auth::PAIR_LABEL, b"ctx")
                .is_ok();
            let exporter_eq = ea && eb && a == b;
            let s_peer = tlsconf::peer_ed25519_pk(sc, false) == Some(j.pk);
            let c_peer = tlsconf::peer_ed25519_pk(cc, false) == Some(h.pk);
            let alpn_c = tlsconf::negotiated_alpn(cc).as_deref() == Some(ALPN);
            let alpn_s = tlsconf::negotiated_alpn(sc).as_deref() == Some(ALPN);
            (
                exporter_eq && s_peer && c_peer && alpn_c && alpn_s,
                format!(
                    "exporter_equal={exporter_eq} server_sees_joiner_key={s_peer} client_sees_host_key={c_peer} alpn_client={alpn_c} alpn_server={alpn_s}"
                ),
            )
        }
        _ => (
            false,
            format!(
                "handshake failed: client_ok={} server_ok={}",
                cr.is_ok(),
                sr.is_ok()
            ),
        ),
    };
    out.push(Check {
        name: "pinned_both_roles_positive_exporter_alpn",
        pass,
        detail,
    });
    Ok(out)
}

// ---------------------------------------------------------------- N7 denetimleri

fn spawn_host_serve(ep: Endpoint, state: Arc<Mutex<InviteState>>, host_pk: [u8; 32]) {
    tokio::spawn(async move {
        while let Some(inc) = ep.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                if let Ok(connecting) = inc.accept() {
                    if let Ok(conn) = connecting.await {
                        // Son Connection tutamaci dusurulurse quinn baglantiyi hemen
                        // kapatir ve yanit bayti kaybolabilir (kosu 1 bulgusu):
                        // tutamaci baglanti kapanana kadar tut.
                        let keep = conn.clone();
                        let _ = host_auth(conn, state, host_pk).await;
                        let _ = tokio::time::timeout(Duration::from_secs(20), keep.closed()).await;
                    }
                }
            });
        }
    });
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

fn code_check(name: &'static str, got: u8, want: u8) -> Check {
    Check {
        name,
        pass: got == want,
        detail: format!(
            "got={} want={}",
            auth::code_name(got),
            auth::code_name(want)
        ),
    }
}

async fn n7_checks() -> Result<Vec<Check>, BoxErr> {
    let host = Identity::generate()?;
    let j = Identity::generate()?;
    let c = Identity::generate()?;
    let t = transport();
    let mut out = Vec::new();

    // Tek yonlu davet: host'un sunucu tarafi bilinmeyen Ed25519 anahtarini kabul eder.
    let invite = Invite::generate()?;
    let state = Arc::new(Mutex::new(InviteState::new(invite.clone())));
    let host_ep = Endpoint::server(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&host, PeerPolicy::AnyEd25519, false, ALPN)?,
            t.clone(),
        )?,
        lo(),
    )?;
    let haddr = host_ep.local_addr()?;
    spawn_host_serve(host_ep.clone(), state.clone(), host.pk);
    let jcfg = tlsconf::quinn_client(
        tlsconf::client_crypto(&j, PeerPolicy::Pinned(host.spki.clone()), false, ALPN)?,
        t.clone(),
    )?;
    let ccfg = tlsconf::quinn_client(
        tlsconf::client_crypto(&c, PeerPolicy::Pinned(host.spki.clone()), false, ALPN)?,
        t.clone(),
    )?;
    let cep = Endpoint::client(lo())?;

    let conn1 = connect(&cep, jcfg.clone(), haddr).await?;
    let (code1, tag1) = joiner_auth(&conn1, &invite, &j.pk, &host.pk, None).await;
    out.push(code_check(
        "n7_first_auth_binds_invite",
        code1,
        auth::CODE_ACCEPTED_FIRST,
    ));

    let conn2 = connect(&cep, jcfg.clone(), haddr).await?;
    let (code2, _) = joiner_auth(&conn2, &invite, &j.pk, &host.pk, None).await;
    out.push(code_check(
        "n7_second_auth_same_key_accepted",
        code2,
        auth::CODE_ACCEPTED_SAME_KEY,
    ));

    let conn3 = connect(&cep, ccfg.clone(), haddr).await?;
    let (code3, _) = joiner_auth(&conn3, &invite, &c.pk, &host.pk, None).await;
    out.push(code_check(
        "n7_other_key_with_valid_secret_rejected",
        code3,
        auth::CODE_REJECTED_OTHER_KEY,
    ));

    let conn4 = connect(&cep, jcfg.clone(), haddr).await?;
    let (code4, _) = joiner_auth(&conn4, &invite, &j.pk, &host.pk, Some(tag1)).await;
    out.push(code_check(
        "auth_replay_on_other_connection_rejected_channel_binding",
        code4,
        auth::CODE_REJECTED_BAD_MAC,
    ));
    let s1 = lock(&state).stats;
    out.push(Check {
        name: "n7_invite_bound_exactly_once",
        pass: s1.binds == 1,
        detail: format!(
            "binds={} same_key={} other_key={} bad_mac={}",
            s1.binds, s1.accepted_same_key, s1.rejected_other_key, s1.rejected_bad_mac
        ),
    });
    // Basarisiz Auth sonrasi host baglantiyi kapatir.
    tokio::time::sleep(Duration::from_millis(300)).await;
    out.push(Check {
        name: "failed_auth_closes_connection",
        pass: conn3.close_reason().is_some() && conn4.close_reason().is_some(),
        detail: format!(
            "conn3_closed={} conn4_closed={}",
            conn3.close_reason().is_some(),
            conn4.close_reason().is_some()
        ),
    });
    host_ep.close(VarInt::from_u32(0), b"done");

    // Yakma: 5 hatali MAC sonra gecerli Auth bile reddedilir.
    let invite2 = Invite::generate()?;
    let state2 = Arc::new(Mutex::new(InviteState::new(invite2.clone())));
    let host_ep2 = Endpoint::server(
        tlsconf::quinn_server(
            tlsconf::server_crypto(&host, PeerPolicy::AnyEd25519, false, ALPN)?,
            t.clone(),
        )?,
        lo(),
    )?;
    let haddr2 = host_ep2.local_addr()?;
    spawn_host_serve(host_ep2.clone(), state2.clone(), host.pk);
    let wrong = Invite::from_parts(invite2.session_id, [0xAA; 16]);
    let mut bad_codes = Vec::new();
    for _ in 0..auth::MAX_FAILURES {
        let cn = connect(&cep, ccfg.clone(), haddr2).await?;
        let (code, _) = joiner_auth(&cn, &wrong, &c.pk, &host.pk, None).await;
        bad_codes.push(code);
    }
    let all_bad = bad_codes.iter().all(|c| *c == auth::CODE_REJECTED_BAD_MAC);
    let cn = connect(&cep, jcfg.clone(), haddr2).await?;
    let (code_after, _) = joiner_auth(&cn, &invite2, &j.pk, &host.pk, None).await;
    out.push(Check {
        name: "five_bad_macs_burn_invite",
        pass: all_bad && code_after == auth::CODE_REJECTED_BURNED,
        detail: format!(
            "bad_codes_all_bad_mac={all_bad} valid_after={}",
            auth::code_name(code_after)
        ),
    });
    host_ep2.close(VarInt::from_u32(0), b"done");
    drop((conn1, conn2));
    Ok(out)
}

// ---------------------------------------------------------------- elle NAT kipi

fn derive32(pass: &str, label: &[u8]) -> [u8; 32] {
    // Yalnizca TEST anahtari turetimi (standart HMAC-SHA256 PRF olarak).
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, pass.as_bytes());
    let tag = ring::hmac::sign(&key, label);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

async fn nat_mode(args: &[String]) -> Result<bool, BoxErr> {
    let role = arg_value(args, "--role").ok_or("--role host|join gerekli")?;
    let bind: SocketAddr = arg_value(args, "--bind").ok_or("--bind gerekli")?.parse()?;
    let peer: SocketAddr = arg_value(args, "--peer").ok_or("--peer gerekli")?.parse()?;
    let pass = arg_value(args, "--pass").ok_or("--pass gerekli")?;
    let window_s: u64 = arg_value(args, "--window")
        .unwrap_or_else(|| "15".to_string())
        .parse()?;
    let out_dir = arg_value(args, "--out").unwrap_or_else(|| "out".to_string());
    let is_host = match role.as_str() {
        "host" => true,
        "join" => false,
        _ => return Err("--role host|join".into()),
    };
    let host = Identity::from_seed(&derive32(&pass, b"s1-nat-host-seed"))?;
    let joiner = Identity::from_seed(&derive32(&pass, b"s1-nat-join-seed"))?;
    let sid = derive32(&pass, b"s1-nat-session");
    let sec = derive32(&pass, b"s1-nat-secret");
    let mut session_id = [0u8; 16];
    let mut secret = [0u8; 16];
    session_id.copy_from_slice(&sid[..16]);
    secret.copy_from_slice(&sec[..16]);
    let invite = Invite::from_parts(session_id, secret);
    let (me, other) = if is_host {
        (&host, &joiner)
    } else {
        (&joiner, &host)
    };
    let t = transport();
    let ep = Endpoint::server(
        tlsconf::quinn_server(
            tlsconf::server_crypto(me, PeerPolicy::Pinned(other.spki.clone()), false, ALPN)?,
            t.clone(),
        )?,
        bind,
    )?;
    let cc = tlsconf::quinn_client(
        tlsconf::client_crypto(me, PeerPolicy::Pinned(other.spki.clone()), false, ALPN)?,
        t,
    )?;
    let state = Arc::new(Mutex::new(InviteState::new(invite.clone())));
    let outcomes: Arc<Mutex<HashMap<usize, AuthOutcome>>> = Arc::new(Mutex::new(HashMap::new()));
    let results: Arc<Mutex<HashMap<usize, u8>>> = Arc::new(Mutex::new(HashMap::new()));
    let role_v = if is_host {
        Role::Host {
            state: state.clone(),
            outcomes: outcomes.clone(),
        }
    } else {
        Role::Joiner {
            invite: invite.clone(),
            host_pk: host.pk,
            results: results.clone(),
        }
    };
    println!(
        "S1 NAT: {} olarak {} s pencereyle arama basliyor",
        role, window_s
    );
    let t0 = Instant::now();
    let so = run_side(
        ep.clone(),
        me.pk,
        other.pk,
        Some(DialPlan {
            peer_addr: peer,
            client_cfg: cc,
            delay: Duration::ZERO,
            redial_every: Some(Duration::from_millis(500)),
        }),
        role_v,
        Arc::new(tokio::sync::Barrier::new(1)),
        Duration::from_secs(1),
        Duration::from_secs(window_s),
    )
    .await;
    let sid_conn = so.survivor.as_ref().map(|c| c.stable_id());
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let done = match sid_conn {
            Some(id) => {
                if is_host {
                    lock(&outcomes).contains_key(&id)
                } else {
                    lock(&results).contains_key(&id)
                }
            }
            None => true,
        };
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let al = alive(&so.legs);
    let auth_ok = match sid_conn {
        Some(id) => {
            if is_host {
                lock(&outcomes)
                    .get(&id)
                    .map(|o| o.accepted())
                    .unwrap_or(false)
            } else {
                lock(&results)
                    .get(&id)
                    .map(|c| *c == auth::CODE_ACCEPTED_FIRST || *c == auth::CODE_ACCEPTED_SAME_KEY)
                    .unwrap_or(false)
            }
        }
        None => false,
    };
    let first_ms = so
        .first_leg
        .map(|t| t.duration_since(t0).as_secs_f64() * 1000.0);
    let within = first_ms.map(|m| m <= 15_000.0).unwrap_or(false);
    let pass = al.len() == 1 && auth_ok && within;
    let line = format!(
        "NAT_RESULT role={} pass={} first_leg_ms={} legs={} alive={} auth_ok={} errors={}",
        role,
        pass,
        first_ms
            .map(|m| format!("{m:.0}"))
            .unwrap_or_else(|| "-".to_string()),
        lock(&so.legs).len(),
        al.len(),
        auth_ok,
        so.errors.len()
    );
    println!("{line}");
    std::fs::create_dir_all(&out_dir)?;
    let path = format!("{out_dir}/s1-nat-results.txt");
    let mut prev = std::fs::read_to_string(&path).unwrap_or_default();
    prev.push_str(&line);
    prev.push('\n');
    std::fs::write(&path, prev)?;
    ep.close(VarInt::from_u32(0), b"done");
    Ok(pass)
}

// ---------------------------------------------------------------- ana akis

async fn loopback_suite(out_dir: &str) -> Result<bool, BoxErr> {
    std::fs::create_dir_all(out_dir)?;
    let mut rng = StdRng::seed_from_u64(SEED);
    println!("S1: loopback (127.0.0.1) — CI runner'da loopback; gercek LAN degil.");
    println!("S1: {N_TRIALS} esZamanli cift arama denemesi...");
    let mut sim = Vec::with_capacity(N_TRIALS);
    for _ in 0..N_TRIALS {
        sim.push(trial(&mut rng, 0).await?);
    }
    println!("S1: {N_TRIALS} kaydirmali (0-30 ms) cift arama denemesi...");
    let mut jit = Vec::with_capacity(N_TRIALS);
    for _ in 0..N_TRIALS {
        jit.push(trial(&mut rng, 30).await?);
    }
    println!("S1: TLS denetimleri...");
    let tls = tls_checks().await?;
    println!("S1: N7 denetimleri...");
    let n7 = n7_checks().await?;

    let (sim_j, sim_md, sim_ok) = summarize("simultaneous_0ms", &sim);
    let (jit_j, jit_md, jit_ok) = summarize("offset_0_30ms", &jit);
    let tls_ok = tls.iter().all(|c| c.pass);
    let n7_ok = n7.iter().all(|c| c.pass);
    let overall = sim_ok && tls_ok && n7_ok;

    let report = J::obj(vec![
        ("spike", "S1".into()),
        (
            "environment_note",
            "GitHub-hosted windows-latest runner; 127.0.0.1 loopback; gercek LAN degil; iki-NAT CALISTIRILAMADI".into(),
        ),
        ("trials_simultaneous", sim_j),
        ("trials_offset", jit_j),
        ("tls_checks", J::Arr(tls.iter().map(Check::to_json).collect())),
        ("n7_checks", J::Arr(n7.iter().map(Check::to_json).collect())),
        (
            "criteria",
            J::obj(vec![
                ("s1_100_of_100_simultaneous_one_conn_one_auth", sim_ok.into()),
                ("offset_trials_all_pass", jit_ok.into()),
                ("tls_checks_all_pass", tls_ok.into()),
                ("n7_checks_all_pass", n7_ok.into()),
                ("two_nat", "CALISTIRILAMADI".into()),
            ]),
        ),
    ]);
    std::fs::write(format!("{out_dir}/s1-result.json"), report.render())?;

    let mut md = String::new();
    md.push_str("## S1 — quinn tek soket, eszamanli arama, capraz baglanti, Auth (N7)\n\n");
    md.push_str(
        "Ortam: GitHub-hosted windows-latest runner, 127.0.0.1 loopback (gercek LAN degil).\n\n",
    );
    md.push_str("| Deneme seti | Gecen | Iki tarafta 2 bacak | 2. Auth (ayni anahtar) goruldu | binds==1 | eslesme==1 | host anahtari kucuk | ms ort/maks |\n|---|---|---|---|---|---|---|---|\n");
    md.push_str(&sim_md);
    md.push_str(&jit_md);
    md.push_str("\n| Denetim | Sonuc | Ayrinti |\n|---|---|---|\n");
    for c in tls.iter().chain(n7.iter()) {
        md.push_str(&format!(
            "| {} | {} | {} |\n",
            c.name,
            if c.pass { "GECTI" } else { "KALDI" },
            c.detail.replace('|', "/")
        ));
    }
    md.push_str(&format!(
        "\n**S1 olcutu (100/100 eszamanli: tek baglanti + tek etkili Auth):** {}\n\n",
        if sim_ok { "GECTI" } else { "KALDI" }
    ));
    std::fs::write(format!("{out_dir}/s1-summary.md"), &md)?;
    println!("{md}");
    Ok(overall)
}

async fn real_main(args: Vec<String>) -> Result<bool, BoxErr> {
    if args.get(1).map(|s| s.as_str()) == Some("nat") {
        return nat_mode(&args).await;
    }
    let out_dir = arg_value(&args, "--out").unwrap_or_else(|| "out".to_string());
    loopback_suite(&out_dir).await
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("S1 FATAL: runtime: {e}");
            std::process::exit(1);
        }
    };
    let code = match rt.block_on(real_main(args)) {
        Ok(true) => 0,
        Ok(false) => 2,
        Err(e) => {
            eprintln!("S1 FATAL: {e}");
            1
        }
    };
    std::process::exit(code);
}
