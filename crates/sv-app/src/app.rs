//! eframe `App` uygulaması (UI ses yolunda değildir; gizliyken çizim istemez). Sahibi: T006/T012.
//!
//! - Motorla yalnız [`SessionHandle`] üzerinden konuşur: komutlar kanala yazılır, olaylar
//!   kanaldan okunur, durum atomiklerden okunur. Hiçbir çağrı bloke etmez; UI thread'i
//!   takılsa da görüşme sürer (kontrol ve ses thread'leri ayrıdır).
//! - Pencere gizli/küçültülmüşken eframe `ui` çağırmaz (çizim yok); `logic` yalnız motor
//!   yeni olay bildirince (`request_repaint`) çalışır ve olay kuyruğunu boşaltır.
//! - Varsayılan kip açık mikrofondur (denetleyici susturulmamış başlar). T011: platform
//!   köprüsü ([`PlatformBridge`]) tray, susturma/sağırlaştırma kısayolları, cihaz/güç/ağ olayları
//!   ve ikinci örnekten "göster" isteğini getirir. PTT (isteğe bağlı, ayar dosyasında tuş ve
//!   kip açıksa) `SessionHandle::set_ptt_gate` ile denetleyiciye gider; susturma her zaman
//!   önceliklidir. Reddedilen bırakma yeniden gönderilir, basma gönderilmez (kapalı-güvenli).
//! - Gizli pencere (tray'e kapatma, ADR-007 Ek A): gizliyken `ui` çizim yapmaz ve yeniden
//!   çizim istemez; uyandırma yalnız platform posta kutusundan tek `request_repaint`'tir.
//! - Davet metni, SAS kelimeleri ve IP loglanmaz.
//! - Gürültü azaltma (T008): giden zincir `sv-dsp` ile kurulur (varsayılan `Hafif`); "Gürültü
//!   azaltma" kutusu kipi [`DspControl`] üzerinden atomik olarak değiştirir (zincir yeniden
//!   kurulmaz, ses yolunda kilit/allocation yok). Seçim kalıcı değildir (ayar dosyası T011).

use std::sync::Arc;

use eframe::egui;
use std::time::{Duration, Instant};

use sv_core::engine::{EngineEvent, SessionCommand, SessionState};
use sv_core::pipeline::{NsMode, PttConfig};
use sv_core::redact::SecretString;
use sv_dsp::chain::{DspConfig, DspControl, build_rx_chain, build_tx_chain};
use sv_engine::adapt::AdaptSettings;
use sv_engine::controller::MediaConfirmWatch;
use sv_engine::events::{
    HotkeyStatus, MediaToggle, PttForwarder, may_hide_window, must_reveal_window,
};
use sv_engine::session::{
    BackendFactory, ChainFactories, ChainFactoryMaker, InternetAddress, RuntimeConfig,
    SessionError, SessionEvent, SessionHandle, StatusView, address_input_error_text,
    parse_internet_address,
};
use sv_secrets::store::SecretStore;

use crate::clipboard::Clipboard;
use crate::platform::{PlatformBridge, UiActions};
use crate::ui;

/// Komut kuyruğu doluyken gösterilir.
const BUSY_TEXT: &str = "Uygulama şu an meşgul; işlem alınamadı. Lütfen tekrar deneyin.";

/// Uygulamanın başlangıç girdileri.
pub struct Startup {
    /// Oturum yapılandırması.
    pub runtime: RuntimeConfig,
    /// Yedek: sabit port kullanılamazsa sistem seçer.
    pub runtime_fallback: RuntimeConfig,
    /// Sır deposu.
    pub store: Arc<dyn SecretStore>,
    /// Ses arka ucu kurucusu.
    pub backend: Option<fn() -> BackendFactory>,
    /// Güvenlik duvarı ön açıklaması daha önce gösterildi mi.
    pub firewall_note_seen: bool,
    /// Ön açıklama onaylanınca çağrılır (işaret dosyası).
    pub mark_firewall_note_seen: fn(),
    /// Tray'e küçültülmüş başla (ayar dosyası `ui.start_hidden`; yalnız tray varsa).
    pub start_hidden: bool,
    /// Kapatınca tray'de sür (ayar dosyası `ui.close_to_tray`; yalnız tray varsa).
    pub close_to_tray: bool,
    /// PTT yapılandırması (yalnız PTT tuşu atanmışsa etkin; yoksa açık mikrofon).
    pub ptt: PttConfig,
    /// Uyarlama (T009) açık/kapalı: ayar dosyası `[platform] adaptive_network` (varsayılan
    /// açık; REVIEW T009 O1). Başlangıçta bir kez okunur; UI denetimi T012.
    pub adapt: AdaptSettings,
}

/// DSP zinciri kurucuları (oturum thread'inde, RT dışında çağrılır). Kip `control`'dan
/// okunur; denetleyicinin `TxChainContext::ns_mode`'u kullanılmaz (kip yalnız atomikle
/// değişir, `SetNsMode` gönderilmez — zincir yeniden kurulursa NS yeniden uyarlanırdı).
/// T009: uyarlamalı jitter politikası ve encoder uyarlayıcısı da buradan kurulur; `adapt`
/// ayar dosyasından gelir (`AdaptSettings::default()` açık ya da `AdaptSettings::disabled()`;
/// UI anahtarı yok, T012).
fn chain_maker(control: DspControl, adapt: AdaptSettings) -> ChainFactoryMaker {
    Arc::new(move || {
        let ctl = control.clone();
        ChainFactories {
            tx: Some(Box::new(move |_ctx| {
                match build_tx_chain(&DspConfig::default(), &ctl) {
                    Ok(chain) => Some(chain),
                    Err(e) => {
                        tracing::warn!(error = %e, "app: dsp chain build failed");
                        None
                    }
                }
            })),
            rx: Some(Box::new(|_after_restart| Some(build_rx_chain()))),
            // T009: uyarlamalı jitter + encoder uyarlaması (varsayılan açık; kapalıysa sabit
            // jitter hedefi, encoder uyarlayıcısı yok).
            jitter: Some(adapt.jitter_policy_factory()),
            adapt: adapt.encoder_adapter(),
        }
    })
}

/// SAS istemi.
pub struct SasPrompt {
    pub words: [String; 4],
    pub replaces_pinned: bool,
    pub local_confirmed: bool,
    pub peer_confirmed: bool,
}

/// UI durumu (motor durumu `StatusView`'dadır).
pub struct SefaApp {
    pub startup: Option<Startup>,
    pub handle: Option<SessionHandle>,
    pub start_error: Option<&'static str>,
    pub show_firewall_note: bool,
    /// Ön açıklamadan sonra yapılacak ilk ağ işlemi.
    pub pending: Option<SessionCommand>,
    pub invite: Option<SecretString>,
    pub invite_copied: bool,
    pub invite_input: String,
    /// İki yönlü davet (T010): katılımcının host'a göndereceği yanıt kodu (bellekte).
    pub response: Option<SecretString>,
    pub response_copied: bool,
    /// Host: yapıştırılan yanıt kodu.
    pub response_input: String,
    /// "Dış adresimi otomatik bul" (STUN). Kalıcı değil: her açılışta kapalı.
    pub stun_enabled: bool,
    /// STUN sunucusu (boş = önerilen varsayılan).
    pub stun_server: String,
    pub peer_addr_input: String,
    /// Elle girilen internet adresi (isteğe bağlı; yalnız bellekte, loglanmaz).
    pub internet_addr_input: String,
    /// Ayrıştırılmış elle adaylar (oturum başlayınca motora verilir).
    pub invite_extra: Vec<InternetAddress>,
    pub sas: Option<SasPrompt>,
    pub message: Option<(&'static str, bool)>,
    pub watch: MediaConfirmWatch,
    pub status: StatusView,
    /// Birincil LAN adresi (önbellek; her karede soket açılmaz). Oturum başlarken ve ağ
    /// değişiminde yenilenir. Loglanmaz.
    pub lan_ip: Option<std::net::IpAddr>,
    /// Gürültü azaltma kipi (UI ↔ ses thread'i, atomik). Varsayılan `Hafif`.
    pub dsp: DspControl,
    /// "Gürültü azaltma" kutusu (açık = `Hafif`, kapalı = `Ham`).
    pub noise_reduction: bool,
    pub ctx: egui::Context,
    /// Platform köprüsü (T011; yoksa tray/kısayol yok).
    pub platform: Option<PlatformBridge>,
    /// Pencere uygulama tarafından gizlendi (tray). Gizliyken çizim/yeniden çizim yok.
    pub hidden: bool,
    /// Kapatma isteği tray'e gizlemek yerine uygulamayı kapatsın (tray "Çıkış").
    pub quitting: bool,
    /// Kısayol/tray/düğme ile susturma geçişi (iki hızlı basış iki geçiştir).
    pub mute_toggle: MediaToggle,
    /// Sağırlaştırma geçişi.
    pub deafen_toggle: MediaToggle,
    /// Oturuma verilecek PTT yapılandırması (platform thread'i yoksa açık mikrofon).
    pub ptt: PttConfig,
    /// PTT yapılandırması dolu kuyruk yüzünden henüz verilemedi.
    pub ptt_config_pending: bool,
    /// PTT kenarlarını oturuma iletir: dolu kuyrukta bırakma yeniden denenir (mikrofon açık
    /// kalmasın), oturum kapandıysa denenmez (sonsuz yeniden çizim yok; kapı kapalı sayılır).
    pub ptt_fwd: PttForwarder,
    /// Kısayol sağlığı (kayıt başarısız / yükseltilmiş ön plan; ipucu T012).
    pub hotkey_status: HotkeyStatus,
}

impl SefaApp {
    pub fn new(ctx: &egui::Context, startup: Startup, platform: Option<PlatformBridge>) -> Self {
        // Gizli başlangıç yalnız tray simgesi gerçekten oluşturulduysa (yoksa pencere geri
        // getirilemez).
        let hidden = may_hide_window(
            platform.as_ref().is_some_and(PlatformBridge::tray_active),
            startup.start_hidden,
        );
        // Kısayol yoksa (platform thread'i başlamadı) PTT kipi mikrofonu kalıcı kapatırdı.
        let ptt = if platform.is_some() {
            startup.ptt
        } else {
            PttConfig::default()
        };
        if hidden {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        Self {
            show_firewall_note: false,
            startup: Some(startup),
            handle: None,
            start_error: None,
            pending: None,
            invite: None,
            invite_copied: false,
            invite_input: String::new(),
            response: None,
            response_copied: false,
            response_input: String::new(),
            stun_enabled: false,
            stun_server: String::from(sv_net::discovery::stun::DEFAULT_STUN_SERVER),
            peer_addr_input: String::new(),
            internet_addr_input: String::new(),
            invite_extra: Vec::new(),
            sas: None,
            message: None,
            watch: MediaConfirmWatch::default(),
            status: StatusView::default(),
            lan_ip: None,
            dsp: DspControl::new(NsMode::Light),
            noise_reduction: true,
            ctx: ctx.clone(),
            platform,
            hidden,
            quitting: false,
            mute_toggle: MediaToggle::default(),
            deafen_toggle: MediaToggle::default(),
            ptt,
            ptt_config_pending: false,
            ptt_fwd: PttForwarder::default(),
            hotkey_status: HotkeyStatus::default(),
        }
    }

    /// PTT yapılandırmasını oturuma verir (yalnız PTT kipi açıksa; varsayılan açık mikrofon
    /// denetleyicinin kendi varsayılanıdır). Reddedilirse sonraki `logic`'te yeniden denenir.
    fn apply_ptt_config(&mut self) {
        self.ptt_config_pending = false;
        if !self.ptt.enabled {
            return;
        }
        if let Some(h) = self.handle.as_ref()
            && !h.set_ptt_config(self.ptt)
        {
            self.ptt_config_pending = true;
        }
    }

    /// PTT kenarı (platform posta kutusu). Basma reddedilirse gönderilmez (geç açılan mikrofon
    /// kapalı-güvenli değil); bırakma dolu kuyrukta yeniden denenir; oturum kapandıysa
    /// denenmez (`PttForwarder`).
    fn ptt_edge(&mut self, pressed: Option<bool>) {
        let Some(h) = self.handle.as_ref() else {
            self.ptt_fwd.reset();
            return;
        };
        self.ptt_fwd.edge(pressed, &mut |p| h.try_set_ptt_gate(p));
    }

    /// Susturmayı `n` kez değiştirir (düğme `n = 1`; kısayol/tray birikmiş sayı). Çift sayı
    /// değişiklik değildir. Komut reddedilirse son istek unutulur (yayınlanan duruma dönülür).
    pub fn toggle_mute(&mut self, n: u32) {
        let Some(v) = self
            .mute_toggle
            .toggle_n(self.status.user_muted, n, Instant::now())
        else {
            return;
        };
        if !self.send(SessionCommand::SetMuted(v)) {
            self.mute_toggle.reset();
        }
    }

    /// Sağırlaştırmayı `n` kez değiştirir.
    pub fn toggle_deafen(&mut self, n: u32) {
        let Some(v) = self
            .deafen_toggle
            .toggle_n(self.status.user_deafened, n, Instant::now())
        else {
            return;
        };
        if !self.send(SessionCommand::SetDeafened(v)) {
            self.deafen_toggle.reset();
        }
    }

    /// Pencereyi gösterir ve öne getirir (tray "Göster", ikinci örnek).
    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Platform posta kutusunu boşaltır ve istenenleri uygular (UI thread'i, `logic`).
    fn platform_logic(&mut self, ctx: &egui::Context) {
        let Some(p) = self.platform.as_mut() else {
            return;
        };
        let a: UiActions = p.poll(self.handle.as_ref());
        let retry = p.retry_pending();
        p.sync_tray(&self.status);
        self.ptt_edge(a.ptt);
        if self.ptt_config_pending {
            self.apply_ptt_config();
        }
        if a.mute_toggles > 0 {
            self.toggle_mute(a.mute_toggles);
        }
        if a.deafen_toggles > 0 {
            self.toggle_deafen(a.deafen_toggles);
        }
        if a.show {
            self.show_window(ctx);
        }
        if a.quit {
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(s) = a.hotkey_status {
            self.hotkey_status = s;
        }
        // Tray simgesi yoksa (platform thread'i durdu) gizli pencere geri gelir.
        let tray = self
            .platform
            .as_ref()
            .is_some_and(PlatformBridge::tray_active);
        if must_reveal_window(self.hidden, tray) {
            self.show_window(ctx);
        }
        // Oturum kuyruğu doluydu: cihaz/ağ olayı atılmaz, kısa süre sonra yeniden denenir
        // (gizliyken de; yalnız bekleyen olay varken, sınırlı).
        if retry {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // Reddedilen PTT bırakması mikrofonu açık bırakmasın: kısa aralıkla yeniden dene.
        if self.ptt_fwd.release_pending() || self.ptt_config_pending {
            ctx.request_repaint_after(Duration::from_millis(10));
        }
    }

    /// Kapatma isteği: ayar açıksa ve tray varsa pencere gizlenir, uygulama sürer.
    fn close_to_tray(&mut self, ctx: &egui::Context) {
        if self.quitting || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let tray = self
            .platform
            .as_ref()
            .is_some_and(PlatformBridge::tray_active);
        let wanted = self.startup.as_ref().is_some_and(|s| s.close_to_tray);
        if may_hide_window(tray, wanted) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden = true;
        }
    }

    /// Ağ gerektiren komut: oturum henüz başlamadıysa (ilk dinleme) önce güvenlik duvarı
    /// ön açıklaması gösterilir; onaydan sonra oturum başlar ve komut gönderilir.
    pub fn network_command(&mut self, cmd: SessionCommand) {
        if self.handle.is_some() {
            self.send(cmd);
            return;
        }
        let seen = self.startup.as_ref().is_some_and(|s| s.firewall_note_seen);
        self.pending = Some(cmd);
        if seen {
            self.start_session();
        } else {
            self.show_firewall_note = true;
        }
    }

    /// Ön açıklama onaylandı.
    pub fn firewall_note_accepted(&mut self) {
        self.show_firewall_note = false;
        if let Some(s) = self.startup.as_mut() {
            (s.mark_firewall_note_seen)();
            s.firewall_note_seen = true;
        }
        self.start_session();
    }

    /// Ön açıklama reddedildi: ağ işlemi yapılmaz.
    pub fn firewall_note_declined(&mut self) {
        self.show_firewall_note = false;
        self.pending = None;
    }

    /// Oturumu başlatır (uç nokta burada bağlanır: Windows'un güvenlik duvarı istemi bu anda
    /// çıkabilir). Kayıtlı eşleşme varsa oturum hemen başlar (`ensure_started`).
    pub fn start_session(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let Some(s) = self.startup.as_ref() else {
            return;
        };
        let ctx = self.ctx.clone();
        let notify: sv_engine::session::Notifier = Arc::new(move || ctx.request_repaint());
        let chains = chain_maker(self.dsp.clone(), s.adapt);
        let started = SessionHandle::start_with_chains(
            s.runtime.clone(),
            s.store.clone(),
            s.backend.map(|f| f()),
            Some(notify.clone()),
            Some(chains.clone()),
        )
        .or_else(|e| match e {
            // Sabit port doluysa sistem seçsin (eşleşmiş aramada adresi karşı taraf girer).
            SessionError::Net(_) => SessionHandle::start_with_chains(
                s.runtime_fallback.clone(),
                s.store.clone(),
                s.backend.map(|f| f()),
                Some(notify),
                Some(chains),
            ),
            other => Err(other),
        });
        match started {
            Ok(h) => {
                self.handle = Some(h);
                self.refresh_lan_ip();
                self.start_error = None;
                // PTT kipi ilk komuttan (ve pipeline'dan) önce.
                self.apply_ptt_config();
                // Ön açıklamadan önce girilmiş internet adresi (davet adayı).
                if !self.invite_extra.is_empty()
                    && let Some(h) = self.handle.as_ref()
                    && !h.set_invite_extra_candidates(&self.invite_extra)
                {
                    self.message = Some((BUSY_TEXT, true));
                }
                // Ön açıklamadan önce açılmış STUN anahtarı.
                if self.stun_enabled {
                    self.apply_stun();
                }
                // Ön açıklamadan önce girilmiş eş adresi (eşleşmiş arama) komuttan önce verilir.
                let _ = self.apply_peer_address();
                if let Some(cmd) = self.pending.take() {
                    self.send(cmd);
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "app: session start failed");
                self.pending = None;
                self.start_error = Some(match e {
                    SessionError::Store(_) => sv_engine::session::text::STORE_FAILED,
                    SessionError::Net(ref n) => sv_engine::session::net_error_text(n),
                    _ => "Uygulama başlatılamadı. Yeniden başlatmayı deneyin.",
                });
            }
        }
    }

    /// "Gürültü azaltma" kutusu: açık = `Hafif`, kapalı = `Ham`. Görüşme sürerken de anında
    /// uygulanır (20 ms yumuşak geçiş).
    pub fn set_noise_reduction(&mut self, on: bool) {
        self.noise_reduction = on;
        self.dsp
            .set_mode(if on { NsMode::Light } else { NsMode::Raw });
    }

    /// Komutu oturuma verir. `false`: oturum yok ya da sınırlı kuyruk dolu (komut atıldı;
    /// meşgul iletisi gösterilir, UI bloke olmaz).
    pub fn send(&mut self, cmd: SessionCommand) -> bool {
        let Some(h) = self.handle.as_ref() else {
            return false;
        };
        if h.command(cmd) {
            return true;
        }
        self.message = Some((BUSY_TEXT, true));
        false
    }

    /// "Oda oluştur": isteğe bağlı internet adresi ayrıştırılır (yalnız IP; alan adı
    /// çözümlenmez); geçersizse oda açılmaz. Geçerliyse davette LAN adresinden önce yer alır.
    pub fn create_room(&mut self) {
        let extra = match parse_internet_address(&self.internet_addr_input) {
            Ok(a) => a.into_iter().collect::<Vec<_>>(),
            Err(e) => {
                self.message = Some((address_input_error_text(e), true));
                return;
            }
        };
        self.message = None;
        self.invite_extra = extra;
        if let Some(h) = self.handle.as_ref()
            && !h.set_invite_extra_candidates(&self.invite_extra)
        {
            self.message = Some((BUSY_TEXT, true));
            return;
        }
        self.network_command(SessionCommand::CreateRoom);
    }

    /// Eş adresi girdisini çözer ve oturuma verir. Boşsa oturum depodaki (kayıtlı) adresi
    /// kullanır; girilen adres önceliklidir. Girilen metin diske yazılmaz; yalnız bu adresle
    /// eşleşmiş eşe bağlanılırsa bağlantının uzak adresi DPAPI kaydına girer (T006-O3).
    pub fn apply_peer_address(&mut self) -> bool {
        let text = self.peer_addr_input.trim();
        if text.is_empty() {
            return true;
        }
        match text.parse::<std::net::SocketAddr>() {
            Ok(a) => match self.handle.as_ref() {
                Some(h) if !h.set_peer_address(a) => {
                    self.message = Some((BUSY_TEXT, true));
                    false
                }
                _ => true,
            },
            Err(_) => {
                self.message = Some(("Adres biçimi: 192.168.1.20:47820", true));
                false
            }
        }
    }

    fn on_event(&mut self, e: SessionEvent) {
        match e {
            SessionEvent::State(s) => {
                if !matches!(s, SessionState::Listening) {
                    self.drop_invite();
                    self.response_input.clear();
                }
                if !matches!(s, SessionState::Connecting) {
                    self.response = None;
                    self.response_copied = false;
                }
                if !matches!(s, SessionState::ConnectedProvisional) {
                    self.sas = None;
                }
            }
            SessionEvent::InviteReady(code) => {
                self.invite = Some(code);
                self.invite_copied = false;
            }
            SessionEvent::ResponseReady(code) => {
                self.response = Some(code);
                self.response_copied = false;
            }
            SessionEvent::SasPrompt {
                words,
                replaces_pinned,
            } => {
                self.sas = Some(SasPrompt {
                    words,
                    replaces_pinned,
                    local_confirmed: false,
                    peer_confirmed: false,
                });
            }
            SessionEvent::PeerConfirmedSas => {
                if let Some(s) = self.sas.as_mut() {
                    s.peer_confirmed = true;
                }
            }
            SessionEvent::Paired => {
                self.message = Some(("Eşleşme tamamlandı. Artık davetsiz arayabilirsiniz.", false));
            }
            SessionEvent::Ended(m) | SessionEvent::Notice(m) => self.message = Some((m, false)),
            SessionEvent::Error(m) => self.message = Some((m, true)),
            SessionEvent::Engine(EngineEvent::NetworkChanged | EngineEvent::ResumedFromSleep) => {
                self.refresh_lan_ip();
            }
            SessionEvent::Engine(EngineEvent::AudioDeviceStateChanged { .. }) => {}
            SessionEvent::Engine(_) => {}
        }
    }

    /// LAN adresini yeniden belirler (yalnız oturum başında ve ağ değişiminde; UDP soketi
    /// açar, paket göndermez).
    fn refresh_lan_ip(&mut self) {
        self.lan_ip = sv_engine::session::primary_lan_ip();
    }

    /// Oda kapanınca davet bellekten atılır. Pano temizlenmez (ADR-002 / REVIEW S-08).
    fn drop_invite(&mut self) {
        self.invite = None;
        self.invite_copied = false;
    }

    pub fn copy_invite(&mut self) {
        let Some(code) = self.invite.as_ref() else {
            return;
        };
        match Clipboard::copy_secret(code.expose()) {
            Ok(()) => self.invite_copied = true,
            Err(_) => {
                self.message = Some(("Pano kullanılamadı; kodu elle seçip kopyalayın.", true));
            }
        }
    }

    /// "Dış adresimi otomatik bul" anahtarını oturuma uygular (yalnız bellekte).
    pub fn apply_stun(&mut self) {
        let Some(h) = self.handle.as_ref() else {
            return;
        };
        let server = self.stun_enabled.then_some(self.stun_server.as_str());
        match h.set_stun(server) {
            Ok(true) => {}
            Ok(false) => self.message = Some((BUSY_TEXT, true)),
            Err(_) => {
                self.message = Some((
                    "Sunucu adresi anlaşılamadı. Örnek: stun.cloudflare.com:3478",
                    true,
                ));
            }
        }
    }

    pub fn copy_response(&mut self) {
        let Some(code) = self.response.as_ref() else {
            return;
        };
        match Clipboard::copy_secret(code.expose()) {
            Ok(()) => self.response_copied = true,
            Err(_) => {
                self.message = Some(("Pano kullanılamadı; kodu elle seçip kopyalayın.", true));
            }
        }
    }

    pub fn paste_response(&mut self) {
        match Clipboard::paste_text() {
            Ok(t) => self.response_input = t.trim().to_owned(),
            Err(_) => self.message = Some(("Panoda metin bulunamadı.", true)),
        }
    }

    /// Host: katılımcının yanıt kodunu oturuma verir.
    pub fn accept_response(&mut self) {
        let text = std::mem::take(&mut self.response_input);
        if text.trim().is_empty() {
            return;
        }
        self.message = None;
        self.send(SessionCommand::AcceptInviteResponse(SecretString::new(
            text,
        )));
    }

    pub fn paste_invite(&mut self) {
        match Clipboard::paste_text() {
            Ok(t) => self.invite_input = t.trim().to_owned(),
            Err(_) => self.message = Some(("Panoda metin bulunamadı.", true)),
        }
    }

    pub fn join(&mut self) {
        let text = std::mem::take(&mut self.invite_input);
        if text.trim().is_empty() {
            return;
        }
        self.message = None;
        self.network_command(SessionCommand::JoinWithInvite(SecretString::new(text)));
    }

    pub fn confirm_sas(&mut self, ok: bool) {
        // Yalnız komut kabul edildiyse işaretlenir; reddedilirse düğmeler kalır (DÜŞÜK-A).
        if self.send(SessionCommand::ConfirmSas(ok))
            && let Some(s) = self.sas.as_mut()
        {
            s.local_confirmed = ok;
        }
    }

    /// Medya göstergesi (T005-D4: `confirmed` olmadan "uygulandı" denmez).
    pub fn media_indicator(&mut self, now: Instant) -> sv_engine::controller::MediaIndicator {
        sv_engine::session::media_indicator(&self.status, &mut self.watch, now)
    }
}

impl eframe::App for SefaApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Gizliyken de çağrılır (motor bildirince): olay kuyruğu boşaltılır, çizim yapılmaz.
        let mut events = Vec::new();
        if let Some(h) = self.handle.as_ref() {
            while let Some(e) = h.try_event() {
                events.push(e);
            }
            self.status = h.status();
        }
        for e in events {
            self.on_event(e);
        }
        // Atılmış bir `State` olayı eski SAS kelimelerini yeni bağlantıda bırakamaz: yoklanan
        // durum `BağlıGeçici` değilse istem (yerel onay bayrağıyla birlikte) silinir (DÜŞÜK-B).
        if self.status.state != SessionState::ConnectedProvisional {
            self.sas = None;
        }
        self.platform_logic(ctx);
        self.close_to_tray(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // eframe gizli (SW_HIDE) pencerede de `ui` çağırabilir (ADR-007 Ek A): çizim ve
        // yeniden çizim isteği yok.
        if self.hidden {
            return;
        }
        ui::draw(self, ui);
        // Onay bekleyen medya durumu ya da süren bağlantı kurulumu: görünürken yavaş yenile.
        let busy = matches!(
            self.status.state,
            SessionState::Connecting | SessionState::Authenticating | SessionState::Reconnecting
        ) || (self.status.media_on && !self.status.confirmed);
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.drop_invite();
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
        // Tray simgesi ve kayıtlar uygulama kapanırken kaldırılır.
        self.platform = None;
    }
}
