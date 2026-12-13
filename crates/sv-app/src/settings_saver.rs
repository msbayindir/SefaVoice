//! Settings are saved off the UI thread (T012: no blocking file I/O on the UI thread).
//!
//! The UI hands the whole (small) settings value to a bounded channel; one worker thread
//! writes it with `settings_store::save` (atomic replace). Consecutive changes coalesce (the
//! worker writes only the newest). A file loaded as read-only (written by a newer version, or
//! unreadable) is never written: [`Submit::Disabled`]. Nothing here logs a path or a value.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;

use sv_platform::settings_store::{self, LoadNote, Loaded, SettingsFile};

/// Result of [`SettingsSaver::submit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submit {
    /// Queued.
    Accepted,
    /// The worker is busy with a previous value; try again on the next frame.
    Busy,
    /// Saving is off for this run (read-only file, no data folder, worker gone).
    Disabled,
}

/// Background writer.
pub struct SettingsSaver {
    tx: Option<SyncSender<SettingsFile>>,
    thread: Option<JoinHandle<()>>,
    failed: Arc<AtomicBool>,
}

impl core::fmt::Debug for SettingsSaver {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SettingsSaver").finish_non_exhaustive()
    }
}

fn run(rx: &Receiver<SettingsFile>, path: &std::path::Path, mut prev: Loaded, failed: &AtomicBool) {
    while let Ok(mut file) = rx.recv() {
        // Coalesce: only the newest value is written.
        while let Ok(newer) = rx.try_recv() {
            file = newer;
        }
        match settings_store::save(path, &file, &prev) {
            Ok(()) => {
                failed.store(false, Ordering::Release);
                // The bad file was moved aside by the first save; later saves are plain.
                prev = Loaded {
                    file: SettingsFile::default(),
                    note: LoadNote::Ok,
                    read_only: false,
                };
            }
            Err(e) => {
                tracing::warn!(error = %e, "app: settings not saved");
                failed.store(true, Ordering::Release);
            }
        }
    }
}

impl SettingsSaver {
    /// Starts the worker. `path`: settings file (`None`: no data folder → disabled).
    /// `note`/`read_only`: how the file was loaded in this run.
    pub fn start(path: Option<PathBuf>, note: LoadNote, read_only: bool) -> Self {
        let disabled = Self {
            tx: None,
            thread: None,
            failed: Arc::new(AtomicBool::new(false)),
        };
        let Some(path) = path else {
            return disabled;
        };
        if read_only {
            return disabled;
        }
        let (tx, rx) = sync_channel::<SettingsFile>(1);
        let failed = disabled.failed.clone();
        let failed_t = failed.clone();
        let prev = Loaded {
            file: SettingsFile::default(),
            note,
            read_only,
        };
        match std::thread::Builder::new()
            .name("sv-settings".into())
            .spawn(move || run(&rx, &path, prev, &failed_t))
        {
            Ok(t) => Self {
                tx: Some(tx),
                thread: Some(t),
                failed,
            },
            Err(_) => {
                tracing::warn!("app: settings writer not started");
                disabled
            }
        }
    }

    /// Queues a value (never blocks).
    pub fn submit(&self, file: &SettingsFile) -> Submit {
        let Some(tx) = self.tx.as_ref() else {
            return Submit::Disabled;
        };
        match tx.try_send(file.clone()) {
            Ok(()) => Submit::Accepted,
            Err(TrySendError::Full(_)) => Submit::Busy,
            Err(TrySendError::Disconnected(_)) => Submit::Disabled,
        }
    }

    /// The last write failed.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Saving is possible in this run.
    pub const fn enabled(&self) -> bool {
        self.tx.is_some()
    }
}

impl Drop for SettingsSaver {
    fn drop(&mut self) {
        // Closing the channel ends the worker after the queued value (at most one) is written.
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use sv_core::pipeline::NsMode;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sv-app-saver-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn saves_newest_value_and_moves_a_bad_file_aside_once() {
        let d = tmp("bad");
        let path = d.join("settings.toml");
        std::fs::write(&path, b"this is [not toml").unwrap();
        let loaded = settings_store::load(&path);
        assert_eq!(loaded.note, LoadNote::Invalid);
        let s = SettingsSaver::start(Some(path.clone()), loaded.note, loaded.read_only);
        assert!(s.enabled());
        let mut f = SettingsFile::default();
        f.settings.voice.ns_mode = NsMode::Raw;
        let mut tries = 0;
        while s.submit(&f) == Submit::Busy {
            tries += 1;
            assert!(tries < 1000);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        f.platform.adaptive_network = false;
        while s.submit(&f) == Submit::Busy {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        drop(s);
        let back = settings_store::load(&path);
        assert_eq!(back.note, LoadNote::Ok);
        assert_eq!(back.file, f, "newest value written");
        // The broken original is kept aside (and not overwritten by the second save).
        let aside = std::fs::read(path.with_extension("toml.invalid")).unwrap();
        assert_eq!(aside, b"this is [not toml");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn read_only_or_no_folder_never_writes() {
        let d = tmp("ro");
        let path = d.join("settings.toml");
        let s = SettingsSaver::start(Some(path.clone()), LoadNote::TooNew, true);
        assert!(!s.enabled());
        assert_eq!(s.submit(&SettingsFile::default()), Submit::Disabled);
        drop(s);
        assert!(!path.exists());
        let s = SettingsSaver::start(None, LoadNote::Ok, false);
        assert_eq!(s.submit(&SettingsFile::default()), Submit::Disabled);
        assert!(!s.failed());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_failed_write_is_reported() {
        let d = tmp("fail");
        // The "file" path is a directory: the write fails.
        let path = d.join("settings.toml");
        std::fs::create_dir_all(path.with_extension("toml.tmp")).unwrap();
        let s = SettingsSaver::start(Some(path), LoadNote::Ok, false);
        while s.submit(&SettingsFile::default()) == Submit::Busy {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !s.failed() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(s.failed());
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }
}
