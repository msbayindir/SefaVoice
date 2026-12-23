//! T022: ilk eşleşmede (`ConnectedProvisional`) mikrofon kapısı — sahte bağlantı + sahte
//! oturum saati + **gerçek pipeline** (sahte ses aygıtı, 440 Hz sinüs mikrofonu). Ağ yok.
//!
//! Gönderim iki bağımsız yerden sayılır: pipeline'ın `tx_frames` sayacı (kuyruğa giren ses
//! frame'i) ve testin kendi datagram ucu ([`Sink`]: başlığı çözer, `SILENCE` olmayan, yükü
//! dolu ses datagramlarını sayar). Sinüs girişinde bir ses datagramı = gönderilmiş mikrofon
//! sesi. Oturum zamanlayıcıları (30 s sınırı, 120 s geçici süre) sahte `now` ile sürülür;
//! pipeline gerçek zamanlıdır (sahte aygıt), bu yüzden "akıyor / akmıyor" gözlemleri kısa
//! gerçek beklemelerle yapılır (mevcut `media_start.rs` / `session_ptt.rs` yöntemi).
//!
//! Kabul kriterleri (görev dosyası T022 §2): (a) `provisional_sends_no_microphone_audio_without_button`,
//! (b) `provisional_talk_opens_and_closes_the_microphone`, (c)
//! `provisional_talk_is_capped_at_thirty_seconds_per_press`, (d)
//! `user_mute_and_deafen_win_over_the_open_gate`, (e)
//! `gate_is_closed_after_every_ending_and_in_a_new_provisional_session`, (f)
//! `connected_applies_previous_mute_and_ptt_exactly` (+ `held_button_at_confirmation_...`),
//! (g) `global_ptt_key_does_not_send_while_provisional`, (h)
//! `paired_call_is_not_affected_by_the_gate`, (i) `talk_command_is_ignored_outside_provisional`.
//! (a)/(b)/(g) ayrıca gerçek QUIC ve karşı tarafta enerji ölçümüyle: `session_ptt.rs`
//! `provisional_quic_no_energy_at_peer_until_button_held`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sv_audio_io::fake::{FakeBackend, FakeConfig, FakePacing, FakeSignal};
use sv_core::engine::{SessionCommand, SessionState};
use sv_core::error::TransportError;
use sv_core::net::CloseCode;
use sv_core::net::control::{ByeReason, ControlMessage};
use sv_core::net::datagram::{
    AudioFlags, Datagram, MAX_DATAGRAM_LEN, ReceiverReport, parse_datagram,
};
use sv_core::net::transport::{
    DatagramChannels, DatagramReceiver, DatagramSender, PathStats, SendOutcome, Transport,
    TransportEvent,
};
use sv_core::pipeline::PttConfig;
use sv_core::redact::{PeerAddr, PublicKey, SasWords, SecretBytes, SecretString};
use sv_core::signal::WakeSignal;
use sv_engine::pipeline::CaptureTimebase;
use sv_engine::session::{
    LinkKind, MediaParts, PROVISIONAL_TALK_MAX, PeerLink, Session, SessionConfig, SessionEvent,
    text,
};
use sv_secrets::memory::MemoryStore;
use sv_secrets::store::{PinPolicy, SecretRecord, SecretStore};

const T5: Duration = Duration::from_secs(5);
/// Kapı kapandıktan sonra "artık akmıyor" gözlem penceresi (gerçek zaman; 25 frame).
const QUIET: Duration = Duration::from_millis(500);

// ---------------------------------------------------------------------------
// Sahte datagram ucu: gönderilen ses datagramlarını sayar
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Counts {
    audio: Arc<AtomicU64>,
    silence: Arc<AtomicU64>,
}

impl Counts {
    fn audio(&self) -> u64 {
        self.audio.load(Ordering::Acquire)
    }
}

struct Sink(Counts);

impl DatagramSender for Sink {
    fn try_send(&mut self, datagram: &[u8]) -> SendOutcome {
        if let Ok(Datagram::Audio(a)) = parse_datagram(datagram) {
            if a.flags.contains(AudioFlags::SILENCE) || a.payload.is_empty() {
                self.0.silence.fetch_add(1, Ordering::AcqRel);
            } else {
                self.0.audio.fetch_add(1, Ordering::AcqRel);
            }
        }
        SendOutcome::Queued
    }
}

struct NoRx;

impl DatagramReceiver for NoRx {
    fn try_recv(&mut self, _out: &mut [u8; MAX_DATAGRAM_LEN]) -> Option<usize> {
        None
    }
}

// ---------------------------------------------------------------------------
// Sahte bağlantı
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LinkState {
    sent: Vec<ControlMessage>,
    events: VecDeque<TransportEvent>,
    closed: Option<CloseCode>,
}

#[derive(Clone)]
struct Probe(Arc<Mutex<LinkState>>, Counts);

impl Probe {
    fn push(&self, ev: TransportEvent) {
        self.0.lock().unwrap().events.push_back(ev);
    }
    fn sent(&self) -> Vec<ControlMessage> {
        self.0.lock().unwrap().sent.clone()
    }
    fn media_states(&self) -> Vec<(bool, bool)> {
        self.sent()
            .iter()
            .filter_map(|m| match m {
                ControlMessage::MediaState { muted, deafened } => Some((*muted, *deafened)),
                _ => None,
            })
            .collect()
    }
}

struct FakeLink {
    kind: LinkKind,
    sas: Option<SasWords>,
    peer: PublicKey,
    local_init: bool,
    st: Probe,
}

impl FakeLink {
    fn new(kind: LinkKind, peer: PublicKey, sas: Option<SasWords>) -> (Self, Probe) {
        let st = Probe(
            Arc::new(Mutex::new(LinkState::default())),
            Counts::default(),
        );
        (
            Self {
                kind,
                sas,
                peer,
                local_init: false,
                st: st.clone(),
            },
            st,
        )
    }
}

impl Transport for FakeLink {
    fn take_datagram_channels(&mut self) -> Option<DatagramChannels> {
        None
    }
    fn send_control(&mut self, message: &ControlMessage) -> Result<(), TransportError> {
        let mut s = self.st.0.lock().unwrap();
        if let Some(c) = s.closed {
            return Err(TransportError::Closed(Some(c)));
        }
        s.sent.push(*message);
        Ok(())
    }
    fn poll_event(&mut self) -> Option<TransportEvent> {
        self.st.0.lock().unwrap().events.pop_front()
    }
    fn set_event_signal(&mut self, _signal: Arc<dyn WakeSignal>) {}
    fn peer_public_key(&self) -> Option<PublicKey> {
        Some(self.peer)
    }
    fn path_stats(&self) -> PathStats {
        PathStats::default()
    }
    fn close(&mut self, code: CloseCode) {
        let mut s = self.st.0.lock().unwrap();
        if s.closed.is_none() {
            s.closed = Some(code);
        }
    }
}

impl PeerLink for FakeLink {
    fn link_kind(&self) -> LinkKind {
        self.kind
    }
    fn sas_words(&self) -> Option<SasWords> {
        self.sas
    }
    fn locally_initiated(&self) -> bool {
        self.local_init
    }
    fn remote_addr(&self) -> Option<PeerAddr> {
        Some(PeerAddr::new(addr()))
    }
    fn enable_media(&mut self) -> Option<MediaParts> {
        Some(MediaParts {
            channels: DatagramChannels {
                sender: Box::new(Sink(self.st.1.clone())),
                receiver: Box::new(NoRx),
            },
            net_wake: None,
        })
    }
    fn send_report(&mut self, _seq: u16, _report: &ReceiverReport) {}
}

// ---------------------------------------------------------------------------
// Düzenek
// ---------------------------------------------------------------------------

fn addr() -> SocketAddr {
    "192.168.1.20:47000".parse().unwrap()
}

fn key(b: u8) -> PublicKey {
    PublicKey::from_bytes([b; 32])
}

const LOCAL: u8 = 0x50;
const PEER: u8 = 0x90;

fn store(pinned: Option<u8>) -> Arc<MemoryStore> {
    let s = MemoryStore::new();
    let mut r = SecretRecord::new(SecretBytes::new([7u8; 32]));
    if let Some(p) = pinned {
        r.pin_peer(key(p), 1, PinPolicy::OnlyIfEmpty).unwrap();
    }
    s.save(&r).unwrap();
    Arc::new(s)
}

fn cfg() -> SessionConfig {
    let mut c = SessionConfig::default();
    // Sahte arka uç: damgalar QPC değildir.
    c.pipeline.capture_timebase = CaptureTimebase::Unknown;
    c.pipeline.mmcss = false;
    c
}

fn backend() -> Box<dyn sv_engine::pipeline::DeviceBackend> {
    Box::new(
        FakeBackend::new(FakeConfig {
            signal: FakeSignal::Sine {
                freq_hz: 440.0,
                amplitude: 0.3,
            },
            pacing: FakePacing::RealTime,
            ..FakeConfig::default()
        })
        .unwrap(),
    )
}

/// Oturum + sahte saat. Pipeline gerçek zamanlı (sahte aygıt).
struct Rig {
    s: Session<FakeLink>,
    now: Instant,
    events: Vec<SessionEvent>,
}

impl Rig {
    fn new(st: Arc<MemoryStore>) -> Self {
        let st: Arc<dyn SecretStore> = st;
        Self {
            s: Session::new(cfg(), st, key(LOCAL), Some(backend())).unwrap(),
            now: Instant::now(),
            events: Vec::new(),
        }
    }
    fn pump(&mut self) {
        while self.s.next_action().is_some() {}
        while let Some(e) = self.s.next_event() {
            self.events.push(e);
        }
    }
    fn cmd(&mut self, c: SessionCommand) {
        self.s.command(c, self.now);
        self.pump();
    }
    fn advance(&mut self, d: Duration) {
        self.now += d;
        self.s.tick(self.now);
        self.pump();
    }
    fn tick(&mut self) {
        self.advance(Duration::from_millis(20));
    }
    fn advance_to(&mut self, t: Instant) {
        assert!(t >= self.now, "sahte saat geri gidemez");
        self.advance(t - self.now);
    }
    fn gate(&self) -> Option<bool> {
        self.s.controller().provisional_gate()
    }
    fn tx_frames(&self) -> u64 {
        self.s
            .controller()
            .pipeline()
            .map_or(0, |p| p.snapshot().tx_frames)
    }
    fn pipeline_up(&self) -> bool {
        self.s.controller().pipeline().is_some()
    }
    /// Pipeline istenen medya durumunu uyguladı (oturum `tick`'leriyle; kirli komutlar
    /// yeniden gönderilir).
    fn settle(&mut self) {
        let end = Instant::now() + T5;
        while Instant::now() < end {
            self.tick();
            if self.s.controller().media_status().confirmed {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "medya durumu uygulanmadı: {:?}",
            self.s.controller().media_status()
        );
    }
    /// Gerçek zamanda `f` tutana kadar `tick` sürer.
    fn wait(&mut self, mut f: impl FnMut(&Self) -> bool) -> bool {
        let end = Instant::now() + T5;
        while Instant::now() < end {
            self.tick();
            if f(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
    /// `QUIET` boyunca hiç yeni ses gitmez (iki bağımsız sayaç).
    fn assert_quiet(&mut self, p: &Probe, what: &str) {
        let (f0, a0) = (self.tx_frames(), p.1.audio());
        let end = Instant::now() + QUIET;
        while Instant::now() < end {
            self.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            self.tx_frames(),
            f0,
            "{what}: pipeline ses frame'i gönderdi"
        );
        assert_eq!(p.1.audio(), a0, "{what}: ses datagramı gitti");
    }
    /// Ses gerçekten akıyor (en az 10 yeni frame; iki sayaç).
    fn assert_flowing(&mut self, p: &Probe, what: &str) {
        let (f0, a0) = (self.tx_frames(), p.1.audio());
        assert!(
            self.wait(|r| r.tx_frames() >= f0 + 10 && p.1.audio() >= a0 + 10),
            "{what}: ses akmadı (frames {} → {}, audio {} → {})",
            f0,
            self.tx_frames(),
            a0,
            p.1.audio()
        );
    }
}

/// Host: oda → gelen davet bağlantısı → `BağlıGeçici`; pipeline çalışıyor.
fn to_provisional(r: &mut Rig) -> Probe {
    r.cmd(SessionCommand::CreateRoom);
    assert_eq!(r.s.state(), SessionState::Listening);
    r.s.invite_created(Ok(SecretString::new("SV1TEST".into())));
    r.pump();
    let (l, p) = FakeLink::new(LinkKind::Invited, key(PEER), SasWords::new([1, 2, 3, 4]));
    r.s.incoming(l, r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    assert!(
        r.pipeline_up(),
        "geçici bağlantıda pipeline çalışır (gelen ses çalınır)"
    );
    assert_eq!(r.gate(), Some(false), "kapı kapalı başlar");
    p
}

/// İki taraf onaylar → `Bağlı`.
fn confirm_both(r: &mut Rig, p: &Probe) {
    r.cmd(SessionCommand::ConfirmSas(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(r.gate(), None, "Bağlı'da kapı kavramı yok");
}

/// Eşleşmiş arama: `Bağlı`, geçici durumdan geçmez.
fn paired_call(r: &mut Rig) -> Probe {
    r.s.set_peer_address(PeerAddr::new(addr()));
    r.cmd(SessionCommand::CallPairedPeer);
    let (l, p) = FakeLink::new(LinkKind::Pinned, key(PEER), None);
    r.s.incoming(l, r.now);
    r.pump();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert!(r.pipeline_up());
    p
}

fn ptt_on() -> PttConfig {
    PttConfig {
        enabled: true,
        ..PttConfig::default()
    }
}

// ---------------------------------------------------------------------------
// (a) komut yokken hiçbir mikrofon örneği gitmez
// ---------------------------------------------------------------------------

#[test]
fn provisional_sends_no_microphone_audio_without_button() {
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    // Review LOW-4: the pipeline is started already muted (its start config), not muted later.
    let cfg = r.s.controller().pipeline().map(|p| p.config().media);
    assert!(
        cfg.is_some_and(|m| m.muted),
        "pipeline susturulmuş başlar: {cfg:?}"
    );
    // Yakalama ve TX çalışıyor (sayaçlar boşuna sıfır değil).
    assert!(r.wait(|r| {
        r.s.controller()
            .pipeline()
            .is_some_and(|x| x.snapshot().tx_wakeups > 50)
    }));
    r.assert_quiet(&p, "geçici, düğme yok");
    assert_eq!(r.tx_frames(), 0);
    assert_eq!(p.1.audio(), 0, "hiçbir ses datagramı gitmedi");
    // Tasarım kararı 7: eşe bildirilen durum kapıyı içermez (yanıltıcı "susturdu" yok).
    assert!(!p.media_states().is_empty());
    assert!(
        p.media_states().iter().all(|&(m, d)| !m && !d),
        "{:?}",
        p.media_states()
    );
    // Kullanıcının susturma ayarı değişmedi.
    assert!(!r.s.controller().user_muted());
    // Testin dişi: aynı düzenekte düğmeyle ses gider.
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.assert_flowing(&p, "düğme basılı");
}

// ---------------------------------------------------------------------------
// (b) true → ses gider, false → kesilir
// ---------------------------------------------------------------------------

#[test]
fn provisional_talk_opens_and_closes_the_microphone() {
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    let sent_before = p.media_states().len();
    for round in 0..3 {
        r.cmd(SessionCommand::SetProvisionalTalk(true));
        assert_eq!(r.gate(), Some(true));
        r.assert_flowing(&p, &format!("tur {round}: basılı"));
        r.cmd(SessionCommand::SetProvisionalTalk(false));
        assert_eq!(r.gate(), Some(false));
        r.settle();
        r.assert_quiet(&p, &format!("tur {round}: bırakıldı"));
    }
    // Kapı açılıp kapanırken eşe `MediaState` gitmez (kablo biçimi/bildirim değişmez).
    assert_eq!(p.media_states().len(), sent_before);
    // Yinelenen `false` zararsız.
    r.cmd(SessionCommand::SetProvisionalTalk(false));
    assert_eq!(r.gate(), Some(false));
}

// ---------------------------------------------------------------------------
// (c) 30 s emniyet sınırı
// ---------------------------------------------------------------------------

#[test]
fn provisional_talk_is_capped_at_thirty_seconds_per_press() {
    assert_eq!(PROVISIONAL_TALK_MAX, Duration::from_secs(30));
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    let pressed = r.now;
    // (`assert_flowing` her turda sahte saati 20 ms ilerletir; süreler basış anından sayılır.)
    r.assert_flowing(&p, "basılı");
    // Yinelenen `true` (arayüz yeniden gönderse) süreyi uzatmaz.
    r.advance_to(pressed + Duration::from_secs(20));
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.advance_to(pressed + Duration::from_millis(29_900));
    assert_eq!(r.gate(), Some(true), "29,9 s: hâlâ açık");
    r.advance_to(pressed + PROVISIONAL_TALK_MAX);
    assert_eq!(r.gate(), Some(false), "30 s: motor kapattı");
    assert_eq!(r.s.state(), SessionState::ConnectedProvisional);
    r.settle();
    r.assert_quiet(&p, "30 s sonra");
    // Review LOW-1: after the cap, a repeated `true` (no release in between) stays ignored.
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(
        r.gate(),
        Some(false),
        "sınırdan sonra bırakmadan `true` açmaz"
    );
    r.settle();
    r.assert_quiet(&p, "sınırdan sonra yinelenen true");
    // Release + press again opens it.
    r.cmd(SessionCommand::SetProvisionalTalk(false));
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    let pressed = r.now;
    assert_eq!(r.gate(), Some(true));
    r.assert_flowing(&p, "yeniden basış");
    r.advance_to(pressed + PROVISIONAL_TALK_MAX - Duration::from_millis(1));
    assert_eq!(r.gate(), Some(true));
    r.advance_to(pressed + PROVISIONAL_TALK_MAX);
    assert_eq!(r.gate(), Some(false), "her basış en çok 30 s");
}

/// T022-D7: the cap closed the gate and the session ended while the button was still held (no
/// `false`): the "wait for the release" flag does not carry over to a new provisional session.
#[test]
fn cap_flag_does_not_carry_over_to_a_new_provisional_session() {
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.assert_flowing(&p, "basılı");
    r.advance(PROVISIONAL_TALK_MAX);
    assert_eq!(r.gate(), Some(false), "30 s: motor kapattı");
    // The flag is really set: another `true` is ignored.
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(r.gate(), Some(false));
    r.cmd(SessionCommand::HangUp);
    assert_eq!(r.s.state(), SessionState::Idle);

    let p2 = to_provisional(&mut r);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(r.gate(), Some(true), "yeni oturumda ilk basış açar");
    r.assert_flowing(&p2, "yeni oturum, basılı");
}

// ---------------------------------------------------------------------------
// (d) kullanıcı susturması / sağırlaştırma kapı açık olsa da kazanır
// ---------------------------------------------------------------------------

#[test]
fn user_mute_and_deafen_win_over_the_open_gate() {
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    // Önce susturulmuş, sonra düğme.
    r.cmd(SessionCommand::SetMuted(true));
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(r.gate(), Some(true));
    r.settle();
    r.assert_quiet(&p, "susturulmuş + düğme");
    // Konuşurken susturma: hemen kesilir.
    r.cmd(SessionCommand::SetMuted(false));
    r.assert_flowing(&p, "susturma kalktı, düğme basılı");
    r.cmd(SessionCommand::SetMuted(true));
    r.settle();
    r.assert_quiet(&p, "konuşurken susturma");
    // Sağırlaştırma da kazanır.
    r.cmd(SessionCommand::SetMuted(false));
    r.cmd(SessionCommand::SetDeafened(true));
    r.settle();
    r.assert_quiet(&p, "sağır + düğme");
    // Kullanıcının seçimleri olduğu gibi kaldı (kapı onları değiştirmez).
    assert!(r.s.controller().user_deafened() && !r.s.controller().user_muted());
    r.cmd(SessionCommand::SetDeafened(false));
    r.assert_flowing(&p, "sağırlık kalktı, düğme basılı");
    r.cmd(SessionCommand::SetProvisionalTalk(false));
    r.settle();
    r.assert_quiet(&p, "bırakıldı");
}

// ---------------------------------------------------------------------------
// (e) kopma/iptal/red/zaman aşımı sonrası ve yeni geçici oturumda kapı kapalı
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Ending {
    LinkLost,
    HangUp,
    LocalReject,
    PeerReject,
    Timeout,
}

#[test]
fn gate_is_closed_after_every_ending_and_in_a_new_provisional_session() {
    for ending in [
        Ending::LinkLost,
        Ending::HangUp,
        Ending::LocalReject,
        Ending::PeerReject,
        Ending::Timeout,
    ] {
        let st = store(None);
        let before = st.raw_blob().unwrap().to_vec();
        let mut r = Rig::new(st.clone());
        let p = to_provisional(&mut r);
        r.cmd(SessionCommand::SetProvisionalTalk(true));
        r.assert_flowing(&p, &format!("{ending:?}: basılı"));
        match ending {
            Ending::LinkLost => {
                p.push(TransportEvent::Closed {
                    code: None,
                    by_peer: false,
                });
                r.tick();
            }
            Ending::HangUp => r.cmd(SessionCommand::HangUp),
            Ending::LocalReject => r.cmd(SessionCommand::ConfirmSas(false)),
            Ending::PeerReject => {
                p.push(TransportEvent::Control(ControlMessage::Bye {
                    reason: ByeReason::SasRejected,
                }));
                r.tick();
            }
            Ending::Timeout => r.advance(Duration::from_secs(121)),
        }
        assert_eq!(r.s.state(), SessionState::Idle, "{ending:?}");
        assert_eq!(r.gate(), None, "{ending:?}: kapı kavramı kalktı");
        assert!(!r.pipeline_up(), "{ending:?}: pipeline durdu");
        if matches!(ending, Ending::Timeout) {
            assert!(
                r.events.iter().any(
                    |e| matches!(e, SessionEvent::Ended(m) if *m == text::PROVISIONAL_TIMEOUT)
                )
            );
        }
        // Geç gelen `true` hiçbir şey açmaz.
        r.cmd(SessionCommand::SetProvisionalTalk(true));
        assert_eq!(r.gate(), None, "{ending:?}");
        // Depoya hiçbir şey yazılmadı (eşleşme yok).
        assert_eq!(st.raw_blob().unwrap().to_vec(), before, "{ending:?}");

        // Yeni geçici oturum (aynı oturum nesnesi): kapı yine kapalı başlar, ses gitmez.
        let p2 = to_provisional(&mut r);
        r.assert_quiet(&p2, &format!("{ending:?}: yeni geçici oturum"));
        assert_eq!(p2.1.audio(), 0, "{ending:?}");
        assert_eq!(r.tx_frames(), 0, "{ending:?}");
        r.cmd(SessionCommand::HangUp);
    }
}

// ---------------------------------------------------------------------------
// (f) Bağlı'ya geçince önceki susturma ve PTT durumu aynen geçerli (dört birleşim)
// ---------------------------------------------------------------------------

#[test]
fn connected_applies_previous_mute_and_ptt_exactly() {
    for (muted, ptt) in [(false, false), (true, false), (false, true), (true, true)] {
        let what = format!("muted={muted} ptt={ptt}");
        let mut r = Rig::new(store(None));
        if ptt {
            r.s.set_ptt_config(ptt_on());
        }
        if muted {
            r.cmd(SessionCommand::SetMuted(true));
        }
        let p = to_provisional(&mut r);
        // Geçici durumda düğmeyle konuşulup bırakılır (gerçek akış).
        r.cmd(SessionCommand::SetProvisionalTalk(true));
        if muted {
            r.settle();
            r.assert_quiet(&p, &format!("{what}: geçici, susturulmuş"));
        } else {
            r.assert_flowing(&p, &format!("{what}: geçici, basılı"));
        }
        r.cmd(SessionCommand::SetProvisionalTalk(false));
        r.settle();
        confirm_both(&mut r, &p);
        r.settle();
        // Ayarlar değişmedi.
        assert_eq!(r.s.controller().user_muted(), muted, "{what}");
        assert_eq!(r.s.controller().ptt_config().enabled, ptt, "{what}");
        assert_eq!(
            r.s.controller().ptt_config(),
            if ptt { ptt_on() } else { PttConfig::default() }.clamped()
        );
        // Eşe bildirilen son durum kullanıcının seçimi.
        assert_eq!(
            p.media_states().last().copied(),
            Some((muted, false)),
            "{what}"
        );
        match (muted, ptt) {
            (false, false) => r.assert_flowing(&p, &what),
            (true, false) => r.assert_quiet(&p, &what),
            (false, true) => {
                r.assert_quiet(&p, &format!("{what}: tuşa basılmadı"));
                r.s.set_ptt_gate(true);
                r.assert_flowing(&p, &format!("{what}: tuş basılı"));
                r.s.set_ptt_gate(false);
            }
            (true, true) => {
                r.s.set_ptt_gate(true);
                r.assert_quiet(&p, &format!("{what}: tuş basılı ama susturulmuş"));
                r.s.set_ptt_gate(false);
            }
        }
        r.cmd(SessionCommand::HangUp);
    }
}

/// (f) ek: düğme basılıyken eşin onayı gelip `Bağlı`ya geçilirse PTT kullanıcısında mikrofon
/// açık kalmaz (düğmenin bastığı PTT kapısı bırakılır; yalnız kısa PTT kuyruğu).
#[test]
fn held_button_at_confirmation_does_not_keep_ptt_open() {
    let mut r = Rig::new(store(None));
    r.s.set_ptt_config(ptt_on());
    let p = to_provisional(&mut r);
    r.cmd(SessionCommand::ConfirmSas(true));
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.assert_flowing(&p, "basılı");
    // Eşin onayı düğme hâlâ basılıyken gelir.
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    assert_eq!(r.gate(), None);
    r.settle();
    // PTT kuyruğu (180 ms) + uygulanma payı.
    assert!(r.wait(|r| !r.s.controller().media_status().applied.ptt_pressed));
    std::thread::sleep(Duration::from_millis(400));
    r.tick();
    r.assert_quiet(&p, "Bağlı, PTT tuşu basılmadı");
    // Geç gelen `false` (arayüz bırakması) Bağlı'da etkisiz ve zararsız.
    r.cmd(SessionCommand::SetProvisionalTalk(false));
    r.assert_quiet(&p, "geç bırakma");
    // Açık mikrofon kullanıcısı aynı durumda konuşmaya devam eder (normal kural).
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    r.cmd(SessionCommand::ConfirmSas(true));
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    p.push(TransportEvent::Control(ControlMessage::SasConfirmed));
    r.tick();
    assert_eq!(r.s.state(), SessionState::Connected);
    r.assert_flowing(&p, "Bağlı, açık mikrofon");
}

// ---------------------------------------------------------------------------
// (g) genel bas-konuş tuşu geçici durumda ses göndermez
// ---------------------------------------------------------------------------

#[test]
fn global_ptt_key_does_not_send_while_provisional() {
    for ptt in [true, false] {
        let mut r = Rig::new(store(None));
        if ptt {
            r.s.set_ptt_config(ptt_on());
        }
        let p = to_provisional(&mut r);
        r.s.set_ptt_gate(true);
        r.tick();
        assert!(!r.s.controller().media_status().applied.ptt_pressed);
        r.assert_quiet(&p, &format!("ptt={ptt}: genel tuş basılı"));
        // Pencere düğmesi tek başına yeterli (PTT kipinde de; genel tuş gerekmez).
        r.s.set_ptt_gate(false);
        r.cmd(SessionCommand::SetProvisionalTalk(true));
        r.assert_flowing(&p, &format!("ptt={ptt}: pencere düğmesi"));
        // Düğme basılıyken genel tuşun bırakılması düğmeyi kesmez.
        r.s.set_ptt_gate(true);
        r.s.set_ptt_gate(false);
        r.assert_flowing(&p, &format!("ptt={ptt}: genel tuş bırakıldı, düğme basılı"));
        r.cmd(SessionCommand::SetProvisionalTalk(false));
        r.settle();
        r.assert_quiet(&p, &format!("ptt={ptt}: düğme bırakıldı"));
        // Geçici durumda basılan genel tuş Bağlı'ya taşınmaz (yeniden basmak gerekir).
        r.s.set_ptt_gate(true);
        confirm_both(&mut r, &p);
        r.settle();
        if ptt {
            r.assert_quiet(&p, "Bağlı: geçici durumdaki basış taşınmadı");
            r.s.set_ptt_gate(true);
            r.assert_flowing(&p, "Bağlı: yeni basış");
        }
        r.cmd(SessionCommand::HangUp);
    }
}

/// Geçici durumda PTT ayarı değişirse açık düğme kapanır ve düğmenin bastığı PTT kapısı
/// bırakılır (Bağlı'ya basılı taşınmaz).
#[test]
fn ptt_setting_change_while_talking_closes_the_gate() {
    let mut r = Rig::new(store(None));
    r.s.set_ptt_config(ptt_on());
    let p = to_provisional(&mut r);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.assert_flowing(&p, "basılı");
    r.s.set_ptt_config(PttConfig {
        tail_ms: 0,
        ..ptt_on()
    });
    assert_eq!(r.gate(), Some(false));
    r.settle();
    r.assert_quiet(&p, "ayar değişti");
    confirm_both(&mut r, &p);
    r.settle();
    r.assert_quiet(&p, "Bağlı: PTT basılı taşınmadı");
}

// ---------------------------------------------------------------------------
// (h) kayıtlı eş araması geçici kapıdan etkilenmez
// ---------------------------------------------------------------------------

#[test]
fn paired_call_is_not_affected_by_the_gate() {
    let mut r = Rig::new(store(Some(PEER)));
    let p = paired_call(&mut r);
    assert_eq!(r.gate(), None);
    // Düğme olmadan ses akar (bugünkü davranış).
    r.assert_flowing(&p, "eşleşmiş arama");
    assert!(
        r.events
            .iter()
            .all(|e| !matches!(e, SessionEvent::SasPrompt { .. }))
    );
    // Susturma normal çalışır ve eşe bildirilir.
    r.cmd(SessionCommand::SetMuted(true));
    r.settle();
    r.assert_quiet(&p, "eşleşmiş arama, susturuldu");
    assert_eq!(p.media_states().last().copied(), Some((true, false)));
    r.cmd(SessionCommand::SetMuted(false));
    r.assert_flowing(&p, "eşleşmiş arama, susturma kalktı");
    r.cmd(SessionCommand::HangUp);
    assert_eq!(r.gate(), None);
}

// ---------------------------------------------------------------------------
// (i) geçici durum dışında komut yok sayılır
// ---------------------------------------------------------------------------

#[test]
fn talk_command_is_ignored_outside_provisional() {
    // Boşta / dinlerken: hiçbir şey değişmez.
    let mut r = Rig::new(store(Some(PEER)));
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(r.gate(), None);
    assert_eq!(r.s.state(), SessionState::Idle);
    r.cmd(SessionCommand::CreateRoom);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(r.gate(), None);
    r.cmd(SessionCommand::CancelInvite);

    // Bağlı (eşleşmiş arama) + kullanıcı susturmuş: komut susturmayı aşmaz.
    let p = paired_call(&mut r);
    r.cmd(SessionCommand::SetMuted(true));
    r.settle();
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    assert_eq!(r.gate(), None);
    r.settle();
    r.assert_quiet(&p, "Bağlı + susturulmuş + komut");
    r.cmd(SessionCommand::SetProvisionalTalk(false));
    r.cmd(SessionCommand::SetMuted(false));
    // Komut Bağlı'da kapatmaz da.
    r.assert_flowing(&p, "Bağlı, açık mikrofon");
    r.cmd(SessionCommand::HangUp);

    // Bağlı + PTT kullanıcısı: komut PTT'yi basmaz.
    let mut r = Rig::new(store(Some(PEER)));
    r.s.set_ptt_config(ptt_on());
    let p = paired_call(&mut r);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.settle();
    r.assert_quiet(&p, "Bağlı + PTT + komut");
    assert!(!r.s.controller().media_status().applied.ptt_pressed);
    r.cmd(SessionCommand::HangUp);

    // Geçici süre doldu (30 s sınırı) zamanlayıcısı Bağlı'da kalıntı bırakmaz.
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    confirm_both(&mut r, &p);
    r.advance(PROVISIONAL_TALK_MAX + Duration::from_secs(1));
    assert_eq!(r.gate(), None);
    r.assert_flowing(&p, "Bağlı, 30 s sonra da açık mikrofon");
}

// ---------------------------------------------------------------------------
// Review MEDIUM-1: unmute / sound-on while the gate is closed does not open it
// ---------------------------------------------------------------------------

#[test]
fn unmute_and_sound_on_do_not_open_the_closed_gate() {
    let mut r = Rig::new(store(None));
    let p = to_provisional(&mut r);
    r.settle();
    r.assert_quiet(&p, "başlangıç");
    r.cmd(SessionCommand::SetMuted(true));
    r.settle();
    r.cmd(SessionCommand::SetMuted(false));
    r.settle();
    r.assert_quiet(&p, "susturma aç-kapa, düğme yok");
    r.cmd(SessionCommand::SetDeafened(true));
    r.settle();
    r.cmd(SessionCommand::SetDeafened(false));
    r.settle();
    r.assert_quiet(&p, "ses kapa-aç, düğme yok");
    assert_eq!(r.gate(), Some(false), "kapı hâlâ kapalı");
    assert!(!r.s.controller().user_muted() && !r.s.controller().user_deafened());
    assert!(r.s.controller().media_status().requested_tx_muted);
    // The button still works afterwards.
    r.cmd(SessionCommand::SetProvisionalTalk(true));
    r.assert_flowing(&p, "düğme");
}
