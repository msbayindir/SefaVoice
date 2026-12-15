//! T016-B — hazır bekleme + çalma, gerçek QUIC ile uçtan uca (`SessionHandle`; yalnız
//! loopback, dış ağ yok, ses aygıtı yok).
//!
//! - Hazır bekleme kapalı: yalnız bir taraf ararsa bağlantı kurulmaz, ham datagram ve yoklama
//!   tam 0 (bugünkü davranış).
//! - Açık: yalnız sabitlenmiş anahtar kabul edilir; yoklamalar QUIC soketinden çıkar ve tam
//!   sayılır (ham datagram = yoklama; STUN onayı kapalı); arama çalar, kabul edilene kadar iki
//!   tarafta da ses kapısı kapalı, pipeline yok; kabulle iki taraf `Bağlı`.
//! - Ret: arayan "Karşı taraf aramayı kabul etmedi." görür.
//! - Bilinmeyen anahtar: TLS'te reddedilir, oturumda iz/olay yok.
//! - Log kanaryası (ürün süzgeci, TRACE): tam çalma + görüşme boyunca adres, port ve anahtar
//!   hiçbir satırda yok.
//!
//! Adresler: CI macOS takma ad listesindeki 127.0.0.64/83/84 (ci.yml).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sv_core::engine::{SessionCommand, SessionState};
use sv_engine::session::{
    CandidateSource, RuntimeConfig, SessionConfig, SessionEvent, SessionHandle,
    load_or_create_identity, text,
};
use sv_net::identity::Identity;
use sv_net::transport::{EndpointOptions, SvEndpoint};
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::SecretStore;

const T10: Duration = Duration::from_secs(10);
const PROBE: Duration = Duration::from_millis(300);

fn lo(last: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), 0)
}

fn runtime_cfg(last: u8) -> RuntimeConfig {
    RuntimeConfig {
        bind: lo(last),
        session: SessionConfig {
            allow_loopback_candidates: true,
            // Geri döngü adresleri yalnız hata ayıklama derlemesinde ve bu anahtarla yoklanır.
            allow_reserved_test_addrs: true,
            call_window: Duration::from_secs(4),
            probe_interval: PROBE,
            ..SessionConfig::default()
        },
        candidates: CandidateSource::Fixed(vec![lo(last)]),
        tick: Duration::from_millis(10),
    }
}

fn start(last: u8, store: &Arc<MemoryStore>) -> SessionHandle {
    let s: Arc<dyn SecretStore> = store.clone();
    SessionHandle::start(runtime_cfg(last), s, None, None).unwrap()
}

fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    f()
}

fn wait_state(h: &SessionHandle, want: SessionState) {
    assert!(
        wait_until(T10, || h.status().state == want),
        "durum {want:?} olmadı; şu an {:?}",
        h.status().state
    );
}

fn wait_event(h: &SessionHandle, mut pred: impl FnMut(&SessionEvent) -> bool) -> SessionEvent {
    let end = Instant::now() + T10;
    let mut seen = Vec::new();
    while Instant::now() < end {
        while let Some(e) = h.try_event() {
            if pred(&e) {
                return e;
            }
            seen.push(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("olay gelmedi; görülenler: {seen:?}");
}

fn drain(h: &SessionHandle) {
    while h.try_event().is_some() {}
}

/// Davet → iki SAS onayı → eşleşme → kapat. İki taraf `Boşta`.
fn pair(a: &SessionHandle, b: &SessionHandle) {
    assert!(a.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(a, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    assert!(b.command(SessionCommand::JoinWithInvite(code)));
    wait_state(a, SessionState::ConnectedProvisional);
    wait_state(b, SessionState::ConnectedProvisional);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(a, SessionState::Connected);
    wait_state(b, SessionState::Connected);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(a, SessionState::Idle);
    wait_state(b, SessionState::Idle);
    std::thread::sleep(Duration::from_millis(100));
    drain(a);
    drain(b);
}

#[derive(Clone, Default)]
struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl LogBuf {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Süreç genelinde ürün süzgeciyle (kendi hedeflerimiz TRACE) log yakalama.
fn global_logs() -> LogBuf {
    use tracing_subscriber::layer::SubscriberExt as _;
    static LOGS: std::sync::OnceLock<LogBuf> = std::sync::OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = LogBuf::default();
        let w = logs.clone();
        let fmt = tracing_subscriber::fmt::layer()
            .with_writer(move || w.clone())
            .with_ansi(false);
        let sub = tracing_subscriber::registry()
            .with(fmt)
            .with(sv_engine::logging::targets(
                tracing::level_filters::LevelFilter::TRACE,
            ));
        tracing::subscriber::set_global_default(sub).unwrap();
        tracing::info!(target: "sv_engine", "log-yakalama-kanaryasi");
        logs
    })
    .clone()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Hazır bekleme kapalı (varsayılan): yalnız A ararsa B dinlemediği için bağlantı kurulmaz;
/// B'den hiç ham datagram/yoklama çıkmaz.
#[test]
fn standby_off_one_sided_call_does_not_connect_and_sends_nothing_raw() {
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(64, &sa);
    let b = start(83, &sb);
    pair(&a, &b);
    assert!(!b.status().standby);
    assert!(a.command(SessionCommand::CallPairedPeer));
    // Arama penceresi (4 s) boyunca B boşta kalır.
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        assert_eq!(b.status().state, SessionState::Idle);
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_state(&a, SessionState::Idle);
    assert_eq!((b.raw_datagrams_sent(), b.probes_sent()), (0, 0));
    assert_eq!((a.raw_datagrams_sent(), a.probes_sent()), (0, 0));
    a.shutdown();
    b.shutdown();
}

/// Hazır bekleme açık: yoklama tam sayılır; arama çalar; kabulden önce iki tarafta da ses
/// kapalı (kanarya: `media_on`/`pipeline_running`); kabulle `Bağlı`. Sonra ret ve bilinmeyen
/// anahtar. Tüm akış boyunca log kanaryası.
#[test]
fn standby_rings_accept_reject_and_unknown_key_over_real_quic() {
    let logs = global_logs();
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(64, &sa);
    let b = start(84, &sb);
    pair(&a, &b);
    let a_port = a.status().local_port;
    let b_port = b.status().local_port;

    // B hazır beklemede: dinler, A'nın kanıtlı adresini yoklar.
    assert!(b.set_standby(true));
    assert!(wait_until(T10, || b.status().standby));
    assert!(wait_until(T10, || b.probes_sent() >= 3));
    // Ham datagramların hepsi yoklamadır (STUN onayı yok); ikisi tam eşit.
    assert!(wait_until(T10, || b.raw_datagrams_sent() == b.probes_sent()));
    assert_eq!(a.raw_datagrams_sent(), 0);
    // A yoklamaları sessizce atar: durum değişmez, olay yok.
    assert_eq!(a.status().state, SessionState::Idle);
    assert!(a.try_event().is_none());

    // 1) Çal → kabul.
    assert!(a.command(SessionCommand::CallPairedPeer));
    wait_state(&b, SessionState::Ringing { incoming: true });
    wait_state(&a, SessionState::Ringing { incoming: false });
    let probes_at_ring = b.probes_sent();
    // Kabulden önce: iki tarafta da ses kapısı kapalı, pipeline yok (gizlilik kanaryası).
    for _ in 0..30 {
        for h in [&a, &b] {
            let st = h.status();
            assert!(!st.media_on && !st.pipeline_running, "kabulden önce ses");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(b.probes_sent(), probes_at_ring, "çalarken yoklama");
    assert!(b.command(SessionCommand::AcceptCall));
    wait_state(&b, SessionState::Connected);
    wait_state(&a, SessionState::Connected);
    assert!(wait_until(T10, || a.status().media_on && b.status().media_on));
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    drain(&a);
    drain(&b);
    // Boşa dönünce yoklama sürer.
    let p = b.probes_sent();
    assert!(wait_until(T10, || b.probes_sent() > p));

    // 2) Çal → ret: arayan ayrı nedeni görür.
    assert!(a.command(SessionCommand::CallPairedPeer));
    wait_state(&b, SessionState::Ringing { incoming: true });
    assert!(b.command(SessionCommand::RejectCall));
    let ended = wait_event(
        &a,
        |e| matches!(e, SessionEvent::Ended(m) if *m == text::PEER_REJECTED_CALL),
    );
    assert!(matches!(ended, SessionEvent::Ended(_)));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    assert!(!a.status().media_on && !b.status().media_on);
    drain(&b);

    // 3) Bilinmeyen anahtar B'nin hazır beklemesine bağlanamaz; B'de durum/olay yok.
    let kb = load_or_create_identity(sb.as_ref()).unwrap().public_key();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let stranger = {
        let _g = rt.enter();
        SvEndpoint::bind(
            lo(64),
            Identity::generate().unwrap(),
            EndpointOptions::default(),
        )
        .unwrap()
    };
    let b_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 84)), b_port);
    let r = rt.block_on(stranger.dial_pinned(b_addr, kb));
    assert!(r.is_err(), "bilinmeyen anahtar bağlandı");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(b.status().state, SessionState::Idle);
    assert!(b.try_event().is_none(), "bilinmeyen anahtar olay üretti");
    let stranger_port = stranger.local_addr().unwrap().port();
    drop(stranger);
    drop(rt);

    let ka = load_or_create_identity(sa.as_ref()).unwrap().public_key();
    a.shutdown();
    b.shutdown();
    let out = logs.text();
    assert!(
        out.contains("log-yakalama-kanaryasi"),
        "yakalama çalışmıyor"
    );
    for needle in [
        "127.0.0.64".to_string(),
        "127.0.0.84".to_string(),
        format!(":{a_port}"),
        format!(":{b_port}"),
        format!(":{stranger_port}"),
        hex(ka.as_bytes()),
        hex(kb.as_bytes()),
    ] {
        assert!(!out.contains(&needle), "logda: {needle}");
    }
}

/// İnceleme ORTA-1, gerçek QUIC: RING bildirmeyen (eski sürüm) eşleşmiş eş, açık odası olan
/// tarafı ararsa otomatik kabul yok. Aranan çalar; eski eş kendini `Bağlı` sayar ama aranan
/// kabul edene kadar aranan tarafta ses kapısı kapalıdır (gelen ses atılır, giden yok,
/// pipeline yok). Kabulle ses; ret eski eşte bildiği kapanışla biter.
#[test]
fn old_peer_call_into_open_room_rings_and_no_audio_before_accept() {
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = {
        let mut cfg = runtime_cfg(64);
        cfg.session.endpoint.capabilities = sv_core::net::control::Capabilities::RECEIVER_REPORT
            .union(sv_core::net::control::Capabilities::KEEP_LEG);
        let s: Arc<dyn SecretStore> = sa.clone();
        SessionHandle::start(cfg, s, None, None).unwrap()
    };
    let b = start(83, &sb);
    pair(&a, &b);

    // 1) Açık oda → eski eş arar → B çalar; kabulden önce B'de ses yok.
    assert!(b.command(SessionCommand::CreateRoom));
    wait_state(&b, SessionState::Listening);
    assert!(a.command(SessionCommand::CallPairedPeer));
    wait_state(&b, SessionState::Ringing { incoming: true });
    wait_state(&a, SessionState::Connected);
    for _ in 0..50 {
        let st = b.status();
        assert!(!st.media_on && !st.pipeline_running, "kabulden önce ses");
        assert_eq!(st.state, SessionState::Ringing { incoming: true });
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(b.command(SessionCommand::AcceptCall));
    wait_state(&b, SessionState::Connected);
    assert!(wait_until(T10, || b.status().media_on));
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    drain(&a);
    drain(&b);

    // 2) Ret: eski eş "kapattı" görür (yeni Bye kodunu tanımaz), B'de hiç ses açılmaz.
    assert!(b.command(SessionCommand::CreateRoom));
    wait_state(&b, SessionState::Listening);
    assert!(a.command(SessionCommand::CallPairedPeer));
    wait_state(&b, SessionState::Ringing { incoming: true });
    assert!(!b.status().media_on);
    assert!(b.command(SessionCommand::RejectCall));
    wait_event(
        &a,
        |e| matches!(e, SessionEvent::Ended(m) if *m == text::PEER_HUNG_UP),
    );
    wait_state(&a, SessionState::Idle);
    // T016-C (T016B-D3b): ret açık odayı kapatmaz; B `Dinliyor`a döner.
    wait_state(&b, SessionState::Listening);
    assert!(!b.status().media_on);
    a.shutdown();
    b.shutdown();
}
