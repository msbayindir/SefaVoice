//! eframe `App` uygulaması (UI ses yolunda değildir; gizliyken çizim istemez). Sahibi: T006/T012.
//!
//! - Motorla yalnız [`SessionHandle`] üzerinden konuşur: komutlar kanala yazılır, olaylar
//!   kanaldan okunur, durum atomiklerden okunur. Hiçbir çağrı bloke etmez; UI thread'i
//!   takılsa da görüşme sürer (kontrol ve ses thread'leri ayrıdır).
//! - Pencere gizli/küçültülmüşken eframe `ui` çağırmaz (çizim yok); `logic` yalnız motor
//!   yeni olay bildirince (`request_repaint`) çalışır ve olay kuyruğunu boşaltır.
//! - Varsayılan kip açık mikrofondur (denetleyici susturulmamış başlar). T011: platform
//!   köprüsü ([`PlatformBridge`]) tray, susturma/sağırlaştırma kısayolları, cihaz/güç/ağ olayları
//!   ve ikinci örnekten "göster" isteğini getirir. PTT (isteğe bağlı, tuş atanmışsa)
//!   `SessionHandle::set_ptt_gate` ile denetleyiciye gider; susturma her zaman önceliklidir.
//! - Gizli pencere (tray'e kapatma, ADR-007 Ek A): gizliyken `ui` çizim yapmaz ve yeniden
//!   çizim istemez; uyandırma yalnız platform posta kutusundan tek `request_repaint`'tir.
//! - Davet metni, SAS kelimeleri, anahtar, cihaz adı/kimliği, tuş kodu ve IP loglanmaz.
//! - T012: bütün kararlar [`crate::vm`] görünüm-modellerinde. Ayarlar tek kaynaktır
//!   (`SettingsFile`): giden kip (`voice.ns_mode` → [`DspControl`], T008A-F10), bas-konuş,
//!   kısayollar, cihazlar, port, uyarlama, tepsi davranışı; değişiklik UI thread'i dışında
//!   kaydedilir ([`SettingsSaver`]). SAS onayı bağlantı nesline bağlıdır (T006-D3).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use eframe::egui;

use sv_core::audio::{AudioBackend, DeviceId, DeviceInfo, Direction};
use sv_core::engine::{AudioDeviceState, EngineEvent, SessionCommand, SessionState};
use sv_core::pipeline::{NsMode, PttConfig};
use sv_core::redact::{PublicKey, SecretString};
use sv_dsp::chain::{DspConfig, DspControl, build_rx_chain, build_tx_chain};
use sv_engine::adapt::AdaptSettings;
use sv_engine::controller::MediaConfirmWatch;
use sv_engine::events::{
    GateSend, HotkeyStatus, MediaToggle, PttForwarder, may_hide_window, must_reveal_window,
};
use sv_engine::meter::{LevelMeter, NsWatch, attach_rx_meter, attach_tx_meter, watch_ns};
use sv_engine::mic_test::{MicTest, MicTestConfig, MicTestPhase};
use sv_engine::session::{
    BackendFactory, CallStatsView, ChainFactories, ChainFactoryMaker, InternetAddress,
    RuntimeConfig, SessionError, SessionEvent, SessionHandle, StatusView,
};
use sv_platform::settings_store::{LoadNote, SettingsFile};
use sv_secrets::store::SecretStore;

use crate::clipboard::Clipboard;
use crate::platform::{PlatformBridge, UiActions};
use crate::settings_saver::{SettingsSaver, Submit};
use crate::ui;
use crate::vm;
use crate::vm::confirm::{ConfirmFlow, Destructive};
use crate::vm::hotkey::{AssignInput, AssignOutcome, KeyAssign, KeySlot};
use crate::vm::i18n::{self as tx, Lang, Message, Text};
use crate::vm::meter::{MeterLine, MeterWatch, Who};
use crate::vm::sas::SasGate;
use crate::vm::warnings::{ManualV6, NsFallbackTracker};

/// Komut kuyruğu doluyken gösterilir.
const BUSY_TEXT: Message = Message::App(tx::BUSY);
/// "The clipboard is not available" (copying a code failed).
const CLIPBOARD_UNAVAILABLE: Message = Message::App(tx::CLIPBOARD_UNAVAILABLE);
/// "No text on the clipboard" (pasting failed).
const CLIPBOARD_EMPTY: Message = Message::App(tx::CLIPBOARD_EMPTY);

/// Uygulamanın başlangıç girdileri.
pub struct Startup {
    /// Sır deposu.
    pub store: Arc<dyn SecretStore>,
    /// Ses arka ucu kurucusu.
    pub backend: Option<fn() -> BackendFactory>,
    /// Güvenlik duvarı ön açıklaması daha önce gösterildi mi.
    pub firewall_note_seen: bool,
    /// Ön açıklama onaylanınca çağrılır (işaret dosyası).
    pub mark_firewall_note_seen: fn(),
    /// Yüklenen ayarlar (tek doğruluk kaynağı; T012).
    pub settings: SettingsFile,
    /// Ayar dosyası nasıl yüklendi (T011-D6 uyarısı).
    pub load_note: LoadNote,
    /// Bu çalıştırmada ayarlar kaydedilmez.
    pub read_only: bool,
    /// Ayar yazıcısı (UI thread'i dışında).
    pub saver: SettingsSaver,
}

/// Görüşme ölçümleri (T012-E): giden/gelen seviye ve NS düşüş gözlemi. Uygulama ömrü
/// boyunca tek; her yeni zincir aynı ölçerlere yazar.
#[derive(Debug, Clone, Default)]
pub struct CallProbes {
    pub tx_meter: Arc<LevelMeter>,
    pub rx_meter: Arc<LevelMeter>,
    pub ns_watch: Arc<NsWatch>,
}

/// Mikrofon testi (T012-E) ve onun kendi kip denetimi (A/B; kaydedilmez).
pub struct MicTestUi {
    pub test: Option<MicTest>,
    /// Son testin bitiş evresi (metni gösterilir).
    pub last: Option<MicTestPhase>,
    pub started: Option<Instant>,
    /// Testin giden kipi: ayardan kopyalanır, A/B yalnız bunu değiştirir.
    pub dsp: DspControl,
    /// "Kendimi duy" (varsayılan kapalı: hoparlörde çınlama olmasın).
    pub loopback: bool,
    pub meter: Arc<LevelMeter>,
    pub watch: MeterWatch,
    /// T025-D4: gürültü azaltma bu testte hafif kipe düştü mü (her testte yeni).
    pub ns_watch: Arc<NsWatch>,
}

// T025: arayüzün `Yüksek (yapay zekâ)` seçeneği ile motorun derlenmiş olması aynı şeydir.
const _: () = assert!(vm::settings::HIGH_OFFERED == sv_dsp::chain::HIGH_AVAILABLE);

/// DSP zinciri kurucuları (oturum thread'inde, RT dışında çağrılır). Kip `control`'dan
/// okunur; denetleyicinin `TxChainContext::ns_mode`'u kullanılmaz (kip yalnız atomikle
/// değişir, `SetNsMode` gönderilmez — zincir yeniden kurulursa NS yeniden uyarlanırdı).
/// Kipin tek kaynağı ayar dosyasının `voice.ns_mode` alanıdır (T008A-F10).
///
/// T012-E: seviye ölçerleri ve NS düşüş gözlemi zincirlerin genişleme noktalarıyla bağlanır
/// (`sv_engine::meter`): her zincirin sonunda bir ölçüm aşaması ve NS motorunun etrafında
/// geçirgen bir sarmalayıcı. Zincirde yer yoksa görüşme yine çalışır; ölçüm olmadığı için
/// gösterge görünmez.
fn chain_maker(
    control: DspControl,
    adapt: AdaptSettings,
    probes: &CallProbes,
) -> ChainFactoryMaker {
    let probes = probes.clone();
    Arc::new(move || {
        let ctl = control.clone();
        let tx_probes = probes.clone();
        let rx_meter = Arc::clone(&probes.rx_meter);
        ChainFactories {
            tx: Some(Box::new(move |_ctx| {
                match build_tx_chain(&DspConfig::default(), &ctl) {
                    Ok(mut chain) => {
                        watch_ns(&mut chain, &tx_probes.ns_watch);
                        let _ = attach_tx_meter(&mut chain, &tx_probes.tx_meter);
                        Some(chain)
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "app: dsp chain build failed");
                        None
                    }
                }
            })),
            rx: Some(Box::new(move |_after_restart| {
                let mut chain = build_rx_chain();
                let _ = attach_rx_meter(&mut chain, &rx_meter);
                Some(chain)
            })),
            jitter: Some(adapt.jitter_policy_factory()),
            adapt: adapt.encoder_adapter(),
        }
    })
}

/// T019: the operating system's interface language for `UiLanguage::Auto`: the Windows
/// display language (`GetUserDefaultUILanguage`, not the regional format). Read at start
/// (UI/main thread, never on the audio path); not logged.
#[cfg(windows)]
pub(crate) fn os_lang() -> Lang {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    // SAFETY: takes no arguments and only returns the calling user's display-language id;
    // no pointer is passed or kept.
    let id = unsafe { GetUserDefaultUILanguage() };
    tx::lang_from_langid(id)
}

/// T019: the operating system's interface language for `UiLanguage::Auto`: the first of the
/// user's preferred languages (`tr-TR`, `en-US` …; empty list = English). Read at start;
/// not logged.
#[cfg(target_os = "macos")]
pub(crate) fn os_lang() -> Lang {
    let langs = objc2_foundation::NSLocale::preferredLanguages();
    tx::lang_from_locale(langs.firstObject().map(|s| s.to_string()).as_deref())
}

/// Pages (T017: two tabs; trust, statistics and diagnostics live under Settings → Advanced).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// The main screen: one job per state (`vm::wizard::screen`).
    Call,
    /// Sound, shortcuts, general, connection, advanced.
    Settings,
}

/// Cihaz listesi (çalışan bir yardımcı thread'den gelir).
type DeviceList = Result<Vec<DeviceInfo>, ()>;

/// UI durumu (motor durumu `StatusView`'dadır).
pub struct SefaApp {
    pub startup: Option<Startup>,
    pub handle: Option<SessionHandle>,
    pub start_error: Option<Message>,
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
    /// T016-C: bu tarafın adres kodu (bellekte; yalnız adres içerir, loglanmaz).
    pub address_code: Option<SecretString>,
    pub address_code_copied: bool,
    /// T016-C: karşı tarafın yapıştırılan adres kodu.
    pub address_code_input: String,
    /// T016-C: gelen arama uyarı sesi zamanlayıcısı.
    pub beep: vm::beep::BeepTimer,
    /// "Dış adresimi otomatik bul" (STUN). T016-A: onay `settings.network`'te saklanır ve
    /// açılışta oradan okunur (varsayılan kapalı; açılışta sorgu yapılmaz). Değiştirmek için
    /// [`Self::set_stun_enabled`].
    pub stun_enabled: bool,
    /// STUN sunucusu (boş = önerilen varsayılan).
    pub stun_server: String,
    /// STUN seçimi dolu kuyruk yüzünden motora henüz verilemedi (özellikle geri alma; yeniden
    /// denenir).
    pub stun_pending: bool,
    /// T016-B: "Hazır bekle" seçimi dolu kuyruk yüzünden motora henüz verilemedi (yeniden
    /// denenir; kapatma kaybolmaz). Seçimin kendisi `settings.network.standby`'de.
    pub standby_pending: bool,
    /// T016-B inceleme DÜŞÜK-5a: gelen arama görünümünün ilk göründüğü an ("Kabul et" ancak
    /// `vm::connection::ACCEPT_ARM_DELAY` sonra, yalnız fare/dokunma tıklamasıyla çalışır).
    pub ring_shown_at: Option<std::time::Instant>,
    /// T016-A: sabit port alınamadı, bu çalıştırmada rastgele port kullanılıyor.
    pub port_fallback: bool,
    pub peer_addr_input: String,
    /// Elle girilen internet adresi (isteğe bağlı; yalnız bellekte, loglanmaz).
    pub internet_addr_input: String,
    /// Ayrıştırılmış elle adaylar (oturum başlayınca motora verilir).
    pub invite_extra: Vec<InternetAddress>,
    pub message: Option<(Message, bool)>,
    pub watch: MediaConfirmWatch,
    pub status: StatusView,
    /// Birincil LAN adresi (önbellek; her karede soket açılmaz). Loglanmaz.
    pub lan_ip: Option<std::net::IpAddr>,
    /// Gürültü azaltma kipi (UI ↔ ses thread'i, atomik); değeri `settings.voice.ns_mode`'dan.
    pub dsp: DspControl,
    pub ctx: egui::Context,
    /// Platform köprüsü (T011; yoksa tray/kısayol yok).
    pub platform: Option<PlatformBridge>,
    /// macOS (T015-B): kendiliğinden biten ses akışları → oturum (`AudioStreamLost`).
    #[cfg(target_os = "macos")]
    stream_lost: crate::stream_lost::StreamLostForwarder,
    /// Pencere uygulama tarafından gizlendi (tray). Gizliyken çizim/yeniden çizim yok.
    pub hidden: bool,
    /// Kapatma isteği tray'e gizlemek yerine uygulamayı kapatsın (tray "Çıkış").
    pub quitting: bool,
    pub mute_toggle: MediaToggle,
    pub deafen_toggle: MediaToggle,
    /// Oturuma verilen PTT yapılandırması (platform thread'i yoksa açık mikrofon).
    pub ptt: PttConfig,
    /// PTT yapılandırması dolu kuyruk yüzünden henüz verilemedi.
    pub ptt_config_pending: bool,
    pub ptt_fwd: PttForwarder,
    /// T022: the words screen's hold-to-talk edges (`SetProvisionalTalk`).
    pub talk: vm::sas::TalkLatch,
    /// T022: the hold-to-talk button was drawn in this UI pass (else it is released).
    talk_drawn: bool,
    /// Kısayol sağlığı (kayıt başarısız / yükseltilmiş ön plan).
    pub hotkey_status: HotkeyStatus,
    // --- T012 ---
    pub page: Page,
    /// Ayarlar (tek kaynak) ve kaydedilmemiş değişiklik.
    pub settings: SettingsFile,
    pub settings_dirty: bool,
    pub saver: SettingsSaver,
    pub load_note: LoadNote,
    pub read_only: bool,
    /// Oturumun başladığı andaki ayarlar (yeniden başlatma notu için).
    pub session_settings: Option<SettingsFile>,
    pub sas_gate: SasGate,
    pub confirm: ConfirmFlow,
    pub key_assign: KeyAssign,
    pub key_note: Option<Text>,
    /// Son okunan istatistik ve sabitlenmiş anahtar (kilit meşgulse eski değer kalır).
    pub stats: Option<CallStatsView>,
    pub pinned_key: Option<PublicKey>,
    pub dropped_events: Option<u64>,
    /// Cihaz listesi (yardımcı thread) ve süren listeleme.
    pub devices: Option<Vec<DeviceInfo>>,
    pub device_rx: Option<Receiver<DeviceList>>,
    pub device_error: bool,
    pub port_input: String,
    pub port_error: Option<Text>,
    /// Bu çalıştırmada Bluetooth mikrofon bildirildi.
    pub bluetooth_capture: bool,
    /// Bir ses akışı kayboldu ve henüz "çalışıyor" bildirilmedi.
    pub audio_lost: bool,
    /// Bu çalıştırmada kimlik yenilendi (motor iletisi): yeniden başlatılana dek eski parmak
    /// izi "güncel" gösterilmez, güven işlemleri kapalı (T012 DÜŞÜK-2).
    pub identity_renewed: bool,
    // --- T012-E ---
    pub probes: CallProbes,
    pub tx_watch: MeterWatch,
    pub rx_watch: MeterWatch,
    pub ns_tracker: NsFallbackTracker,
    /// Motor `EngineEvent::NsFallback` bildirdi (bir sonraki `logic` turunda işlenir).
    pub ns_event: bool,
    pub ns_fallback: bool,
    pub mic: MicTestUi,
    /// "Windows ile başlat" durumu (kayıt defteri; `None`: okunamadı).
    pub autostart: vm::settings::AutostartUi,
    /// T019: interface language in use (from `settings.ui.language` and [`Self::os_lang`]).
    pub lang: Lang,
    /// Operating system's language, read once at start (for `UiLanguage::Auto`).
    pub os_lang: Lang,
    // --- T017 ---
    /// Pairing wizard (UI state; the engine state decides the step).
    pub wizard: vm::wizard::Wizard,
    /// When the current confirmed call started (duration on the call screen).
    pub connected_since: Option<Instant>,
    /// Incoming loss over the last window (connection quality word).
    pub loss_window: vm::quality::LossWindow,
    pub rx_loss_permille: Option<u32>,
    /// Statistics or diagnostics are open on screen (set while drawing; live repaint).
    pub live_section_open: bool,
}

impl SefaApp {
    pub fn new(ctx: &egui::Context, startup: Startup, platform: Option<PlatformBridge>) -> Self {
        let mut startup = startup;
        let settings = startup.settings.clone();
        // Gizli başlangıç yalnız tray simgesi gerçekten oluşturulduysa.
        let hidden = may_hide_window(
            platform.as_ref().is_some_and(PlatformBridge::tray_active),
            settings.settings.ui.start_hidden,
        );
        // Kısayol yoksa (platform thread'i başlamadı; T018 macOS: dinleme kancası izin
        // olmadığı için çalışmıyor) PTT kipi mikrofonu kalıcı kapatırdı.
        let ptt = if platform
            .as_ref()
            .is_some_and(|p| p.ptt_possible_for(&settings.settings.voice))
        {
            crate::platform::effective_ptt(&settings)
        } else {
            PttConfig::default()
        };
        if hidden {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        let saver = std::mem::replace(
            &mut startup.saver,
            SettingsSaver::start(None, LoadNote::Ok, true),
        );
        let mode = vm::settings::effective_mode(settings.settings.voice.ns_mode);
        // T016-A: kalıcı STUN onayı (geçersiz sunucu = onay yok).
        let stun_consent = vm::settings::stun_consent(&settings.settings.network);
        // T019: the OS language is read once (a few calls, UI thread, not on the audio path).
        let os_lang = os_lang();
        let lang = tx::resolve(settings.settings.ui.language, os_lang);
        // T017: larger text and spacing (egui style only).
        ctx.all_styles_mut(ui::apply_style);
        let mut app = Self {
            lang,
            os_lang,
            wizard: vm::wizard::Wizard::default(),
            connected_since: None,
            loss_window: vm::quality::LossWindow::default(),
            rx_loss_permille: None,
            live_section_open: false,
            show_firewall_note: false,
            handle: None,
            start_error: None,
            pending: None,
            invite: None,
            invite_copied: false,
            invite_input: String::new(),
            response: None,
            response_copied: false,
            response_input: String::new(),
            address_code: None,
            address_code_copied: false,
            address_code_input: String::new(),
            beep: vm::beep::BeepTimer::new(),
            stun_enabled: stun_consent.is_some(),
            stun_server: stun_consent
                .unwrap_or_else(|| vm::settings::stun_server_text(&settings.settings.network)),
            stun_pending: false,
            standby_pending: false,
            ring_shown_at: None,
            port_fallback: false,
            peer_addr_input: String::new(),
            internet_addr_input: String::new(),
            invite_extra: Vec::new(),
            message: None,
            watch: MediaConfirmWatch::default(),
            status: StatusView::default(),
            lan_ip: None,
            dsp: DspControl::new(mode),
            ctx: ctx.clone(),
            platform,
            #[cfg(target_os = "macos")]
            stream_lost: {
                let c = ctx.clone();
                crate::stream_lost::MAILBOX.set_wake(Arc::new(move || c.request_repaint()));
                crate::stream_lost::StreamLostForwarder::new()
            },
            hidden,
            quitting: false,
            mute_toggle: MediaToggle::default(),
            deafen_toggle: MediaToggle::default(),
            ptt,
            ptt_config_pending: false,
            ptt_fwd: PttForwarder::default(),
            talk: vm::sas::TalkLatch::default(),
            talk_drawn: false,
            hotkey_status: HotkeyStatus::default(),
            page: Page::Call,
            port_input: settings
                .settings
                .network
                .listen_port
                .map(|p| p.to_string())
                .unwrap_or_default(),
            load_note: startup.load_note,
            read_only: startup.read_only,
            settings,
            settings_dirty: false,
            saver,
            session_settings: None,
            sas_gate: SasGate::default(),
            confirm: ConfirmFlow::default(),
            key_assign: KeyAssign::default(),
            key_note: None,
            stats: None,
            pinned_key: None,
            dropped_events: None,
            devices: None,
            device_rx: None,
            device_error: false,
            port_error: None,
            bluetooth_capture: false,
            audio_lost: false,
            identity_renewed: false,
            probes: CallProbes::default(),
            tx_watch: MeterWatch::default(),
            rx_watch: MeterWatch::default(),
            ns_tracker: NsFallbackTracker::default(),
            ns_event: false,
            ns_fallback: false,
            mic: MicTestUi {
                test: None,
                last: None,
                started: None,
                dsp: DspControl::new(mode),
                loopback: false,
                meter: Arc::new(LevelMeter::new()),
                watch: MeterWatch::default(),
                ns_watch: Arc::default(),
            },
            // T015-B: macOS reads nothing (not offered; `vm::caps`).
            autostart: vm::caps::autostart_initial(
                vm::caps::CURRENT,
                crate::platform::autostart_state,
            ),
            startup: Some(startup),
        };
        // T016-B: "Hazır bekle" açıksa uygulama açılınca dinlemeye başlanır (oturum burada
        // başlar). Güvenlik duvarı ön açıklaması hiç görülmediyse önce o gösterilir.
        if app.settings.settings.network.standby {
            if app.startup.as_ref().is_some_and(|s| s.firewall_note_seen) {
                app.start_session();
            } else {
                app.show_firewall_note = true;
            }
        }
        app
    }

    /// PTT modu gerçekten açık (tuş + anahtar + platform thread'i).
    pub fn ptt_mode(&self) -> bool {
        self.ptt.enabled
    }

    /// PTT yapılandırmasını oturuma verir. `force`: kapalı yapılandırma da gönderilir (çalışma
    /// zamanında kapatma); başlangıçta kapalı kip denetleyicinin varsayılanıdır.
    fn apply_ptt_config(&mut self, force: bool) {
        self.ptt_config_pending = false;
        if !self.ptt.enabled && !force {
            return;
        }
        if let Some(h) = self.handle.as_ref()
            && !h.set_ptt_config(self.ptt)
        {
            self.ptt_config_pending = true;
        }
    }

    /// PTT kenarı (platform posta kutusu).
    fn ptt_edge(&mut self, pressed: Option<bool>) {
        let Some(h) = self.handle.as_ref() else {
            self.ptt_fwd.reset();
            return;
        };
        self.ptt_fwd.edge(pressed, &mut |p| h.try_set_ptt_gate(p));
    }

    /// T022: one frame of the words screen's hold-to-talk button (`held`: the primary pointer
    /// button is down on it). Sends `SetProvisionalTalk` only on edges; `true` only while held
    /// in a focused, shown window during the provisional state.
    pub fn provisional_talk(&mut self, pointer: vm::sas::TalkPointer, focused: bool, shown: bool) {
        self.talk_drawn = true;
        let input = vm::sas::TalkInput {
            provisional: self.status.state == SessionState::ConnectedProvisional,
            pointer,
            focused,
            visible: shown && !self.hidden,
        };
        self.talk_edge(vm::sas::talk_wanted(&input));
    }

    /// T022: let go of the microphone gate (focus lost, hidden, minimised, screen gone).
    /// Returns when to try again if the release was refused and can still succeed.
    fn talk_release(&mut self) -> Option<Duration> {
        self.talk_edge(false);
        self.talk.release_retry(Instant::now())
    }

    fn talk_edge(&mut self, wanted: bool) {
        let Some(h) = self.handle.as_ref() else {
            self.talk.reset();
            return;
        };
        if let Some(v) = self.talk.update(wanted) {
            let outcome = if h.command(SessionCommand::SetProvisionalTalk(v)) {
                GateSend::Accepted
            } else if v {
                // A refused press is not retried, whatever the reason.
                GateSend::Full
            } else {
                // `command` does not say why. The global key's release does, and it can only
                // close (the engine ignores that key while provisional). If there was room for
                // it by now, our release still has to be sent: `Full`.
                match h.try_set_ptt_gate(false) {
                    GateSend::Closed => GateSend::Closed,
                    GateSend::Accepted | GateSend::Full => GateSend::Full,
                }
            };
            self.talk.sent(v, outcome, Instant::now());
        }
    }

    /// T022: in every pass (also while hidden): outside the provisional state the engine has
    /// already closed the gate (forget the latch); unfocused, minimised or hidden → release.
    fn talk_logic(&mut self, ctx: &egui::Context) {
        if self.handle.is_none() || self.status.state != SessionState::ConnectedProvisional {
            self.talk.reset();
            return;
        }
        let (focused, minimized) =
            ctx.input(|i| (i.focused, i.viewport().minimized.unwrap_or(false)));
        if (self.hidden || !focused || minimized)
            && let Some(d) = self.talk_release()
        {
            ctx.request_repaint_after(d);
        }
    }

    /// Susturmayı `n` kez değiştirir. Komut reddedilirse son istek unutulur.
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

    fn show_window(&mut self, ctx: &egui::Context) {
        self.hidden = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Pencereyi tray'e gizler (yalnız tray simgesi varsa).
    pub fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if self.tray_active() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden = true;
            // T012E-D4: no later UI pass comes while hidden; stop the test (and the
            // self-listen playback) now.
            self.enforce_mic_test();
            // T022: a hidden window does not hold the microphone open.
            if let Some(d) = self.talk_release() {
                ctx.request_repaint_after(d);
            }
        }
    }

    pub fn tray_active(&self) -> bool {
        self.platform
            .as_ref()
            .is_some_and(PlatformBridge::tray_active)
    }

    /// macOS (T015-B): CoreAudio akışı kendiliğinden bittiyse (`CpalConfig::on_stream_lost`)
    /// oturuma `AudioStreamLost` gider; denetleyici akışı Windows'taki gibi yeniden açar.
    /// Yalnız oturumun pipeline'ı çalışırken iletilir; oturum yokken, pipeline durmuşken ya da
    /// mikrofon testi cihazı kullanırken atılır (`vm::caps::forward_stream_lost`).
    #[cfg(target_os = "macos")]
    fn stream_lost_logic(&mut self, ctx: &egui::Context) {
        let lost = crate::stream_lost::MAILBOX.take();
        let open = vm::caps::forward_stream_lost(
            self.handle.is_some(),
            self.status.pipeline_running,
            self.mic.test.is_some(),
        );
        let pending = match self.handle.as_ref().filter(|_| open) {
            Some(h) => {
                let mut send = |e: EngineEvent| h.engine_event(e);
                self.stream_lost.forward(lost, Some(&mut send))
            }
            None => self.stream_lost.forward(lost, None),
        };
        if pending {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn platform_logic(&mut self, ctx: &egui::Context) {
        let Some(p) = self.platform.as_mut() else {
            return;
        };
        // T018 (macOS): the permission is checked (never requested) while it is needed; once
        // the tap runs, push-to-talk applies; a tap that stopped working on its own is dropped
        // and push-to-talk falls back to the open microphone (T018-O1). Windows: nothing to do.
        let (changed, next_check) = p.maintain(Instant::now());
        if let Some(t) = next_check {
            ctx.request_repaint_after(t.saturating_duration_since(Instant::now()));
        }
        if changed {
            self.sync_ptt_possible();
        }
        let Some(p) = self.platform.as_mut() else {
            return;
        };
        let a: UiActions = p.poll(self.handle.as_ref());
        let retry = p.retry_pending();
        p.sync_tray(&self.status);
        self.ptt_edge(a.ptt);
        if self.ptt_config_pending {
            self.apply_ptt_config(true);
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
        if a.bluetooth_capture {
            self.bluetooth_capture = true;
        }
        if must_reveal_window(self.hidden, self.tray_active()) {
            self.show_window(ctx);
        }
        if retry {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.ptt_fwd.release_pending() || self.ptt_config_pending {
            ctx.request_repaint_after(Duration::from_millis(10));
        }
    }

    fn close_to_tray(&mut self, ctx: &egui::Context) {
        if self.quitting || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if may_hide_window(self.tray_active(), self.settings.settings.ui.close_to_tray) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.hidden = true;
            // T012E-D4: `close_to_tray` runs after `mic_test_logic` in this pass.
            self.enforce_mic_test();
            // T022: a hidden window does not hold the microphone open.
            if let Some(d) = self.talk_release() {
                ctx.request_repaint_after(d);
            }
        }
    }

    /// Ağ gerektiren komut: oturum henüz başlamadıysa önce güvenlik duvarı ön açıklaması.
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

    pub fn firewall_note_accepted(&mut self) {
        self.show_firewall_note = false;
        if let Some(s) = self.startup.as_mut() {
            (s.mark_firewall_note_seen)();
            s.firewall_note_seen = true;
        }
        self.start_session();
    }

    pub fn firewall_note_declined(&mut self) {
        self.show_firewall_note = false;
        self.pending = None;
    }

    /// Oturumu başlatır (uç nokta burada bağlanır). Cihaz ve port seçimi, uyarlama anahtarı
    /// ayarların bu anki değeriyle (sonraki değişiklikler yeniden açılınca geçerli).
    pub fn start_session(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let Some(s) = self.startup.as_ref() else {
            return;
        };
        let ctx = self.ctx.clone();
        let notify: sv_engine::session::Notifier = Arc::new(move || ctx.request_repaint());
        let adapt = crate::platform::effective_adapt(&self.settings);
        let chains = chain_maker(self.dsp.clone(), adapt, &self.probes);
        let port = vm::settings::effective_port(self.settings.settings.network.listen_port);
        let runtime: RuntimeConfig = crate::desktop::runtime(port, &self.settings);
        let fallback = crate::desktop::runtime(0, &self.settings);
        let started = SessionHandle::start_with_chains(
            runtime,
            s.store.clone(),
            s.backend.map(|f| f()),
            Some(notify.clone()),
            Some(chains.clone()),
        )
        .or_else(|e| match e {
            // Sabit port doluysa sistem seçsin (eşleşmiş aramada adresi karşı taraf girer).
            SessionError::Net(_) => SessionHandle::start_with_chains(
                fallback,
                s.store.clone(),
                s.backend.map(|f| f()),
                Some(notify),
                Some(chains),
            ),
            other => Err(other),
        });
        match started {
            Ok(h) => {
                self.port_fallback = vm::warnings::port_fell_back(port, h.status().local_port);
                self.handle = Some(h);
                self.session_settings = Some(self.settings.clone());
                self.refresh_lan_ip();
                self.start_error = None;
                // PTT kipi ilk komuttan (ve pipeline'dan) önce.
                self.apply_ptt_config(false);
                // T024: oturum yokken kabul edilen elle IPv6 girdisi, soketin gerçek durumuyla
                // yeniden denetlenir; soket açılamadıysa bekleyen komut gönderilmez.
                let refused = match self.pending {
                    Some(SessionCommand::CreateRoom) => {
                        self.manual_v6().socket_refusal(&self.internet_addr_input)
                    }
                    Some(SessionCommand::CallPairedPeer) => {
                        self.manual_v6().socket_refusal(&self.peer_addr_input)
                    }
                    _ => None,
                };
                if let Some(t) = refused {
                    self.pending = None;
                    self.invite_extra.clear();
                    self.message = Some((Message::App(t), true));
                }
                if !self.invite_extra.is_empty()
                    && let Some(h) = self.handle.as_ref()
                    && !h.set_invite_extra_candidates(&self.invite_extra)
                {
                    self.message = Some((BUSY_TEXT, true));
                }
                // Kalıcı onay motora verilir; sorgu yalnız oda/katılma/eşleşmiş aramada (ve
                // T016-B hazır bekleme açıksa başlangıçta ve ağ değişiminde).
                if self.stun_enabled {
                    self.apply_stun();
                }
                // T016-B: kalıcı "Hazır bekle" seçimi (oturum kapalı başlar).
                if self.settings.settings.network.standby {
                    self.apply_standby();
                }
                let _ = self.apply_peer_address();
                if let Some(cmd) = self.pending.take() {
                    self.send(cmd);
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "app: session start failed");
                self.pending = None;
                self.start_error = Some(match e {
                    SessionError::Store(_) => {
                        Message::Engine(sv_engine::session::text::STORE_FAILED)
                    }
                    SessionError::Net(ref n) => {
                        Message::Engine(sv_engine::session::net_error_text(n))
                    }
                    _ => Message::App(tx::START_FAILED),
                });
            }
        }
    }

    // --- Seviye, mikrofon testi, Windows ile başlat (T012-E) ---------------

    /// Görüşme sayfasının seviye satırları (yalnız görünürken çizimde çağrılır). Ölçüm yoksa ya
    /// da durduysa satır yok.
    pub fn call_meters(&mut self, now: Instant) -> [Option<MeterLine>; 2] {
        let ptt_blocked = self.ptt_mode()
            && !self
                .handle
                .as_ref()
                .is_some_and(sv_engine::session::SessionHandle::ptt_applied);
        let me = self.tx_watch.observe(self.probes.tx_meter.read(), now);
        let peer = self.rx_watch.observe(self.probes.rx_meter.read(), now);
        [
            vm::meter::line(Who::Me, me, ptt_blocked),
            vm::meter::line(Who::Peer, peer, false),
        ]
    }

    /// Mikrofon testinin seviye satırı.
    pub fn mic_meter(&mut self, now: Instant) -> Option<MeterLine> {
        let t = self.mic.test.as_ref()?;
        let v = self.mic.watch.observe(t.meter().read(), now);
        vm::meter::line(Who::Test, v, false)
    }

    /// Süren testte gürültü azaltma notu (T025-D4; görüşmedekiyle aynı yazılar). Düşme notu
    /// yalnız test hâlâ `Yüksek`teyken: A/B ile başka kip seçilince geçerli değildir.
    pub fn mic_ns_note(&self) -> Option<vm::i18n::Text> {
        self.mic.test.as_ref()?;
        let high = self.mic.dsp.mode() == NsMode::High;
        vm::warnings::ns_note(
            self.mic.dsp.high_failed(),
            high && self.mic.ns_watch.fallbacks() > 0,
        )
    }

    /// Mikrofon testini başlatır (yalnız kullanıcı; görüşme dışında). Ağ kullanılmaz.
    pub fn start_mic_test(&mut self) {
        if self.mic.test.is_some() {
            return;
        }
        // Görüşme sırasında başlatılmaz (düğme de kapalıdır; nedeni yanında yazar).
        if vm::mic_test::can_start(self.status.state, self.status.pipeline_running).is_err() {
            return;
        }
        let Some(backend) = self.startup.as_ref().and_then(|s| s.backend) else {
            self.mic.last = Some(MicTestPhase::Finished(
                sv_engine::mic_test::MicTestEnd::NoBackend,
            ));
            return;
        };
        // Test kipi ayardan başlar; A/B ayarı değiştirmez.
        let mode = vm::settings::effective_mode(self.settings.settings.voice.ns_mode);
        self.mic.dsp.set_mode(mode);
        let mut chain = match build_tx_chain(&DspConfig::default(), &self.mic.dsp) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %e, "app: mic test chain build failed");
                self.mic.last = Some(MicTestPhase::Finished(
                    sv_engine::mic_test::MicTestEnd::Failed,
                ));
                return;
            }
        };
        self.mic.ns_watch = Arc::default();
        watch_ns(&mut chain, &self.mic.ns_watch);
        let rt = crate::desktop::runtime(0, &self.settings);
        let cfg = MicTestConfig {
            capture: rt.session.pipeline.capture,
            render: rt.session.pipeline.render,
            ..MicTestConfig::default()
        };
        let ctx = self.ctx.clone();
        let notify: sv_engine::session::Notifier = Arc::new(move || ctx.request_repaint());
        // Her test yeni ölçerle başlar (önceki testin değeri gösterilmez).
        self.mic.meter = Arc::new(LevelMeter::new());
        self.mic.watch.reset();
        match MicTest::start(
            backend(),
            cfg,
            chain,
            Arc::clone(&self.mic.meter),
            self.mic.loopback,
            Some(notify),
        ) {
            Ok(t) => {
                self.mic.test = Some(t);
                self.mic.last = None;
                self.mic.started = Some(Instant::now());
            }
            Err(e) => {
                tracing::warn!(error = %e, "app: mic test start failed");
                self.mic.last = Some(MicTestPhase::Finished(
                    sv_engine::mic_test::MicTestEnd::Failed,
                ));
            }
        }
    }

    /// Durdurma ister (bloklamaz); işçi bitince `logic` bırakır.
    pub fn stop_mic_test(&mut self) {
        if let Some(t) = self.mic.test.as_ref() {
            t.stop();
        }
    }

    pub fn set_mic_loopback(&mut self, on: bool) {
        self.mic.loopback = on;
        if let Some(t) = self.mic.test.as_ref() {
            t.set_loopback(on);
        }
    }

    /// Test sırasında ham/işlenmiş karşılaştırma (yalnız testin kendi denetimi).
    pub fn set_mic_mode(&mut self, mode: NsMode) {
        self.mic.dsp.set_mode(vm::settings::effective_mode(mode));
    }

    /// Test sürüyorsa ve sürmemesi gerekiyorsa (görüşme başladı, pencere gizlendi, Ayarlar
    /// sayfasından çıkıldı) durdurma ister — bloklamaz (`MicTest::stop`), kendini duyma da
    /// durur. T012E-D3/D4: nedenin oluştuğu yerde doğrudan çağrılır (gizle/tepsiye kapat,
    /// sayfa değişimi), sonraki bir arayüz turu beklenmez.
    pub fn enforce_mic_test(&self) {
        if let Some(t) = self.mic.test.as_ref()
            && vm::mic_test::must_stop(
                self.status.state,
                self.status.pipeline_running,
                self.hidden,
                self.page == Page::Settings,
            )
        {
            t.stop();
        }
    }

    /// Testin süren/biten evresi; bitmiş işçi bırakılır. Görüşme başlarsa, pencere gizlenirse
    /// ya da Ayarlar sayfasından çıkılırsa test durdurulur.
    fn mic_test_logic(&mut self) {
        self.enforce_mic_test();
        let Some(t) = self.mic.test.as_ref() else {
            return;
        };
        if let MicTestPhase::Finished(end) = t.phase()
            && t.is_finished()
        {
            self.mic.last = Some(MicTestPhase::Finished(end));
            self.mic.test = None;
            self.mic.started = None;
        }
    }

    /// "Windows ile başlat": yalnız kullanıcının bu kutuyu değiştirmesiyle yazılır/silinir.
    pub fn set_autostart(&mut self, on: bool) {
        // T015-B: the macOS trial offers no autostart (the checkbox is disabled there).
        if !vm::caps::CURRENT.autostart {
            return;
        }
        self.autostart = crate::platform::set_autostart(on);
    }

    // --- Ayarlar (T012) ---------------------------------------------------

    fn settings_changed(&mut self) {
        self.settings_dirty = true;
    }

    /// Kaydedilmemiş değişikliği yazıcıya verir (bloke etmez; meşgulse sonraki karede).
    fn flush_settings(&mut self, ctx: &egui::Context) {
        if !self.settings_dirty {
            return;
        }
        match self.saver.submit(&self.settings) {
            Submit::Accepted | Submit::Disabled => self.settings_dirty = false,
            Submit::Busy => ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }

    /// Giden kip (tek kaynak: `voice.ns_mode`). Görüşme sürerken de anında uygulanır.
    pub fn set_ns_mode(&mut self, mode: NsMode) {
        let mode = vm::settings::effective_mode(mode);
        self.settings.settings.voice.ns_mode = mode;
        self.dsp.set_mode(mode);
        self.settings_changed();
    }

    /// Uyarlama anahtarı (sonraki oturum başlangıcında geçerli).
    pub fn set_adaptive(&mut self, on: bool) {
        self.settings.platform.adaptive_network = on;
        self.settings_changed();
    }

    pub fn set_close_to_tray(&mut self, on: bool) {
        self.settings.settings.ui.close_to_tray = on;
        self.settings_changed();
    }

    pub fn set_start_hidden(&mut self, on: bool) {
        self.settings.settings.ui.start_hidden = on;
        self.settings_changed();
    }

    /// T019: interface language. Applies at once (texts are looked up when drawn, also during
    /// a call) and is saved like the other settings.
    pub fn set_language(&mut self, choice: sv_core::settings::UiLanguage) {
        self.settings.settings.ui.language = choice;
        self.lang = tx::resolve(choice, self.os_lang);
        self.settings_changed();
    }

    /// Port alanı (boş = 47820). Sonraki açılışta geçerli.
    pub fn apply_port_input(&mut self) {
        match vm::settings::parse_port(&self.port_input) {
            Ok(p) => {
                self.port_error = None;
                if self.settings.settings.network.listen_port != p {
                    self.settings.settings.network.listen_port = p;
                    self.settings_changed();
                }
            }
            Err(e) => self.port_error = Some(e),
        }
    }

    pub fn set_device(&mut self, dir: Direction, id: Option<DeviceId>) {
        let a = &mut self.settings.settings.audio;
        match dir {
            Direction::Capture => a.input_device = id,
            Direction::Render => a.output_device = id,
        }
        self.settings_changed();
    }

    /// Cihazları kısa ömürlü bir thread'de listeler (WASAPI / macOS'ta CoreAudio; UI thread'i
    /// beklemez).
    pub fn list_devices(&mut self) {
        if self.device_rx.is_some() {
            return;
        }
        let (tx, rx) = sync_channel::<DeviceList>(1);
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("sv-devices".into())
            .spawn(move || {
                let b = crate::desktop::device_lister();
                let r = match (
                    b.list_devices(Direction::Capture),
                    b.list_devices(Direction::Render),
                ) {
                    (Ok(mut c), Ok(r)) => {
                        c.extend(r);
                        Ok(c)
                    }
                    _ => Err(()),
                };
                let _ = tx.try_send(r);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.device_rx = Some(rx),
            Err(_) => self.device_error = true,
        }
    }

    fn poll_devices(&mut self) {
        let Some(rx) = self.device_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(list)) => {
                self.devices = Some(list);
                self.device_error = false;
                self.device_rx = None;
            }
            Ok(Err(())) | Err(TryRecvError::Disconnected) => {
                self.device_error = true;
                self.device_rx = None;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Bas-konuş açık/kapalı (tuş gerekir).
    pub fn set_ptt_enabled(&mut self, on: bool) {
        match vm::hotkey::set_ptt_enabled(&mut self.settings.settings.voice, on) {
            Ok(()) => {
                self.key_note = None;
                self.settings_changed();
                self.rebind();
            }
            Err(t) => self.key_note = Some(t),
        }
    }

    /// Kısayol ata (pencere içinde bir tuş/fare düğmesi beklenir).
    pub fn start_key_assign(&mut self, slot: KeySlot) {
        self.key_note = None;
        self.key_assign.start(slot, Instant::now());
    }

    pub fn clear_key(&mut self, slot: KeySlot) {
        vm::hotkey::clear(&mut self.settings.settings.voice, slot);
        self.key_note = None;
        self.settings_changed();
        self.rebind();
    }

    /// Bekleyen atamaya girdi (ui.rs egui olaylarını çevirir).
    pub fn key_assign_input(&mut self, i: AssignInput<'_>) {
        match self.key_assign.input(i, vm::caps::CURRENT) {
            AssignOutcome::Assigned { slot, key } => {
                self.key_note = vm::hotkey::apply(&mut self.settings.settings.voice, slot, key);
                self.settings_changed();
                self.rebind();
            }
            AssignOutcome::Refused(t) => self.key_note = Some(t),
            AssignOutcome::Cancelled | AssignOutcome::TimedOut | AssignOutcome::Idle => {}
        }
    }

    /// Ayarlardaki kısayolları platforma ve PTT yapılandırmasını oturuma uygular. Açarken önce
    /// yapılandırma (mikrofon kapanır, sonra tuş çalışır), kapatırken önce kısayollar (basılı
    /// tuş bırakılır, sonra açık mikrofon).
    fn rebind(&mut self) {
        if self.platform.is_none() {
            // Kısayol altyapısı yok: PTT mikrofonu kalıcı kapatırdı (açık mikrofon kalır).
            self.ptt = PttConfig::default();
            return;
        }
        let want = crate::platform::effective_ptt(&self.settings);
        // Windows: PTT is always possible here (order unchanged). T018 macOS: only while the
        // event tap runs and the PTT key is usable; known for sure after rebinding.
        let enabling = want.enabled
            && !self.ptt.enabled
            && self
                .platform
                .as_ref()
                .is_some_and(|p| p.ptt_possible_for(&self.settings.settings.voice));
        if enabling {
            self.ptt = want;
            self.apply_ptt_config(true);
        }
        let voice = &self.settings.settings.voice;
        let bound = self
            .platform
            .as_mut()
            .is_some_and(|p| p.set_bindings(voice));
        if !bound {
            self.message = Some((Message::App(tx::HOTKEYS_NOT_APPLIED), true));
        }
        let possible = self
            .platform
            .as_ref()
            .is_some_and(|p| p.ptt_possible_for(&self.settings.settings.voice));
        let next = if possible { want } else { PttConfig::default() };
        if !enabling || next != self.ptt {
            self.ptt = next;
            self.apply_ptt_config(true);
        }
    }

    /// T018 (macOS): the event tap started (permission given) or stopped working on its own:
    /// PTT follows. Nothing changes when PTT stays as it is.
    fn sync_ptt_possible(&mut self) {
        let want = crate::platform::effective_ptt(&self.settings);
        let possible = self
            .platform
            .as_ref()
            .is_some_and(|p| p.ptt_possible_for(&self.settings.settings.voice));
        let next = if possible { want } else { PttConfig::default() };
        if next != self.ptt {
            self.ptt = next;
            self.apply_ptt_config(true);
        }
    }

    /// T018 (macOS): "Ask for permission" (explicit user action; the only place the system
    /// request is made). Windows: nothing.
    pub fn request_permission(&mut self) {
        if let Some(p) = self.platform.as_mut() {
            p.request_permission();
        }
        self.sync_ptt_possible();
    }

    // --- Güven (T012) -----------------------------------------------------

    pub fn request_destructive(&mut self, a: Destructive) {
        self.confirm.request(a);
    }

    pub fn confirm_destructive(&mut self, a: Destructive) {
        if let Some(cmd) = self.confirm.confirm(a) {
            self.send(cmd);
        }
    }

    // --- Mevcut akış (T006/T010) ------------------------------------------

    pub fn send(&mut self, cmd: SessionCommand) -> bool {
        let Some(h) = self.handle.as_ref() else {
            return false;
        };
        let starts_call = vm::mic_test::command_starts_call(&cmd);
        if h.command(cmd) {
            // T012E-D3: the session is about to open the call's devices; stop the test now
            // rather than when the state event arrives.
            if starts_call && let Some(t) = self.mic.test.as_ref() {
                t.stop();
            }
            return true;
        }
        self.message = Some((BUSY_TEXT, true));
        false
    }

    pub fn create_room(&mut self) {
        let extra =
            match vm::warnings::parse_own_address(&self.internet_addr_input, self.manual_v6()) {
                Ok(a) => a.into_iter().collect::<Vec<_>>(),
                Err(t) => {
                    self.message = Some((Message::App(t), true));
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

    pub fn apply_peer_address(&mut self) -> bool {
        match vm::warnings::parse_peer_address(&self.peer_addr_input, self.manual_v6()) {
            Ok(None) => true,
            Ok(Some(a)) => match self.handle.as_ref() {
                Some(h) if !h.set_peer_address(a) => {
                    self.message = Some((BUSY_TEXT, true));
                    false
                }
                _ => true,
            },
            Err(t) => {
                self.message = Some((Message::App(t), true));
                false
            }
        }
    }

    fn on_event(&mut self, e: SessionEvent) {
        match e {
            SessionEvent::State(s) => {
                // T012E-D3: a call is starting (incoming or outgoing): stop the test at the
                // state event itself.
                if let Some(t) = self.mic.test.as_ref()
                    && vm::mic_test::must_stop(
                        s,
                        self.status.pipeline_running,
                        self.hidden,
                        self.page == Page::Settings,
                    )
                {
                    t.stop();
                }
                // T016-C (T016B-D3b): açık odada gelen arama çalarken oda ve davet korunur
                // (ret/cevapsız kalırsa `Dinliyor`a dönülür).
                if !matches!(
                    s,
                    SessionState::Listening | SessionState::Ringing { incoming: true }
                ) {
                    self.drop_invite();
                    self.response_input.clear();
                }
                // Adres kodu yalnız boşta gösterilir (görüşme başlayınca ya da oda açılınca
                // düşer; gerekirse yeniden oluşturulur).
                if !matches!(s, SessionState::Idle | SessionState::NewInviteRequired) {
                    self.drop_address_code();
                }
                if !matches!(s, SessionState::Connecting) {
                    self.response = None;
                    self.response_copied = false;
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
            SessionEvent::AddressCodeReady(code) => {
                self.address_code = Some(code);
                self.address_code_copied = false;
            }
            // T012 (T006-D3): kelimeler ve onaylar `SessionHandle::sas_view()`'dan okunur
            // (bağlantıya bağlı, kuyruk dolsa da kaybolmaz); olaylar yalnız uyandırır.
            SessionEvent::SasPrompt { .. } | SessionEvent::PeerConfirmedSas => {}
            SessionEvent::Paired => {
                self.wizard.close();
                self.message = Some((Message::App(tx::PAIRED_DONE), false));
            }
            SessionEvent::Ended(m) | SessionEvent::Notice(m) => self.show_engine_text(m, false),
            SessionEvent::Error(m) => self.show_engine_text(m, true),
            SessionEvent::Engine(EngineEvent::NetworkChanged | EngineEvent::ResumedFromSleep) => {
                self.refresh_lan_ip();
            }
            SessionEvent::Engine(EngineEvent::AudioStreamLost { .. }) => self.audio_lost = true,
            SessionEvent::Engine(EngineEvent::AudioDeviceStateChanged { state, .. }) => {
                self.audio_lost = state != AudioDeviceState::Ok;
            }
            SessionEvent::Engine(EngineEvent::BluetoothEndpoint {
                direction: Direction::Capture,
            }) => self.bluetooth_capture = true,
            SessionEvent::Engine(EngineEvent::NsFallback { .. }) => self.ns_event = true,
            SessionEvent::Engine(_) => {}
        }
    }

    /// Motorun sabit iletisi (olaydan ya da dolu kuyrukta atılan ileti yuvasından).
    fn show_engine_text(&mut self, m: &'static str, is_error: bool) {
        // Compared with the engine's own key; the text of the language and build (T015-B:
        // macOS replaces the texts that name Windows) is chosen when drawn (T019).
        if vm::confirm::renews_identity(m) {
            self.identity_renewed = true;
        }
        self.message = Some((Message::Engine(m), is_error));
    }

    fn refresh_lan_ip(&mut self) {
        self.lan_ip = sv_engine::session::primary_lan_ip();
    }

    fn drop_invite(&mut self) {
        self.invite = None;
        self.invite_copied = false;
    }

    fn drop_address_code(&mut self) {
        self.address_code = None;
        self.address_code_copied = false;
    }

    /// T016-C "Adres kodu oluştur" (oturum yoksa güvenlik duvarı ön açıklamasından sonra).
    pub fn create_address_code(&mut self) {
        self.message = None;
        self.drop_address_code();
        self.network_command(SessionCommand::CreateAddressCode);
    }

    pub fn copy_address_code(&mut self) {
        let Some(code) = self.address_code.as_ref() else {
            return;
        };
        match Clipboard::copy_secret(code.expose()) {
            Ok(()) => self.address_code_copied = true,
            Err(_) => {
                self.message = Some((CLIPBOARD_UNAVAILABLE, true));
            }
        }
    }

    pub fn paste_address_code(&mut self) {
        match Clipboard::paste_text() {
            Ok(t) => self.address_code_input = t.trim().to_owned(),
            Err(_) => self.message = Some((CLIPBOARD_EMPTY, true)),
        }
    }

    /// T016-C: karşı tarafın adres kodu motora verilir (adresler yalnız sonraki eşleşmiş
    /// aramada denenir). Alan temizlenir.
    pub fn use_address_code(&mut self) {
        let text = std::mem::take(&mut self.address_code_input);
        if text.trim().is_empty() {
            return;
        }
        self.message = None;
        self.network_command(SessionCommand::UseAddressCode(SecretString::new(text)));
    }

    /// T016-C: gelen arama çalarken işletim sisteminin standart uyarı sesi (hemen, sonra 3 sn'de
    /// bir; çalma bitince hemen durur). UI thread'inde; ses hattına ve aygıtlarına dokunmaz.
    fn incoming_call_beep(&mut self, ctx: &egui::Context) {
        let step = self.beep.update(self.status.state, Instant::now());
        if step.beep {
            #[cfg(target_os = "macos")]
            objc2_app_kit::NSBeep();
            #[cfg(not(target_os = "macos"))]
            sv_platform::alert::incoming_call_beep();
        }
        if let Some(d) = step.wake_after {
            ctx.request_repaint_after(d);
        }
    }

    pub fn copy_invite(&mut self) {
        let Some(code) = self.invite.as_ref() else {
            return;
        };
        match Clipboard::copy_secret(code.expose()) {
            Ok(()) => self.invite_copied = true,
            Err(_) => {
                self.message = Some((CLIPBOARD_UNAVAILABLE, true));
            }
        }
    }

    /// STUN kutusu (T016-A): seçim ayarlara kaydedilir (onay, verildiği sunucuyla) ve motora
    /// verilir. Kutuyu kaldırmak onayı geri alır, motoru kapatır ve süren sorguyu iptal eder.
    /// Geçersiz sunucu (M3): kayıtlı onay varsa olduğu gibi kalır (kutu işaretli, kayıtlı sunucu
    /// alana geri gelir, motor onu kullanır); yoksa kutu kapalı kalır. Hiçbir şey kaydedilmez.
    /// Karar [`vm::settings::stun_box_change`]'te (birim testli).
    pub fn set_stun_enabled(&mut self, on: bool) {
        let o = vm::settings::stun_box_change(
            &mut self.settings.settings.network,
            on,
            &self.stun_server,
        );
        self.stun_enabled = o.enabled;
        self.stun_server = o.server_field;
        if let Some(msg) = o.error {
            self.message = Some((Message::App(msg), true));
        }
        if o.save {
            self.settings_changed();
        }
        self.apply_stun();
    }

    /// Geçerli STUN seçimini motora verir (oturum yoksa başlarken verilir). Dolu kuyrukta
    /// [`Self::stun_pending`] ile sonraki karede yeniden denenir: geri alma kaybolmaz.
    pub fn apply_stun(&mut self) {
        self.stun_pending = false;
        let Some(h) = self.handle.as_ref() else {
            return;
        };
        // L1: motora yalnız kayıtlı (onaylı) sunucu gider; canlı metin alanı asla.
        let consent = vm::settings::stun_consent(&self.settings.settings.network);
        match h.set_stun(consent.as_deref()) {
            Ok(true) => {}
            Ok(false) => self.stun_pending = true,
            Err(_) => {
                // Kayıt öncesi aynı doğrulamadan geçti; yine de reddedilirse onay geri alınır
                // ve motor kapalı kalır.
                self.stun_enabled = false;
                self.message = Some((Message::App(tx::STUN_SERVER_INVALID), true));
                if vm::settings::record_stun_choice(&mut self.settings.settings.network, false, "")
                    == Ok(true)
                {
                    self.settings_changed();
                }
                self.stun_pending = true;
            }
        }
    }

    /// T024: IPv6 anahtarı (`settings.network.v6_enabled`).
    pub const fn ipv6_on(&self) -> bool {
        self.settings.settings.network.v6_enabled
    }

    /// T024: elle IPv6 adresi şu an girilebilir mi (süren oturumun soketine göre).
    pub fn manual_v6(&self) -> ManualV6 {
        ManualV6::new(
            self.ipv6_on(),
            self.handle.as_ref().map(SessionHandle::ipv6_state),
        )
    }

    /// T024: IPv6 seçimi ayarlara kaydedilir. Soket yalnız oturum başlarken açılır: süren
    /// oturum değişmez, "yeniden açılınca geçerli" notu görünür ([`Self::restart_pending`]).
    pub fn set_ipv6_enabled(&mut self, on: bool) {
        if vm::settings::record_ipv6(&mut self.settings.settings.network, on) {
            self.settings_changed();
        }
    }

    /// T016-B "Hazır bekle" düğmesi: seçim ayarlara kaydedilir ve motora verilir. Açılırken
    /// oturum yoksa başlatılır (güvenlik duvarı ön açıklaması görülmediyse önce o). Kapatmak
    /// dinlemeyi ve yoklamayı hemen durdurur.
    pub fn set_standby(&mut self, on: bool) {
        if vm::settings::record_standby(&mut self.settings.settings.network, on) {
            self.settings_changed();
        }
        if self.handle.is_none() {
            if on {
                if self.startup.as_ref().is_some_and(|s| s.firewall_note_seen) {
                    self.start_session();
                } else {
                    self.show_firewall_note = true;
                }
            }
            return;
        }
        self.apply_standby();
    }

    /// Kayıtlı "Hazır bekle" seçimini motora verir; dolu kuyrukta sonraki karede yeniden.
    pub fn apply_standby(&mut self) {
        self.standby_pending = false;
        let on = self.settings.settings.network.standby;
        if let Some(h) = self.handle.as_ref()
            && !h.set_standby(on)
        {
            self.standby_pending = true;
        }
    }

    /// T016-B: gelen arama çalmaya başladı: işletim sisteminden dikkat istenir (Windows: görev
    /// çubuğu düğmesi yanıp söner; macOS: Dock simgesi zıplar). Odak **çalınmaz** (oyun açıkken
    /// tam ekran bozulmasın); pencere tepsiye gizliyse görev çubuğunda simge durumunda görünür
    /// hale gelir. Ses yoluna dokunulmaz. T016-C: ayrıca sistem uyarı sesi
    /// ([`Self::incoming_call_beep`]).
    fn incoming_call_attention(&mut self, ctx: &egui::Context) {
        self.page = Page::Call;
        self.confirm.cancel();
        if self.hidden {
            self.hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
            egui::UserAttentionType::Critical,
        ));
        ctx.request_repaint();
    }

    pub fn copy_response(&mut self) {
        let Some(code) = self.response.as_ref() else {
            return;
        };
        match Clipboard::copy_secret(code.expose()) {
            Ok(()) => self.response_copied = true,
            Err(_) => {
                self.message = Some((CLIPBOARD_UNAVAILABLE, true));
            }
        }
    }

    pub fn paste_response(&mut self) {
        match Clipboard::paste_text() {
            Ok(t) => self.response_input = t.trim().to_owned(),
            Err(_) => self.message = Some((CLIPBOARD_EMPTY, true)),
        }
    }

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
            Err(_) => self.message = Some((CLIPBOARD_EMPTY, true)),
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

    /// SAS kararı: yalnız çizilen nesil tıklama anında hâlâ geçerliyse gönderilir (T006-D3).
    pub fn decide_sas(&mut self, drawn_epoch: u16, ok: bool) {
        let Some(h) = self.handle.as_ref() else {
            return;
        };
        let now_view = h.sas_view();
        let state = h.status().state;
        if !self
            .sas_gate
            .decide(drawn_epoch, state, &now_view, Instant::now())
        {
            return;
        }
        if self.send(SessionCommand::ConfirmSas(ok)) {
            self.sas_gate.sent(drawn_epoch);
        }
    }

    /// Medya göstergesi (T005-D4: `confirmed` olmadan "uygulandı" denmez).
    pub fn media_indicator(&mut self, now: Instant) -> sv_engine::controller::MediaIndicator {
        sv_engine::session::media_indicator(&self.status, &mut self.watch, now)
    }

    /// Statü satırları için sabitlenmiş eşin ve kendi parmak izim (yalnız pencerede).
    pub fn fingerprints(&self) -> (Option<String>, Option<String>) {
        let mine = self
            .handle
            .as_ref()
            .map(|h| sv_net::identity::fingerprint(&h.local_key()));
        let peer = self.pinned_key.as_ref().map(sv_net::identity::fingerprint);
        (mine, peer)
    }

    /// Ayarlar oturum başladığından beri değişti mi (yeniden açılınca geçerli olanlar).
    pub fn restart_pending(&self) -> bool {
        self.session_settings
            .as_ref()
            .is_some_and(|s| vm::settings::needs_restart(s, &self.settings))
    }

    // --- T017: main screen ----------------------------------------------

    /// Pairing as far as the window knows (`vm::wizard::pairing`).
    pub fn pairing(&self) -> vm::wizard::Pairing {
        vm::wizard::pairing(
            self.handle.is_some(),
            self.status.paired,
            self.startup.as_ref().is_some_and(|s| s.firewall_note_seen),
        )
    }

    /// The one job of the call page.
    pub fn screen(&self) -> vm::wizard::Screen {
        vm::wizard::screen(&vm::wizard::ScreenInput {
            state: self.status.state,
            pairing: self.pairing(),
            stage: self.wizard.stage(),
            codes: vm::wizard::Codes {
                invite_ready: self.invite.is_some(),
                invite_copied: self.invite_copied,
                reply_ready: self.response.is_some(),
            },
        })
    }

    /// Connection quality word of the running call (`None`: nothing measured yet).
    pub fn quality(&self) -> Option<vm::quality::Quality> {
        vm::quality::shown(
            self.status.state,
            &vm::quality::input_from(self.stats.as_ref(), self.rx_loss_permille),
        )
    }

    /// "Ara": call the paired friend (the optional address from Settings → Advanced first).
    pub fn call_paired(&mut self) {
        if self.apply_peer_address() {
            self.message = None;
            self.network_command(SessionCommand::CallPairedPeer);
        }
    }

    /// Wizard consent answer. "Yes" is the same explicit action as ticking the Settings box
    /// (saved with the server in the field); "no" leaves it off.
    pub fn wizard_consent(&mut self, yes: bool) {
        if yes {
            self.set_stun_enabled(true);
        }
        self.wizard.consent_answered(yes, self.stun_enabled);
    }

    /// The one join button: the typed code, or the clipboard's.
    pub fn join_from_box_or_clipboard(&mut self) {
        if vm::wizard::code_source(&self.invite_input) == vm::wizard::CodeSource::Clipboard {
            self.paste_invite();
        }
        self.join();
    }

    /// The one reply-code button.
    pub fn response_from_box_or_clipboard(&mut self) {
        if vm::wizard::code_source(&self.response_input) == vm::wizard::CodeSource::Clipboard {
            self.paste_response();
        }
        self.accept_response();
    }

    /// The one address-code button.
    pub fn address_code_from_box_or_clipboard(&mut self) {
        if vm::wizard::code_source(&self.address_code_input) == vm::wizard::CodeSource::Clipboard {
            self.paste_address_code();
        }
        self.use_address_code();
    }

    /// `focused`: the native window has keyboard focus (egui `InputState::focused`; a focus
    /// change itself wakes the UI). T012E-D5: unfocused → the meter repaints only slowly.
    fn repaint_input(&self, now: Instant, focused: bool) -> vm::repaint::RepaintInput {
        let st = self.status;
        vm::repaint::RepaintInput {
            hidden: self.hidden,
            focused,
            live_page: self.page == Page::Settings && self.live_section_open,
            in_call: matches!(
                st.state,
                SessionState::Connected | SessionState::ConnectedProvisional
            ),
            connecting: matches!(
                st.state,
                SessionState::Connecting
                    | SessionState::Authenticating
                    | SessionState::Reconnecting
            ),
            media_unconfirmed: st.media_on && !st.confirmed,
            sas_settling: self.sas_gate.settling(now),
            assigning_key: self.key_assign.waiting().is_some(),
            ptt_mode: self.ptt_mode(),
            meter_on_screen: match self.page {
                Page::Call => {
                    st.media_on
                        && matches!(
                            st.state,
                            SessionState::Connected | SessionState::ConnectedProvisional
                        )
                }
                Page::Settings => self.mic.test.is_some(),
            },
        }
    }
}

impl eframe::App for SefaApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Gizliyken de çağrılır (motor bildirince): olay kuyruğu boşaltılır, çizim yapılmaz.
        let mut events = Vec::new();
        let mut recovered = None;
        let prev_state = self.status.state;
        if let Some(h) = self.handle.as_ref() {
            while let Some(e) = h.try_event() {
                events.push(e);
            }
            // Kuyrukta yer kalmadığı için atılan kod, kuyruktakilerden yenidir: onlardan sonra.
            recovered = h.take_dropped_code();
            self.status = h.status();
            if let Some(s) = h.call_stats() {
                self.stats = s;
            }
            if let Some(k) = h.pinned_peer_key() {
                self.pinned_key = k;
            }
            self.dropped_events = Some(h.dropped_events());
            if let Some(n) = h.take_dropped_notice() {
                self.show_engine_text(n.text, n.is_error);
            }
        }
        for e in events {
            self.on_event(e);
        }
        // T012 ORTA-3: atılan davet/yanıt kodu yalnız durum hâlâ uygunsa gösterilir.
        if let Some(e) =
            recovered.and_then(|c| vm::connection::recovered_code_event(c, self.status.state))
        {
            self.on_event(e);
        }
        // T012 DÜŞÜK-5: geçici bağlantıya girişte bir kez Görüşme sayfası (SAS ekranı görünsün;
        // açık onay sorusu kapanır — kelimeleri örtmesin).
        if vm::connection::focus_call_page(prev_state, self.status.state) {
            self.page = Page::Call;
            self.confirm.cancel();
        }
        // T016-B: gelen arama: pencere + dikkat isteği (bir kez, çalmaya girişte).
        if vm::connection::incoming_ring_started(prev_state, self.status.state) {
            self.incoming_call_attention(ctx);
        }
        if self.status.state != (SessionState::Ringing { incoming: true }) {
            self.ring_shown_at = None;
        }
        self.incoming_call_beep(ctx);
        // T012-E: NS düşüş uyarısı bu görüşmeye aittir; yeni görüşmede ölçer izleri sıfırlanır.
        let in_call = matches!(
            self.status.state,
            SessionState::Connected | SessionState::ConnectedProvisional
        );
        let was_in_call = matches!(
            prev_state,
            SessionState::Connected | SessionState::ConnectedProvisional
        );
        if in_call && !was_in_call {
            self.tx_watch.reset();
            self.rx_watch.reset();
            self.loss_window.reset();
            self.rx_loss_permille = None;
        }
        // T017: wizard closes on a confirmed call; call clock; recent incoming loss.
        self.wizard.on_state(self.status.state);
        self.connected_since =
            vm::wizard::call_clock(self.connected_since, self.status.state, Instant::now());
        if in_call && let Some(s) = self.stats.filter(|s| s.pipeline_measured) {
            self.rx_loss_permille = self.loss_window.observe(s.rx_frames, s.rx_lost);
        }
        self.ns_fallback = self.ns_tracker.update(
            in_call,
            self.probes.ns_watch.fallbacks(),
            std::mem::take(&mut self.ns_event),
        );
        self.mic_test_logic();
        let now = Instant::now();
        if self.key_assign.tick(now) == AssignOutcome::TimedOut {
            self.key_note = Some(tx::KEY_TIMEOUT);
        }
        self.poll_devices();
        if self.stun_pending {
            self.apply_stun();
            if self.stun_pending {
                ctx.request_repaint_after(Duration::from_millis(10));
            }
        }
        if self.standby_pending {
            self.apply_standby();
            if self.standby_pending {
                ctx.request_repaint_after(Duration::from_millis(10));
            }
        }
        self.platform_logic(ctx);
        #[cfg(target_os = "macos")]
        self.stream_lost_logic(ctx);
        self.close_to_tray(ctx);
        self.talk_logic(ctx);
        self.flush_settings(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // eframe gizli (SW_HIDE) pencerede de `ui` çağırabilir (ADR-007 Ek A): çizim ve
        // yeniden çizim isteği yok.
        if self.hidden {
            return;
        }
        self.talk_drawn = false;
        ui::draw(self, ui);
        // T022: the button was not drawn in this pass (another page or screen): let go.
        if !self.talk_drawn
            && let Some(d) = self.talk_release()
        {
            ui.ctx().request_repaint_after(d);
        }
        let now = Instant::now();
        let focused = ui.ctx().input(|i| i.focused);
        if let Some(d) = vm::repaint::repaint_after(&self.repaint_input(now, focused)) {
            ui.ctx().request_repaint_after(d);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Mikrofon testi kapanır (işçi beklenir; en çok bir bekleme turu + akış kapatma).
        self.mic.test = None;
        self.drop_invite();
        self.drop_address_code();
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
        // Son değişiklik yazılır (yazıcı kapanırken kuyruktakini bitirir). Çıkış yolunda kısa,
        // sınırlı bekleme kabul edilir (en çok ≈0,5 s).
        if self.settings_dirty {
            let mut busy = true;
            for _ in 0..50 {
                if self.saver.submit(&self.settings) != Submit::Busy {
                    busy = false;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if busy {
                // T012 DÜŞÜK-4: son değişiklik sessizce kaybolmasın. Tek satır; yol ve ayar
                // değeri yazılmaz.
                tracing::warn!("app: last settings change not saved on exit (writer busy)");
            }
        }
        self.saver = SettingsSaver::start(None, LoadNote::Ok, true);
        self.platform = None;
    }
}
