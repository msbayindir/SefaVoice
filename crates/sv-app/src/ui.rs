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
use crate::vm::i18n::{self as tx, Lang, fill};
use crate::vm::meter::MeterLine;

const WARN: Color32 = Color32::from_rgb(220, 80, 60);
/// Level bar while speech is detected.
const TALK: Color32 = Color32::from_rgb(70, 170, 90);

const PAGES: [(Page, tx::Text); 5] = [
    (Page::Call, tx::PAGE_CALL),
    (Page::Settings, tx::PAGE_SETTINGS),
    (Page::Trust, tx::PAGE_TRUST),
    (Page::Stats, tx::PAGE_STATS),
    (Page::Diag, tx::PAGE_DIAG),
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
        let l = app.lang;
        ui.horizontal(|ui| {
            for (p, label) in PAGES {
                ui.selectable_value(&mut app.page, p, l.t(label));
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
    let l = app.lang;
    ui.label(RichText::new(l.t(tx::BEFORE_YOU_START)).strong());
    ui.label(l.t(caps::pick(
        CURRENT,
        tx::FIREWALL_NOTE,
        tx::MAC_FIRST_USE_NOTE,
    )));
    ui.horizontal(|ui| {
        if ui.button(l.t(tx::UNDERSTOOD_CONTINUE)).clicked() {
            app.firewall_note_accepted();
        }
        if ui.button(l.t(tx::CANCEL)).clicked() {
            app.firewall_note_declined();
        }
    });
}

fn confirm_dialog(app: &mut SefaApp, ui: &mut egui::Ui, a: Destructive) {
    let l = app.lang;
    ui.label(RichText::new(l.t(a.title())).strong());
    ui.label(l.t(a.body()));
    ui.horizontal(|ui| {
        if ui
            .button(RichText::new(l.t(a.confirm_label())).color(WARN))
            .clicked()
        {
            app.confirm_destructive(a);
        }
        if ui.button(l.t(tx::CANCEL)).clicked() {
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
    let l = app.lang;
    if let Some(e) = app.start_error {
        ui.colored_label(WARN, e.get(l, CURRENT));
    }
    if let Some(w) = vm::settings::load_warning(app.load_note) {
        ui.colored_label(WARN, l.t(w));
    }
    if let Some(w) = vm::settings::save_blocked(app.read_only || !app.saver.enabled()) {
        ui.colored_label(WARN, l.t(w));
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
        ui.colored_label(WARN, l.t(w));
    }
    if let Some((m, is_err)) = app.message {
        let m = m.get(l, CURRENT);
        if is_err {
            ui.colored_label(WARN, m);
        } else {
            ui.label(m);
        }
    }
}

fn status_line(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    let state = l.t(vm::connection::state_text(st.state));
    ui.label(fill(l.t(tx::STATUS_LINE), &[("state", state)]));
    if matches!(
        st.state,
        SessionState::Connected | SessionState::ConnectedProvisional
    ) {
        // Bağlantı modu gerçek bağlantıdan (adres gösterilmez).
        let mode = vm::format::mode_text(l, st.mode);
        ui.label(fill(l.t(tx::CONNECTION_LINE), &[("mode", mode)]));
        peer_media(ui, l, st.peer_muted, st.peer_deafened);
    }
    if st.state == SessionState::Reconnecting {
        ui.label(l.t(tx::RECONNECTING));
    }
    if st.standby
        && matches!(
            st.state,
            SessionState::Idle | SessionState::NewInviteRequired
        )
    {
        ui.label(l.t(tx::STANDBY_ON));
    }
    if app.ptt_mode()
        && let Some(h) = app.handle.as_ref()
    {
        ui.label(l.t(if h.ptt_applied() {
            tx::PTT_HELD
        } else {
            tx::PTT_RELEASED
        }));
    }
}

fn peer_media(ui: &mut egui::Ui, l: Lang, muted: bool, deafened: bool) {
    let t = match (muted, deafened) {
        (_, true) => tx::PEER_DEAFENED,
        (true, false) => tx::PEER_MUTED,
        (false, false) => tx::PEER_MIC_ON,
    };
    ui.label(l.t(t));
}

// --- Görüşme -------------------------------------------------------------

fn call_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    let acts = vm::connection::actions(st.state, st.paired, app.handle.is_some());
    if let Some(g) = acts.guide {
        ui.colored_label(WARN, l.t(g));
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
        let port = port.to_string();
        ui.label(fill(
            l.t(tx::THIS_ADDRESS),
            &[("ip", ip.as_str()), ("port", port.as_str())],
        ));
    }
    match st.state {
        SessionState::Listening => listening(app, ui),
        SessionState::Connecting | SessionState::Authenticating => {
            ui.label(l.t(tx::CONNECTING_HINT));
            response_out(app, ui);
        }
        SessionState::ConnectedProvisional => {
            sas(app, ui);
            ui.separator();
            media(app, ui);
            ui.label(l.t(tx::SAS_TIMEOUT_HINT));
        }
        SessionState::Connected | SessionState::Reconnecting => media(app, ui),
        // T016-B: gelen arama (kabul/ret) ve arayan tarafta "Çalıyor…".
        SessionState::Ringing { incoming: true } => incoming_call(app, ui),
        SessionState::Ringing { incoming: false } => {
            ui.label(l.t(tx::CALLER_RINGING));
        }
        SessionState::Idle | SessionState::NewInviteRequired => {}
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if acts.reconnect_now && ui.button(l.t(tx::RETRY_NOW)).clicked() {
            app.send(SessionCommand::ReconnectNow);
        }
        if acts.hang_up {
            let label = match st.state {
                SessionState::Connecting | SessionState::Authenticating => tx::HANGUP_CONNECTING,
                SessionState::ConnectedProvisional => tx::HANGUP_PROVISIONAL,
                SessionState::Ringing { .. } => tx::CANCEL,
                _ => tx::HANGUP,
            };
            if ui.button(l.t(label)).clicked() {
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
    let l = app.lang;
    let now = std::time::Instant::now();
    let shown_at = *app.ring_shown_at.get_or_insert(now);
    let armed = vm::connection::accept_armed(Some(shown_at), now);
    if !armed {
        // Silahlanınca düğme yeniden çizilsin.
        ui.ctx()
            .request_repaint_after(vm::connection::ACCEPT_ARM_DELAY);
    }
    ui.label(RichText::new(l.t(tx::INCOMING_CALL)).strong());
    ui.horizontal(|ui| {
        let accept = ui
            .push_id("sv_ring_accept", |ui| {
                ui.add_enabled(armed, egui::Button::new(l.t(tx::ACCEPT_LABEL)))
            })
            .inner;
        if accept.has_focus() {
            accept.surrender_focus();
        }
        if armed && accept.clicked_by(egui::PointerButton::Primary) {
            app.send(SessionCommand::AcceptCall);
        }
        let reject = ui
            .push_id("sv_ring_reject", |ui| ui.button(l.t(tx::REJECT_LABEL)))
            .inner;
        if reject.clicked() {
            app.send(SessionCommand::RejectCall);
        }
    });
}

/// T016-B "Hazır bekle" (varsayılan kapalı; seçim kaydedilir).
fn standby_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let mut on = app.settings.settings.network.standby;
    if ui.checkbox(&mut on, l.t(tx::STANDBY_LABEL)).changed() {
        app.set_standby(on);
    }
    // T016-C (T016B-D7): macOS'ta ağ değişimi/uyanma bildirimi yok; o cümle yalnız Windows'ta.
    ui.label(l.t(caps::pick(
        CURRENT,
        tx::STANDBY_EXPLAIN,
        tx::STANDBY_EXPLAIN_MAC,
    )));
}

fn create_and_join(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    ui.horizontal(|ui| {
        if ui.button(l.t(tx::CREATE_ROOM)).clicked() {
            app.create_room();
        }
        ui.add(
            egui::TextEdit::singleline(&mut app.internet_addr_input)
                .hint_text(l.t(tx::INTERNET_ADDR_HINT))
                .desired_width(330.0),
        );
    });
    // İsteğe bağlı alan: boşsa bugünkü davranış. Yalnız IP (alan adı çözümlenmez).
    if let Ok(Some(a)) = sv_engine::session::parse_internet_address(&app.internet_addr_input)
        && a.looks_internal()
    {
        ui.colored_label(
            WARN,
            tx::engine_text(
                l,
                CURRENT,
                sv_engine::session::text::INTERNAL_ADDRESS_WARNING,
            ),
        );
    }
    stun_switch(app, ui);
    ui.add_space(8.0);
    ui.label(l.t(tx::JOIN_WITH_INVITE));
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.invite_input)
                .password(true)
                .hint_text("SV1…")
                .desired_width(260.0),
        );
        if ui.button(l.t(tx::PASTE)).clicked() {
            app.paste_invite();
        }
        if ui.button(l.t(tx::JOIN)).clicked() {
            app.join();
        }
    });
}

fn call_paired(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    ui.label(l.t(tx::CALL_PAIRED_TITLE));
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.peer_addr_input)
                .hint_text(l.t(tx::PEER_ADDR_HINT))
                .desired_width(260.0),
        );
        if ui.button(l.t(tx::CALL)).clicked() && app.apply_peer_address() {
            app.message = None;
            app.network_command(SessionCommand::CallPairedPeer);
        }
    });
    // Kayıtlı adresin kendisi gösterilmez; yalnız varlığı.
    ui.label(l.t(if app.status.has_stored_peer_address {
        tx::STORED_ADDRESS_YES
    } else {
        tx::STORED_ADDRESS_NO
    }));
    address_code(app, ui);
}

/// T016-C: adres kodu (eşleşmiş aramanın yedeği). Kendi kodumuzu oluşturup kopyalama ve karşı
/// tarafın kodunu yapıştırma; kodun kendisi gösterilmez (yalnız kopyalanır).
fn address_code(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    ui.add_space(4.0);
    ui.label(l.t(tx::ADDRESS_CODE_HINT));
    ui.horizontal(|ui| {
        if ui.button(l.t(tx::CREATE_ADDRESS_CODE)).clicked() {
            app.create_address_code();
        }
        if app.address_code.is_some() {
            if ui.button(l.t(tx::COPY_ADDRESS_CODE)).clicked() {
                app.copy_address_code();
            }
            if app.address_code_copied {
                ui.label(l.t(copied()));
            }
        }
    });
    if app.address_code.is_some() {
        ui.colored_label(WARN, l.t(tx::ADDRESS_CODE_HAS_ADDRESS));
    }
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.address_code_input)
                .password(true)
                .hint_text("SVA1…")
                .desired_width(260.0),
        );
        if ui.button(l.t(tx::PASTE)).clicked() {
            app.paste_address_code();
        }
        if ui.button(l.t(tx::USE_ADDRESS_CODE)).clicked() {
            app.use_address_code();
        }
    });
}

fn listening(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if app.invite.is_some() {
        ui.label(l.t(tx::INVITE_READY));
        ui.horizontal(|ui| {
            if ui.button(l.t(tx::COPY_INVITE)).clicked() {
                app.copy_invite();
            }
            if app.invite_copied {
                ui.label(l.t(copied()));
            }
        });
        ui.colored_label(WARN, l.t(tx::INVITE_HAS_ADDRESS));
    } else {
        ui.label(l.t(tx::INVITE_PREPARING));
    }
    ui.add_space(8.0);
    ui.label(l.t(tx::RESPONSE_PROMPT));
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.response_input)
                .password(true)
                .hint_text("SVR1…")
                .desired_width(260.0),
        );
        if ui.button(l.t(tx::PASTE)).clicked() {
            app.paste_response();
        }
        if ui.button(l.t(tx::ENTER_RESPONSE)).clicked() {
            app.accept_response();
        }
    });
    if ui.button(l.t(tx::CLOSE_ROOM)).clicked() {
        app.send(SessionCommand::CancelInvite);
    }
}

/// Katılımcı: host'a geri gönderilecek yanıt kodu (iki yönlü davet).
fn response_out(app: &mut SefaApp, ui: &mut egui::Ui) {
    if app.response.is_none() {
        return;
    }
    let l = app.lang;
    ui.label(l.t(tx::RESPONSE_OUT_HINT));
    ui.horizontal(|ui| {
        if ui.button(l.t(tx::COPY_RESPONSE)).clicked() {
            app.copy_response();
        }
        if app.response_copied {
            ui.label(l.t(copied()));
        }
    });
    ui.colored_label(WARN, l.t(tx::RESPONSE_HAS_ADDRESS));
}

/// "Copied" note of this build.
const fn copied() -> tx::Text {
    caps::pick(CURRENT, tx::COPIED_WINDOWS, tx::COPIED_MAC)
}

/// "Dış adresimi otomatik bul" (STUN): varsayılan kapalı; seçim kaydedilir ve kutuyu
/// kaldırınca geri alınır (T016-A). Görüşme ve Ayarlar sayfasında aynı kutu.
fn stun_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let mut on = app.stun_enabled;
    if ui.checkbox(&mut on, l.t(tx::STUN_LABEL)).changed() {
        app.set_stun_enabled(on);
    }
    if app.stun_enabled {
        // Standby's network-change query exists only on Windows (T016B-D7).
        ui.label(l.t(caps::pick(CURRENT, tx::STUN_CONSENT, tx::STUN_CONSENT_MAC)));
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
    let l = app.lang;
    let view = h.sas_view();
    let state = app.status.state;
    let Some(s) = app.sas_gate.screen(state, &view, Instant::now()) else {
        ui.label(l.t(tx::SAS_PREPARING));
        return;
    };
    ui.label(RichText::new(l.t(tx::SAS_TITLE)).strong());
    ui.label(l.t(tx::SAS_COMPARE));
    ui.horizontal(|ui| {
        for w in &s.words {
            ui.label(RichText::new(w).size(28.0).strong());
        }
    });
    if s.replaces_pinned {
        ui.colored_label(WARN, l.t(tx::SAS_REPLACES));
    }
    if s.peer_confirmed {
        ui.label(l.t(tx::SAS_PEER_CONFIRMED));
    }
    if let Some(t) = s.status {
        ui.label(l.t(t));
    }
    let mut decision = None;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(s.can_decide, egui::Button::new(l.t(tx::SAS_SAME)))
            .clicked()
        {
            decision = Some(true);
        }
        if ui
            .add_enabled(s.can_decide, egui::Button::new(l.t(tx::SAS_DIFFERENT)))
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
    let l = app.lang;
    let ind = app.media_indicator(Instant::now());
    let mic = match (ind, st.user_muted) {
        (MediaIndicator::Applied, true) => RichText::new(l.t(tx::MIC_STATE_OFF)),
        (MediaIndicator::Applied, false) => RichText::new(l.t(tx::MIC_STATE_ON)),
        (MediaIndicator::Applying, _) => RichText::new(l.t(tx::MIC_STATE_APPLYING)),
        (MediaIndicator::Unconfirmed, _) => RichText::new(l.t(tx::MUTE_UNCONFIRMED)).color(WARN),
    };
    ui.label(mic);
    if st.user_deafened && ind == MediaIndicator::Applied {
        ui.label(l.t(tx::DEAFENED_STATE));
    }
    ui.horizontal(|ui| {
        let mute = if st.user_muted { tx::UNMUTE } else { tx::MUTE };
        if ui.button(l.t(mute)).clicked() {
            app.toggle_mute(1);
        }
        let deaf = if st.user_deafened {
            tx::UNDEAFEN
        } else {
            tx::DEAFEN
        };
        if ui.button(l.t(deaf)).clicked() {
            app.toggle_deafen(1);
        }
    });
    if !st.pipeline_running && st.media_on {
        ui.colored_label(WARN, l.t(tx::AUDIO_DEVICE_NOT_RUNNING));
    }
    // T012-E: seviye ve konuşma göstergesi yalnız gerçek ölçümden; ölçüm yoksa satır yok.
    for m in app.call_meters(Instant::now()).iter().flatten() {
        meter_line(ui, l, m);
    }
}

/// Seviye çubuğu (ölçülmüşse) ve açıklaması.
fn meter_line(ui: &mut egui::Ui, l: Lang, line: &MeterLine) {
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
        ui.label(l.t(line.text));
    });
}

/// Mikrofon testi (T012-E): ağ yok, kayıt yok, en çok 10 s; yalnız görüşme dışında.
fn mic_test(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    ui.label(RichText::new(l.t(tx::MIC_TEST_TITLE)).strong());
    ui.label(l.t(tx::PRIVACY_NOTE));
    let mut loopback = app.mic.loopback;
    if ui
        .checkbox(&mut loopback, l.t(tx::LOOPBACK_LABEL))
        .changed()
    {
        app.set_mic_loopback(loopback);
    }
    if loopback {
        ui.label(l.t(tx::LOOPBACK_HINT));
    }
    let running = app.mic.test.is_some();
    let allowed = vm::mic_test::can_start(app.status.state, app.status.pipeline_running);
    ui.horizontal(|ui| {
        if running {
            if ui.button(l.t(tx::STOP_TEST)).clicked() {
                app.stop_mic_test();
            }
        } else if ui
            .add_enabled(allowed.is_ok(), egui::Button::new(l.t(tx::START_TEST)))
            .clicked()
        {
            app.start_mic_test();
        }
        if let (Some(t0), true) = (app.mic.started, running) {
            let left =
                vm::mic_test::remaining_secs(t0, Instant::now(), sv_engine::mic_test::MAX_DURATION);
            let left = left.to_string();
            ui.label(fill(l.t(tx::TIME_LEFT), &[("secs", left.as_str())]));
        }
    });
    if let Err(t) = allowed
        && !running
    {
        ui.label(l.t(t));
    }
    if let Some(t) = app.mic.test.as_ref() {
        let phase = t.phase();
        let no_out = phase == sv_engine::mic_test::MicTestPhase::Running && !t.loopback_available();
        ui.label(l.t(vm::mic_test::phase_text(phase)));
        if no_out {
            ui.colored_label(WARN, l.t(tx::NO_LOOPBACK));
        }
        if let Some(m) = app.mic_meter(Instant::now()) {
            meter_line(ui, l, &m);
        }
        ui.label(l.t(tx::AB_HINT));
        let current = app.mic.dsp.mode();
        ui.horizontal_wrapped(|ui| {
            for m in vm::settings::OFFERED_MODES {
                if ui
                    .radio(current == m, l.t(vm::settings::mode_label(m)))
                    .clicked()
                {
                    app.set_mic_mode(m);
                }
            }
        });
    } else if let Some(p) = app.mic.last {
        ui.label(l.t(vm::mic_test::phase_text(p)));
    }
}

// --- Ayarlar -------------------------------------------------------------

fn settings_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let restart = vm::settings::restart_note(app.handle.is_some());
    ui.label(RichText::new(l.t(tx::SECTION_DEVICES)).strong());
    devices(app, ui);
    if app.restart_pending()
        && let Some(n) = restart
    {
        ui.colored_label(WARN, l.t(n));
    }
    ui.add_space(8.0);

    ui.label(RichText::new(l.t(tx::SECTION_QUALITY)).strong());
    let current = vm::settings::effective_mode(app.settings.settings.voice.ns_mode);
    // One plain-language line under each option (T008-B1).
    for (i, m) in vm::settings::OFFERED_MODES.into_iter().enumerate() {
        if ui
            .radio(current == m, l.t(vm::settings::mode_label(m)))
            .clicked()
        {
            app.set_ns_mode(m);
        }
        ui.indent(("ns_mode_hint", i), |ui| {
            ui.weak(l.t(vm::settings::mode_hint(m)));
        });
    }
    for t in vm::settings::NOT_YET {
        ui.add_enabled(false, egui::Label::new(l.t(t)));
    }
    let mut adaptive = app.settings.platform.adaptive_network;
    if ui
        .checkbox(&mut adaptive, l.t(tx::ADAPTIVE_LABEL))
        .changed()
    {
        app.set_adaptive(adaptive);
    }
    ui.add_space(8.0);
    mic_test(app, ui);
    ui.add_space(8.0);

    ui.label(RichText::new(l.t(tx::SECTION_KEYS)).strong());
    keys(app, ui);
    ui.add_space(8.0);

    ui.label(RichText::new(l.t(tx::SECTION_NETWORK)).strong());
    ui.horizontal(|ui| {
        ui.label(l.t(tx::PORT_LABEL));
        let r = ui.add(egui::TextEdit::singleline(&mut app.port_input).desired_width(80.0));
        if r.lost_focus() {
            app.apply_port_input();
        }
    });
    if let Some(e) = app.port_error {
        ui.colored_label(WARN, l.t(e));
    }
    stun_switch(app, ui);
    standby_switch(app, ui);
    ui.label(l.t(tx::NO_UPNP));
    ui.add_space(8.0);

    ui.label(RichText::new(l.t(tx::SECTION_WINDOW)).strong());
    language_picker(app, ui);
    let tray_view = caps::tray_view(CURRENT, app.tray_active());
    let tray = tray_view.enabled;
    // T015-B: sunulmayan özellik (macOS) her zaman işaretsiz görünür; kayıtlı ayar korunur
    // (kutu kapalı olduğundan değişmez, ayar yeniden yazılmaz).
    let mut close_to_tray =
        caps::shown_checked(CURRENT.tray, app.settings.settings.ui.close_to_tray);
    if ui
        .add_enabled(
            tray,
            egui::Checkbox::new(&mut close_to_tray, l.t(tx::CLOSE_TO_TRAY_LABEL)),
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
            egui::Checkbox::new(&mut start_hidden, l.t(tx::START_HIDDEN_LABEL)),
        )
        .changed()
        && tray
    {
        app.set_start_hidden(start_hidden);
    }
    if tray && ui.button(l.t(tx::HIDE_NOW)).clicked() {
        let ctx = ui.ctx().clone();
        app.hide_to_tray(&ctx);
    }
    if let Some(n) = tray_view.note {
        ui.label(l.t(n));
    }
    // T012-E: varsayılan kapalı; yalnız kullanıcı işaretleyince yazılır, kaldırınca silinir.
    // T012E-D6: after a failed change the box shows the state read back and stays usable.
    // T015-B: macOS deneme sürümünde kapalı ve "Mac deneme sürümünde yok" (`vm::caps`).
    let view = caps::autostart_view(CURRENT, app.autostart);
    let mut autostart = view.checked;
    if ui
        .add_enabled(
            view.enabled,
            egui::Checkbox::new(&mut autostart, l.t(caps::autostart_label(CURRENT))),
        )
        .changed()
        && view.enabled
    {
        app.set_autostart(autostart);
    }
    if let Some(h) = caps::autostart_hint(CURRENT) {
        ui.label(l.t(h));
    }
    for n in [view.note, view.change_note].into_iter().flatten() {
        ui.colored_label(WARN, l.t(n));
    }
}

/// T019: "Dil / Language" (Otomatik / Türkçe / English). Applies at once, also during a call
/// (texts are looked up at draw time); the choice is saved like the other settings.
fn language_picker(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let current = app.settings.settings.ui.language;
    ui.horizontal_wrapped(|ui| {
        ui.label(l.t(tx::LANGUAGE_LABEL));
        for (choice, label) in tx::language_choices(l) {
            if ui.radio(current == choice, label).clicked() && current != choice {
                app.set_language(choice);
            }
        }
    });
}

fn devices(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    for (dir, title, salt) in [
        (Direction::Capture, tx::MIC_LABEL, "sv-dev-in"),
        (Direction::Render, tx::SPEAKER_LABEL, "sv-dev-out"),
    ] {
        let stored = match dir {
            Direction::Capture => app.settings.settings.audio.input_device.clone(),
            Direction::Render => app.settings.settings.audio.output_device.clone(),
        };
        let menu = vm::devices::menu(app.devices.as_deref(), dir, stored.as_ref(), l);
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.label(l.t(title));
            let selected = menu
                .choices
                .get(menu.selected)
                .map_or(l.t(vm::devices::FOLLOW_DEFAULT), |c| c.label.as_str());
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
            ui.colored_label(WARN, l.t(vm::devices::MISSING_WARNING));
        }
        if app
            .devices
            .as_ref()
            .is_some_and(|l| !l.iter().any(|d| d.direction == dir))
        {
            ui.label(l.t(vm::devices::none_found(dir)));
        }
        if let Some(id) = pick {
            app.set_device(dir, id);
        }
    }
    ui.horizontal(|ui| {
        let label = if app.devices.is_some() {
            tx::REFRESH_DEVICES
        } else {
            tx::LIST_DEVICES
        };
        if ui
            .add_enabled(app.device_rx.is_none(), egui::Button::new(l.t(label)))
            .clicked()
        {
            app.list_devices();
        }
        if app.device_rx.is_some() {
            ui.label(l.t(tx::LISTING));
        }
    });
    if app.device_error {
        ui.colored_label(WARN, l.t(tx::DEVICES_FAILED));
    }
}

fn keys(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    // T015-B: macOS deneme sürümünde kapalı ve "Mac deneme sürümünde yok"; Windows'ta önceki
    // davranış (platform thread'i başlamadıysa uyarı).
    let view = caps::hotkeys_view(CURRENT, app.platform.is_some());
    // T015-B: sunulmayan özellik (macOS) işaretsiz görünür; kayıtlı ayar korunur.
    let mut ptt = caps::shown_checked(CURRENT.hotkeys, app.settings.settings.voice.ptt.enabled);
    if ui
        .add_enabled(
            view.enabled,
            egui::Checkbox::new(&mut ptt, l.t(tx::PTT_LABEL)),
        )
        .changed()
        && view.enabled
    {
        app.set_ptt_enabled(ptt);
    }
    if let Some(n) = view.note {
        ui.colored_label(WARN, l.t(n));
    }
    let waiting = app.key_assign.waiting();
    egui::Grid::new("sv-keys").num_columns(3).show(ui, |ui| {
        for slot in [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen] {
            ui.label(l.t(slot.label()));
            let current = vm::hotkey::key_of(&app.settings.settings.voice, slot).map_or_else(
                || String::from(l.t(tx::KEY_UNASSIGNED)),
                |k| vm::hotkey::hotkey_label(k, l),
            );
            if waiting == Some(slot) {
                ui.label(RichText::new(l.t(tx::PRESS_A_KEY)).strong());
            } else {
                ui.label(current);
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        view.enabled && waiting.is_none(),
                        egui::Button::new(l.t(tx::ASSIGN_KEY)),
                    )
                    .clicked()
                {
                    app.start_key_assign(slot);
                }
                if waiting == Some(slot) && ui.button(l.t(tx::CANCEL)).clicked() {
                    app.key_assign.cancel();
                }
                if view.enabled
                    && waiting.is_none()
                    && vm::hotkey::key_of(&app.settings.settings.voice, slot).is_some()
                    && ui.button(l.t(tx::REMOVE_KEY)).clicked()
                {
                    app.clear_key(slot);
                }
            });
            ui.end_row();
        }
    });
    if let Some(n) = app.key_note {
        ui.colored_label(WARN, l.t(n));
    }
}

// --- Güven ---------------------------------------------------------------

fn trust_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    let acts = vm::connection::actions(st.state, st.paired, app.handle.is_some());
    let (mine, peer) = app.fingerprints();
    let view =
        vm::confirm::trust_view(mine.as_deref(), app.identity_renewed, acts.trust_changes, l);
    ui.label(RichText::new(l.t(tx::FINGERPRINTS_TITLE)).strong());
    ui.label(l.t(tx::FINGERPRINT_HINT));
    egui::Grid::new("sv-fp").num_columns(2).show(ui, |ui| {
        ui.label(l.t(tx::THIS_COMPUTER));
        ui.monospace(view.mine.as_str());
        ui.end_row();
        ui.label(l.t(tx::PAIRED_SIBLING));
        ui.monospace(peer.as_deref().unwrap_or(if st.paired {
            vm::format::DASH
        } else {
            l.t(tx::NOT_PAIRED_YET)
        }));
        ui.end_row();
    });
    if app.handle.is_none() {
        ui.label(l.t(tx::FINGERPRINTS_LATER));
    }
    ui.add_space(8.0);
    if let Some(n) = view.note {
        ui.colored_label(WARN, l.t(n));
    } else if !acts.trust_changes && app.handle.is_some() {
        ui.label(l.t(tx::TRUST_ONLY_OUTSIDE_CALL));
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                view.actions_enabled && st.paired,
                egui::Button::new(l.t(Destructive::ForgetPeer.title())),
            )
            .clicked()
        {
            app.request_destructive(Destructive::ForgetPeer);
        }
        if ui
            .add_enabled(
                view.actions_enabled,
                egui::Button::new(l.t(Destructive::RenewIdentity.title())),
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
    ui.label(app.lang.t(tx::STATS_HINT));
    rows_grid(ui, "sv-stats", &vm::format::stats_rows(&input, app.lang));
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
    let l = app.lang;
    rows_grid(ui, "sv-diag", &vm::diag::rows(&input, l));
    // T016-A: yalnız bilgi (uyarı değil); sayı/adres göstermez.
    if app.status.stun_port_changed {
        ui.label(l.t(tx::DIAG_PORT_MAPPED_DIFFERS));
    }
    ui.add_space(8.0);
    ui.label(RichText::new(l.t(tx::HELP_TITLE)).strong());
    for t in caps::help_texts(CURRENT) {
        ui.label(l.t(*t));
        ui.add_space(4.0);
    }
}
