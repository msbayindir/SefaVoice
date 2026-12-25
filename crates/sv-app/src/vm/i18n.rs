//! Interface language (T019 step 1): the single table of every text the app shows, in Turkish
//! and English, plus the engine's fixed texts.
//!
//! - **One table:** every user-visible text of `ui.rs`, `app.rs` and the `vm` modules is a
//!   [`Text`] constant here (labels, hints, warnings, confirm dialogs, user-visible
//!   diagnostics). Formatted texts are templates with named `{placeholders}` filled by
//!   [`fill`]; both languages carry the same placeholders (tested).
//! - **Engine texts** (`sv_engine::session::text` and the controller's network error texts)
//!   stay Turkish keys: the engine knows no language. [`engine_text`] turns a key into the text
//!   of the chosen language and build (the macOS trial replaces the texts that name Windows).
//!   Windows + Turkish returns the key itself, byte for byte.
//! - **Language choice:** the setting `ui.language` (`Auto` / `Tr` / `En`); `Auto` follows the
//!   operating system's language read once at start (Windows: display language,
//!   `lang_from_langid`; macOS: preferred language, `lang_from_locale`): Turkish when its
//!   primary language is `tr`, otherwise English. Texts are resolved when drawn, so a change
//!   applies at once, also during a call.
//! - Language-neutral texts stay where they are used: key names that are the same in both
//!   languages (Tab, Enter, Ctrl, F1 …), the product name, code-format hints (`SV1…`) and the
//!   dash for an unmeasured value ([`super::format::DASH`]). The two language names are
//!   endonyms ([`ENDONYM_TR`], [`ENDONYM_EN`]).
//!
//! Nothing here logs; no text contains a code, key or address (addresses are only filled into
//! the one template that shows this computer's own address in the window).

use sv_core::settings::UiLanguage;
use sv_engine::session::text as et;

use super::caps::Caps;

/// Interface language in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    /// Türkçe.
    Tr,
    /// English.
    En,
}

impl Lang {
    /// A text in this language.
    pub const fn t(self, text: Text) -> &'static str {
        text.get(self)
    }
}

/// One text in both languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Text {
    /// Turkish.
    pub tr: &'static str,
    /// English.
    pub en: &'static str,
}

impl Text {
    /// The text in `lang`.
    pub const fn get(self, lang: Lang) -> &'static str {
        match lang {
            Lang::Tr => self.tr,
            Lang::En => self.en,
        }
    }
}

const fn t(tr: &'static str, en: &'static str) -> Text {
    Text { tr, en }
}

/// A message line: an app text, or an engine text resolved for the language and build when
/// drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    /// A text of this table.
    App(Text),
    /// An engine text (Turkish key from `sv_engine`).
    Engine(&'static str),
}

impl Message {
    /// The text to show.
    pub fn get(self, lang: Lang, c: Caps) -> &'static str {
        match self {
            Self::App(t) => t.get(lang),
            Self::Engine(m) => engine_text(lang, c, m),
        }
    }
}

/// Language of a Windows display-language id (`LANGID` from `GetUserDefaultUILanguage`):
/// Turkish when its primary language (`id & 0x3ff`) is `LANG_TURKISH` (0x1f), English
/// otherwise (also for 0 = failure).
#[cfg(any(windows, test))]
pub const fn lang_from_langid(id: u16) -> Lang {
    if id & 0x3ff == 0x1f {
        Lang::Tr
    } else {
        Lang::En
    }
}

/// Language of an operating-system locale name (`tr-TR`, `tr_TR`, `en-US`, `tr` …): Turkish
/// when its primary language subtag is `tr` (any case), English otherwise and when unknown.
/// Used on macOS (preferred languages).
#[cfg(any(target_os = "macos", test))]
pub fn lang_from_locale(locale: Option<&str>) -> Lang {
    let primary = locale
        .map(str::trim)
        .and_then(|l| l.split(['-', '_', '.', '@']).next())
        .unwrap_or("");
    if primary.eq_ignore_ascii_case("tr") {
        Lang::Tr
    } else {
        Lang::En
    }
}

/// Language in use for a setting (`os`: the operating system's language, read at start).
pub const fn resolve(setting: UiLanguage, os: Lang) -> Lang {
    match setting {
        UiLanguage::Auto => os,
        UiLanguage::Tr => Lang::Tr,
        UiLanguage::En => Lang::En,
    }
}

/// Fills `{name}` placeholders of a template. Unknown names stay as written; values are
/// inserted as they are (not scanned again).
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let (before, from_brace) = rest.split_at(start);
        out.push_str(before);
        let after = from_brace.get(1..).unwrap_or("");
        let Some(end) = after.find('}') else {
            out.push_str(from_brace);
            return out;
        };
        let (name, close) = after.split_at(end);
        match args.iter().find(|(n, _)| *n == name) {
            Some((_, v)) => out.push_str(v),
            None => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = close.get(1..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

/// Language name in Turkish (shown as is in both languages).
pub const ENDONYM_TR: &str = "Türkçe";
/// Language name in English (shown as is in both languages).
pub const ENDONYM_EN: &str = "English";

/// Choices of the language picker: setting and label, in display order.
pub const fn language_choices(lang: Lang) -> [(UiLanguage, &'static str); 3] {
    [
        (UiLanguage::Auto, LANG_AUTO.get(lang)),
        (UiLanguage::Tr, ENDONYM_TR),
        (UiLanguage::En, ENDONYM_EN),
    ]
}

// ---------------------------------------------------------------------------
// Window: pages, first-use note, status line
// ---------------------------------------------------------------------------

/// Page tab.
pub const PAGE_CALL: Text = t("Görüşme", "Call");
/// Page tab.
pub const PAGE_SETTINGS: Text = t("Ayarlar", "Settings");
/// T017: heading of the trust part of Settings → Advanced (was a page tab).
pub const PAGE_TRUST: Text = t("Güven", "Trust");
/// T017: heading of the statistics part of Settings → Advanced (was a page tab).
pub const PAGE_STATS: Text = t("İstatistik", "Statistics");
/// T017: heading of the diagnostics part of Settings → Advanced (was a page tab).
pub const PAGE_DIAG: Text = t("Tanılama", "Diagnostics");

/// Title of the first-use note.
pub const BEFORE_YOU_START: Text = t("Başlamadan önce", "Before you start");
/// First-use note: continue.
pub const UNDERSTOOD_CONTINUE: Text = t("Anladım, devam et", "Got it, continue");
/// "Vazgeç" (cancel a question, a key wait, a ringing call).
pub const CANCEL: Text = t("Vazgeç", "Cancel");

/// Firewall note before the first network action (Windows; macOS: [`MAC_FIRST_USE_NOTE`]).
pub const FIREWALL_NOTE: Text = t(
    "SefaVoice görüşme için bu bilgisayarda bir UDP portu açar. Windows birazdan \"Windows Güvenlik \
Duvarı bu uygulamanın bazı özelliklerini engelledi\" penceresini gösterebilir.\n\n• Ev ağındaysan \
\"Özel ağlar\" işaretliyken \"Erişime izin ver\"e bas.\n• \"Ortak ağlar\"ı işaretlemen gerekmez.\n• \
İzin vermezsen karşı taraf sana bağlanamayabilir; sen yine de arayabilirsin.\n\nSefaVoice güvenlik \
duvarı kuralı eklemez, yönetici izni istemez ve modem ayarlarına dokunmaz.",
    "SefaVoice opens a UDP port on this computer for calls. \
Windows may soon show the window \"Windows Defender Firewall has blocked some features of this \
app\".\n\n\
• If you are on your home network, keep \"Private networks\" ticked and click \"Allow access\".\n\
• You do not need to tick \"Public networks\".\n\
• If you do not allow it, the other side may not be able to reach you; you can still call them.\n\n\
SefaVoice adds no firewall rule, asks for no administrator rights and does not touch your router \
settings.",
);

/// macOS: shown before the first network action (the Windows variant is [`FIREWALL_NOTE`]).
/// macOS asks for the microphone and — for calls on the same network — the Local Network
/// permission; neither is granted or changed by SefaVoice itself.
pub const MAC_FIRST_USE_NOTE: Text = t(
    "SefaVoice görüşme için bu bilgisayarda bir UDP portu açar. macOS birazdan izin sorabilir:\n\n• \
\"SefaVoice mikrofona erişmek istiyor\": görüşme için \"İzin Ver\"e bas.\n• \"SefaVoice yerel \
ağınızdaki aygıtları bulmak ve onlara bağlanmak istiyor\": aynı evdeki ağda görüşeceksen \"İzin \
Ver\"e bas.\n• Güvenlik duvarı açıksa gelen bağlantılar için izin isteyebilir: \"İzin Ver\".\n\nBu \
deneme sürümü imzasız olduğu için bu sorular her yeni sürümde yeniden gelebilir. SefaVoice güvenlik \
duvarı kuralı eklemez, yönetici izni istemez ve modem ayarlarına dokunmaz.",
    "SefaVoice opens a UDP port on this computer for \
calls. macOS may soon ask for permission:\n\n\
• \"SefaVoice would like to access the microphone\": click \"Allow\" to make calls.\n\
• \"SefaVoice would like to find and connect to devices on your local network\": click \
\"Allow\" if you will call on the same home network.\n\
• If the firewall is on, it may ask about incoming connections: \"Allow\".\n\n\
This trial build is unsigned, so these questions may come back with every new version. \
SefaVoice adds no firewall rule, asks for no administrator rights and does not touch your \
router settings.",
);

/// Status line (`{state}`: a `STATE_*` text). T017: shown under Settings → Advanced →
/// Diagnostics (the main screen shows one job per state instead).
pub const STATUS_LINE: Text = t("Durum: {state}", "Status: {state}");
/// Push-to-talk key held.
pub const PTT_HELD: Text = t(
    "Bas-konuş: tuş basılı — sesin gidiyor",
    "Push-to-talk: key held — your voice is being sent",
);
/// Push-to-talk key released.
pub const PTT_RELEASED: Text = t(
    "Bas-konuş: tuş bırakıldı — sesin gitmiyor",
    "Push-to-talk: key released — your voice is not being sent",
);
/// The other side deafened.
pub const PEER_DEAFENED: Text = t(
    "Karşı taraf sesi kapattı (seni duymuyor).",
    "The other side turned their sound off (they cannot hear you).",
);
/// The other side muted.
pub const PEER_MUTED: Text = t(
    "Karşı tarafın mikrofonu kapalı.",
    "The other side's microphone is off.",
);
/// The other side's microphone is on.
pub const PEER_MIC_ON: Text = t(
    "Karşı tarafın mikrofonu açık.",
    "The other side's microphone is on.",
);

// ---------------------------------------------------------------------------
// Call page
// ---------------------------------------------------------------------------

/// This computer's own address, shown in the window only (`{ip}`, `{port}`).
pub const THIS_ADDRESS: Text = t(
    "Bu bilgisayarın adresi: {ip}:{port}",
    "This computer's address: {ip}:{port}",
);
/// While connecting.
pub const CONNECTING_HINT: Text = t(
    "Bağlantı kuruluyor. Karşı tarafın uygulaması açık olmalı.",
    "Connecting. The app must be open on the other side.",
);
/// Under the safety words.
pub const SAS_TIMEOUT_HINT: Text = t(
    "Onay 2 dakika içinde tamamlanmazsa bağlantı kendiliğinden kapanır.",
    "If the confirmation is not completed within 2 minutes, the connection closes by itself.",
);
/// Retry while reconnecting.
pub const RETRY_NOW: Text = t("Şimdi yeniden dene", "Retry now");
/// Hang up while the pairing is not confirmed.
pub const HANGUP_PROVISIONAL: Text = t("Kapat (eşleşmeden çık)", "Close (leave without pairing)");
/// Hang up a call (T017: the big red button of the call screen).
pub const HANGUP: Text = t("Bitir", "End call");
/// T017: wizard step 1 of the inviting side (starts the room that makes the invite code).
pub const CREATE_ROOM: Text = t("Davet kodu oluştur", "Create invite code");
/// Hint of the optional internet address field (Settings → Advanced).
pub const INTERNET_ADDR_HINT: Text = t(
    "İnternet adresi (ayrı evlerdeyseniz; modeminin dış IP'si, istersen adres:port)",
    "Internet address (if you live apart: your router's outside IP, optionally address:port)",
);
/// T017: the one join button: uses the typed code, or pastes it from the clipboard first.
pub const JOIN: Text = t(
    "Davet kodunu yapıştır ve katıl",
    "Paste the invite code and join",
);
/// Hint of the other side's address field.
pub const PEER_ADDR_HINT: Text = t(
    "Karşı tarafın adresi (isteğe bağlı), ör. 192.168.1.20:47820",
    "Other side's address (optional), e.g. 192.168.1.20:47820",
);
/// Call button.
pub const CALL: Text = t("Ara", "Call");
/// Paired call: a stored address exists (never shown itself).
pub const STORED_ADDRESS_YES: Text = t(
    "Kayıtlı adres var: ikiniz de adres yazmadan \"Ara\"ya basabilirsiniz. Adres yazarsan yazdığın \
adres kullanılır.",
    "A saved address exists: you can both press \"Call\" without typing an address. If you \
type an address, the typed one is used.",
);
/// Paired call: no stored address.
pub const STORED_ADDRESS_NO: Text = t(
    "İkiniz de \"Ara\"ya basın. Adres bilinmiyorsa biriniz diğerinin aşağıdaki \
adresini girsin.",
    "Both of you press \"Call\". If the address is not known, one of you enters the other's \
address shown below.",
);
/// Create an address code.
pub const CREATE_ADDRESS_CODE: Text = t("Adres kodu oluştur", "Create address code");
/// Copy the address code.
pub const COPY_ADDRESS_CODE: Text = t("Adres kodunu kopyala", "Copy address code");
/// T017 (T019-D4): the one address-code button: uses the typed code, or pastes it from the
/// clipboard first (the separate "paste" button is gone).
pub const USE_ADDRESS_CODE: Text = t("Adres kodunu yapıştır", "Paste address code");
/// Invite ready.
pub const INVITE_READY: Text = t(
    "Davet kodu hazır. Kodu yalnız arkadaşına gönder: 5 dakika geçerli ve tek kullanımlık.",
    "The invite code is ready. Send it only to your friend: it is valid for 5 minutes and \
works once.",
);
/// Copy the invite.
pub const COPY_INVITE: Text = t("Daveti kopyala", "Copy invite");
/// Invite being prepared.
pub const INVITE_PREPARING: Text = t("Davet hazırlanıyor…", "Preparing the invite…");
/// Host: paste the reply code.
pub const RESPONSE_PROMPT: Text = t(
    "Karşı taraf sana bir yanıt kodu gönderdiyse buraya yapıştır:",
    "If the other side sent you a reply code, paste it here:",
);
/// Host: the one reply-code button (uses the typed code, or pastes it from the clipboard
/// first; T017).
pub const ENTER_RESPONSE: Text = t("Yanıt kodunu yapıştır", "Paste reply code");
/// Close the room.
pub const CLOSE_ROOM: Text = t("Daveti iptal et", "Cancel the invite");
/// Joiner: send the reply code back.
pub const RESPONSE_OUT_HINT: Text = t(
    "Karşı tarafa doğrudan ulaşılamazsa: aşağıdaki yanıt kodunu davet sahibine gönder; o \
yapıştırınca bağlantı iki yönden denenir.",
    "If the other side cannot be reached directly: send the reply code below to the person \
who invited you; once they paste it, the connection is tried from both sides.",
);
/// Copy the reply code.
pub const COPY_RESPONSE: Text = t("Yanıt kodunu kopyala", "Copy reply code");
/// Warning next to the reply code.
pub const RESPONSE_HAS_ADDRESS: Text = t(
    "Yanıt kodu bu bilgisayarın ağ adresini içerir; yalnız davet sahibine gönder.",
    "The reply code contains this computer's network address; send it only to the person who \
invited you.",
);
/// STUN checkbox (Settings → Connection). T017: "(STUN)" moved to the server field under
/// Advanced; the name stays as other texts quote it.
pub const STUN_LABEL: Text = t(
    "Dış adresimi otomatik bul",
    "Find my outside address automatically",
);
/// T024: IPv6 switch (Settings → Connection).
pub const IPV6_LABEL: Text = t(
    "IPv6 ile de bağlanmayı dene",
    "Also try connecting over IPv6",
);
/// T024: what the switch does, in full under it.
pub const IPV6_EXPLAIN: Text = t(
    "Yalnız ikinizin internetinde de IPv6 varsa işe yarar. Açıkken oluşturduğun kodlar bu \
bilgisayarın IPv6 adresini de içerir. Bunun için hiçbir sunucuya soru sorulmaz. Değişiklik, \
uygulama yeniden açılınca geçerli olur.",
    "It only helps if both of you have IPv6 on your internet connection. While it is on, the \
codes you create also contain this computer's IPv6 address. No server is asked for this. The \
change applies when the app is opened again.",
);
/// T024 status line: the session has no IPv6 (switch off when it started).
pub const IPV6_STATUS_OFF: Text = t("IPv6 şu an kapalı.", "IPv6 is off right now.");
/// T024 status line and address refusal: wanted, but the socket could not be opened (no IPv6, or
/// for example the port is taken).
pub const IPV6_STATUS_UNAVAILABLE: Text = t(
    "IPv6 bu bilgisayarda açılamadı; bağlantı eskisi gibi çalışır.",
    "IPv6 could not be opened on this computer; connections work as before.",
);
/// T024: an IPv6 address was typed after turning IPv6 on, before the app was opened again.
pub const IPV6_AFTER_RESTART: Text = t(
    "IPv6'yı açtın ama henüz geçerli değil. IPv6 adresi girebilmek için uygulamayı kapatıp yeniden aç.",
    "You turned IPv6 on, but it does not apply yet. To enter an IPv6 address, close and open the app again.",
);
/// T024 status line: open (says nothing about whether the internet connection has IPv6).
pub const IPV6_STATUS_ON: Text = t("IPv6 şu an açık.", "IPv6 is on right now.");
/// Safety words not ready yet.
pub const SAS_PREPARING: Text = t(
    "Güvenlik kelimeleri hazırlanıyor…",
    "Preparing the safety words…",
);
/// Safety words title.
pub const SAS_TITLE: Text = t("Güvenlik kelimeleri", "Safety words");
/// How to compare the safety words.
pub const SAS_COMPARE: Text = t(
    "Arkadaşınla sesli olarak karşılaştır. Dört kelime de aynı olmalı.",
    "Compare them with your friend BY VOICE (read them aloud). All four words must be the \
same.",
);
/// Confirming replaces the saved pairing.
pub const SAS_REPLACES: Text = t(
    "Dikkat: onaylarsan şu an kayıtlı olan eşleşmenin yerini bu kişi alır.",
    "Careful: if you confirm, this person replaces the pairing that is saved now.",
);
/// The other side confirmed.
pub const SAS_PEER_CONFIRMED: Text = t(
    "Karşı taraf kelimeleri onayladı.",
    "The other side confirmed the words.",
);
/// Same words.
pub const SAS_SAME: Text = t(
    "Kelimeler aynı, bu benim arkadaşım",
    "Same words, this is my friend",
);
/// Different words.
pub const SAS_DIFFERENT: Text = t("Kelimeler farklı", "The words are different");
/// T022: the in-window hold-to-talk button on the words screen.
pub const TALK_HOLD: Text = t("Basılı tut, konuş", "Hold to talk");
/// T022: the microphone is off until the words are confirmed (button not held).
pub const TALK_OFF_HINT: Text = t(
    "Mikrofonun kapalı. Kelimeleri okumak için düğmeyi basılı tut.",
    "Your microphone is off. Hold the button to read the words aloud.",
);
/// T022: the button is held and the microphone is really on.
pub const TALK_ON: Text = t(
    "Mikrofonun açık. Onaylayana kadar yalnız kelimeleri söyle.",
    "Your microphone is on. Until you confirm, say only the words.",
);
/// T022: the app turned the microphone off by itself after 30 seconds of holding.
pub const TALK_TIME_UP: Text = t(
    "Mikrofon 30 saniye sonra kendiliğinden kapandı. Konuşmak için düğmeyi bırakıp yeniden \
bas.",
    "The microphone turned off by itself after 30 seconds. To talk, let go of the button and \
press it again.",
);
/// T022: the user muted, so the button does nothing.
pub const TALK_MUTED_NOTE: Text = t(
    "Mikrofonunu kapattın; düğme çalışmaz. Önce aşağıdan mikrofonu aç.",
    "You muted your microphone, so the button does nothing. Unmute it below first.",
);
/// T022: the user turned the sound off, so the button does nothing.
pub const TALK_DEAFENED_NOTE: Text = t(
    "Sesi kapattın; düğme çalışmaz ve arkadaşını duymazsın. Önce aşağıdan sesi aç.",
    "You turned the sound off, so the button does nothing and you cannot hear your friend. \
Turn the sound on below first.",
);
/// T022: the push-to-talk key does not open the microphone on the words screen.
pub const TALK_PTT_KEY_NOTE: Text = t(
    "Bas-konuş tuşun bu ekranda çalışmaz; bu düğmeyi kullan.",
    "Your push-to-talk key does not work on this screen; use this button.",
);
/// T022: what happens after both confirmations.
pub const TALK_AFTER: Text = t(
    "Sen ve arkadaşın onaylayınca mikrofonun her zamanki ayarınla çalışır.",
    "Once you both confirm, your microphone works with your usual setting.",
);
/// Microphone muted (applied).
pub const MIC_STATE_OFF: Text = t("Mikrofon: KAPALI", "Microphone: OFF");
/// Microphone on (applied).
pub const MIC_STATE_ON: Text = t("Mikrofon: açık", "Microphone: on");
/// Mute being applied.
pub const MIC_STATE_APPLYING: Text = t("Mikrofon: uygulanıyor…", "Microphone: applying…");
/// Mute not confirmed.
pub const MUTE_UNCONFIRMED: Text = t(
    "Susturma doğrulanamadı! Mikrofonun açık olabilir.",
    "Mute could not be confirmed! Your microphone may be on.",
);
/// Deafened (applied).
pub const DEAFENED_STATE: Text = t(
    "Ses: KAPALI (karşı tarafı duymuyorsun)",
    "Sound: OFF (you cannot hear the other side)",
);
/// Unmute button.
pub const UNMUTE: Text = t("Mikrofonu aç", "Unmute");
/// Mute button (also the tray menu's mute item). T017: says what it does.
pub const MUTE: Text = t("Mikrofonu kapat", "Mute microphone");
/// Undeafen button.
pub const UNDEAFEN: Text = t("Sesi aç", "Sound on");
/// Deafen button.
pub const DEAFEN: Text = t("Sesi kapat", "Sound off");
/// The audio pipeline does not run during a call. T017: says what to do.
pub const AUDIO_DEVICE_NOT_RUNNING: Text = t(
    "Ses aygıtı çalışmıyor. Mikrofonun ve kulaklığın bağlı olduğunu kontrol et; düzelmezse \
görüşmeyi bitirip yeniden ara.",
    "The audio device is not working. Check that the microphone and headphones are connected; \
if it does not recover, end the call and call again.",
);

// ---------------------------------------------------------------------------
// Microphone test (`vm::mic_test`)
// ---------------------------------------------------------------------------

/// Title.
pub const MIC_TEST_TITLE: Text = t("Mikrofon testi", "Microphone test");
/// Hear-yourself checkbox.
pub const LOOPBACK_LABEL: Text = t(
    "Kendimi duy (sesimi kulaklıktan dinlet)",
    "Hear myself (play my voice in the headphones)",
);
/// Stop button.
pub const STOP_TEST: Text = t("Testi durdur", "Stop test");
/// Start button.
pub const START_TEST: Text = t("Mikrofonu test et", "Test microphone");
/// Countdown (`{secs}`).
pub const TIME_LEFT: Text = t("Kalan: {secs} sn", "Time left: {secs} s");
/// Shown with the test controls.
pub const PRIVACY_NOTE: Text = t(
    "Test yalnız bu bilgisayarda çalışır: ses kaydedilmez, diske \
yazılmaz ve hiçbir yere gönderilmez. En çok 10 saniye sürer.",
    "The test runs only on this computer: nothing is recorded, written to disk or sent \
anywhere. It lasts at most 10 seconds.",
);
/// Hear-yourself hint (feedback with speakers).
pub const LOOPBACK_HINT: Text = t(
    "Kendini duymak için kulaklık tak. Hoparlörle denersen ses mikrofona geri döner ve çınlama \
yapabilir.",
    "Wear headphones to hear yourself. With speakers, the sound goes back into the microphone \
and may ring.",
);
/// A/B hint.
pub const AB_HINT: Text = t(
    "Karşılaştırma (yalnız bu test için; ayarın değişmez):",
    "Compare (for this test only; your setting does not change):",
);
/// The test cannot start because a call is on.
pub const BLOCKED_IN_CALL: Text = t(
    "Görüşme sürerken mikrofon testi yapılamaz.",
    "The microphone test is not possible during a call.",
);
/// Test phase.
pub const PHASE_STARTING: Text = t("Mikrofon açılıyor…", "Opening the microphone…");
/// Test phase.
pub const PHASE_RUNNING: Text = t(
    "Test sürüyor. Bir şeyler söyle.",
    "The test is running. Say something.",
);
/// Test phase.
pub const PHASE_TIME_UP: Text = t(
    "Test bitti (10 saniye doldu).",
    "The test is over (10 seconds are up).",
);
/// Test phase.
pub const PHASE_STOPPED: Text = t("Test durduruldu.", "The test was stopped.");
/// Test phase.
pub const PHASE_NO_BACKEND: Text = t(
    "Ses sistemi başlatılamadı. Uygulamayı yeniden açmayı dene.",
    "The audio system could not start. Try opening the app again.",
);
/// Test phase. T017: says what to do.
pub const PHASE_FAILED: Text = t(
    "Test sırasında ses cihazı hata verdi. Cihazın bağlı olduğunu kontrol edip testi yeniden \
başlat.",
    "The audio device reported an error during the test. Check that the device is connected and \
start the test again.",
);
/// The microphone could not be opened (Windows).
pub const CAPTURE_FAILED_WINDOWS: Text = t(
    "Mikrofon açılamadı. Seçili mikrofonun takılı olduğunu ve Windows gizlilik ayarlarında mikrofon \
iznini kontrol et.",
    "The microphone could not be opened. Check that the selected microphone is plugged in and \
that microphone access is allowed in the Windows privacy settings.",
);
/// The microphone could not be opened (macOS trial, T015-B). The first open can fail or time
/// out while the macOS permission prompt is still on screen.
pub const CAPTURE_FAILED_MAC: Text = t(
    "Mikrofon açılamadı. macOS mikrofon izni sorduysa \"İzin Ver\"e bas ve testi yeniden dene. İzni \
daha önce reddettiysen Sistem Ayarları → Gizlilik ve Güvenlik → Mikrofon bölümünde SefaVoice'u aç, \
sonra yeniden dene. Seçili mikrofonun takılı olduğunu da kontrol et.",
    "The microphone could not be opened. If macOS asked for microphone access, click \"Allow\" \
and try the test again. If you refused it before, turn SefaVoice on under System Settings → \
Privacy & Security → Microphone, then try again. Also check that the selected microphone is \
plugged in.",
);
/// The output could not be opened (level only).
pub const NO_LOOPBACK: Text = t(
    "Kulaklık/hoparlör açılamadı; yalnız mikrofon seviyesi gösteriliyor.",
    "The headphones/speakers could not be opened; only the microphone level is shown.",
);

// ---------------------------------------------------------------------------
// Level meters (`vm::meter`)
// ---------------------------------------------------------------------------

/// My meter: muted.
pub const METER_ME_MUTED: Text = t(
    "Sesin: mikrofon kapalı, ses gitmiyor",
    "You: microphone off, nothing is sent",
);
/// My meter: speech while the push-to-talk key is released.
pub const METER_ME_BLOCKED: Text = t(
    "Sesin: ses var ama gitmiyor (bas-konuş tuşu bırakıldı)",
    "You: sound detected but not sent (push-to-talk key released)",
);
/// My meter: talking.
pub const METER_ME_TALKING: Text = t("Sesin: konuşuyorsun", "You: talking");
/// My meter: silent.
pub const METER_ME_SILENT: Text = t("Sesin: sessiz", "You: silent");
/// Friend's meter: talking.
pub const METER_PEER_TALKING: Text = t("Arkadaşın: konuşuyor", "Your friend: talking");
/// Friend's meter: silent.
pub const METER_PEER_SILENT: Text = t("Arkadaşın: sessiz", "Your friend: silent");
/// Microphone test: sound.
pub const METER_TEST_SOUND: Text = t("Mikrofon: ses algılanıyor", "Microphone: sound detected");
/// Microphone test: silent.
pub const METER_TEST_SILENT: Text = t(
    "Mikrofon: sessiz (konuş ya da mikrofonu kontrol et)",
    "Microphone: silent (speak, or check the microphone)",
);

// ---------------------------------------------------------------------------
// Settings page (`vm::settings`, `vm::devices`, `vm::hotkey`)
// ---------------------------------------------------------------------------

/// T017: Settings group "Ses" (devices, noise reduction, microphone test).
pub const SECTION_SOUND: Text = t("Ses", "Sound");
/// Sub-title in the sound group.
pub const SECTION_DEVICES: Text = t("Ses cihazları", "Audio devices");
/// Sub-title in the sound group.
pub const SECTION_QUALITY: Text = t("Giden ses kalitesi", "Outgoing voice quality");
/// Settings group: push-to-talk and shortcut keys.
pub const SECTION_KEYS: Text = t("Bas-konuş ve kısayollar", "Push-to-talk and shortcuts");
/// T017: Settings group "Bağlantı" (outside-address consent, stay ready). Other texts name it.
pub const SECTION_NETWORK: Text = t("Bağlantı", "Connection");
/// T017: Settings group "Genel" (language, tray, start with the system).
pub const SECTION_WINDOW: Text = t("Genel", "General");
/// T017: the collapsed Settings group for technical details (addresses, port, server, trust,
/// statistics, diagnostics).
pub const SECTION_ADVANCED: Text = t("Gelişmiş", "Advanced");
/// T017: sub-title under Advanced.
pub const SECTION_ADDRESSES: Text = t("Adresler ve port", "Addresses and port");
/// T017: label of the STUN server field (Advanced only).
pub const STUN_SERVER_LABEL: Text = t(
    "Adres bulma sunucusu (STUN):",
    "Address-finding server (STUN):",
);
/// Language picker label (both languages, so it can be found in either).
pub const LANGUAGE_LABEL: Text = t("Dil / Language", "Language / Dil");
/// Language picker: follow the operating system.
pub const LANG_AUTO: Text = t("Otomatik (sistem dili)", "Automatic (system language)");
/// Adaptation checkbox.
pub const ADAPTIVE_LABEL: Text = t(
    "Ağa göre uyarla (kayıp artınca bitrate ve kayıp korumasını ayarla)",
    "Adapt to the network (adjust the bitrate and loss protection when loss rises)",
);
/// Port field label.
pub const PORT_LABEL: Text = t("Port (boş = 47820):", "Port (empty = 47820):");
/// No UPnP.
pub const NO_UPNP: Text = t(
    "Modem port yönlendirme (UPnP) yoktur.",
    "There is no router port forwarding (UPnP).",
);
/// Tray checkbox.
pub const CLOSE_TO_TRAY_LABEL: Text = t(
    "Kapatınca simge durumuna (tepsiye) küçült",
    "Minimize to the tray when closed",
);
/// Tray checkbox.
pub const START_HIDDEN_LABEL: Text = t("Tepside gizli başla", "Start hidden in the tray");
/// Hide now.
pub const HIDE_NOW: Text = t("Şimdi tepsiye küçült", "Minimize to the tray now");
/// Device row label.
pub const MIC_LABEL: Text = t("Mikrofon", "Microphone");
/// Device row label.
pub const SPEAKER_LABEL: Text = t("Kulaklık/hoparlör", "Headphones/speakers");
/// Device list button.
pub const REFRESH_DEVICES: Text = t("Cihazları yenile", "Refresh devices");
/// Device list button.
pub const LIST_DEVICES: Text = t("Cihazları listele", "List devices");
/// Listing in progress.
pub const LISTING: Text = t("Listeleniyor…", "Listing…");
/// Listing failed. T017: says what to do.
pub const DEVICES_FAILED: Text = t(
    "Cihazlar listelenemedi. Cihazların bağlı olduğunu kontrol edip yeniden dene.",
    "The devices could not be listed. Check that they are connected and try again.",
);
/// Push-to-talk checkbox.
pub const PTT_LABEL: Text = t(
    "Bas-konuş (tuşa basılıyken konuş)",
    "Push-to-talk (talk while the key is held)",
);
/// No key set.
pub const KEY_UNASSIGNED: Text = t("atanmadı", "not set");
/// Waiting for a key.
pub const PRESS_A_KEY: Text = t(
    "Bir tuşa ya da fare yan tuşuna bas (Esc: vazgeç)…",
    "Press a key or a mouse side button (Esc: cancel)…",
);
/// Assign a key.
pub const ASSIGN_KEY: Text = t("Tuş ata", "Set key");
/// Remove a key.
pub const REMOVE_KEY: Text = t("Kaldır", "Remove");

/// Mode name.
pub const MODE_RAW_LABEL: Text = t("Ham (işlem yok)", "Raw (no processing)");
/// Mode name.
pub const MODE_STRONG_LABEL: Text = t(
    "Güçlü (klavye ve fare sesini de kısar)",
    "Strong (also lowers keyboard and mouse sounds)",
);
/// Mode name.
pub const MODE_LIGHT_LABEL: Text = t("Hafif (gürültü azaltma)", "Light (noise reduction)");
/// Mode explanation.
pub const MODE_RAW_HINT: Text = t(
    "Sesin hiç işlenmeden gider. Sesin tuhaf gelirse bunu dene.",
    "Your voice is sent without any processing. Try this if your voice sounds odd.",
);
/// Mode explanation (T008-B1: every measured caveat is stated).
pub const MODE_STRONG_HINT: Text = t(
    "Konuşmadığın anlarda klavye, fare ve arka plan seslerini kısar (tamamen yok etmez). Konuşurken \
basılan tuşlar yine duyulabilir. 's', 'f', 'p', 't' gibi seslerle ya da çok alçak sesle başlayan \
kelimelerin ilk anı kısılabilir; uzun süren sesler (sürükleme, hışırtı) yalnızca biraz kısılır. \
Sesin karşıya yaklaşık 10 ms daha geç gider.",
    "Lowers keyboard, mouse and background sounds while you are not speaking (it does not \
remove them completely). Keys pressed while you speak can still be heard. The first moment of \
words that start with sounds like 's', 'f', 'p', 't', or very quietly, may be lowered; long \
sounds (dragging, rustling) are only lowered a little. Your voice reaches the other side about \
10 ms later.",
);
/// Mode explanation.
pub const MODE_LIGHT_HINT: Text = t(
    "Fan, uğultu ve oda gürültüsünü azaltır (önerilen).",
    "Reduces fan, hum and room noise (recommended).",
);
/// Mode name (T025).
pub const MODE_HIGH_LABEL: Text = t("Yüksek (yapay zekâ)", "High (AI)");
/// Mode explanation (T025: what it does, its limits, its delay compared with `Hafif`).
pub const MODE_HIGH_HINT: Text = t(
    "Arka plan seslerini yapay zekâ ile kısar; konuşmadığın anlarda klavye ve gıcırtı gibi sesleri \
Güçlü'den daha çok kısar. Konuşurken araya giren sesleri (özellikle fare tıkını) tam silmez. \
İşlemciyi daha çok kullanır; bilgisayarın yetişemezse kendiliğinden Hafif'e geçer. Sesin karşıya \
Hafif'e göre yaklaşık 43 ms daha geç gider.",
    "Lowers background sounds with AI; while you are not speaking it lowers sounds like typing \
and creaking more than Strong does. It does not fully remove sounds that happen while you speak \
(mouse clicks in particular). It uses more of the processor; if your computer cannot keep up, it \
switches to Light by itself. Your voice reaches the other side about 43 ms later than with Light.",
);
/// Not available yet (disabled).
pub const NOT_YET_ECHO: Text = t(
    "Yankı giderme (\"hoparlör kullanıyorum\") — henüz yok",
    "Echo cancellation (\"I use speakers\") — not available yet",
);
/// Not available yet (disabled).
pub const NOT_YET_RX: Text = t(
    "Gelen sesi işleme — henüz yok",
    "Processing of incoming audio — not available yet",
);

/// T016-B "Hazır bekle" switch label.
pub const STANDBY_LABEL: Text = t("Hazır bekle", "Stay ready for calls");
/// T016-B explanation under the switch (user-approved Turkish wording, 2026-12-14).
pub const STANDBY_EXPLAIN: Text = t(
    "Açıkken, uygulama açık olduğu sürece eşleştiğin kişinin aramasını bekler ve bağlantı yolunu \
açık tutmak için 20 saniyede bir çok küçük bir paket gönderir. Arama gelince çalar; sen kabul \
etmeden ses başlamaz. 'Dış adresimi otomatik bul' da açıksa, uygulama hazır beklemeye başlarken ve \
ağın ya da bağlantın değiştiğinde (ör. uykudan dönüşte) dış adresini o sunucuya sorar. Karşı \
tarafta da güncel sürüm olmalı. Kapalıyken ikinizin de 'Ara'ya basması gerekir.",
    "When on, the app waits for a call from the person you paired with for as long as it is \
open, and sends a very small packet every 20 seconds to keep the connection path open. A call \
rings; no audio starts until you accept. If 'Find my outside address automatically' is also on, \
the app asks the address-finding server (STUN) for your outside address when it starts \
standing by and when your network or connection changes (e.g. after waking from sleep). The \
other side needs the current version too. When off, you both have to press 'Call'.",
);
/// T016-C (T016B-D7): macOS variant of [`STANDBY_EXPLAIN`] without the network-change/wake
/// sentence (the macOS trial gets no such notifications, ADR-011).
pub const STANDBY_EXPLAIN_MAC: Text = t(
    "Açıkken, uygulama açık olduğu sürece eşleştiğin kişinin aramasını bekler ve bağlantı yolunu \
açık tutmak için 20 saniyede bir çok küçük bir paket gönderir. Arama gelince çalar; sen kabul \
etmeden ses başlamaz. 'Dış adresimi otomatik bul' da açıksa, uygulama hazır beklemeye başlarken dış \
adresini o sunucuya sorar. Karşı tarafta da güncel sürüm olmalı. Kapalıyken ikinizin de 'Ara'ya \
basması gerekir.",
    "When on, the app waits for a call from the person you paired with for as long as it is \
open, and sends a very small packet every 20 seconds to keep the connection path open. A call \
rings; no audio starts until you accept. If 'Find my outside address automatically' is also on, \
the app asks the address-finding server (STUN) for your outside address when it starts \
standing by. The other side needs the current version too. When off, you both have to press \
'Call'.",
);

/// Load note: values corrected.
pub const LOAD_SANITIZED: Text = t(
    "Ayar dosyasındaki bazı değerler geçersizdi ve düzeltildi (ör. aynı tuş iki işe atanmıştı). \
Bas-konuş ve kısayol ayarlarını kontrol et.",
    "Some values in the settings file were invalid and were corrected (e.g. the same key was \
set for two things). Check your push-to-talk and shortcut settings.",
);
/// Load note: unknown noise reduction mode.
pub const LOAD_NS_RESET: Text = t(
    "Kayıtlı gürültü azaltma ayarı tanınmadı; Hafif kullanılıyor. Ayarlar'dan yeniden seçebilirsin.",
    "The saved noise reduction setting was not recognized; Light is used. You can choose again \
in Settings.",
);
/// Load note: file from a newer version.
pub const LOAD_TOO_NEW: Text = t(
    "Ayar dosyası bu sürümden daha yeni bir SefaVoice ile yazılmış. Varsayılan ayarlar \
kullanılıyor: bas-konuş ve kısayollar kapalı, mikrofonun sürekli açık. Dosyaya dokunulmaz; burada \
yaptığın değişiklikler kaydedilmez.",
    "The settings file was written by a newer SefaVoice. Default settings are used: \
push-to-talk and shortcuts are off, your microphone is always on. The file is not touched; \
changes you make here are not saved.",
);
/// Load note: damaged file.
pub const LOAD_INVALID: Text = t(
    "Ayar dosyası bozuk olduğu için okunamadı. Varsayılan ayarlar kullanılıyor: bas-konuş ve \
kısayollar kapalı, mikrofonun sürekli açık. Bir ayarı değiştirdiğinde eski dosya \
\"settings.toml.invalid\" adıyla saklanır.",
    "The settings file is damaged and could not be read. Default settings are used: \
push-to-talk and shortcuts are off, your microphone is always on. When you change a setting, \
the old file is kept as \"settings.toml.invalid\".",
);
/// Load note: file not accessible.
pub const LOAD_UNREADABLE: Text = t(
    "Ayar dosyasına erişilemedi. Varsayılan ayarlar kullanılıyor: bas-konuş ve kısayollar kapalı, \
mikrofonun sürekli açık. Bu çalıştırmada değişiklikler kaydedilmez.",
    "The settings file could not be accessed. Default settings are used: push-to-talk and \
shortcuts are off, your microphone is always on. Changes are not saved in this run.",
);
/// Changes cannot be saved in this run.
pub const SAVE_BLOCKED: Text = t(
    "Bu çalıştırmada ayar değişiklikleri kaydedilmez (yalnız şimdilik geçerli).",
    "Setting changes are not saved in this run (they apply only for now).",
);
/// Listening-port field error.
pub const PORT_INVALID: Text = t(
    "Port 1 ile 65535 arasında bir sayı olmalı. Boş bırakırsan 47820 kullanılır.",
    "The port must be a number from 1 to 65535. If you leave it empty, 47820 is used.",
);
/// Applies at the next start.
pub const RESTART_NOTE: Text = t(
    "Bu değişiklik uygulama yeniden açılınca geçerli olur.",
    "This change applies when the app is opened again.",
);
/// "Start with Windows" checkbox label (T012-E).
pub const AUTOSTART_LABEL: Text = t(
    "Windows açılınca SefaVoice'u başlat",
    "Start SefaVoice when Windows starts",
);
/// macOS: the "start at login" label (disabled).
pub const AUTOSTART_LABEL_MAC: Text = t(
    "Oturum açılınca SefaVoice'u başlat",
    "Start SefaVoice when I log in",
);
/// The registry entry starts a SefaVoice in another folder (moved portable copy).
pub const AUTOSTART_OTHER: Text = t(
    "Windows başka bir klasördeki SefaVoice'u başlatıyor. Bu kopyanın başlaması için kutuyu \
kaldırıp yeniden işaretle.",
    "Windows starts a SefaVoice in another folder. To start this copy instead, untick the box \
and tick it again.",
);
/// The registry state could not be read.
pub const AUTOSTART_UNREADABLE: Text = t(
    "Windows ile başlatma ayarı okunamadı.",
    "The start-with-Windows setting could not be read.",
);
/// The user's last change could not be written (T012E-D6).
pub const AUTOSTART_CHANGE_FAILED: Text = t(
    "Windows ile başlatma ayarı değiştirilemedi. Kutu şu anki gerçek durumu gösteriyor; yeniden \
deneyebilirsin.",
    "The start-with-Windows setting could not be changed. The box shows the real current \
state; you can try again.",
);
/// Explains the checkbox (no system-wide change).
pub const AUTOSTART_HINT: Text = t(
    "Yalnız senin Windows hesabın için geçerlidir; yönetici izni gerekmez. Kutuyu kaldırınca kayıt \
silinir.",
    "Applies only to your own Windows account; no administrator rights are needed. Unticking \
the box removes the entry.",
);
/// STUN consent text (T016-A: off by default; saved; withdrawn by unticking). T019 fix 1:
/// also names the standby queries (Windows: standby start and network change; macOS:
/// [`STUN_CONSENT_MAC`], standby start only).
pub const STUN_CONSENT: Text = t(
    "Açarsan davet kodu oluştururken, davete katılırken, arkadaşını ararken ya da adres kodu \
oluştururken {server} sunucusuna tek bir istek gönderilir. 'Hazır bekle' de açıksa, hazır beklemeye \
başlarken ve ağın ya da bağlantın değiştiğinde de birer istek gönderilir. Sunucu yalnız dış IP \
adresini ve zamanı görür; ses oradan geçmez. Seçimin kaydedilir; kutuyu kaldırarak istediğin zaman \
geri alabilirsin.",
    "If you turn this on, one request is sent to the server {server} when you create an invite \
code, join an invite, call your friend or create an address code. If 'Stay ready for calls' is \
also on, a request is also sent when standing by starts and when your network or connection \
changes. The server only sees your outside IP address and the time; no audio goes through it. Your \
choice is saved; untick the box to take it back at any time.",
);
/// macOS variant of [`STUN_CONSENT`]: no network-change query there (T016-C, T016B-D7).
pub const STUN_CONSENT_MAC: Text = t(
    "Açarsan davet kodu oluştururken, davete katılırken, arkadaşını ararken ya da adres kodu \
oluştururken {server} sunucusuna tek bir istek gönderilir. 'Hazır bekle' de açıksa, hazır beklemeye \
başlarken de bir istek gönderilir. Sunucu yalnız dış IP adresini ve zamanı görür; ses oradan \
geçmez. Seçimin kaydedilir; kutuyu kaldırarak istediğin zaman geri alabilirsin.",
    "If you turn this on, one request is sent to the server {server} when you create an invite \
code, join an invite, call your friend or create an address code. If 'Stay ready for calls' is \
also on, a request is also sent when standing by starts. The server only sees your outside IP \
address and the time; no audio goes through it. Your choice is saved; untick the box to take it \
back at any time.",
);
/// The STUN server text could not be understood.
pub const STUN_SERVER_INVALID: Text = t(
    "Ayarlar → Gelişmiş'teki adres bulma sunucusu anlaşılamadı. Örnek: stun.cloudflare.com:3478",
    "The address-finding server in Settings → Advanced was not understood. Example: \
stun.cloudflare.com:3478",
);

/// First device entry (Windows).
pub const FOLLOW_DEFAULT_WINDOWS: Text = t(
    "Windows varsayılanı (önerilen)",
    "Windows default (recommended)",
);
/// First device entry (macOS trial).
pub const FOLLOW_DEFAULT_MAC: Text = t(
    "Sistem varsayılanı (önerilen)",
    "System default (recommended)",
);
/// The stored device is not connected now.
pub const DEVICE_MISSING: Text = t(
    "Seçili cihaz (şu an bağlı değil)",
    "Selected device (not connected now)",
);
/// The stored device, before the list is known.
pub const DEVICE_SELECTED: Text = t("Seçili cihaz", "Selected device");
/// A device without a name.
pub const DEVICE_UNNAMED: Text = t("Adsız cihaz", "Unnamed device");
/// The system's current default device (`{name}`: the device name).
pub const DEVICE_IS_DEFAULT: Text = t("{name} (şu an varsayılan)", "{name} (current default)");
/// Warning for a missing stored device (Windows).
pub const MISSING_WARNING_WINDOWS: Text = t(
    "Seçtiğin cihaz şu an bağlı değil. Bağla ya da \"Windows varsayılanı\"nı seç; yoksa ses \
açılamayabilir.",
    "The device you chose is not connected right now. Connect it or choose \"Windows default\"; \
otherwise the sound may not open.",
);
/// Warning for a missing stored device (macOS trial).
pub const MISSING_WARNING_MAC: Text = t(
    "Seçtiğin cihaz şu an bağlı değil. Bağla ya da \"Sistem varsayılanı\"nı seç; yoksa ses \
açılamayabilir.",
    "The device you chose is not connected right now. Connect it or choose \"System default\"; \
otherwise the sound may not open.",
);
/// No microphone found (Windows).
pub const NO_MIC_WINDOWS: Text = t(
    "Mikrofon bulunamadı. Bağlı olduğundan ve Windows gizlilik ayarlarında mikrofon izninin açık \
olduğundan emin ol.",
    "No microphone found. Make sure one is connected and that microphone access is on in the \
Windows privacy settings.",
);
/// No microphone found (macOS trial).
pub const NO_MIC_MAC: Text = t(
    "Mikrofon bulunamadı. Bağlı olduğundan ve Sistem Ayarları → Gizlilik ve Güvenlik → Mikrofon \
bölümünde SefaVoice'a izin verildiğinden emin ol.",
    "No microphone found. Make sure one is connected and that SefaVoice is allowed under \
System Settings → Privacy & Security → Microphone.",
);
/// No output device found.
pub const NO_SPEAKER: Text = t(
    "Kulaklık/hoparlör bulunamadı.",
    "No headphones or speakers found.",
);

/// Hotkey slot.
pub const SLOT_PTT: Text = t("Bas-konuş tuşu", "Push-to-talk key");
/// Hotkey slot.
pub const SLOT_MUTE: Text = t("Mikrofonu kapat/aç kısayolu", "Mute/unmute shortcut");
/// Hotkey slot.
pub const SLOT_DEAFEN: Text = t(
    "Sesi kapat/aç (sağırlaştır) kısayolu",
    "Sound off/on (deafen) shortcut",
);
/// Left/right mouse button refused.
pub const REFUSE_LEFT_RIGHT: Text = t(
    "Sol ve sağ fare tuşu atanamaz. Orta tuş ya da yan tuşlardan birini dene.",
    "The left and right mouse buttons cannot be used. Try the middle button or one of the side \
buttons.",
);
/// Layout-dependent or unknown key.
pub const REFUSE_KEY: Text = t(
    "Bu tuş atanamaz. Bir harf, rakam, F tuşu, Ctrl/Shift/Alt ya da fare yan tuşu dene.",
    "This key cannot be used. Try a letter, a digit, an F key, Ctrl/Shift/Alt or a mouse side \
button.",
);
/// Windows key.
pub const REFUSE_WIN: Text = t("Windows tuşu atanamaz.", "The Windows key cannot be used.");
/// macOS (T018): layout-dependent or unknown key, with the Mac key names.
pub const REFUSE_KEY_MAC: Text = t(
    "Bu tuş atanamaz. Bir harf, rakam, F tuşu, Control/Shift/Option ya da fare yan tuşu dene.",
    "This key cannot be used. Try a letter, a digit, an F key, Control/Shift/Option or a mouse \
side button.",
);
/// macOS (T018): the Command key.
pub const REFUSE_CMD: Text = t(
    "Command (⌘) tuşu atanamaz.",
    "The Command (⌘) key cannot be used.",
);
/// macOS (T018): a locking key (Caps Lock, Num Lock, Scroll Lock).
pub const REFUSE_MAC_LOCK: Text = t(
    "Caps Lock gibi kilitlenen tuşlar Mac'te bırakıldığını bildirmez; atanamaz. Başka bir tuş \
dene.",
    "Locking keys like Caps Lock do not report their release on the Mac; they cannot be used. \
Try another key.",
);
/// macOS (T018): a key a Mac keyboard does not have (Insert, F21–F24).
pub const REFUSE_MAC_MISSING: Text = t(
    "Bu tuş Mac klavyesinde yok; atanamaz. Başka bir tuş dene.",
    "This key does not exist on a Mac keyboard; it cannot be used. Try another key.",
);
/// The key was taken from another slot.
pub const MOVED_FROM_OTHER: Text = t(
    "Bu tuş başka bir kısayolda kullanılıyordu; oradan kaldırıldı.",
    "This key was used by another shortcut; it was removed there.",
);
/// PTT on needs a key first.
pub const PTT_NEEDS_KEY: Text = t(
    "Önce bir bas-konuş tuşu ata.",
    "Set a push-to-talk key first.",
);
/// Waiting for a key timed out.
pub const KEY_TIMEOUT: Text = t(
    "Tuş beklenirken süre doldu; yeniden dene.",
    "Time ran out while waiting for a key; try again.",
);
/// Key name.
pub const KEY_MOUSE_MIDDLE: Text = t("Fare orta tuşu", "Middle mouse button");
/// Key name.
pub const KEY_MOUSE_SIDE1: Text = t("Fare yan tuşu 1 (geri)", "Mouse side button 1 (back)");
/// Key name.
pub const KEY_MOUSE_SIDE2: Text = t("Fare yan tuşu 2 (ileri)", "Mouse side button 2 (forward)");
/// Key name (`{n}`: button number).
pub const KEY_MOUSE_N: Text = t("Fare tuşu {n}", "Mouse button {n}");
/// Key name.
pub const KEY_SPACE: Text = t("Boşluk", "Space");
/// Key name.
pub const KEY_BACKSPACE: Text = t("Geri silme", "Backspace");
/// Key name.
pub const KEY_LEFT: Text = t("Sol ok", "Left arrow");
/// Key name.
pub const KEY_UP: Text = t("Yukarı ok", "Up arrow");
/// Key name.
pub const KEY_RIGHT: Text = t("Sağ ok", "Right arrow");
/// Key name.
pub const KEY_DOWN: Text = t("Aşağı ok", "Down arrow");
/// Key name.
pub const KEY_LSHIFT: Text = t("Sol Shift", "Left Shift");
/// Key name.
pub const KEY_RSHIFT: Text = t("Sağ Shift", "Right Shift");
/// Key name.
pub const KEY_LCTRL: Text = t("Sol Ctrl", "Left Ctrl");
/// Key name.
pub const KEY_RCTRL: Text = t("Sağ Ctrl", "Right Ctrl");
/// Key name.
pub const KEY_LALT: Text = t("Sol Alt", "Left Alt");
/// Key name.
pub const KEY_RALT: Text = t("Sağ Alt (AltGr)", "Right Alt (AltGr)");
/// Key name on the Mac (T018).
pub const KEY_LOPTION: Text = t("Sol Option", "Left Option");
/// Key name on the Mac (T018).
pub const KEY_ROPTION: Text = t("Sağ Option", "Right Option");
/// Key name of any other key (`{code}`: two hex digits).
pub const KEY_OTHER: Text = t("Tuş 0x{code}", "Key 0x{code}");

// ---------------------------------------------------------------------------
// Connection (`vm::connection`)
// ---------------------------------------------------------------------------

/// Session state.
pub const STATE_IDLE: Text = t("Boşta", "Idle");
/// Session state.
pub const STATE_LISTENING: Text = t(
    "Davet açık: kullanılması bekleniyor",
    "Invite open: waiting for it to be used",
);
/// Session state.
pub const STATE_CONNECTING: Text = t("Bağlanıyor…", "Connecting…");
/// Session state.
pub const STATE_AUTHENTICATING: Text = t("Doğrulanıyor…", "Checking identity…");
/// Session state.
pub const STATE_PROVISIONAL: Text = t(
    "Bağlandı (eşleşme onayı bekleniyor)",
    "Connected (waiting for the pairing to be confirmed)",
);
/// Session state.
pub const STATE_CONNECTED: Text = t("Görüşmede", "In a call");
/// Session state.
pub const STATE_RECONNECTING: Text = t("Yeniden bağlanıyor…", "Reconnecting…");
/// Session state.
pub const STATE_NEW_INVITE: Text = t("Yeni davet gerekli", "A new invite is needed");
/// Session state.
pub const STATE_RINGING_IN: Text = t("Gelen arama", "Incoming call");
/// Session state.
pub const STATE_RINGING_OUT: Text = t("Çalıyor…", "Ringing…");
/// T016-B: incoming call view (callee). No audio flows before "Kabul et".
pub const INCOMING_CALL: Text = t(
    "Eşleşmiş arkadaşın arıyor. Sen kabul etmeden ses başlamaz.",
    "Your paired friend is calling. No audio starts until you accept.",
);
/// T016-B: outgoing call view (caller) while the other side rings.
pub const CALLER_RINGING: Text = t(
    "Çalıyor… Karşı tarafın kabul etmesi bekleniyor.",
    "Ringing… Waiting for the other side to accept.",
);
/// T016-B: idle line while standby is active.
pub const STANDBY_ON: Text = t(
    "Hazır bekleniyor: eşleştiğin kişi arayınca çalar (onda da güncel sürüm olmalı).",
    "Ready for calls: it rings when the person you paired with calls (they need the current \
version too).",
);
/// T016-B accept button.
pub const ACCEPT_LABEL: Text = t("Kabul et", "Accept");
/// T016-B reject button.
pub const REJECT_LABEL: Text = t("Reddet", "Reject");
/// Reconnect indicator.
pub const RECONNECTING: Text = t(
    "Bağlantı koptu; otomatik olarak yeniden bağlanılıyor. \
Ses birkaç saniye kesilebilir.",
    "The connection dropped; reconnecting automatically. The sound may cut out for a few \
seconds.",
);
/// Guidance after the reconnect window ran out (paired). T017 (T019-D4): names today's
/// button ("Ara"/"Call") in both languages.
pub const NEW_INVITE_GUIDE_PAIRED: Text = t(
    "Bağlantı yeniden kurulamadı. Önce \"Ara\" ile tekrar dene (ikiniz de basın). Olmazsa yeni bir \
davet oluşturup arkadaşına gönder.",
    "The connection could not be restored. First try again with \"Call\" (both of you press \
it). If that does not work, create a new invite and send it to your friend.",
);
/// Same, without a pairing.
pub const NEW_INVITE_GUIDE_UNPAIRED: Text = t(
    "Bağlantı kurulamadı. Yeni bir davet oluşturup arkadaşına gönder.",
    "The connection could not be made. Create a new invite and send it to your friend.",
);
/// Warning next to every invite code.
pub const INVITE_HAS_ADDRESS: Text = t(
    "Davet kodu bu bilgisayarın ağ adresini (IP) içerir; yalnız arkadaşınla paylaş.",
    "The invite code contains this computer's network address (IP); share it only with your \
friend.",
);
/// T016-C: explanation under the address-code controls.
pub const ADDRESS_CODE_HINT: Text = t(
    "Eşleştiğin kişiye ulaşılamıyorsa (ör. modemin dış adresi değiştiyse) bir taraf adres kodu \
oluşturup diğerine gönderir. Kod yalnız adres içerir; kimliği yine kayıtlı anahtar doğrular.",
    "If the person you paired with cannot be reached (e.g. the router's outside address \
changed), one of you creates an address code and sends it to the other. The code holds only \
addresses; the identity is still checked with the saved key.",
);
/// T016-C: warning next to this side's address code.
pub const ADDRESS_CODE_HAS_ADDRESS: Text = t(
    "Adres kodu bu bilgisayarın ağ adresini (IP) içerir; yalnız eşleştiğin kişiye gönder.",
    "The address code contains this computer's network address (IP); send it only to the \
person you paired with.",
);

// ---------------------------------------------------------------------------
// Main screens and pairing wizard (T017, `vm::wizard`, `vm::quality`)
// ---------------------------------------------------------------------------

/// Not paired: title of the main screen.
pub const PAIR_TITLE: Text = t("Arkadaşınla eşleş", "Pair with your friend");
/// Not paired: one line under the title.
pub const PAIR_HINT: Text = t(
    "Biriniz davet eder, diğeri daveti kullanır. Bunu yalnız bir kez yaparsınız.",
    "One of you invites, the other uses the invite. You only do this once.",
);
/// Choice: I make the invite.
pub const PAIR_I_INVITE: Text = t("Davet edeceğim", "I will invite");
/// Choice: I received an invite.
pub const PAIR_I_WAS_INVITED: Text = t("Bana davet geldi", "I got an invite");
/// Not paired before any session: a pairing may still exist (the window cannot know yet).
pub const PAIR_ALREADY: Text = t(
    "Zaten eşleştik, arkadaşımı ara",
    "We are already paired, call my friend",
);
/// Pairing again while a pairing is saved.
pub const REPAIR_WARNING: Text = t(
    "Yeni eşleşmeyi dört kelimeyle onaylarsan şu an kayıtlı olan eşleşmenin yerini alır.",
    "If you confirm a new pairing with the four words, it replaces the pairing that is saved now.",
);
/// Back one wizard step.
pub const BACK: Text = t("Geri", "Back");
/// The wizard's one question.
pub const PLACE_QUESTION: Text = t(
    "Aynı evde misiniz, ayrı evlerde mi?",
    "Are you in the same home, or do you live apart?",
);
/// Answer: same home.
pub const PLACE_SAME: Text = t("Aynı evdeyiz", "Same home");
/// Answer: apart.
pub const PLACE_APART: Text = t("Ayrı evlerdeyiz", "We live apart");
/// Consent question title (outside address).
pub const CONSENT_TITLE: Text = t("Dış adresini bulalım mı?", "Find your outside address?");
/// Consent question (Windows): what is sent, to whom, when; audio does not pass; where to turn
/// it off. `{server}`: the server that will be asked.
pub const CONSENT_BODY: Text = t(
    "Ayrı evlerdeyseniz arkadaşının sana ulaşabilmesi için SefaVoice'un internetteki adresini \
bilmesi gerekir. İzin verirsen davet kodu oluştururken, davete katılırken, arkadaşını ararken ya da \
adres kodu oluştururken {server} sunucusuna tek bir istek gönderilir; 'Hazır bekle' de açıksa hazır \
beklemeye başlarken ve ağın ya da bağlantın değiştiğinde de. Sunucu yalnız internet adresini ve \
zamanı görür; ses oradan geçmez. Bu izni sonra Ayarlar → Bağlantı bölümünden kapatabilirsin.",
    "If you live apart, SefaVoice needs to know your address on the internet so your friend \
can reach you. If you allow it, one request is sent to the server {server} when you create an \
invite code, join an invite, call your friend or create an address code; if 'Stay ready for \
calls' is also on, also when standing by starts and when your network or connection changes. \
The server only sees your internet address and the time; no audio goes through it. You can \
turn this off later in Settings → Connection.",
);
/// macOS variant of [`CONSENT_BODY`] (no network-change query on the Mac trial).
pub const CONSENT_BODY_MAC: Text = t(
    "Ayrı evlerdeyseniz arkadaşının sana ulaşabilmesi için SefaVoice'un internetteki adresini \
bilmesi gerekir. İzin verirsen davet kodu oluştururken, davete katılırken, arkadaşını ararken ya da \
adres kodu oluştururken {server} sunucusuna tek bir istek gönderilir; 'Hazır bekle' de açıksa hazır \
beklemeye başlarken de. Sunucu yalnız internet adresini ve zamanı görür; ses oradan geçmez. Bu izni \
sonra Ayarlar → Bağlantı bölümünden kapatabilirsin.",
    "If you live apart, SefaVoice needs to know your address on the internet so your friend \
can reach you. If you allow it, one request is sent to the server {server} when you create an \
invite code, join an invite, call your friend or create an address code; if 'Stay ready for \
calls' is also on, also when standing by starts. The server only sees your internet address \
and the time; no audio goes through it. You can turn this off later in Settings → Connection.",
);
/// Consent: yes.
pub const CONSENT_YES: Text = t("Evet, izin veriyorum", "Yes, I allow it");
/// Consent: no (the wizard goes on without it).
pub const CONSENT_NO: Text = t("Hayır, şimdilik değil", "No, not now");
/// Inviting side, step 1.
pub const STEP_INVITE_1: Text = t(
    "Davet kodunu arkadaşına gönder",
    "Send the invite code to your friend",
);
/// Inviting side, step 1 hint.
pub const STEP_INVITE_1_HINT: Text = t(
    "Kodu oluştur, kopyala ve arkadaşına mesajla gönder.",
    "Create the code, copy it and send it to your friend in a message.",
);
/// Inviting side, step 2.
pub const STEP_INVITE_2: Text = t(
    "Arkadaşının kodu kullanmasını bekle",
    "Wait for your friend to use the code",
);
/// Inviting side, step 2 hint.
pub const STEP_INVITE_2_HINT: Text = t(
    "Arkadaşın kodu kullanınca bağlantı çoğu zaman kendiliğinden kurulur.",
    "Once your friend uses the code, the connection usually starts by itself.",
);
/// Invited side, step 1.
pub const STEP_JOIN_1: Text = t(
    "Arkadaşının davet kodunu yapıştır",
    "Paste your friend's invite code",
);
/// Invited side, step 1 hint.
pub const STEP_JOIN_1_HINT: Text = t(
    "Arkadaşının gönderdiği kodu kopyala, sonra aşağıdaki düğmeye bas.",
    "Copy the code your friend sent, then press the button below.",
);
/// Invited side, step 2.
pub const STEP_JOIN_2: Text = t("Arkadaşına bağlanılıyor", "Connecting to your friend");
/// Invited side, step 2 while no reply code is needed (yet).
pub const STEP_JOIN_2_WAIT: Text = t(
    "Doğrudan ulaşılamazsa burada bir yanıt kodu belirir; onu arkadaşına gönder.",
    "If your friend cannot be reached directly, a reply code appears here; send it to them.",
);
/// Paired, idle: the short status under "Ara".
pub const IDLE_PAIRED: Text = t("Arkadaşın kayıtlı.", "Your friend is saved.");
/// Idle before any session: the window cannot know yet whether a pairing is saved.
pub const IDLE_UNKNOWN: Text = t(
    "Daha önce eşleştiysen Ara'ya bas; eşleşmediysen önce arkadaşınla eşleş.",
    "If you paired before, press Call; if not, pair with your friend first.",
);
/// Paired, idle, standby off.
pub const IDLE_BOTH_PRESS: Text = t(
    "Hazır bekle kapalıyken ikiniz de Ara'ya basın.",
    "While 'Stay ready for calls' is off, both of you press Call.",
);
/// Paired, idle: start the wizard again.
pub const REPAIR_LINK: Text = t("Yeniden eşleş", "Pair again");
/// Paired, idle: delete the pairing (asks first).
pub const FORGET_LINK: Text = t("Eşleşmeyi sil", "Delete pairing");
/// Paired, idle: collapsed help with the address code.
pub const HELP_NOT_REACHING: Text = t("Arama ulaşmıyor mu?", "Call not getting through?");
/// Collapsed explanation of the standby switch.
pub const STANDBY_WHAT: Text = t("Bu ne işe yarar?", "What does this do?");
/// In a call: the big status line (`{time}`: call duration).
pub const IN_CALL_STATUS: Text = t("Görüşmedesin · {time}", "In a call · {time}");
/// In a call: connection quality line (`{quality}`: one `QUALITY_*` word).
pub const QUALITY_LINE: Text = t("Bağlantı: {quality}", "Connection: {quality}");
/// Connection quality word.
pub const QUALITY_GOOD: Text = t("İyi", "Good");
/// Connection quality word.
pub const QUALITY_FAIR: Text = t("Orta", "Fair");
/// Connection quality word.
pub const QUALITY_POOR: Text = t("Zayıf", "Poor");
/// Nothing measured yet.
pub const QUALITY_MEASURING: Text = t("ölçülüyor…", "measuring…");

// ---------------------------------------------------------------------------
// T021 (Apple-style look): the few new texts of the redesigned screens
// ---------------------------------------------------------------------------

/// T021: the privacy line at the bottom of every page (review MEDIUM-2: "audio server", since
/// the optional outside-address lookup does ask a server).
pub const FOOTER_PRIVACY: Text = t(
    "Ses sunucusu yok · Hesap yok · Uçtan uca şifreli",
    "No audio server · No account · End-to-end encrypted",
);
/// T021: the other side on the call screens (there is no name; a generic person icon).
pub const PEER_NAME: Text = t("Arkadaşın", "Your friend");
/// T021: subtitle of "Davet edeceğim".
pub const PAIR_I_INVITE_SUB: Text = t(
    "Kodu ben oluşturur, arkadaşıma gönderirim",
    "I create the code and send it to my friend",
);
/// T021: subtitle of "Bana davet geldi".
pub const PAIR_I_WAS_INVITED_SUB: Text = t(
    "Arkadaşımın gönderdiği kodu kullanırım",
    "I use the code my friend sent",
);
/// T021: line under the "same home or apart?" question.
pub const PLACE_HINT: Text = t(
    "Buna göre en kolay bağlanma yolunu seçeceğiz.",
    "We will pick the easiest way to connect based on this.",
);
/// T021: subtitle of "Aynı evdeyiz".
pub const PLACE_SAME_SUB: Text = t(
    "Aynı modem ya da aynı Wi-Fi",
    "Same router or the same Wi-Fi",
);
/// T021: subtitle of "Ayrı evlerdeyiz".
pub const PLACE_APART_SUB: Text = t(
    "Farklı internet bağlantıları",
    "Different internet connections",
);
/// T021: call screen, open microphone mode and the microphone on (push-to-talk off).
pub const PTT_OFF_LINE: Text = t(
    "Bas-konuş kapalı · mikrofonun sürekli açık",
    "Push-to-talk off · your microphone stays on",
);
/// macOS trial: one line instead of disabled tray controls.
pub const MAC_NO_TRAY: Text = t(
    "Tepsi simgesi Mac deneme sürümünde yok; pencereyi kapatınca uygulama kapanır.",
    "The Mac trial has no tray icon; closing the window quits the app.",
);
/// macOS trial: one line instead of the disabled start-at-login checkbox.
pub const MAC_NO_AUTOSTART: Text = t(
    "Oturum açılınca başlatma Mac deneme sürümünde yok.",
    "The Mac trial cannot start at login.",
);

// ---------------------------------------------------------------------------
// App messages (`app.rs`)
// ---------------------------------------------------------------------------

/// The command queue is full.
pub const BUSY: Text = t(
    "Uygulama şu an meşgul; işlem alınamadı. Lütfen tekrar dene.",
    "The app is busy right now and could not take the action. Please try again.",
);
/// The session could not start (other than store/network errors).
pub const START_FAILED: Text = t(
    "Uygulama başlatılamadı. Yeniden başlatmayı dene.",
    "The app could not start. Try restarting it.",
);
/// The platform thread refused the new bindings.
pub const HOTKEYS_NOT_APPLIED: Text = t(
    "Kısayollar uygulanamadı; uygulamayı yeniden başlat.",
    "The shortcuts could not be applied; restart the app.",
);
/// T017 follow-up LOW-2: the internet address typed in Settings → Advanced is not an address
/// (the engine's detailed text, with the format, is shown under that field).
pub const ADDRESS_FIX_INVALID: Text = t(
    "Ayarlar → Gelişmiş'e yazdığın internet adresi anlaşılamadı. Orada düzelt ya da sil; \
doğru biçim alanın altında yazar.",
    "The internet address you typed in Settings → Advanced was not understood. Correct or clear \
it there; the right format is shown under the field.",
);
/// Same, for an address that cannot be used (loopback, broadcast, port 0, …).
pub const ADDRESS_FIX_UNUSABLE: Text = t(
    "Ayarlar → Gelişmiş'e yazdığın internet adresi kullanılamaz. Orada düzelt ya da sil; \
nedeni alanın altında yazar.",
    "The internet address you typed in Settings → Advanced cannot be used. Correct or clear it \
there; the reason is shown under the field.",
);
/// The peer address field is not an address. T017: says what happened and what to do.
pub const ADDRESS_FORMAT: Text = t(
    "Karşı tarafın adresi anlaşılamadı. Ayarlar → Gelişmiş'te düzelt ya da sil; biçim: \
192.168.1.20:47820",
    "The other side's address was not understood. Correct or clear it in Settings → Advanced; \
format: 192.168.1.20:47820",
);
/// The peer address field holds an IPv6 address while the IPv6 setting is off (T024).
pub const ADDRESS_IPV6: Text = t(
    "IPv6 kapalı. Ayarlar → Bağlantı'dan açabilirsin ya da Ayarlar → Gelişmiş'te karşı tarafın \
IPv4 adresini gir.",
    "IPv6 is off. You can turn it on in Settings → Connection, or enter the other side's IPv4 \
address in Settings → Advanced.",
);
/// Pairing done.
pub const PAIRED_DONE: Text = t(
    "Eşleşme tamamlandı. Artık davetsiz arayabilirsin.",
    "Pairing complete. You can now call without an invite.",
);
/// Copying failed.
pub const CLIPBOARD_UNAVAILABLE: Text = t(
    "Pano kullanılamadı; kodu elle seçip kopyala.",
    "The clipboard is not available; select the code and copy it by hand.",
);
/// Pasting found no text. T017: says what to do.
pub const CLIPBOARD_EMPTY: Text = t(
    "Panoda metin bulunamadı. Kodu yeniden kopyala ya da kutuya elle yapıştır.",
    "No text found on the clipboard. Copy the code again or paste it into the box by hand.",
);

// ---------------------------------------------------------------------------
// Build capabilities (`vm::caps`)
// ---------------------------------------------------------------------------

/// Shown next to every control the macOS trial does not offer.
pub const NOT_IN_MAC_TRIAL: Text = t("Mac deneme sürümünde yok", "Not in the Mac trial");
/// Windows: the hotkey/platform thread did not start in this run.
pub const HOTKEYS_NOT_STARTED: Text = t(
    "Kısayol altyapısı başlatılamadı: kısayollar ve bas-konuş bu çalıştırmada çalışmaz.",
    "The shortcut system could not start: shortcuts and push-to-talk will not work in this run.",
);
/// After copying a code (Windows: the three exclusion formats).
pub const COPIED_WINDOWS: Text = t(
    "Kopyalandı (pano geçmişine ve buluta alınmaz).",
    "Copied (kept out of the clipboard history and the cloud).",
);
/// After copying on macOS: marked `org.nspasteboard.ConcealedType`; nothing more promised.
pub const COPIED_MAC: Text = t(
    "Kopyalandı (pano geçmişi uygulamalarına \"gizli\" diye işaretlendi).",
    "Copied (marked as \"concealed\" for clipboard history apps).",
);
/// macOS help: permissions.
pub const HELP_MAC_PERMISSIONS: Text = t(
    "Mikrofon ya da aynı ağdaki görüşme çalışmıyorsa: Sistem Ayarları → Gizlilik ve Güvenlik → \
Mikrofon ve Yerel Ağ bölümlerinde SefaVoice'un açık olduğunu kontrol et. SefaVoice bu ayarları \
kendisi değiştirmez.",
    "If the microphone or calls on the same network do not work: check that SefaVoice is \
turned on under System Settings → Privacy & Security → Microphone and Local Network. SefaVoice \
does not change these settings itself.",
);
/// macOS help: Keychain prompt.
pub const HELP_MAC_KEYCHAIN: Text = t(
    "Kimliğin ve eşleşmiş arkadaşın Anahtar Zinciri'nde saklanır. macOS SefaVoice'un Anahtar \
Zinciri'ni kullanmasına izin isterse \"Her Zaman İzin Ver\"i seç; reddedersen eşleşme hatırlanmaz.",
    "Your identity and your paired friend are kept in the Keychain. If macOS asks whether \
SefaVoice may use the Keychain, choose \"Always Allow\"; if you refuse, the pairing is not \
remembered.",
);
/// macOS help: what the trial does not have.
pub const HELP_MAC_TRIAL: Text = t(
    "Mac deneme sürümünde menü çubuğu/tepsi simgesi ve oturum açılınca başlatma yoktur. \
Pencereyi kapatınca uygulama kapanır.",
    "The Mac trial has no menu bar/tray icon and no start at login. Closing the window quits the \
app.",
);
/// macOS help (T018): push-to-talk needs Input Monitoring.
pub const HELP_MAC_INPUT_MONITORING: Text = t(
    "Bas-konuş ya da kısayollar çalışmıyorsa: Sistem Ayarları → Gizlilik ve Güvenlik → Girdi \
İzleme'de SefaVoice'un açık olduğunu kontrol et, sonra uygulamayı kapatıp yeniden aç. Yeni bir \
sürüm kurunca izni yeniden vermen gerekebilir. SefaVoice her tuş basışına yalnız senin \
tuşlarından biri mi diye bakar; hiçbir şey saklamaz ve yazdıklarını okumaz.",
    "If push-to-talk or the shortcuts do not work: check that SefaVoice is turned on under \
System Settings → Privacy & Security → Input Monitoring, then quit the app and open it again. \
After installing a new version you may need to give the permission again. SefaVoice checks each \
key press only to see whether it is one of your keys; it keeps nothing and does not read what \
you type.",
);
/// macOS (T018), Settings → Shortcuts: permission granted and the shortcuts run.
pub const PERM_OK: Text = t(
    "macOS \"Girdi İzleme\" izni var: kısayollar başka bir uygulama öndeyken de çalışır.",
    "macOS \"Input Monitoring\" permission is on: the shortcuts also work while another app is \
in front.",
);
/// macOS (T018): permission needed (nothing has been asked yet).
pub const PERM_NEEDED: Text = t(
    "İzin gerekli: kısayolların başka bir uygulama öndeyken de çalışması için macOS'un \
\"Girdi İzleme\" iznini vermen gerekiyor. İzin verilene kadar kısayollar çalışmaz ve \
mikrofonun açık kalır. SefaVoice her tuş basışına yalnız senin tuşlarından biri mi diye bakar; \
hiçbir şey saklamaz ve yazdıklarını okumaz.",
    "Permission needed: for the shortcuts to work while another app is in front, macOS needs \
your \"Input Monitoring\" permission. Until then the shortcuts do not work and your microphone \
stays on. SefaVoice checks each key press only to see whether it is one of your keys; it keeps \
nothing and does not read what you type.",
);
/// macOS (T018): the button that asks macOS for the permission.
pub const PERM_ASK: Text = t("İzin iste", "Ask for permission");
/// macOS (T018): asked in this run, still not granted (granted-but-needs-restart and denied
/// both covered; which applies is UNVERIFIED).
pub const PERM_REQUESTED: Text = t(
    "macOS bir izin penceresi açtıysa SefaVoice'a izin ver, sonra uygulamayı kapatıp yeniden \
aç. Pencere açılmadıysa ya da daha önce reddettiysen: Sistem Ayarları → Gizlilik ve Güvenlik → \
Girdi İzleme'de SefaVoice'u aç, sonra uygulamayı kapatıp yeniden aç.",
    "If macOS opened a permission window, allow SefaVoice, then quit the app and open it again. \
If no window opened or you refused before: turn SefaVoice on under System Settings → Privacy & \
Security → Input Monitoring, then quit the app and open it again.",
);
/// macOS (T018): the permission looks granted but the shortcuts did not start.
pub const PERM_NOT_RUNNING: Text = t(
    "İzin verilmiş görünüyor ama kısayollar başlamadı. Uygulamayı kapatıp yeniden aç.",
    "The permission looks granted but the shortcuts did not start. Quit the app and open it \
again.",
);
/// macOS (T018): unsigned trial — the permission may be needed again after an update.
pub const PERM_NEW_BUILD: Text = t(
    "Bu deneme sürümü imzasız olduğu için her yeni sürümde bu izni yeniden vermen gerekebilir.",
    "Because this trial is unsigned, you may need to give this permission again with every new \
version.",
);
/// macOS (T018): a key stored in the settings that a Mac keyboard does not have.
pub const KEY_NOT_ON_MAC: Text = t(
    "Bu tuş Mac'te çalışmaz; başka bir tuş ata.",
    "This key does not work on the Mac; set another key.",
);
/// macOS (T018): diagnostics — the permission is missing.
pub const HK_NO_PERMISSION: Text = t(
    "macOS izni yok (Girdi İzleme)",
    "no macOS permission (Input Monitoring)",
);
/// macOS (T015 fix 2, L2): an audio stream ended by itself; no automatic reopening promised.
pub const AUDIO_STREAM_LOST_MAC: Text = t(
    "Ses cihazı kayboldu. Ses geri gelmezse görüşmeyi bitirip yeniden başlat; mikrofonun ve \
hoparlörün bağlı olduğunu kontrol et.",
    "The audio device disappeared. If the sound does not come back, end the call and start it \
again; check that the microphone and speakers are connected.",
);

// ---------------------------------------------------------------------------
// Warnings and help (`vm::warnings`)
// ---------------------------------------------------------------------------

/// Bluetooth hands-free.
pub const BLUETOOTH: Text = t(
    "Bluetooth mikrofon algılandı. Bluetooth kulaklıklar mikrofon açıkken \"eller serbest\" kipine \
geçer ve ses kalitesi belirgin düşer. Mümkünse kablolu mikrofon kullan.",
    "A Bluetooth microphone was detected. Bluetooth headsets switch to \"hands-free\" mode \
while the microphone is on, and the sound quality drops a lot. Use a wired microphone if you \
can.",
);
/// Hotkey registration failed.
pub const HOTKEYS_FAILED: Text = t(
    "Kısayol tuşları Windows'a kaydedilemedi; bas-konuş ve kısayollar şu an çalışmıyor.",
    "The shortcut keys could not be registered with Windows; push-to-talk and shortcuts do not \
work right now.",
);
/// PTT is on in the settings but the hotkey thread did not start (T012 LOW-6).
pub const PTT_UNAVAILABLE: Text = t(
    "Bas-konuş çalışmıyor; mikrofonun sürekli açık. Uygulamayı yeniden başlatmayı dene; olmazsa \
\"Mikrofonu kapat\" düğmesini kullan.",
    "Push-to-talk is not working; your microphone is always on. Try restarting the app; if \
that does not help, use the \"Mute microphone\" button.",
);
/// macOS (T018): push-to-talk is set but the Input Monitoring permission is missing, so the
/// microphone stays open.
pub const PTT_NEEDS_PERMISSION: Text = t(
    "Bas-konuş için macOS izni gerekiyor; izin verilene kadar mikrofonun sürekli açık. İzni \
Ayarlar → Bas-konuş ve kısayollar bölümünden ver; o zamana kadar konuşmadığında \"Mikrofonu kapat\" düğmesini kullan.",
    "Push-to-talk needs a macOS permission; until it is given, your microphone is always on. \
Give it in Settings → Push-to-talk and shortcuts; until then, use the \"Mute microphone\" button when you are not \
talking.",
);
/// macOS (T018-D5): push-to-talk is set, but its stored key cannot be used on the Mac (e.g.
/// Caps Lock or Insert from a settings file written on Windows): neither the permission nor a
/// restart helps, only another key.
pub const PTT_KEY_UNUSABLE_MAC: Text = t(
    "Bas-konuş tuşun bu Mac'te çalışmıyor; mikrofonun sürekli açık. Ayarlar → Bas-konuş ve \
kısayollar bölümünden başka bir tuş ata; o zamana kadar konuşmadığında \"Mikrofonu kapat\" \
düğmesini kullan.",
    "Your push-to-talk key does not work on this Mac; your microphone is always on. Set another \
key in Settings → Push-to-talk and shortcuts; until then, use the \"Mute microphone\" button \
when you are not talking.",
);
/// macOS (T018): the event tap could not be created (no "Windows" in the text).
pub const HOTKEYS_FAILED_MAC: Text = t(
    "Kısayol tuşları başlatılamadı; bas-konuş ve kısayollar şu an çalışmıyor. Uygulamayı kapatıp \
yeniden aç.",
    "The shortcut keys could not be started; push-to-talk and shortcuts do not work right now. \
Quit the app and open it again.",
);
/// PTT with an elevated foreground program.
pub const ELEVATED_PTT: Text = t(
    "Öndeki program yönetici olarak çalışıyor: bas-konuş tuşun SefaVoice'a ulaşmayabilir. \
SefaVoice'u yönetici olarak çalıştırma; oyunu yönetici olmadan açmayı dene.",
    "The program in the foreground is running as administrator: your push-to-talk key may not \
reach SefaVoice. Do not run SefaVoice as administrator; try starting the game without \
administrator rights.",
);
/// An audio stream was lost (Windows: reopened automatically).
pub const AUDIO_STREAM_LOST: Text = t(
    "Ses cihazı kayboldu ya da kapandı. Cihazı yeniden bağla; SefaVoice yeniden açmayı dener.",
    "The audio device disappeared or was turned off. Connect it again; SefaVoice will try to \
open it again.",
);
/// Noise reduction fell back (deadline guard, T012-E). Shown during a call and in the
/// microphone test (T025-D4), so it speaks of neither.
pub const NS_FALLBACK: Text = t(
    "Gürültü azaltma, bilgisayar zamanında yetişemediği için daha hafif kipe geçti; bilgisayar \
rahatlayınca yeniden dener. Ses kesilmez, devam ediyor; oyun ya da başka programlar işlemciyi \
yoruyor olabilir.",
    "Noise reduction switched to a lighter mode because the computer could not keep up; it tries \
again when the computer is less busy. The sound is not interrupted; a game or other programs may \
be keeping the processor busy.",
);
/// The AI noise reduction could not start or stopped with an error (T025; call and
/// microphone test).
pub const NS_HIGH_FAILED: Text = t(
    "Yüksek (yapay zekâ) gürültü azaltma çalışmadı; Hafif kullanılıyor. Ses kesilmez, devam ediyor. \
Yüksek'i yeniden seçersen bir daha denenir.",
    "High (AI) noise reduction did not work; Light is used. The sound is not interrupted. \
Choose High again to try once more.",
);
/// Settings could not be saved.
pub const SAVE_FAILED: Text = t(
    "Ayarlar kaydedilemedi. Değişiklikler yalnız bu çalıştırmada geçerli.",
    "The settings could not be saved. Changes apply only in this run.",
);
/// T016-A: my code carries only home-network addresses and STUN is off.
pub const OWN_CODE_LAN_ONLY: Text = t(
    "Kodunda yalnız ev içi adres var; ayrı evlerdeyseniz bu kodla büyük olasılıkla bağlanılamaz. En \
kolay yol: Ayarlar → Bağlantı'da \"Dış adresimi otomatik bul\"u açıp kodu yeniden oluştur. (İleri \
düzey: internet adresini Ayarlar → Gelişmiş'te elle de girebilirsin.)",
    "Your code only contains home-network addresses; if you live apart, it will most likely not \
connect. The easiest fix: turn on \"Find my outside address automatically\" in Settings → \
Connection and create the code again. (Advanced: you can also type your internet address by hand in \
Settings → Advanced.)",
);
/// T024: the only outside address in my code is an IPv6 one and STUN was not used. Also the
/// engine's notice for an address code (same text).
pub const OWN_CODE_V6_ONLY: Text = t(
    et::OWN_CODE_V6_ONLY,
    "The only outside address in your code is your IPv6 address. If your friend's internet has no \
IPv6 and you live apart, it cannot connect. In that case turn on \"Find my outside address \
automatically\" in Settings → Connection and create the code again.",
);
/// T016-A: STUN is on but the server did not answer.
pub const STUN_FAILED: Text = t(
    "Dış adres bulunamadı: adres bulma sunucusu yanıt vermedi. İnternet bağlantını (ve Ayarlar → \
Gelişmiş'teki sunucu adresini) kontrol edip kodu yeniden oluştur; ayrı evlerdeyseniz bu kodla \
bağlanılamayabilir.",
    "The outside address was not found: the address-finding server did not answer. Check your \
internet connection (and the server address in Settings → Advanced), then create the code \
again; if you live apart, this code may not connect.",
);
/// T016-A: the fixed port could not be used; this run listens on a random port.
pub const PORT_FALLBACK: Text = t(
    "SefaVoice ayarlardaki sabit bağlantı noktasını kullanamadı (başka bir program kullanıyor \
olabilir); bu çalıştırmada başka bir bağlantı noktası kullanılıyor. Modeminde yönlendirme yaptıysan \
şimdilik çalışmaz. Uygulamayı kapatıp yeniden açmayı dene.",
    "SefaVoice could not use its usual network slot from the settings (another program may be \
using it) and uses another one in this run. If you set up forwarding on your router, it will \
not work for now. Try closing the app and opening it again.",
);
/// T016-A, Diagnostics only: the port STUN saw differs from the local port.
pub const DIAG_PORT_MAPPED_DIFFERS: Text = t(
    "Modemin dış portu değiştiriyor (STUN'un gördüğü port yerel porttan farklı). Bu yalnız bilgi \
içindir; doğrudan bağlantı yine kurulabilir.",
    "Your router changes the outside port (the port STUN sees differs from the local port). \
This is for information only; a direct connection can still work.",
);
/// Help: firewall (the app never changes firewall rules).
pub const HELP_FIREWALL: Text = t(
    "Windows Güvenlik Duvarı ilk görüşmede SefaVoice için izin isteyebilir. Ev ağındaysan \"Özel \
ağlar\" işaretliyken izin ver. SefaVoice güvenlik duvarı kuralı eklemez ve modem ayarlarına \
dokunmaz.",
    "Windows Defender Firewall may ask for permission for SefaVoice on the first call. On a home \
network, allow it with \"Private networks\" ticked. SefaVoice adds no firewall rule and does \
not touch your router settings.",
);
/// Help: Smart App Control (text only).
pub const HELP_SMART_APP_CONTROL: Text = t(
    "Windows 11'de \"Akıllı Uygulama Denetimi\" açıksa imzasız programları engelleyebilir. \
SefaVoice açılmıyorsa Windows Güvenliği → Uygulama ve tarayıcı denetimi bölümüne bak. Bu ayarı \
kapatmak senin kararındır; SefaVoice bu ayarı değiştirmez.",
    "On Windows 11, \"Smart App Control\" may block unsigned programs when it is on. If \
SefaVoice does not open, look under Windows Security → App & browser control. Turning this \
setting off is your decision; SefaVoice does not change it.",
);
/// Help: PTT in elevated games.
pub const HELP_ELEVATED_GAME: Text = t(
    "Bazı oyunlar yönetici olarak çalışır. O oyun öndeyken Windows, tuş basışlarını yönetici \
olmayan programlara iletmeyebilir; bas-konuş çalışmazsa açık mikrofon kipine dön. SefaVoice \
güvenlik için hiçbir zaman yönetici olarak çalışmaz.",
    "Some games run as administrator. While such a game is in the foreground, Windows may not \
pass key presses to programs that are not administrator; if push-to-talk does not work, go \
back to open-microphone mode. For security, SefaVoice never runs as administrator.",
);

// ---------------------------------------------------------------------------
// Trust page and confirmations (`vm::confirm`, `vm::sas`)
// ---------------------------------------------------------------------------

/// Section title.
pub const FINGERPRINTS_TITLE: Text = t("Parmak izleri", "Fingerprints");
/// What a fingerprint is.
pub const FINGERPRINT_HINT: Text = t(
    "Parmak izi, kimlik anahtarının kısa özetidir. Arkadaşınla karşılaştırmak istersen sesli oku; \
kimseyle paylaşman gerekmez.",
    "A fingerprint is a short summary of the identity key. If you want to compare it with \
your friend, read it out loud; you do not need to share it with anyone.",
);
/// Row label.
pub const THIS_COMPUTER: Text = t("Bu bilgisayar", "This computer");
/// Row label.
pub const PAIRED_SIBLING: Text = t("Eşleşmiş arkadaş", "Paired friend");
/// No pairing.
pub const NOT_PAIRED_YET: Text = t("eşleşme yok", "not paired");
/// Fingerprints before the session starts.
pub const FINGERPRINTS_LATER: Text = t(
    "Parmak izleri ilk ağ işleminden (davet kodu oluştur / katıl / ara) sonra görünür.",
    "Fingerprints appear after the first network action (create invite code / join / call).",
);
/// Trust actions only outside a call.
pub const TRUST_ONLY_OUTSIDE_CALL: Text = t(
    "Bu işlemler yalnız görüşme dışında yapılabilir.",
    "These actions are only possible outside a call.",
);
/// Question title.
pub const FORGET_TITLE: Text = t("Eşleşme silinsin mi?", "Delete the pairing?");
/// Question title.
pub const RENEW_TITLE: Text = t("Kimliğin yenilensin mi?", "Renew your identity?");
/// Question body.
pub const FORGET_BODY: Text = t(
    "Kayıtlı arkadaşın ve bilinen adresi bu bilgisayardan silinir. Yeniden konuşmak için yeni bir \
davetle eşleşmeniz ve güvenlik kelimelerini yeniden karşılaştırmanız gerekir. Bu işlem geri \
alınamaz.",
    "Your saved friend and their known address are deleted from this computer. To talk \
again, you must pair with a new invite and compare the safety words again. This cannot be \
undone.",
);
/// Question body.
pub const RENEW_BODY: Text = t(
    "Bu bilgisayarın SefaVoice kimliği yeniden oluşturulur ve eşleşme silinir. Arkadaşın seni \
yeniden eşleşene kadar arayamaz. Uygulamayı yeniden başlatman gerekir. Bu işlem geri alınamaz.",
    "This computer's SefaVoice identity is created again and the pairing is deleted. Your \
friend cannot call you until you pair again. You need to restart the app. This cannot be \
undone.",
);
/// Confirm button.
pub const FORGET_CONFIRM: Text = t("Evet, eşleşmeyi sil", "Yes, delete the pairing");
/// Confirm button.
pub const RENEW_CONFIRM: Text = t("Evet, kimliğimi yenile", "Yes, renew my identity");
/// "Bu bilgisayar" after a renewal (T012 LOW-2).
pub const RENEWED_FINGERPRINT: Text = t("— (yeniden başlat)", "— (restart the app)");
/// Note on the trust page after a renewal.
pub const RENEWED_NOTE: Text = t(
    "Kimliğin yenilendi. Yeni parmak izi ve güven işlemleri uygulamayı yeniden başlattıktan sonra \
kullanılabilir.",
    "Your identity was renewed. The new fingerprint and the trust actions are available after \
you restart the app.",
);
/// SAS status: buttons open shortly.
pub const SAS_READ_FIRST: Text = t(
    "Kelimeleri arkadaşınla sesli karşılaştır; düğmeler birazdan açılır.",
    "Compare the words with your friend BY VOICE; the buttons turn on in a moment.",
);
/// SAS status: local confirmation sent.
pub const SAS_SENT: Text = t(
    "Onayın gönderildi; karşı tarafın onayı bekleniyor.",
    "Your confirmation was sent; waiting for the other side to confirm.",
);
/// SAS status: the words changed between drawing and clicking.
pub const SAS_CHANGED: Text = t(
    "Kelimeler değişti (yeni bağlantı). Lütfen yeni kelimeleri yeniden karşılaştır.",
    "The words changed (new connection). Please compare the new words again.",
);

// ---------------------------------------------------------------------------
// Statistics and diagnostics (`vm::format`, `vm::diag`)
// ---------------------------------------------------------------------------

/// Statistics page note.
pub const STATS_HINT: Text = t(
    "Yalnız gerçekten ölçülen değerler gösterilir; ölçülmeyenler \"—\". Konuşma gecikmesi \
(ağızdan kulağa) ölçülmüyor.",
    "Only values that are really measured are shown; the others show \"—\". The speech delay \
(mouth to ear) is not measured.",
);
/// Diagnostics: help title.
pub const HELP_TITLE: Text = t("Yardım", "Help");
/// RTT row label: says what it is and what it is not.
pub const RTT_LABEL: Text = t(
    "Ağ gidiş-dönüş süresi (RTT; konuşma gecikmesi değildir)",
    "Network round-trip time (RTT; this is not the speech delay)",
);
/// Connection type.
pub const MODE_LAN: Text = t("yerel ağ", "local network");
/// Connection type.
pub const MODE_DIRECT_V4: Text = t("doğrudan (IPv4)", "direct (IPv4)");
/// Connection type.
pub const MODE_IPV6: Text = t("doğrudan (IPv6)", "direct (IPv6)");
/// Connection type.
pub const MODE_PUNCHED: Text = t("doğrudan (NAT delindi)", "direct (through NAT)");
/// Connection type.
pub const MODE_OVERLAY: Text = t(
    "sanal ağ (ör. Tailscale)",
    "virtual network (e.g. Tailscale)",
);
/// State word.
pub const ON: Text = t("açık", "on");
/// State word.
pub const OFF: Text = t("kapalı", "off");
/// Adaptation on (`{rate}`, `{fec}`: [`ON`]/[`OFF`], `{changes}`: a count).
pub const ADAPT_ON: Text = t(
    "açık — hedef {rate}, kayıp koruması (FEC) {fec}, {changes} değişiklik",
    "on — target {rate}, loss protection (FEC) {fec}, changes: {changes}",
);
/// Statistics row.
pub const STAT_MODE: Text = t("Bağlantı türü", "Connection type");
/// Statistics row.
pub const STAT_JITTER: Text = t("Gelen ses titreşimi (jitter)", "Incoming audio jitter");
/// Statistics row.
pub const STAT_RX_LOSS: Text = t("Gelen kayıp (bu görüşme)", "Incoming loss (this call)");
/// Statistics row.
pub const STAT_TX_LOSS: Text = t(
    "Giden kayıp (karşı tarafın son raporu)",
    "Outgoing loss (the other side's last report)",
);
/// Statistics row.
pub const STAT_WIRE_TX: Text = t("Ağa giden (UDP)", "Sent to the network (UDP)");
/// Statistics row.
pub const STAT_WIRE_RX: Text = t("Ağdan gelen (UDP)", "Received from the network (UDP)");
/// Statistics row.
pub const STAT_BITRATE: Text = t("Ses kodlayıcı bit hızı", "Voice encoder bitrate");
/// Statistics row.
pub const STAT_JITTER_BUFFER: Text = t(
    "Jitter tamponu (derinlik / hedef)",
    "Jitter buffer (depth / target)",
);
/// Statistics row.
pub const STAT_PLC: Text = t("Gizlenen ses (PLC) oranı", "Concealed audio (PLC) rate");
/// Statistics row.
pub const STAT_LATE: Text = t("Geç gelen paket", "Late packets");
/// Statistics row.
pub const STAT_TX_MISS: Text = t(
    "Zamanında işlenemeyen ses dilimi (gönderme)",
    "Audio blocks not processed in time (sending)",
);
/// Statistics row.
pub const STAT_RX_MISS: Text = t(
    "Zamanında işlenemeyen ses dilimi (alma)",
    "Audio blocks not processed in time (receiving)",
);
/// Statistics row.
pub const STAT_TX_DROPPED: Text = t(
    "Gönderim kuyruğunda atılan paket",
    "Packets dropped in the send queue",
);
/// Statistics row.
pub const STAT_RESTARTS: Text = t("Ses motoru yeniden başlatma", "Audio engine restarts");
/// Statistics row.
pub const STAT_ADAPT: Text = t("Ağa uyarlama", "Network adaptation");
/// Statistics and diagnostics row.
pub const DROPPED_EVENTS: Text = t("Gösterilemeyen bildirim", "Notices that could not be shown");
/// Answer.
pub const YES: Text = t("evet", "yes");
/// Answer.
pub const NO: Text = t("hayır", "no");
/// Hotkey state.
pub const HK_NOT_RUNNING: Text = t(
    "kısayol altyapısı çalışmıyor",
    "shortcut system not running",
);
/// Hotkey state.
pub const HK_NONE: Text = t("atanmış kısayol yok", "no shortcut set");
/// Hotkey state.
pub const HK_FAILED: Text = t(
    "KAYIT BAŞARISIZ — kısayollar çalışmıyor",
    "REGISTRATION FAILED — shortcuts not working",
);
/// Hotkey state.
pub const HK_OK: Text = t("kayıtlı", "registered");
/// Settings file state.
pub const LN_OK: Text = t("okundu", "read");
/// Settings file state.
pub const LN_MISSING: Text = t(
    "yoktu, varsayılanlar yazıldı",
    "was missing, defaults written",
);
/// Settings file state.
pub const LN_SANITIZED: Text = t(
    "okundu, bazı değerler düzeltildi",
    "read, some values corrected",
);
/// Settings file state.
pub const LN_NS_RESET: Text = t(
    "okundu, gürültü azaltma ayarı tanınmadı (Hafif)",
    "read, noise reduction setting not recognized (Light)",
);
/// Settings file state.
pub const LN_TOO_NEW: Text = t(
    "daha yeni sürümün dosyası — varsayılanlar, dosyaya dokunulmadı",
    "file from a newer version — defaults, file not touched",
);
/// Settings file state.
pub const LN_INVALID: Text = t(
    "bozuk — varsayılanlar kullanılıyor",
    "damaged — defaults in use",
);
/// Settings file state.
pub const LN_TOO_LARGE: Text = t(
    "çok büyük — varsayılanlar kullanılıyor",
    "too large — defaults in use",
);
/// Settings file state.
pub const LN_UNREADABLE: Text = t(
    "erişilemedi — varsayılanlar kullanılıyor",
    "not accessible — defaults in use",
);
/// Diagnostics row.
pub const DIAG_HOTKEYS: Text = t("Kısayollar", "Shortcuts");
/// Diagnostics row.
pub const DIAG_ELEVATED: Text = t(
    "Ön plandaki program yönetici olarak çalışıyor",
    "Program in the foreground runs as administrator",
);
/// Diagnostics row.
pub const DIAG_PTT_MODE: Text = t("Bas-konuş kipi", "Push-to-talk mode");
/// Diagnostics row.
pub const DIAG_PTT_SENDING: Text = t("Bas-konuş şu an gönderiyor", "Push-to-talk sending now");
/// Diagnostics row.
pub const DIAG_REL_WATCHDOG: Text = t(
    "Bas-konuş zorla bırakıldı: tuş bekçisi",
    "Push-to-talk force-released: key watchdog",
);
/// Diagnostics row.
pub const DIAG_REL_DESKTOP: Text = t("… masaüstü değişimi (UAC)", "… desktop switch (UAC)");
/// Diagnostics row.
pub const DIAG_REL_SESSION: Text = t("… oturum kilidi / kapanış", "… session lock / sign-out");
/// Diagnostics row.
pub const DIAG_REL_ELEVATED: Text = t(
    "… yönetici olarak çalışan program",
    "… program running as administrator",
);
/// Diagnostics row.
pub const DIAG_REL_REG_FAILED: Text = t(
    "… kısayol kaydı başarısız",
    "… shortcut registration failed",
);
/// Diagnostics row.
pub const DIAG_REL_REBIND: Text = t(
    "… kısayollar yeniden kaydedildi",
    "… shortcuts registered again",
);
/// Diagnostics row.
pub const DIAG_TRAY: Text = t("Tepsi simgesi", "Tray icon");
/// Diagnostics row.
pub const DIAG_SETTINGS_FILE: Text = t("Ayar dosyası", "Settings file");
/// Diagnostics row.
pub const DIAG_LAST_SAVE: Text = t("Son ayar kaydı", "Last settings save");
/// Last save failed.
pub const DIAG_SAVE_FAILED: Text = t("BAŞARISIZ", "FAILED");
/// Last save fine.
pub const DIAG_SAVE_OK: Text = t("sorun yok", "no problem");

// ---------------------------------------------------------------------------
// Tray menu (Windows; labels are handed to `sv_platform::tray` at start)
// ---------------------------------------------------------------------------

/// Tray menu: show the window.
#[cfg(any(windows, test))]
pub const TRAY_SHOW: Text = t("Göster", "Show");
// Tray menu "mute" (check item) reuses `MUTE` (same text as the mute button).
/// Tray menu: deafen (check item).
#[cfg(any(windows, test))]
pub const TRAY_DEAFEN: Text = t("Sağırlaştır", "Deafen");
/// Tray menu: quit.
#[cfg(any(windows, test))]
pub const TRAY_QUIT: Text = t("Çıkış", "Quit");

// ---------------------------------------------------------------------------
// Engine texts
// ---------------------------------------------------------------------------

/// macOS: the session could not open the audio device (engine `AUDIO_FAILED` names Windows).
pub const AUDIO_FAILED_MAC: Text = t(
    "Ses aygıtı açılamadı. macOS mikrofon izni sorduysa \"İzin Ver\"e bas ve yeniden dene. İzni \
daha önce reddettiysen Sistem Ayarları → Gizlilik ve Güvenlik → Mikrofon bölümünde SefaVoice'u aç, \
sonra yeniden dene. Mikrofon/hoparlör bağlantısını da kontrol et.",
    "The audio device could not be opened. If macOS asked for microphone access, click \
\"Allow\" and try again. If you refused it before, turn SefaVoice on under System Settings → \
Privacy & Security → Microphone, then try again. Also check the microphone/speaker connection.",
);
/// macOS: the Keychain could not be read or written (engine `STORE_FAILED` names a file).
pub const STORE_FAILED_MAC: Text = t(
    "Anahtar Zinciri'ne erişilemedi. macOS izin sorarsa \"Her Zaman İzin Ver\"i seç ve SefaVoice'u \
yeniden aç.",
    "The Keychain could not be accessed. If macOS asks for permission, choose \"Always Allow\" \
and open SefaVoice again.",
);
/// macOS (T016-C, T016-D10): `PEER_INVITE_LAN_ONLY` with the neutral "güvenlik duvarı".
pub const PEER_INVITE_LAN_ONLY_MAC: Text = t(
    "Karşı tarafa ulaşılamadı: davet kodunda yalnız ev içi adres var. Aynı evdeyseniz güvenlik duvarı engelliyor olabilir. Ayrı evlerdeyseniz bu kodla bağlanılamaz; karşı taraf \"Dış adresimi otomatik bul\"u açıp yeni bir davet oluştursun.",
    "The other side could not be reached: the invite code only has home-network addresses. If \
you are in the same home, the firewall may be blocking it. If you live apart, this code cannot \
connect; the other side should turn on \"Find my outside address automatically\" and create a \
new invite.",
);
/// macOS (T016-C, T016-D10): `RESPONSE_LAN_ONLY` with the neutral "güvenlik duvarı".
pub const RESPONSE_LAN_ONLY_MAC: Text = t(
    "Yanıt kodundaki adreslere ulaşılamadı: kodda yalnız ev içi adres var. Davetin açık. Aynı \
evdeyseniz güvenlik duvarı engelliyor olabilir. Ayrı evlerdeyseniz karşı taraf \"Dış adresimi \
otomatik bul\"u açıp davete yeniden katılsın ve yeni yanıt kodunu göndersin.",
    "The addresses in the reply code could not be reached: the code only has home-network \
addresses. Your invite is open. If you are in the same home, the firewall may be blocking it. If \
you live apart, the other side should turn on \"Find my outside address automatically\", join the \
invite again and send the new reply code.",
);

/// One engine text: the Turkish key (= `text.tr`), its English text and, where the Windows
/// wording does not fit the macOS trial, the macOS variant.
#[derive(Debug, Clone, Copy)]
struct EngineRow {
    text: Text,
    mac: Option<Text>,
}

const fn row(tr: &'static str, en: &'static str) -> EngineRow {
    EngineRow {
        text: t(tr, en),
        mac: None,
    }
}

const fn row_mac(tr: &'static str, en: &'static str, mac: Text) -> EngineRow {
    EngineRow {
        text: t(tr, en),
        mac: Some(mac),
    }
}

/// Every text the engine gives the UI: `sv_engine::session::text` (all of `text::ALL`, tested)
/// and the network error texts of `sv_engine::controller::describe_net_error` (copied here as
/// keys; every `NetError` is tested against this table).
const ENGINE: &[EngineRow] = &[
    row(
        et::INVITE_USED,
        "This invite code was already used. Ask for a new invite.",
    ),
    row(
        et::INVITE_EXPIRED,
        "The invite code has expired. Ask for a new invite.",
    ),
    row(
        et::INVITE_NOT_OPEN,
        "This invite was already used or was cancelled. If you did not use it, someone else may \
have; tell the person who invited you.",
    ),
    row(
        et::KEY_MISMATCH,
        "The other side's identity is not the expected one (the key does not match). For safety, \
no connection was made.",
    ),
    row(
        et::FIREWALL,
        "The other side could not be reached. A firewall may be blocking it; make sure the app is \
open on both sides.",
    ),
    row(
        et::OWN_INVITE,
        "This is your own invite. Send the code to the other side.",
    ),
    row(
        et::NO_CANDIDATES,
        "The invite code has no usable address. Ask for a new invite.",
    ),
    row(
        et::NOT_PAIRED,
        "You are not paired with anyone yet. Pair with an invite first.",
    ),
    row(
        et::BUSY_LOCAL,
        "First end the current call or cancel the invite.",
    ),
    row(
        et::PEER_REJECTED_SAS,
        "The other side did not confirm the safety words. No pairing was made and nothing was \
saved.",
    ),
    row(
        et::LOCAL_REJECTED_SAS,
        "The words were not confirmed. No pairing was made and nothing was saved.",
    ),
    row(
        et::PROVISIONAL_TIMEOUT,
        "The safety words were not confirmed by both sides within 2 minutes; the connection was \
closed. Nothing was saved.",
    ),
    row(
        et::PROVISIONAL_CLOSED,
        "The connection closed before the pairing was finished. Nothing was saved.",
    ),
    row(
        et::PIN_FAILED,
        "The pairing could not be saved. The connection was closed; try again.",
    ),
    row(et::HUNG_UP, "The call ended."),
    row(et::PEER_HUNG_UP, "The other side ended the call."),
    row(
        et::PEER_UNPAIRED,
        "The other side deleted the pairing or renewed their identity. To talk again, pair with \
a new invite.",
    ),
    row(et::LINK_LOST, "The connection was lost."),
    row(et::ROOM_EXPIRED, "The invite expired and was closed."),
    row(
        et::NEW_INVITE_REQUIRED,
        "Could not reconnect. Call the paired person again or create a new invite.",
    ),
    row(et::PEER_FORGOTTEN, "The pairing was deleted."),
    row(
        et::IDENTITY_RENEWED,
        "The identity was renewed and the pairing was deleted. Restart the app for it to take \
effect.",
    ),
    row(
        et::RESTART_REQUIRED,
        "The identity was renewed; restart the app first.",
    ),
    row_mac(
        et::STORE_FAILED,
        "The saved identity/pairing file could not be read or written.",
        STORE_FAILED_MAC,
    ),
    row(
        et::UNSUPPORTED,
        "This action is not supported in this version.",
    ),
    row(
        et::RESPONSE_INVALID,
        "The reply code does not belong to this invite or was copied wrongly. Ask the other side \
for the reply code again.",
    ),
    row(
        et::RESPONSE_NO_ROOM,
        "A reply code can only be entered while an invite is open. First create an invite code and \
send it to your friend.",
    ),
    row(
        et::RESPONSE_ACCEPTED,
        "Reply code received; calling the other side.",
    ),
    row(
        et::RESPONSE_UNREACHABLE,
        "The addresses in the reply code could not be reached. Your invite is open; you are waiting \
for the other side to connect.",
    ),
    row(
        et::WAITING_FOR_HOST,
        "The other side could not be reached directly. Send the reply code to the other side; \
once they paste it, the connection is tried from both sides.",
    ),
    row_mac(
        et::AUDIO_FAILED,
        "The audio device could not be opened. Check the microphone/speaker connection and the \
Windows privacy settings.",
        AUDIO_FAILED_MAC,
    ),
    row(
        et::WAITING_FOR_PEER,
        "You are waiting for the other side to call. If you know their address, you can enter \
it and start the call.",
    ),
    row(
        et::PROTOCOL,
        "An unexpected message came from the other side; the connection was closed.",
    ),
    row(
        et::INTERNAL_ADDRESS_WARNING,
        "This looks like a home-network address; it will not work over the internet. Enter your \
router's outside IP address.",
    ),
    row(
        et::ADDRESS_INVALID,
        "The internet address was not understood. Enter only an IP address, e.g. 203.0.113.7 \
or 203.0.113.7:47820. Domain names cannot be used.",
    ),
    row(
        et::ADDRESS_IPV6_UNSUPPORTED,
        "IPv6 is off. You can turn it on in Settings, or enter an IPv4 address.",
    ),
    row(
        et::ADDRESS_UNUSABLE,
        "This address cannot be used (loopback, 0.0.0.0, broadcast or multicast address). Enter \
your router's outside IP address.",
    ),
    row(
        et::ADDRESS_PORT_ZERO,
        "The port cannot be 0. Leave the port empty or enter a value from 1 to 65535.",
    ),
    row(
        et::PEER_INVITE_LAN_ONLY_WAIT,
        "The other side's invite code only has home-network addresses; if you live apart, they \
cannot be reached directly. Send the reply code to the other side. If that does not work, the \
other side should turn on \"Find my outside address automatically\" and create a new invite.",
    ),
    row_mac(
        et::PEER_INVITE_LAN_ONLY,
        "The other side could not be reached: the invite code only has home-network addresses. \
If you are in the same home, Windows Defender Firewall may be blocking it. If you live apart, \
this code cannot connect; the other side should turn on \"Find my outside address automatically\" \
and create a new invite.",
        PEER_INVITE_LAN_ONLY_MAC,
    ),
    row(
        et::PEER_REJECTED_CALL,
        "The other side did not accept the call.",
    ),
    row(et::NO_ANSWER, "The other side did not answer the call."),
    row(et::MISSED_CALL, "Missed call"),
    row(et::YOU_REJECTED, "You rejected the call."),
    row(et::CALL_CANCELLED, "The call was cancelled."),
    row(
        et::ADDRESS_CODE_INVALID,
        "The address code was not understood or was copied wrongly. Ask the other side for a \
new address code.",
    ),
    row(
        et::ADDRESS_CODE_IS_INVITE,
        "This is an invite code, not an address code. Paste the invite code into the box of the \"I \
got an invite\" step.",
    ),
    row(
        et::ADDRESS_CODE_IS_RESPONSE,
        "This is a reply code, not an address code. A reply code is entered with the \"Paste reply \
code\" button while your invite is open.",
    ),
    row(
        et::ADDRESS_CODE_WRONG_FIELD,
        "This is an address code, not an invite or reply code. Paste the address code into the \
address code box in the \"Call not getting through?\" section.",
    ),
    row(
        et::ADDRESS_CODE_OWN,
        "This is your own address code. Send the code to the person you paired with.",
    ),
    row(
        et::ADDRESS_CODE_NO_USABLE,
        "The address code has no usable address. Ask the other side for a new address code.",
    ),
    row(
        et::ADDRESS_CODE_ACCEPTED,
        "Address code received. Now press \"Call\": the addresses in the code are tried only for \
this call (within 10 minutes).",
    ),
    row(
        et::ADDRESS_CODE_LAN_ONLY,
        "Your address code only has home-network addresses; it will not help if you live apart. \
Turn on \"Find my outside address automatically\" in Settings → Connection and create the code \
again.",
    ),
    row(et::OWN_CODE_V6_ONLY, OWN_CODE_V6_ONLY.en),
    row(
        et::ADDRESS_CODE_STUN_FAILED,
        "Your outside address was not found; the address code only has this computer's local \
addresses. Try creating the code again a little later.",
    ),
    row(
        et::ADDRESS_CODE_FAILED,
        "The address code could not be created: this computer's network address was not found.",
    ),
    row_mac(
        et::RESPONSE_LAN_ONLY,
        "The addresses in the reply code could not be reached: the code only has home-network \
addresses. Your invite is open. If you are in the same home, Windows Defender Firewall may be \
blocking it. If you live apart, the other side should turn on \"Find my outside address \
automatically\", join the invite again and send the new reply code.",
        RESPONSE_LAN_ONLY_MAC,
    ),
    // `describe_net_error` (sv-engine controller.rs), the texts not already above.
    row(
        "Bağlantı ayarlarında bir sorun var. Uygulamayı yeniden başlatmayı dene.",
        "There is a problem with the connection settings. Try restarting the app.",
    ),
    row(
        "Ağ bağlantısı kullanılamıyor. İnternet bağlantını kontrol et.",
        "The network is not available. Check your internet connection.",
    ),
    row(
        "Karşı tarafa ulaşılamadı. Uygulamanın açık olduğundan ve internetin çalıştığından emin ol; \
güvenlik duvarı engelliyor olabilir.",
        "The other side could not be reached. Make sure the app is open and the internet works; \
a firewall may be blocking it.",
    ),
    row("Bağlantı kapandı.", "The connection closed."),
    row(
        "Karşı taraftan anlaşılamayan veri geldi; bağlantı kapatıldı.",
        "Data that could not be understood came from the other side; the connection was closed.",
    ),
    row(
        "İki uygulamanın sürümü uyumsuz. İkiniz de güncel sürümü kullanın.",
        "The two apps' versions do not match. Both of you should use the current version.",
    ),
    row(
        "Bu davet artık geçerli değil. Yeni bir davet iste.",
        "This invite is no longer valid. Ask for a new invite.",
    ),
    row(
        "Karşı taraf şu anda başka bir görüşmede. Biraz sonra yeniden dene.",
        "The other side is in another call right now. Try again a little later.",
    ),
    row(
        "Karşı taraf bağlantıyı kabul etmedi. Davet kodunu kontrol et.",
        "The other side did not accept the connection. Check the invite code.",
    ),
    row(
        "Davet kodu geçersiz. Kodu eksiksiz kopyaladığından emin ol.",
        "The invite code is not valid. Make sure you copied the whole code.",
    ),
    row(
        "Karşı tarafın kimliği beklenenden farklı. Güvenlik için bağlantı kurulmadı.",
        "The other side's identity is not the expected one. For safety, no connection was made.",
    ),
    row("Bağlantı kurulamadı.", "The connection could not be made."),
];

/// An engine text as this build shows it in `lang`. Windows + Turkish: the key itself, byte
/// for byte. macOS: the texts that name Windows (or its record file) get their macOS variant.
/// A text missing from the table (none today; tested) is shown as the engine gave it.
pub fn engine_text(lang: Lang, c: Caps, m: &'static str) -> &'static str {
    if lang == Lang::Tr && c.windows_texts {
        return m;
    }
    match ENGINE.iter().find(|r| r.text.tr == m) {
        Some(r) => {
            let text = if c.windows_texts {
                r.text
            } else {
                r.mac.unwrap_or(r.text)
            };
            text.get(lang)
        }
        None => m,
    }
}

/// Every app text of this table (completeness against this file's source is tested).
#[cfg(test)]
pub const ALL: &[Text] = &[
    PAGE_CALL,
    PAGE_SETTINGS,
    PAGE_TRUST,
    PAGE_STATS,
    PAGE_DIAG,
    BEFORE_YOU_START,
    UNDERSTOOD_CONTINUE,
    CANCEL,
    FIREWALL_NOTE,
    MAC_FIRST_USE_NOTE,
    STATUS_LINE,
    PTT_HELD,
    PTT_RELEASED,
    PEER_DEAFENED,
    PEER_MUTED,
    PEER_MIC_ON,
    THIS_ADDRESS,
    CONNECTING_HINT,
    SAS_TIMEOUT_HINT,
    RETRY_NOW,
    HANGUP_PROVISIONAL,
    HANGUP,
    CREATE_ROOM,
    INTERNET_ADDR_HINT,
    JOIN,
    PEER_ADDR_HINT,
    CALL,
    STORED_ADDRESS_YES,
    STORED_ADDRESS_NO,
    CREATE_ADDRESS_CODE,
    COPY_ADDRESS_CODE,
    USE_ADDRESS_CODE,
    INVITE_READY,
    COPY_INVITE,
    INVITE_PREPARING,
    RESPONSE_PROMPT,
    ENTER_RESPONSE,
    CLOSE_ROOM,
    RESPONSE_OUT_HINT,
    COPY_RESPONSE,
    RESPONSE_HAS_ADDRESS,
    STUN_LABEL,
    IPV6_LABEL,
    IPV6_EXPLAIN,
    IPV6_STATUS_OFF,
    IPV6_STATUS_UNAVAILABLE,
    IPV6_AFTER_RESTART,
    IPV6_STATUS_ON,
    SAS_PREPARING,
    SAS_TITLE,
    SAS_COMPARE,
    SAS_REPLACES,
    SAS_PEER_CONFIRMED,
    SAS_SAME,
    SAS_DIFFERENT,
    TALK_HOLD,
    TALK_OFF_HINT,
    TALK_ON,
    TALK_TIME_UP,
    TALK_MUTED_NOTE,
    TALK_DEAFENED_NOTE,
    TALK_PTT_KEY_NOTE,
    TALK_AFTER,
    MIC_STATE_OFF,
    MIC_STATE_ON,
    MIC_STATE_APPLYING,
    MUTE_UNCONFIRMED,
    DEAFENED_STATE,
    UNMUTE,
    MUTE,
    UNDEAFEN,
    DEAFEN,
    AUDIO_DEVICE_NOT_RUNNING,
    MIC_TEST_TITLE,
    LOOPBACK_LABEL,
    STOP_TEST,
    START_TEST,
    TIME_LEFT,
    PRIVACY_NOTE,
    LOOPBACK_HINT,
    AB_HINT,
    BLOCKED_IN_CALL,
    PHASE_STARTING,
    PHASE_RUNNING,
    PHASE_TIME_UP,
    PHASE_STOPPED,
    PHASE_NO_BACKEND,
    PHASE_FAILED,
    CAPTURE_FAILED_WINDOWS,
    CAPTURE_FAILED_MAC,
    NO_LOOPBACK,
    METER_ME_MUTED,
    METER_ME_BLOCKED,
    METER_ME_TALKING,
    METER_ME_SILENT,
    METER_PEER_TALKING,
    METER_PEER_SILENT,
    METER_TEST_SOUND,
    METER_TEST_SILENT,
    SECTION_SOUND,
    SECTION_DEVICES,
    SECTION_QUALITY,
    SECTION_KEYS,
    SECTION_NETWORK,
    SECTION_WINDOW,
    SECTION_ADVANCED,
    SECTION_ADDRESSES,
    STUN_SERVER_LABEL,
    LANGUAGE_LABEL,
    LANG_AUTO,
    ADAPTIVE_LABEL,
    PORT_LABEL,
    NO_UPNP,
    CLOSE_TO_TRAY_LABEL,
    START_HIDDEN_LABEL,
    HIDE_NOW,
    MIC_LABEL,
    SPEAKER_LABEL,
    REFRESH_DEVICES,
    LIST_DEVICES,
    LISTING,
    DEVICES_FAILED,
    PTT_LABEL,
    KEY_UNASSIGNED,
    PRESS_A_KEY,
    ASSIGN_KEY,
    REMOVE_KEY,
    MODE_RAW_LABEL,
    MODE_STRONG_LABEL,
    MODE_LIGHT_LABEL,
    MODE_RAW_HINT,
    MODE_STRONG_HINT,
    MODE_LIGHT_HINT,
    MODE_HIGH_LABEL,
    MODE_HIGH_HINT,
    NOT_YET_ECHO,
    NOT_YET_RX,
    STANDBY_LABEL,
    STANDBY_EXPLAIN,
    STANDBY_EXPLAIN_MAC,
    LOAD_SANITIZED,
    LOAD_NS_RESET,
    LOAD_TOO_NEW,
    LOAD_INVALID,
    LOAD_UNREADABLE,
    SAVE_BLOCKED,
    PORT_INVALID,
    RESTART_NOTE,
    AUTOSTART_LABEL,
    AUTOSTART_LABEL_MAC,
    AUTOSTART_OTHER,
    AUTOSTART_UNREADABLE,
    AUTOSTART_CHANGE_FAILED,
    AUTOSTART_HINT,
    STUN_CONSENT,
    STUN_CONSENT_MAC,
    STUN_SERVER_INVALID,
    FOLLOW_DEFAULT_WINDOWS,
    FOLLOW_DEFAULT_MAC,
    DEVICE_MISSING,
    DEVICE_SELECTED,
    DEVICE_UNNAMED,
    DEVICE_IS_DEFAULT,
    MISSING_WARNING_WINDOWS,
    MISSING_WARNING_MAC,
    NO_MIC_WINDOWS,
    NO_MIC_MAC,
    NO_SPEAKER,
    SLOT_PTT,
    SLOT_MUTE,
    SLOT_DEAFEN,
    REFUSE_LEFT_RIGHT,
    REFUSE_KEY,
    REFUSE_WIN,
    REFUSE_KEY_MAC,
    REFUSE_CMD,
    REFUSE_MAC_LOCK,
    REFUSE_MAC_MISSING,
    MOVED_FROM_OTHER,
    PTT_NEEDS_KEY,
    KEY_TIMEOUT,
    KEY_MOUSE_MIDDLE,
    KEY_MOUSE_SIDE1,
    KEY_MOUSE_SIDE2,
    KEY_MOUSE_N,
    KEY_SPACE,
    KEY_BACKSPACE,
    KEY_LEFT,
    KEY_UP,
    KEY_RIGHT,
    KEY_DOWN,
    KEY_LSHIFT,
    KEY_RSHIFT,
    KEY_LCTRL,
    KEY_RCTRL,
    KEY_LALT,
    KEY_RALT,
    KEY_LOPTION,
    KEY_ROPTION,
    KEY_OTHER,
    STATE_IDLE,
    STATE_LISTENING,
    STATE_CONNECTING,
    STATE_AUTHENTICATING,
    STATE_PROVISIONAL,
    STATE_CONNECTED,
    STATE_RECONNECTING,
    STATE_NEW_INVITE,
    STATE_RINGING_IN,
    STATE_RINGING_OUT,
    INCOMING_CALL,
    CALLER_RINGING,
    STANDBY_ON,
    ACCEPT_LABEL,
    REJECT_LABEL,
    RECONNECTING,
    NEW_INVITE_GUIDE_PAIRED,
    NEW_INVITE_GUIDE_UNPAIRED,
    INVITE_HAS_ADDRESS,
    ADDRESS_CODE_HINT,
    ADDRESS_CODE_HAS_ADDRESS,
    PAIR_TITLE,
    PAIR_HINT,
    PAIR_I_INVITE,
    PAIR_I_WAS_INVITED,
    PAIR_ALREADY,
    REPAIR_WARNING,
    BACK,
    PLACE_QUESTION,
    PLACE_SAME,
    PLACE_APART,
    CONSENT_TITLE,
    CONSENT_BODY,
    CONSENT_BODY_MAC,
    CONSENT_YES,
    CONSENT_NO,
    STEP_INVITE_1,
    STEP_INVITE_1_HINT,
    STEP_INVITE_2,
    STEP_INVITE_2_HINT,
    STEP_JOIN_1,
    STEP_JOIN_1_HINT,
    STEP_JOIN_2,
    STEP_JOIN_2_WAIT,
    IDLE_PAIRED,
    IDLE_UNKNOWN,
    IDLE_BOTH_PRESS,
    REPAIR_LINK,
    FORGET_LINK,
    HELP_NOT_REACHING,
    STANDBY_WHAT,
    IN_CALL_STATUS,
    QUALITY_LINE,
    QUALITY_GOOD,
    QUALITY_FAIR,
    QUALITY_POOR,
    QUALITY_MEASURING,
    FOOTER_PRIVACY,
    PEER_NAME,
    PAIR_I_INVITE_SUB,
    PAIR_I_WAS_INVITED_SUB,
    PLACE_HINT,
    PLACE_SAME_SUB,
    PLACE_APART_SUB,
    PTT_OFF_LINE,
    MAC_NO_TRAY,
    MAC_NO_AUTOSTART,
    BUSY,
    START_FAILED,
    HOTKEYS_NOT_APPLIED,
    ADDRESS_FIX_INVALID,
    ADDRESS_FIX_UNUSABLE,
    ADDRESS_FORMAT,
    ADDRESS_IPV6,
    PAIRED_DONE,
    CLIPBOARD_UNAVAILABLE,
    CLIPBOARD_EMPTY,
    NOT_IN_MAC_TRIAL,
    HOTKEYS_NOT_STARTED,
    COPIED_WINDOWS,
    COPIED_MAC,
    HELP_MAC_PERMISSIONS,
    HELP_MAC_KEYCHAIN,
    HELP_MAC_TRIAL,
    HELP_MAC_INPUT_MONITORING,
    PERM_OK,
    PERM_NEEDED,
    PERM_ASK,
    PERM_REQUESTED,
    PERM_NOT_RUNNING,
    PERM_NEW_BUILD,
    KEY_NOT_ON_MAC,
    HK_NO_PERMISSION,
    AUDIO_STREAM_LOST_MAC,
    BLUETOOTH,
    HOTKEYS_FAILED,
    PTT_UNAVAILABLE,
    PTT_NEEDS_PERMISSION,
    PTT_KEY_UNUSABLE_MAC,
    HOTKEYS_FAILED_MAC,
    ELEVATED_PTT,
    AUDIO_STREAM_LOST,
    NS_FALLBACK,
    NS_HIGH_FAILED,
    SAVE_FAILED,
    OWN_CODE_LAN_ONLY,
    OWN_CODE_V6_ONLY,
    STUN_FAILED,
    PORT_FALLBACK,
    DIAG_PORT_MAPPED_DIFFERS,
    HELP_FIREWALL,
    HELP_SMART_APP_CONTROL,
    HELP_ELEVATED_GAME,
    FINGERPRINTS_TITLE,
    FINGERPRINT_HINT,
    THIS_COMPUTER,
    PAIRED_SIBLING,
    NOT_PAIRED_YET,
    FINGERPRINTS_LATER,
    TRUST_ONLY_OUTSIDE_CALL,
    FORGET_TITLE,
    RENEW_TITLE,
    FORGET_BODY,
    RENEW_BODY,
    FORGET_CONFIRM,
    RENEW_CONFIRM,
    RENEWED_FINGERPRINT,
    RENEWED_NOTE,
    SAS_READ_FIRST,
    SAS_SENT,
    SAS_CHANGED,
    STATS_HINT,
    HELP_TITLE,
    RTT_LABEL,
    MODE_LAN,
    MODE_DIRECT_V4,
    MODE_IPV6,
    MODE_PUNCHED,
    MODE_OVERLAY,
    ON,
    OFF,
    ADAPT_ON,
    STAT_MODE,
    STAT_JITTER,
    STAT_RX_LOSS,
    STAT_TX_LOSS,
    STAT_WIRE_TX,
    STAT_WIRE_RX,
    STAT_BITRATE,
    STAT_JITTER_BUFFER,
    STAT_PLC,
    STAT_LATE,
    STAT_TX_MISS,
    STAT_RX_MISS,
    STAT_TX_DROPPED,
    STAT_RESTARTS,
    STAT_ADAPT,
    DROPPED_EVENTS,
    YES,
    NO,
    HK_NOT_RUNNING,
    HK_NONE,
    HK_FAILED,
    HK_OK,
    LN_OK,
    LN_MISSING,
    LN_SANITIZED,
    LN_NS_RESET,
    LN_TOO_NEW,
    LN_INVALID,
    LN_TOO_LARGE,
    LN_UNREADABLE,
    DIAG_HOTKEYS,
    DIAG_ELEVATED,
    DIAG_PTT_MODE,
    DIAG_PTT_SENDING,
    DIAG_REL_WATCHDOG,
    DIAG_REL_DESKTOP,
    DIAG_REL_SESSION,
    DIAG_REL_ELEVATED,
    DIAG_REL_REG_FAILED,
    DIAG_REL_REBIND,
    DIAG_TRAY,
    DIAG_SETTINGS_FILE,
    DIAG_LAST_SAVE,
    DIAG_SAVE_FAILED,
    DIAG_SAVE_OK,
    AUDIO_FAILED_MAC,
    STORE_FAILED_MAC,
    PEER_INVITE_LAN_ONLY_MAC,
    RESPONSE_LAN_ONLY_MAC,
    TRAY_SHOW,
    TRAY_DEAFEN,
    TRAY_QUIT,
];

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::super::caps::{MAC_TRIAL, WINDOWS};
    use super::*;

    const TURKISH_LETTERS: &[char] = &['ç', 'ğ', 'ı', 'ö', 'ş', 'ü', 'Ç', 'Ğ', 'İ', 'Ö', 'Ş', 'Ü'];

    fn has_turkish_letter(s: &str) -> bool {
        s.chars().any(|c| TURKISH_LETTERS.contains(&c))
    }

    /// `{name}` placeholders of a text, sorted.
    fn placeholders(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(i) = rest.find('{') {
            let after = &rest[i + 1..];
            match after.find('}') {
                Some(j) => {
                    let name = &after[..j];
                    if !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                    {
                        out.push(name);
                    }
                    rest = &after[j + 1..];
                }
                None => break,
            }
        }
        out.sort_unstable();
        out
    }

    /// The checkout may have CRLF line endings (the Windows CI runner has no
    /// `.gitattributes`); every source scan below works on `\n` only.
    fn lf(src: &str) -> String {
        src.replace("\r\n", "\n")
    }

    /// The part of a source file before its first column-0 `#[cfg(test)]` line.
    fn non_test_part(src: &str) -> String {
        let src = lf(src);
        match src.find("\n#[cfg(test)]\n") {
            Some(i) => src[..i].to_owned(),
            None => src,
        }
    }

    /// Names of the `pub const NAME: Text` declarations of the table's source.
    fn table_names(src: &str) -> Vec<String> {
        // rustfmt may break a long declaration after `=`.
        non_test_part(src)
            .replace(": Text =\n    t(", ": Text = t(")
            .lines()
            .filter_map(|l| l.strip_prefix("pub const "))
            .filter_map(|l| {
                l.strip_suffix(": Text = t(")
                    .or_else(|| l.split_once(": Text = t(\"").map(|(name, _)| name))
            })
            .map(str::to_owned)
            .collect()
    }

    fn crlf(src: &str) -> String {
        lf(src).replace('\n', "\r\n")
    }

    /// Every `pub const NAME: Text` of this file's non-test part is in [`ALL`] exactly once.
    #[test]
    fn all_lists_every_text_of_the_table() {
        let mut declared = table_names(include_str!("i18n.rs"));
        declared.sort_unstable();
        let n = declared.len();
        declared.dedup();
        assert_eq!(declared.len(), n, "duplicate names");
        assert!(n > 250, "{n}");
        assert_eq!(
            n,
            ALL.len(),
            "a Text constant is missing from ALL (or listed twice)"
        );
        // The entries are distinct values (no constant listed twice by mistake).
        for (i, a) in ALL.iter().enumerate() {
            for b in &ALL[i + 1..] {
                assert_ne!(a, b, "{a:?} listed twice or two equal constants");
            }
        }
    }

    /// No empty text; English never contains a Turkish letter and differs from the Turkish;
    /// both languages carry the same placeholders.
    #[test]
    fn every_table_text_is_translated() {
        for x in ALL {
            assert!(!x.tr.trim().is_empty(), "{x:?}");
            assert!(!x.en.trim().is_empty(), "{x:?}");
            assert!(
                !has_turkish_letter(x.en),
                "Turkish letter in English: {}",
                x.en
            );
            assert_ne!(x.tr, x.en, "not translated: {}", x.tr);
            assert_eq!(placeholders(x.tr), placeholders(x.en), "{x:?}");
            // No leftover source indentation inside an English text.
            assert!(!x.en.contains("  "), "double space: {}", x.en);
        }
        for e in [ENDONYM_TR, ENDONYM_EN] {
            assert!(!e.is_empty());
        }
    }

    /// Every engine text (`text::ALL`) and every network error text has a row; every row's
    /// English is a real translation.
    #[test]
    fn every_engine_text_has_an_english_row() {
        for m in et::ALL {
            let rows: Vec<_> = ENGINE.iter().filter(|r| r.text.tr == *m).collect();
            assert_eq!(rows.len(), 1, "missing or duplicate row: {m}");
        }
        for (i, r) in ENGINE.iter().enumerate() {
            for o in &ENGINE[i + 1..] {
                assert_ne!(r.text.tr, o.text.tr, "duplicate key");
            }
            for x in [Some(r.text), r.mac].into_iter().flatten() {
                assert!(!x.en.trim().is_empty(), "{x:?}");
                assert!(!x.tr.trim().is_empty(), "{x:?}");
                assert_ne!(x.tr, x.en, "{}", x.tr);
                assert!(!has_turkish_letter(x.en), "{}", x.en);
                assert!(!x.en.contains("  "), "double space: {}", x.en);
                assert_eq!(placeholders(x.tr), placeholders(x.en));
            }
        }
        for m in et::ALL {
            for lang in [Lang::Tr, Lang::En] {
                for c in [WINDOWS, MAC_TRIAL] {
                    let s = engine_text(lang, c, m);
                    assert!(!s.is_empty());
                    if lang == Lang::En {
                        assert!(!has_turkish_letter(s), "{s}");
                        assert_ne!(s, *m);
                    }
                    if c == MAC_TRIAL {
                        assert!(!s.contains("Windows"), "{s}");
                    }
                }
            }
        }
    }

    /// Variant names of `pub enum NetError` in `sv-net`'s source (CRLF-safe).
    fn net_error_variants(src: &str) -> Vec<String> {
        let src = lf(src);
        let body = &src[src.find("pub enum NetError {").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        body.lines()
            .skip(1)
            .map(str::trim)
            .filter(|l| !l.starts_with("//") && !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let name: String = l
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                (!name.is_empty() && name.starts_with(|c: char| c.is_ascii_uppercase()))
                    .then_some(name)
            })
            .collect()
    }

    /// The texts the engine builds from a `NetError` (`net_error_text`, `join_error_text`,
    /// `describe_net_error`) are all rows of the table.
    #[test]
    fn every_network_error_text_has_a_row() {
        use sv_core::net::CloseCode;
        use sv_core::net::control::AuthResultCode;
        use sv_engine::controller::describe_net_error;
        use sv_engine::session::{join_error_text, net_error_text};
        use sv_net::error::NetError;
        // Every `AuthResultCode`, walked through an exhaustive `match`: a new code does not
        // compile until it is placed in this chain (and so gets checked below).
        fn next_code(c: Option<AuthResultCode>) -> Option<AuthResultCode> {
            use AuthResultCode as A;
            match c {
                None => Some(A::Accepted),
                Some(A::Accepted) => Some(A::InviteAlreadyUsed),
                Some(A::InviteAlreadyUsed) => Some(A::InviteExpired),
                Some(A::InviteExpired) => Some(A::InviteRevoked),
                Some(A::InviteRevoked) => Some(A::AuthFailed),
                Some(A::AuthFailed) => Some(A::VersionMismatch),
                Some(A::VersionMismatch) => Some(A::Busy),
                Some(A::Busy) => None,
            }
        }
        let codes: Vec<AuthResultCode> =
            std::iter::successors(next_code(None), |c| next_code(Some(*c))).collect();
        assert_eq!(codes.len(), 7);
        let mut all = vec![
            NetError::Crypto,
            NetError::Config,
            NetError::Io(std::io::ErrorKind::AddrInUse),
            NetError::ConnectFailed,
            NetError::Closed(None),
            NetError::Closed(Some(CloseCode::Normal)),
            NetError::Timeout,
            NetError::Wire(sv_core::error::WireError::TooShort),
            NetError::ProtocolViolation,
            NetError::VersionMismatch,
            NetError::InvalidInvite,
            NetError::InviteExpired,
            NetError::EndpointClosed,
            NetError::PeerKeyMismatch,
            NetError::RejectedByPeer,
            NetError::InvalidResponse,
            NetError::StunDisabled,
            NetError::StunFailed,
        ];
        all.extend(codes.into_iter().map(NetError::AuthRejected));
        // `NetError` is `#[non_exhaustive]` in `sv-net`, so this crate cannot match it
        // exhaustively (stable Rust): instead every variant declared in its source must have
        // a sample above, so a new variant fails this test rather than falling back to Turkish.
        let declared = net_error_variants(include_str!("../../../sv-net/src/error.rs"));
        assert!(declared.len() >= 18, "{declared:?}");
        for v in &declared {
            assert!(
                all.iter().any(|e| {
                    let d = format!("{e:?}");
                    d == *v || d.starts_with(&format!("{v}("))
                }),
                "NetError::{v} has no sample in this test"
            );
        }
        for e in all {
            for m in [
                net_error_text(&e),
                join_error_text(&e),
                describe_net_error(&e),
            ] {
                assert!(
                    ENGINE.iter().any(|r| r.text.tr == m),
                    "{e:?}: no row for {m}"
                );
                assert!(
                    !has_turkish_letter(engine_text(Lang::En, WINDOWS, m)),
                    "{m}"
                );
            }
        }
    }

    /// Windows + Turkish shows the engine's own bytes; macOS gets its variants; English never
    /// falls back to Turkish.
    #[test]
    fn engine_text_per_language_and_build() {
        for m in et::ALL {
            assert!(core::ptr::eq(engine_text(Lang::Tr, WINDOWS, m), *m));
        }
        assert_eq!(
            engine_text(Lang::Tr, MAC_TRIAL, et::AUDIO_FAILED),
            AUDIO_FAILED_MAC.tr
        );
        assert_eq!(
            engine_text(Lang::En, MAC_TRIAL, et::AUDIO_FAILED),
            AUDIO_FAILED_MAC.en
        );
        assert_eq!(
            engine_text(Lang::Tr, MAC_TRIAL, et::STORE_FAILED),
            STORE_FAILED_MAC.tr
        );
        assert_eq!(
            engine_text(Lang::Tr, MAC_TRIAL, et::RESPONSE_ACCEPTED),
            et::RESPONSE_ACCEPTED
        );
        assert_eq!(
            engine_text(Lang::En, WINDOWS, et::RESPONSE_ACCEPTED),
            "Reply code received; calling the other side."
        );
        // The macOS variants say the same with the neutral firewall wording.
        for (w, m) in [
            (et::PEER_INVITE_LAN_ONLY, PEER_INVITE_LAN_ONLY_MAC),
            (et::RESPONSE_LAN_ONLY, RESPONSE_LAN_ONLY_MAC),
        ] {
            assert_eq!(
                w.replace("Windows güvenlik duvarı", "güvenlik duvarı"),
                m.tr
            );
            let we = engine_text(Lang::En, WINDOWS, w);
            assert_eq!(
                we.replace("Windows Defender Firewall", "the firewall"),
                m.en
            );
        }
        // Unknown text: shown as given.
        assert_eq!(engine_text(Lang::En, WINDOWS, "x"), "x");
        assert_eq!(
            Message::Engine(et::HUNG_UP).get(Lang::En, WINDOWS),
            "The call ended."
        );
        assert_eq!(Message::App(BUSY).get(Lang::Tr, MAC_TRIAL), BUSY.tr);
    }

    /// Security wording kept in English: the codes carry the network address and go only to
    /// the friend, the words are compared by voice, no call starts audio before accepting, and
    /// the STUN consent says what the server sees.
    #[test]
    fn english_security_texts_keep_their_meaning() {
        for x in [INVITE_HAS_ADDRESS, ADDRESS_CODE_HAS_ADDRESS] {
            assert!(x.en.contains("network address (IP)"), "{}", x.en);
            assert!(x.en.contains("only"), "{}", x.en);
        }
        assert!(RESPONSE_HAS_ADDRESS.en.contains("network address"));
        assert!(SAS_COMPARE.en.contains("BY VOICE"));
        assert!(SAS_COMPARE.en.contains("All four words"));
        assert!(SAS_READ_FIRST.en.contains("BY VOICE"));
        assert!(
            INCOMING_CALL
                .en
                .contains("No audio starts until you accept")
        );
        assert!(
            STANDBY_EXPLAIN
                .en
                .contains("no audio starts until you accept")
        );
        assert!(
            STUN_CONSENT
                .en
                .contains("only sees your outside IP address and the time")
        );
        assert!(STUN_CONSENT.en.contains("no audio goes through it"));
        assert!(STUN_CONSENT.en.contains("take it back"));
        assert!(STORED_ADDRESS_YES.tr.contains("Kayıtlı adres var"));
        for x in [STORED_ADDRESS_YES, STORED_ADDRESS_NO] {
            for s in [x.tr, x.en] {
                assert!(!s.chars().any(|c| c.is_ascii_digit()), "{s}");
            }
        }
    }

    #[test]
    fn locale_mapping() {
        for l in [
            "tr",
            "tr-TR",
            "tr_TR",
            "TR-tr",
            " tr-TR ",
            "tr_TR.UTF-8",
            "tr@x",
        ] {
            assert_eq!(lang_from_locale(Some(l)), Lang::Tr, "{l}");
        }
        for l in [
            "en-US",
            "de-DE",
            "",
            "t",
            "tra",
            "az-Latn-AZ",
            "en_GB",
            "tR-",
        ] {
            let want = if l.trim().to_ascii_lowercase().starts_with("tr-") {
                Lang::Tr
            } else {
                Lang::En
            };
            assert_eq!(lang_from_locale(Some(l)), want, "{l}");
        }
        assert_eq!(lang_from_locale(None), Lang::En);
        // Windows display language (LANGID).
        assert_eq!(lang_from_langid(0x041F), Lang::Tr);
        assert_eq!(lang_from_langid(0x001F), Lang::Tr);
        assert_eq!(lang_from_langid(0x0409), Lang::En);
        assert_eq!(lang_from_langid(0x0809), Lang::En);
        assert_eq!(lang_from_langid(0x0407), Lang::En);
        assert_eq!(lang_from_langid(0), Lang::En);
        assert_eq!(
            lang_from_langid(0xFC1F),
            Lang::Tr,
            "sublanguage bits are ignored"
        );
        assert_eq!(resolve(UiLanguage::Auto, Lang::Tr), Lang::Tr);
        assert_eq!(resolve(UiLanguage::Auto, Lang::En), Lang::En);
        for os in [Lang::Tr, Lang::En] {
            assert_eq!(resolve(UiLanguage::Tr, os), Lang::Tr);
            assert_eq!(resolve(UiLanguage::En, os), Lang::En);
        }
        let c = language_choices(Lang::En);
        assert_eq!(
            c.map(|(l, _)| l),
            [UiLanguage::Auto, UiLanguage::Tr, UiLanguage::En]
        );
        assert_eq!(c[0].1, LANG_AUTO.en);
        assert_eq!(language_choices(Lang::Tr)[0].1, LANG_AUTO.tr);
        assert_eq!((c[1].1, c[2].1), ("Türkçe", "English"));
    }

    #[test]
    fn fill_templates() {
        assert_eq!(fill(STATUS_LINE.en, &[("state", "Idle")]), "Status: Idle");
        assert_eq!(
            fill(THIS_ADDRESS.tr, &[("ip", "1.2.3.4"), ("port", "5")]),
            "Bu bilgisayarın adresi: 1.2.3.4:5"
        );
        assert_eq!(fill("a {x} b", &[]), "a {x} b");
        assert_eq!(fill("{x}{x}", &[("x", "{x}")]), "{x}{x}");
        assert_eq!(fill("open {", &[("x", "1")]), "open {");
        assert_eq!(fill("ü{n}ş", &[("n", "ç")]), "üçş");
        // Every template's placeholders are filled in both languages.
        for x in ALL {
            for s in [x.tr, x.en] {
                let names = placeholders(s);
                let args: Vec<(&str, &str)> = names.iter().map(|n| (*n, "V")).collect();
                let out = fill(s, &args);
                assert!(placeholders(&out).is_empty(), "{s}");
            }
        }
    }

    /// Raw string start at `i` (`r"`, `r#"`, `br"`, `br#"` …): index after the opening quote
    /// and the number of `#`.
    fn raw_start(c: &[char], i: usize) -> Option<(usize, usize)> {
        let mut j = i;
        if c.get(j) == Some(&'b') {
            j += 1;
        }
        if c.get(j) != Some(&'r') {
            return None;
        }
        j += 1;
        let mut hashes = 0;
        while c.get(j) == Some(&'#') {
            hashes += 1;
            j += 1;
        }
        (c.get(j) == Some(&'"')).then_some((j + 1, hashes))
    }

    /// Strips comments and returns the string literals of Rust source (enough of a lexer for
    /// this crate: line/block comments, normal/byte/raw strings, char literals, lifetimes).
    fn string_literals(src: &str) -> Vec<String> {
        let c: Vec<char> = src.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        let ident = |ch: char| ch.is_alphanumeric() || ch == '_';
        while i < c.len() {
            let prev = if i > 0 { c[i - 1] } else { ' ' };
            match c[i] {
                '/' if c.get(i + 1) == Some(&'/') => {
                    while i < c.len() && c[i] != '\n' {
                        i += 1;
                    }
                }
                '/' if c.get(i + 1) == Some(&'*') => {
                    let mut depth = 1;
                    i += 2;
                    while i < c.len() && depth > 0 {
                        if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                            depth += 1;
                            i += 2;
                        } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                            depth -= 1;
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                }
                'r' | 'b' if !ident(prev) && raw_start(&c, i).is_some() => {
                    let (mut j, hashes) = raw_start(&c, i).unwrap();
                    let mut s = String::new();
                    while j < c.len() {
                        if c[j] == '"' && (0..hashes).all(|k| c.get(j + 1 + k) == Some(&'#')) {
                            j += 1 + hashes;
                            break;
                        }
                        s.push(c[j]);
                        j += 1;
                    }
                    out.push(s);
                    i = j;
                }
                '"' => {
                    let mut j = i + 1;
                    let mut s = String::new();
                    while j < c.len() && c[j] != '"' {
                        if c[j] == '\\' {
                            s.push(c[j]);
                            j += 1;
                        }
                        if j < c.len() {
                            s.push(c[j]);
                        }
                        j += 1;
                    }
                    out.push(s);
                    i = j + 1;
                }
                '\'' => {
                    // Char literal ('x', '\n', '\''), or a lifetime / label ('a).
                    if c.get(i + 1) == Some(&'\\') {
                        let mut j = i + 3;
                        while j < c.len() && c[j] != '\'' {
                            j += 1;
                        }
                        i = j + 1;
                    } else if c.get(i + 2) == Some(&'\'') {
                        out.push(c[i + 1].to_string());
                        i += 3;
                    } else {
                        i += 1;
                    }
                }
                _ => i += 1,
            }
        }
        out
    }

    #[test]
    fn lexer_finds_literals_and_skips_comments() {
        let src = "// \"çok\"\n/* \"ğ\" /* \"ş\" */ */ let a = \"ı\"; let b = r#\"ö\"#; \
                   let c = 'ü'; let q = '\\''; let d: &'static str = \"x\\\"ş\"; fn f<'a>() {} // ç\n\
                   let e = b\"z\"; let f = br\"y\"; let g = r\"\\\";";
        let l = string_literals(src);
        assert_eq!(l, ["ı", "ö", "ü", "x\\\"ş", "z", "y", "\\"]);
    }

    /// The files the "no literal left" scans read.
    fn scanned_sources() -> [(&'static str, &'static str); 22] {
        [
            ("ui.rs", include_str!("../ui.rs")),
            ("app.rs", include_str!("../app.rs")),
            // T021: the shared drawing parts and the theme/font module.
            ("ui_kit.rs", include_str!("../ui_kit.rs")),
            ("ui_theme.rs", include_str!("../ui_theme.rs")),
            ("vm/mod.rs", include_str!("mod.rs")),
            ("vm/beep.rs", include_str!("beep.rs")),
            ("vm/caps.rs", include_str!("caps.rs")),
            ("vm/confirm.rs", include_str!("confirm.rs")),
            ("vm/connection.rs", include_str!("connection.rs")),
            ("vm/devices.rs", include_str!("devices.rs")),
            ("vm/diag.rs", include_str!("diag.rs")),
            ("vm/format.rs", include_str!("format.rs")),
            ("vm/hotkey.rs", include_str!("hotkey.rs")),
            ("vm/look.rs", include_str!("look.rs")),
            ("vm/meter.rs", include_str!("meter.rs")),
            ("vm/mic_test.rs", include_str!("mic_test.rs")),
            ("vm/quality.rs", include_str!("quality.rs")),
            ("vm/repaint.rs", include_str!("repaint.rs")),
            ("vm/sas.rs", include_str!("sas.rs")),
            ("vm/settings.rs", include_str!("settings.rs")),
            ("vm/warnings.rs", include_str!("warnings.rs")),
            ("vm/wizard.rs", include_str!("wizard.rs")),
        ]
    }

    /// String literals with a Turkish letter in the non-test part of `src`.
    fn turkish_literals(src: &str) -> Vec<String> {
        string_literals(&non_test_part(src))
            .into_iter()
            .filter(|s| has_turkish_letter(s))
            .collect()
    }

    /// The scan the task asks for: no string literal with a Turkish letter is left in `ui.rs`,
    /// `app.rs` or the non-test part of the `vm` modules (comments do not count).
    #[test]
    fn no_turkish_string_literals_left_in_ui_app_and_vm() {
        let mut found = Vec::new();
        for (name, src) in scanned_sources() {
            for s in turkish_literals(src) {
                found.push(format!("{name}: {s}"));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // The scan does see literals (guards against a lexer that finds nothing).
        assert!(!string_literals(include_str!("../ui.rs")).is_empty());
    }

    /// Language-neutral literals allowed in the non-test part of `ui.rs`/`app.rs`: egui ids,
    /// the product name, key/format strings and file names. Everything else with a letter
    /// must come from this table.
    const NEUTRAL_LITERALS: &[&str] = &[
        // Product name (window heading).
        "SefaVoice",
        // `fill` placeholder names.
        "state",
        "ip",
        "port",
        "secs",
        "time",
        "quality",
        "server",
        // egui ids.
        "ns_mode_hint",
        "sv_ring_accept",
        "sv_ring_reject",
        "sv-dev-in",
        "sv-dev-out",
        "sv-keys",
        "sv-fp",
        "sv-stats",
        "sv-diag",
        "sv-standby-main",
        "sv-standby-settings",
        "sv-not-reaching",
        "sv-advanced",
        "sv-adv-trust",
        "sv-adv-stats",
        "sv-adv-diag",
        // Code-prefix hints in the paste boxes.
        "SV1…",
        "SVA1…",
        "SVR1…",
        // Thread name; `cfg(target_os = ...)` value.
        "sv-devices",
        "macos",
        // Log lines (English only, never shown in the window).
        "app: dsp chain build failed",
        "app: session start failed",
        "app: mic test chain build failed",
        "app: mic test start failed",
        "app: last settings change not saved on exit (writer busy)",
        // T021 (`ui_theme.rs`): log lines of the system font set-up.
        "app: system font not used",
        "app: egui default fonts in use",
    ];

    /// `s` with its `format!` placeholders (`{}`, `{n}`, `{m:02}`) removed: a placeholder is
    /// not a shown word.
    fn without_placeholders(s: &str) -> String {
        let mut out = String::new();
        let mut depth = 0u32;
        for ch in s.chars() {
            match ch {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ if depth == 0 => out.push(ch),
                _ => {}
            }
        }
        out
    }

    /// Literals with a letter (any script, outside `format!` placeholders) in the non-test
    /// part of `src` that are not in `allowed`.
    fn wordy_literals_except(src: &str, allowed: &[&str]) -> Vec<String> {
        string_literals(&non_test_part(src))
            .into_iter()
            .filter(|s| without_placeholders(s).chars().any(char::is_alphabetic))
            .filter(|s| !allowed.contains(&s.as_str()))
            .collect()
    }

    /// Literals with a letter in `ui.rs`/`app.rs` that are not in [`NEUTRAL_LITERALS`].
    fn wordy_literals(src: &str) -> Vec<String> {
        wordy_literals_except(src, NEUTRAL_LITERALS)
    }

    /// Stronger than the Turkish-letter scan: `ui.rs` and `app.rs` show no literal with a
    /// letter except the explicit neutral list (catches `ui.label("Kapat")`).
    #[test]
    fn ui_and_app_show_no_literal_words() {
        let mut found = Vec::new();
        for (name, src) in [
            ("ui.rs", include_str!("../ui.rs")),
            ("app.rs", include_str!("../app.rs")),
            ("ui_kit.rs", include_str!("../ui_kit.rs")),
            ("ui_theme.rs", include_str!("../ui_theme.rs")),
        ] {
            for s in wordy_literals(src) {
                found.push(format!("{name}: {s}"));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // The detector itself.
        assert_eq!(
            wordy_literals(
                "fn f(ui: &mut Ui) { ui.label(\"Kapat\"); ui.label(\"{}\"); \
                 ui.label(\"{n}/{m:02}\"); ui.label(\"{n} adım\"); }"
            ),
            ["Kapat", "{n} adım"]
        );
        // Every allow-list entry is still used (keeps the list short).
        let used: Vec<String> = [
            include_str!("../ui.rs"),
            include_str!("../app.rs"),
            include_str!("../ui_kit.rs"),
            include_str!("../ui_theme.rs"),
        ]
        .iter()
        .flat_map(|s| string_literals(&non_test_part(s)))
        .collect();
        for n in NEUTRAL_LITERALS {
            assert!(used.iter().any(|u| u == n), "unused allow-list entry {n:?}");
        }
    }

    /// Language-neutral literals allowed in the non-test part of the `vm` modules (T019-D6).
    /// None of them is a sentence; each group says why it is not translated.
    const VM_NEUTRAL_LITERALS: &[&str] = &[
        // `cfg` values; the renderer environment variable and its value (never shown).
        "macos",
        "ai-ns",
        "SEFAVOICE_RENDERER",
        "glow",
        "wgpu",
        // `fill` placeholder names.
        "name",
        "rate",
        "fec",
        "changes",
        "n",
        "code",
        // Units, the same in both languages ("12,3 ms" / "12.3 ms").
        "{} ms",
        "{v} ms",
        "{} kbit/s",
        // `Debug` output (logs/tests only; secrets redacted), never shown in the window.
        "DeviceChoice([REDACTED])",
        "Key([REDACTED])",
        "Mouse([REDACTED])",
        "[REDACTED]",
        "Idle",
        "Assigned",
        "slot",
        "Cancelled",
        "Refused",
        "TimedOut",
        "SasScreen",
        "words",
        "epoch",
        "can_decide",
        // T021 (`look.rs`): fixed system font paths and the egui font family names.
        "C:\\\\Windows\\\\Fonts\\\\segoeui.ttf",
        "C:\\\\Windows\\\\Fonts\\\\seguisb.ttf",
        "C:\\\\Windows\\\\Fonts\\\\segoeuib.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "sv-regular",
        "sv-strong",
    ];

    /// egui key names the key assignment reads (input, never shown) and the key-cap labels
    /// shown for an assigned key; key caps read the same on Turkish and English keyboards.
    const KEY_NAME_LITERALS: &[&str] = &[
        "Escape",
        "SuperLeft",
        "SuperRight",
        "A",
        "Z",
        "F",
        "F{}",
        "Space",
        "Tab",
        "Enter",
        "Backspace",
        "Insert",
        "Delete",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Left",
        "Up",
        "Right",
        "Down",
        "ShiftLeft",
        "ShiftRight",
        "ControlLeft",
        "ControlRight",
        "AltLeft",
        "AltRight",
        "CapsLock",
        "NumLock",
        "ScrollLock",
        "Page Up",
        "Page Down",
        "Shift",
        "Ctrl",
        "Alt",
        "Caps Lock",
        "Num Lock",
        "Scroll Lock",
        "Option",
    ];

    /// T019-D6: the `vm` modules (except this table) show no literal word either.
    #[test]
    fn vm_modules_show_no_literal_words() {
        let mut found = Vec::new();
        for (name, src) in scanned_sources() {
            if !name.starts_with("vm/") {
                continue;
            }
            let allowed: &[&str] = if name == "vm/hotkey.rs" {
                &[VM_NEUTRAL_LITERALS, KEY_NAME_LITERALS].concat()
            } else {
                VM_NEUTRAL_LITERALS
            };
            for s in wordy_literals_except(src, allowed) {
                found.push(format!("{name}: {s}"));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // Every allow-list entry is still used (keeps the lists short).
        let used: Vec<String> = scanned_sources()
            .iter()
            .filter(|(name, _)| name.starts_with("vm/"))
            .flat_map(|(_, s)| string_literals(&non_test_part(s)))
            .collect();
        for n in VM_NEUTRAL_LITERALS.iter().chain(KEY_NAME_LITERALS) {
            assert!(used.iter().any(|u| u == n), "unused allow-list entry {n:?}");
        }
        // Key names are allowed in the key module only.
        assert_eq!(
            wordy_literals_except("fn f() { \"Ctrl\" }", VM_NEUTRAL_LITERALS),
            ["Ctrl"]
        );
    }

    /// The source of the `pub const NAME: Text` declaration (both languages).
    fn declaration(tbl: &str, name: &str) -> Option<String> {
        let src = non_test_part(tbl).replace(": Text =\n    t(", ": Text = t(");
        let start = src.find(&format!("pub const {name}: Text = t("))?;
        let end = src[start..].find(");\n")?;
        Some(src[start..start + end].to_owned())
    }

    /// The body of the top-level function `name` in `src` (up to the next top-level `fn`).
    fn fn_body<'s>(src: &'s str, name: &str) -> &'s str {
        let from = src.find(&format!("\n{name}(")).unwrap();
        let rest = &src[from + 1..];
        let end = ["\nfn ", "\npub fn "]
            .iter()
            .filter_map(|n| rest.find(n))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// The body of the method `name` (indented once, in an `impl` block) up to the next method.
    fn method_body<'s>(src: &'s str, name: &str) -> &'s str {
        let from = src.find(&format!("\n    {name}(")).unwrap();
        let rest = &src[from + 1..];
        let end = ["\n    fn ", "\n    pub fn ", "\n}"]
            .iter()
            .filter_map(|n| rest.find(n))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// T021 review (HIGH-1, LOW-7): guards on the drawing code.
    #[test]
    fn ui_drawing_guards() {
        let ui = non_test_part(include_str!("../ui.rs"));
        let kit = non_test_part(include_str!("../ui_kit.rs"));
        let theme = non_test_part(include_str!("../ui_theme.rs"));
        // HIGH-1: no widget that repaints every frame and no repaint request; the only timed
        // repaint is the incoming call's arming delay.
        for (name, src) in [("ui.rs", &ui), ("ui_kit.rs", &kit)] {
            assert!(!src.contains("Spinner"), "{name}");
            assert!(!src.contains("request_repaint("), "{name}");
        }
        assert_eq!(kit.matches("request_repaint_after(").count(), 0);
        assert_eq!(ui.matches("request_repaint_after(").count(), 1);
        // LOW-7: "Accept" by pointer only, after the arming delay, with fixed ids; focus is
        // never left on it.
        let ring = fn_body(&ui, "fn incoming_call");
        assert!(ring.contains("request_repaint_after("));
        for needle in [
            "accept_armed(",
            "\"sv_ring_accept\"",
            "\"sv_ring_reject\"",
            "armed && accept.clicked_by(egui::PointerButton::Primary)",
            "surrender_focus()",
            "reject.clicked()",
        ] {
            assert!(ring.contains(needle), "{needle}");
        }
        // LOW-7: the drawing code does not log; the theme module logs only a `reason` field
        // (an error kind; never a path or file contents).
        assert!(!ui.contains("tracing::") && !kit.contains("tracing::"));
        let mut calls = 0;
        for (i, _) in theme.match_indices("tracing::") {
            // Every log call ends with its message literal: `..., "message")`.
            let call = &theme[i..i + theme[i..].find("\")").unwrap()];
            let parts: Vec<&str> = call.split(" = ").collect();
            for p in &parts[..parts.len() - 1] {
                let field = p
                    .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .next()
                    .unwrap();
                assert_eq!(field, "reason", "{call}");
            }
            calls += 1;
        }
        assert!(calls > 0);
        // LOW-7: the small capsule's target is 44 high whatever its drawn height.
        let cap = fn_body(&kit, "pub fn small_capsule");
        assert!(
            cap.contains("allocate_exact_size(vec2(w, look::HIT)"),
            "{cap}"
        );
        // T022 (j): the hold-to-talk button sends `true` only while the primary pointer button
        // is held on it (no click latch, not focusable, no keyboard), and only in a focused,
        // shown window; focus loss, hiding and an undrawn button send `false`.
        let hold = fn_body(&kit, "pub fn hold_button");
        for needle in [
            "Sense::DRAG",
            "is_pointer_button_down_on()",
            "PointerButton::Primary",
            "look::HIT",
        ] {
            assert!(hold.contains(needle), "{needle}");
        }
        assert!(!hold.contains("Sense::click") && !hold.contains("CLICK"));
        assert!(!hold.contains("clicked") && !hold.contains("request_focus"));
        // Review MEDIUM-2: the reported pointer facts are exactly "pressed on it and still
        // down" and "primary down"; hovering never counts. The decision itself is the pure
        // `vm::sas::talk_wanted` (unit-tested behaviourally).
        let facts = &hold[hold.find("let pointer = TalkPointer {").unwrap()..];
        let facts = &facts[..facts.find("};").unwrap()];
        for needle in [
            "enabled,",
            "down_on: resp.is_pointer_button_down_on(),",
            "primary_down: ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary)),",
        ] {
            assert!(facts.contains(needle), "{needle}");
        }
        assert_eq!(facts.trim_end().lines().count(), 4, "{facts}");
        assert!(
            !facts.contains("hovered") && !facts.contains("||"),
            "{facts}"
        );
        // T022-D6: the facts are bound once, immutably, and returned as they are (no later
        // override, no shadowing).
        assert_eq!(hold.matches("pointer =").count(), 1, "{hold}");
        assert_eq!(hold.matches("TalkPointer {").count(), 2, "{hold}");
        assert!(!hold.contains("mut pointer") && !hold.contains("enabled ="));
        assert!(hold.contains("\n    pointer\n}"), "{hold}");
        let talk = fn_body(&ui, "fn talk");
        for needle in [
            "let pointer = kit::hold_button(",
            "let focused = ui.input(|i| i.focused);\n",
            "let shown = !ui.input(|i| i.viewport().minimized.unwrap_or(false));\n",
            "app.provisional_talk(pointer, focused, shown);",
        ] {
            assert!(talk.contains(needle), "{needle}");
        }
        // The raw facts are passed on unchanged (no `|| true`, no other override).
        assert!(!talk.contains("||"), "{talk}");
        assert_eq!(talk.matches("focused =").count(), 1, "{talk}");
        assert_eq!(talk.matches("focused").count(), 3, "{talk}");
        assert!(!talk.contains("clicked") && !talk.contains("key_"));
        assert!(fn_body(&ui, "fn words").contains("talk(app, ui)"));
        let app = non_test_part(include_str!("../app.rs"));
        let edge = method_body(&app, "pub fn provisional_talk");
        assert!(edge.contains("SessionState::ConnectedProvisional"));
        assert!(edge.contains("vm::sas::talk_wanted(&input)"));
        // T022-D6: `focused` goes from the parameter into the input unchanged.
        let input = &edge[edge.find("let input = vm::sas::TalkInput {").unwrap()..];
        let input = &input[..input.find("};").unwrap()];
        assert_eq!(input.matches("focused,").count(), 1, "{input}");
        assert!(!input.contains("focused:"), "{input}");
        assert_eq!(edge.matches("focused").count(), 2, "{edge}");
        let logic = method_body(&app, "fn talk_logic");
        assert!(logic.contains("!focused") && logic.contains("minimized"));
        assert!(logic.contains("self.hidden") && logic.contains("self.talk_release()"));
        for f in ["pub fn hide_to_tray", "fn close_to_tray"] {
            assert!(method_body(&app, f).contains("self.talk_release()"), "{f}");
        }
        assert!(method_body(&app, "fn logic").contains("self.talk_logic(ctx)"));
        let pass: String = method_body(&app, "fn ui").split_whitespace().collect();
        assert!(pass.contains("if!self.talk_drawn&&letSome(d)=self.talk_release(){"));
        // T022-D3: every release schedules its retry at the latch's (bounded) interval.
        let flat: String = app.split_whitespace().collect();
        assert_eq!(flat.matches("self.talk_release()").count(), 4);
        for (i, call) in flat.match_indices("letSome(d)=self.talk_release(){") {
            let next = &flat[i + call.len()..];
            assert!(
                next.starts_with("ctx.request_repaint_after(d);")
                    || next.starts_with("ui.ctx().request_repaint_after(d);")
            );
        }
        assert_eq!(flat.matches("letSome(d)=self.talk_release(){").count(), 4);
        assert_eq!(
            app.matches("SessionCommand::SetProvisionalTalk(").count(),
            1,
            "sent only by the edge latch"
        );
    }

    /// T017: the main screens (the "Görüşme" page: wizard, idle, ringing, in call, words) use
    /// no technical word. Only the security warnings that say a code carries the network
    /// address and the collapsed standby explanation (whose STUN naming T019 requires) may.
    #[test]
    fn main_screens_use_no_technical_words() {
        const EXEMPT: &[&str] = &[
            "INVITE_HAS_ADDRESS",
            "RESPONSE_HAS_ADDRESS",
            "ADDRESS_CODE_HAS_ADDRESS",
            "STANDBY_EXPLAIN",
            "STANDBY_EXPLAIN_MAC",
        ];
        let ui = lf(include_str!("../ui.rs"));
        let from = ui.find("\nfn main_screen(").unwrap();
        let to = ui.find("\nfn mic_test(").unwrap();
        let region = &ui[from..to];
        let tbl = include_str!("i18n.rs");
        let mut names: Vec<&str> = region
            .match_indices("tx::")
            .map(|(i, _)| {
                let rest = &region[i + 4..];
                let n = rest
                    .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                    .unwrap_or(rest.len());
                // `tx::Text` (a type) is not a text name.
                let whole = !rest[n..].starts_with(|c: char| c.is_ascii_lowercase());
                if whole { &rest[..n] } else { "" }
            })
            .filter(|n| !n.is_empty())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert!(names.len() > 40, "{names:?}");
        let mut found = Vec::new();
        for n in names.iter().filter(|n| !EXEMPT.contains(n)) {
            let d = declaration(tbl, n).unwrap_or_else(|| panic!("no declaration for {n}"));
            for w in d.split(|c: char| !c.is_alphanumeric()) {
                let technical = ["NAT", "STUN", "IP", "UDP", "IPv4", "IPv6"].contains(&w)
                    || w.to_lowercase().starts_with("port");
                if technical {
                    found.push(format!("{n}: {w}"));
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // The detector sees a technical word.
        let d = declaration(tbl, "STUN_CONSENT").unwrap();
        assert!(d.split(|c: char| !c.is_alphanumeric()).any(|w| w == "IP"));
    }

    /// The engine's version-mismatch text (a row of [`ENGINE`] keyed by its own Turkish text).
    const ENGINE_VERSION_MISMATCH: &str =
        "İki uygulamanın sürümü uyumsuz. İkiniz de güncel sürümü kullanın.";

    /// User decision 2026-12-19 ("hepsi sen olsun"): plural words and phrases that address both
    /// friends together (or quote macOS verbatim) stay plural — each only in the texts listed
    /// with it (by their Turkish text). A phrase (with a space) is removed before the scan; a
    /// word is skipped. Anywhere else the same word is reported.
    const SIZ_ALLOWED: &[(&str, &[&str])] = &[
        ("ikiniz de basın", &[NEW_INVITE_GUIDE_PAIRED.tr]),
        ("İkiniz de \"Ara\"ya basın", &[STORED_ADDRESS_NO.tr]),
        ("ikiniz de Ara'ya basın", &[IDLE_BOTH_PRESS.tr]),
        (
            "İkiniz de güncel sürümü kullanın",
            &[ENGINE_VERSION_MISMATCH],
        ),
        ("ikiniz", &[STORED_ADDRESS_YES.tr]),
        ("basabilirsiniz", &[STORED_ADDRESS_YES.tr]),
        (
            "ikinizin",
            &[STANDBY_EXPLAIN.tr, STANDBY_EXPLAIN_MAC.tr, IPV6_EXPLAIN.tr],
        ),
        ("biriniz", &[STORED_ADDRESS_NO.tr, PAIR_HINT.tr]),
        ("yaparsınız", &[PAIR_HINT.tr]),
        ("misiniz", &[PLACE_QUESTION.tr]),
        (
            "evdeyseniz",
            &[
                et::PEER_INVITE_LAN_ONLY,
                et::RESPONSE_LAN_ONLY,
                PEER_INVITE_LAN_ONLY_MAC.tr,
                RESPONSE_LAN_ONLY_MAC.tr,
            ],
        ),
        (
            "evlerdeyseniz",
            &[
                INTERNET_ADDR_HINT.tr,
                CONSENT_BODY.tr,
                CONSENT_BODY_MAC.tr,
                OWN_CODE_LAN_ONLY.tr,
                et::OWN_CODE_V6_ONLY,
                STUN_FAILED.tr,
                et::PEER_INVITE_LAN_ONLY_WAIT,
                et::PEER_INVITE_LAN_ONLY,
                et::ADDRESS_CODE_LAN_ONLY,
                et::RESPONSE_LAN_ONLY,
                PEER_INVITE_LAN_ONLY_MAC.tr,
                RESPONSE_LAN_ONLY_MAC.tr,
            ],
        ),
        // macOS's own Local Network dialog, quoted verbatim.
        ("ağınızdaki", &[MAC_FIRST_USE_NOTE.tr]),
    ];

    /// Operating-system dialog texts the read-me files quote verbatim (plural there).
    const PACKAGING_DIALOG_QUOTES: &[&str] = &[
        "kişisel bilgisayarınızı korudu",
        "PowerShell penceresini burada açın",
        "yerel ağınızdaki aygıtları",
        "anahtar zincirinizdeki",
    ];

    /// Plural/polite imperatives after a consonant (their ending "-ın/-in/-un/-ün" is also
    /// the singular possessive, e.g. "kodun", so they are listed one by one).
    const SIZ_IMPERATIVES: &[&str] = &[
        "edin",
        "olun",
        "basın",
        "girin",
        "gönderin",
        "bakın",
        "seçin",
        "açın",
        "kapatın",
        "yapıştırın",
        "takın",
        "kullanın",
        "silin",
        "düzeltin",
        "başlatın",
        "verin",
        "dönün",
        "oluşturun",
        "karşılaştırın",
        "eşleşin",
        "bırakın",
        "paylaşın",
        "konuşun",
        "kaydırın",
        "kapatmayın",
    ];

    /// Words that end like a plural imperative after a vowel ("-yın/-yin/-yun/-yün", e.g.
    /// "deneyin", "okuyun", "yapmayın", "beklemeyin") but are not one.
    const NOT_PLURAL_IMPERATIVES: &[&str] = &["oyun", "onayın", "neyin", "yayın"];

    /// Turkish lower case without the dotted-İ combining mark.
    fn tr_lower(w: &str) -> String {
        w.replace('İ', "i").replace('I', "ı").to_lowercase()
    }

    /// A plural/polite imperative: listed, or a vowel stem + "-(y)In" (incl. the negative
    /// "-mayın/-meyin"), except the listed look-alikes.
    fn plural_imperative(w: &str) -> bool {
        SIZ_IMPERATIVES.contains(&w)
            || (w.chars().count() >= 4
                && ["yın", "yin", "yun", "yün"].iter().any(|e| w.ends_with(e))
                && !NOT_PLURAL_IMPERATIVES.contains(&w))
    }

    /// Words of `tr` that address the user as "siz", with no exception.
    fn siz_markers(tr: &str) -> Vec<String> {
        siz_markers_except(tr, &[])
    }

    /// Words of `tr` that address the user as "siz"; `allowed` phrases are removed first and
    /// `allowed` words skipped.
    fn siz_markers_except(tr: &str, allowed: &[&str]) -> Vec<String> {
        let mut t = tr.to_owned();
        for p in allowed.iter().filter(|p| p.contains(' ')) {
            t = t.replace(p, " ");
        }
        t.split(|c: char| !c.is_alphabetic())
            .map(tr_lower)
            .filter(|w| !allowed.contains(&w.as_str()))
            .filter(|w| {
                ["siz", "sizi", "size", "sizin", "sizde", "sizden"].contains(&w.as_str())
                    || ["ınız", "iniz", "unuz", "ünüz", "seniz", "sanız"]
                        .iter()
                        .any(|m| w.contains(m))
                    || plural_imperative(w)
            })
            .collect()
    }

    /// The [`SIZ_ALLOWED`] entries that belong to the text `tr`.
    fn siz_allowed_for(tr: &str) -> Vec<&'static str> {
        SIZ_ALLOWED
            .iter()
            .filter(|(_, owners)| owners.contains(&tr))
            .map(|(w, _)| *w)
            .collect()
    }

    /// Every Turkish text of the window (this table and every engine text it shows) says
    /// "sen" (user decision 2026-12-19); plurals that address both friends are listed above,
    /// each with the texts it belongs to.
    #[test]
    fn turkish_texts_address_the_user_as_sen() {
        let mut found = Vec::new();
        let texts: Vec<&Text> = ALL
            .iter()
            .chain(ENGINE.iter().map(|r| &r.text))
            .chain(ENGINE.iter().filter_map(|r| r.mac.as_ref()))
            .collect();
        for x in &texts {
            for w in siz_markers_except(x.tr, &siz_allowed_for(x.tr)) {
                found.push(format!("{w}: {}", x.tr));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // Every engine text is checked (the keys are the engine's own strings).
        for m in sv_engine::session::text::ALL {
            assert!(siz_markers_except(m, &siz_allowed_for(m)).is_empty(), "{m}");
        }
        // The detector itself: front and back vowels, consonant and vowel stems, negative.
        assert_eq!(
            siz_markers("Yeni bir davet isteyin. Arkadaşınıza gönderin; İzni reddettiyseniz."),
            ["isteyin", "arkadaşınıza", "gönderin", "reddettiyseniz"]
        );
        assert_eq!(
            siz_markers("Kodu okuyun, sonra yapmayın; beklemeyin, uygulamayı kapatmayın."),
            ["okuyun", "yapmayın", "beklemeyin", "kapatmayın"]
        );
        assert!(
            siz_markers("Yeni bir davet iste. Arkadaşına gönder; için izin, oyun, kodun.")
                .is_empty()
        );
        assert_eq!(siz_markers("Siz arayın."), ["siz", "arayın"]);
        // An exception holds only in its own text.
        assert_eq!(
            siz_markers("İkiniz de \"Ara\"ya basın. Ayrı evlerdeyseniz."),
            ["ikiniz", "basın", "evlerdeyseniz"]
        );
        assert!(siz_allowed_for("Ayrı evlerdeyseniz.").is_empty());
        assert!(!siz_markers(STORED_ADDRESS_NO.tr).is_empty());
        // Every exception is still needed, in every text it names, and every look-alike is
        // still met (keeps the lists short).
        for (w, owners) in SIZ_ALLOWED {
            assert!(!owners.is_empty(), "{w:?}");
            for o in *owners {
                assert!(
                    texts.iter().any(|x| x.tr == *o),
                    "{w:?}: not a shown text: {o}"
                );
                let without = siz_markers_except(
                    o,
                    &siz_allowed_for(o)
                        .into_iter()
                        .filter(|a| a != w)
                        .collect::<Vec<_>>(),
                );
                assert!(!without.is_empty(), "unneeded exception {w:?} in {o}");
            }
        }
        let readmes = packaging_readmes();
        let words: Vec<String> = texts
            .iter()
            .map(|x| x.tr)
            .chain(readmes.iter().map(|(_, t)| t.as_str()))
            .flat_map(|t| t.split(|c: char| !c.is_alphabetic()).map(tr_lower))
            .collect();
        for w in NOT_PLURAL_IMPERATIVES {
            assert!(words.iter().any(|x| x == w), "unused look-alike {w:?}");
        }
    }

    /// The Turkish read-me files (the English ones are `README.txt`), with the BOM removed and
    /// all white space (CRLF, line breaks, indentation) folded into single spaces.
    fn packaging_readmes() -> [(&'static str, String); 2] {
        let fold = |s: &str| {
            s.trim_start_matches('\u{feff}')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        [
            (
                "packaging/BENIOKU.txt",
                fold(include_str!("../../../../packaging/BENIOKU.txt")),
            ),
            (
                "packaging/macos/BENIOKU.txt",
                fold(include_str!("../../../../packaging/macos/BENIOKU.txt")),
            ),
        ]
    }

    /// T017-D11: the Turkish read-me files say "sen" too; only the operating system's own
    /// dialog texts they quote verbatim are plural.
    #[test]
    fn packaging_readmes_address_the_user_as_sen() {
        let readmes = packaging_readmes();
        let mut found = Vec::new();
        for (name, text) in &readmes {
            assert!(text.len() > 1000, "{name}");
            let mut t = text.clone();
            for q in PACKAGING_DIALOG_QUOTES {
                t = t.replace(q, " ");
            }
            for w in siz_markers(&t) {
                found.push(format!("{name}: {w}"));
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // Every quotation is still in a read-me file (and is plural, so it is needed).
        for q in PACKAGING_DIALOG_QUOTES {
            assert!(
                readmes.iter().any(|(_, t)| t.contains(q)),
                "unused quote {q:?}"
            );
            assert!(!siz_markers(q).is_empty(), "unneeded quote {q:?}");
        }
        // BOM/CRLF do not change the result.
        let raw = include_str!("../../../../packaging/BENIOKU.txt");
        assert!(raw.starts_with('\u{feff}'));
        let folded = crlf(raw.trim_start_matches('\u{feff}'))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(folded, readmes[0].1);
        // T017-D10: the plural "kaydırın" is gone from the macOS read-me.
        assert!(readmes[1].1.contains("Aşağı kaydır;"));
    }

    /// The `<string>` value that follows `<key>{key}</key>` in the Info.plist the macOS
    /// packaging script writes (line endings normalised first: Windows checks out CRLF).
    fn plist_string(script: &str, key: &str) -> Option<String> {
        let script = lf(script);
        let after = script.split_once(&format!("<key>{key}</key>"))?.1;
        let value = after.split_once("<string>")?.1.split_once("</string>")?.0;
        Some(value.to_owned())
    }

    /// The names of every `<key>…UsageDescription</key>` in the Info.plist of the script.
    fn usage_description_keys(script: &str) -> Vec<String> {
        let script = lf(script);
        script
            .split("<key>")
            .skip(1)
            .filter_map(|p| p.split_once("</key>").map(|(k, _)| k))
            .filter(|k| k.ends_with("UsageDescription"))
            .map(str::to_owned)
            .collect()
    }

    /// T018-D8: every permission text macOS shows from the packaging script (each
    /// `*UsageDescription` of the Info.plist) says "sen" too.
    #[test]
    fn mac_permission_texts_say_sen() {
        let raw = include_str!("../../../../packaging/macos/build-app.sh");
        for script in [raw.to_owned(), crlf(raw)] {
            let keys = usage_description_keys(&script);
            assert_eq!(
                keys,
                [
                    "NSMicrophoneUsageDescription",
                    "NSLocalNetworkUsageDescription"
                ],
                "every usage description is found"
            );
            for k in &keys {
                let text = plist_string(&script, k).unwrap();
                assert!(text.len() > 40, "{k}: {text}");
                assert!(
                    siz_markers(&text).is_empty(),
                    "{k}: {:?}: {text}",
                    siz_markers(&text)
                );
            }
            let mic = plist_string(&script, "NSMicrophoneUsageDescription").unwrap();
            assert!(mic.contains("sesini karşı tarafa"), "{mic}");
            let lan = plist_string(&script, "NSLocalNetworkUsageDescription").unwrap();
            assert!(lan.contains("arkadaşının bilgisayarıyla"), "{lan}");
        }
        // The detector catches the old wording.
        assert_eq!(
            siz_markers("SefaVoice, görüşmede sesinizi karşı tarafa iletmek"),
            ["sesinizi"]
        );
        assert_eq!(
            siz_markers("aynı evdeki ağda arkadaşınızın bilgisayarıyla"),
            ["arkadaşınızın"]
        );
        assert_eq!(plist_string("<key>X</key>", "X"), None);
    }

    /// A technical word (network jargon) in `s`.
    fn technical_words(s: &str) -> Vec<&str> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| {
                ["NAT", "STUN", "IP", "UDP", "IPv4", "IPv6"].contains(w)
                    || w.to_lowercase().starts_with("port")
            })
            .collect()
    }

    /// T017 follow-up LOW-2: no text the window can show — main screens, banners, messages,
    /// the engine's texts — uses network jargon, except these, each with its reason.
    #[test]
    fn shown_texts_use_no_technical_words() {
        const EXEMPT: &[(Text, &str)] = &[
            (
                FIREWALL_NOTE,
                "first-run note: names the port the firewall asks about",
            ),
            (
                MAC_FIRST_USE_NOTE,
                "first-run note: names the port the firewall asks about",
            ),
            (
                INVITE_HAS_ADDRESS,
                "security warning: the code contains the IP address",
            ),
            (
                ADDRESS_CODE_HAS_ADDRESS,
                "security warning: the code contains the IP address",
            ),
            (
                STUN_CONSENT,
                "consent: says exactly what the server sees (the IP address)",
            ),
            (
                STUN_CONSENT_MAC,
                "consent: says exactly what the server sees (the IP address)",
            ),
            (
                STANDBY_EXPLAIN,
                "collapsed explanation; T019 requires it to name STUN",
            ),
            (
                STANDBY_EXPLAIN_MAC,
                "collapsed explanation; T019 requires it to name STUN",
            ),
            (THIS_ADDRESS, "Settings → Advanced only"),
            (INTERNET_ADDR_HINT, "Settings → Advanced only"),
            (SECTION_ADDRESSES, "Settings → Advanced only"),
            (STUN_SERVER_LABEL, "Settings → Advanced only"),
            (PORT_LABEL, "Settings → Advanced only"),
            (
                PORT_INVALID,
                "Settings → Advanced only (under the port field)",
            ),
            (NO_UPNP, "Settings → Advanced only"),
            (
                ADDRESS_IPV6,
                "only after an IPv6 address was typed in Settings → Advanced; names what to type",
            ),
            (IPV6_LABEL, "Settings → Connection only: names the option"),
            (IPV6_EXPLAIN, "Settings → Connection only: names the option"),
            (IPV6_STATUS_OFF, "Settings → Connection only: its state"),
            (
                IPV6_STATUS_UNAVAILABLE,
                "Settings → Connection only: its state",
            ),
            (IPV6_STATUS_ON, "Settings → Connection only: its state"),
            (
                IPV6_AFTER_RESTART,
                "only after an IPv6 address was typed in Settings → Advanced",
            ),
            (
                OWN_CODE_V6_ONLY,
                "only with the IPv6 option on: names the option it is about",
            ),
            (
                DIAG_PORT_MAPPED_DIFFERS,
                "Settings → Advanced → Diagnostics only",
            ),
            (MODE_DIRECT_V4, "Settings → Advanced → Statistics only"),
            (MODE_IPV6, "Settings → Advanced → Statistics only"),
            (MODE_PUNCHED, "Settings → Advanced → Statistics only"),
            (STAT_WIRE_TX, "Settings → Advanced → Statistics only"),
            (STAT_WIRE_RX, "Settings → Advanced → Statistics only"),
        ];
        // Engine texts drawn only under the internet address field (Settings → Advanced);
        // the banner shows `vm::warnings::address_input_text` instead.
        const ENGINE_ADVANCED_ONLY: &[&str] = &[
            et::INTERNAL_ADDRESS_WARNING,
            et::ADDRESS_INVALID,
            et::ADDRESS_IPV6_UNSUPPORTED,
            et::ADDRESS_UNUSABLE,
            et::ADDRESS_PORT_ZERO,
        ];
        let mut found = Vec::new();
        for x in ALL.iter().filter(|x| !EXEMPT.iter().any(|(e, _)| e == *x)) {
            for w in technical_words(x.tr)
                .into_iter()
                .chain(technical_words(x.en))
            {
                found.push(format!("{w}: {}", x.tr));
            }
        }
        for r in ENGINE {
            // The same text as the exempt `OWN_CODE_V6_ONLY` (address code notice).
            if ENGINE_ADVANCED_ONLY.contains(&r.text.tr) || r.text == OWN_CODE_V6_ONLY {
                continue;
            }
            for x in std::iter::once(&r.text).chain(r.mac.as_ref()) {
                for w in technical_words(x.tr)
                    .into_iter()
                    .chain(technical_words(x.en))
                {
                    found.push(format!("{w}: {}", x.tr));
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        // Each exemption is still needed.
        for (x, why) in EXEMPT {
            let n = technical_words(x.tr).len() + technical_words(x.en).len();
            assert!(n > 0, "unneeded exemption ({why}): {}", x.tr);
        }
        // The Advanced-only engine texts really are drawn only there: app.rs never shows
        // them, ui.rs only inside `fn addresses`.
        let app = non_test_part(include_str!("../app.rs"));
        assert!(!app.contains("address_input_error_text"));
        assert!(!app.contains("INTERNAL_ADDRESS_WARNING"));
        let ui = lf(include_str!("../ui.rs"));
        let from = ui.find("\nfn addresses(").unwrap();
        let to = from + 1 + ui[from + 1..].find("\nfn ").unwrap();
        for needle in ["address_input_error_text", "INTERNAL_ADDRESS_WARNING"] {
            assert_eq!(ui.matches(needle).count(), 1, "{needle}");
            assert!(ui[from..to].contains(needle), "{needle}");
        }
        // T017-D13: the other three come only from `address_input_error_text` (the one call
        // above, inside `fn addresses`); neither app.rs nor ui.rs names them directly.
        let ident = |src: &str, n: &str| {
            src.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|w| w == n)
        };
        let ui_code = non_test_part(&ui);
        for n in [
            "ADDRESS_INVALID",
            "ADDRESS_IPV6_UNSUPPORTED",
            "ADDRESS_UNUSABLE",
            "ADDRESS_PORT_ZERO",
        ] {
            assert!(!ident(&app, n), "app.rs names {n}");
            assert!(!ident(&ui_code, n), "ui.rs names {n}");
        }
        for e in [
            sv_engine::session::AddressInputError::Invalid,
            sv_engine::session::AddressInputError::Unusable,
            sv_engine::session::AddressInputError::PortZero,
            sv_engine::session::AddressInputError::Ipv6Unsupported,
        ] {
            let m = sv_engine::session::address_input_error_text(e);
            assert!(ENGINE_ADVANCED_ONLY.contains(&m), "{e:?}");
        }
        assert!(ident("x(et::ADDRESS_INVALID)", "ADDRESS_INVALID"));
        assert!(!ident("tx::ADDRESS_FIX_INVALID", "ADDRESS_INVALID"));
    }

    /// The quoted phrases ("…") of `s`.
    fn quoted(s: &str) -> Vec<&str> {
        s.split('"').skip(1).step_by(2).collect()
    }

    /// T017-D13: an engine text that names a button or option of the window ("…") names it
    /// exactly as the window shows it, in both languages (e.g. "Bana davet geldi",
    /// "Yanıt kodunu yapıştır", "Arama ulaşmıyor mu?", "Ara", "Dış adresimi otomatik bul").
    #[test]
    fn engine_texts_name_labels_as_shown() {
        // Quoted words that are not a label of the window: macOS's own dialog buttons.
        const NOT_LABELS: &[&str] = &["Her Zaman İzin Ver", "Always Allow", "İzin Ver", "Allow"];
        let labels: Vec<&str> = ALL.iter().flat_map(|x| [x.tr, x.en]).collect();
        let mut found = Vec::new();
        let mut checked = 0;
        for r in ENGINE {
            for x in std::iter::once(&r.text).chain(r.mac.as_ref()) {
                for (lang, s) in [("tr", x.tr), ("en", x.en)] {
                    for q in quoted(s) {
                        checked += 1;
                        if !labels.contains(&q) && !NOT_LABELS.contains(&q) {
                            found.push(format!("{lang}: \"{q}\" in {s}"));
                        }
                    }
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
        assert!(checked > 10, "{checked}");
        // The labels the brief names are among them, in both languages.
        let engine_quotes: Vec<&str> = ENGINE
            .iter()
            .flat_map(|r| std::iter::once(&r.text).chain(r.mac.as_ref()))
            .flat_map(|x| quoted(x.tr).into_iter().chain(quoted(x.en)))
            .collect();
        for x in [
            PAIR_I_WAS_INVITED,
            ENTER_RESPONSE,
            CALL,
            STUN_LABEL,
            HELP_NOT_REACHING,
        ] {
            assert!(engine_quotes.contains(&x.tr), "{}", x.tr);
            assert!(engine_quotes.contains(&x.en), "{}", x.en);
        }
        assert_eq!(quoted("a \"b\" c \"d\"u"), ["b", "d"]);
        // Each non-label is still quoted somewhere.
        for n in NOT_LABELS {
            assert!(engine_quotes.contains(n), "unused {n:?}");
        }
    }

    /// The source scans give the same answer on a CRLF checkout (Windows CI runner).
    #[test]
    fn source_scans_work_on_crlf_checkouts() {
        let tbl = include_str!("i18n.rs");
        assert!(crlf(tbl).contains("\r\n"));
        assert_eq!(table_names(&crlf(tbl)), table_names(tbl));
        assert_eq!(table_names(&crlf(tbl)).len(), ALL.len());
        for (name, src) in scanned_sources() {
            let c = crlf(src);
            assert_eq!(non_test_part(&c), non_test_part(src), "{name}");
            assert_eq!(turkish_literals(&c), turkish_literals(src), "{name}");
            assert_eq!(wordy_literals(&c), wordy_literals(src), "{name}");
        }
        // The test part really is cut off on CRLF input too.
        assert!(!non_test_part(&crlf(tbl)).contains("mod tests {"));
        // And a Turkish literal planted in CRLF source is still found.
        let planted =
            "fn f() {\r\n    let x = \"Çık\";\r\n}\r\n#[cfg(test)]\r\nmod t { \"ş\" }\r\n";
        assert_eq!(turkish_literals(planted), ["Çık"]);
    }
}
