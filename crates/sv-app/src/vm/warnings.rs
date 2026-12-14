//! Warnings shown at the top of the window (from real state only) and the fixed help texts.

use sv_engine::events::HotkeyStatus;

/// Bluetooth hands-free.
pub const BLUETOOTH: &str = "Bluetooth mikrofon algılandı. Bluetooth kulaklıklar mikrofon \
açıkken \"eller serbest\" kipine geçer ve ses kalitesi belirgin düşer. Mümkünse kablolu \
mikrofon kullanın.";
/// Hotkey registration failed.
pub const HOTKEYS_FAILED: &str =
    "Kısayol tuşları Windows'a kaydedilemedi; bas-konuş ve kısayollar şu an çalışmıyor.";
/// PTT is on in the settings but the hotkey thread did not start: the controller runs in
/// open-mic mode, so the microphone is always open (T012 LOW-6).
pub const PTT_UNAVAILABLE: &str = "Bas-konuş çalışmıyor; mikrofonunuz sürekli açık. \
Uygulamayı yeniden başlatmayı deneyin; olmazsa \"Sustur\" düğmesini kullanın.";
/// macOS trial (T015-B): the loaded settings ask for push-to-talk, which the trial does not
/// offer; the microphone is open (never silently closed or opened by a missing key).
pub const PTT_NOT_IN_MAC_TRIAL: &str = "Bas-konuş Mac deneme sürümünde yok; mikrofonunuz \
sürekli açık. Konuşmadığınızda \"Sustur\" düğmesini kullanın.";
/// PTT with an elevated foreground program.
pub const ELEVATED_PTT: &str = "Öndeki program yönetici olarak çalışıyor: bas-konuş tuşunuz \
SefaVoice'a ulaşmayabilir. SefaVoice'u yönetici olarak çalıştırmayın; oyunu yönetici \
olmadan açmayı deneyin.";
/// The audio device could not be opened (from `SessionEvent::Error(text::AUDIO_FAILED)`).
pub const AUDIO_STREAM_LOST: &str =
    "Ses cihazı kayboldu ya da kapandı. Cihazı yeniden bağlayın; SefaVoice yeniden açmayı dener.";
/// Noise reduction fell back to a lighter mode because the computer could not keep up
/// (`NoiseSuppressor` deadline guard, T012-E).
pub const NS_FALLBACK: &str = "Gürültü azaltma, bilgisayar zamanında yetişemediği için daha \
hafif kipe geçti. Sesiniz gitmeye devam ediyor; oyun ya da başka programlar işlemciyi \
yoruyor olabilir.";
/// Settings could not be saved.
pub const SAVE_FAILED: &str =
    "Ayarlar kaydedilemedi. Değişiklikler yalnız bu çalıştırmada geçerli.";

/// Help: firewall (fixed text; the app never changes firewall rules).
pub const HELP_FIREWALL: &str = "Windows Güvenlik Duvarı ilk görüşmede SefaVoice için izin \
isteyebilir. Ev ağındaysanız \"Özel ağlar\" işaretliyken izin verin. SefaVoice güvenlik \
duvarı kuralı eklemez ve modem ayarlarına dokunmaz.";
/// Help: Smart App Control (text only).
pub const HELP_SMART_APP_CONTROL: &str = "Windows 11'de \"Akıllı Uygulama Denetimi\" açıksa \
imzasız programları engelleyebilir. SefaVoice açılmıyorsa Windows Güvenliği → Uygulama ve \
tarayıcı denetimi bölümüne bakın. Bu ayarı kapatmak sizin kararınızdır; SefaVoice bu ayarı \
değiştirmez.";
/// Help: PTT in elevated games.
pub const HELP_ELEVATED_GAME: &str = "Bazı oyunlar yönetici olarak çalışır. O oyun öndeyken \
Windows, tuş basışlarını yönetici olmayan programlara iletmeyebilir; bas-konuş çalışmazsa \
açık mikrofon kipine dönün. SefaVoice güvenlik için hiçbir zaman yönetici olarak çalışmaz.";

/// Inputs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct WarnInput {
    /// The platform reported a Bluetooth capture endpoint this run.
    pub bluetooth_capture: bool,
    /// Hotkey health.
    pub hotkey: HotkeyStatus,
    /// A hotkey is bound.
    pub any_hotkey: bool,
    /// PTT mode effective.
    pub ptt_mode: bool,
    /// An audio stream was lost and not yet reported as working again.
    pub audio_lost: bool,
    /// Last settings save failed.
    pub save_failed: bool,
    /// The settings ask for push-to-talk (enabled and a key bound).
    pub ptt_configured: bool,
    /// The hotkey/platform thread is running (push-to-talk can work at all).
    pub hotkeys_running: bool,
    /// Noise reduction fell back during this call (deadline guard).
    pub ns_fallback: bool,
    /// This build does not offer push-to-talk at all (macOS trial, `vm::caps`).
    pub ptt_not_offered: bool,
}

/// Active warnings, most important first.
pub fn active(i: &WarnInput) -> Vec<&'static str> {
    let mut out = Vec::new();
    if i.audio_lost {
        // Windows text unchanged; the macOS trial promises no automatic reopening (`vm::caps`).
        out.push(super::caps::audio_lost_text(super::caps::CURRENT));
    }
    // The microphone is open although the user chose push-to-talk: as important as a lost
    // device (privacy), so right after it.
    if i.ptt_configured && !i.hotkeys_running {
        out.push(if i.ptt_not_offered {
            PTT_NOT_IN_MAC_TRIAL
        } else {
            PTT_UNAVAILABLE
        });
    }
    if i.any_hotkey && i.hotkey.registration_failed {
        out.push(HOTKEYS_FAILED);
    }
    if i.ptt_mode && i.hotkey.elevated_foreground {
        out.push(ELEVATED_PTT);
    }
    if i.ns_fallback {
        out.push(NS_FALLBACK);
    }
    if i.bluetooth_capture {
        out.push(BLUETOOTH);
    }
    if i.save_failed {
        out.push(SAVE_FAILED);
    }
    out
}

/// Per-call noise-reduction fallback state (UI thread). The engine's counter
/// (`sv_engine::meter::NsWatch::fallbacks`) lives as long as the app; a warning is about the
/// current call only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NsFallbackTracker {
    in_call: bool,
    baseline: u64,
    event: bool,
}

impl NsFallbackTracker {
    /// `fallbacks`: the engine's counter now; `event`: an `EngineEvent::NsFallback` arrived
    /// since the previous call. Returns whether the warning shows.
    pub fn update(&mut self, in_call: bool, fallbacks: u64, event: bool) -> bool {
        if in_call && !self.in_call {
            self.baseline = fallbacks;
            self.event = false;
        }
        if !in_call {
            self.event = false;
        }
        self.in_call = in_call;
        self.event |= in_call && event;
        in_call && (fallbacks > self.baseline || self.event)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// The lost-device text this build shows (Windows text on Windows/Linux, `vm::caps`).
    const LOST: &str = super::super::caps::audio_lost_text(super::super::caps::CURRENT);

    #[test]
    fn warnings_follow_state_only() {
        assert!(active(&WarnInput::default()).is_empty());
        let mut i = WarnInput {
            hotkey: HotkeyStatus {
                registration_failed: true,
                elevated_foreground: true,
            },
            ..WarnInput::default()
        };
        // No hotkey bound / no PTT: nothing to warn about.
        assert!(active(&i).is_empty());
        i.any_hotkey = true;
        assert_eq!(active(&i), [HOTKEYS_FAILED]);
        i.ptt_mode = true;
        assert_eq!(active(&i), [HOTKEYS_FAILED, ELEVATED_PTT]);
        i.bluetooth_capture = true;
        i.audio_lost = true;
        i.save_failed = true;
        assert_eq!(
            active(&i),
            [LOST, HOTKEYS_FAILED, ELEVATED_PTT, BLUETOOTH, SAVE_FAILED]
        );
    }

    /// T012 LOW-6: push-to-talk chosen but no hotkey thread → a top banner (the mic is open).
    #[test]
    fn ptt_without_hotkey_thread_is_a_top_banner() {
        let mut i = WarnInput {
            ptt_configured: true,
            hotkeys_running: true,
            ..WarnInput::default()
        };
        assert!(active(&i).is_empty(), "PTT works");
        i.hotkeys_running = false;
        assert_eq!(active(&i), [PTT_UNAVAILABLE]);
        // Open-mic mode chosen: nothing to warn about even without the thread.
        i.ptt_configured = false;
        assert!(active(&i).is_empty());
        // Ordered right after a lost device, before the other warnings.
        let i = WarnInput {
            ptt_configured: true,
            audio_lost: true,
            bluetooth_capture: true,
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [LOST, PTT_UNAVAILABLE, BLUETOOTH]);
        assert!(PTT_UNAVAILABLE.contains("sürekli açık"));
    }

    /// T015-B: on the macOS trial a settings file asking for push-to-talk shows the "open
    /// microphone" banner with the trial wording (never the "restart" advice).
    #[test]
    fn ptt_in_settings_on_mac_trial_is_an_open_mic_banner() {
        let mut i = WarnInput {
            ptt_configured: true,
            hotkeys_running: false,
            ptt_not_offered: true,
            ..WarnInput::default()
        };
        assert_eq!(active(&i), [PTT_NOT_IN_MAC_TRIAL]);
        assert!(PTT_NOT_IN_MAC_TRIAL.contains("sürekli açık"));
        assert!(!PTT_NOT_IN_MAC_TRIAL.contains("Windows"));
        // Open-mic mode chosen: nothing to say.
        i.ptt_configured = false;
        assert!(active(&i).is_empty());
        // Windows wording unchanged when PTT is offered.
        i.ptt_configured = true;
        i.ptt_not_offered = false;
        assert_eq!(active(&i), [PTT_UNAVAILABLE]);
    }

    /// T012-E: the noise-reduction fallback is a visible warning while it applies (this
    /// call), and only then.
    #[test]
    fn ns_fallback_warning() {
        let mut i = WarnInput::default();
        assert!(active(&i).is_empty());
        i.ns_fallback = true;
        assert_eq!(active(&i), [NS_FALLBACK]);
        i.bluetooth_capture = true;
        i.audio_lost = true;
        assert_eq!(active(&i), [LOST, NS_FALLBACK, BLUETOOTH]);
        assert!(NS_FALLBACK.contains("devam ediyor"));
    }

    /// The app decides `ns_fallback` per call from the engine's counter.
    #[test]
    fn ns_fallback_follows_the_call() {
        let mut t = NsFallbackTracker::default();
        // Before any call: nothing.
        assert!(!t.update(false, 0, false));
        // Fallbacks from an earlier call are not this call's.
        assert!(!t.update(false, 3, false));
        assert!(!t.update(true, 3, false), "call starts: baseline 3");
        assert!(!t.update(true, 3, false));
        assert!(t.update(true, 4, false), "fell back in this call");
        assert!(t.update(true, 4, false), "stays for the rest of the call");
        assert!(!t.update(false, 4, false), "call ended");
        assert!(!t.update(true, 4, false), "new call, new baseline");
        // An engine event alone also warns, for the current call only.
        assert!(t.update(true, 4, true));
        assert!(t.update(true, 4, false), "event is sticky within the call");
        assert!(!t.update(false, 4, false));
        assert!(!t.update(true, 4, false));
    }

    #[test]
    fn help_texts_promise_no_system_change() {
        assert!(HELP_FIREWALL.contains("kuralı eklemez"));
        assert!(HELP_SMART_APP_CONTROL.contains("değiştirmez"));
        assert!(HELP_ELEVATED_GAME.contains("yönetici olarak çalışmaz"));
    }
}
