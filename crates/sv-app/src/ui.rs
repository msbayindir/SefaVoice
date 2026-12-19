//! Ekranlar (yalnız çizim). Sahibi: T006/T012; T017 sadeleştirme.
//!
//! Bütün kararlar [`crate::vm`] görünüm-modellerindedir (Linux'ta test edilir); burada yalnız
//! onların çıktısı çizilir ve tıklamalar [`SefaApp`] yöntemlerine iletilir. Yalnız `ui` içinde
//! çağrılır; pencere gizliyken çizim yapılmaz. Davet/yanıt kodu, SAS kelimeleri, anahtar,
//! cihaz adı, tuş ve IP burada loglanmaz (bu dosyada log çağrısı yoktur).
//!
//! T017: iki sekme (Görüşme, Ayarlar). Görüşme sayfası duruma göre tek iş gösterir
//! ([`vm::wizard::screen`]); güven, istatistik ve tanılama Ayarlar → Gelişmiş altındadır.

use std::time::Instant;

use eframe::egui::{self, Color32, RichText};
use sv_core::audio::Direction;
use sv_core::engine::{SessionCommand, SessionState};
use sv_engine::controller::MediaIndicator;

use crate::app::{Page, SefaApp};
use crate::vm;
use crate::vm::caps::{self, CURRENT, Feature, PermissionInput};
use crate::vm::confirm::Destructive;
use crate::vm::connection::ConnActions;
use crate::vm::hotkey::{AssignInput, KeySlot};
use crate::vm::i18n::{self as tx, Lang, fill};
use crate::vm::look;
use crate::vm::meter::MeterLine;
use crate::vm::wizard::{Pairing, Place, Role, Screen, StepView};

const fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Green: connected / go.
const GREEN: Color32 = rgb(look::GREEN);
/// Yellow: a warning.
const YELLOW: Color32 = rgb(look::YELLOW);
/// Red: end / error.
const RED: Color32 = rgb(look::RED);

const PAGES: [(Page, tx::Text); 2] = [
    (Page::Call, tx::PAGE_CALL),
    (Page::Settings, tx::PAGE_SETTINGS),
];

/// T017: larger text and spacing (egui style only; applied once at start).
pub fn apply_style(s: &mut egui::Style) {
    use egui::{FontId, TextStyle};
    for (style, font) in [
        (TextStyle::Body, FontId::proportional(look::BODY)),
        (TextStyle::Button, FontId::proportional(look::BUTTON)),
        (TextStyle::Heading, FontId::proportional(look::HEADING)),
        (TextStyle::Small, FontId::proportional(look::SMALL)),
        (TextStyle::Monospace, FontId::monospace(look::MONO)),
    ] {
        s.text_styles.insert(style, font);
    }
    s.spacing.item_spacing = egui::vec2(look::ITEM_SPACING[0], look::ITEM_SPACING[1]);
    s.spacing.button_padding = egui::vec2(look::BUTTON_PADDING[0], look::BUTTON_PADDING[1]);
}

pub fn draw(app: &mut SefaApp, ui: &mut egui::Ui) {
    // Tuş atama beklenirken pencere içi tuş/fare olayları atamaya gider.
    if app.key_assign.waiting().is_some() {
        capture_key(app, ui);
    }
    app.live_section_open = false;
    // T020: `CentralPanel` (same frame: `Frame::central_panel`) grows to the whole window, so
    // the space below short pages gets the panel colour, not eframe's dark clear colour.
    egui::CentralPanel::default().show(ui, |ui| {
        let l = app.lang;
        let page_before = app.page;
        ui.horizontal(|ui| {
            ui.heading("SefaVoice");
            ui.add_space(16.0);
            if !app.show_firewall_note && app.confirm.pending().is_none() {
                for (p, label) in PAGES {
                    ui.selectable_value(
                        &mut app.page,
                        p,
                        RichText::new(l.t(label)).size(look::TITLE),
                    );
                }
            }
        });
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
        // T012E-D4: leaving Settings stops the microphone test right away.
        if app.page != page_before {
            app.enforce_mic_test();
        }
        ui.separator();
        banners(app, ui);
        egui::ScrollArea::vertical().show(ui, |ui| match app.page {
            Page::Call => main_screen(app, ui),
            Page::Settings => settings_page(app, ui),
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

// --- Small drawing helpers ------------------------------------------------

/// A big button; `fill`: the one primary colour of the screen (`None`: normal).
fn big_button(ui: &mut egui::Ui, text: &str, fill: Option<Color32>) -> egui::Response {
    let size = egui::vec2(look::BIG_BUTTON[0], look::BIG_BUTTON[1]);
    let b = match fill {
        Some(c) => egui::Button::new(RichText::new(text).color(Color32::WHITE).strong())
            .fill(c)
            .min_size(size),
        None => egui::Button::new(RichText::new(text).strong()).min_size(size),
    };
    ui.add(b)
}

/// A screen title (one per screen).
fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(look::TITLE).strong());
}

fn warn(ui: &mut egui::Ui, text: &str) {
    ui.colored_label(YELLOW, text);
}

fn error(ui: &mut egui::Ui, text: &str) {
    ui.colored_label(RED, text);
}

/// Wizard progress: 1/3 · 2/3 · 3/3, the current step strong.
fn progress(ui: &mut egui::Ui, current: u8) {
    ui.horizontal(|ui| {
        for n in 1..=vm::wizard::STEPS {
            if n > 1 {
                ui.weak("·");
            }
            let t = format!("{n}/{}", vm::wizard::STEPS);
            if n == current {
                ui.label(RichText::new(t).size(look::TITLE).strong().color(GREEN));
            } else {
                ui.weak(t);
            }
        }
    });
}

/// A filled dot (connection quality).
fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 7.0, color);
}

fn firewall_note(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    title(ui, l.t(tx::BEFORE_YOU_START));
    ui.label(l.t(caps::pick(
        CURRENT,
        tx::FIREWALL_NOTE,
        tx::MAC_FIRST_USE_NOTE,
    )));
    ui.horizontal(|ui| {
        if big_button(ui, l.t(tx::UNDERSTOOD_CONTINUE), Some(GREEN)).clicked() {
            app.firewall_note_accepted();
        }
        if ui.button(l.t(tx::CANCEL)).clicked() {
            app.firewall_note_declined();
        }
    });
}

fn confirm_dialog(app: &mut SefaApp, ui: &mut egui::Ui, a: Destructive) {
    let l = app.lang;
    title(ui, l.t(a.title()));
    ui.label(l.t(a.body()));
    ui.horizontal(|ui| {
        if big_button(ui, l.t(a.confirm_label()), Some(RED)).clicked() {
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
/// Hatalar kırmızı, uyarılar sarı.
fn banners(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if let Some(e) = app.start_error {
        error(ui, e.get(l, CURRENT));
    }
    if let Some(w) = vm::settings::load_warning(app.load_note) {
        warn(ui, l.t(w));
    }
    if let Some(w) = vm::settings::save_blocked(app.read_only || !app.saver.enabled()) {
        warn(ui, l.t(w));
    }
    let input = vm::warnings::WarnInput {
        bluetooth_capture: app.bluetooth_capture,
        hotkey: app.hotkey_status,
        any_hotkey: any_hotkey(app),
        ptt_mode: app.ptt_mode(),
        audio_lost: app.audio_lost,
        save_failed: app.saver.failed(),
        ptt_configured: crate::platform::effective_ptt(&app.settings).enabled,
        // T018: on the Mac, push-to-talk works only while the event tap runs.
        hotkeys_running: app
            .platform
            .as_ref()
            .is_some_and(|p| p.ptt_possible_for(&app.settings.settings.voice)),
        ns_fallback: app.ns_fallback,
        ptt_needs_permission: needs_permission(app),
        ptt_key_unusable: vm::hotkey::ptt_key_unusable(
            CURRENT,
            app.settings.settings.voice.ptt_key,
        ),
        own_code: app.status.own_code_warning,
        port_fallback: app.port_fallback,
    };
    for w in vm::warnings::active(&input) {
        warn(ui, l.t(w));
    }
    if let Some((m, is_err)) = app.message {
        let m = m.get(l, CURRENT);
        if is_err {
            error(ui, m);
        } else {
            ui.colored_label(GREEN, m);
        }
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

/// Push-to-talk held/released (only in push-to-talk mode).
fn ptt_line(app: &SefaApp, ui: &mut egui::Ui) {
    if app.ptt_mode()
        && let Some(h) = app.handle.as_ref()
    {
        ui.label(app.lang.t(if h.ptt_applied() {
            tx::PTT_HELD
        } else {
            tx::PTT_RELEASED
        }));
    }
}

// --- Görüşme: tek iş --------------------------------------------------------

fn main_screen(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    let acts = vm::connection::actions(st.state, st.paired, app.handle.is_some());
    if let Some(g) = acts.guide {
        warn(ui, l.t(g));
        ui.add_space(4.0);
    }
    match app.screen() {
        Screen::Choose { repair } => choose(app, ui, repair, acts),
        Screen::Place(_) => place(app, ui),
        Screen::Consent(_) => consent(app, ui),
        Screen::Step(_, v) => {
            progress(ui, v.number());
            step(app, ui, v, acts);
        }
        Screen::Words => {
            words(app, ui);
            cancel_row(app, ui, acts);
        }
        Screen::Idle => idle(app, ui, acts),
        Screen::Connecting => {
            title(ui, l.t(tx::STATE_CONNECTING));
            ui.label(l.t(tx::CONNECTING_HINT));
            cancel_row(app, ui, acts);
        }
        Screen::Outgoing => {
            title(ui, l.t(tx::STATE_RINGING_OUT));
            ui.label(l.t(tx::CALLER_RINGING));
            cancel_row(app, ui, acts);
        }
        Screen::Incoming => incoming_call(app, ui, acts),
        Screen::InCall => in_call(app, ui, acts),
    }
}

/// "Vazgeç" / "Odayı kapat" / "Kapat (eşleşmeden çık)" for the state.
fn cancel_row(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let l = app.lang;
    ui.add_space(8.0);
    if acts.cancel_invite && ui.button(l.t(tx::CLOSE_ROOM)).clicked() {
        app.send(SessionCommand::CancelInvite);
    }
    if acts.hang_up {
        let label = if app.status.state == SessionState::ConnectedProvisional {
            tx::HANGUP_PROVISIONAL
        } else {
            tx::CANCEL
        };
        if ui.button(l.t(label)).clicked() {
            app.send(SessionCommand::HangUp);
        }
    }
}

/// Not paired (or pairing again): "Kardeşinle eşleş" + two big choices.
fn choose(app: &mut SefaApp, ui: &mut egui::Ui, repair: bool, acts: ConnActions) {
    let l = app.lang;
    title(ui, l.t(tx::PAIR_TITLE));
    ui.label(l.t(tx::PAIR_HINT));
    if repair {
        warn(ui, l.t(tx::REPAIR_WARNING));
    }
    if !acts.create_or_join {
        return;
    }
    ui.add_space(8.0);
    if big_button(ui, l.t(tx::PAIR_I_INVITE), Some(GREEN)).clicked() {
        app.wizard.choose(Role::Invite);
    }
    if big_button(ui, l.t(tx::PAIR_I_WAS_INVITED), None).clicked() {
        app.wizard.choose(Role::Join);
    }
    ui.add_space(8.0);
    if repair {
        if ui.link(l.t(tx::CANCEL)).clicked() {
            app.wizard.close();
        }
    } else if app.handle.is_none() && acts.call_paired && ui.link(l.t(tx::PAIR_ALREADY)).clicked() {
        app.call_paired();
    }
}

/// The one question: same home or apart.
fn place(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    title(ui, l.t(tx::PLACE_QUESTION));
    ui.add_space(8.0);
    let consent = app.stun_enabled;
    if big_button(ui, l.t(tx::PLACE_SAME), None).clicked() {
        app.wizard.place(Place::SameHome, consent);
    }
    if big_button(ui, l.t(tx::PLACE_APART), None).clicked() {
        app.wizard.place(Place::Apart, consent);
    }
    ui.add_space(8.0);
    if ui.link(l.t(tx::BACK)).clicked() {
        app.wizard.back();
    }
}

/// "Apart" without consent: the outside-address question (default off; only "yes" turns it
/// on, the same action as the Settings checkbox).
fn consent(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    title(ui, l.t(tx::CONSENT_TITLE));
    let server = vm::settings::consent_server(&app.settings.settings.network, &app.stun_server);
    let body = caps::pick(CURRENT, tx::CONSENT_BODY, tx::CONSENT_BODY_MAC);
    ui.label(fill(l.t(body), &[("server", server.as_str())]));
    ui.add_space(8.0);
    if big_button(ui, l.t(tx::CONSENT_YES), Some(GREEN)).clicked() {
        app.wizard_consent(true);
    }
    if big_button(ui, l.t(tx::CONSENT_NO), None).clicked() {
        app.wizard_consent(false);
    }
    ui.add_space(8.0);
    if ui.link(l.t(tx::BACK)).clicked() {
        app.wizard.back();
    }
}

/// A password-style code box.
fn code_box(ui: &mut egui::Ui, text: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(text)
            .password(true)
            .hint_text(hint)
            .desired_width(look::BIG_BUTTON[0]),
    );
}

/// "Copied" note of this build.
const fn copied() -> tx::Text {
    caps::pick(CURRENT, tx::COPIED_WINDOWS, tx::COPIED_MAC)
}

/// A numbered wizard step.
fn step(app: &mut SefaApp, ui: &mut egui::Ui, v: StepView, acts: ConnActions) {
    let l = app.lang;
    let (head, hint) = match v {
        StepView::InviteCreate | StepView::InvitePreparing | StepView::InviteCopy => {
            (Some(tx::STEP_INVITE_1), Some(tx::STEP_INVITE_1_HINT))
        }
        StepView::InviteWaitReply | StepView::InviteConnecting => {
            (Some(tx::STEP_INVITE_2), Some(tx::STEP_INVITE_2_HINT))
        }
        StepView::JoinPaste => (Some(tx::STEP_JOIN_1), Some(tx::STEP_JOIN_1_HINT)),
        StepView::JoinWait => (Some(tx::STEP_JOIN_2), Some(tx::STEP_JOIN_2_WAIT)),
        StepView::JoinSendReply => (Some(tx::STEP_JOIN_2), Some(tx::RESPONSE_OUT_HINT)),
        StepView::Words => (None, None),
    };
    if let Some(h) = head {
        title(ui, l.t(h));
    }
    if let Some(h) = hint {
        ui.label(l.t(h));
    }
    ui.add_space(4.0);
    match v {
        StepView::InviteCreate => {
            if big_button(ui, l.t(tx::CREATE_ROOM), Some(GREEN)).clicked() {
                app.create_room();
            }
        }
        StepView::InvitePreparing => {
            ui.label(l.t(tx::INVITE_PREPARING));
        }
        StepView::InviteCopy => {
            ui.label(l.t(tx::INVITE_READY));
            if big_button(ui, l.t(tx::COPY_INVITE), Some(GREEN)).clicked() {
                app.copy_invite();
            }
            warn(ui, l.t(tx::INVITE_HAS_ADDRESS));
        }
        StepView::InviteWaitReply => {
            ui.horizontal(|ui| {
                ui.label(l.t(copied()));
                if ui.button(l.t(tx::COPY_INVITE)).clicked() {
                    app.copy_invite();
                }
            });
            warn(ui, l.t(tx::INVITE_HAS_ADDRESS));
            ui.add_space(4.0);
            ui.label(l.t(tx::RESPONSE_PROMPT));
            ui.horizontal(|ui| {
                code_box(ui, &mut app.response_input, "SVR1…");
                if ui.button(l.t(tx::ENTER_RESPONSE)).clicked() {
                    app.response_from_box_or_clipboard();
                }
            });
        }
        StepView::InviteConnecting | StepView::JoinWait => {
            ui.label(l.t(tx::CONNECTING_HINT));
        }
        StepView::JoinPaste => {
            code_box(ui, &mut app.invite_input, "SV1…");
            if big_button(ui, l.t(tx::JOIN), Some(GREEN)).clicked() {
                app.join_from_box_or_clipboard();
            }
        }
        StepView::JoinSendReply => {
            ui.horizontal(|ui| {
                if big_button(ui, l.t(tx::COPY_RESPONSE), Some(GREEN)).clicked() {
                    app.copy_response();
                }
                if app.response_copied {
                    ui.label(l.t(copied()));
                }
            });
            warn(ui, l.t(tx::RESPONSE_HAS_ADDRESS));
        }
        StepView::Words => words(app, ui),
    }
    // Before anything was started the wizard can go back; afterwards the state's own cancel.
    if matches!(v, StepView::InviteCreate | StepView::JoinPaste) {
        ui.add_space(8.0);
        if ui.link(l.t(tx::BACK)).clicked() {
            app.wizard.back();
        }
    } else {
        cancel_row(app, ui, acts);
    }
}

/// Step 3/3 (and the words outside the wizard): compare by voice, confirm, media controls.
fn words(app: &mut SefaApp, ui: &mut egui::Ui) {
    sas(app, ui);
    ui.separator();
    ptt_line(app, ui);
    media(app, ui);
    // LOW-8: the other side's microphone, as before T017.
    let st = app.status;
    peer_media(ui, app.lang, st.peer_muted, st.peer_deafened);
    ui.label(app.lang.t(tx::SAS_TIMEOUT_HINT));
}

/// Paired (or perhaps paired), idle: big "Ara", short status, the standby row, help.
fn idle(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let l = app.lang;
    let pairing = app.pairing();
    ui.add_space(8.0);
    if acts.call_paired && big_button(ui, l.t(tx::CALL), Some(GREEN)).clicked() {
        app.call_paired();
    }
    ui.label(l.t(if pairing == Pairing::Yes {
        tx::IDLE_PAIRED
    } else {
        tx::IDLE_UNKNOWN
    }));
    if app.status.standby {
        ui.label(l.t(tx::STANDBY_ON));
    } else if !app.settings.settings.network.standby {
        ui.label(l.t(tx::IDLE_BOTH_PRESS));
    }
    ui.add_space(8.0);
    standby_switch(app, ui, "sv-standby-main");
    ui.add_space(4.0);
    egui::CollapsingHeader::new(l.t(tx::HELP_NOT_REACHING))
        .id_salt("sv-not-reaching")
        .default_open(false)
        .show(ui, |ui| address_code(app, ui));
    ui.add_space(8.0);
    let forget = vm::confirm::trust_view(None, app.identity_renewed, acts.trust_changes, l)
        .actions_enabled
        && app.status.paired;
    ui.horizontal(|ui| {
        let again = if pairing == Pairing::Yes {
            tx::REPAIR_LINK
        } else {
            tx::PAIR_TITLE
        };
        if ui.link(l.t(again)).clicked() {
            app.wizard.open();
        }
        if forget && ui.link(l.t(tx::FORGET_LINK)).clicked() {
            app.request_destructive(Destructive::ForgetPeer);
        }
    });
}

/// T016-B: gelen arama — kabul etmeden ses başlamaz (otomatik kabul yok).
///
/// İnceleme DÜŞÜK-5a: düğmelerin kimlikleri sabittir (başka bir denetimden odak taşınmaz) ve
/// "Kabul et" yalnız **fare/dokunma** tıklamasıyla çalışır (klavyeyle Enter/Boşluk kabul
/// etmez; `clicked_by`), görünüm ekranda `ACCEPT_ARM_DELAY` kadar kaldıktan sonra. "Reddet"
/// her yolla hemen çalışır (güvenli yön).
fn incoming_call(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let l = app.lang;
    let now = std::time::Instant::now();
    let shown_at = *app.ring_shown_at.get_or_insert(now);
    let armed = vm::connection::accept_armed(Some(shown_at), now);
    if !armed {
        // Silahlanınca düğme yeniden çizilsin.
        ui.ctx()
            .request_repaint_after(vm::connection::ACCEPT_ARM_DELAY);
    }
    title(ui, l.t(tx::STATE_RINGING_IN));
    ui.label(l.t(tx::INCOMING_CALL));
    if !acts.answer {
        return;
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let size = egui::vec2(look::BIG_BUTTON[0] / 1.5, look::BIG_BUTTON[1]);
        let accept = ui
            .push_id("sv_ring_accept", |ui| {
                ui.add_enabled(
                    armed,
                    egui::Button::new(
                        RichText::new(l.t(tx::ACCEPT_LABEL))
                            .color(Color32::WHITE)
                            .strong(),
                    )
                    .fill(GREEN)
                    .min_size(size),
                )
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
                ui.add(
                    egui::Button::new(
                        RichText::new(l.t(tx::REJECT_LABEL))
                            .color(Color32::WHITE)
                            .strong(),
                    )
                    .fill(RED)
                    .min_size(size),
                )
            })
            .inner;
        if reject.clicked() {
            app.send(SessionCommand::RejectCall);
        }
    });
}

/// In a call: big status with the duration, quality word + dot, media buttons, level bars,
/// the other side's microphone, "Bitir".
fn in_call(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let st = app.status;
    let l = app.lang;
    if st.state == SessionState::Reconnecting {
        title(ui, l.t(tx::STATE_RECONNECTING));
        warn(ui, l.t(tx::RECONNECTING));
        if acts.reconnect_now && ui.button(l.t(tx::RETRY_NOW)).clicked() {
            app.send(SessionCommand::ReconnectNow);
        }
    } else {
        let secs = app
            .connected_since
            .map_or(0, |t| Instant::now().saturating_duration_since(t).as_secs());
        let time = vm::wizard::duration_text(secs);
        ui.label(
            RichText::new(fill(l.t(tx::IN_CALL_STATUS), &[("time", time.as_str())]))
                .size(look::HEADING)
                .strong()
                .color(GREEN),
        );
    }
    let q = app.quality();
    ui.horizontal(|ui| {
        let color = match q {
            Some(vm::quality::Quality::Good) => GREEN,
            Some(vm::quality::Quality::Fair) => YELLOW,
            Some(vm::quality::Quality::Poor) => RED,
            None => Color32::GRAY,
        };
        let word = q.map_or(tx::QUALITY_MEASURING, vm::quality::Quality::text);
        dot(ui, color);
        ui.label(fill(l.t(tx::QUALITY_LINE), &[("quality", l.t(word))]));
    });
    ptt_line(app, ui);
    media(app, ui);
    peer_media(ui, l, st.peer_muted, st.peer_deafened);
    ui.add_space(8.0);
    if acts.hang_up && big_button(ui, l.t(tx::HANGUP), Some(RED)).clicked() {
        app.send(SessionCommand::HangUp);
    }
}

/// "Hazır bekle" as one row; its explanation collapsed (T016-B; default off; saved).
fn standby_switch(app: &mut SefaApp, ui: &mut egui::Ui, id: &str) {
    let l = app.lang;
    let mut on = app.settings.settings.network.standby;
    if ui.checkbox(&mut on, l.t(tx::STANDBY_LABEL)).changed() {
        app.set_standby(on);
    }
    egui::CollapsingHeader::new(l.t(tx::STANDBY_WHAT))
        .id_salt(id)
        .default_open(false)
        .show(ui, |ui| {
            // T016-C (T016B-D7): macOS'ta ağ değişimi/uyanma bildirimi yok.
            ui.label(l.t(caps::pick(
                CURRENT,
                tx::STANDBY_EXPLAIN,
                tx::STANDBY_EXPLAIN_MAC,
            )));
        });
}

/// T016-C: adres kodu (eşleşmiş aramanın yedeği). Kendi kodumuzu oluşturup kopyalama ve karşı
/// tarafın kodunu tek düğmeyle yapıştırma; kodun kendisi gösterilmez (yalnız kopyalanır).
fn address_code(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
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
        warn(ui, l.t(tx::ADDRESS_CODE_HAS_ADDRESS));
    }
    ui.horizontal(|ui| {
        code_box(ui, &mut app.address_code_input, "SVA1…");
        if ui.button(l.t(tx::USE_ADDRESS_CODE)).clicked() {
            app.address_code_from_box_or_clipboard();
        }
    });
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
    title(ui, l.t(tx::SAS_TITLE));
    ui.label(l.t(tx::SAS_COMPARE));
    ui.horizontal_wrapped(|ui| {
        for w in &s.words {
            ui.label(RichText::new(w).size(look::SAS_WORD).strong());
        }
    });
    if s.replaces_pinned {
        warn(ui, l.t(tx::SAS_REPLACES));
    }
    if s.peer_confirmed {
        ui.label(l.t(tx::SAS_PEER_CONFIRMED));
    }
    if let Some(t) = s.status {
        ui.label(l.t(t));
    }
    let mut decision = None;
    // LOW-3: a security decision — both answers look the same (no primary highlight).
    ui.horizontal(|ui| {
        let size = egui::vec2(look::BIG_BUTTON[0], look::BIG_BUTTON[1]);
        if ui
            .add_enabled(
                s.can_decide,
                egui::Button::new(l.t(tx::SAS_SAME)).min_size(size),
            )
            .clicked()
        {
            decision = Some(true);
        }
        if ui
            .add_enabled(
                s.can_decide,
                egui::Button::new(l.t(tx::SAS_DIFFERENT)).min_size(size),
            )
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
        (MediaIndicator::Applied, true) => RichText::new(l.t(tx::MIC_STATE_OFF)).color(YELLOW),
        (MediaIndicator::Applied, false) => RichText::new(l.t(tx::MIC_STATE_ON)),
        (MediaIndicator::Applying, _) => RichText::new(l.t(tx::MIC_STATE_APPLYING)),
        (MediaIndicator::Unconfirmed, _) => RichText::new(l.t(tx::MUTE_UNCONFIRMED)).color(RED),
    };
    ui.label(mic);
    if st.user_deafened && ind == MediaIndicator::Applied {
        warn(ui, l.t(tx::DEAFENED_STATE));
    }
    ui.horizontal_wrapped(|ui| {
        let mute = if st.user_muted { tx::UNMUTE } else { tx::MUTE };
        if big_button(ui, l.t(mute), None).clicked() {
            app.toggle_mute(1);
        }
        let deaf = if st.user_deafened {
            tx::UNDEAFEN
        } else {
            tx::DEAFEN
        };
        if big_button(ui, l.t(deaf), None).clicked() {
            app.toggle_deafen(1);
        }
    });
    if !st.pipeline_running && st.media_on {
        error(ui, l.t(tx::AUDIO_DEVICE_NOT_RUNNING));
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
            let (rect, _) = ui.allocate_exact_size(egui::vec2(200.0, 14.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 3.0, Color32::from_gray(60));
            let mut bar = rect;
            bar.set_width(rect.width() * v.fill);
            let color = if v.speaking {
                GREEN
            } else {
                Color32::from_gray(150)
            };
            p.rect_filled(bar, 3.0, color);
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
            warn(ui, l.t(tx::NO_LOOPBACK));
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

// --- Ayarlar ----------------------------------------------------------------

/// A settings group title.
fn group(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).size(look::TITLE).strong());
}

fn settings_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if app.restart_pending()
        && let Some(n) = vm::settings::restart_note(app.handle.is_some())
    {
        warn(ui, l.t(n));
    }

    group(ui, l.t(tx::SECTION_SOUND));
    ui.label(RichText::new(l.t(tx::SECTION_DEVICES)).strong());
    devices(app, ui);
    ui.add_space(4.0);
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
        ui.weak(l.t(t));
    }
    ui.add_space(4.0);
    mic_test(app, ui);

    group(ui, l.t(tx::SECTION_KEYS));
    keys(app, ui);

    group(ui, l.t(tx::SECTION_WINDOW));
    language_picker(app, ui);
    general(app, ui);

    group(ui, l.t(tx::SECTION_NETWORK));
    stun_switch(app, ui);
    standby_switch(app, ui, "sv-standby-settings");

    ui.add_space(8.0);
    egui::CollapsingHeader::new(RichText::new(l.t(tx::SECTION_ADVANCED)).size(look::TITLE))
        .id_salt("sv-advanced")
        .default_open(false)
        .show(ui, |ui| advanced(app, ui));
}

/// Tray and start-with-the-system (one line each where the build does not offer them).
fn general(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if let Some(n) = caps::unavailable_note(CURRENT, Feature::Tray) {
        ui.weak(l.t(n));
    } else {
        let tray_view = caps::tray_view(CURRENT, app.tray_active());
        let tray = tray_view.enabled;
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
        let mut start_hidden =
            caps::shown_checked(CURRENT.tray, app.settings.settings.ui.start_hidden);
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
    }
    if let Some(n) = caps::unavailable_note(CURRENT, Feature::Autostart) {
        ui.weak(l.t(n));
        return;
    }
    // T012-E: varsayılan kapalı; yalnız kullanıcı işaretleyince yazılır, kaldırınca silinir.
    // T012E-D6: after a failed change the box shows the state read back and stays usable.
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
        ui.weak(l.t(h));
    }
    for n in [view.note, view.change_note].into_iter().flatten() {
        warn(ui, l.t(n));
    }
}

/// "Dış adresimi otomatik bul": varsayılan kapalı; seçim kaydedilir ve kutuyu kaldırınca geri
/// alınır (T016-A). The consent text is shown before the box is ticked (T017).
fn stun_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let mut on = app.stun_enabled;
    if ui.checkbox(&mut on, l.t(tx::STUN_LABEL)).changed() {
        app.set_stun_enabled(on);
    }
    // Standby's network-change query exists only on Windows (T016B-D7). The text names the
    // server the box would use (MEDIUM-1; the field itself is under Advanced).
    let consent = caps::pick(CURRENT, tx::STUN_CONSENT, tx::STUN_CONSENT_MAC);
    let server = vm::settings::consent_server(&app.settings.settings.network, &app.stun_server);
    ui.weak(fill(l.t(consent), &[("server", server.as_str())]));
}

/// Settings → Advanced: addresses, port, server, adaptation; trust, statistics, diagnostics.
fn advanced(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    ui.label(RichText::new(l.t(tx::SECTION_ADDRESSES)).strong());
    addresses(app, ui);
    let mut adaptive = app.settings.platform.adaptive_network;
    if ui
        .checkbox(&mut adaptive, l.t(tx::ADAPTIVE_LABEL))
        .changed()
    {
        app.set_adaptive(adaptive);
    }
    ui.add_space(4.0);
    egui::CollapsingHeader::new(l.t(tx::PAGE_TRUST))
        .id_salt("sv-adv-trust")
        .default_open(false)
        .show(ui, |ui| trust_page(app, ui));
    let stats = egui::CollapsingHeader::new(l.t(tx::PAGE_STATS))
        .id_salt("sv-adv-stats")
        .default_open(false)
        .show(ui, |ui| stats_page(app, ui));
    let diag = egui::CollapsingHeader::new(l.t(tx::PAGE_DIAG))
        .id_salt("sv-adv-diag")
        .default_open(false)
        .show(ui, |ui| diag_page(app, ui));
    // Live repaint only while one of them is really open on screen.
    app.live_section_open = stats.body_returned.is_some() || diag.body_returned.is_some();
}

/// Addresses and port (technical; only under Advanced).
fn addresses(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    // Karşı tarafın adresi (isteğe bağlı; "Ara"ya basınca kullanılır).
    ui.add(
        egui::TextEdit::singleline(&mut app.peer_addr_input)
            .hint_text(l.t(tx::PEER_ADDR_HINT))
            .desired_width(360.0),
    );
    // Kayıtlı adresin kendisi gösterilmez; yalnız varlığı.
    ui.weak(l.t(if app.status.has_stored_peer_address {
        tx::STORED_ADDRESS_YES
    } else {
        tx::STORED_ADDRESS_NO
    }));
    if app.handle.is_some() {
        let ip = app
            .lan_ip
            .map_or_else(|| String::from("?"), |ip| ip.to_string());
        let port = app.status.local_port.to_string();
        ui.label(fill(
            l.t(tx::THIS_ADDRESS),
            &[("ip", ip.as_str()), ("port", port.as_str())],
        ));
    }
    // İsteğe bağlı alan (davet kodu oluştururken eklenir): boşsa bugünkü davranış. Yalnız IP.
    ui.add(
        egui::TextEdit::singleline(&mut app.internet_addr_input)
            .hint_text(l.t(tx::INTERNET_ADDR_HINT))
            .desired_width(360.0),
    );
    // The detailed engine texts (format, reason) only here, under the field (LOW-2).
    match sv_engine::session::parse_internet_address(&app.internet_addr_input) {
        Ok(Some(a)) if a.looks_internal() => warn(
            ui,
            tx::engine_text(
                l,
                CURRENT,
                sv_engine::session::text::INTERNAL_ADDRESS_WARNING,
            ),
        ),
        Err(e) => warn(
            ui,
            tx::engine_text(l, CURRENT, sv_engine::session::address_input_error_text(e)),
        ),
        Ok(_) => {}
    }
    ui.horizontal(|ui| {
        ui.label(l.t(tx::STUN_SERVER_LABEL));
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.stun_server)
                .hint_text(sv_net::discovery::stun::DEFAULT_STUN_SERVER)
                .desired_width(220.0),
        );
        // Sunucu değişince onay yeni sunucuyla kaydedilir (geçersizse kayıtlı onay kalır).
        if r.lost_focus() && app.stun_enabled {
            app.set_stun_enabled(true);
        }
    });
    ui.horizontal(|ui| {
        ui.label(l.t(tx::PORT_LABEL));
        let r = ui.add(egui::TextEdit::singleline(&mut app.port_input).desired_width(80.0));
        if r.lost_focus() {
            app.apply_port_input();
        }
    });
    if let Some(e) = app.port_error {
        error(ui, l.t(e));
    }
    ui.weak(l.t(tx::NO_UPNP));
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
            warn(ui, l.t(vm::devices::MISSING_WARNING));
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
        error(ui, l.t(tx::DEVICES_FAILED));
    }
}

/// T018 (macOS): a usable key is bound but the "Input Monitoring" permission is missing (the
/// event tap does not run). Always `false` on Windows.
fn needs_permission(app: &SefaApp) -> bool {
    permission_input(app).is_some_and(|p| p.needed && !p.running && !p.granted)
}

fn permission_input(app: &SefaApp) -> Option<PermissionInput> {
    app.platform.as_ref().and_then(|p| p.permission())
}

/// T018 (macOS): the permission line of the shortcut settings, with the "Ask for permission"
/// button (the only place the system request is made). Nothing on Windows.
fn permission(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let Some(v) = caps::permission_view(CURRENT, permission_input(app)) else {
        return;
    };
    if v.ok {
        ui.label(l.t(v.status));
    } else {
        warn(ui, l.t(v.status));
    }
    if v.ask_button && ui.button(l.t(tx::PERM_ASK)).clicked() {
        app.request_permission();
    }
    ui.weak(l.t(tx::PERM_NEW_BUILD));
}

fn keys(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    // Platform köprüsü başlamadıysa uyarı; T018 macOS izni ayrı satırda (`permission`).
    let view = caps::hotkeys_view(app.platform.is_some());
    let mut ptt = app.settings.settings.voice.ptt.enabled;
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
        warn(ui, l.t(n));
    }
    let waiting = app.key_assign.waiting();
    egui::Grid::new("sv-keys").num_columns(3).show(ui, |ui| {
        for slot in [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen] {
            ui.label(l.t(slot.label()));
            let current = vm::hotkey::key_of(&app.settings.settings.voice, slot).map_or_else(
                || String::from(l.t(tx::KEY_UNASSIGNED)),
                |k| vm::hotkey::hotkey_label(k, l, CURRENT),
            );
            let stored_note = vm::hotkey::key_of(&app.settings.settings.voice, slot)
                .and_then(|k| vm::hotkey::stored_key_note(CURRENT, k));
            if waiting == Some(slot) {
                ui.label(RichText::new(l.t(tx::PRESS_A_KEY)).strong());
            } else if let Some(n) = stored_note {
                ui.vertical(|ui| {
                    ui.label(current);
                    warn(ui, l.t(n));
                });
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
        warn(ui, l.t(n));
    }
    permission(app, ui);
}

// --- Gelişmiş: güven, istatistik, tanılama ----------------------------------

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
        warn(ui, l.t(n));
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
    let l = app.lang;
    let state = l.t(vm::connection::state_text(app.status.state));
    ui.label(fill(l.t(tx::STATUS_LINE), &[("state", state)]));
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
        needs_permission: needs_permission(app),
    };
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
