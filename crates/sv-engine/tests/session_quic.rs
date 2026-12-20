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
    start_at(last, 0, store)
}

/// Sabit portla başlatır (uygulama da sabit port kullanır; yeniden başlatmada aynı port).
fn start_at(last: u8, port: u16, store: &Arc<MemoryStore>) -> SessionHandle {
    let s: Arc<dyn SecretStore> = store.clone();
    let mut cfg = runtime_cfg(last);
    cfg.bind.set_port(port);
    SessionHandle::start(cfg, s, None, None).unwrap()
}

/// Depodaki eş adresleri (yalnız testte açılır).
fn stored_addrs(store: &MemoryStore) -> Vec<SocketAddr> {
    store
        .load()
        .unwrap()
        .unwrap()
        .peer_addrs()
        .map(|a| a.expose())
        .collect()
}

fn loopback(last: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, last)), port)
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
    let logs = global_logs();
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(11, &sa);
    let b = start(12, &sb);
    let (pa, pb) = (a.status().local_port, b.status().local_port);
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
    // Geçici eşin adresi yazılmaz.
    assert!(!a.status().has_stored_peer_address && !b.status().has_stored_peer_address);

    // B de onaylar: iki taraf da sabitler ve Bağlı.
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::Paired));
    wait_event(&b, &mut seen, |e| matches!(e, SessionEvent::Paired));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(pinned(&sa).is_some() && pinned(&sb).is_some());
    assert!(a.status().media_on && b.status().media_on);
    // Eşleşmeyle birlikte eşin bağlanılan adresi (tek uç noktası: dinleme portu) saklanır;
    // katılımcının davet adayı aynı adres olduğundan bir kez.
    assert_eq!(stored_addrs(&sa), vec![loopback(12, pb)]);
    assert_eq!(stored_addrs(&sb), vec![loopback(11, pa)]);
    assert!(a.status().has_stored_peer_address && b.status().has_stored_peer_address);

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
        "Bu davet zaten kullanılmış ya da iptal edilmiş. Sen kullanmadıysan başkası \
         kullanmış olabilir; davet sahibine haber ver."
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

    // "Yeniden başlatma": tutamaçlar kapanır, aynı depolarla ve aynı (uygulamadaki gibi
    // sabit) portlarla yenileri açılır. Hiçbir tarafa adres verilmez: depodaki adres kullanılır.
    a.shutdown();
    b.shutdown();
    let blob_a = sa.raw_blob().unwrap().to_vec();
    let blob_b = sb.raw_blob().unwrap().to_vec();
    let a = start_at(11, pa, &sa);
    let b = start_at(12, pb, &sb);
    for h in [&a, &b] {
        let st = h.status();
        assert!(st.paired && st.has_stored_peer_address && st.knows_peer_address);
    }
    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    // Adres değişmedi: depo yeniden yazılmadı.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(sa.raw_blob().unwrap().to_vec(), blob_a, "gereksiz yazım");
    assert_eq!(sb.raw_blob().unwrap().to_vec(), blob_b, "gereksiz yazım");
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

    // "Eşi unut": sabitleme ve kayıtlı adres birlikte silinir.
    assert!(b.command(SessionCommand::ForgetPeer));
    let end = Instant::now() + T10;
    while b.status().paired && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!b.status().paired && !b.status().has_stored_peer_address);
    assert!(pinned(&sb).is_none());
    assert!(stored_addrs(&sb).is_empty());
    a.shutdown();
    b.shutdown();

    // Saklanan adresler hiçbir log düzeyinde yazılmaz (ürün süzgeci, TRACE).
    let out = logs.text();
    assert!(
        out.contains("log-yakalama-kanaryasi"),
        "yakalama çalışmıyor"
    );
    for (last, port) in [(11, pa), (12, pb)] {
        let ip = loopback(last, port).ip().to_string();
        assert!(!out.contains(&ip), "eş adresi logda");
        assert!(!out.contains(&format!(":{port}")), "eş portu logda");
    }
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
    // Geçici bağlantıda pipeline çalışır (gelen ses çalınır), ama mikrofon kapısı kapalıdır
    // (T022: pencere düğmesi basılı değil; kullanıcının susturma ayarı değişmez).
    assert!(a.status().pipeline_running && b.status().pipeline_running);
    assert!(!a.status().provisional_talk && !b.status().provisional_talk);
    assert!(!a.status().user_muted && !b.status().user_muted);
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

/// T008: `start_with_chains` ile verilen DSP zinciri kurucuları görüşme başlayınca gerçekten
/// pipeline'a girer (sayaç aşaması TX/RX bloklarını sayar); `Hafif` (sonora) zinciri ve
/// gelen zincir sahte cihazla akar.
#[test]
fn end_to_end_chain_factories_install_dsp_chain() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
    use sv_core::audio::AudioFrame;
    use sv_core::pipeline::{NsMode, RxContext, RxStage, StageStatus, TxChain, TxContext, TxStage};
    use sv_dsp::chain::{DspConfig, DspControl, build_rx_chain, populate_tx_chain};
    use sv_engine::session::{BackendFactory, ChainFactories, ChainFactoryMaker};

    struct Count(Arc<AtomicU64>);
    impl TxStage for Count {
        fn name(&self) -> &'static str {
            "count"
        }
        fn process(&mut self, _b: &mut AudioFrame, _c: &TxContext) -> StageStatus {
            self.0.fetch_add(1, Ordering::Relaxed);
            StageStatus::Processed
        }
    }
    impl RxStage for Count {
        fn name(&self) -> &'static str {
            "count"
        }
        fn process(&mut self, _b: &mut AudioFrame, _c: &RxContext) -> StageStatus {
            self.0.fetch_add(1, Ordering::Relaxed);
            StageStatus::Processed
        }
    }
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
    let tx_blocks = Arc::new(AtomicU64::new(0));
    let rx_blocks = Arc::new(AtomicU64::new(0));
    let built = Arc::new(AtomicU64::new(0));
    let control = DspControl::new(NsMode::Light);
    let maker: ChainFactoryMaker = {
        let (tx_blocks, rx_blocks, built) = (tx_blocks.clone(), rx_blocks.clone(), built.clone());
        Arc::new(move || {
            let (txc, rxc, b, ctl) = (
                tx_blocks.clone(),
                rx_blocks.clone(),
                built.clone(),
                control.clone(),
            );
            ChainFactories {
                tx: Some(Box::new(move |_ctx| {
                    let mut chain = Box::new(TxChain::new());
                    populate_tx_chain(&mut chain, &DspConfig::default(), &ctl).ok()?;
                    chain.post_ns.push(Box::new(Count(txc.clone()))).ok()?;
                    b.fetch_add(1, Ordering::Relaxed);
                    Some(chain)
                })),
                rx: Some(Box::new(move |_after_restart| {
                    let mut chain = build_rx_chain();
                    chain.stages.push(Box::new(Count(rxc.clone()))).ok()?;
                    Some(chain)
                })),
                jitter: None,
                adapt: None,
            }
        })
    };
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let mut ca = runtime_cfg(33);
    let mut cb = runtime_cfg(34);
    ca.session.pipeline.capture_timebase = sv_engine::pipeline::CaptureTimebase::Unknown;
    cb.session.pipeline.capture_timebase = sv_engine::pipeline::CaptureTimebase::Unknown;
    ca.session.pipeline.mmcss = false;
    cb.session.pipeline.mmcss = false;
    let a =
        SessionHandle::start_with_chains(ca, sa.clone(), Some(fake()), None, Some(maker)).unwrap();
    let b = SessionHandle::start(cb, sb.clone(), Some(fake()), None).unwrap();
    let _ = invite_to_prompts(&a, &b);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    let end = Instant::now() + T10;
    while Instant::now() < end
        && (tx_blocks.load(Ordering::Relaxed) < 50 || rx_blocks.load(Ordering::Relaxed) < 50)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(built.load(Ordering::Relaxed) >= 1);
    assert!(
        tx_blocks.load(Ordering::Relaxed) >= 50,
        "TX zinciri çalışmadı: {}",
        tx_blocks.load(Ordering::Relaxed)
    );
    assert!(
        rx_blocks.load(Ordering::Relaxed) >= 50,
        "RX zinciri çalışmadı: {}",
        rx_blocks.load(Ordering::Relaxed)
    );
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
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
    wait_ended(a, text::HUNG_UP);
    wait_ended(b, text::PEER_HUNG_UP);
    while a.try_event().is_some() || b.try_event().is_some() {}
}

/// T015-O7: oturum thread'i durumu olaylardan önce yayımlar; iki taraf `Idle` okunduğunda
/// kapatmanın kendi `Ended` olayı henüz kuyrukta olmayabilir. Boşaltmadan önce o olay
/// beklenir, yoksa bir sonraki turun "bitiren ileti yok" denetimine sızar. Aradaki diğer
/// olaylar (boşaltılacaklardı) atılır. Süre dolarsa açıkça başarısız olur.
fn wait_ended(h: &SessionHandle, want: &'static str) {
    let end = Instant::now() + T10;
    while Instant::now() < end {
        while let Some(e) = h.try_event() {
            if matches!(e, SessionEvent::Ended(m) if m == want) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("kapatma olayı gelmedi: Ended({want:?})");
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

/// T015 tanılama (yalnız başarısızlıkta yazdırılır): eşzamanlı arama testinin bir turundaki
/// iki tarafın olay/durum izi, tur başından geçen ms ile. Sınırlı halka (`TRACE_CAP` satır;
/// taşarsa en eski satır düşer ve sayılır). Yalnız durum, mod, medya bayrakları, KeepLeg
/// sayaçları, verilen komutlar ve oturum olaylarının `Debug`'ı yazılır (davet/SAS `Debug`'da
/// redakte; adres, port, anahtar ve cihaz adı yok). Olaylar beklemeler sırasında çekilir ve
/// `assert_no_end` için aynı sırayla saklanır: denetlenen olay kümesi değişmez.
const TRACE_CAP: usize = 400;

struct RoundTrace<'h> {
    sides: [(&'static str, &'h SessionHandle); 2],
    t0: Instant,
    round: usize,
    lines: std::collections::VecDeque<String>,
    dropped: usize,
    last: [Option<String>; 2],
    pending: [std::collections::VecDeque<SessionEvent>; 2],
}

impl<'h> RoundTrace<'h> {
    fn new(a: &'h SessionHandle, b: &'h SessionHandle) -> Self {
        Self {
            sides: [("A", a), ("B", b)],
            t0: Instant::now(),
            round: 0,
            lines: std::collections::VecDeque::with_capacity(TRACE_CAP),
            dropped: 0,
            last: [None, None],
            pending: [
                std::collections::VecDeque::new(),
                std::collections::VecDeque::new(),
            ],
        }
    }

    /// Yeni tur: iz yalnız bu turu taşır.
    fn begin(&mut self, round: usize) {
        self.round = round;
        self.t0 = Instant::now();
        self.lines.clear();
        self.dropped = 0;
        self.last = [None, None];
        self.sample();
    }

    fn push(&mut self, side: &str, what: String) {
        if self.lines.len() == TRACE_CAP {
            self.lines.pop_front();
            self.dropped += 1;
        }
        let ms = self.t0.elapsed().as_millis();
        self.lines.push_back(format!("{ms:>6} ms {side} {what}"));
    }

    fn note(&mut self, side: usize, what: &str) {
        let label = self.sides[side].0;
        self.push(label, what.to_owned());
    }

    fn side_of(&self, h: &SessionHandle) -> usize {
        usize::from(!std::ptr::eq(self.sides[0].1, h))
    }

    /// Durum değişikliklerini ve yeni olayları kaydeder (olaylar `pending`'e de gider).
    fn sample(&mut self) {
        for i in 0..2 {
            let (label, h) = self.sides[i];
            let st = h.status();
            let (sent, recv) = h.keep_leg_counts();
            let view = format!(
                "durum={:?} mod={:?} medya={} pipeline={} onay={} keep_leg(gönd={sent} al={recv})",
                st.state, st.mode, st.media_on, st.pipeline_running, st.confirmed
            );
            if self.last[i].as_deref() != Some(view.as_str()) {
                self.last[i] = Some(view.clone());
                self.push(label, view);
            }
            while let Some(e) = h.try_event() {
                self.push(label, format!("olay {e:?}"));
                self.pending[i].push_back(e);
            }
        }
    }

    fn dump(&self) -> String {
        let mut out = format!(
            "\n--- tur {} izi (iki taraf, tur başından ms; düşen eski satır: {}) ---\n",
            self.round, self.dropped
        );
        for l in &self.lines {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str("--- iz sonu ---");
        out
    }

    /// `wait_state` ile aynı süre ve yoklama aralığı; başarısızlıkta iz eklenir.
    fn wait_state(&mut self, h: &SessionHandle, want: SessionState) {
        let end = Instant::now() + T10;
        while Instant::now() < end {
            self.sample();
            if h.status().state == want {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "durum {want:?} olmadı; şu an {:?}{}",
            h.status().state,
            self.dump()
        );
    }

    /// `thread::sleep(d)` yerine: aynı süre, arada iz örneklenir.
    fn sleep(&mut self, d: Duration) {
        let end = Instant::now() + d;
        loop {
            self.sample();
            let now = Instant::now();
            if now >= end {
                return;
            }
            std::thread::sleep((end - now).min(Duration::from_millis(5)));
        }
    }

    /// `assert_no_end` ile aynı denetim (aynı ileti başı), başarısızlıkta iz eklenir.
    fn assert_no_end(&mut self, h: &SessionHandle, round: usize, what: &str) {
        self.sample();
        let i = self.side_of(h);
        while let Some(e) = self.pending[i].pop_front() {
            assert!(
                !matches!(e, SessionEvent::Ended(_) | SessionEvent::Error(_)),
                "tur {round} ({what}): {e:?}{}",
                self.dump()
            );
        }
    }

    /// [`wait_ended`] ile aynı (T015-O7; aynı süre), beklemede çekilmiş olaylar da aranır;
    /// süre dolarsa iz eklenir.
    fn wait_ended(&mut self, h: &SessionHandle, want: &'static str) {
        let i = self.side_of(h);
        let end = Instant::now() + T10;
        while Instant::now() < end {
            self.sample();
            while let Some(e) = self.pending[i].pop_front() {
                if matches!(e, SessionEvent::Ended(m) if m == want) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("kapatma olayı gelmedi: Ended({want:?}){}", self.dump());
    }

    /// Turun sonundaki "olayları boşalt" adımı.
    fn drain(&mut self) {
        self.sample();
        for p in &mut self.pending {
            p.clear();
        }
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
    let keep_leg_totals = || {
        let (sa_, ra_) = a.keep_leg_counts();
        let (sb_, rb_) = b.keep_leg_counts();
        (sa_ + sb_, ra_ + rb_)
    };
    let mut tr = RoundTrace::new(&a, &b);
    for round in 0..20usize {
        tr.begin(round);
        // Aynı an (iki komut arka arkaya) ya da birkaç ms arayla, sıra değişerek.
        let (x, y) = if round % 2 == 0 { (&a, &b) } else { (&b, &a) };
        let (xi, yi) = (tr.side_of(x), tr.side_of(y));
        let (sent0, recv0) = keep_leg_totals();
        assert!(x.command(SessionCommand::CallPairedPeer));
        tr.note(xi, "komut CallPairedPeer");
        if round % 3 == 1 {
            std::thread::sleep(Duration::from_millis((round as u64 * 7) % 40));
        }
        assert!(y.command(SessionCommand::CallPairedPeer));
        tr.note(yi, "komut CallPairedPeer");
        tr.wait_state(&a, SessionState::Connected);
        tr.wait_state(&b, SessionState::Connected);
        // Çapraz bacak tekilleştirmesi bitene kadar kararlı kalmalı.
        tr.sleep(Duration::from_millis(1200));
        // T010-B DÜŞÜK-3: yakınsama `KeepLeg` yolundan geçti (karar veren gönderdi, takipçi
        // aldı).
        let (sent1, recv1) = keep_leg_totals();
        assert!(
            sent1 > sent0 && recv1 > recv0,
            "tur {round}: KeepLeg yolu kullanılmadı ({sent0}→{sent1}, {recv0}→{recv1}){}",
            tr.dump()
        );
        assert_eq!(
            a.status().state,
            SessionState::Connected,
            "tur {round}{}",
            tr.dump()
        );
        assert_eq!(
            b.status().state,
            SessionState::Connected,
            "tur {round}{}",
            tr.dump()
        );
        tr.assert_no_end(&a, round, "arama");
        tr.assert_no_end(&b, round, "arama");
        if round % 5 == 4 {
            // Yeniden bağlanma yolu: ağ değişimi → YenidenBağlanıyor → bağlantı sağ → Bağlı.
            a.engine_event(sv_core::engine::EngineEvent::NetworkChanged);
            tr.note(0, "motor olayı NetworkChanged");
            b.engine_event(sv_core::engine::EngineEvent::NetworkChanged);
            tr.note(1, "motor olayı NetworkChanged");
            tr.wait_state(&a, SessionState::Reconnecting);
            tr.wait_state(&a, SessionState::Connected);
            tr.wait_state(&b, SessionState::Connected);
            tr.assert_no_end(&a, round, "yeniden bağlanma");
            tr.assert_no_end(&b, round, "yeniden bağlanma");
        }
        assert!(
            a.status().media_on && b.status().media_on,
            "tur {round}{}",
            tr.dump()
        );
        assert!(y.command(SessionCommand::HangUp));
        tr.note(yi, "komut HangUp");
        tr.wait_state(&a, SessionState::Idle);
        tr.wait_state(&b, SessionState::Idle);
        tr.wait_ended(y, text::HUNG_UP);
        tr.wait_ended(x, text::PEER_HUNG_UP);
        tr.drain();
    }
    a.shutdown();
    b.shutdown();
}

/// Kimliği önceden üretilmiş depo çifti: `new_smaller` ise A'nın (yeni sürüm) anahtarı
/// B'ninkinden küçük (A karar veren), değilse büyük.
fn stores_with_key_order(new_smaller: bool) -> (Arc<MemoryStore>, Arc<MemoryStore>) {
    use sv_engine::session::load_or_create_identity;
    loop {
        let sa = Arc::new(MemoryStore::new());
        let sb = Arc::new(MemoryStore::new());
        let ka = load_or_create_identity(sa.as_ref()).unwrap().public_key();
        let kb = load_or_create_identity(sb.as_ref()).unwrap().public_key();
        let a_smaller = ka.cmp_lexicographic(&kb) == core::cmp::Ordering::Less;
        if a_smaller == new_smaller {
            return (sa, sb);
        }
    }
}

/// T010 inceleme ORTA-1 (karışık sürüm): B, v1.0 eşini benzetir — `Hello`'da `KeepLeg`
/// yeteneğini bildirmez ve T006 varsayılan bekleme süresini (`dial_grace` 3 s) kullanır. Yeni
/// sürüm A bunu görünce bacak kimliğini kullanmaz; iki uç da T006 tek bacak kuralını uygular
/// ("KeepLeg bekle → zaman aşımı → kapat → yeniden ara" döngüsü yok). Davetle eşleşme ve 8 tur
/// eşzamanlı eşleşmiş arama: her turda iki taraf `Bağlı`'ya yakınsar ve `KeepLeg` penceresinden
/// (3 s) uzun kararlı kalır; bitiren/hata iletisi yok; **hiçbir uç `KeepLeg` göndermez ya da
/// almaz** (eski kural yolu). Anahtar sırasının iki hali ayrı testlerdir (DÜŞÜK-A): yeni taraf
/// karar veren (küçük anahtar) ya da takipçi (büyük anahtar). Not: B yeni kodun eski kural
/// yolunu çalıştırır (T006 `pinned_up`/`invited_up` ile aynı); gerçek v1.0 ikilisiyle koşu elle.
fn mixed_version_rounds(new_smaller: bool) {
    let (sa, sb) = stores_with_key_order(new_smaller);
    let a = start(61, &sa);
    let b = {
        let s: Arc<dyn SecretStore> = sb.clone();
        let mut cfg = runtime_cfg(62);
        cfg.session.endpoint.capabilities = sv_core::net::control::Capabilities::RECEIVER_REPORT;
        cfg.session.dial_grace = Duration::from_secs(3);
        SessionHandle::start(cfg, s, None, None).unwrap()
    };
    pair_and_hang_up(&a, &b);
    assert!(a.set_peer_address(loopback(62, b.status().local_port)));
    assert!(b.set_peer_address(loopback(61, a.status().local_port)));
    let mut took_ms = Vec::new();
    for round in 0..8usize {
        let (x, y) = if round % 2 == 0 { (&a, &b) } else { (&b, &a) };
        let t0 = Instant::now();
        assert!(x.command(SessionCommand::CallPairedPeer));
        if round % 3 == 1 {
            std::thread::sleep(Duration::from_millis((round as u64 * 11) % 50));
        }
        assert!(y.command(SessionCommand::CallPairedPeer));
        assert!(
            wait_state_for(&a, SessionState::Connected, Duration::from_secs(15))
                && wait_state_for(&b, SessionState::Connected, Duration::from_secs(15)),
            "tur {round}: yakınsamadı ({:?}/{:?})",
            a.status().state,
            b.status().state
        );
        took_ms.push(t0.elapsed().as_millis());
        std::thread::sleep(Duration::from_millis(3500));
        assert_eq!(a.status().state, SessionState::Connected, "tur {round}");
        assert_eq!(b.status().state, SessionState::Connected, "tur {round}");
        assert!(a.status().media_on && b.status().media_on, "tur {round}");
        assert_no_end(&a, round, "karışık sürüm arama");
        assert_no_end(&b, round, "karışık sürüm arama");
        assert_eq!(
            a.keep_leg_counts(),
            (0, 0),
            "tur {round}: yeni uç KeepLeg yolunda"
        );
        assert_eq!(
            b.keep_leg_counts(),
            (0, 0),
            "tur {round}: eski uç KeepLeg yolunda"
        );
        assert!(y.command(SessionCommand::HangUp));
        wait_state(&a, SessionState::Idle);
        wait_state(&b, SessionState::Idle);
        wait_ended(y, text::HUNG_UP);
        wait_ended(x, text::PEER_HUNG_UP);
        while a.try_event().is_some() || b.try_event().is_some() {}
    }
    println!(
        "ölçüm: karışık sürüm (yeni taraf {}) eşzamanlı arama yakınsama süreleri (ms, loopback): {took_ms:?}",
        if new_smaller {
            "küçük anahtarlı"
        } else {
            "büyük anahtarlı"
        }
    );
    a.shutdown();
    b.shutdown();
}

#[test]
fn mixed_version_peer_falls_back_to_single_leg_rule_new_side_smaller_key() {
    mixed_version_rounds(true);
}

#[test]
fn mixed_version_peer_falls_back_to_single_leg_rule_new_side_larger_key() {
    mixed_version_rounds(false);
}

/// T010-B DÜŞÜK-E (gerçek QUIC): kayıtlı ilk adreste **başka anahtarlı** dinleyen bir uç var,
/// ikinci adreste gerçek eş. Sabitlenmiş arama ilk adresi yanlış anahtar diye eler (sürücü
/// `AddrMismatch` bildirir), ikinci adresle bağlanır. Elenen adres kayıttan silinmez, sona
/// düşer (DÜŞÜK-D). Yalnız geri döngü.
#[test]
fn pinned_dial_skips_wrong_key_address_and_connects_to_real_peer() {
    use sv_core::redact::PeerAddr;
    use sv_engine::session::load_or_create_identity;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(71, &sa);
    let b = start(72, &sb);
    pair_and_hang_up(&a, &b);
    let ka = load_or_create_identity(sa.as_ref()).unwrap().public_key();
    a.shutdown();
    // Yanlış anahtarlı ama dürüst uç (A'yı sabitlemiş, dinliyor).
    let impostor = {
        let _g = rt.enter();
        ep_at(73)
    };
    impostor.set_pinned_peer(Some(ka));
    impostor.set_listening(true);
    let wrong = impostor.local_addr().unwrap();
    let b_addr = loopback(72, b.status().local_port);
    {
        let mut rec = sa.load().unwrap().unwrap();
        assert!(
            rec.set_peer_addrs(&[PeerAddr::new(wrong), PeerAddr::new(b_addr)])
                .unwrap()
        );
        sa.save(&rec).unwrap();
    }
    let a = start(71, &sa);
    // B oda açar: dinler (kendisi aramaz). T016-B: eşleşmiş eşin araması çalar; otomatik
    // kabul yoktur, B elle kabul eder.
    assert!(b.command(SessionCommand::CreateRoom));
    wait_state(&b, SessionState::Listening);
    assert!(a.command(SessionCommand::CallPairedPeer));
    wait_state(&b, SessionState::Ringing { incoming: true });
    assert!(b.command(SessionCommand::AcceptCall));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(
        a.addr_mismatch_count() >= 1,
        "sürücü AddrMismatch bildirmedi"
    );
    assert_eq!(
        impostor
            .accept_stats()
            .delivered
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    // Elenen adres kayıtta korunur, sona düşer.
    assert_eq!(stored_addrs(&sa), vec![b_addr, wrong]);
    // Sahte uca gelen el sıkışmaları (kabul/ret/yok sayma toplamı): ilk arama ona ulaştı.
    let impostor_handshakes = || {
        let st = impostor.raw_endpoint().stats();
        st.accepted_handshakes + st.refused_handshakes + st.ignored_handshakes
    };
    let first = impostor_handshakes();
    assert!(first >= 1, "ilk arama sahte uca ulaşmadı");
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    // T010-B DÜŞÜK-3: aynı süreçte ikinci arama elenen adresi atlar (sahte uca yeni el
    // sıkışma gelmez, yeni uyuşmazlık bildirimi yok). B önce dinlemiyor: eşin adresi ilk
    // turda yanıt vermez, kademeli arama sıradaki adrese geçerdi — elenen adres listede
    // olsaydı bu sürede aranırdı. Sonra B oda açar ve arama eşe bağlanır.
    let mismatches = a.addr_mismatch_count();
    assert!(a.command(SessionCommand::CallPairedPeer));
    std::thread::sleep(Duration::from_millis(2000));
    assert_eq!(impostor_handshakes(), first, "elenen adres yeniden arandı");
    assert!(b.command(SessionCommand::CreateRoom));
    assert!(wait_state_for(
        &b,
        SessionState::Ringing { incoming: true },
        Duration::from_secs(20)
    ));
    assert!(b.command(SessionCommand::AcceptCall));
    assert!(wait_state_for(
        &a,
        SessionState::Connected,
        Duration::from_secs(20)
    ));
    wait_state(&b, SessionState::Connected);
    assert_eq!(impostor_handshakes(), first, "elenen adres yeniden arandı");
    assert_eq!(a.addr_mismatch_count(), mismatches);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    a.shutdown();
    b.shutdown();
    drop(impostor);
    drop(rt);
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

/// Log yakalayıcı (bu ikilideki tek global abonelik için).
#[derive(Clone, Default)]
struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl LogBuf {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Süreç genelindeki log yakalayıcı: ilk çağrıda global abone kurulur (ürün süzgeci, kendi
/// hedeflerimiz TRACE). Bu ikilideki tüm testlerin logları aynı tampona düşer; kontroller
/// "hiçbir adres yazılmaz" olduğundan bu yalnız kapsamı genişletir.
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
///
/// `set_invite_extra_candidates_unchecked` yalnız `debug_assertions` ya da `test-util` ile
/// derlenir; test aynı koşulla kapılanır ki `cargo test --release` derlensin (T007H-B-D1).
#[cfg(any(debug_assertions, feature = "test-util"))]
#[test]
fn extra_internet_candidate_is_first_and_unreachable_first_candidate_falls_back() {
    use sv_core::redact::PeerAddr;

    // Ürün süzgeci, kendi hedeflerimiz TRACE: bu ikili süreçteki tüm loglar yakalanır.
    let logs = global_logs();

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

    let out = logs.text();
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

/// Davetle katılmada bir arama turu [`INVITE_DIAL_BUDGET`] ile sınırlıdır ve adaylar
/// **kademeli paralel** denenir (ORTA-2/D4, [`DIAL_STAGGER`] arayla): davette 6 yanıtsız aday
/// var (açık ama hiç yanıt vermeyen UDP soketleri; ICMP hatası da yok, her aday sv-net bağlantı
/// süresinin (5 s) sonuna kadar bekletir). Sırayla deneme ~30 s (bütçeyle 20 s) sürerdi;
/// kademeli paralel tur ≈ 5 × 0,3 s + 5 s ≈ 6,5 s'de biter ve **altı adayın hepsi** gerçekten
/// denenir (her sokete paket gelir). Katılımcı tur bitince `Boşta`'ya dönmez: yanıt kodunu
/// gösterip host'un aramasını bekler ("karşı tarafa doğrudan ulaşılamadı" bildirimi) ve geri
/// çekilerek yeniden dener; ölçülen süre ilk turun sonudur. Gerçek saat, yalnız geri döngü.
///
/// [`INVITE_DIAL_BUDGET`]: sv_engine::session::INVITE_DIAL_BUDGET
/// [`DIAL_STAGGER`]: sv_engine::session::DIAL_STAGGER
#[test]
fn invite_dial_with_many_silent_candidates_is_bounded_by_budget() {
    use sv_core::redact::PublicKey;
    use sv_engine::session::{DIAL_STAGGER, INVITE_DIAL_BUDGET};
    use sv_net::invite::HostInvite;

    // Yanıtsız adaylar: bağlı kalan ama okunmayan soketler (paketler sessizce düşer).
    let silent: Vec<std::net::UdpSocket> = (91..97u8)
        .map(|last| std::net::UdpSocket::bind(lo(last)).unwrap())
        .collect();
    let mut list = CandidateList::new();
    for s in &silent {
        list.push(Candidate::new(s.local_addr().unwrap()).unwrap())
            .unwrap();
    }
    assert_eq!(list.as_slice().len(), 6);
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (_host, code) = HostInvite::create(
        PublicKey::from_bytes([0xA5; 32]),
        list,
        Duration::from_secs(300),
        unix,
        Instant::now(),
    )
    .unwrap();

    let sb = Arc::new(MemoryStore::new());
    let b = start(81, &sb);
    let t0 = Instant::now();
    assert!(b.command(SessionCommand::JoinWithInvite(code.encode())));
    wait_state(&b, SessionState::Connecting);
    let end = t0 + Duration::from_secs(45);
    let mut err = None;
    let mut response = false;
    while err.is_none() && Instant::now() < end {
        match b.try_event() {
            Some(SessionEvent::Error(m)) => err = Some(m),
            Some(SessionEvent::Notice(m)) if m == text::WAITING_FOR_HOST => err = Some(m),
            Some(SessionEvent::ResponseReady(_)) => response = true,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let took = t0.elapsed();
    let msg = err.unwrap_or_else(|| panic!("katılma {took:?} içinde bitmedi"));
    println!(
        "ölçüm: 6 yanıtsız adayla kademeli paralel katılma turu {took:?} sonra bekleme bildirimi (loopback)"
    );
    assert_eq!(msg, text::WAITING_FOR_HOST, "beklenen ileti");
    assert!(response, "yanıt kodu üretildi");
    assert_eq!(b.status().state, SessionState::Connecting);
    // Alt sınır: adaylar gerçekten denendi (bağlantı süresi dolana kadar, hemen düşmedi);
    // üst sınır: kademeli paralel tur (5 × kademe + bağlantı süresi) + pay, bütçenin altında.
    assert!(
        took >= Duration::from_secs(4),
        "adaylar denenmeden bitti: {took:?}"
    );
    let parallel_bound = DIAL_STAGGER * 5 + Duration::from_secs(5) + Duration::from_secs(3);
    assert!(
        took < parallel_bound && took < INVITE_DIAL_BUDGET,
        "kademeli paralel tur sınırı aşıldı: {took:?}"
    );
    // Her aday gerçekten arandı (sokete en az bir QUIC Initial geldi).
    for s in &silent {
        s.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 2048];
        assert!(s.recv_from(&mut buf).is_ok(), "aday aranmadı");
    }
    // Kullanıcı vazgeçer: katılma iptal edilir.
    assert!(b.command(SessionCommand::CancelInvite));
    wait_state(&b, SessionState::Idle);
    b.shutdown();
    drop(silent);
}

// ---------------------------------------------------------------------------
// T010: gecikme/kayıp/kara delik vekilli gerçek QUIC çapraz bacak yakınsaması
// ---------------------------------------------------------------------------

/// Yol ölümünü hızlı görmek için kısaltılmış keep-alive/boşta süresi (yalnız bu test).
fn fast_cfg(last: u8) -> RuntimeConfig {
    let mut cfg = runtime_cfg(last);
    cfg.session.endpoint.keepalive = Duration::from_millis(500);
    cfg.session.endpoint.idle_timeout = Duration::from_secs(2);
    cfg.session.pipeline =
        sv_engine::pipeline::PipelineConfig::default().for_transport(&cfg.session.endpoint);
    cfg
}

fn wait_state_for(h: &SessionHandle, want: SessionState, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if h.status().state == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// ADR-002 Ek A (T006-D1 devri): iki gerçek tutamaç, aralarında **iki gecikme/kayıp
/// vekili** (A→B ve B→A yolları ayrı; 25 ms + 0–20 ms titreşim, %3 kayıp, iki yön) ile
/// eşleşmiş aramayı **aynı anda** başlatır. Her turda iki bacak da kurulabilir; küçük
/// anahtarlı taraf `KeepLeg` ile birini seçer, iki taraf **tek bacakta** `Bağlı`'ya yakınsar ve
/// 3 s'lik `KeepLeg` penceresinden uzun süre kararlı kalır; "karşı taraf kapattı"/bağlantı
/// kaybı iletisi çıkmaz. Turlar arasında:
/// - bir yol kara delikteyken arama (yalnız diğer yön bağlanır),
/// - görüşme sırasında iki yol 3 s kara delik → iki taraf `YenidenBağlanıyor` → yol açılınca
///   yeniden bağlanır (aynı oturum, sabit kip).
///
/// Gerçek saat, yalnız geri döngü. Yaklaşık 60–90 s.
#[test]
fn cross_legs_converge_over_impaired_real_quic() {
    use sv_net::impair::{ImpairConfig, ImpairProxy};

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let start_fast = |last: u8, store: &Arc<MemoryStore>| {
        let s: Arc<dyn SecretStore> = store.clone();
        SessionHandle::start(fast_cfg(last), s, None, None).unwrap()
    };
    let a = start_fast(51, &sa);
    let b = start_fast(52, &sb);
    pair_and_hang_up(&a, &b);
    let a_addr = loopback(51, a.status().local_port);
    let b_addr = loopback(52, b.status().local_port);
    let imp = |seed: u64| ImpairConfig {
        seed,
        loss: 0.03,
        delay: Duration::from_millis(25),
        jitter: Duration::from_millis(20),
        ..ImpairConfig::default()
    };
    let rounds = 8usize;
    let mut took_ms = Vec::new();
    for round in 0..rounds {
        let seed = 100 + round as u64;
        // Her tur yeni vekiller (vekil ilk göndereni istemci sayar).
        let (to_b, to_a) = rt.block_on(async {
            (
                ImpairProxy::start(lo(53), b_addr, imp(seed), imp(seed + 50))
                    .await
                    .unwrap(),
                ImpairProxy::start(lo(54), a_addr, imp(seed + 100), imp(seed + 150))
                    .await
                    .unwrap(),
            )
        });
        assert!(a.set_peer_address(to_b.front_addr()));
        assert!(b.set_peer_address(to_a.front_addr()));
        std::thread::sleep(Duration::from_millis(50));
        // Tur 3: A→B yolu kara delikte; yalnız B'nin bacağı kurulabilir.
        if round == 3 {
            to_b.set_blackhole(true);
        }
        let (x, y) = if round % 2 == 0 { (&a, &b) } else { (&b, &a) };
        let (sent0, recv0) = {
            let (sa0, ra0) = a.keep_leg_counts();
            let (sb0, rb0) = b.keep_leg_counts();
            (sa0 + sb0, ra0 + rb0)
        };
        let t0 = Instant::now();
        assert!(x.command(SessionCommand::CallPairedPeer));
        if round % 3 == 1 {
            std::thread::sleep(Duration::from_millis((round as u64 * 13) % 60));
        }
        assert!(y.command(SessionCommand::CallPairedPeer));
        assert!(
            wait_state_for(&a, SessionState::Connected, Duration::from_secs(20))
                && wait_state_for(&b, SessionState::Connected, Duration::from_secs(20)),
            "tur {round}: yakınsamadı ({:?}/{:?})",
            a.status().state,
            b.status().state
        );
        took_ms.push(t0.elapsed().as_millis());
        // ORTA-A: yakınsama `KeepLeg` yolundan geçti (eski tek bacak kuralı değil): karar veren
        // gönderdi, takipçi aldı.
        let (sa1, ra1) = a.keep_leg_counts();
        let (sb1, rb1) = b.keep_leg_counts();
        assert!(
            sa1 + sb1 > sent0 && ra1 + rb1 > recv0,
            "tur {round}: KeepLeg yolu kullanılmadı (gönderilen {sent0}→{}, alınan {recv0}→{})",
            sa1 + sb1,
            ra1 + rb1
        );
        // `KeepLeg` penceresinden (3 s) uzun kararlılık.
        std::thread::sleep(Duration::from_millis(3500));
        assert_eq!(a.status().state, SessionState::Connected, "tur {round}");
        assert_eq!(b.status().state, SessionState::Connected, "tur {round}");
        assert!(a.status().media_on && b.status().media_on, "tur {round}");
        assert_no_end(&a, round, "arama");
        assert_no_end(&b, round, "arama");
        to_b.set_blackhole(false);
        if round == 5 {
            // Görüşme sırasında iki yol kara delik: yol ölür, iki taraf yeniden bağlanmaya
            // geçer; yol açılınca aynı vekiller üzerinden yeniden bağlanır.
            to_b.set_blackhole(true);
            to_a.set_blackhole(true);
            assert!(wait_state_for(
                &a,
                SessionState::Reconnecting,
                Duration::from_secs(10)
            ));
            assert!(wait_state_for(
                &b,
                SessionState::Reconnecting,
                Duration::from_secs(10)
            ));
            std::thread::sleep(Duration::from_millis(1000));
            to_b.set_blackhole(false);
            to_a.set_blackhole(false);
            assert!(
                wait_state_for(&a, SessionState::Connected, Duration::from_secs(30))
                    && wait_state_for(&b, SessionState::Connected, Duration::from_secs(30)),
                "tur {round}: kara delikten sonra yeniden bağlanmadı ({:?}/{:?})",
                a.status().state,
                b.status().state
            );
            std::thread::sleep(Duration::from_millis(3500));
            assert_eq!(a.status().state, SessionState::Connected, "tur {round}");
            assert_eq!(b.status().state, SessionState::Connected, "tur {round}");
            // Yol kaybı iletisi değil, yeniden bağlanma; "kapattı" yok.
            assert_no_end(&a, round, "yeniden bağlanma");
            assert_no_end(&b, round, "yeniden bağlanma");
        }
        assert!(y.command(SessionCommand::HangUp));
        assert!(wait_state_for(&a, SessionState::Idle, T10), "tur {round}");
        assert!(wait_state_for(&b, SessionState::Idle, T10), "tur {round}");
        wait_ended(y, text::HUNG_UP);
        wait_ended(x, text::PEER_HUNG_UP);
        while a.try_event().is_some() || b.try_event().is_some() {}
        drop((to_a, to_b));
    }
    println!("ölçüm: vekilli eşzamanlı arama yakınsama süreleri (ms, loopback): {took_ms:?}");
    a.shutdown();
    b.shutdown();
}

/// T010 iki yönlü davet uçtan uca: davetteki host adresi katılımcıdan **ulaşılamaz**
/// (yanıtsız soket; tek yönlü yol kapalı). Katılımcı yanıt kodunu gösterir; host yapıştırınca
/// katılımcıyı arar; iki tarafta aynı SAS → çift onay → eşleşme. Ardından eşleşmiş arama
/// çalışır. STUN kapalı: hiçbir dış istek yok.
#[test]
fn two_way_invite_end_to_end_when_host_unreachable() {
    let silent = std::net::UdpSocket::bind(lo(63)).unwrap();
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let mut ca = runtime_cfg(61);
    ca.candidates = CandidateSource::Fixed(vec![silent.local_addr().unwrap()]);
    let a = SessionHandle::start(ca, sa.clone(), None, None).unwrap();
    let b = start(62, &sb);
    let mut seen = Vec::new();
    assert!(a.command(SessionCommand::CreateRoom));
    let SessionEvent::InviteReady(code) =
        wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::InviteReady(_)))
    else {
        unreachable!()
    };
    assert!(b.command(SessionCommand::JoinWithInvite(code)));
    let SessionEvent::ResponseReady(resp) = wait_event(&b, &mut seen, |e| {
        matches!(e, SessionEvent::ResponseReady(_))
    }) else {
        unreachable!()
    };
    assert!(resp.expose().starts_with("SVR1"));
    assert_eq!(b.status().state, SessionState::Connecting);
    let t0 = Instant::now();
    assert!(a.command(SessionCommand::AcceptInviteResponse(resp)));
    let SessionEvent::SasPrompt { words: wa, .. } = wait_event(&a, &mut seen, |e| {
        matches!(e, SessionEvent::SasPrompt { .. })
    }) else {
        unreachable!()
    };
    let SessionEvent::SasPrompt { words: wb, .. } = wait_event(&b, &mut seen, |e| {
        matches!(e, SessionEvent::SasPrompt { .. })
    }) else {
        unreachable!()
    };
    println!(
        "ölçüm: yanıt kodu → iki tarafta SAS istemi {:?} (loopback)",
        t0.elapsed()
    );
    assert_eq!(wa, wb, "iki uç aynı bacağı tuttu");
    // ORTA-A: davet bacakları `KeepLeg` ile tekilleştirildi (Ek B).
    let (ka, kb) = (a.keep_leg_counts(), b.keep_leg_counts());
    assert!(
        ka.0 + kb.0 > 0 && ka.1 + kb.1 > 0,
        "KeepLeg yolu kullanılmadı: {ka:?} {kb:?}"
    );
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(pinned(&sa).is_some() && pinned(&sb).is_some());
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    // Eşleşmiş arama (katılımcı, host'un kaydedilmiş adresini bilir).
    assert!(b.set_peer_address(loopback(61, a.status().local_port)));
    assert!(a.set_peer_address(loopback(62, b.status().local_port)));
    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    a.shutdown();
    b.shutdown();
    drop(silent);
}

// ---------------------------------------------------------------------------
// T016-A: STUN onayı (kapalıyken dış istek 0; açıkken eşleşmiş aramada tek sorgu)
// ---------------------------------------------------------------------------

/// Yerel sahte STUN sunucusu (yalnız geri döngü): her isteğe `mapped` ile yanıt verir;
/// gelen istekleri ve **ayrı işlem kimliklerini** sayar (aynı sorgunun yeniden gönderimi
/// ayrı sorgu sayılmaz). Düşünce durur.
struct FakeStun {
    addr: SocketAddr,
    seen: Arc<std::sync::atomic::AtomicU64>,
    txids: Arc<std::sync::Mutex<Vec<[u8; 12]>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeStun {
    fn start(last: u8, mapped: Option<SocketAddr>) -> Self {
        Self::start_with_delay(last, mapped, Duration::ZERO)
    }

    /// `first_delay`: **ilk** isteğe yanıt bu kadar gecikir (geç yanıt/yük benzetimi; T016-B
    /// H1). Sonraki istekler hemen yanıtlanır.
    fn start_with_delay(last: u8, mapped: Option<SocketAddr>, first_delay: Duration) -> Self {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        use sv_net::discovery::stun::{
            MAX_STUN_MESSAGE_LEN, encode_binding_success, looks_like_stun, transaction_id,
        };
        let sock = std::net::UdpSocket::bind(lo(last)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let addr = sock.local_addr().unwrap();
        let seen = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let txids = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (seen_t, txids_t, stop_t) = (seen.clone(), txids.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut buf = [0u8; 1500];
            while !stop_t.load(Acquire) {
                let Ok((n, from)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                let req = &buf[..n];
                if !looks_like_stun(req) {
                    continue;
                }
                let first = seen_t.fetch_add(1, AcqRel) == 0;
                let txid = transaction_id(req);
                if let Some(t) = txid {
                    let mut g = txids_t.lock().unwrap();
                    if !g.contains(&t) {
                        g.push(t);
                    }
                }
                if first && !first_delay.is_zero() {
                    std::thread::sleep(first_delay);
                }
                // `None`: yanıtsız sunucu.
                if let (Some(m), Some(txid)) = (mapped, txid) {
                    let mut out = [0u8; MAX_STUN_MESSAGE_LEN];
                    let len = encode_binding_success(&txid, m, &[], &mut out).unwrap();
                    let _ = sock.send_to(&out[..len], from);
                }
            }
        });
        Self {
            addr,
            seen,
            txids,
            stop,
            thread: Some(thread),
        }
    }

    fn seen(&self) -> u64 {
        self.seen.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Sunucunun gördüğü ayrı işlem kimliği sayısı (= ayrı STUN sorgusu).
    fn transactions(&self) -> usize {
        self.txids.lock().unwrap().len()
    }
}

impl Drop for FakeStun {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    f()
}

/// T016-A güvenlik kapısı: STUN onayı kapalıyken oda açma, davete katılma (yanıt kodu dahil),
/// eşleşme ve eşleşmiş kardeşi arama boyunca uç noktadan **hiçbir** ham (QUIC dışı) datagram
/// çıkmaz ve hiçbir STUN sorgusu başlatılmaz. Yalnız geri döngü.
#[test]
fn consent_off_sends_nothing_outside_quic_across_host_join_and_paired_call() {
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(11, &sa);
    let b = start(12, &sb);
    // Açık kapatma da (uygulama açılışta kalıcı kapalı onayı böyle bildirir) sorgu yapmaz.
    assert!(a.set_stun(None).unwrap());
    let zero = |h: &SessionHandle| (h.raw_datagrams_sent(), h.stun_queries());
    let (_wa, _wb, _) = invite_to_prompts(&a, &b);
    // Katılımcı yanıt kodunu da üretti (onay kapalı: STUN yok).
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    // Yayımlanması için birkaç tur.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(zero(&a), (0, 0), "host/arayan: onay kapalıyken dış istek");
    assert_eq!(
        zero(&b),
        (0, 0),
        "katılımcı/arayan: onay kapalıyken dış istek"
    );
    // Geri döngü adayları ev içi sayılmaz; STUN sorgusu olmadığından port bilgisi de yok.
    assert_eq!(a.status().own_code_warning, None);
    assert!(!a.status().stun_port_changed);
    a.shutdown();
    b.shutdown();
}

/// T016-A: onay açıkken açılışta ve onay verilince sorgu yapılmaz; eşleşmiş kardeşi arayınca
/// **tek** sorgu yapılır; bulunan dış adres görüşme içi aday güncellemesiyle karşıya gider ve
/// karşının kalıcı kaydına yazılır. Onay geri alınınca yeni aramada sorgu yoktur. Adresler
/// hiçbir log düzeyinde yazılmaz (kanarya).
#[test]
fn paired_call_with_consent_queries_stun_once_and_peer_stores_found_address() {
    paired_call_stun_once(Duration::ZERO);
}

/// T016-B H1 (Windows CI): sunucunun yanıtı ilk yeniden gönderim süresinden
/// ([`sv_net::transport::STUN_FIRST_RTO`], 500 ms) geç gelirse **aynı** sorgu aynı işlem
/// kimliğiyle yeniden gönderilir (tasarım gereği). Bu ikinci sorgu değildir: sorgu sayacı 1,
/// sunucunun gördüğü ayrı işlem kimliği 1; ham datagramların hepsi bu sorgunundur.
#[test]
fn late_stun_reply_retransmits_the_same_query_and_still_counts_one() {
    paired_call_stun_once(Duration::from_millis(800));
}

fn paired_call_stun_once(first_delay: Duration) {
    let logs = global_logs();
    // Sahte "dış" adres: geri döngüde dinlenmeyen bir port (aranırsa bile makineden çıkmaz).
    let mapped = loopback(13, 9);
    let stun = FakeStun::start_with_delay(13, Some(mapped), first_delay);
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(11, &sa);
    // T016-D9: karşı tarafın görüşme içi kalıcı yazım aralığı yalnız bu testte kısa (test
    // anahtarı; sürüm derlemesinde etkisiz, ürün 60 s'dir). Böylece görüşme **sürerken**
    // yazım kanıtlanır ve sabit bekleme gerekmez.
    let b = {
        let mut cfg = runtime_cfg(12);
        cfg.session.learned_persist_interval = Duration::from_millis(200);
        let s: Arc<dyn SecretStore> = sb.clone();
        SessionHandle::start(cfg, s, None, None).unwrap()
    };
    let (_wa, _wb, _) = invite_to_prompts(&a, &b);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    // Onay verilir: hemen sorgu yok (yalnız oda açma, katılma ve eşleşmiş arama sorar).
    assert!(a.set_stun(Some(&stun.addr.to_string())).unwrap());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        (a.stun_queries(), stun.seen()),
        (0, 0),
        "onayla birlikte sorgu"
    );
    assert_eq!(a.raw_datagrams_sent(), 0);

    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(
        wait_until(T10, || a.stun_queries() == 1 && stun.transactions() == 1),
        "eşleşmiş aramada STUN sorulmadı: {} {}",
        a.stun_queries(),
        stun.transactions()
    );
    assert!(wait_until(T10, || a.status().stun_port_changed));
    // Bulunan adres aday güncellemesiyle (gönderim hız sınırı 5 s) karşıya gider ve karşı
    // taraf onu **görüşme sürerken** kalıcı kayda yazar (T016-D9: koşul beklenir, sabit süre
    // değil; yazım aralığı bu testte kısaltıldı).
    assert!(
        wait_until(Duration::from_secs(15), || stored_addrs(&sb)
            .contains(&mapped)),
        "karşı taraf dış adresi görüşmede kaydetmedi: {:?}",
        stored_addrs(&sb)
    );
    assert_eq!(
        b.status().state,
        SessionState::Connected,
        "yazım görüşme içinde"
    );
    let a_addr = loopback(11, a.status().local_port);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    assert!(stored_addrs(&sb).contains(&mapped));
    // Bağlı olunan adres başta kalır.
    assert_eq!(stored_addrs(&sb).first().copied(), Some(a_addr));
    // T016-B H1: kural "oda/katılma/eşleşmiş arama başına **tek sorgu**"dur. Ham datagram
    // sayısı, aynı sorgunun (aynı işlem kimliği) geç yanıtta yeniden gönderimlerini içerebilir
    // (en çok `STUN_ATTEMPTS`); ikinci sorgu ise ayrı işlem kimliği olurdu. Uçtan çıkan her ham
    // datagram STUN sunucusuna gitmiştir (başka yere yoklama/istek yok).
    assert_eq!(a.stun_queries(), 1, "tek STUN sorgusu");
    assert_eq!(stun.transactions(), 1, "tek işlem kimliği");
    assert!(
        wait_until(T10, || a.raw_datagrams_sent() == stun.seen()),
        "ham datagram yalnız bu sorgunun: {} {}",
        a.raw_datagrams_sent(),
        stun.seen()
    );
    let raw = a.raw_datagrams_sent();
    assert!(
        (1..=u64::from(sv_net::transport::STUN_ATTEMPTS)).contains(&raw),
        "yeniden gönderim sınırı: {raw}"
    );
    if !first_delay.is_zero() {
        // Geç yanıt gerçekten yeniden gönderime yol açtı (durum kapsandı).
        assert!(raw >= 2, "geç yanıtta yeniden gönderim yok: {raw}");
    }
    assert_eq!((b.stun_queries(), b.raw_datagrams_sent()), (0, 0));

    // Onay geri alınır: bulunan adres unutulur, yeni aramada sorgu yok.
    assert!(a.set_stun(None).unwrap());
    assert!(wait_until(T10, || !a.status().stun_port_changed));
    assert!(a.command(SessionCommand::CallPairedPeer));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Connected);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        (
            a.stun_queries(),
            stun.transactions(),
            a.raw_datagrams_sent()
        ),
        (1, 1, raw),
        "onay kapalıyken sorgu"
    );
    a.shutdown();
    b.shutdown();

    let out = logs.text();
    assert!(
        out.contains("log-yakalama-kanaryasi"),
        "yakalama çalışmıyor"
    );
    for x in [mapped, stun.addr] {
        assert!(!out.contains(&x.ip().to_string()), "STUN adresi logda");
        assert!(!out.contains(&format!(":{}", x.port())), "STUN portu logda");
    }
}

/// T016-A uyarı (a) ve (b) gerçek sürücüyle: davette yalnız ev içi adres + STUN kapalı →
/// "yalnız ev içi" uyarısı; STUN açık ama sunucu yanıtsız → "dış adres bulunamadı" uyarısı.
/// Ev içi aday yalnız davete yazılır; ona hiçbir paket gönderilmez.
#[test]
fn own_code_warnings_through_real_driver() {
    use sv_engine::session::OwnCodeWarning;
    let silent = FakeStun::start(13, None);
    let sa = Arc::new(MemoryStore::new());
    let mut cfg = runtime_cfg(11);
    cfg.candidates = CandidateSource::Fixed(vec!["192.168.77.1:47820".parse().unwrap()]);
    let a = SessionHandle::start(cfg, sa.clone(), None, None).unwrap();
    let mut seen = Vec::new();
    assert!(a.command(SessionCommand::CreateRoom));
    wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::InviteReady(_)));
    assert!(wait_until(T10, || a.status().own_code_warning
        == Some(OwnCodeWarning::LanOnlyStunOff)));
    assert!(a.command(SessionCommand::CancelInvite));
    assert!(wait_until(T10, || a.status().own_code_warning.is_none()));
    assert_eq!(a.raw_datagrams_sent(), 0);
    // STUN açık, sunucu yanıtsız (3 deneme ≈ 3,5 s).
    assert!(a.set_stun(Some(&silent.addr.to_string())).unwrap());
    assert!(a.command(SessionCommand::CreateRoom));
    wait_event(&a, &mut seen, |e| matches!(e, SessionEvent::InviteReady(_)));
    assert!(wait_until(T10, || a.status().own_code_warning
        == Some(OwnCodeWarning::StunFailed)));
    assert_eq!(a.stun_queries(), 1);
    assert!(silent.seen() >= 1);
    a.shutdown();
}

fn wait_address_code(h: &SessionHandle) -> SecretString {
    let mut seen = Vec::new();
    let SessionEvent::AddressCodeReady(c) = wait_event(h, &mut seen, |e| {
        matches!(e, SessionEvent::AddressCodeReady(_))
    }) else {
        unreachable!()
    };
    c
}

/// T016-C uçtan uca (gerçek sürücü, yalnız geri döngü): onay kapalıyken adres kodu üretmek
/// **sıfır** STUN sorgusu ve sıfır ham datagram; onay açıkken **tam bir** sorgu ve bulunan dış
/// adres koda girer. "Modemin dış adresi değişti" benzetimi: A yeni portla yeniden başlar; B'nin
/// kayıtlı adresi eskimiştir; A'nın adres kodu B'ye yapıştırılınca B'nin sıradaki eşleşmiş
/// araması A'ya (hazır beklemede) ulaşır, A'da çalar, kabulle bağlanır ve yeni adres B'de
/// kanıtlı kayda girer. Kod ve adresleri hiçbir log düzeyinde yazılmaz (kanarya).
#[test]
fn address_code_reaches_peer_after_port_change_and_counts_stun() {
    use sv_net::invite::AddressCode;
    let logs = global_logs();
    let mapped = loopback(13, 7);
    let stun = FakeStun::start(13, Some(mapped));
    let sa = Arc::new(MemoryStore::new());
    let sb = Arc::new(MemoryStore::new());
    let a = start(11, &sa);
    let b = start(12, &sb);
    let (_wa, _wb, _) = invite_to_prompts(&a, &b);
    assert!(a.command(SessionCommand::ConfirmSas(true)));
    assert!(b.command(SessionCommand::ConfirmSas(true)));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&a, SessionState::Idle);
    wait_state(&b, SessionState::Idle);
    let old_port = a.status().local_port;
    a.shutdown();

    // A yeni portla (modem/port değişimi benzetimi). Onay kapalı: STUN yok.
    let a = start(11, &sa);
    let new_port = a.status().local_port;
    assert_ne!(old_port, new_port);
    let new_addr = loopback(11, new_port);
    assert!(!stored_addrs(&sb).contains(&new_addr));
    assert!(a.command(SessionCommand::CreateAddressCode));
    let code_off = wait_address_code(&a);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        (a.stun_queries(), a.raw_datagrams_sent(), stun.seen()),
        (0, 0, 0),
        "onay kapalıyken adres kodu dış istek yaptı"
    );
    let decoded: Vec<SocketAddr> = AddressCode::decode(code_off.expose())
        .unwrap()
        .candidates()
        .as_slice()
        .iter()
        .map(Candidate::socket_addr)
        .collect();
    assert_eq!(decoded, vec![new_addr]);

    // Onay açık: tam bir sorgu; bulunan dış adres koda girer.
    assert!(a.set_stun(Some(&stun.addr.to_string())).unwrap());
    assert!(a.command(SessionCommand::CreateAddressCode));
    let code_on = wait_address_code(&a);
    assert!(wait_until(T10, || a.stun_queries() == 1));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(a.stun_queries(), 1, "tek STUN sorgusu");
    assert_eq!(stun.transactions(), 1);
    let decoded: Vec<SocketAddr> = AddressCode::decode(code_on.expose())
        .unwrap()
        .candidates()
        .as_slice()
        .iter()
        .map(Candidate::socket_addr)
        .collect();
    assert!(decoded.contains(&mapped) && decoded.contains(&new_addr));
    assert!(a.set_stun(None).unwrap());

    // A hazır beklemede (gelen aramayı dinler); B kodu yapıştırıp arar.
    assert!(a.set_standby(true));
    assert!(b.command(SessionCommand::UseAddressCode(code_off)));
    assert!(b.command(SessionCommand::CallPairedPeer));
    wait_state(&a, SessionState::Ringing { incoming: true });
    assert!(a.command(SessionCommand::AcceptCall));
    wait_state(&a, SessionState::Connected);
    wait_state(&b, SessionState::Connected);
    assert!(
        wait_until(T10, || stored_addrs(&sb).first() == Some(&new_addr)),
        "yeni adres kayda girmedi: {:?}",
        stored_addrs(&sb)
    );
    assert!(a.command(SessionCommand::HangUp));
    wait_state(&b, SessionState::Idle);
    a.shutdown();
    b.shutdown();

    let out = logs.text();
    assert!(out.contains("log-yakalama-kanaryasi"));
    for x in [mapped, stun.addr, new_addr] {
        assert!(!out.contains(&format!(":{}", x.port())), "adres/port logda");
    }
    assert!(!out.contains("SVA1"), "adres kodu logda");
}
