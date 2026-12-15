//! Ekranlar (yalnız çizim). Sahibi: T006/T012.
//!
//! Bütün kararlar [`crate::vm`] görünüm-modellerindedir (Linux'ta test edilir); burada yalnız
//! onların çıktısı çizilir ve tıklamalar [`SefaApp`] yöntemlerine iletilir. Yalnız `ui` içinde
//! çağrılır; pencere gizliyken çizim yapılmaz. Davet/yanıt kodu, SAS kelimeleri, anahtar, cihaz
//! adı, tuş ve IP burada loglanmaz (bu dosyada log çağrısı yoktur).

use std::time::Instant;

use eframe::egui::{self, Color32, RichText};
use sv_core::audio::Direction;
use sv_core::engine::{SessionCommand, SessionState};
use sv_engine::controller::MediaIndicator;

use crate::app::{Page, SefaApp};
use crate::vm;
use crate::vm::caps::{self, CURRENT};
use crate::vm::confirm::Destructive;
use crate::vm::hotkey::{AssignInput, KeySlot};
use crate::vm::meter::MeterLine;

const WARN: Color32 = Color32::from_rgb(220, 80, 60);
/// Level bar while speech is detected.
const TALK: Color32 = Color32::from_rgb(70, 170, 90);

/// Güvenlik duvarı ön açıklaması (ilk dinlemeden önce; macOS: [`caps::MAC_FIRST_USE_NOTE`]).
pub const FIREWALL_NOTE: &str = "SefaVoice görüşme için bu bilgisayarda bir UDP portu açar. \
Windows birazdan \"Windows Güvenlik Duvarı bu uygulamanın bazı özelliklerini engelledi\" \
penceresini gösterebilir.\n\n\
• Ev ağınızdaysanız \"Özel ağlar\" işaretliyken \"Erişime izin ver\"e basın.\n\
• \"Ortak ağlar\"ı işaretlemeniz gerekmez.\n\
• İzin vermezseniz karşı taraf size bağlanamayabilir; siz yine de arayabilirsiniz.\n\n\
SefaVoice güvenlik duvarı kuralı eklemez, yönetici izni istemez ve modem ayarlarına dokunmaz.";

/// Eşleşmiş arama ipucu. Kayıtlı adresin kendisi hiçbir zaman gösterilmez; yalnız varlığı.
pub const fn stored_address_hint(has_stored: bool) -> &'static str {
    if has_stored {
        "Kayıtlı adres var: ikiniz de adres yazmadan \"Ara\"ya basabilirsiniz. Adres \
         yazarsanız yazdığınız adres kullanılır."
    } else {
        "İkiniz de \"Ara\"ya basın. Adres bilinmiyorsa biriniz diğerinin aşağıdaki \
         adresini girsin."
    }
}

const PAGES: [(Page, &str); 5] = [
    (Page::Call, "Görüşme"),
    (Page::Settings, "Ayarlar"),
    (Page::Trust, "Güven"),
    (Page::Stats, "İstatistik"),
    (Page::Diag, "Tanılama"),
];

pub fn draw(app: &mut SefaApp, ui: &mut egui::Ui) {
    // Tuş atama beklenirken pencere içi tuş/fare olayları atamaya gider.
    if app.key_assign.waiting().is_some() {
        capture_key(app, ui);
    }
    egui::Frame::central_panel(ui.style()).show(ui, |ui| {
        ui.heading("SefaVoice");
        if app.show_firewall_note {
            ui.separator();
            firewall_note(app, ui);
            return;
        }
        if let Some(a) = app.confirm.pending() {
            ui.separator();
            confirm_dialog(app, ui, a);
            return;
        }
        let page_before = app.page;
        ui.horizontal(|ui| {
            for (p, label) in PAGES {
                ui.selectable_value(&mut app.page, p, label);
            }
        });
        // T012E-D4: leaving Settings stops the microphone test right away.
        if app.page != page_before {
            app.enforce_mic_test();
        }
        ui.separator();
        banners(app, ui);
        status_line(app, ui);
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| match app.page {
            Page::Call => call_page(app, ui),
            Page::Settings => settings_page(app, ui),
            Page::Trust => trust_page(app, ui),
            Page::Stats => stats_page(app, ui),
            Page::Diag => diag_page(app, ui),
        });
    });
}

/// Tuş atama: egui olaylarını görünüm-modeli girdisine çevirir (karar `KeyAssign`'da).
fn capture_key(app: &mut SefaApp, ui: &egui::Ui) {
    let events = ui.ctx().input(|i| i.events.clone());
    for e in events {
        let input = match e {
            egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                ..
            } => AssignInput::Key(key.name()),
            egui::Event::PointerButton {
                button,
                pressed: true,
                ..
            } => AssignInput::Mouse(match button {
                egui::PointerButton::Primary => 1,
                egui::PointerButton::Secondary => 2,
                egui::PointerButton::Middle => 3,
                egui::PointerButton::Extra1 => 4,
                egui::PointerButton::Extra2 => 5,
            }),
            _ => continue,
        };
        app.key_assign_input(input);
        if app.key_assign.waiting().is_none() {
            break;
        }
    }
}

fn firewall_note(app: &mut SefaApp, ui: &mut egui::Ui) {
    ui.label(RichText::new("Başlamadan önce").strong());
    ui.label(caps::pick(CURRENT, FIREWALL_NOTE, caps::MAC_FIRST_USE_NOTE));
    ui.horizontal(|ui| {
        if ui.button("Anladım, devam et").clicked() {
            app.firewall_note_accepted();
        }
        if ui.button("Vazgeç").clicked() {
            app.firewall_note_declined();
        }
    });
}

fn confirm_dialog(app: &mut SefaApp, ui: &mut egui::Ui, a: Destructive) {
    ui.label(RichText::new(a.title()).strong());
    ui.label(a.body());
    ui.horizontal(|ui| {
        if ui
            .button(RichText::new(a.confirm_label()).color(WARN))
            .clicked()
        {
            app.confirm_destructive(a);
        }
        if ui.button("Vazgeç").clicked() {
            app.confirm.cancel();
        }
    });
}

fn any_hotkey(app: &SefaApp) -> bool {
    let v = &app.settings.settings.voice;
    [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen]
        .into_iter()
        .any(|s| vm::hotkey::key_of(v, s).is_some())
}

/// Uyarılar (en önemlisi önce), açılıştaki ayar dosyası notu, başlatma hatası, son ileti.
fn banners(app: &mut SefaApp, ui: &mut egui::Ui) {
    if let Some(e) = app.start_error {
        ui.colored_label(WARN, e);
    }
    if let Some(w) = vm::settings::load_warning(app.load_note) {
        ui.colored_label(WARN, w);
    }
    if let Some(w) = vm::settings::save_blocked(app.read_only || !app.saver.enabled()) {
        ui.colored_label(WARN, w);
    }
    let input = vm::warnings::WarnInput {
        bluetooth_capture: app.bluetooth_capture,
        hotkey: app.hotkey_status,
        any_hotkey: any_hotkey(app),
        ptt_mode: app.ptt_mode(),
        audio_lost: app.audio_lost,
        save_failed: app.saver.failed(),
        ptt_configured: crate::platform::effective_ptt(&app.settings).enabled,
        hotkeys_running: app.platform.is_some(),
        ns_fallback: app.ns_fallback,
        ptt_not_offered: !CURRENT.hotkeys,
        own_code: app.status.own_code_warning,
        port_fallback: app.port_fallback,
    };
    for w in vm::warnings::active(&input) {
        ui.colored_label(WARN, w);
    }
    if let Some((m, is_err)) = app.message {
        if is_err {
            ui.colored_label(WARN, m);
        } else {
            ui.label(m);
        }
    }
}

fn status_line(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    ui.label(format!("Durum: {}", vm::connection::state_text(st.state)));
    if matches!(
        st.state,
        SessionState::Connected | SessionState::ConnectedProvisional
    ) {
        // Bağlantı modu gerçek bağlantıdan (adres gösterilmez).
        ui.label(sv_engine::session::connection_mode_text(st.mode));
        peer_media(ui, st.peer_muted, st.peer_deafened);
    }
    if st.state == SessionState::Reconnecting {
        ui.label(vm::connection::RECONNECTING);
    }
    if st.standby
        && matches!(
            st.state,
            SessionState::Idle | SessionState::NewInviteRequired
        )
    {
        ui.label(vm::connection::STANDBY_ON);
    }
    if app.ptt_mode()
        && let Some(h) = app.handle.as_ref()
    {
        ui.label(if h.ptt_applied() {
            "Bas-konuş: tuş basılı — sesiniz gidiyor"
        } else {
            "Bas-konuş: tuş bırakıldı — sesiniz gitmiyor"
        });
    }
}

fn peer_media(ui: &mut egui::Ui, muted: bool, deafened: bool) {
    let t = match (muted, deafened) {
        (_, true) => "Karşı taraf sesi kapattı (sizi duymuyor).",
        (true, false) => "Karşı tarafın mikrofonu kapalı.",
        (false, false) => "Karşı tarafın mikrofonu açık.",
    };
    ui.label(t);
}

// --- Görüşme -------------------------------------------------------------

fn call_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let acts = vm::connection::actions(st.state, st.paired, app.handle.is_some());
    if let Some(g) = acts.guide {
        ui.colored_label(WARN, g);
        ui.add_space(4.0);
    }
    if acts.create_or_join {
        create_and_join(app, ui);
    }
    if acts.call_paired {
        ui.add_space(8.0);
        ui.separator();
        call_paired(app, ui);
    }
    if acts.create_or_join
        && let (Some(_), port) = (app.handle.as_ref(), st.local_port)
    {
        let ip = app
            .lan_ip
            .map_or_else(|| String::from("?"), |ip| ip.to_string());
        ui.label(format!("Bu bilgisayarın adresi: {ip}:{port}"));
    }
    match st.state {
        SessionState::Listening => listening(app, ui),
        SessionState::Connecting | SessionState::Authenticating => {
            ui.label("Bağlantı kuruluyor. Karşı tarafın uygulaması açık olmalı.");
            response_out(app, ui);
        }
        SessionState::ConnectedProvisional => {
            sas(app, ui);
            ui.separator();
            media(app, ui);
            ui.label("Onay 2 dakika içinde tamamlanmazsa bağlantı kendiliğinden kapanır.");
        }
        SessionState::Connected | SessionState::Reconnecting => media(app, ui),
        // T016-B: gelen arama (kabul/ret) ve arayan tarafta "Çalıyor…".
        SessionState::Ringing { incoming: true } => incoming_call(app, ui),
        SessionState::Ringing { incoming: false } => {
            ui.label(vm::connection::CALLER_RINGING);
        }
        SessionState::Idle | SessionState::NewInviteRequired => {}
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if acts.reconnect_now && ui.button("Şimdi yeniden dene").clicked() {
            app.send(SessionCommand::ReconnectNow);
        }
        if acts.hang_up {
            let label = match st.state {
                SessionState::Connecting | SessionState::Authenticating => "İptal",
                SessionState::ConnectedProvisional => "Kapat (eşleşmeden çık)",
                SessionState::Ringing { .. } => vm::connection::CANCEL_RING_LABEL,
                _ => "Görüşmeyi kapat",
            };
            if ui.button(label).clicked() {
                app.send(SessionCommand::HangUp);
            }
        }
    });
}

/// T016-B: gelen arama — kabul etmeden ses başlamaz (otomatik kabul yok).
///
/// İnceleme DÜŞÜK-5a: düğmelerin kimlikleri sabittir (başka bir denetimden odak taşınmaz) ve
/// "Kabul et" yalnız **fare/dokunma** tıklamasıyla çalışır (klavyeyle Enter/Boşluk kabul
/// etmez; `clicked_by`), görünüm ekranda `ACCEPT_ARM_DELAY` kadar kaldıktan sonra. "Reddet"
/// her yolla hemen çalışır (güvenli yön).
fn incoming_call(app: &mut SefaApp, ui: &mut egui::Ui) {
    let now = std::time::Instant::now();
    let shown_at = *app.ring_shown_at.get_or_insert(now);
    let armed = vm::connection::accept_armed(Some(shown_at), now);
    if !armed {
        // Silahlanınca düğme yeniden çizilsin.
        ui.ctx()
            .request_repaint_after(vm::connection::ACCEPT_ARM_DELAY);
    }
    ui.label(RichText::new(vm::connection::INCOMING_CALL).strong());
    ui.horizontal(|ui| {
        let accept = ui
            .push_id("sv_ring_accept", |ui| {
                ui.add_enabled(armed, egui::Button::new(vm::connection::ACCEPT_LABEL))
            })
            .inner;
        if accept.has_focus() {
            accept.surrender_focus();
        }
        if armed && accept.clicked_by(egui::PointerButton::Primary) {
            app.send(SessionCommand::AcceptCall);
        }
        let reject = ui
            .push_id("sv_ring_reject", |ui| {
                ui.button(vm::connection::REJECT_LABEL)
            })
            .inner;
        if reject.clicked() {
            app.send(SessionCommand::RejectCall);
        }
    });
}

/// T016-B "Hazır bekle" (varsayılan kapalı; seçim kaydedilir).
fn standby_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let mut on = app.settings.settings.network.standby;
    if ui.checkbox(&mut on, vm::settings::STANDBY_LABEL).changed() {
        app.set_standby(on);
    }
    // T016-C (T016B-D7): macOS'ta ağ değişimi/uyanma bildirimi yok; o cümle yalnız Windows'ta.
    ui.label(caps::pick(
        CURRENT,
        vm::settings::STANDBY_EXPLAIN,
        vm::settings::STANDBY_EXPLAIN_MAC,
    ));
}

fn create_and_join(app: &mut SefaApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if ui.button("Oda oluştur (davet kodu üret)").clicked() {
            app.create_room();
        }
        ui.add(
            egui::TextEdit::singleline(&mut app.internet_addr_input)
                .hint_text(
                    "İnternet adresi (ayrı evlerdeyseniz; modeminizin dış IP'si, isterseniz adres:port)",
                )
                .desired_width(330.0),
        );
    });
    // İsteğe bağlı alan: boşsa bugünkü davranış. Yalnız IP (alan adı çözümlenmez).
    if let Ok(Some(a)) = sv_engine::session::parse_internet_address(&app.internet_addr_input)
        && a.looks_internal()
    {
        ui.colored_label(WARN, sv_engine::session::text::INTERNAL_ADDRESS_WARNING);
    }
    stun_switch(app, ui);
    ui.add_space(8.0);
    ui.label("Davet koduyla katıl:");
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.invite_input)
                .password(true)
                .hint_text("SV1…")
                .desired_width(260.0),
        );
        if ui.button("Panodan yapıştır").clicked() {
            app.paste_invite();
        }
        if ui.button("Katıl").clicked() {
            app.join();
        }
    });
}

fn call_paired(app: &mut SefaApp, ui: &mut egui::Ui) {
    ui.label("Eşleşmiş kardeşini davetsiz ara:");
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.peer_addr_input)
                .hint_text("Karşı tarafın adresi (isteğe bağlı), ör. 192.168.1.20:47820")
                .desired_width(260.0),
        );
        if ui.button("Ara").clicked() && app.apply_peer_address() {
            app.message = None;
            app.network_command(SessionCommand::CallPairedPeer);
        }
    });
    // Kayıtlı adresin kendisi gösterilmez; yalnız varlığı.
    ui.label(stored_address_hint(app.status.has_stored_peer_address));
    address_code(app, ui);
}

/// T016-C: adres kodu (eşleşmiş aramanın yedeği). Kendi kodumuzu oluşturup kopyalama ve karşı
/// tarafın kodunu yapıştırma; kodun kendisi gösterilmez (yalnız kopyalanır).
fn address_code(app: &mut SefaApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.label(vm::connection::ADDRESS_CODE_HINT);
    ui.horizontal(|ui| {
        if ui.button("Adres kodu oluştur").clicked() {
            app.create_address_code();
        }
        if app.address_code.is_some() {
            if ui.button("Adres kodunu kopyala").clicked() {
                app.copy_address_code();
            }
            if app.address_code_copied {
                ui.label(caps::pick(CURRENT, caps::COPIED_WINDOWS, caps::COPIED_MAC));
            }
        }
    });
    if app.address_code.is_some() {
        ui.colored_label(WARN, vm::connection::ADDRESS_CODE_HAS_ADDRESS);
    }
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.address_code_input)
                .password(true)
                .hint_text("SVA1…")
                .desired_width(260.0),
        );
        if ui.button("Panodan yapıştır").clicked() {
            app.paste_address_code();
        }
        if ui.button("Adres kodunu yapıştır").clicked() {
            app.use_address_code();
        }
    });
}

fn listening(app: &mut SefaApp, ui: &mut egui::Ui) {
    if app.invite.is_some() {
        ui.label(
            "Davet kodu hazır. Kodu yalnız kardeşinize gönderin: 5 dakika geçerli ve tek \
             kullanımlık.",
        );
        ui.horizontal(|ui| {
            if ui.button("Daveti kopyala").clicked() {
                app.copy_invite();
            }
            if app.invite_copied {
                ui.label(caps::pick(CURRENT, caps::COPIED_WINDOWS, caps::COPIED_MAC));
            }
        });
        ui.colored_label(WARN, vm::connection::INVITE_HAS_ADDRESS);
    } else {
        ui.label("Davet hazırlanıyor…");
    }
    ui.add_space(8.0);
    ui.label("Karşı taraf size bir yanıt kodu gönderdiyse buraya yapıştırın:");
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.response_input)
                .password(true)
                .hint_text("SVR1…")
                .desired_width(260.0),
        );
        if ui.button("Panodan yapıştır").clicked() {
            app.paste_response();
        }
        if ui.button("Yanıt kodunu gir").clicked() {
            app.accept_response();
        }
    });
    if ui.button("Odayı kapat (daveti iptal et)").clicked() {
        app.send(SessionCommand::CancelInvite);
    }
}

/// Katılımcı: host'a geri gönderilecek yanıt kodu (iki yönlü davet).
fn response_out(app: &mut SefaApp, ui: &mut egui::Ui) {
    if app.response.is_none() {
        return;
    }
    ui.label(
        "Karşı tarafa doğrudan ulaşılamazsa: aşağıdaki yanıt kodunu davet sahibine gönderin; \
         o yapıştırınca bağlantı iki yönden denenir.",
    );
    ui.horizontal(|ui| {
        if ui.button("Yanıt kodunu kopyala").clicked() {
            app.copy_response();
        }
        if app.response_copied {
            ui.label(caps::pick(CURRENT, caps::COPIED_WINDOWS, caps::COPIED_MAC));
        }
    });
    ui.colored_label(
        WARN,
        "Yanıt kodu bu bilgisayarın ağ adresini içerir; yalnız davet sahibine gönderin.",
    );
}

/// "Dış adresimi otomatik bul" (STUN): varsayılan kapalı; seçim kaydedilir ve kutuyu
/// kaldırınca geri alınır (T016-A). Görüşme ve Ayarlar sayfasında aynı kutu.
fn stun_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let mut on = app.stun_enabled;
    if ui
        .checkbox(&mut on, "Dış adresimi otomatik bul (STUN)")
        .changed()
    {
        app.set_stun_enabled(on);
    }
    if app.stun_enabled {
        ui.label(vm::settings::STUN_CONSENT);
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.stun_server)
                .hint_text(sv_net::discovery::stun::DEFAULT_STUN_SERVER)
                .desired_width(260.0),
        );
        // Sunucu değişince onay yeni sunucuyla kaydedilir (geçersizse kayıtlı onay kalır).
        if r.lost_focus() {
            app.set_stun_enabled(true);
        }
    }
}

/// SAS: kelimeler ve onaylar bağlantıya bağlı görünümden (T006-D3).
fn sas(app: &mut SefaApp, ui: &mut egui::Ui) {
    let Some(h) = app.handle.as_ref() else {
        return;
    };
    let view = h.sas_view();
    let state = app.status.state;
    let Some(s) = app.sas_gate.screen(state, &view, Instant::now()) else {
        ui.label("Güvenlik kelimeleri hazırlanıyor…");
        return;
    };
    ui.label(RichText::new("Güvenlik kelimeleri").strong());
    ui.label("Kardeşinizle sesli olarak karşılaştırın. Dört kelime de aynı olmalı.");
    ui.horizontal(|ui| {
        for w in &s.words {
            ui.label(RichText::new(w).size(28.0).strong());
        }
    });
    if s.replaces_pinned {
        ui.colored_label(
            WARN,
            "Dikkat: onaylarsanız şu an kayıtlı olan eşleşmenin yerini bu kişi alır.",
        );
    }
    if s.peer_confirmed {
        ui.label("Karşı taraf kelimeleri onayladı.");
    }
    if let Some(t) = s.status {
        ui.label(t);
    }
    let mut decision = None;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                s.can_decide,
                egui::Button::new("Kelimeler aynı, bu benim kardeşim"),
            )
            .clicked()
        {
            decision = Some(true);
        }
        if ui
            .add_enabled(s.can_decide, egui::Button::new("Kelimeler farklı"))
            .clicked()
        {
            decision = Some(false);
        }
    });
    if let Some(ok) = decision {
        app.decide_sas(s.epoch, ok);
    }
}

fn media(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let ind = app.media_indicator(Instant::now());
    let mic = match (ind, st.user_muted) {
        (MediaIndicator::Applied, true) => RichText::new("Mikrofon: KAPALI"),
        (MediaIndicator::Applied, false) => RichText::new("Mikrofon: açık"),
        (MediaIndicator::Applying, _) => RichText::new("Mikrofon: uygulanıyor…"),
        (MediaIndicator::Unconfirmed, _) => {
            RichText::new("Susturma doğrulanamadı! Mikrofonunuz açık olabilir.").color(WARN)
        }
    };
    ui.label(mic);
    if st.user_deafened && ind == MediaIndicator::Applied {
        ui.label("Ses: KAPALI (karşı tarafı duymuyorsunuz)");
    }
    ui.horizontal(|ui| {
        let mute = if st.user_muted {
            "Mikrofonu aç"
        } else {
            "Sustur"
        };
        if ui.button(mute).clicked() {
            app.toggle_mute(1);
        }
        let deaf = if st.user_deafened {
            "Sesi aç"
        } else {
            "Sesi kapat (sağırlaştır)"
        };
        if ui.button(deaf).clicked() {
            app.toggle_deafen(1);
        }
    });
    if !st.pipeline_running && st.media_on {
        ui.colored_label(WARN, "Ses aygıtı çalışmıyor.");
    }
    // T012-E: seviye ve konuşma göstergesi yalnız gerçek ölçümden; ölçüm yoksa satır yok.
    for l in app.call_meters(Instant::now()).iter().flatten() {
        meter_line(ui, l);
    }
}

/// Seviye çubuğu (ölçülmüşse) ve açıklaması.
fn meter_line(ui: &mut egui::Ui, line: &MeterLine) {
    ui.horizontal(|ui| {
        if let Some(v) = line.bar {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(160.0, 10.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 2.0, Color32::from_gray(60));
            let mut bar = rect;
            bar.set_width(rect.width() * v.fill);
            let color = if v.speaking {
                TALK
            } else {
                Color32::from_gray(150)
            };
            p.rect_filled(bar, 2.0, color);
            let x = rect.left() + rect.width() * v.peak;
            p.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                egui::Stroke::new(1.0, Color32::WHITE),
            );
        }
        ui.label(line.text);
    });
}

/// Mikrofon testi (T012-E): ağ yok, kayıt yok, en çok 10 s; yalnız görüşme dışında.
fn mic_test(app: &mut SefaApp, ui: &mut egui::Ui) {
    ui.label(RichText::new("Mikrofon testi").strong());
    ui.label(vm::mic_test::PRIVACY_NOTE);
    let mut loopback = app.mic.loopback;
    if ui
        .checkbox(&mut loopback, "Kendimi duy (sesimi kulaklıktan dinlet)")
        .changed()
    {
        app.set_mic_loopback(loopback);
    }
    if loopback {
        ui.label(vm::mic_test::LOOPBACK_HINT);
    }
    let running = app.mic.test.is_some();
    let allowed = vm::mic_test::can_start(app.status.state, app.status.pipeline_running);
    ui.horizontal(|ui| {
        if running {
            if ui.button("Testi durdur").clicked() {
                app.stop_mic_test();
            }
        } else if ui
            .add_enabled(allowed.is_ok(), egui::Button::new("Mikrofonu test et"))
            .clicked()
        {
            app.start_mic_test();
        }
        if let (Some(t0), true) = (app.mic.started, running) {
            let left =
                vm::mic_test::remaining_secs(t0, Instant::now(), sv_engine::mic_test::MAX_DURATION);
            ui.label(format!("Kalan: {left} sn"));
        }
    });
    if let Err(t) = allowed
        && !running
    {
        ui.label(t);
    }
    if let Some(t) = app.mic.test.as_ref() {
        let phase = t.phase();
        let no_out = phase == sv_engine::mic_test::MicTestPhase::Running && !t.loopback_available();
        ui.label(vm::mic_test::phase_text(phase));
        if no_out {
            ui.colored_label(WARN, vm::mic_test::NO_LOOPBACK);
        }
        if let Some(l) = app.mic_meter(Instant::now()) {
            meter_line(ui, &l);
        }
        ui.label(vm::mic_test::AB_HINT);
        let current = app.mic.dsp.mode();
        ui.horizontal_wrapped(|ui| {
            for m in vm::settings::OFFERED_MODES {
                if ui
                    .radio(current == m, vm::settings::mode_label(m))
                    .clicked()
                {
                    app.set_mic_mode(m);
                }
            }
        });
    } else if let Some(p) = app.mic.last {
        ui.label(vm::mic_test::phase_text(p));
    }
}

// --- Ayarlar -------------------------------------------------------------

fn settings_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let restart = vm::settings::restart_note(app.handle.is_some());
    ui.label(RichText::new("Ses cihazları").strong());
    devices(app, ui);
    if app.restart_pending()
        && let Some(n) = restart
    {
        ui.colored_label(WARN, n);
    }
    ui.add_space(8.0);

    ui.label(RichText::new("Giden ses kalitesi").strong());
    let current = vm::settings::effective_mode(app.settings.settings.voice.ns_mode);
    // One plain-language line under each option (T008-B1).
    for (i, m) in vm::settings::OFFERED_MODES.into_iter().enumerate() {
        if ui
            .radio(current == m, vm::settings::mode_label(m))
            .clicked()
        {
            app.set_ns_mode(m);
        }
        ui.indent(("ns_mode_hint", i), |ui| {
            ui.weak(vm::settings::mode_hint(m));
        });
    }
    for t in vm::settings::NOT_YET {
        ui.add_enabled(false, egui::Label::new(t));
    }
    let mut adaptive = app.settings.platform.adaptive_network;
    if ui
        .checkbox(
            &mut adaptive,
            "Ağa göre uyarla (kayıp artınca bitrate ve kayıp korumasını ayarla)",
        )
        .changed()
    {
        app.set_adaptive(adaptive);
    }
    ui.add_space(8.0);
    mic_test(app, ui);
    ui.add_space(8.0);

    ui.label(RichText::new("Bas-konuş ve kısayollar").strong());
    keys(app, ui);
    ui.add_space(8.0);

    ui.label(RichText::new("Ağ").strong());
    ui.horizontal(|ui| {
        ui.label("Port (boş = 47820):");
        let r = ui.add(egui::TextEdit::singleline(&mut app.port_input).desired_width(80.0));
        if r.lost_focus() {
            app.apply_port_input();
        }
    });
    if let Some(e) = app.port_error {
        ui.colored_label(WARN, e);
    }
    stun_switch(app, ui);
    standby_switch(app, ui);
    ui.label("Modem port yönlendirme (UPnP) yoktur.");
    ui.add_space(8.0);

    ui.label(RichText::new("Pencere").strong());
    let tray_view = caps::tray_view(CURRENT, app.tray_active());
    let tray = tray_view.enabled;
    // T015-B: sunulmayan özellik (macOS) her zaman işaretsiz görünür; kayıtlı ayar korunur
    // (kutu kapalı olduğundan değişmez, ayar yeniden yazılmaz).
    let mut close_to_tray =
        caps::shown_checked(CURRENT.tray, app.settings.settings.ui.close_to_tray);
    if ui
        .add_enabled(
            tray,
            egui::Checkbox::new(
                &mut close_to_tray,
                "Kapatınca simge durumuna (tepsiye) küçült",
            ),
        )
        .changed()
        && tray
    {
        app.set_close_to_tray(close_to_tray);
    }
    let mut start_hidden = caps::shown_checked(CURRENT.tray, app.settings.settings.ui.start_hidden);
    if ui
        .add_enabled(
            tray,
            egui::Checkbox::new(&mut start_hidden, "Tepside gizli başla"),
        )
        .changed()
        && tray
    {
        app.set_start_hidden(start_hidden);
    }
    if tray && ui.button("Şimdi tepsiye küçült").clicked() {
        let ctx = ui.ctx().clone();
        app.hide_to_tray(&ctx);
    }
    if let Some(n) = tray_view.note {
        ui.label(n);
    }
    // T012-E: varsayılan kapalı; yalnız kullanıcı işaretleyince yazılır, kaldırınca silinir.
    // T012E-D6: after a failed change the box shows the state read back and stays usable.
    // T015-B: macOS deneme sürümünde kapalı ve "Mac deneme sürümünde yok" (`vm::caps`).
    let view = caps::autostart_view(CURRENT, app.autostart);
    let mut autostart = view.checked;
    if ui
        .add_enabled(
            view.enabled,
            egui::Checkbox::new(&mut autostart, caps::autostart_label(CURRENT)),
        )
        .changed()
        && view.enabled
    {
        app.set_autostart(autostart);
    }
    if let Some(h) = caps::autostart_hint(CURRENT) {
        ui.label(h);
    }
    for n in [view.note, view.change_note].into_iter().flatten() {
        ui.colored_label(WARN, n);
    }
}

fn devices(app: &mut SefaApp, ui: &mut egui::Ui) {
    for (dir, title, salt) in [
        (Direction::Capture, "Mikrofon", "sv-dev-in"),
        (Direction::Render, "Kulaklık/hoparlör", "sv-dev-out"),
    ] {
        let stored = match dir {
            Direction::Capture => app.settings.settings.audio.input_device.clone(),
            Direction::Render => app.settings.settings.audio.output_device.clone(),
        };
        let menu = vm::devices::menu(app.devices.as_deref(), dir, stored.as_ref());
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label(title);
            let selected = menu
                .choices
                .get(menu.selected)
                .map_or(vm::devices::FOLLOW_DEFAULT, |c| c.label.as_str());
            egui::ComboBox::from_id_salt(salt)
                .selected_text(selected)
                .width(300.0)
                .show_ui(ui, |ui| {
                    for (i, c) in menu.choices.iter().enumerate() {
                        if ui.selectable_label(i == menu.selected, &c.label).clicked()
                            && i != menu.selected
                        {
                            pick = Some(c.id.clone());
                        }
                    }
                });
        });
        if menu.missing {
            ui.colored_label(WARN, vm::devices::MISSING_WARNING);
        }
        if app
            .devices
            .as_ref()
            .is_some_and(|l| !l.iter().any(|d| d.direction == dir))
        {
            ui.label(vm::devices::none_found(dir));
        }
        if let Some(id) = pick {
            app.set_device(dir, id);
        }
    }
    ui.horizontal(|ui| {
        let label = if app.devices.is_some() {
            "Cihazları yenile"
        } else {
            "Cihazları listele"
        };
        if ui
            .add_enabled(app.device_rx.is_none(), egui::Button::new(label))
            .clicked()
        {
            app.list_devices();
        }
        if app.device_rx.is_some() {
            ui.label("Listeleniyor…");
        }
    });
    if app.device_error {
        ui.colored_label(WARN, "Cihazlar listelenemedi.");
    }
}

fn keys(app: &mut SefaApp, ui: &mut egui::Ui) {
    // T015-B: macOS deneme sürümünde kapalı ve "Mac deneme sürümünde yok"; Windows'ta önceki
    // davranış (platform thread'i başlamadıysa uyarı).
    let view = caps::hotkeys_view(CURRENT, app.platform.is_some());
    // T015-B: sunulmayan özellik (macOS) işaretsiz görünür; kayıtlı ayar korunur.
    let mut ptt = caps::shown_checked(CURRENT.hotkeys, app.settings.settings.voice.ptt.enabled);
    if ui
        .add_enabled(
            view.enabled,
            egui::Checkbox::new(&mut ptt, "Bas-konuş (tuşa basılıyken konuş)"),
        )
        .changed()
        && view.enabled
    {
        app.set_ptt_enabled(ptt);
    }
    if let Some(n) = view.note {
        ui.colored_label(WARN, n);
    }
    let waiting = app.key_assign.waiting();
    egui::Grid::new("sv-keys").num_columns(3).show(ui, |ui| {
        for slot in [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen] {
            ui.label(slot.label());
            let current = vm::hotkey::key_of(&app.settings.settings.voice, slot)
                .map_or_else(|| String::from("atanmadı"), vm::hotkey::hotkey_label);
            if waiting == Some(slot) {
                ui.label(
                    RichText::new("Bir tuşa ya da fare yan tuşuna basın (Esc: vazgeç)…").strong(),
                );
            } else {
                ui.label(current);
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        view.enabled && waiting.is_none(),
                        egui::Button::new("Tuş ata"),
                    )
                    .clicked()
                {
                    app.start_key_assign(slot);
                }
                if waiting == Some(slot) && ui.button("Vazgeç").clicked() {
                    app.key_assign.cancel();
                }
                if view.enabled
                    && waiting.is_none()
                    && vm::hotkey::key_of(&app.settings.settings.voice, slot).is_some()
                    && ui.button("Kaldır").clicked()
                {
                    app.clear_key(slot);
                }
            });
            ui.end_row();
        }
    });
    if let Some(n) = app.key_note {
        ui.colored_label(WARN, n);
    }
}

// --- Güven ---------------------------------------------------------------

fn trust_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let acts = vm::connection::actions(st.state, st.paired, app.handle.is_some());
    let (mine, peer) = app.fingerprints();
    let view = vm::confirm::trust_view(mine.as_deref(), app.identity_renewed, acts.trust_changes);
    ui.label(RichText::new("Parmak izleri").strong());
    ui.label(
        "Parmak izi, kimlik anahtarının kısa özetidir. Kardeşinizle karşılaştırmak \
         isterseniz sesli okuyun; kimseyle paylaşmanız gerekmez.",
    );
    egui::Grid::new("sv-fp").num_columns(2).show(ui, |ui| {
        ui.label("Bu bilgisayar");
        ui.monospace(view.mine.as_str());
        ui.end_row();
        ui.label("Eşleşmiş kardeş");
        ui.monospace(peer.as_deref().unwrap_or(if st.paired {
            vm::format::DASH
        } else {
            "eşleşme yok"
        }));
        ui.end_row();
    });
    if app.handle.is_none() {
        ui.label("Parmak izleri ilk ağ işleminden (oda oluştur / katıl / ara) sonra görünür.");
    }
    ui.add_space(8.0);
    if let Some(n) = view.note {
        ui.colored_label(WARN, n);
    } else if !acts.trust_changes && app.handle.is_some() {
        ui.label("Bu işlemler yalnız görüşme dışında yapılabilir.");
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                view.actions_enabled && st.paired,
                egui::Button::new(Destructive::ForgetPeer.title()),
            )
            .clicked()
        {
            app.request_destructive(Destructive::ForgetPeer);
        }
        if ui
            .add_enabled(
                view.actions_enabled,
                egui::Button::new(Destructive::RenewIdentity.title()),
            )
            .clicked()
        {
            app.request_destructive(Destructive::RenewIdentity);
        }
    });
}

// --- İstatistik ve tanılama ---------------------------------------------

fn rows_grid(ui: &mut egui::Ui, id: &str, rows: &[(&'static str, String)]) {
    egui::Grid::new(id)
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            for (k, v) in rows {
                ui.label(*k);
                ui.label(v);
                ui.end_row();
            }
        });
}

fn stats_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let input = vm::format::StatsInput {
        in_call: matches!(
            st.state,
            SessionState::Connected | SessionState::ConnectedProvisional
        ),
        mode: st.mode,
        stats: app.stats,
        adapt: app
            .handle
            .as_ref()
            .map(sv_engine::session::SessionHandle::adapt_view)
            .unwrap_or_default(),
        dropped_events: app.dropped_events,
    };
    ui.label(
        "Yalnız gerçekten ölçülen değerler gösterilir; ölçülmeyenler \"—\". Konuşma gecikmesi \
         (ağızdan kulağa) ölçülmüyor.",
    );
    rows_grid(ui, "sv-stats", &vm::format::stats_rows(&input));
}

fn diag_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let input = vm::diag::DiagInput {
        releases: app.platform.as_ref().map(|p| p.release_counts()),
        hotkey: app.hotkey_status,
        any_hotkey: any_hotkey(app),
        ptt_mode: app.ptt_mode(),
        ptt_applied: app.handle.as_ref().map(|h| h.ptt_applied()),
        tray: app.tray_active(),
        load_note: app.load_note,
        save_failed: app.saver.failed(),
        dropped_events: app.dropped_events,
        hotkeys_offered: CURRENT.hotkeys,
    };
    rows_grid(ui, "sv-diag", &vm::diag::rows(&input));
    // T016-A: yalnız bilgi (uyarı değil); sayı/adres göstermez.
    if app.status.stun_port_changed {
        ui.label(vm::warnings::DIAG_PORT_MAPPED_DIFFERS);
    }
    ui.add_space(8.0);
    ui.label(RichText::new("Yardım").strong());
    for t in caps::help_texts(CURRENT) {
        ui.label(*t);
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kayıtlı adresin kendisi arayüz metnine girmez: ipucu sabittir, rakam/adres içermez.
    #[test]
    fn stored_address_hint_never_contains_an_address() {
        let with = stored_address_hint(true);
        let without = stored_address_hint(false);
        assert!(with.contains("Kayıtlı adres var"));
        assert!(!without.contains("Kayıtlı adres var"));
        for t in [with, without] {
            assert!(!t.chars().any(|c| c.is_ascii_digit()), "{t}");
        }
    }
}
