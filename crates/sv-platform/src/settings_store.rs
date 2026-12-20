//! Settings file: `%APPDATA%\SefaVoice\settings.toml` (contains **no secrets**). Owner: T011.
//!
//! - Schema: [`sv_core::settings::Settings`] (versioned) plus a `[platform]` table with
//!   platform-only switches ([`PlatformPrefs`]; LL hook fallback, default **off**; adaptive
//!   network behaviour, default **on**, T009 O1 off-switch).
//! - **Portable mode:** if a file named [`PORTABLE_MARKER`] exists next to the executable, the
//!   **non-secret** data (this settings file and the firewall-note marker, which only says "the
//!   note was shown") lives in `<exe dir>\SefaVoice-data` instead of `%APPDATA%\SefaVoice`.
//! - **Secrets never move:** the DPAPI secret store ([`SECRETS_FILE`]: identity key, pinned
//!   peer, last addresses) is **always** `%APPDATA%\SefaVoice\secrets.bin`, also in portable
//!   mode ([`resolve_secrets_dir`]; integrator decision T011 M3): a portable folder may sit on a
//!   shared or removable drive, and the user's profile folder is the place Windows protects.
//! - Version rule (sv-core): a file written by a **newer** schema is never modified; the app
//!   runs on defaults and [`Loaded::read_only`] is set. Older/partial files get defaults for
//!   missing fields; unknown fields are ignored; out-of-range values are clamped.
//! - Input limits: at most [`MAX_FILE_BYTES`] are read; a larger file is treated as invalid.
//!   An unparsable file is kept as `settings.toml.invalid` on the next save (not silently lost).
//! - Saving is atomic (write `settings.toml.tmp`, then rename over the old file).
//! - Nothing in this module logs paths, device ids or hotkey codes.
//! - **macOS trial (ADR-011, T015-B):** settings, logs and other non-secret data live in
//!   `~/Library/Application Support/SefaVoice` ([`resolve_macos_dir`], from `HOME`); there is no
//!   portable mode on macOS and the secret store is the login Keychain (no `secrets.bin`).
//!   The Windows resolution above is unchanged.
//!
//! Pure std (no Win32): unit-tested on every OS.

use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sv_core::pipeline::NsMode;
use sv_core::settings::{Hotkey, SETTINGS_VERSION, Settings, UiLanguage};

/// Settings file name.
pub const FILE_NAME: &str = "settings.toml";
/// Portable-mode marker file next to the executable.
pub const PORTABLE_MARKER: &str = "SefaVoice.portable";
/// Data folder name next to the executable in portable mode.
pub const PORTABLE_DIR: &str = "SefaVoice-data";
/// Data folder name under `%APPDATA%`.
pub const APPDATA_DIR: &str = "SefaVoice";
/// Secret store file name (always under `%APPDATA%\SefaVoice`).
pub const SECRETS_FILE: &str = "secrets.bin";
/// Largest settings file read (bytes).
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Platform-only switches (`[platform]` table). A field missing from an older file gets its
/// default here (`#[serde(default)]` uses [`PlatformPrefs::default`]); a value of the wrong
/// type makes the whole file [`LoadNote::Invalid`] (defaults, file kept aside on save), like
/// every other field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformPrefs {
    /// Low-level keyboard/mouse hook as a fallback for Raw Input. **Default off**; only for
    /// games where Raw Input does not deliver (`DOĞRULANMADI`, T011-GC).
    pub ll_hook_fallback: bool,
    /// Adaptive network behaviour (T009: adaptive jitter buffer + encoder rate adaptation).
    /// **Default on**; `false` is the off-switch (REVIEW T009 O1): fixed jitter target and
    /// fixed encoder parameters (T003 behaviour). Read once at start; no UI yet (T012).
    pub adaptive_network: bool,
}

impl Default for PlatformPrefs {
    fn default() -> Self {
        Self {
            ll_hook_fallback: false,
            adaptive_network: true,
        }
    }
}

/// Whole file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsFile {
    /// Core schema (top-level keys).
    #[serde(flatten)]
    pub settings: Settings,
    /// `[platform]`.
    pub platform: PlatformPrefs,
}

/// Where data lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataLocation {
    /// Data folder (never logged: may contain the user name).
    pub dir: PathBuf,
    /// Portable mode.
    pub portable: bool,
}

impl DataLocation {
    /// Settings file path.
    pub fn settings_path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }
}

/// Resolves the data folder. `exe_dir`: folder of the running executable; `marker_exists`:
/// whether [`PORTABLE_MARKER`] exists there; `appdata`: the `APPDATA` environment value.
pub fn resolve_location(
    exe_dir: Option<&Path>,
    marker_exists: bool,
    appdata: Option<&OsStr>,
) -> Option<DataLocation> {
    if marker_exists && let Some(d) = exe_dir {
        return Some(DataLocation {
            dir: d.join(PORTABLE_DIR),
            portable: true,
        });
    }
    let base = appdata.filter(|a| !a.is_empty())?;
    Some(DataLocation {
        dir: PathBuf::from(base).join(APPDATA_DIR),
        portable: false,
    })
}

/// Folder of the secret store: `%APPDATA%\SefaVoice`, **independent of portable mode**
/// (`None` without a usable `APPDATA`; the app then has no persistent identity and stops).
pub fn resolve_secrets_dir(appdata: Option<&OsStr>) -> Option<PathBuf> {
    let base = appdata.filter(|a| !a.is_empty())?;
    Some(PathBuf::from(base).join(APPDATA_DIR))
}

/// Secret store folder of this process (`%APPDATA%`). Never logged (contains the user name).
/// On macOS there is no secret file (the Keychain holds the record): `None` unless `APPDATA`
/// happens to be set; the macOS app uses [`data_location`] for its logs.
pub fn secrets_dir() -> Option<PathBuf> {
    resolve_secrets_dir(std::env::var_os("APPDATA").as_deref())
}

/// `Application Support` path segments under `HOME` (macOS).
pub const MACOS_SUPPORT_DIR: [&str; 2] = ["Library", "Application Support"];

/// macOS data folder: `$HOME/Library/Application Support/SefaVoice`. `None` without a usable
/// `HOME` (missing, empty or not absolute: a relative path would put user data next to
/// whatever the current directory is). Never logged (contains the user name).
pub fn resolve_macos_dir(home: Option<&OsStr>) -> Option<PathBuf> {
    let home = Path::new(home.filter(|h| !h.is_empty())?);
    if !home.has_root() {
        return None;
    }
    let [library, support] = MACOS_SUPPORT_DIR;
    Some(home.join(library).join(support).join(APPDATA_DIR))
}

/// macOS data location: settings, logs and the firewall-note marker in one folder; never
/// portable (an app bundle is not a writable portable folder).
pub fn resolve_macos_location(home: Option<&OsStr>) -> Option<DataLocation> {
    Some(DataLocation {
        dir: resolve_macos_dir(home)?,
        portable: false,
    })
}

/// Resolves the data folder of this process (macOS: `HOME`, see [`resolve_macos_location`]).
#[cfg(target_os = "macos")]
pub fn data_location() -> Option<DataLocation> {
    resolve_macos_location(std::env::var_os("HOME").as_deref())
}

/// Resolves the data folder of this process (`current_exe`, marker, `%APPDATA%`).
#[cfg(not(target_os = "macos"))]
pub fn data_location() -> Option<DataLocation> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let marker = exe_dir
        .as_deref()
        .is_some_and(|d| d.join(PORTABLE_MARKER).is_file());
    let appdata = std::env::var_os("APPDATA");
    resolve_location(exe_dir.as_deref(), marker, appdata.as_deref())
}

/// Why defaults were used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadNote {
    /// File read and valid.
    Ok,
    /// No file yet (first start).
    Missing,
    /// Out-of-range values were clamped / bad hotkeys dropped.
    Sanitized,
    /// Only the stored noise suppression mode was unknown (newer build, hand edit, wrong
    /// type): it runs as `Light`, the rest of the file is used as is. If other values were
    /// corrected too, the note is [`LoadNote::Sanitized`] instead (T008-B1 text follow-up).
    NsModeReset,
    /// Written by a newer version: defaults, file left untouched (read only).
    TooNew,
    /// Not valid TOML / wrong types: defaults; the file is moved aside on the next save.
    Invalid,
    /// Larger than [`MAX_FILE_BYTES`]: defaults; moved aside on the next save.
    TooLarge,
    /// Could not be read (I/O error): defaults, read only for this run.
    Unreadable,
}

/// Load result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// Effective settings.
    pub file: SettingsFile,
    /// What happened.
    pub note: LoadNote,
    /// Do not save over the existing file in this run.
    pub read_only: bool,
}

/// Valid hotkey value: mouse buttons 1–5, keyboard virtual keys 0x07–0xFE (0x01–0x06 are
/// mouse-button virtual keys; 0x00/0xFF are invalid).
pub const fn hotkey_is_valid(k: Hotkey) -> bool {
    match k {
        Hotkey::Mouse(n) => n >= 1 && n <= 5,
        Hotkey::Keyboard(vk) => vk >= 0x07 && vk <= 0xFE,
    }
}

/// Drops invalid hotkeys and duplicates (a key can serve one slot only; priority PTT, mute,
/// deafen). Returns whether anything changed.
pub fn sanitize_hotkeys(s: &mut Settings) -> bool {
    let v = &mut s.voice;
    let before = (v.ptt_key, v.mute_key, v.deafen_key);
    let keep = |k: Option<Hotkey>| k.filter(|k| hotkey_is_valid(*k));
    v.ptt_key = keep(v.ptt_key);
    v.mute_key = keep(v.mute_key).filter(|k| Some(*k) != v.ptt_key);
    v.deafen_key = keep(v.deafen_key).filter(|k| Some(*k) != v.ptt_key && Some(*k) != v.mute_key);
    before != (v.ptt_key, v.mute_key, v.deafen_key)
}

/// Parses file contents (already size-limited).
pub fn parse(text: &str) -> Loaded {
    let defaults = |note, read_only| Loaded {
        file: SettingsFile::default(),
        note,
        read_only,
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return defaults(LoadNote::Invalid, false);
    };
    // Version first: a newer file is never interpreted or rewritten.
    let version = match table.get("version") {
        None => SETTINGS_VERSION,
        Some(toml::Value::Integer(v)) => match u32::try_from(*v) {
            Ok(v) => v,
            Err(_) => return defaults(LoadNote::Invalid, false),
        },
        Some(_) => return defaults(LoadNote::Invalid, false),
    };
    if version > SETTINGS_VERSION {
        return defaults(LoadNote::TooNew, true);
    }
    if Settings::check_version(version).is_err() {
        return defaults(LoadNote::Invalid, false);
    }
    // LOW-1 (T008-B1 fix 1): an unknown stored noise suppression mode (newer build, hand
    // edit, wrong type) loads as `Light` without invalidating the file; report it.
    let ns_mode_unknown = table
        .get("voice")
        .and_then(|v| v.get("ns_mode"))
        .is_some_and(|m| {
            m.as_str()
                .and_then(NsMode::from_known_stored_name)
                .is_none()
        });
    // T019: an unknown interface language (hand edit, newer build, wrong type) loads as
    // `Auto` without invalidating the file; it is reported with the existing "values were
    // corrected" note. A file without the field (older than T019) is simply `Auto`.
    let language_unknown = table
        .get("ui")
        .and_then(|v| v.get("language"))
        .is_some_and(|l| {
            l.as_str()
                .and_then(UiLanguage::from_known_stored_name)
                .is_none()
        });
    let Ok(mut file) = table.try_into::<SettingsFile>() else {
        return defaults(LoadNote::Invalid, false);
    };
    let mut note = if ns_mode_unknown {
        LoadNote::NsModeReset
    } else {
        LoadNote::Ok
    };
    if language_unknown {
        note = LoadNote::Sanitized;
    }
    if file.settings.validate().is_err() {
        file.settings = file.settings.sanitized();
        note = LoadNote::Sanitized;
    }
    file.settings.version = SETTINGS_VERSION;
    if sanitize_hotkeys(&mut file.settings) {
        note = LoadNote::Sanitized;
    }
    Loaded {
        file,
        note,
        read_only: false,
    }
}

/// Serialises for saving.
pub fn to_text(file: &SettingsFile) -> Result<String, StoreError> {
    toml::to_string(file).map_err(|_| StoreError::Serialize)
}

/// Store error (no path or content inside).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// Serialisation failed.
    #[error("settings: serialise failed")]
    Serialize,
    /// Writing the file failed.
    #[error("settings: write failed")]
    Write,
    /// The file is read only for this run (written by a newer version).
    #[error("settings: file is read-only for this version")]
    ReadOnly,
}

/// Reads and parses the settings file at `path`.
pub fn load(path: &Path) -> Loaded {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Loaded {
                file: SettingsFile::default(),
                note: LoadNote::Missing,
                read_only: false,
            };
        }
        Err(_) => {
            return Loaded {
                file: SettingsFile::default(),
                note: LoadNote::Unreadable,
                read_only: true,
            };
        }
    };
    let mut buf = Vec::new();
    // Read one byte past the limit to detect an oversize file without reading it all.
    if f.take(MAX_FILE_BYTES + 1).read_to_end(&mut buf).is_err() {
        return Loaded {
            file: SettingsFile::default(),
            note: LoadNote::Unreadable,
            read_only: true,
        };
    }
    if buf.len() as u64 > MAX_FILE_BYTES {
        return Loaded {
            file: SettingsFile::default(),
            note: LoadNote::TooLarge,
            read_only: false,
        };
    }
    match std::str::from_utf8(&buf) {
        Ok(text) => parse(text),
        Err(_) => Loaded {
            file: SettingsFile::default(),
            note: LoadNote::Invalid,
            read_only: false,
        },
    }
}

/// Saves atomically. `previous`: the load result of this run (a too-new file is refused; an
/// invalid/oversize file is moved to `settings.toml.invalid` first).
pub fn save(path: &Path, file: &SettingsFile, previous: &Loaded) -> Result<(), StoreError> {
    if previous.read_only {
        return Err(StoreError::ReadOnly);
    }
    let text = to_text(file)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|_| StoreError::Write)?;
    }
    if matches!(previous.note, LoadNote::Invalid | LoadNote::TooLarge) {
        let _ = std::fs::rename(path, path.with_extension("toml.invalid"));
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text.as_bytes()).map_err(|_| StoreError::Write)?;
    std::fs::rename(&tmp, path).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        StoreError::Write
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_core::audio::DeviceId;
    use sv_core::pipeline::PttConfig;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "sv-platform-settings-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn defaults_keep_open_mic_and_no_hook() {
        let f = SettingsFile::default();
        assert!(!f.settings.voice.ptt.enabled, "PTT off by default");
        assert_eq!(f.settings.voice.ptt_key, None);
        assert!(!f.platform.ll_hook_fallback, "LL hook off by default");
        assert!(f.platform.adaptive_network, "adaptation on by default");
        assert_eq!(f.settings.voice.ptt.preroll_ms, 20);
        assert!((150..=200).contains(&f.settings.voice.ptt.tail_ms));
    }

    #[test]
    fn round_trip() {
        let mut f = SettingsFile::default();
        f.settings.voice.ptt = PttConfig {
            enabled: true,
            preroll_ms: 30,
            tail_ms: 160,
        };
        f.settings.voice.ptt_key = Some(Hotkey::Mouse(4));
        f.settings.voice.mute_key = Some(Hotkey::Keyboard(0x7B));
        f.settings.audio.input_device = Some(DeviceId::new("{0.0.1.00000000}.{abc}".into()));
        f.settings.network.listen_port = Some(47_820);
        f.settings.ui.close_to_tray = true;
        f.platform.ll_hook_fallback = true;
        f.platform.adaptive_network = false;
        let text = to_text(&f).unwrap();
        let back = parse(&text);
        assert_eq!(back.note, LoadNote::Ok);
        assert!(!back.read_only);
        assert_eq!(back.file, f);
    }

    /// T009 O1: the adaptation off-switch. Missing (older file) → on; explicit `false` → off
    /// and kept on save; explicit `true` → on; a wrong type invalidates the file (defaults,
    /// i.e. on), like every other field; it never touches the other `[platform]` switch.
    #[test]
    fn adaptive_network_switch() {
        // Older file without the field (and a file without `[platform]` at all).
        for old in [
            "version = 1\n[platform]\nll_hook_fallback = true\n",
            "version = 1\n",
        ] {
            let l = parse(old);
            assert_eq!(l.note, LoadNote::Ok, "{old}");
            assert!(l.file.platform.adaptive_network, "{old}");
        }
        assert!(
            parse("[platform]\nll_hook_fallback = true\n")
                .file
                .platform
                .ll_hook_fallback
        );
        // Explicit false / true.
        let l = parse("[platform]\nadaptive_network = false\n");
        assert_eq!(l.note, LoadNote::Ok);
        assert!(!l.file.platform.adaptive_network);
        assert!(!l.file.platform.ll_hook_fallback, "other switch untouched");
        let l = parse("[platform]\nadaptive_network = true\n");
        assert_eq!(l.note, LoadNote::Ok);
        assert!(l.file.platform.adaptive_network);
        // Round trip of `false` through the text form.
        let text = to_text(&parse("[platform]\nadaptive_network = false\n").file).unwrap();
        assert!(text.contains("adaptive_network = false"), "{text}");
        assert!(!parse(&text).file.platform.adaptive_network);
        // Wrong types: the file is invalid → defaults (adaptation on), not read only.
        for bad in [
            "[platform]\nadaptive_network = \"no\"\n",
            "[platform]\nadaptive_network = 0\n",
            "[platform]\nadaptive_network = []\n",
            "platform = 1\n",
        ] {
            let l = parse(bad);
            assert_eq!(l.note, LoadNote::Invalid, "{bad}");
            assert!(l.file.platform.adaptive_network, "{bad}");
            assert!(!l.read_only, "{bad}");
        }
        // Unknown neighbours are ignored.
        let l = parse("[platform]\nadaptive_network = false\nadaptive_netwrok = true\n");
        assert_eq!(l.note, LoadNote::Ok);
        assert!(!l.file.platform.adaptive_network);
    }

    /// The switch survives a real save/load through the file.
    #[test]
    fn adaptive_network_file_round_trip() {
        let d = tmp_dir("adapt");
        let p = d.join(FILE_NAME);
        let first = load(&p);
        let mut f = SettingsFile::default();
        f.platform.adaptive_network = false;
        save(&p, &f, &first).unwrap();
        let l = load(&p);
        assert_eq!(l.note, LoadNote::Ok);
        assert!(!l.file.platform.adaptive_network);
        assert_eq!(l.file, f);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_and_partial_files_get_defaults() {
        let l = parse("");
        assert_eq!(l.note, LoadNote::Ok);
        assert_eq!(l.file, SettingsFile::default());
        let l = parse("version = 1\n[voice.ptt]\nenabled = true\n");
        assert_eq!(l.note, LoadNote::Ok);
        assert!(l.file.settings.voice.ptt.enabled);
        assert_eq!(
            l.file.settings.voice.ptt.tail_ms,
            PttConfig::DEFAULT_TAIL_MS
        );
        // Unknown keys are ignored.
        let l = parse("future_key = 3\n[platform]\nsomething = true\n");
        assert_eq!(l.note, LoadNote::Ok);
    }

    #[test]
    fn newer_version_is_read_only_defaults() {
        let l = parse("version = 99\n[voice.ptt]\nenabled = true\n");
        assert_eq!(l.note, LoadNote::TooNew);
        assert!(l.read_only);
        assert_eq!(l.file, SettingsFile::default());
    }

    #[test]
    fn invalid_inputs_fall_back_to_defaults() {
        for bad in [
            "version = \"x\"",
            "version = -1",
            "version = 0",
            "[voice\n",
            "[voice.ptt]\npreroll_ms = \"long\"",
            "[voice.ptt]\npreroll_ms = 70000",
            "[voice]\nptt_key = { Keyboard = 70000 }",
        ] {
            let l = parse(bad);
            assert_eq!(l.note, LoadNote::Invalid, "{bad}");
            assert_eq!(l.file, SettingsFile::default(), "{bad}");
            assert!(!l.read_only);
        }
    }

    #[test]
    fn out_of_range_and_bad_hotkeys_are_sanitized() {
        let l = parse(
            "[voice.ptt]\npreroll_ms = 5000\ntail_ms = 60000\n\
             [voice]\nptt_key = { Mouse = 9 }\nmute_key = { Keyboard = 32 }\n\
             deafen_key = { Keyboard = 32 }\n\
             [network]\nlisten_port = 0\n",
        );
        assert_eq!(l.note, LoadNote::Sanitized);
        let v = &l.file.settings.voice;
        assert_eq!(v.ptt.preroll_ms, PttConfig::MAX_PREROLL_MS);
        assert_eq!(v.ptt.tail_ms, PttConfig::MAX_TAIL_MS);
        assert_eq!(v.ptt_key, None, "mouse 9 does not exist");
        assert_eq!(v.mute_key, Some(Hotkey::Keyboard(32)));
        assert_eq!(v.deafen_key, None, "duplicate of mute");
        assert_eq!(l.file.settings.network.listen_port, None);
        assert!(l.file.settings.validate().is_ok());
    }

    /// MEDIUM-1 (T008-B1 fix 1): `Strong` is written as `ns_mode = "Light"` +
    /// `ns_strong = true` and reads back as `Strong`; other modes write no `ns_strong`.
    #[test]
    fn strong_mode_round_trip_and_file_form() {
        for mode in [NsMode::Raw, NsMode::Light, NsMode::Strong, NsMode::High] {
            let mut f = SettingsFile::default();
            f.settings.voice.ns_mode = mode;
            f.settings.voice.dtx = true;
            let text = to_text(&f).unwrap();
            let want_name = if mode == NsMode::Strong {
                "Light".to_owned()
            } else {
                format!("{mode:?}")
            };
            assert!(
                text.contains(&format!("ns_mode = \"{want_name}\"")),
                "{mode:?}: {text}"
            );
            assert_eq!(
                text.contains("ns_strong = true"),
                mode == NsMode::Strong,
                "{mode:?}: {text}"
            );
            assert!(!text.contains("ns_strong = false"), "{text}");
            let back = parse(&text);
            assert_eq!(back.note, LoadNote::Ok, "{mode:?}");
            assert_eq!(back.file, f, "{mode:?}");
        }
    }

    /// MEDIUM-1: a build that predates `Strong` (copy of its types: derived enum without
    /// `Strong`, which rejects unknown names) reads the file written for `Strong` as `Light`
    /// — not as an invalid file that falls back to defaults — and every other field intact.
    #[test]
    fn strong_file_reads_as_light_in_an_older_build() {
        #[derive(Debug, PartialEq, Eq, Default, Deserialize)]
        enum OldNsMode {
            Raw,
            #[default]
            Light,
            High,
        }
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct OldVoice {
            ns_mode: OldNsMode,
            profile: sv_core::settings::ProfilePreference,
            ptt: PttConfig,
            ptt_key: Option<Hotkey>,
            mute_key: Option<Hotkey>,
            deafen_key: Option<Hotkey>,
            dtx: bool,
        }
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct OldFile {
            version: u32,
            audio: sv_core::settings::AudioSettings,
            voice: OldVoice,
            network: sv_core::settings::NetworkSettings,
            ui: sv_core::settings::UiSettings,
            platform: PlatformPrefs,
        }
        let mut f = SettingsFile::default();
        f.settings.voice.ns_mode = NsMode::Strong;
        f.settings.voice.ptt = PttConfig {
            enabled: true,
            preroll_ms: 30,
            tail_ms: 160,
        };
        f.settings.voice.ptt_key = Some(Hotkey::Mouse(4));
        f.settings.voice.dtx = true;
        f.settings.audio.input_device = Some(DeviceId::new("{dev}".into()));
        f.settings.network.listen_port = Some(47_820);
        f.settings.ui.close_to_tray = true;
        f.platform.adaptive_network = false;
        let text = to_text(&f).unwrap();
        let old: OldFile = toml::from_str(&text).unwrap();
        assert_eq!(old.voice.ns_mode, OldNsMode::Light);
        assert_eq!(old.version, f.settings.version);
        assert_eq!(old.audio, f.settings.audio);
        assert_eq!(old.network, f.settings.network);
        assert_eq!(old.ui, f.settings.ui);
        assert_eq!(old.platform, f.platform);
        let v = &f.settings.voice;
        assert_eq!(
            (old.voice.profile, old.voice.ptt, old.voice.ptt_key),
            (v.profile, v.ptt, v.ptt_key)
        );
        assert_eq!(
            (old.voice.mute_key, old.voice.deafen_key, old.voice.dtx),
            (v.mute_key, v.deafen_key, v.dtx)
        );
        // Teeth: the legacy form (`ns_mode = "Strong"`) is what the older build rejected.
        let legacy = text.replace("ns_mode = \"Light\"", "ns_mode = \"Strong\"");
        assert!(toml::from_str::<OldFile>(&legacy).is_err());
    }

    /// MEDIUM-1: files written by the first `Strong` build (`ns_mode = "Strong"`) still load
    /// as `Strong`; `ns_strong` only upgrades `Light` (a hand-written `Raw` stays `Raw`).
    #[test]
    fn legacy_strong_name_and_ns_strong_combinations() {
        for (text, want) in [
            ("[voice]\nns_mode = \"Strong\"\n", NsMode::Strong),
            (
                "[voice]\nns_mode = \"Light\"\nns_strong = true\n",
                NsMode::Strong,
            ),
            ("[voice]\nns_strong = true\n", NsMode::Strong),
            (
                "[voice]\nns_mode = \"Light\"\nns_strong = false\n",
                NsMode::Light,
            ),
            (
                "[voice]\nns_mode = \"Raw\"\nns_strong = true\n",
                NsMode::Raw,
            ),
            (
                "[voice]\nns_mode = \"High\"\nns_strong = true\n",
                NsMode::High,
            ),
        ] {
            let l = parse(text);
            assert_eq!(l.note, LoadNote::Ok, "{text}");
            assert_eq!(l.file.settings.voice.ns_mode, want, "{text}");
        }
    }

    /// LOW-1, T008-B1 text follow-up: an unknown stored mode loads as `Light` and is reported
    /// with its own note (`NsModeReset`, not the PTT/hotkey "values corrected" note); the rest
    /// of the file is kept. If other values were corrected too, `Sanitized` wins (accepted
    /// limit: only that text is shown).
    #[test]
    fn unknown_ns_mode_is_reported_with_its_own_note() {
        for bad in ["\"Ultra\"", "\"strong\"", "3", "true", "{ a = 1 }"] {
            let text = format!("[voice]\nns_mode = {bad}\ndtx = true\n");
            let l = parse(&text);
            assert_eq!(l.note, LoadNote::NsModeReset, "{bad}");
            assert_eq!(l.file.settings.voice.ns_mode, NsMode::Light, "{bad}");
            assert!(l.file.settings.voice.dtx, "{bad}");
        }
        for good in ["Raw", "Light", "Strong", "High"] {
            let l = parse(&format!("[voice]\nns_mode = \"{good}\"\n"));
            assert_eq!(l.note, LoadNote::Ok, "{good}");
        }
        let both = parse("[voice]\nns_mode = \"Ultra\"\nptt_key = { Mouse = 9 }\n");
        assert_eq!(both.note, LoadNote::Sanitized);
        assert_eq!(both.file.settings.voice.ns_mode, NsMode::Light);
        assert_eq!(both.file.settings.voice.ptt_key, None);
    }

    /// T019: the interface language round-trips; a file without it (older than T019) reads as
    /// `Auto` with no note; an unknown or wrongly typed value reads as `Auto` with the existing
    /// "values corrected" note and the rest of the file is kept; an older build (no `language`
    /// field) still reads a new file.
    #[test]
    fn ui_language_round_trip_old_file_and_unknown_value() {
        for l in [UiLanguage::Auto, UiLanguage::Tr, UiLanguage::En] {
            let mut f = SettingsFile::default();
            f.settings.ui.language = l;
            f.settings.ui.close_to_tray = true;
            let text = to_text(&f).unwrap();
            let back = parse(&text);
            assert_eq!(back.note, LoadNote::Ok, "{l:?}");
            assert_eq!(back.file, f, "{l:?}");
        }
        let old = parse("version = 1\n[ui]\nclose_to_tray = true\n");
        assert_eq!(old.note, LoadNote::Ok);
        assert_eq!(old.file.settings.ui.language, UiLanguage::Auto);
        assert!(old.file.settings.ui.close_to_tray);
        let empty = parse("");
        assert_eq!(empty.note, LoadNote::Ok);
        assert_eq!(empty.file.settings.ui.language, UiLanguage::Auto);
        for bad in [
            "\"De\"",
            "\"en\"",
            "\"\"",
            "\"Turkish\"",
            "1",
            "true",
            "[\"En\"]",
            "{ a = 1 }",
        ] {
            let l = parse(&format!(
                "version = 1\n[voice]\ndtx = true\n[ui]\nlanguage = {bad}\nclose_to_tray = true\n"
            ));
            assert_eq!(l.note, LoadNote::Sanitized, "{bad}");
            assert_eq!(l.file.settings.ui.language, UiLanguage::Auto, "{bad}");
            assert!(l.file.settings.ui.close_to_tray, "{bad}: rest of file kept");
            assert!(l.file.settings.voice.dtx, "{bad}: rest of file kept");
            assert!(!l.read_only, "{bad}");
        }
        // An older build (UI settings without `language`) ignores the new field.
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct OldUi {
            start_hidden: bool,
            close_to_tray: bool,
        }
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct OldFile {
            ui: OldUi,
        }
        let mut f = SettingsFile::default();
        f.settings.ui.language = UiLanguage::En;
        f.settings.ui.start_hidden = true;
        let text = to_text(&f).unwrap();
        assert!(text.contains("language = \"En\""), "{text}");
        let old: OldFile = toml::from_str(&text).unwrap();
        assert!(old.ui.start_hidden && !old.ui.close_to_tray);
    }

    #[test]
    fn hotkey_validity() {
        assert!(hotkey_is_valid(Hotkey::Mouse(4)));
        assert!(hotkey_is_valid(Hotkey::Mouse(5)));
        assert!(!hotkey_is_valid(Hotkey::Mouse(0)));
        assert!(!hotkey_is_valid(Hotkey::Mouse(6)));
        assert!(!hotkey_is_valid(Hotkey::Keyboard(0)));
        assert!(!hotkey_is_valid(Hotkey::Keyboard(0x01)), "VK_LBUTTON");
        assert!(!hotkey_is_valid(Hotkey::Keyboard(0xFF)));
        assert!(hotkey_is_valid(Hotkey::Keyboard(0x14)), "Caps Lock");
    }

    #[test]
    fn file_round_trip_atomic_and_limits() {
        let d = tmp_dir("rt");
        let p = d.join(FILE_NAME);
        let first = load(&p);
        assert_eq!(first.note, LoadNote::Missing);
        let mut f = SettingsFile::default();
        f.settings.ui.start_hidden = true;
        save(&p, &f, &first).unwrap();
        assert!(!d.join("settings.toml.tmp").exists());
        let l = load(&p);
        assert_eq!(l.note, LoadNote::Ok);
        assert_eq!(l.file, f);

        // Oversize: defaults, moved aside on save.
        std::fs::write(&p, vec![b'#'; (MAX_FILE_BYTES + 1) as usize]).unwrap();
        let l = load(&p);
        assert_eq!(l.note, LoadNote::TooLarge);
        save(&p, &SettingsFile::default(), &l).unwrap();
        assert!(d.join("settings.toml.invalid").exists());
        assert_eq!(load(&p).note, LoadNote::Ok);

        // Too new: never overwritten.
        std::fs::write(&p, "version = 99\n").unwrap();
        let l = load(&p);
        assert_eq!(save(&p, &f, &l), Err(StoreError::ReadOnly));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "version = 99\n");

        // Not UTF-8.
        std::fs::write(&p, [0xFF, 0xFE, 0x00]).unwrap();
        assert_eq!(load(&p).note, LoadNote::Invalid);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn file_contains_no_address_or_secret_fields() {
        let mut f = SettingsFile::default();
        f.settings.network.listen_port = Some(47_820);
        let text = to_text(&f).unwrap();
        for forbidden in [
            "invite",
            "key =",
            "secret",
            "addr",
            "ip",
            "stun_server",
            "peer",
        ] {
            assert!(
                !text.to_ascii_lowercase().contains(forbidden),
                "{forbidden} in:\n{text}"
            );
        }
    }

    /// T016-A: the STUN consent is stored with the server it was given for (the only new
    /// field); the file version does not change; an older file without the field loads as "no
    /// consent"; `Debug` does not show the server; no peer address is ever written.
    #[test]
    fn stun_consent_round_trip_keeps_version_and_hides_server_in_debug() {
        let mut f = SettingsFile::default();
        f.settings.network.stun_enabled = true;
        f.settings.network.stun_server = Some(sv_core::redact::Redacted::new(
            "stun.example.org:3478".to_owned(),
        ));
        let text = to_text(&f).unwrap();
        assert!(text.contains("stun_enabled = true"), "{text}");
        assert!(
            text.contains("stun_server = \"stun.example.org:3478\""),
            "{text}"
        );
        for forbidden in ["invite", "secret", "addr", "peer"] {
            assert!(!text.to_ascii_lowercase().contains(forbidden), "{text}");
        }
        let back = parse(&text);
        assert_eq!(back.note, LoadNote::Ok);
        assert_eq!(back.file, f);
        assert_eq!(back.file.settings.version, SETTINGS_VERSION);
        assert_eq!(SETTINGS_VERSION, 1, "T016-A does not bump the version");
        assert!(!format!("{:?}", back.file).contains("example"));
        // Withdrawn consent round-trips as off.
        f.settings.network.stun_enabled = false;
        let back = parse(&to_text(&f).unwrap());
        assert!(!back.file.settings.network.stun_enabled);
        // A version-1 file written before T016-A (no `stun_server`) loads as no consent.
        let old = parse("version = 1\n[network]\nstun_enabled = false\nmdns_enabled = true\n");
        assert_eq!(old.note, LoadNote::Ok);
        assert!(!old.file.settings.network.stun_enabled);
        assert!(old.file.settings.network.stun_server.is_none());
        // A wrong type for the server is an invalid file (defaults: STUN off).
        let bad = parse("version = 1\n[network]\nstun_enabled = true\nstun_server = 5\n");
        assert_eq!(bad.note, LoadNote::Invalid);
        assert!(!bad.file.settings.network.stun_enabled);
    }

    /// T016-B: the "Hazır bekle" choice round-trips, is off by default and in files written
    /// before T016-B (no `standby` field), the file version does not change, and an older
    /// build reading a file with the new field still loads it (unknown fields are ignored —
    /// shown here with a field this build does not know).
    #[test]
    fn standby_round_trip_default_off_and_old_files_load() {
        let mut f = SettingsFile::default();
        assert!(!f.settings.network.standby);
        let text = to_text(&f).unwrap();
        assert!(text.contains("standby = false"), "{text}");
        f.settings.network.standby = true;
        let text = to_text(&f).unwrap();
        assert!(text.contains("standby = true"), "{text}");
        let back = parse(&text);
        assert_eq!(back.note, LoadNote::Ok);
        assert_eq!(back.file, f);
        assert_eq!(back.file.settings.version, SETTINGS_VERSION);
        assert_eq!(SETTINGS_VERSION, 1, "T016-B does not bump the version");
        // A pre-T016-B file: standby off, everything else kept.
        let old = parse("version = 1\n[network]\nstun_enabled = false\nmdns_enabled = true\n");
        assert_eq!(old.note, LoadNote::Ok);
        assert!(!old.file.settings.network.standby);
        // mDNS discovery is not implemented: the stored default no longer claims it is on,
        // and an old file with `mdns_enabled = true` still loads (the value has no effect).
        assert!(!SettingsFile::default().settings.network.mdns_enabled);
        assert!(
            to_text(&SettingsFile::default())
                .unwrap()
                .contains("mdns_enabled = false")
        );
        assert!(old.file.settings.network.mdns_enabled);
        // Forward compatibility as relied on by older builds: an unknown network field does
        // not invalidate the file.
        let newer = parse("version = 1\n[network]\nstandby = true\nsome_future_field = 3\n");
        assert_eq!(newer.note, LoadNote::Ok);
        assert!(newer.file.settings.network.standby);
        // Wrong type: invalid file, defaults (standby off).
        let bad = parse("version = 1\n[network]\nstandby = \"yes\"\n");
        assert_eq!(bad.note, LoadNote::Invalid);
        assert!(!bad.file.settings.network.standby);
    }

    /// M3: the secret store stays under `%APPDATA%` in portable mode; only settings move.
    #[test]
    fn secrets_never_follow_portable_mode() {
        let exe = Path::new("C:/Apps/SefaVoice");
        let appdata = Some(OsStr::new("C:/Users/u/AppData/Roaming"));
        let secrets = resolve_secrets_dir(appdata).unwrap();
        assert_eq!(
            secrets,
            Path::new("C:/Users/u/AppData/Roaming").join(APPDATA_DIR)
        );
        let portable = resolve_location(Some(exe), true, appdata).unwrap();
        assert!(portable.portable);
        assert_ne!(
            portable.dir, secrets,
            "portable data dir is not the secret dir"
        );
        assert!(!secrets.starts_with(exe), "secrets never next to the exe");
        let installed = resolve_location(Some(exe), false, appdata).unwrap();
        assert_eq!(installed.dir, secrets, "installed: same folder as before");
        assert_eq!(resolve_secrets_dir(None), None);
        assert_eq!(resolve_secrets_dir(Some(OsStr::new(""))), None);
        assert_eq!(SECRETS_FILE, "secrets.bin");
    }

    /// L7: a key can serve one slot only; PTT keeps it (mute and deafen duplicates of PTT are
    /// dropped).
    #[test]
    fn duplicates_of_the_ptt_key_are_rejected() {
        let mut s = Settings::default();
        s.voice.ptt_key = Some(Hotkey::Keyboard(0x7C));
        s.voice.mute_key = Some(Hotkey::Keyboard(0x7C));
        s.voice.deafen_key = Some(Hotkey::Mouse(4));
        assert!(sanitize_hotkeys(&mut s));
        assert_eq!(s.voice.ptt_key, Some(Hotkey::Keyboard(0x7C)));
        assert_eq!(s.voice.mute_key, None, "mute == ptt");
        assert_eq!(s.voice.deafen_key, Some(Hotkey::Mouse(4)));
        let mut s = Settings::default();
        s.voice.ptt_key = Some(Hotkey::Mouse(5));
        s.voice.deafen_key = Some(Hotkey::Mouse(5));
        assert!(sanitize_hotkeys(&mut s));
        assert_eq!(s.voice.deafen_key, None, "deafen == ptt");
        assert!(!sanitize_hotkeys(&mut s), "already clean");
    }

    /// T015-B: macOS data folder from `HOME`; never portable; no usable `HOME` → `None`.
    #[test]
    fn macos_location_from_home() {
        let home = OsStr::new("/Users/u");
        let d = resolve_macos_dir(Some(home)).unwrap();
        assert_eq!(
            d,
            Path::new("/Users/u/Library/Application Support/SefaVoice")
        );
        let l = resolve_macos_location(Some(home)).unwrap();
        assert!(!l.portable, "no portable mode on macOS");
        assert_eq!(l.dir, d);
        assert_eq!(
            l.settings_path(),
            Path::new("/Users/u/Library/Application Support/SefaVoice/settings.toml")
        );
        // Trailing slash does not change the result.
        assert_eq!(resolve_macos_dir(Some(OsStr::new("/Users/u/"))), Some(d));
        for bad in [None, Some(""), Some("Users/u"), Some("."), Some("~")] {
            assert_eq!(resolve_macos_dir(bad.map(OsStr::new)), None, "{bad:?}");
            assert_eq!(resolve_macos_location(bad.map(OsStr::new)), None, "{bad:?}");
        }
    }

    #[test]
    fn location_portable_and_appdata() {
        let exe = Path::new("C:/Apps/SefaVoice");
        let l = resolve_location(
            Some(exe),
            true,
            Some(OsStr::new("C:/Users/u/AppData/Roaming")),
        )
        .unwrap();
        assert!(l.portable);
        assert_eq!(l.dir, exe.join(PORTABLE_DIR));
        let l = resolve_location(
            Some(exe),
            false,
            Some(OsStr::new("C:/Users/u/AppData/Roaming")),
        )
        .unwrap();
        assert!(!l.portable);
        assert_eq!(
            l.dir,
            Path::new("C:/Users/u/AppData/Roaming").join(APPDATA_DIR)
        );
        assert_eq!(l.settings_path(), l.dir.join(FILE_NAME));
        assert_eq!(resolve_location(Some(exe), false, None), None);
        assert_eq!(
            resolve_location(Some(exe), false, Some(OsStr::new(""))),
            None
        );
        assert_eq!(resolve_location(None, true, None), None);
    }
}
