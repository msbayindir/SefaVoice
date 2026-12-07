//! Oturum: gerçek QUIC (yalnız loopback; dış ağ yok, ses aygıtı yok).
//!
//! - MITM düzeneği: araya giren (davet metnini değiştirmiş) iki ayrı TLS oturumu kurar;
//!   iki gerçek ucun gördüğü SAS kelimeleri farklıdır.
//! - Uçtan uca `SessionHandle`: davet → çift SAS onayı → eşleşme; ret → iz yok; kullanılmış
//!   davet açık hata; "yeniden başlatma" (yeni tutamaç, aynı depo) sonrası davetsiz arama.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sv_core::engine::{SessionCommand, SessionState};
use sv_core::net::control::{Candidate, CandidateList};
use sv_core::redact::SecretString;
use sv_engine::session::{
    CandidateSource, RuntimeConfig, SessionConfig, SessionEvent, SessionHandle, sas_words_text,
    text,
};
use sv_net::identity::Identity;
use sv_net::invite::InviteCode;
use sv_net::transport::{EndpointOptions, SvEndpoint};
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::SecretStore;

const T10: Duration = Duration::from_secs(10);

fn lo(last: u8) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), 0)
}

fn ep_at(last: u8) -> SvEndpoint {
    SvEndpoint::bind(
        lo(last),
        Identity::generate().unwrap(),
        EndpointOptions::default(),
    )
    .unwrap()
}

fn cands(addr: SocketAddr) -> CandidateList {
    let mut l = CandidateList::new();
    l.push(Candidate::new(addr).unwrap()).unwrap();
    l
}

/// Alice davet açar; Mallory davet metnini ele geçirip Bob'a kendi davetini verir ve iki
/// ayrı bağlantı kurar (Alice↔Mallory, Mallory↔Bob). Her bağlantının iki ucu aynı SAS'ı
/// görür, ama Alice ile Bob'un gördüğü kelimeler farklıdır: sesli karşılaştırmada MITM
/// ortaya çıkar.
#[test]
fn mitm_yields_different_sas_on_the_two_real_ends() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let alice = ep_at(1);
        let mallory_as_joiner = ep_at(2);
        let mallory_as_host = ep_at(3);
        let bob = ep_at(4);

        let a_addr = alice.local_addr().unwrap();
        let (_ia, code_a) = alice
            .host_invite(cands(a_addr), Duration::from_secs(300))
            .unwrap();
        let code_a = InviteCode::decode(code_a.encode().expose()).unwrap();
        let m_addr = mallory_as_host.local_addr().unwrap();
        let (_im, code_m) = mallory_as_host
            .host_invite(cands(m_addr), Duration::from_secs(300))
            .unwrap();
        let code_m = InviteCode::decode(code_m.encode().expose()).unwrap();

        // Mallory → Alice (çalınan davetle).
        let (m1, a_acc) = tokio::join!(mallory_as_joiner.dial_invite(a_addr, &code_a), async {
            tokio::time::timeout(T10, alice.accept()).await
        });
        let m1 = m1.unwrap();
        let a_side = a_acc.unwrap().unwrap().transport;
        // Bob → Mallory (değiştirilmiş davetle).
        let (b_side, m_acc) = tokio::join!(bob.dial_invite(m_addr, &code_m), async {
            tokio::time::timeout(T10, mallory_as_host.accept()).await
        });
        let b_side = b_side.unwrap();
        let m2 = m_acc.unwrap().unwrap().transport;

        let sas_alice = a_side.sas().unwrap();
        let sas_bob = b_side.sas().unwrap();
        // Her bacağın iki ucu tutarlı (Mallory her iki tarafa da "doğru" görünür)...
        assert_eq!(m1.sas().unwrap(), sas_alice);
        assert_eq!(m2.sas().unwrap(), sas_bob);
        // ...ama gerçek uçlar farklı kelimeler görür.
        assert_ne!(sas_alice, sas_bob, "MITM altında SAS'lar ayrışmalı");
        assert_ne!(sas_words_text(&sas_alice), sas_words_text(&sas_bob));
    });
}

// ---------------------------------------------------------------------------
// Uçtan uca SessionHandle
// ---------------------------------------------------------------------------

fn runtime_cfg(last: u8) -> RuntimeConfig {
    RuntimeConfig {
        bind: lo(last),
        session: SessionConfig {
            allow_loopback_candidates: true,
            call_window: Duration::from_secs(20),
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

/// `pred` tutan olayı bekler; arada gelenleri `seen`'e ekler.
fn wait_event(
    h: &SessionHandle,
    seen: &mut Vec<SessionEvent>,
    mut pred: impl FnMut(&SessionEvent) -> bool,
) -> SessionEvent {
    let end = Instant::now() + T10;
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

fn wait_state(h: &SessionHandle, want: SessionState) {
    let end = Instant::now() + T10;
    while Instant::now() < end {
        if h.status().state == want {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("durum {want:?} olmadı; şu an {:?}", h.status().state);
}

fn pinned(store: &MemoryStore) -> Option<[u8; 32]> {
    store
        .load()
        .unwrap()
        .unwrap()
        .peer()
        .map(|p| *p.public_key.as_bytes())
}

/// Davet → iki tarafta SAS istemi (aynı kelimeler) → döndürür.
fn invite_to_prompts(
    a: &SessionHandle,
    b: &SessionHandle,
) -> ([String; 4], [String; 4], SecretString) {
    let mut seen = Vec::new();
    assert!(a.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(a, &mut seen, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    let code2 = SecretString::new(code.expose().to_owned());
    assert!(b.command(SessionCommand::JoinWithInvite(code)));
    let SessionEvent::SasPrompt { words: wb, .. } = wait_event(b, &mut seen, |e| {
        matches!(e, SessionEvent::SasPrompt { .. })
    }) else {
        unreachable!()
    };
    let SessionEvent::SasPrompt { words: wa, .. } = wait_event(a, &mut seen, |e| {
        matches!(e, SessionEvent::SasPrompt { .. })
    }) else {
        unreachable!()
    };
    (wa, wb, code2)
}

#[test]
fn end_to_end_pairing_used_invite_and_paired_call_after_restart() {
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(11, &sa);
    let b = start(12, &sb);
    let (wa, wb, used_code) = invite_to_prompts(&a, &b);
    assert_eq!(wa, wb, "iki taraf aynı kelimeleri görmeli");
    assert_eq!(a.status().state, SessionState::ConnectedProvisional);
    assert_eq!(b.status().state, SessionState::ConnectedProvisional);
    assert!(pinned(&sa).is_none() && pinned(&sb).is_none());

    // Yalnız A onaylar: hiçbir taraf sabitlemez.
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    let mut seen = Vec::new();
    wait_event(&b, &mut seen, |e| {
        matches!(e, SessionEvent::PeerConfirmedSas)
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(pinned(&sa).is_none() && pinned(&sb).is_none());
    assert_eq!(a.status().state, SessionState::ConnectedProvisional);

    // B de onaylar: iki taraf da sabitler ve Bağlı.
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::Paired));
    wait_event(&b, &mut seen, |e| matches!(e, SessionEvent::Paired));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(pinned(&sa).is_some() && pinned(&sb).is_some());
    assert!(a.status().media_on && b.status().media_on);

    // Kullanılmış davetle üçüncü kişi: açık hata, etkin görüşme etkilenmez.
    let sc = Arc::new(MemoryStore::new());
    let c = start(13, &sc);
    assert!(c.command(SessionCommand::JoinWithInvite(used_code)));
    let e = wait_event(&c, &mut seen, |e| matches!(e, SessionEvent::Error(_)));
    let SessionEvent::Error(msg) = e else {
        unreachable!()
    };
    // Host davet kullanılınca daveti iptal eder; katılımcı (yerel süre denetimi geçmişken)
    // TLS reddini görür: kullanılmış ya da iptal; başkası kullanmış olabilir uyarısı.
    assert_eq!(msg, text::INVITE_NOT_OPEN);
    assert_eq!(
        msg,
        "Bu davet zaten kullanılmış ya da iptal edilmiş. Siz kullanmadıysanız başkası \
         kullanmış olabilir; davet sahibine haber verin."
    );
    assert_eq!(a.status().state, SessionState::Connected);
    c.shutdown();

    // B kapatır: A'da görüşme biter.
    assert!(b.command(SessionCommand::HangUp));
    let e = wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::Ended(_)));
    assert!(
        matches!(e, SessionEvent::Ended(m) if m == text::PEER_HUNG_UP),
        "{e:?}"
    );
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);

    // "Yeniden başlatma": tutamaçlar kapanır, aynı depolarla yenileri açılır (yeni port).
    a.shutdown();
    b.shutdown();
    let a = start(11, &sa);
    let b = start(12, &sb);
    assert!(a.status().paired && b.status().paired);
    assert!(a.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connecting);
    let a_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 11)),
        a.status().local_port,
    );
    assert!(b.set_peer_address(a_addr));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    // Davetsiz bağlantıda SAS istemi yok.
    let mut late = Vec::new();
    while let Some(e) = a.try_event() {
        late.push(e);
    }
    assert!(
        !late
            .iter()
            .any(|e| matches!(e, SessionEvent::SasPrompt { .. }))
    );
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&b, SessionState::Idle);
    a.shutdown();
    b.shutdown();
}

#[test]
fn end_to_end_rejection_leaves_no_trace() {
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(21, &sa);
    let b = start(22, &sb);
    let before_a = sa.raw_blob().unwrap().to_vec();
    let before_b = sb.raw_blob().unwrap().to_vec();
    let _ = invite_to_prompts(&a, &b);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(false)));
    let mut seen = Vec::new();
    let e = wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::Ended(_)));
    assert!(
        matches!(e, SessionEvent::Ended(m) if m == text::PEER_REJECTED_SAS || m == text::PROVISIONAL_CLOSED),
        "{e:?}"
    );
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sa.raw_blob().unwrap().to_vec(), before_a);
    assert_eq!(sb.raw_blob().unwrap().to_vec(), before_b);
    a.shutdown();
    b.shutdown();
}

/// Sahte ses arka ucuyla: eşleşmeden sonra iki tarafta pipeline çalışır (gerçek QUIC
/// datagram yolu, `for_transport` kuyruk politikası); kapatınca durur.
#[test]
fn end_to_end_with_fake_audio_backend_starts_and_stops_pipeline() {
    use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
    use sv_engine::session::BackendFactory;
    fn fake() -> BackendFactory {
        Box::new(|| {
            let b = FakeBackend::new(FakeConfig {
                signal: FakeSignal::Sine {
                    freq_hz: 440.0,
                    amplitude: 0.2,
                },
                pacing: FakePacing::RealTime,
                ..FakeConfig::default()
            })
            .ok()?;
            Some(Box::new(b) as Box<dyn sv_engine::pipeline::DeviceBackend>)
        })
    }
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let mut ca = runtime_cfg(31);
    let mut cb = runtime_cfg(32);
    // Sahte arka uç: damgalar QPC değildir.
    ca.session.pipeline.capture_timebase = sv_engine::pipeline::CaptureTimebase::Unknown;
    cb.session.pipeline.capture_timebase = sv_engine::pipeline::CaptureTimebase::Unknown;
    ca.session.pipeline.mmcss = false;
    cb.session.pipeline.mmcss = false;
    let a = SessionHandle::start(ca, sa.clone(), Some(fake()), None).unwrap();
    let b = SessionHandle::start(cb, sb.clone(), Some(fake()), None).unwrap();
    let _ = invite_to_prompts(&a, &b);
    // Geçici bağlantıda ses akar (ARCHITECTURE §5).
    assert!(a.status().pipeline_running && b.status().pipeline_running);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    // Mute: istenen durum + pipeline onayı.
    assert!(a.command(SessionCommand::SetMuted(true)));
    let end = Instant::now() + T10;
    while Instant::now() < end && !(a.status().user_muted && a.status().confirmed) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(a.status().user_muted && a.status().confirmed);
    // Eş, susturmayı MediaState ile öğrenir.
    let end = Instant::now() + T10;
    while Instant::now() < end && !b.status().peer_muted {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(b.status().peer_muted);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&b, SessionState::Idle);
    wait_state(&a, SessionState::Idle);
    assert!(!a.status().pipeline_running && !b.status().pipeline_running);
    a.shutdown();
    b.shutdown();
}

/// İki tutamacı davetle eşleştirir (iki taraf onaylar), görüşmeyi kapatır.
fn pair_and_hang_up(a: &SessionHandle, b: &SessionHandle) {
    let _ = invite_to_prompts(a, b);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(a, SessionState::Connected);
    wait_state(b, SessionState::Connected);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(a, SessionState::Idle);
    wait_state(b, SessionState::Idle);
    while a.try_event().is_some() || b.try_event().is_some() {}
}

/// Görüşmeyi bitiren beklenmedik ileti yok.
fn assert_no_end(h: &SessionHandle, round: usize, what: &str) {
    while let Some(e) = h.try_event() {
        assert!(
            !matches!(e, SessionEvent::Ended(_) | SessionEvent::Error(_)),
            "tur {round} ({what}): {e:?}"
        );
    }
}

/// ORTA-1: eşleşmiş iki gerçek tutamaç (loopback QUIC) aynı anda `CallPairedPeer` yapar;
/// 20 turun hepsinde tek bacakta Bağlı'ya yakınsar ve kararlı kalır ("karşı taraf kapattı"
/// yok). Her 5 turda bir ağ değişimi olayıyla `YenidenBağlanıyor` yolu da sürülür.
#[test]
fn simultaneous_paired_calls_converge_over_real_quic() {
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(31, &sa);
    let b = start(32, &sb);
    pair_and_hang_up(&a, &b);
    let addr_of = |h: &SessionHandle, last: u8| {
        SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)),
            h.status().local_port,
        )
    };
    assert!(a.set_peer_address(addr_of(&b, 32)));
    assert!(b.set_peer_address(addr_of(&a, 31)));
    for round in 0..20usize {
        // Aynı an (iki komut arka arkaya) ya da birkaç ms arayla, sıra değişerek.
        let (x, y) = if round % 2 == 0 { (&a, &b) } else { (&b, &a) };
        assert!(x.command(SessionCommand::CallPairedPeer));
        if round % 3 == 1 {
            std::thread::sleep(Duration::from_millis((round as u64 * 7) % 40));
        }
        assert!(y.command(SessionCommand::CallPairedPeer));
        wait_state(&a, SessionState::Connected);
        wait_state(&b, SessionState::Connected);
        // Çapraz bacak tekilleştirmesi bitene kadar kararlı kalmalı.
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(a.status().state, SessionState::Connected, "tur {round}");
        assert_eq!(b.status().state, SessionState::Connected, "tur {round}");
        assert_no_end(&a, round, "arama");
        assert_no_end(&b, round, "arama");
        if round % 5 == 4 {
            // Yeniden bağlanma yolu: ağ değişimi → YenidenBağlanıyor → bağlantı sağ → Bağlı.
            a.engine_event(sv_core::engine::EngineEvent::NetworkChanged);
            b.engine_event(sv_core::engine::EngineEvent::NetworkChanged);
            wait_state(&a, SessionState::Reconnecting);
            wait_state(&a, SessionState::Connected);
            wait_state(&b, SessionState::Connected);
            assert_no_end(&a, round, "yeniden bağlanma");
            assert_no_end(&b, round, "yeniden bağlanma");
        }
        assert!(a.status().media_on && b.status().media_on, "tur {round}");
        assert!(y.command(SessionCommand::HangUp));
        wait_state(&a, SessionState::Idle);
        wait_state(&b, SessionState::Idle);
        while a.try_event().is_some() || b.try_event().is_some() {}
    }
    a.shutdown();
    b.shutdown();
}

/// REVIEW T006 DÜŞÜK-9: kontrol kanalları sınırlıdır. Kontrol thread'i takılıyken UI
/// komutları bloke olmadan **reddedilir**; UI olayları boşaltmazsa en yeni olaylar atılır
/// ve sayılır; dolu kuyrukta kapanış yine çalışır.
#[test]
fn bounded_control_queues_reject_without_blocking() {
    use std::sync::{Condvar, Mutex};
    use sv_engine::session::{CONTROL_QUEUE, EVENT_QUEUE};

    // Bildirici kapı kapalıyken kontrol thread'ini durdurur (takılmış thread benzetimi).
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let g = gate.clone();
    let notify: sv_engine::session::Notifier = Arc::new(move || {
        let (m, c) = &*g;
        let mut open = m.lock().unwrap();
        while !*open {
            open = c.wait(open).unwrap();
        }
    });
    let st: Arc<dyn SecretStore> = Arc::new(MemoryStore::new());
    let h = SessionHandle::start(runtime_cfg(41), st, None, Some(notify)).unwrap();
    // Eşleşme yok: her arama komutu bir hata olayı üretir → bildirici çağrılır → takılır.
    assert!(h.command(SessionCommand::CallPairedPeer));
    std::thread::sleep(Duration::from_millis(200));
    let t0 = Instant::now();
    let accepted = (0..CONTROL_QUEUE * 2)
        .filter(|_| h.command(SessionCommand::CallPairedPeer))
        .count();
    let took = t0.elapsed();
    assert!(
        took < Duration::from_millis(500),
        "dolu kuyrukta komut bloke etti: {took:?}"
    );
    assert!(
        accepted <= CONTROL_QUEUE,
        "kapasiteden fazla kabul: {accepted}"
    );
    assert!(accepted < CONTROL_QUEUE * 2, "hiç reddedilmedi");

    // Kapı açılır: kuyruk boşalır. UI olayları hiç okumazken olay kuyruğu taşar.
    {
        let (m, c) = &*gate;
        *m.lock().unwrap() = true;
        c.notify_all();
    }
    let mut sent = 0usize;
    let end = Instant::now() + T10;
    while sent < EVENT_QUEUE * 2 && Instant::now() < end {
        if h.command(SessionCommand::CallPairedPeer) {
            sent += 1;
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(sent, EVENT_QUEUE * 2);
    let end = Instant::now() + T10;
    while h.dropped_events() == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.dropped_events() > 0, "taşma sayılmadı");
    // Kalan komutlar işlenene kadar bekle (atılan sayısı durulur); sonra boşalt.
    let mut last = h.dropped_events();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = h.dropped_events();
        if now == last {
            break;
        }
        last = now;
    }
    let mut got = 0usize;
    while h.try_event().is_some() {
        got += 1;
    }
    assert!(got <= EVENT_QUEUE, "olay kuyruğu sınırı aşıldı: {got}");

    // Kuyruk doluyken de kapanış çalışır (durdurma bayrağı).
    for _ in 0..CONTROL_QUEUE * 2 {
        let _ = h.command(SessionCommand::CallPairedPeer);
    }
    let t0 = Instant::now();
    h.shutdown();
    assert!(t0.elapsed() < Duration::from_secs(5));
}

/// Log yakalayıcı (testin global aboneliği için).
#[derive(Clone, Default)]
struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// T007 hazırlığı: elle eklenen internet adresi davette **ilk** adaydır, LAN adresi sonra
/// gelir. İlk aday ulaşılamaz (kapalı port) iken katılan taraf ikinci adayla makul sürede
/// bağlanır. Elle girilen adres hiçbir log düzeyinde (ürün süzgeci, TRACE) yazılmaz.
#[test]
fn extra_internet_candidate_is_first_and_unreachable_first_candidate_falls_back() {
    use sv_core::redact::PeerAddr;
    use tracing_subscriber::layer::SubscriberExt as _;

    // Ürün süzgeci, kendi hedeflerimiz TRACE: bu ikili süreçteki tüm loglar yakalanır.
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

    // Ulaşılamayan ilk aday: bağlanıp bırakılan (kapalı) UDP portu, ayrı bir geri döngü IP'si.
    let closed = {
        let s = std::net::UdpSocket::bind("127.0.0.53:0").unwrap();
        s.local_addr().unwrap()
    };
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(51, &sa);
    let b = start(52, &sb);
    assert!(a.set_invite_extra_candidates_unchecked(vec![PeerAddr::new(closed)]));
    let mut seen = Vec::new();
    assert!(a.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    let inv = InviteCode::decode(code.expose()).unwrap();
    let cands: Vec<SocketAddr> = inv
        .candidates()
        .as_slice()
        .iter()
        .map(Candidate::socket_addr)
        .collect();
    let lan = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 51)),
        a.status().local_port,
    );
    assert_eq!(cands, vec![closed, lan], "elle aday ilk, LAN sonra");

    let t0 = Instant::now();
    assert!(b.command(SessionCommand::JoinWithInvite(code)));
    let end = Instant::now() + Duration::from_secs(25);
    while b.status().state != SessionState::ConnectedProvisional && Instant::now() < end {
        if let Some(e) = b.try_event() {
            assert!(
                !matches!(e, SessionEvent::Error(_)),
                "katılma hatası: {e:?}"
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let took = t0.elapsed();
    assert_eq!(
        b.status().state,
        SessionState::ConnectedProvisional,
        "ikinci adayla bağlanmadı ({took:?})"
    );
    println!("ölçüm: ilk aday kapalı portken katılma süresi {took:?} (loopback, Linux)");
    assert!(
        took < sv_engine::session::INVITE_DIAL_BUDGET,
        "toplam süre sınırı aşıldı: {took:?}"
    );
    wait_state(&a, SessionState::ConnectedProvisional);
    assert!(b.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    a.shutdown();
    b.shutdown();

    let out = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(
        out.contains("log-yakalama-kanaryasi"),
        "yakalama çalışmıyor"
    );
    let ip = closed.ip().to_string();
    let port = closed.port().to_string();
    assert!(!out.contains(&ip), "elle girilen adres logda");
    assert!(
        !out.contains(&format!(":{port}")),
        "elle girilen port logda"
    );
}
