//! Ekranlar: oda oluştur, davet, SAS onayı, durum, ayarlar. Sahibi: T006/T012.
//!
//! T006 asgari arayüzü: görsel cila yok (T012). Yalnız `ui` içinde çağrılır; pencere
//! gizliyken eframe bunu çağırmaz.

use std::time::Instant;

use eframe::egui::{self, Color32, RichText};
use sv_core::engine::{SessionCommand, SessionState};
use sv_engine::controller::MediaIndicator;

use crate::app::SefaApp;

const WARN: Color32 = Color32::from_rgb(220, 80, 60);

/// Güvenlik duvarı ön açıklaması (ilk dinlemeden önce).
pub const FIREWALL_NOTE: &str = "SefaVoice görüşme için bu bilgisayarda bir UDP portu açar. \
Windows birazdan \"Windows Güvenlik Duvarı bu uygulamanın bazı özelliklerini engelledi\" \
penceresini gösterebilir.\n\n\
• Ev ağınızdaysanız \"Özel ağlar\" işaretliyken \"Erişime izin ver\"e basın.\n\
• \"Ortak ağlar\"ı işaretlemeniz gerekmez.\n\
• İzin vermezseniz karşı taraf size bağlanamayabilir; siz yine de arayabilirsiniz.\n\n\
SefaVoice güvenlik duvarı kuralı eklemez, yönetici izni istemez ve modem ayarlarına dokunmaz.";

pub fn state_text(s: SessionState) -> &'static str {
    match s {
        SessionState::Idle => "Boşta",
        SessionState::Listening => "Oda açık: davet bekleniyor",
        SessionState::Connecting => "Bağlanıyor…",
        SessionState::Authenticating => "Doğrulanıyor…",
        SessionState::ConnectedProvisional => "Bağlandı (eşleşme onayı bekleniyor)",
        SessionState::Connected => "Görüşmede",
        SessionState::Reconnecting => "Yeniden bağlanıyor…",
        SessionState::NewInviteRequired => "Yeni davet gerekli",
    }
}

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

pub fn draw(app: &mut SefaApp, ui: &mut egui::Ui) {
    egui::Frame::central_panel(ui.style()).show(ui, |ui| {
        ui.heading("SefaVoice");
        ui.separator();

        if app.show_firewall_note {
            firewall_note(app, ui);
            return;
        }
        if let Some(e) = app.start_error {
            ui.colored_label(WARN, e);
            ui.separator();
        }

        let st = app.status;
        ui.label(format!("Durum: {}", state_text(st.state)));
        if matches!(
            st.state,
            SessionState::Connected | SessionState::ConnectedProvisional
        ) {
            // Bağlantı modu gerçek bağlantıdan (adres gösterilmez).
            ui.label(sv_engine::session::connection_mode_text(st.mode));
            peer_media(ui, st.peer_muted, st.peer_deafened);
        }
        if let Some((m, is_err)) = app.message {
            if is_err {
                ui.colored_label(WARN, m);
            } else {
                ui.label(m);
            }
        }
        noise_reduction(app, ui);
        ui.separator();

        match st.state {
            SessionState::Idle | SessionState::NewInviteRequired => idle(app, ui),
            SessionState::Listening => listening(app, ui),
            SessionState::Connecting | SessionState::Authenticating => {
                ui.label("Bağlantı kuruluyor. Karşı tarafın uygulaması açık olmalı.");
                response_out(app, ui);
                if ui.button("İptal").clicked() {
                    app.send(SessionCommand::HangUp);
                }
            }
            SessionState::ConnectedProvisional => {
                sas(app, ui);
                ui.separator();
                media(app, ui);
                ui.separator();
                // Yerel onaydan sonra da görünür: onaysız kapanış iz bırakmaz.
                if ui.button("Kapat (eşleşmeden çık)").clicked() {
                    app.send(SessionCommand::HangUp);
                }
                ui.label("Onay 2 dakika içinde tamamlanmazsa bağlantı kendiliğinden kapanır.");
            }
            SessionState::Connected | SessionState::Reconnecting => {
                media(app, ui);
                ui.separator();
                if ui.button("Görüşmeyi kapat").clicked() {
                    app.send(SessionCommand::HangUp);
                }
            }
        }
    });
}

fn firewall_note(app: &mut SefaApp, ui: &mut egui::Ui) {
    ui.label(RichText::new("Başlamadan önce").strong());
    ui.label(FIREWALL_NOTE);
    ui.horizontal(|ui| {
        if ui.button("Anladım, devam et").clicked() {
            app.firewall_note_accepted();
        }
        if ui.button("Vazgeç").clicked() {
            app.firewall_note_declined();
        }
    });
}

fn peer_media(ui: &mut egui::Ui, muted: bool, deafened: bool) {
    let t = match (muted, deafened) {
        (_, true) => "Karşı taraf sesi kapattı (sizi duymuyor).",
        (true, false) => "Karşı tarafın mikrofonu kapalı.",
        (false, false) => "Karşı tarafın mikrofonu açık.",
    };
    ui.label(t);
}

fn idle(app: &mut SefaApp, ui: &mut egui::Ui) {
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

    ui.add_space(8.0);
    ui.separator();
    if app.status.paired || app.handle.is_none() {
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
    }
    if let (Some(_), port) = (app.handle.as_ref(), app.status.local_port) {
        let ip = app
            .lan_ip
            .map_or_else(|| String::from("?"), |ip| ip.to_string());
        ui.label(format!("Bu bilgisayarın adresi: {ip}:{port}"));
    }
    if app.status.paired {
        ui.add_space(8.0);
        if ui.button("Eşleşmeyi sil (eşi unut)").clicked() {
            app.send(SessionCommand::ForgetPeer);
        }
    }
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
                ui.label("Kopyalandı (pano geçmişine ve buluta alınmaz).");
            }
        });
        ui.colored_label(
            WARN,
            "Davet kodu bu bilgisayarın ağ adresini içerir; yalnız kardeşinle paylaş.",
        );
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
    if ui.button("Odayı kapat").clicked() {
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
            ui.label("Kopyalandı (pano geçmişine ve buluta alınmaz).");
        }
    });
    ui.colored_label(
        WARN,
        "Yanıt kodu bu bilgisayarın ağ adresini içerir; yalnız davet sahibine gönderin.",
    );
}

/// "Dış adresimi otomatik bul" (STUN) anahtarı: varsayılan kapalı, kalıcı değil.
fn stun_switch(app: &mut SefaApp, ui: &mut egui::Ui) {
    let before = app.stun_enabled;
    ui.checkbox(&mut app.stun_enabled, "Dış adresimi otomatik bul");
    if app.stun_enabled {
        ui.label("Bu sunucu yalnız dış IP adresinizi ve zamanı görür, ses oradan geçmez.");
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.stun_server)
                .hint_text(sv_net::discovery::stun::DEFAULT_STUN_SERVER)
                .desired_width(260.0),
        );
        if r.lost_focus() {
            app.apply_stun();
        }
    }
    if before != app.stun_enabled {
        app.apply_stun();
    }
}

fn sas(app: &mut SefaApp, ui: &mut egui::Ui) {
    let Some(p) = app.sas.as_ref() else {
        return;
    };
    ui.label(RichText::new("Güvenlik kelimeleri").strong());
    ui.label("Kardeşinizle sesli olarak karşılaştırın. Dört kelime de aynı olmalı.");
    ui.horizontal(|ui| {
        for w in &p.words {
            ui.label(RichText::new(w).size(28.0).strong());
        }
    });
    if p.replaces_pinned {
        ui.colored_label(
            WARN,
            "Dikkat: onaylarsanız şu an kayıtlı olan eşleşmenin yerini bu kişi alır.",
        );
    }
    if p.peer_confirmed {
        ui.label("Karşı taraf kelimeleri onayladı.");
    }
    if p.local_confirmed {
        ui.label("Onayınız gönderildi; karşı tarafın onayı bekleniyor.");
        return;
    }
    let mut decision = None;
    ui.horizontal(|ui| {
        if ui.button("Kelimeler aynı, bu benim kardeşim").clicked() {
            decision = Some(true);
        }
        if ui.button("Kelimeler farklı").clicked() {
            decision = Some(false);
        }
    });
    if let Some(ok) = decision {
        app.confirm_sas(ok);
    }
}

/// "Gürültü azaltma" kutusu (T008): açık = `Hafif` (varsayılan), kapalı = `Ham`.
fn noise_reduction(app: &mut SefaApp, ui: &mut egui::Ui) {
    let mut on = app.noise_reduction;
    if ui
        .checkbox(&mut on, "Gürültü azaltma")
        .on_hover_text(
            "Fan, uğultu ve oda gürültüsünü azaltır. Sesiniz tuhaf gelirse kapatıp deneyin.",
        )
        .changed()
    {
        app.set_noise_reduction(on);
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
    ui.horizontal(|ui| {
        let mute = if st.user_muted {
            "Mikrofonu aç"
        } else {
            "Sustur"
        };
        if ui.button(mute).clicked() {
            app.send(SessionCommand::SetMuted(!st.user_muted));
        }
        let deaf = if st.user_deafened {
            "Sesi aç"
        } else {
            "Sesi kapat (sağırlaştır)"
        };
        if ui.button(deaf).clicked() {
            app.send(SessionCommand::SetDeafened(!st.user_deafened));
        }
    });
    if !st.pipeline_running && st.media_on {
        ui.colored_label(WARN, "Ses aygıtı çalışmıyor.");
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
