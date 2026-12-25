//! Ekranlar (yalnız çizim). Sahibi: T006/T012; T017 sadeleştirme; T021 görünüm.
//!
//! Bütün kararlar [`crate::vm`] görünüm-modellerindedir (Linux'ta test edilir); burada yalnız
//! onların çıktısı çizilir ve tıklamalar [`SefaApp`] yöntemlerine iletilir. Yalnız `ui` içinde
//! çağrılır; pencere gizliyken çizim yapılmaz. Davet/yanıt kodu, SAS kelimeleri, anahtar,
//! cihaz adı, tuş ve IP burada loglanmaz (bu dosyada log çağrısı yoktur).
//!
//! T017: iki sekme (Görüşme, Ayarlar). Görüşme sayfası duruma göre tek iş gösterir
//! ([`vm::wizard::screen`]); güven, istatistik ve tanılama Ayarlar → Gelişmiş altındadır.
//!
//! T021: Apple-style look. The parts (grouped rows, capsule and circle buttons, the glass tab
//! selector and call bar) are in [`crate::ui_kit`], colours and fonts in [`crate::ui_theme`],
//! sizes in [`look`]. Flow, states, texts and actions are the same as before T021.

use std::time::Instant;

use eframe::egui::{self, Align2, Margin, Rect, pos2, vec2};
use sv_core::audio::Direction;
use sv_core::engine::{SessionCommand, SessionState};
use sv_engine::controller::MediaIndicator;

use crate::app::{Page, SefaApp};
use crate::ui_kit::{self as kit, Circle, Icon, Notice};
use crate::ui_theme::{color, strong};
use crate::vm;
use crate::vm::caps::{self, CURRENT, Feature, PermissionInput};
use crate::vm::confirm::Destructive;
use crate::vm::connection::ConnActions;
use crate::vm::hotkey::{AssignInput, KeySlot};
use crate::vm::i18n::{self as tx, Lang, fill};
use crate::vm::look;
use crate::vm::meter::MeterLine;
use crate::vm::wizard::{Pairing, Place, Role, Screen, StepView};

const PAGES: [(Page, tx::Text); 2] = [
    (Page::Call, tx::PAGE_CALL),
    (Page::Settings, tx::PAGE_SETTINGS),
];

/// Theme sizes, spacing and colours (applied to both the light and the dark style at start).
pub fn apply_style(s: &mut egui::Style) {
    crate::ui_theme::apply_style(s);
}

pub fn draw(app: &mut SefaApp, ui: &mut egui::Ui) {
    // Tuş atama beklenirken pencere içi tuş/fare olayları atamaya gider.
    if app.key_assign.waiting().is_some() {
        capture_key(app, ui);
    }
    app.live_section_open = false;
    let p = kit::pal(ui);
    // T020: `CentralPanel` grows to the whole window, so the space below short pages gets the
    // page colour, not eframe's clear colour. T021: no margin; the parts place themselves.
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(color(p.bg)))
        .show(ui, |ui| {
            let l = app.lang;
            let full = ui.max_rect();
            let overlay = app.show_firewall_note || app.confirm.pending().is_some();
            let call_screen =
                !overlay && app.page == Page::Call && matches!(app.screen(), Screen::InCall);
            kit::wash(ui, full, call_screen);
            let page_before = app.page;
            let top = Rect::from_min_size(full.min, vec2(full.width(), look::TOP_BAR_H));
            if overlay {
                // The tabs are hidden while a question waits for an answer (as before T021).
                ui.painter().text(
                    top.center(),
                    Align2::CENTER_CENTER,
                    "SefaVoice",
                    strong(look::DURATION),
                    color(p.text),
                );
            } else {
                let selected = usize::from(app.page == Page::Settings);
                let labels = PAGES.map(|(_, t)| l.t(t));
                if let Some((page, _)) =
                    kit::tab_selector(ui, full, labels, selected).and_then(|i| PAGES.get(i))
                {
                    app.page = *page;
                }
            }
            let foot =
                Rect::from_min_max(pos2(full.left(), full.bottom() - look::FOOTER_H), full.max);
            kit::footer(ui, foot, l.t(tx::FOOTER_PRIVACY));
            let body = Rect::from_min_max(pos2(full.left(), top.bottom()), foot.right_top());
            ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                // Review LOW-4: warnings stay pinned under the top bar (not scrolled away).
                let list = if overlay { Vec::new() } else { banners(app) };
                if !list.is_empty() {
                    let x = look::MARGIN_X as i8;
                    egui::Frame::new()
                        .inner_margin(Margin {
                            left: x,
                            right: x,
                            top: look::CONTENT_TOP as i8,
                            bottom: 0,
                        })
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            kit::group(ui, |g| {
                                for (kind, text) in &list {
                                    g.notice(*kind, text);
                                }
                            });
                        });
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let x = look::MARGIN_X as i8;
                        egui::Frame::new()
                            .inner_margin(Margin {
                                left: x,
                                right: x,
                                top: look::CONTENT_TOP as i8,
                                bottom: look::CONTENT_BOTTOM as i8,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                page(app, ui, page_before);
                            });
                    });
            });
        });
}

/// The scrolled body: a waiting question, or the selected page (the banners are above it).
fn page(app: &mut SefaApp, ui: &mut egui::Ui, page_before: Page) {
    if app.show_firewall_note {
        firewall_note(app, ui);
        return;
    }
    if let Some(a) = app.confirm.pending() {
        confirm_dialog(app, ui, a);
        return;
    }
    // T012E-D4: leaving Settings stops the microphone test right away.
    if app.page != page_before {
        app.enforce_mic_test();
    }
    match app.page {
        Page::Call => main_screen(app, ui),
        Page::Settings => settings_page(app, ui),
    }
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

/// Space between blocks of a screen.
fn gap(ui: &mut egui::Ui) {
    ui.add_space(look::GROUP_GAP - ui.spacing().item_spacing.y);
}

/// A static waiting mark with a secondary line next to it (review HIGH-1: no animation, so
/// no continuous repaint; the window repaints at the app's own tick, `vm::repaint`).
fn busy(ui: &mut egui::Ui, text: &str) {
    kit::waiting(ui, text);
}

fn firewall_note(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    kit::title(ui, l.t(tx::BEFORE_YOU_START));
    kit::body(
        ui,
        l.t(caps::pick(
            CURRENT,
            tx::FIREWALL_NOTE,
            tx::MAC_FIRST_USE_NOTE,
        )),
    );
    gap(ui);
    let green = color(kit::pal(ui).green_fill);
    if kit::capsule(ui, l.t(tx::UNDERSTOOD_CONTINUE), None, green, true).clicked() {
        app.firewall_note_accepted();
    }
    if kit::plain_capsule(ui, l.t(tx::CANCEL), true).clicked() {
        app.firewall_note_declined();
    }
}

fn confirm_dialog(app: &mut SefaApp, ui: &mut egui::Ui, a: Destructive) {
    let l = app.lang;
    kit::title(ui, l.t(a.title()));
    kit::body(ui, l.t(a.body()));
    gap(ui);
    let red = color(kit::pal(ui).red);
    if kit::capsule(ui, l.t(a.confirm_label()), None, red, true).clicked() {
        app.confirm_destructive(a);
    }
    if kit::plain_capsule(ui, l.t(tx::CANCEL), true).clicked() {
        app.confirm.cancel();
    }
}

fn any_hotkey(app: &SefaApp) -> bool {
    let v = &app.settings.settings.voice;
    [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen]
        .into_iter()
        .any(|s| vm::hotkey::key_of(v, s).is_some())
}

/// Uyarılar (en önemlisi önce), açılıştaki ayar dosyası notu, başlatma hatası, son ileti.
/// Hatalar kırmızı, uyarılar turuncu işaretli; hepsi tek bir grup içinde.
fn banners(app: &SefaApp) -> Vec<(Notice, &'static str)> {
    let l = app.lang;
    let mut list: Vec<(Notice, &'static str)> = Vec::new();
    if let Some(e) = app.start_error {
        list.push((Notice::Error, e.get(l, CURRENT)));
    }
    if let Some(w) = vm::settings::load_warning(app.load_note) {
        list.push((Notice::Warn, l.t(w)));
    }
    if let Some(w) = vm::settings::save_blocked(app.read_only || !app.saver.enabled()) {
        list.push((Notice::Warn, l.t(w)));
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
        ns_high_failed: app.dsp.high_failed(),
        ptt_needs_permission: needs_permission(app),
        ptt_key_unusable: vm::hotkey::ptt_key_unusable(
            CURRENT,
            app.settings.settings.voice.ptt_key,
        ),
        own_code: app.status.own_code_warning,
        port_fallback: app.port_fallback,
    };
    for w in vm::warnings::active(&input) {
        list.push((Notice::Warn, l.t(w)));
    }
    if let Some((m, is_err)) = app.message {
        let kind = if is_err { Notice::Error } else { Notice::Ok };
        list.push((kind, m.get(l, CURRENT)));
    }
    list
}

fn peer_media(ui: &mut egui::Ui, l: Lang, muted: bool, deafened: bool) {
    let t = match (muted, deafened) {
        (_, true) => tx::PEER_DEAFENED,
        (true, false) => tx::PEER_MUTED,
        (false, false) => tx::PEER_MIC_ON,
    };
    kit::status_line(ui, None, None, l.t(t));
}

/// Push-to-talk held/released in push-to-talk mode; otherwise, only while the microphone is
/// really on (not muted, not deafened, the mute state confirmed: review LOW-3), that it is
/// always on.
fn ptt_line(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let confirmed = app.media_indicator(Instant::now()) == MediaIndicator::Applied;
    let text = if app.ptt_mode() {
        app.handle.as_ref().map(|h| {
            if h.ptt_applied() {
                tx::PTT_HELD
            } else {
                tx::PTT_RELEASED
            }
        })
    } else if app.status.user_muted || app.status.user_deafened || !confirmed {
        None
    } else {
        Some(tx::PTT_OFF_LINE)
    };
    if let Some(t) = text {
        kit::status_line(ui, None, Some(Icon::Keyboard), l.t(t));
    }
}

// --- Görüşme: tek iş --------------------------------------------------------

fn main_screen(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    let acts = vm::connection::actions(st.state, st.paired, app.handle.is_some());
    if let Some(g) = acts.guide {
        kit::notice(ui, Notice::Warn, l.t(g));
        gap(ui);
    }
    match app.screen() {
        Screen::Choose { repair } => choose(app, ui, repair, acts),
        Screen::Place(_) => place(app, ui),
        Screen::Consent(_) => consent(app, ui),
        Screen::Step(_, v) => step(app, ui, v, acts),
        Screen::Words => {
            words(app, ui);
            cancel_row(app, ui, acts);
        }
        Screen::Idle => idle(app, ui, acts),
        Screen::Connecting => {
            kit::title(ui, l.t(tx::STATE_CONNECTING));
            busy(ui, l.t(tx::CONNECTING_HINT));
            cancel_row(app, ui, acts);
        }
        Screen::Outgoing => {
            ui.vertical_centered(|ui| {
                ui.add_space(look::GROUP_GAP);
                kit::avatar(ui, look::AVATAR_CALL);
                kit::strong_text(ui, l.t(tx::PEER_NAME), look::NAME);
                kit::strong_text(ui, l.t(tx::STATE_RINGING_OUT), look::DURATION);
                kit::secondary(ui, l.t(tx::CALLER_RINGING));
            });
            cancel_row(app, ui, acts);
        }
        Screen::Incoming => incoming_call(app, ui, acts),
        Screen::InCall => in_call(app, ui, acts),
    }
}

/// "Vazgeç" / "Odayı kapat" / "Kapat (eşleşmeden çık)" for the state.
fn cancel_row(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let l = app.lang;
    gap(ui);
    if acts.cancel_invite && kit::plain_capsule(ui, l.t(tx::CLOSE_ROOM), true).clicked() {
        app.send(SessionCommand::CancelInvite);
    }
    if acts.hang_up {
        let label = if app.status.state == SessionState::ConnectedProvisional {
            tx::HANGUP_PROVISIONAL
        } else {
            tx::CANCEL
        };
        if kit::plain_capsule(ui, l.t(label), true).clicked() {
            app.send(SessionCommand::HangUp);
        }
    }
}

/// Not paired (or pairing again): "Arkadaşınla eşleş" + two choices as list rows.
fn choose(app: &mut SefaApp, ui: &mut egui::Ui, repair: bool, acts: ConnActions) {
    let l = app.lang;
    kit::title(ui, l.t(tx::PAIR_TITLE));
    kit::lead(ui, l.t(tx::PAIR_HINT));
    if repair {
        gap(ui);
        kit::notice(ui, Notice::Warn, l.t(tx::REPAIR_WARNING));
    }
    if !acts.create_or_join {
        return;
    }
    gap(ui);
    let p = kit::pal(ui);
    let (invite, join) = kit::group(ui, |g| {
        let invite = g.nav(
            Icon::Send,
            color(p.green_fill),
            l.t(tx::PAIR_I_INVITE),
            Some(l.t(tx::PAIR_I_INVITE_SUB)),
        );
        let join = g.nav(
            Icon::Inbox,
            color(p.blue),
            l.t(tx::PAIR_I_WAS_INVITED),
            Some(l.t(tx::PAIR_I_WAS_INVITED_SUB)),
        );
        (invite.clicked(), join.clicked())
    });
    if invite {
        app.wizard.choose(Role::Invite);
    } else if join {
        app.wizard.choose(Role::Join);
    }
    gap(ui);
    if repair {
        if kit::link(ui, l.t(tx::CANCEL)).clicked() {
            app.wizard.close();
        }
    } else if app.handle.is_none()
        && acts.call_paired
        && kit::link(ui, l.t(tx::PAIR_ALREADY)).clicked()
    {
        app.call_paired();
    }
}

/// The one question: same home or apart.
fn place(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if kit::back_link(ui, l.t(tx::BACK)).clicked() {
        app.wizard.back();
    }
    kit::title(ui, l.t(tx::PLACE_QUESTION));
    kit::lead(ui, l.t(tx::PLACE_HINT));
    gap(ui);
    let consent = app.stun_enabled;
    let p = kit::pal(ui);
    let (same, apart) = kit::group(ui, |g| {
        let same = g.nav(
            Icon::Home,
            color(p.orange),
            l.t(tx::PLACE_SAME),
            Some(l.t(tx::PLACE_SAME_SUB)),
        );
        let apart = g.nav(
            Icon::Globe,
            color(p.blue),
            l.t(tx::PLACE_APART),
            Some(l.t(tx::PLACE_APART_SUB)),
        );
        (same.clicked(), apart.clicked())
    });
    if same {
        app.wizard.place(Place::SameHome, consent);
    } else if apart {
        app.wizard.place(Place::Apart, consent);
    }
}

/// "Apart" without consent: the outside-address question (default off; only "yes" turns it
/// on, the same action as the Settings switch). The text is shown in full.
fn consent(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if kit::back_link(ui, l.t(tx::BACK)).clicked() {
        app.wizard.back();
    }
    kit::title(ui, l.t(tx::CONSENT_TITLE));
    let server = vm::settings::consent_server(&app.settings.settings.network, &app.stun_server);
    let body = caps::pick(CURRENT, tx::CONSENT_BODY, tx::CONSENT_BODY_MAC);
    kit::body(ui, &fill(l.t(body), &[("server", server.as_str())]));
    gap(ui);
    let green = color(kit::pal(ui).green_fill);
    if kit::capsule(ui, l.t(tx::CONSENT_YES), None, green, true).clicked() {
        app.wizard_consent(true);
    }
    if kit::plain_capsule(ui, l.t(tx::CONSENT_NO), true).clicked() {
        app.wizard_consent(false);
    }
}

/// A password-style code box (the code itself is never shown).
fn code_box(ui: &mut egui::Ui, text: &mut String, hint: &str) {
    let w = look::CODE_BOX_W.min(ui.available_width());
    ui.add(
        egui::TextEdit::singleline(text)
            .password(true)
            .hint_text(hint)
            .desired_width(w)
            .min_size(vec2(0.0, look::HIT))
            .align(Align2::LEFT_CENTER),
    );
}

/// "Copied" note of this build.
const fn copied() -> tx::Text {
    caps::pick(CURRENT, tx::COPIED_WINDOWS, tx::COPIED_MAC)
}

/// A numbered wizard step.
fn step(app: &mut SefaApp, ui: &mut egui::Ui, v: StepView, acts: ConnActions) {
    let l = app.lang;
    // Before anything was started the wizard can go back; afterwards the state's own cancel.
    let can_go_back = matches!(v, StepView::InviteCreate | StepView::JoinPaste);
    if can_go_back && kit::back_link(ui, l.t(tx::BACK)).clicked() {
        app.wizard.back();
    }
    kit::steps(ui, v.number(), vm::wizard::STEPS);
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
        kit::title(ui, l.t(h));
    }
    if let Some(h) = hint {
        kit::lead(ui, l.t(h));
    }
    gap(ui);
    let green = color(kit::pal(ui).green_fill);
    match v {
        StepView::InviteCreate => {
            if kit::capsule(ui, l.t(tx::CREATE_ROOM), None, green, true).clicked() {
                app.create_room();
            }
        }
        StepView::InvitePreparing => busy(ui, l.t(tx::INVITE_PREPARING)),
        StepView::InviteCopy => {
            kit::body(ui, l.t(tx::INVITE_READY));
            if kit::capsule(ui, l.t(tx::COPY_INVITE), None, green, true).clicked() {
                app.copy_invite();
            }
            gap(ui);
            kit::notice(ui, Notice::Warn, l.t(tx::INVITE_HAS_ADDRESS));
        }
        StepView::InviteWaitReply => {
            let again = kit::group(ui, |g| {
                g.custom(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        kit::secondary(ui, l.t(copied()));
                        kit::small_capsule(ui, l.t(tx::COPY_INVITE), true).clicked()
                    })
                    .inner
                })
            });
            if again {
                app.copy_invite();
            }
            gap(ui);
            kit::notice(ui, Notice::Warn, l.t(tx::INVITE_HAS_ADDRESS));
            kit::section(ui, l.t(tx::RESPONSE_PROMPT));
            let enter = kit::group(ui, |g| {
                g.custom(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        code_box(ui, &mut app.response_input, "SVR1…");
                        kit::small_capsule(ui, l.t(tx::ENTER_RESPONSE), true).clicked()
                    })
                    .inner
                })
            });
            if enter {
                app.response_from_box_or_clipboard();
            }
        }
        StepView::InviteConnecting | StepView::JoinWait => busy(ui, l.t(tx::CONNECTING_HINT)),
        StepView::JoinPaste => {
            kit::group(ui, |g| {
                g.custom(|ui| code_box(ui, &mut app.invite_input, "SV1…"));
            });
            gap(ui);
            if kit::capsule(ui, l.t(tx::JOIN), None, green, true).clicked() {
                app.join_from_box_or_clipboard();
            }
        }
        StepView::JoinSendReply => {
            if kit::capsule(ui, l.t(tx::COPY_RESPONSE), None, green, true).clicked() {
                app.copy_response();
            }
            if app.response_copied {
                kit::notice(ui, Notice::Ok, l.t(copied()));
            }
            gap(ui);
            kit::notice(ui, Notice::Warn, l.t(tx::RESPONSE_HAS_ADDRESS));
        }
        StepView::Words => words(app, ui),
    }
    if !can_go_back {
        cancel_row(app, ui, acts);
    }
}

/// Step 3/3 (and the words outside the wizard): compare by voice, confirm, media controls.
fn words(app: &mut SefaApp, ui: &mut egui::Ui) {
    sas(app, ui);
    gap(ui);
    talk(app, ui);
    media_bar(app, ui, false);
    media_details(app, ui);
    // T022 decision 7: the friend's microphone is also gated by their button, which the
    // announcement does not carry; "on" would mislead here, so only muted / sound off is shown.
    let st = app.status;
    if st.peer_muted || st.peer_deafened {
        peer_media(ui, app.lang, st.peer_muted, st.peer_deafened);
    }
    gap(ui);
    kit::secondary(ui, app.lang.t(tx::TALK_AFTER));
    kit::secondary(ui, app.lang.t(tx::SAS_TIMEOUT_HINT));
}

/// T022: the words screen's hold-to-talk button and its lines. The microphone opens only while
/// the primary pointer button is held on the button and the window is focused and shown; the
/// engine closes it on every other path (and after 30 s per press). The lines come only from
/// the engine's real state (`provisional_talk`, the applied media state).
fn talk(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let st = app.status;
    let pointer = kit::hold_button(ui, l.t(tx::TALK_HOLD), st.provisional_talk, true);
    let focused = ui.input(|i| i.focused);
    let shown = !ui.input(|i| i.viewport().minimized.unwrap_or(false));
    app.provisional_talk(pointer, focused, shown);
    let facts = vm::sas::TalkFacts {
        gate_open: st.provisional_talk,
        user_muted: st.user_muted,
        user_deafened: st.user_deafened,
        peer_deafened: st.peer_deafened,
        indicator: app.media_indicator(Instant::now()),
        ptt_mode: app.ptt_mode(),
    };
    let v = vm::sas::talk_view(&facts, &app.talk, Instant::now());
    let p = kit::pal(ui);
    match v.line {
        None => {}
        Some(vm::sas::TalkLine::On(t)) => kit::status_line(ui, Some(color(p.green)), None, l.t(t)),
        Some(vm::sas::TalkLine::Off(t) | vm::sas::TalkLine::Applying(t)) => {
            kit::status_line(ui, None, None, l.t(t));
        }
        Some(vm::sas::TalkLine::TimeUp(t)) => kit::notice(ui, Notice::Warn, l.t(t)),
        Some(vm::sas::TalkLine::Unconfirmed(t)) => kit::notice(ui, Notice::Error, l.t(t)),
    }
    if let Some(t) = v.note {
        kit::notice(ui, Notice::Warn, l.t(t));
    }
    if let Some(t) = v.ptt_note {
        kit::status_line(ui, None, Some(Icon::Keyboard), l.t(t));
    }
}

/// Paired (or perhaps paired), idle: the friend card with "Ara", short status, the standby
/// row, help.
fn idle(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let l = app.lang;
    let pairing = app.pairing();
    let green = color(kit::pal(ui).green_fill);
    let call = kit::card(ui, |ui| {
        ui.vertical_centered(|ui| {
            kit::avatar(ui, look::AVATAR_READY);
            kit::strong_text(ui, l.t(tx::PEER_NAME), look::NAME_SMALL);
            kit::secondary(
                ui,
                l.t(if pairing == Pairing::Yes {
                    tx::IDLE_PAIRED
                } else {
                    tx::IDLE_UNKNOWN
                }),
            );
            ui.add_space(look::SECTION_GAP);
            acts.call_paired
                && kit::capsule(ui, l.t(tx::CALL), Some(Icon::Phone), green, true).clicked()
        })
        .inner
    });
    if call {
        app.call_paired();
    }
    if app.status.standby {
        kit::status_line(ui, None, None, l.t(tx::STANDBY_ON));
    } else if !app.settings.settings.network.standby {
        kit::status_line(ui, None, None, l.t(tx::IDLE_BOTH_PRESS));
    }
    gap(ui);
    standby_switch(app, ui, "sv-standby-main");
    gap(ui);
    kit::group(ui, |g| {
        g.custom(|ui| {
            kit::disclosure(
                ui,
                l.t(tx::HELP_NOT_REACHING),
                "sv-not-reaching",
                false,
                |ui| {
                    address_code(app, ui);
                },
            );
        });
    });
    gap(ui);
    let forget = vm::confirm::trust_view(None, app.identity_renewed, acts.trust_changes, l)
        .actions_enabled
        && app.status.paired;
    ui.horizontal_wrapped(|ui| {
        let again = if pairing == Pairing::Yes {
            tx::REPAIR_LINK
        } else {
            tx::PAIR_TITLE
        };
        if kit::link(ui, l.t(again)).clicked() {
            app.wizard.open();
        }
        ui.add_space(look::GROUP_GAP);
        if forget && kit::link(ui, l.t(tx::FORGET_LINK)).clicked() {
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
    // Review LOW-5: in a short window the avatar and gaps shrink so the buttons stay visible.
    let body_h = ui.clip_rect().height() - look::CONTENT_TOP - look::CONTENT_BOTTOM;
    let fit = look::ring_layout(body_h);
    ui.vertical_centered(|ui| {
        ui.add_space(fit.top_gap);
        if fit.avatar > 0.0 {
            kit::avatar(ui, fit.avatar);
        }
        kit::strong_text(ui, l.t(tx::PEER_NAME), look::NAME);
        kit::strong_text(ui, l.t(tx::STATE_RINGING_IN), look::DURATION);
        kit::secondary(ui, l.t(tx::INCOMING_CALL));
    });
    if !acts.answer {
        return;
    }
    ui.add_space(fit.button_gap);
    let width = 2.0 * look::CIRCLE_SLOT_W + look::RING_BUTTON_GAP;
    let (accepted, rejected) = kit::centered(ui, width, |ui| {
        let reject = ui
            .push_id("sv_ring_reject", |ui| {
                kit::circle_button(
                    ui,
                    Icon::PhoneDown,
                    l.t(tx::REJECT_LABEL),
                    Circle::Red,
                    look::RING_BUTTON,
                    true,
                )
            })
            .inner;
        ui.add_space(look::RING_BUTTON_GAP);
        let accept = ui
            .push_id("sv_ring_accept", |ui| {
                kit::circle_button(
                    ui,
                    Icon::Phone,
                    l.t(tx::ACCEPT_LABEL),
                    Circle::Green,
                    look::RING_BUTTON,
                    armed,
                )
            })
            .inner;
        if accept.has_focus() {
            accept.surrender_focus();
        }
        (
            armed && accept.clicked_by(egui::PointerButton::Primary),
            reject.clicked(),
        )
    });
    if rejected {
        app.send(SessionCommand::RejectCall);
    } else if accepted {
        app.send(SessionCommand::AcceptCall);
    }
}

/// In a call: the friend, the duration, quality word + dot, level bars, the other side's
/// microphone; at the bottom the glass bar (microphone, sound, end) and the push-to-talk line.
fn in_call(app: &mut SefaApp, ui: &mut egui::Ui, acts: ConnActions) {
    let st = app.status;
    let l = app.lang;
    let mut retry = false;
    ui.vertical_centered(|ui| {
        ui.add_space(look::SECTION_GAP);
        kit::avatar(ui, look::AVATAR_CALL);
        kit::strong_text(ui, l.t(tx::PEER_NAME), look::NAME);
        if st.state == SessionState::Reconnecting {
            kit::strong_text(ui, l.t(tx::STATE_RECONNECTING), look::DURATION);
            kit::notice(ui, Notice::Warn, l.t(tx::RECONNECTING));
            retry =
                acts.reconnect_now && kit::small_capsule(ui, l.t(tx::RETRY_NOW), true).clicked();
        } else {
            let secs = app
                .connected_since
                .map_or(0, |t| Instant::now().saturating_duration_since(t).as_secs());
            let time = vm::wizard::duration_text(secs);
            let line = fill(l.t(tx::IN_CALL_STATUS), &[("time", time.as_str())]);
            kit::strong_text(ui, &line, look::DURATION);
        }
    });
    if retry {
        app.send(SessionCommand::ReconnectNow);
    }
    let p = kit::pal(ui);
    let q = app.quality();
    let dot = match q {
        Some(vm::quality::Quality::Good) => p.green,
        Some(vm::quality::Quality::Fair) => p.amber,
        Some(vm::quality::Quality::Poor) => p.red,
        None => p.muted,
    };
    let word = q.map_or(tx::QUALITY_MEASURING, vm::quality::Quality::text);
    let quality = fill(l.t(tx::QUALITY_LINE), &[("quality", l.t(word))]);
    kit::status_line(ui, Some(color(dot)), None, &quality);
    gap(ui);
    media_status(app, ui);
    peer_media(ui, l, st.peer_muted, st.peer_deafened);
    // The bar floats near the bottom of the window when there is room.
    let bar_h = look::CALL_BUTTON
        + look::CIRCLE_LABEL_GAP
        + 2.0 * look::CALL_BAR_PAD[1]
        + 3.0 * look::GROUP_GAP
        + 24.0;
    let free = ui.clip_rect().bottom() - look::CONTENT_BOTTOM - ui.cursor().top() - bar_h;
    ui.add_space(free.max(look::GROUP_GAP));
    media_bar(app, ui, acts.hang_up);
    ui.add_space(look::SECTION_GAP);
    ptt_line(app, ui);
}

/// "Hazır bekle" as one switch row; its explanation collapsed (T016-B; default off; saved).
fn standby_switch(app: &mut SefaApp, ui: &mut egui::Ui, id: &str) {
    let l = app.lang;
    let mut on = app.settings.settings.network.standby;
    let changed = kit::group(ui, |g| {
        let changed = g.toggle(l.t(tx::STANDBY_LABEL), &mut on, true);
        g.custom(|ui| {
            kit::disclosure(ui, l.t(tx::STANDBY_WHAT), id, false, |ui| {
                // T016-C (T016B-D7): macOS'ta ağ değişimi/uyanma bildirimi yok.
                kit::secondary(
                    ui,
                    l.t(caps::pick(
                        CURRENT,
                        tx::STANDBY_EXPLAIN,
                        tx::STANDBY_EXPLAIN_MAC,
                    )),
                );
            });
        });
        changed
    });
    if changed {
        app.set_standby(on);
    }
}

/// T016-C: adres kodu (eşleşmiş aramanın yedeği). Kendi kodumuzu oluşturup kopyalama ve karşı
/// tarafın kodunu tek düğmeyle yapıştırma; kodun kendisi gösterilmez (yalnız kopyalanır).
fn address_code(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    kit::secondary(ui, l.t(tx::ADDRESS_CODE_HINT));
    ui.horizontal_wrapped(|ui| {
        if kit::small_capsule(ui, l.t(tx::CREATE_ADDRESS_CODE), true).clicked() {
            app.create_address_code();
        }
        if app.address_code.is_some() {
            if kit::small_capsule(ui, l.t(tx::COPY_ADDRESS_CODE), true).clicked() {
                app.copy_address_code();
            }
            if app.address_code_copied {
                kit::secondary(ui, l.t(copied()));
            }
        }
    });
    if app.address_code.is_some() {
        kit::notice(ui, Notice::Warn, l.t(tx::ADDRESS_CODE_HAS_ADDRESS));
    }
    ui.horizontal_wrapped(|ui| {
        code_box(ui, &mut app.address_code_input, "SVA1…");
        if kit::small_capsule(ui, l.t(tx::USE_ADDRESS_CODE), true).clicked() {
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
        busy(ui, l.t(tx::SAS_PREPARING));
        return;
    };
    kit::title(ui, l.t(tx::SAS_TITLE));
    kit::lead(ui, l.t(tx::SAS_COMPARE));
    gap(ui);
    ui.horizontal_wrapped(|ui| {
        for w in &s.words {
            kit::word_pill(ui, w);
        }
    });
    gap(ui);
    if s.replaces_pinned {
        kit::notice(ui, Notice::Warn, l.t(tx::SAS_REPLACES));
    }
    if s.peer_confirmed {
        kit::notice(ui, Notice::Ok, l.t(tx::SAS_PEER_CONFIRMED));
    }
    if let Some(t) = s.status {
        kit::body(ui, l.t(t));
    }
    let mut decision = None;
    // LOW-3: a security decision — both answers look the same (no primary highlight).
    if kit::plain_capsule(ui, l.t(tx::SAS_SAME), s.can_decide).clicked() && s.can_decide {
        decision = Some(true);
    }
    if kit::plain_capsule(ui, l.t(tx::SAS_DIFFERENT), s.can_decide).clicked() && s.can_decide {
        decision = Some(false);
    }
    if let Some(ok) = decision {
        app.decide_sas(s.epoch, ok);
    }
}

/// The microphone state, the device error and the level bars (only from a real measurement).
fn media_status(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    let p = kit::pal(ui);
    let ind = app.media_indicator(Instant::now());
    match (ind, st.user_muted) {
        (MediaIndicator::Applied, true) => kit::notice(ui, Notice::Warn, l.t(tx::MIC_STATE_OFF)),
        (MediaIndicator::Applied, false) => {
            kit::status_line(ui, Some(color(p.green)), None, l.t(tx::MIC_STATE_ON));
        }
        (MediaIndicator::Applying, _) => {
            kit::status_line(ui, None, None, l.t(tx::MIC_STATE_APPLYING));
        }
        (MediaIndicator::Unconfirmed, _) => {
            kit::notice(ui, Notice::Error, l.t(tx::MUTE_UNCONFIRMED));
        }
    }
    if st.user_deafened && ind == MediaIndicator::Applied {
        kit::notice(ui, Notice::Warn, l.t(tx::DEAFENED_STATE));
    }
    media_details(app, ui);
}

/// Device failure and the measured level lines (shared by the call and the words screen).
fn media_details(app: &mut SefaApp, ui: &mut egui::Ui) {
    let st = app.status;
    let l = app.lang;
    if !st.pipeline_running && st.media_on {
        kit::notice(ui, Notice::Error, l.t(tx::AUDIO_DEVICE_NOT_RUNNING));
    }
    // T012-E: seviye ve konuşma göstergesi yalnız gerçek ölçümden; ölçüm yoksa satır yok.
    for m in app.call_meters(Instant::now()).iter().flatten() {
        meter_line(ui, l, m);
    }
}

/// The floating glass bar: microphone, sound and (when `hang_up`) end the call.
fn media_bar(app: &mut SefaApp, ui: &mut egui::Ui, hang_up: bool) {
    let st = app.status;
    let l = app.lang;
    let n = if hang_up { 3 } else { 2 };
    let (mute, deaf, end) = kit::centered(ui, look::call_bar_width(n), |ui| {
        kit::call_bar(ui, |ui| {
            let (ic, label, kind) = if st.user_muted {
                (Icon::MicOff, tx::UNMUTE, Circle::GlassOn)
            } else {
                (Icon::Mic, tx::MUTE, Circle::Glass)
            };
            let mute = kit::circle_button(ui, ic, l.t(label), kind, look::CALL_BUTTON, true);
            let (ic, label, kind) = if st.user_deafened {
                (Icon::HeadphonesOff, tx::UNDEAFEN, Circle::GlassOn)
            } else {
                (Icon::Headphones, tx::DEAFEN, Circle::Glass)
            };
            let deaf = kit::circle_button(ui, ic, l.t(label), kind, look::CALL_BUTTON, true);
            let end = hang_up
                && kit::circle_button(
                    ui,
                    Icon::PhoneDown,
                    l.t(tx::HANGUP),
                    Circle::Red,
                    look::CALL_BUTTON,
                    true,
                )
                .clicked();
            (mute.clicked(), deaf.clicked(), end)
        })
    });
    if mute {
        app.toggle_mute(1);
    }
    if deaf {
        app.toggle_deafen(1);
    }
    if end {
        app.send(SessionCommand::HangUp);
    }
}

/// Seviye çubuğu (ölçülmüşse) ve açıklaması.
fn meter_line(ui: &mut egui::Ui, l: Lang, line: &MeterLine) {
    if let Some(v) = line.bar {
        kit::meter_bar(ui, look::METER_W, v.fill, v.peak, v.speaking);
    }
    kit::status_line(ui, None, None, l.t(line.text));
}

/// Mikrofon testi (T012-E): ağ yok, kayıt yok, en çok 10 s; yalnız görüşme dışında.
fn mic_test(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    kit::section(ui, l.t(tx::MIC_TEST_TITLE));
    let mut loopback = app.mic.loopback;
    let running = app.mic.test.is_some();
    let allowed = vm::mic_test::can_start(app.status.state, app.status.pipeline_running);
    let left = match (app.mic.started, running) {
        (Some(t0), true) => Some(vm::mic_test::remaining_secs(
            t0,
            Instant::now(),
            sv_engine::mic_test::MAX_DURATION,
        )),
        _ => None,
    };
    let (loop_changed, start, stop) = kit::group(ui, |g| {
        g.secondary(l.t(tx::PRIVACY_NOTE));
        let changed = g.toggle(l.t(tx::LOOPBACK_LABEL), &mut loopback, true);
        if loopback {
            g.secondary(l.t(tx::LOOPBACK_HINT));
        }
        g.custom(|ui| {
            ui.horizontal_wrapped(|ui| {
                let (mut start, mut stop) = (false, false);
                if running {
                    stop = kit::small_capsule(ui, l.t(tx::STOP_TEST), true).clicked();
                } else {
                    let ok = allowed.is_ok();
                    start = kit::small_capsule(ui, l.t(tx::START_TEST), ok).clicked() && ok;
                }
                if let Some(left) = left {
                    let left = left.to_string();
                    kit::secondary(ui, &fill(l.t(tx::TIME_LEFT), &[("secs", left.as_str())]));
                }
                (changed, start, stop)
            })
            .inner
        })
    });
    if loop_changed {
        app.set_mic_loopback(loopback);
    }
    if stop {
        app.stop_mic_test();
    }
    if start {
        app.start_mic_test();
    }
    if let Err(t) = allowed
        && !running
    {
        kit::note(ui, l.t(t));
    }
    if let Some(t) = app.mic.test.as_ref() {
        let phase = t.phase();
        let no_out = phase == sv_engine::mic_test::MicTestPhase::Running && !t.loopback_available();
        gap(ui);
        kit::body(ui, l.t(vm::mic_test::phase_text(phase)));
        if no_out {
            kit::notice(ui, Notice::Warn, l.t(tx::NO_LOOPBACK));
        }
        if let Some(n) = app.mic_ns_note() {
            kit::notice(ui, Notice::Warn, l.t(n));
        }
        if let Some(m) = app.mic_meter(Instant::now()) {
            meter_line(ui, l, &m);
        }
        kit::section(ui, l.t(tx::AB_HINT));
        let current = app.mic.dsp.mode();
        let mut pick = None;
        kit::group(ui, |g| {
            for m in vm::settings::OFFERED_MODES {
                if g.option(l.t(vm::settings::mode_label(m)), None, current == m)
                    .clicked()
                {
                    pick = Some(m);
                }
            }
        });
        if let Some(m) = pick {
            app.set_mic_mode(m);
        }
    } else if let Some(p) = app.mic.last {
        kit::note(ui, l.t(vm::mic_test::phase_text(p)));
    }
}

// --- Ayarlar ----------------------------------------------------------------

fn settings_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    kit::title(ui, l.t(tx::PAGE_SETTINGS));
    if app.restart_pending()
        && let Some(n) = vm::settings::restart_note(app.handle.is_some())
    {
        kit::notice(ui, Notice::Warn, l.t(n));
    }

    // Review LOW-8b: only the small section labels; a part name joins the label of its first
    // group (no text disappears).
    let sound = format!("{} · {}", l.t(tx::SECTION_SOUND), l.t(tx::SECTION_DEVICES));
    kit::section(ui, &sound);
    devices(app, ui);
    kit::section(ui, l.t(tx::SECTION_QUALITY));
    let current = vm::settings::effective_mode(app.settings.settings.voice.ns_mode);
    // One plain-language line under each option (T008-B1).
    let mut pick = None;
    ui.push_id("ns_mode_hint", |ui| {
        kit::group(ui, |g| {
            for m in vm::settings::OFFERED_MODES {
                let hint = l.t(vm::settings::mode_hint(m));
                if g.option(l.t(vm::settings::mode_label(m)), Some(hint), current == m)
                    .clicked()
                {
                    pick = Some(m);
                }
            }
        });
    });
    if let Some(m) = pick {
        app.set_ns_mode(m);
    }
    for t in vm::settings::NOT_YET {
        kit::note(ui, l.t(t));
    }
    mic_test(app, ui);

    kit::section(ui, l.t(tx::SECTION_KEYS));
    keys(app, ui);

    kit::section(ui, l.t(tx::SECTION_WINDOW));
    language_picker(app, ui);
    general(app, ui);

    kit::section(ui, l.t(tx::SECTION_NETWORK));
    stun_switch(app, ui);
    gap(ui);
    ipv6_switch(app, ui);
    gap(ui);
    standby_switch(app, ui, "sv-standby-settings");

    gap(ui);
    kit::group(ui, |g| {
        g.custom(|ui| {
            kit::disclosure(ui, l.t(tx::SECTION_ADVANCED), "sv-advanced", true, |ui| {
                advanced(app, ui);
            });
        });
    });
}

/// Tray and start-with-the-system (one line each where the build does not offer them).
fn general(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    if let Some(n) = caps::unavailable_note(CURRENT, Feature::Tray) {
        kit::note(ui, l.t(n));
    } else {
        let tray_view = caps::tray_view(CURRENT, app.tray_active());
        let tray = tray_view.enabled;
        let mut close_to_tray =
            caps::shown_checked(CURRENT.tray, app.settings.settings.ui.close_to_tray);
        let mut start_hidden =
            caps::shown_checked(CURRENT.tray, app.settings.settings.ui.start_hidden);
        gap(ui);
        let (close_changed, hidden_changed, hide) = kit::group(ui, |g| {
            let a = g.toggle(l.t(tx::CLOSE_TO_TRAY_LABEL), &mut close_to_tray, tray);
            let b = g.toggle(l.t(tx::START_HIDDEN_LABEL), &mut start_hidden, tray);
            let hide = tray && g.action(l.t(tx::HIDE_NOW), true).clicked();
            (a, b, hide)
        });
        if close_changed && tray {
            app.set_close_to_tray(close_to_tray);
        }
        if hidden_changed && tray {
            app.set_start_hidden(start_hidden);
        }
        if hide {
            let ctx = ui.ctx().clone();
            app.hide_to_tray(&ctx);
        }
        if let Some(n) = tray_view.note {
            kit::note(ui, l.t(n));
        }
    }
    if let Some(n) = caps::unavailable_note(CURRENT, Feature::Autostart) {
        kit::note(ui, l.t(n));
        return;
    }
    // T012-E: varsayılan kapalı; yalnız kullanıcı açınca yazılır, kapatınca silinir.
    // T012E-D6: after a failed change the switch shows the state read back and stays usable.
    let view = caps::autostart_view(CURRENT, app.autostart);
    let mut autostart = view.checked;
    gap(ui);
    let changed = kit::group(ui, |g| {
        g.toggle(
            l.t(caps::autostart_label(CURRENT)),
            &mut autostart,
            view.enabled,
        )
    });
    if changed && view.enabled {
        app.set_autostart(autostart);
    }
    if let Some(h) = caps::autostart_hint(CURRENT) {
        kit::note(ui, l.t(h));
    }
    for n in [view.note, view.change_note].into_iter().flatten() {
        kit::notice(ui, Notice::Warn, l.t(n));
    }
}

/// "Dış adresimi otomatik bul": varsayılan kapalı; seçim kaydedilir ve anahtarı kapatınca
/// geri alınır (T016-A). The consent text is shown in full under the switch (T017).
fn stun_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let mut on = app.stun_enabled;
    if kit::group(ui, |g| g.toggle(l.t(tx::STUN_LABEL), &mut on, true)) {
        app.set_stun_enabled(on);
    }
    // Standby's network-change query exists only on Windows (T016B-D7). The text names the
    // server the switch would use (MEDIUM-1; the field itself is under Advanced).
    let consent = caps::pick(CURRENT, tx::STUN_CONSENT, tx::STUN_CONSENT_MAC);
    let server = vm::settings::consent_server(&app.settings.settings.network, &app.stun_server);
    kit::note(ui, &fill(l.t(consent), &[("server", server.as_str())]));
}

/// T024: "IPv6 ile de bağlanmayı dene" (default off; saved; applies when the session starts).
/// The line under it is the running session's socket state; no address is ever shown.
fn ipv6_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let mut on = app.ipv6_on();
    let state = app
        .handle
        .as_ref()
        .map(sv_engine::session::SessionHandle::ipv6_state);
    let status = vm::settings::ipv6_status(on, state);
    if kit::group(ui, |g| {
        let changed = g.toggle(l.t(tx::IPV6_LABEL), &mut on, true);
        if let Some(s) = status {
            g.secondary(l.t(s));
        }
        changed
    }) {
        app.set_ipv6_enabled(on);
    }
    kit::note(ui, l.t(tx::IPV6_EXPLAIN));
}

/// Settings → Advanced: addresses, port, server, adaptation; trust, statistics, diagnostics.
fn advanced(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    kit::section(ui, l.t(tx::SECTION_ADDRESSES));
    addresses(app, ui);
    gap(ui);
    let mut adaptive = app.settings.platform.adaptive_network;
    if kit::group(ui, |g| {
        g.toggle(l.t(tx::ADAPTIVE_LABEL), &mut adaptive, true)
    }) {
        app.set_adaptive(adaptive);
    }
    gap(ui);
    let (stats_open, diag_open) = kit::group(ui, |g| {
        g.custom(|ui| {
            kit::disclosure(ui, l.t(tx::PAGE_TRUST), "sv-adv-trust", false, |ui| {
                trust_page(app, ui);
            });
        });
        let stats = g.custom(|ui| {
            kit::disclosure(ui, l.t(tx::PAGE_STATS), "sv-adv-stats", false, |ui| {
                stats_page(app, ui);
            })
        });
        let diag = g.custom(|ui| {
            kit::disclosure(ui, l.t(tx::PAGE_DIAG), "sv-adv-diag", false, |ui| {
                diag_page(app, ui);
            })
        });
        (stats.is_some(), diag.is_some())
    });
    // Live repaint only while one of them is really open on screen.
    app.live_section_open = stats_open || diag_open;
}

/// Addresses and port (technical; only under Advanced).
fn addresses(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let has_handle = app.handle.is_some();
    let ip = app
        .lan_ip
        .map_or_else(|| String::from("?"), |ip| ip.to_string());
    let port = app.status.local_port.to_string();
    let stored = app.status.has_stored_peer_address;
    // The detailed engine texts (format, reason) only here, under the field (LOW-2).
    // T024: a usable IPv6 address is refused while the session has no IPv6 socket.
    let v6 = app.manual_v6();
    let ipv6 = app.ipv6_on();
    let field_note = |text: &str| match sv_engine::session::parse_internet_address_with(text, ipv6)
    {
        Ok(Some(_)) if v6.socket_refusal(text).is_some() => v6.refusal().map(|t| l.t(t)),
        Ok(Some(a)) if a.looks_internal() => Some(tx::engine_text(
            l,
            CURRENT,
            sv_engine::session::text::INTERNAL_ADDRESS_WARNING,
        )),
        Err(e) => Some(tx::engine_text(
            l,
            CURRENT,
            sv_engine::session::address_input_error_text(e),
        )),
        Ok(_) => None,
    };
    let mut server_left = false;
    let mut port_left = false;
    kit::group(ui, |g| {
        // Karşı tarafın adresi (isteğe bağlı; "Ara"ya basınca kullanılır).
        g.custom(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.peer_addr_input)
                    .hint_text(l.t(tx::PEER_ADDR_HINT))
                    .desired_width(f32::INFINITY),
            );
            // Kayıtlı adresin kendisi gösterilmez; yalnız varlığı.
            kit::secondary(
                ui,
                l.t(if stored {
                    tx::STORED_ADDRESS_YES
                } else {
                    tx::STORED_ADDRESS_NO
                }),
            );
        });
        if has_handle {
            g.secondary(&fill(
                l.t(tx::THIS_ADDRESS),
                &[("ip", ip.as_str()), ("port", port.as_str())],
            ));
        }
        // İsteğe bağlı alan (davet kodu oluştururken eklenir): boşsa bugünkü davranış. Yalnız IP.
        g.custom(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.internet_addr_input)
                    .hint_text(l.t(tx::INTERNET_ADDR_HINT))
                    .desired_width(f32::INFINITY),
            );
            if let Some(n) = field_note(&app.internet_addr_input) {
                kit::notice(ui, Notice::Warn, n);
            }
        });
        g.labelled(l.t(tx::STUN_SERVER_LABEL), |ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut app.stun_server)
                    .hint_text(sv_net::discovery::stun::DEFAULT_STUN_SERVER)
                    .desired_width(220.0),
            );
            server_left = r.lost_focus();
        });
        g.labelled(l.t(tx::PORT_LABEL), |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut app.port_input).desired_width(80.0));
            port_left = r.lost_focus();
        });
    });
    // Sunucu değişince onay yeni sunucuyla kaydedilir (geçersizse kayıtlı onay kalır).
    if server_left && app.stun_enabled {
        app.set_stun_enabled(true);
    }
    if port_left {
        app.apply_port_input();
    }
    if let Some(e) = app.port_error {
        kit::notice(ui, Notice::Error, l.t(e));
    }
    kit::note(ui, l.t(tx::NO_UPNP));
}

/// T019: "Dil / Language" (Otomatik / Türkçe / English). Applies at once, also during a call
/// (texts are looked up at draw time); the choice is saved like the other settings.
fn language_picker(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let current = app.settings.settings.ui.language;
    let choices = tx::language_choices(l);
    let items = choices.map(|(choice, label)| (label, current == choice));
    let clicked = kit::group(ui, |g| {
        g.labelled(l.t(tx::LANGUAGE_LABEL), |ui| kit::segmented(ui, &items))
    });
    if let Some((choice, _)) = clicked.and_then(|i| choices.get(i))
        && current != *choice
    {
        app.set_language(*choice);
    }
}

fn devices(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let rows = [
        (Direction::Capture, tx::MIC_LABEL, "sv-dev-in"),
        (Direction::Render, tx::SPEAKER_LABEL, "sv-dev-out"),
    ]
    .map(|(dir, title, salt)| {
        let stored = match dir {
            Direction::Capture => app.settings.settings.audio.input_device.clone(),
            Direction::Render => app.settings.settings.audio.output_device.clone(),
        };
        let menu = vm::devices::menu(app.devices.as_deref(), dir, stored.as_ref(), l);
        (dir, title, salt, menu)
    });
    let listing = app.device_rx.is_some();
    let label = if app.devices.is_some() {
        tx::REFRESH_DEVICES
    } else {
        tx::LIST_DEVICES
    };
    let mut pick = None;
    let list = kit::group(ui, |g| {
        for (dir, title, salt, menu) in &rows {
            g.labelled(l.t(*title), |ui| {
                let selected = menu
                    .choices
                    .get(menu.selected)
                    .map_or(l.t(vm::devices::FOLLOW_DEFAULT), |c| c.label.as_str());
                let w = (ui.available_width() - 8.0).clamp(140.0, 300.0);
                egui::ComboBox::from_id_salt(*salt)
                    .icon(kit::picker_icon)
                    .selected_text(selected)
                    .width(w)
                    .show_ui(ui, |ui| {
                        for (i, c) in menu.choices.iter().enumerate() {
                            if ui.selectable_label(i == menu.selected, &c.label).clicked()
                                && i != menu.selected
                            {
                                pick = Some((*dir, c.id.clone()));
                            }
                        }
                    });
            });
        }
        let list = g.action(l.t(label), !listing).clicked() && !listing;
        if listing {
            g.secondary(l.t(tx::LISTING));
        }
        list
    });
    for (dir, _, _, menu) in &rows {
        if menu.missing {
            kit::notice(ui, Notice::Warn, l.t(vm::devices::MISSING_WARNING));
        }
        if app
            .devices
            .as_ref()
            .is_some_and(|l| !l.iter().any(|d| d.direction == *dir))
        {
            kit::note(ui, l.t(vm::devices::none_found(*dir)));
        }
    }
    if let Some((dir, id)) = pick {
        app.set_device(dir, id);
    }
    if list {
        app.list_devices();
    }
    if app.device_error {
        kit::notice(ui, Notice::Error, l.t(tx::DEVICES_FAILED));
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
    gap(ui);
    if v.ok {
        kit::body(ui, l.t(v.status));
    } else {
        kit::notice(ui, Notice::Warn, l.t(v.status));
    }
    if v.ask_button && kit::small_capsule(ui, l.t(tx::PERM_ASK), true).clicked() {
        app.request_permission();
    }
    kit::note(ui, l.t(tx::PERM_NEW_BUILD));
}

/// A small capsule of a shortcut row.
#[derive(Clone, Copy)]
enum KeyAction {
    Assign,
    Cancel,
    Remove,
}

fn keys(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    // Platform köprüsü başlamadıysa uyarı; T018 macOS izni ayrı satırda (`permission`).
    let view = caps::hotkeys_view(app.platform.is_some());
    let mut ptt = app.settings.settings.voice.ptt.enabled;
    let waiting = app.key_assign.waiting();
    let slots = [KeySlot::Ptt, KeySlot::Mute, KeySlot::Deafen].map(|slot| {
        let key = vm::hotkey::key_of(&app.settings.settings.voice, slot);
        let current = key.map_or_else(
            || String::from(l.t(tx::KEY_UNASSIGNED)),
            |k| vm::hotkey::hotkey_label(k, l, CURRENT),
        );
        let stored_note = key.and_then(|k| vm::hotkey::stored_key_note(CURRENT, k));
        (slot, current, stored_note, key.is_some())
    });
    let mut assign = None;
    let mut cancel = false;
    let mut clear = None;
    let ptt_changed = ui
        .push_id("sv-keys", |ui| {
            kit::group(ui, |g| {
                let changed = g.toggle(l.t(tx::PTT_LABEL), &mut ptt, view.enabled);
                for (slot, current, stored_note, assigned) in &slots {
                    let slot = *slot;
                    g.custom(|ui| {
                        // Same capsules and conditions as before T021-follow-up; only their
                        // place changed (right edge, wrapped below the label when narrow).
                        let free = view.enabled && waiting.is_none();
                        let mut buttons = vec![(l.t(tx::ASSIGN_KEY), free, KeyAction::Assign)];
                        if waiting == Some(slot) {
                            buttons.push((l.t(tx::CANCEL), true, KeyAction::Cancel));
                        }
                        if free && *assigned {
                            buttons.push((l.t(tx::REMOVE_KEY), true, KeyAction::Remove));
                        }
                        let caps: Vec<(&str, bool)> =
                            buttons.iter().map(|(t, on, _)| (*t, *on)).collect();
                        let (status, strong_status) = if waiting == Some(slot) {
                            (l.t(tx::PRESS_A_KEY), true)
                        } else {
                            (current.as_str(), false)
                        };
                        let hit =
                            kit::trailing_row(ui, l.t(slot.label()), status, strong_status, &caps);
                        match hit.and_then(|i| buttons.get(i)).map(|b| b.2) {
                            Some(KeyAction::Assign) => assign = Some(slot),
                            Some(KeyAction::Cancel) => cancel = true,
                            Some(KeyAction::Remove) => clear = Some(slot),
                            None => {}
                        }
                        if waiting != Some(slot)
                            && let Some(n) = stored_note
                        {
                            kit::notice(ui, Notice::Warn, l.t(*n));
                        }
                    });
                }
                changed
            })
        })
        .inner;
    if ptt_changed && view.enabled {
        app.set_ptt_enabled(ptt);
    }
    if let Some(n) = view.note {
        kit::notice(ui, Notice::Warn, l.t(n));
    }
    if let Some(slot) = assign {
        app.start_key_assign(slot);
    }
    if cancel {
        app.key_assign.cancel();
    }
    if let Some(slot) = clear {
        app.clear_key(slot);
    }
    if let Some(n) = app.key_note {
        kit::notice(ui, Notice::Warn, l.t(n));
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
    kit::strong_text(ui, l.t(tx::FINGERPRINTS_TITLE), look::ROW_TITLE);
    kit::secondary(ui, l.t(tx::FINGERPRINT_HINT));
    egui::Grid::new("sv-fp").num_columns(2).show(ui, |ui| {
        kit::body(ui, l.t(tx::THIS_COMPUTER));
        ui.monospace(view.mine.as_str());
        ui.end_row();
        kit::body(ui, l.t(tx::PAIRED_SIBLING));
        ui.monospace(peer.as_deref().unwrap_or(if st.paired {
            vm::format::DASH
        } else {
            l.t(tx::NOT_PAIRED_YET)
        }));
        ui.end_row();
    });
    if app.handle.is_none() {
        kit::secondary(ui, l.t(tx::FINGERPRINTS_LATER));
    }
    if let Some(n) = view.note {
        kit::notice(ui, Notice::Warn, l.t(n));
    } else if !acts.trust_changes && app.handle.is_some() {
        kit::secondary(ui, l.t(tx::TRUST_ONLY_OUTSIDE_CALL));
    }
    ui.horizontal_wrapped(|ui| {
        let forget = view.actions_enabled && st.paired;
        if kit::small_capsule(ui, l.t(Destructive::ForgetPeer.title()), forget).clicked() && forget
        {
            app.request_destructive(Destructive::ForgetPeer);
        }
        let renew = view.actions_enabled;
        if kit::small_capsule(ui, l.t(Destructive::RenewIdentity.title()), renew).clicked() && renew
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
                kit::secondary(ui, k);
                kit::body(ui, v);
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
    kit::secondary(ui, app.lang.t(tx::STATS_HINT));
    rows_grid(ui, "sv-stats", &vm::format::stats_rows(&input, app.lang));
}

fn diag_page(app: &mut SefaApp, ui: &mut egui::Ui) {
    let l = app.lang;
    let state = l.t(vm::connection::state_text(app.status.state));
    kit::body(ui, &fill(l.t(tx::STATUS_LINE), &[("state", state)]));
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
        kit::secondary(ui, l.t(tx::DIAG_PORT_MAPPED_DIFFERS));
    }
    ui.add_space(look::SECTION_GAP);
    kit::strong_text(ui, l.t(tx::HELP_TITLE), look::ROW_TITLE);
    for t in caps::help_texts(CURRENT) {
        kit::body(ui, l.t(*t));
        ui.add_space(4.0);
    }
}
