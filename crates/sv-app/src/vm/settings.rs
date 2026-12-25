//! Settings screen: validation, quality mode (single source of truth), load-note warning.
//!
//! - **Quality (T008A-F10):** the outgoing processing mode lives in exactly one place, the
//!   settings file field `voice.ns_mode`. The app copies it into the lock-free `DspControl`
//!   the TX chain reads (at start and on every change) and never sends `SetNsMode` (the chain
//!   factory ignores the controller's copy). `Ham`, `Hafif`, `Güçlü` (T008-B1) and,
//!   where it is built in ([`HIGH_OFFERED`], T025), `Yüksek (yapay zekâ)` exist; a stored
//!   `High` without it or an unknown value runs as `Hafif` and is shown as such (the unknown value is mapped by `sv-core`'s `NsMode` deserialiser, so the rest of the
//!   file still loads).
//! - **Load note (T011-D6):** a settings file that was invalid, unreadable, too large or written
//!   by a newer version makes the app run on defaults — PTT and hotkeys off, i.e. an **open
//!   microphone**. The window says so.

use sv_core::pipeline::NsMode;
use sv_core::settings::NetworkSettings;
use sv_engine::session::SessionConfig;
use sv_net::transport::Ipv6State;
use sv_platform::autostart::AutostartState;
use sv_platform::settings_store::{LoadNote, SettingsFile};

use super::i18n::{
    AUTOSTART_CHANGE_FAILED, AUTOSTART_OTHER, AUTOSTART_UNREADABLE, IPV6_STATUS_OFF,
    IPV6_STATUS_ON, IPV6_STATUS_UNAVAILABLE, LOAD_INVALID, LOAD_NS_RESET, LOAD_SANITIZED,
    LOAD_TOO_NEW, LOAD_UNREADABLE, MODE_HIGH_HINT, MODE_HIGH_LABEL, MODE_LIGHT_HINT,
    MODE_LIGHT_LABEL, MODE_RAW_HINT, MODE_RAW_LABEL, MODE_STRONG_HINT, MODE_STRONG_LABEL,
    NOT_YET_ECHO, NOT_YET_RX, PORT_INVALID, RESTART_NOTE, SAVE_BLOCKED, STUN_SERVER_INVALID, Text,
};

/// Fixed UDP port used when the settings do not name one (T006 behaviour).
pub const DEFAULT_PORT: u16 = 47_820;

/// `Yüksek (yapay zekâ)` is built into this app (T025): feature `ai-ns`, on the systems whose
/// window and processing chain are built. `app.rs` checks at compile time that `sv-dsp` agrees.
pub const HIGH_OFFERED: bool = cfg!(all(feature = "ai-ns", any(windows, target_os = "macos")));

/// Outgoing modes offered, in display order.
#[cfg(all(feature = "ai-ns", any(windows, target_os = "macos")))]
pub const OFFERED_MODES: [NsMode; 4] = [NsMode::Raw, NsMode::Light, NsMode::Strong, NsMode::High];
/// Outgoing modes offered, in display order (this build has no `Yüksek`).
#[cfg(not(all(feature = "ai-ns", any(windows, target_os = "macos"))))]
pub const OFFERED_MODES: [NsMode; 3] = [NsMode::Raw, NsMode::Light, NsMode::Strong];

/// Effective mode of a stored value (`High` → `Light` where it is not built in).
pub const fn effective_mode(stored: NsMode) -> NsMode {
    effective_mode_with(stored, HIGH_OFFERED)
}

const fn effective_mode_with(stored: NsMode, high: bool) -> NsMode {
    match stored {
        NsMode::Raw => NsMode::Raw,
        NsMode::Strong => NsMode::Strong,
        NsMode::High if high => NsMode::High,
        NsMode::Light | NsMode::High => NsMode::Light,
    }
}

/// Name of a mode as it runs ([`effective_mode`]).
pub const fn mode_label(m: NsMode) -> Text {
    label_of(effective_mode(m))
}

const fn label_of(m: NsMode) -> Text {
    match m {
        NsMode::Raw => MODE_RAW_LABEL,
        NsMode::Strong => MODE_STRONG_LABEL,
        NsMode::Light => MODE_LIGHT_LABEL,
        NsMode::High => MODE_HIGH_LABEL,
    }
}

/// Explanation of a mode as it runs (one line under each option).
pub const fn mode_hint(m: NsMode) -> Text {
    hint_of(effective_mode(m))
}

const fn hint_of(m: NsMode) -> Text {
    match m {
        NsMode::Raw => MODE_RAW_HINT,
        NsMode::Strong => MODE_STRONG_HINT,
        NsMode::Light => MODE_LIGHT_HINT,
        NsMode::High => MODE_HIGH_HINT,
    }
}

/// T016-B: record the standby choice in the settings (`network.standby`, default off).
/// `true`: the value changed (the caller saves the file and tells the engine).
pub const fn record_standby(net: &mut sv_core::settings::NetworkSettings, on: bool) -> bool {
    if net.standby == on {
        return false;
    }
    net.standby = on;
    true
}

/// T024: record the IPv6 choice in the settings (`network.v6_enabled`, default off). `true`:
/// the value changed (the caller saves the file; it applies at the next session start).
pub const fn record_ipv6(net: &mut NetworkSettings, on: bool) -> bool {
    if net.v6_enabled == on {
        return false;
    }
    net.v6_enabled = on;
    true
}

/// T024: network settings the session reads once, when it starts.
pub const fn apply_network(session: &mut SessionConfig, net: &NetworkSettings) {
    session.ipv6_enabled = net.v6_enabled;
}

/// T024: the line under the IPv6 switch: what the running session has (never an address).
/// `state`: `None` = no session yet; then only "off" can be said.
pub const fn ipv6_status(on: bool, state: Option<Ipv6State>) -> Option<Text> {
    match state {
        Some(Ipv6State::Active) => Some(IPV6_STATUS_ON),
        Some(Ipv6State::Unavailable) => Some(IPV6_STATUS_UNAVAILABLE),
        Some(Ipv6State::Off) => Some(IPV6_STATUS_OFF),
        None if on => None,
        None => Some(IPV6_STATUS_OFF),
    }
}

/// Whether a setting that is read only at the session start (devices, port, adaptation, IPv6)
/// changed since the session started.
pub fn needs_restart(started: &SettingsFile, now: &SettingsFile) -> bool {
    let (a, b) = (&started.settings, &now.settings);
    a.audio != b.audio
        || a.network.listen_port != b.network.listen_port
        || a.network.v6_enabled != b.network.v6_enabled
        || started.platform.adaptive_network != now.platform.adaptive_network
}

/// Features shown as "not yet available" (disabled), never as working.
pub const NOT_YET: [Text; 2] = [NOT_YET_ECHO, NOT_YET_RX];

/// Warning for the way the settings file was loaded (`None`: nothing to say).
pub const fn load_warning(note: LoadNote) -> Option<Text> {
    match note {
        LoadNote::Ok | LoadNote::Missing => None,
        LoadNote::Sanitized => Some(LOAD_SANITIZED),
        LoadNote::NsModeReset => Some(LOAD_NS_RESET),
        LoadNote::TooNew => Some(LOAD_TOO_NEW),
        LoadNote::Invalid | LoadNote::TooLarge => Some(LOAD_INVALID),
        LoadNote::Unreadable => Some(LOAD_UNREADABLE),
    }
}

/// Changes cannot be saved in this run.
pub const fn save_blocked(read_only: bool) -> Option<Text> {
    if read_only { Some(SAVE_BLOCKED) } else { None }
}

/// Parses the port field: empty → `None` (default), `1..=65535` → `Some`.
pub fn parse_port(text: &str) -> Result<Option<u16>, Text> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    if !t.bytes().all(|b| b.is_ascii_digit()) || t.len() > 5 {
        return Err(PORT_INVALID);
    }
    match t.parse::<u16>() {
        Ok(0) | Err(_) => Err(PORT_INVALID),
        Ok(p) => Ok(Some(p)),
    }
}

/// Port the session binds.
pub fn effective_port(listen_port: Option<u16>) -> u16 {
    listen_port.filter(|p| *p != 0).unwrap_or(DEFAULT_PORT)
}

/// Note for settings that apply at the next start (port, devices) once the session runs.
pub const fn restart_note(session_started: bool) -> Option<Text> {
    if session_started {
        Some(RESTART_NOTE)
    } else {
        None
    }
}

/// "Start with Windows" as the UI holds it: the registry state (the single source, read at
/// start and **re-read after every change, also a failed one**) and, separately, whether the
/// user's last change failed (T012E-D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutostartUi {
    /// State read from the registry (`None`: could not be read).
    pub state: Option<AutostartState>,
    /// The last enable/disable failed (cleared by the next successful one).
    pub change_failed: bool,
}

impl AutostartUi {
    /// At start: only the state read.
    pub const fn loaded(state: Option<AutostartState>) -> Self {
        Self {
            state,
            change_failed: false,
        }
    }

    /// After the user's change: `changed` is the result of the write/delete, `read_back` the
    /// state read afterwards (whether or not the change worked).
    pub const fn after_change(changed: bool, read_back: Option<AutostartState>) -> Self {
        Self {
            state: read_back,
            change_failed: !changed,
        }
    }
}

/// What the checkbox shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutostartView {
    pub checked: bool,
    /// The checkbox can be toggled (the state is known).
    pub enabled: bool,
    /// About the state (unreadable / another folder's copy).
    pub note: Option<Text>,
    /// The last change failed.
    pub change_note: Option<Text>,
}

/// Checkbox view. The registry is the single source: unknown state (could not be read) shows
/// unchecked and disabled with a note; a failed change shows the state read back (still
/// usable for a retry) plus its own note.
pub const fn autostart_view(a: AutostartUi) -> AutostartView {
    let (checked, enabled, note) = match a.state {
        None => (false, false, Some(AUTOSTART_UNREADABLE)),
        Some(AutostartState::Off) => (false, true, None),
        Some(AutostartState::On) => (true, true, None),
        Some(AutostartState::OtherProgram) => (true, true, Some(AUTOSTART_OTHER)),
    };
    AutostartView {
        checked,
        enabled,
        note,
        change_note: if a.change_failed {
            Some(AUTOSTART_CHANGE_FAILED)
        } else {
            None
        },
    }
}

/// Persisted STUN consent (T016-A), read at start: `Some(server)` only when the box was ticked
/// **and** the stored server passes the same validation as the engine (`StunConfig`, length and
/// character limits). Anything else (never ticked, unticked, missing or invalid server) is no
/// consent: the app starts with the box unticked and sends nothing.
pub fn stun_consent(net: &sv_core::settings::NetworkSettings) -> Option<String> {
    if !net.stun_enabled {
        return None;
    }
    let server = net.stun_server.as_ref()?.expose();
    if server.trim().is_empty() {
        return None;
    }
    sv_net::discovery::stun::StunConfig::enabled(server)
        .ok()
        .and_then(|c| c.server().map(str::to_owned))
}

/// Text for the server field at start: the stored server if it is valid, else the default.
pub fn stun_server_text(net: &sv_core::settings::NetworkSettings) -> String {
    net.stun_server
        .as_ref()
        .and_then(|s| sv_net::discovery::stun::StunConfig::enabled(s.expose()).ok())
        .and_then(|c| c.server().map(str::to_owned))
        .unwrap_or_else(|| String::from(sv_net::discovery::stun::DEFAULT_STUN_SERVER))
}

/// The server named in the consent texts (`{server}`, T017 follow-up MEDIUM-1): with the
/// consent on, the server really asked (the saved one); otherwise the one ticking the box
/// would save — the server field, or the default when it is empty.
pub fn consent_server(net: &sv_core::settings::NetworkSettings, field: &str) -> String {
    stun_consent(net).unwrap_or_else(|| {
        let f = field.trim();
        if f.is_empty() {
            String::from(sv_net::discovery::stun::DEFAULT_STUN_SERVER)
        } else {
            f.to_owned()
        }
    })
}

/// Records the user's STUN choice in the settings (T016-A). Ticking validates the server text
/// (empty = the suggested default) and stores the consent with the normalised server; an invalid
/// server stores nothing and returns [`STUN_SERVER_INVALID`]. Unticking withdraws the consent
/// (the server name is kept only to prefill the field; it is not a consent). Returns whether
/// the settings changed (save needed).
pub fn record_stun_choice(
    net: &mut sv_core::settings::NetworkSettings,
    on: bool,
    server_text: &str,
) -> Result<bool, Text> {
    if !on {
        let changed = net.stun_enabled;
        net.stun_enabled = false;
        return Ok(changed);
    }
    let cfg = sv_net::discovery::stun::StunConfig::enabled(server_text)
        .map_err(|_| STUN_SERVER_INVALID)?;
    let server = cfg.server().ok_or(STUN_SERVER_INVALID)?.to_owned();
    let new = Some(sv_core::redact::Redacted::new(server));
    let changed = !net.stun_enabled || net.stun_server != new;
    net.stun_enabled = true;
    net.stun_server = new;
    Ok(changed)
}

/// What the screen shows after a STUN box change (T016-A M3): the screen, the settings file and
/// the engine always agree on the consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunBoxOutcome {
    /// Whether the box is ticked (= a consent is saved in the settings).
    pub enabled: bool,
    /// Text for the server field.
    pub server_field: String,
    /// The settings changed (save needed).
    pub save: bool,
    /// Error to show, if any.
    pub error: Option<Text>,
}

/// Applies a STUN box change (T016-A M3). Valid choice: recorded as [`record_stun_choice`] does.
/// Invalid server while a consent is saved: the saved consent stays as it is (box ticked, the
/// saved server back in the field, the engine keeps using it, nothing written) and
/// [`STUN_SERVER_INVALID`] is shown. Invalid server without a saved consent: the box stays
/// unticked, nothing saved, the typed text stays in the field so it can be corrected.
pub fn stun_box_change(
    net: &mut sv_core::settings::NetworkSettings,
    on: bool,
    server_text: &str,
) -> StunBoxOutcome {
    match record_stun_choice(net, on, server_text) {
        Ok(save) => {
            let consent = stun_consent(net);
            StunBoxOutcome {
                enabled: consent.is_some(),
                server_field: consent.unwrap_or_else(|| server_text.to_owned()),
                save,
                error: None,
            }
        }
        Err(msg) => match stun_consent(net) {
            Some(saved) => StunBoxOutcome {
                enabled: true,
                server_field: saved,
                save: false,
                error: Some(msg),
            },
            None => StunBoxOutcome {
                enabled: false,
                server_field: server_text.to_owned(),
                save: false,
                error: Some(msg),
            },
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::vm::i18n::{
        AUTOSTART_HINT, AUTOSTART_LABEL, STANDBY_EXPLAIN, STANDBY_EXPLAIN_MAC, STUN_CONSENT,
    };
    use crate::vm::i18n::{IPV6_EXPLAIN, IPV6_LABEL};
    use sv_platform::settings_store::{parse, to_text};

    /// T024: off by default, recorded only on change, kept by a save/load round trip; a file
    /// from an older version (no such field) loads as off.
    #[test]
    fn ipv6_switch_default_off_and_persisted() {
        let mut f = SettingsFile::default();
        assert!(!f.settings.network.v6_enabled);
        assert!(!record_ipv6(&mut f.settings.network, false));
        assert!(record_ipv6(&mut f.settings.network, true));
        assert!(!record_ipv6(&mut f.settings.network, true));
        let text = to_text(&f).unwrap();
        assert!(text.contains("v6_enabled = true"), "{text}");
        assert_eq!(parse(&text).file, f);
        let old: String = text
            .lines()
            .filter(|l| !l.contains("v6_enabled"))
            .map(|l| format!("{l}\n"))
            .collect();
        let old = parse(&old);
        assert_eq!(old.note, LoadNote::Ok);
        assert!(!old.file.settings.network.v6_enabled);
        assert!(record_ipv6(&mut f.settings.network, false));
        assert!(
            !parse(&to_text(&f).unwrap())
                .file
                .settings
                .network
                .v6_enabled
        );
    }

    /// T024 (i), app level: settings file → session configuration → the socket really asked
    /// for. Off (also the default file): never tried. On: tried (active, or unavailable where
    /// the computer has no IPv6). Loopback only.
    #[test]
    fn ipv6_socket_follows_the_setting() {
        use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
        use sv_engine::session::{CandidateSource, RuntimeConfig, SessionHandle};
        let lo = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        for on in [false, true] {
            let mut f = SettingsFile::default();
            let _ = record_ipv6(&mut f.settings.network, on);
            let mut cfg = RuntimeConfig {
                bind: lo,
                candidates: CandidateSource::Fixed(vec![lo]),
                ..RuntimeConfig::default()
            };
            assert!(!cfg.session.ipv6_enabled, "engine default");
            apply_network(&mut cfg.session, &f.settings.network);
            assert_eq!(cfg.session.ipv6_enabled, on);
            let store = std::sync::Arc::new(sv_secrets::memory::MemoryStore::new());
            let h = SessionHandle::start(cfg, store, None, None).unwrap();
            let want = if !on {
                Ipv6State::Off
            } else if UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
                Ipv6State::Active
            } else {
                Ipv6State::Unavailable
            };
            assert_eq!(h.ipv6_state(), want, "on = {on}");
            h.shutdown();
        }
        // The window's configuration goes through `apply_network` (main.rs is not compiled on
        // Linux, so its source is checked).
        let main = include_str!("../main.rs");
        assert_eq!(
            main.matches("RuntimeConfig {\n").count() + main.matches("RuntimeConfig {\r\n").count(),
            2
        );
        assert!(main.contains(
            "crate::vm::settings::apply_network(&mut cfg.session, &file.settings.network);"
        ));
    }

    /// T024: the status line and the restart note follow the state; the texts say what the
    /// user agrees to and show no address.
    #[test]
    fn ipv6_status_restart_note_and_texts() {
        for on in [false, true] {
            for (s, t) in [
                (Ipv6State::Active, IPV6_STATUS_ON),
                (Ipv6State::Unavailable, IPV6_STATUS_UNAVAILABLE),
                (Ipv6State::Off, IPV6_STATUS_OFF),
            ] {
                assert_eq!(ipv6_status(on, Some(s)), Some(t));
            }
        }
        assert_eq!(ipv6_status(false, None), Some(IPV6_STATUS_OFF));
        assert_eq!(ipv6_status(true, None), None, "not tried yet");

        let a = SettingsFile::default();
        let mut b = a.clone();
        assert!(!needs_restart(&a, &b));
        b.settings.network.v6_enabled = true;
        assert!(needs_restart(&a, &b));
        let mut b = a.clone();
        b.settings.network.listen_port = Some(5000);
        assert!(needs_restart(&a, &b));
        let mut b = a.clone();
        b.platform.adaptive_network = !b.platform.adaptive_network;
        assert!(needs_restart(&a, &b));
        let mut b = a.clone();
        b.settings.network.standby = true;
        assert!(!needs_restart(&a, &b), "applies at once");

        for n in [
            "ikinizin",
            "IPv6 adresini de",
            "sunucuya",
            "yeniden açılınca",
        ] {
            assert!(IPV6_EXPLAIN.tr.contains(n), "{n}");
        }
        for n in ["both", "IPv6 address", "server", "opened again"] {
            assert!(IPV6_EXPLAIN.en.contains(n), "{n}");
        }
        for t in [
            IPV6_LABEL,
            IPV6_EXPLAIN,
            IPV6_STATUS_ON,
            IPV6_STATUS_OFF,
            IPV6_STATUS_UNAVAILABLE,
        ] {
            assert!(!t.tr.contains('{') && !t.en.contains('{'), "no value shown");
        }
    }

    /// T008A-F10: the stored mode is the single source; `High` is offered only where it is
    /// built in and runs as `Light` elsewhere (T025); the choice survives a save/load round trip.
    #[test]
    fn quality_mode_single_source_and_persistence() {
        assert_eq!(effective_mode(NsMode::Raw), NsMode::Raw);
        assert_eq!(effective_mode(NsMode::Light), NsMode::Light);
        assert_eq!(effective_mode(NsMode::Strong), NsMode::Strong);
        assert_eq!(effective_mode_with(NsMode::High, false), NsMode::Light);
        assert_eq!(effective_mode_with(NsMode::High, true), NsMode::High);
        assert_eq!(OFFERED_MODES.contains(&NsMode::High), HIGH_OFFERED);
        assert_eq!(
            OFFERED_MODES[..3],
            [NsMode::Raw, NsMode::Light, NsMode::Strong],
            "Ham / Hafif / Güçlü, in this order (then Yüksek)"
        );
        // Every offered mode runs as itself and has its own name and explanation.
        for m in OFFERED_MODES {
            assert_eq!(effective_mode(m), m);
            for o in OFFERED_MODES.iter().filter(|o| **o != m) {
                assert_ne!(mode_label(m), mode_label(*o));
                assert_ne!(mode_hint(m), mode_hint(*o));
            }
        }
        assert!(mode_label(NsMode::Strong).tr.starts_with("Güçlü"));
        assert!(
            mode_hint(NsMode::Strong)
                .tr
                .contains("Konuşurken basılan tuşlar yine duyulabilir")
        );
        // T008-B1 fix 1 (variant G): the extra 480 samples (10 ms; pinned at compile time in
        // `sv-dsp/src/chain.rs`) are stated.
        assert!(
            mode_hint(NsMode::Strong)
                .tr
                .contains("yaklaşık 10 ms daha geç")
        );
        assert!(mode_hint(NsMode::Strong).en.contains("about 10 ms later"));
        // T008-B1 text follow-up (review 3): every measured caveat is stated, and nothing
        // claims the sounds are removed.
        let h = mode_hint(NsMode::Strong).tr;
        assert!(h.contains("kısar (tamamen yok etmez)"), "{h}");
        assert!(h.contains("'s', 'f', 'p', 't'"), "{h}");
        assert!(
            h.contains("çok alçak sesle başlayan kelimelerin ilk anı"),
            "{h}"
        );
        assert!(h.contains("uzun süren sesler"), "{h}");
        assert!(!h.contains("yok eder") && !h.contains("siler"), "{h}");
        let mut f = SettingsFile::default();
        assert_eq!(f.settings.voice.ns_mode, NsMode::Light, "default");
        for m in [NsMode::Raw, NsMode::Strong, NsMode::High, NsMode::Light] {
            f.settings.voice.ns_mode = m;
            let back = parse(&to_text(&f).unwrap());
            assert_eq!(back.note, LoadNote::Ok);
            assert_eq!(back.file.settings.voice.ns_mode, m);
        }
        let shown = if HIGH_OFFERED {
            NsMode::High
        } else {
            NsMode::Light
        };
        assert_eq!(mode_label(NsMode::High), label_of(shown));
        assert_eq!(mode_hint(NsMode::High), hint_of(shown));
        // T025: the texts of `Yüksek`, on every build: name, limit, cost, added delay
        // (`HIGH_NS_LATENCY` − `Hafif` = 2066 samples, pinned in `sv-dsp/src/high.rs`).
        assert_eq!(label_of(NsMode::High), MODE_HIGH_LABEL);
        let h = hint_of(NsMode::High);
        assert!(h.tr.contains("Konuşurken araya giren sesleri"), "{h:?}");
        assert!(h.tr.contains("tam silmez") && h.en.contains("does not fully remove"));
        assert!(h.tr.contains("kendiliğinden Hafif'e geçer") && h.en.contains("switches to Light"));
        assert!(h.tr.contains("yaklaşık 43 ms daha geç") && h.en.contains("about 43 ms later"));
        for t in NOT_YET {
            assert!(t.tr.ends_with("henüz yok"), "{t:?}");
            assert!(t.en.ends_with("not available yet"), "{t:?}");
        }
    }

    /// T008-B1: files written before `Güçlü` existed still load; a stored `High` is
    /// known (runs as `Hafif` where it is not built in), an unknown or damaged mode value runs as `Hafif` **without** discarding the
    /// rest of the file (PTT and hotkeys stay as the user set them, no "defaults in use" note).
    /// T008-B1 fix 1 (LOW-1) and text follow-up: an unknown value is reported with its own
    /// neutral note (`NsModeReset`), not silently `Ok` and not as the PTT/hotkey "values
    /// corrected" warning.
    #[test]
    fn stored_mode_values_old_unknown_and_strong() {
        let file = |mode: &str| {
            format!("version = 1\n[voice]\nns_mode = {mode}\n[voice.ptt]\nenabled = true\n")
        };
        for (text, want, known) in [
            ("\"Raw\"", NsMode::Raw, true),
            ("\"Light\"", NsMode::Light, true),
            ("\"Strong\"", NsMode::Strong, true),
            ("\"High\"", NsMode::High, true),
            ("\"Ultra\"", NsMode::Light, false),
            ("\"\"", NsMode::Light, false),
            ("\"strong\"", NsMode::Light, false),
            ("3", NsMode::Light, false),
            ("true", NsMode::Light, false),
            ("[\"Strong\"]", NsMode::Light, false),
            ("{ a = 1 }", NsMode::Light, false),
        ] {
            let back = parse(&file(text));
            let note = if known {
                LoadNote::Ok
            } else {
                LoadNote::NsModeReset
            };
            assert_eq!(back.note, note, "{text}");
            assert_eq!(back.file.settings.voice.ns_mode, want, "{text}");
            assert!(
                back.file.settings.voice.ptt.enabled,
                "{text}: rest of file kept"
            );
            let eff = effective_mode(back.file.settings.voice.ns_mode);
            assert!(OFFERED_MODES.contains(&eff), "{text}");
        }
        // A file without the field (older than T008-A) gets the default.
        let back = parse("version = 1\n[voice.ptt]\nenabled = true\n");
        assert_eq!(back.note, LoadNote::Ok);
        assert_eq!(back.file.settings.voice.ns_mode, NsMode::Light);
    }

    /// T011-D6: every "defaults in use" note warns, and says the microphone is open.
    #[test]
    fn load_warning_mentions_open_microphone_when_defaults_are_used() {
        assert_eq!(load_warning(LoadNote::Ok), None);
        assert_eq!(load_warning(LoadNote::Missing), None);
        assert!(load_warning(LoadNote::Sanitized).is_some());
        // T008-B1 text follow-up: the unknown-NS-mode note is its own, neutral text.
        assert_eq!(
            load_warning(LoadNote::NsModeReset).map(|t| t.tr),
            Some(
                "Kayıtlı gürültü azaltma ayarı tanınmadı; Hafif kullanılıyor. Ayarlar'dan \
                 yeniden seçebilirsin."
            )
        );
        assert_ne!(
            load_warning(LoadNote::NsModeReset),
            load_warning(LoadNote::Sanitized)
        );
        assert!(
            !load_warning(LoadNote::NsModeReset)
                .unwrap()
                .tr
                .contains("Bas-konuş")
        );
        for n in [
            LoadNote::TooNew,
            LoadNote::Invalid,
            LoadNote::TooLarge,
            LoadNote::Unreadable,
        ] {
            let w = load_warning(n).unwrap();
            assert!(w.tr.contains("mikrofonun sürekli açık"), "{n:?}");
            assert!(w.en.contains("your microphone is always on"), "{n:?}");
        }
        assert!(save_blocked(true).is_some());
        assert!(save_blocked(false).is_none());
    }

    #[test]
    fn port_field() {
        assert_eq!(parse_port(""), Ok(None));
        assert_eq!(parse_port("  "), Ok(None));
        assert_eq!(parse_port("47820"), Ok(Some(47_820)));
        assert_eq!(parse_port(" 1 "), Ok(Some(1)));
        assert_eq!(parse_port("65535"), Ok(Some(65_535)));
        for bad in ["0", "65536", "-1", "+5", "12a", "1.5", "999999", "000000"] {
            assert_eq!(parse_port(bad), Err(PORT_INVALID), "{bad}");
        }
        assert_eq!(effective_port(None), DEFAULT_PORT);
        assert_eq!(effective_port(Some(0)), DEFAULT_PORT);
        assert_eq!(effective_port(Some(5000)), 5000);
    }

    #[test]
    fn safe_defaults() {
        let f = SettingsFile::default();
        assert!(!f.settings.network.stun_enabled);
        assert!(!f.settings.voice.ptt.enabled);
        assert!(!f.settings.ui.start_hidden);
        assert!(f.settings.network.stun_server.is_none());
        assert_eq!(stun_consent(&f.settings.network), None);
        assert!(STUN_CONSENT.tr.contains("kaydedilir"));
        assert!(STUN_CONSENT.tr.contains("geri alabilirsin"));
        assert!(!STUN_CONSENT.tr.contains("kaydedilmez"));
    }

    /// T016-A: the consent is saved with its server, survives a save/load round trip, and is
    /// withdrawn by unticking; nothing but the server name is stored.
    /// T016-B: standby is off by default, recorded only on change, and the explanation says
    /// what the user agreed to (listening while open, 20 s probe, ring, no audio before accept).
    #[test]
    fn standby_switch_default_off_and_change_detection() {
        let mut net = sv_core::settings::NetworkSettings::default();
        assert!(!net.standby);
        assert!(!record_standby(&mut net, false));
        assert!(record_standby(&mut net, true));
        assert!(net.standby);
        assert!(!record_standby(&mut net, true));
        assert!(record_standby(&mut net, false));
        assert!(!net.standby);
        for needle in [
            "20 saniyede",
            "çalar",
            "kabul etmeden ses başlamaz",
            "ikinizin de",
            "Dış adresimi otomatik bul",
            "bağlantın değiştiğinde",
        ] {
            assert!(STANDBY_EXPLAIN.tr.contains(needle), "{needle}");
        }
        assert!(!STANDBY_EXPLAIN.tr.contains("Windows"));
        assert!(!STANDBY_EXPLAIN.en.contains("Windows"));
    }

    /// T016-C (T016B-D7): the macOS text has no network-change/wake sentence (those events do
    /// not exist there); otherwise it is the same explanation.
    #[test]
    fn standby_explain_mac_has_no_network_change_sentence() {
        use super::super::caps::{MAC_TRIAL, WINDOWS, pick};
        for needle in [
            "20 saniyede",
            "çalar",
            "kabul etmeden ses başlamaz",
            "ikinizin de",
            "Dış adresimi otomatik bul",
            "hazır beklemeye başlarken",
        ] {
            assert!(STANDBY_EXPLAIN_MAC.tr.contains(needle), "{needle}");
        }
        for gone in ["bağlantın değiştiğinde", "uykudan", "Windows"] {
            assert!(!STANDBY_EXPLAIN_MAC.tr.contains(gone), "{gone}");
        }
        for gone in ["network or connection changes", "sleep", "Windows"] {
            assert!(!STANDBY_EXPLAIN_MAC.en.contains(gone), "{gone}");
        }
        assert_eq!(
            pick(WINDOWS, STANDBY_EXPLAIN, STANDBY_EXPLAIN_MAC),
            STANDBY_EXPLAIN
        );
        assert_eq!(
            pick(MAC_TRIAL, STANDBY_EXPLAIN, STANDBY_EXPLAIN_MAC),
            STANDBY_EXPLAIN_MAC
        );
    }

    /// T019 fix 1: the consent also names standby's queries; Windows adds the network-change
    /// query, macOS (no such query) does not. T019-D5 (T017): both name the address code too.
    /// The rest of the Turkish is unchanged.
    #[test]
    fn stun_consent_names_standby_queries_per_platform() {
        use super::super::caps::{MAC_TRIAL, WINDOWS, pick};
        use super::super::i18n::{CONSENT_BODY, CONSENT_BODY_MAC, STUN_CONSENT_MAC};
        // T017 follow-up: informal address ("sen"), the invite-code wording and the server
        // named by `{server}` (the Settings line shows the server the box would use).
        const OLD_TR: &str = "Açarsan davet kodu oluştururken, davete katılırken, arkadaşını \
ararken ya da adres kodu oluştururken {server} sunucusuna tek bir istek gönderilir. Sunucu \
yalnız dış IP adresini ve zamanı görür; ses oradan geçmez. Seçimin kaydedilir; kutuyu \
kaldırarak istediğin zaman geri alabilirsin.";
        // T019-D5: every consent text, both languages, both platforms, names the address code.
        for x in [
            STUN_CONSENT,
            STUN_CONSENT_MAC,
            CONSENT_BODY,
            CONSENT_BODY_MAC,
        ] {
            assert!(x.tr.contains("adres kodu oluştururken"), "{}", x.tr);
            assert!(x.en.contains("create an address code"), "{}", x.en);
            assert!(x.tr.contains("'Hazır bekle' de açıksa"), "{}", x.tr);
            assert!(
                x.en.contains("'Stay ready for calls' is also on"),
                "{}",
                x.en
            );
        }
        // MEDIUM-1: the Settings consent names the server too.
        for x in [
            CONSENT_BODY,
            CONSENT_BODY_MAC,
            STUN_CONSENT,
            STUN_CONSENT_MAC,
        ] {
            assert!(x.tr.contains("{server}") && x.en.contains("{server}"));
        }
        assert!(CONSENT_BODY.en.contains("network or connection changes"));
        assert!(!CONSENT_BODY_MAC.en.contains("network"));
        assert!(!CONSENT_BODY_MAC.tr.contains("ağın"));
        assert_eq!(pick(WINDOWS, CONSENT_BODY, CONSENT_BODY_MAC), CONSENT_BODY);
        assert_eq!(
            pick(MAC_TRIAL, CONSENT_BODY, CONSENT_BODY_MAC),
            CONSENT_BODY_MAC
        );
        let win_added = " 'Hazır bekle' de açıksa, hazır beklemeye başlarken ve ağın ya da \
bağlantın değiştiğinde de birer istek gönderilir.";
        let mac_added = " 'Hazır bekle' de açıksa, hazır beklemeye başlarken de bir istek \
gönderilir.";
        assert_eq!(STUN_CONSENT.tr.replace(win_added, ""), OLD_TR);
        assert_eq!(STUN_CONSENT_MAC.tr.replace(mac_added, ""), OLD_TR);
        assert!(STUN_CONSENT.en.contains("'Stay ready for calls'"));
        assert!(STUN_CONSENT_MAC.en.contains("'Stay ready for calls'"));
        assert!(STUN_CONSENT.en.contains("network or connection changes"));
        assert!(!STUN_CONSENT_MAC.en.contains("network"));
        assert!(!STUN_CONSENT_MAC.tr.contains("ağın"));
        assert_eq!(pick(WINDOWS, STUN_CONSENT, STUN_CONSENT_MAC), STUN_CONSENT);
        assert_eq!(
            pick(MAC_TRIAL, STUN_CONSENT, STUN_CONSENT_MAC),
            STUN_CONSENT_MAC
        );
        for x in [STANDBY_EXPLAIN, STANDBY_EXPLAIN_MAC] {
            assert!(x.en.contains("address-finding server (STUN)"), "{}", x.en);
            assert!(!x.en.contains("that server"), "{}", x.en);
        }
    }

    #[test]
    fn consent_names_the_server_the_box_would_use() {
        use sv_net::discovery::stun::DEFAULT_STUN_SERVER;
        let mut net = SettingsFile::default().settings.network;
        assert_eq!(consent_server(&net, ""), DEFAULT_STUN_SERVER);
        assert_eq!(consent_server(&net, "   "), DEFAULT_STUN_SERVER);
        assert_eq!(
            consent_server(&net, " stun.example.org:3478 "),
            "stun.example.org:3478"
        );
        // Consent on: the saved server, not a half-typed field.
        assert_eq!(
            record_stun_choice(&mut net, true, "stun.example.org:3478"),
            Ok(true)
        );
        assert_eq!(consent_server(&net, "stun.oth"), "stun.example.org:3478");
    }

    #[test]
    fn stun_consent_round_trip_and_revocation() {
        use sv_net::discovery::stun::DEFAULT_STUN_SERVER;
        let mut f = SettingsFile::default();
        let net = &mut f.settings.network;
        assert_eq!(stun_server_text(net), DEFAULT_STUN_SERVER);
        // Tick with the suggested default (empty field).
        assert_eq!(record_stun_choice(net, true, ""), Ok(true));
        assert_eq!(stun_consent(net).as_deref(), Some(DEFAULT_STUN_SERVER));
        assert_eq!(record_stun_choice(net, true, ""), Ok(false), "no change");
        let text = to_text(&f).unwrap();
        assert!(text.contains("stun_enabled = true"), "{text}");
        assert!(text.contains(DEFAULT_STUN_SERVER), "{text}");
        let back = parse(&text);
        assert_eq!(back.file, f);
        assert_eq!(
            stun_consent(&back.file.settings.network).as_deref(),
            Some(DEFAULT_STUN_SERVER)
        );
        // Another server: stored with the consent.
        let net = &mut f.settings.network;
        assert_eq!(
            record_stun_choice(net, true, " stun.example.org:3478 "),
            Ok(true)
        );
        assert_eq!(stun_consent(net).as_deref(), Some("stun.example.org:3478"));
        // Untick: consent gone (also after a round trip); the field keeps the server text.
        assert_eq!(record_stun_choice(net, false, "ignored"), Ok(true));
        assert_eq!(record_stun_choice(net, false, "ignored"), Ok(false));
        assert_eq!(stun_consent(net), None);
        let back = parse(&to_text(&f).unwrap());
        assert_eq!(stun_consent(&back.file.settings.network), None);
        assert_eq!(
            stun_server_text(&back.file.settings.network),
            "stun.example.org:3478"
        );
        // Invalid server: nothing stored, explicit error.
        let mut net = sv_core::settings::NetworkSettings::default();
        for bad in ["bad server name", "a/b:1", &"x".repeat(300)] {
            assert_eq!(
                record_stun_choice(&mut net, true, bad),
                Err(STUN_SERVER_INVALID)
            );
            assert!(!net.stun_enabled && net.stun_server.is_none());
        }
        // The `Debug` of the settings does not show the server.
        assert_eq!(
            record_stun_choice(&mut net, true, "stun.example.org"),
            Ok(true)
        );
        assert!(!format!("{net:?}").contains("example"));
    }

    /// T016-A M3: an invalid server never makes the screen and the file disagree. With a saved
    /// consent it stays (box ticked, saved server back in the field, nothing written, the file
    /// still holds the same consent after a restart); without one the box stays off.
    #[test]
    fn invalid_server_keeps_saved_consent_and_screen_in_step() {
        let mut net = sv_core::settings::NetworkSettings::default();
        let o = stun_box_change(&mut net, true, "stun.example.org:3478");
        assert!(o.enabled && o.save && o.error.is_none());
        assert_eq!(o.server_field, "stun.example.org:3478");
        let saved = net.clone();
        for bad in ["bad server name", "a/b:1", &"x".repeat(300)] {
            let o = stun_box_change(&mut net, true, bad);
            assert_eq!(
                o,
                StunBoxOutcome {
                    enabled: true,
                    server_field: "stun.example.org:3478".into(),
                    save: false,
                    error: Some(STUN_SERVER_INVALID),
                }
            );
            assert_eq!(net, saved, "settings changed on an invalid server");
            // What the engine is given and what a restart reads: the saved consent.
            assert_eq!(stun_consent(&net).as_deref(), Some("stun.example.org:3478"));
        }
        // The file round trip agrees with the screen (box ticked).
        let mut file = SettingsFile::default();
        file.settings.network = net.clone();
        let back = parse(&to_text(&file).unwrap());
        assert_eq!(
            stun_consent(&back.file.settings.network).as_deref(),
            Some("stun.example.org:3478")
        );
        // Unticking still withdraws the consent.
        let o = stun_box_change(&mut net, false, "stun.example.org:3478");
        assert!(!o.enabled && o.save && o.error.is_none());
        assert_eq!(stun_consent(&net), None);
        // No saved consent: an invalid server leaves the box off and saves nothing; the typed
        // text stays so it can be corrected.
        let mut net = sv_core::settings::NetworkSettings::default();
        let before = net.clone();
        let o = stun_box_change(&mut net, true, "bad server name");
        assert_eq!(
            o,
            StunBoxOutcome {
                enabled: false,
                server_field: "bad server name".into(),
                save: false,
                error: Some(STUN_SERVER_INVALID),
            }
        );
        assert_eq!(net, before);
        assert_eq!(stun_consent(&net), None);
    }

    /// T016-A: a hand-edited or damaged file cannot switch STUN on: a missing, empty, too long
    /// or malformed server is no consent.
    #[test]
    fn invalid_stored_stun_server_is_no_consent() {
        for server in [
            None,
            Some(String::new()),
            Some("  ".to_owned()),
            Some("x".repeat(400)),
            Some("evil host:3478".to_owned()),
            Some("a\"b".to_owned()),
        ] {
            let net = sv_core::settings::NetworkSettings {
                stun_enabled: true,
                stun_server: server.clone().map(sv_core::redact::Redacted::new),
                ..sv_core::settings::NetworkSettings::default()
            };
            assert_eq!(stun_consent(&net), None, "{server:?}");
            assert_eq!(
                stun_server_text(&net),
                sv_net::discovery::stun::DEFAULT_STUN_SERVER
            );
        }
        // Server stored but box unticked: no consent.
        let net = sv_core::settings::NetworkSettings {
            stun_enabled: false,
            stun_server: Some(sv_core::redact::Redacted::new(
                "stun.example.org:3478".into(),
            )),
            ..sv_core::settings::NetworkSettings::default()
        };
        assert_eq!(stun_consent(&net), None);
        // From TOML text as a user could write it.
        let f = parse(
            "version = 1\n[network]\nstun_enabled = true\nstun_server = \"no spaces allowed\"\n",
        );
        assert_eq!(stun_consent(&f.file.settings.network), None);
    }

    /// T012-E: the checkbox mirrors the registry (single source); default off; unknown state
    /// cannot be toggled; a moved portable copy is explained.
    #[test]
    fn autostart_checkbox_follows_registry() {
        let v = |s| autostart_view(AutostartUi::loaded(s));
        let view = |checked, enabled, note| AutostartView {
            checked,
            enabled,
            note,
            change_note: None,
        };
        assert_eq!(v(Some(AutostartState::Off)), view(false, true, None));
        assert_eq!(v(Some(AutostartState::On)), view(true, true, None));
        assert_eq!(
            v(Some(AutostartState::OtherProgram)),
            view(true, true, Some(AUTOSTART_OTHER))
        );
        assert_eq!(v(None), view(false, false, Some(AUTOSTART_UNREADABLE)));
        assert_eq!(AutostartUi::default(), AutostartUi::loaded(None));
        assert!(AUTOSTART_HINT.tr.contains("yönetici"));
        assert!(!AUTOSTART_LABEL.tr.contains("henüz yok"));
    }

    /// T012E-D6: after a failed change the checkbox shows the state read back (the truth),
    /// stays usable for a retry, and the failure is a separate note; a later success clears it.
    #[test]
    fn failed_autostart_change_shows_truth_and_allows_retry() {
        // Enabling failed; the registry still says off.
        let failed = AutostartUi::after_change(false, Some(AutostartState::Off));
        assert_eq!(
            autostart_view(failed),
            AutostartView {
                checked: false,
                enabled: true,
                note: None,
                change_note: Some(AUTOSTART_CHANGE_FAILED),
            }
        );
        // Disabling failed; the registry still says on (this copy) / another copy.
        let v = autostart_view(AutostartUi::after_change(false, Some(AutostartState::On)));
        assert!(v.checked && v.enabled);
        assert_eq!(v.change_note, Some(AUTOSTART_CHANGE_FAILED));
        let v = autostart_view(AutostartUi::after_change(
            false,
            Some(AutostartState::OtherProgram),
        ));
        assert_eq!(
            (v.checked, v.enabled, v.note, v.change_note),
            (
                true,
                true,
                Some(AUTOSTART_OTHER),
                Some(AUTOSTART_CHANGE_FAILED)
            )
        );
        // Failed and the read-back failed too: unknown, not toggleable, both notes.
        let v = autostart_view(AutostartUi::after_change(false, None));
        assert_eq!(
            (v.checked, v.enabled, v.note, v.change_note),
            (
                false,
                false,
                Some(AUTOSTART_UNREADABLE),
                Some(AUTOSTART_CHANGE_FAILED)
            )
        );
        // Retry succeeded: the failure note goes away.
        let ok = AutostartUi::after_change(true, Some(AutostartState::On));
        assert!(!ok.change_failed);
        assert_eq!(autostart_view(ok).change_note, None);
        assert!(
            AUTOSTART_CHANGE_FAILED
                .tr
                .contains("yeniden deneyebilirsin")
        );
    }
}
